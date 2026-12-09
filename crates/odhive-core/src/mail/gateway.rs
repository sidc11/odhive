//! Where a project's mail catcher also listens so Odoo in the project's
//! containers reaches it (24.2).
//!
//! Odoo in a container sends its mail to `host.containers.internal`
//! ([`crate::container::odoo::HOST_ALIAS`]), which a rootful engine points at
//! the gateway of its bridge network: an address the engine put on a bridge
//! interface of this machine (Docker's `docker0`, Podman's `podman0`). The
//! catcher keeps its `127.0.0.1` listener and also listens on that gateway
//! address, on the same port, accepting only peers inside the engine
//! networks the instance containers are on ([`ContainerReach::admits`]).
//!
//! [`choose`] never picks an unspecified, loopback, multicast or public
//! address, nor the address this machine reaches the outside world from
//! (its LAN address, [`outward_address`]): an engine reporting one of those
//! as a gateway gets no extra listener at all, and container mail then
//! fails instead of being reachable from the network.
//!
//! A rootless engine's networks live in its own namespace, and its
//! `host.containers.internal` is this machine's LAN address: nothing on
//! this machine may be listened on for it. There the catcher listens on a
//! Unix socket in the project's data folder instead ([`relay_socket`]),
//! which only the project's own containers have mounted; a relay inside
//! each instance container
//! ([`crate::container::odoo::relay`]) forwards Odoo's SMTP connections
//! from `127.0.0.1:`[`RELAY_PORT`] of the container's own network
//! namespace to it.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};

/// An IPv4 network: an address and a prefix length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Subnet {
    /// The network's address (host bits cleared).
    pub network: Ipv4Addr,
    /// Prefix length, 0–32.
    pub prefix: u8,
}

impl Subnet {
    /// `a.b.c.d/n`; host bits are cleared. `None` for anything else
    /// (IPv6, a prefix over 32, no prefix).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        let (addr, prefix) = s.trim().split_once('/')?;
        let addr: Ipv4Addr = addr.parse().ok()?;
        let prefix: u8 = prefix.parse().ok()?;
        if prefix > 32 {
            return None;
        }
        Some(Self {
            network: Ipv4Addr::from(u32::from(addr) & mask(prefix)),
            prefix,
        })
    }

    /// Whether `ip` lies inside.
    #[must_use]
    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        u32::from(ip) & mask(self.prefix) == u32::from(self.network)
    }
}

impl std::fmt::Display for Subnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.network, self.prefix)
    }
}

fn mask(prefix: u8) -> u32 {
    match prefix {
        0 => 0,
        p => u32::MAX << (32 - u32::from(p.min(32))),
    }
}

/// One engine network as its inspect reports it: gateway and subnet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineNet {
    /// The gateway address (on a bridge of this machine for a rootful
    /// engine).
    pub gateway: Ipv4Addr,
    /// The network's subnet.
    pub subnet: Subnet,
}

/// File name of the catcher's Unix socket in a project's data folder.
pub const MAIL_SOCKET: &str = "odhive-mail.sock";

/// Port the relay listens on inside an instance container (on the
/// container's own `127.0.0.1`); what its `odoo.conf` says then.
pub const RELAY_PORT: u16 = 8025;

/// Longest path a Unix socket address holds (`sun_path`, less the NUL).
pub const MAX_SOCKET_PATH: usize = 107;

/// The catcher's Unix socket in the project's data folder `data_dir` (the
/// folder mounted into the project's containers). `None` when the path is
/// too long for a socket address (logged).
#[must_use]
pub fn relay_socket(data_dir: &Path) -> Option<PathBuf> {
    let path = data_dir.join(MAIL_SOCKET);
    if path.as_os_str().len() > MAX_SOCKET_PATH {
        tracing::warn!(
            path = %path.display(),
            "mail catcher: the project's data folder path is too long for a socket; \
             Odoo in a container can't reach the catcher"
        );
        return None;
    }
    Some(path)
}

/// The extra listeners of a project's catcher for its containers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContainerReach {
    /// Gateway addresses to listen on (beside `127.0.0.1`).
    pub binds: Vec<Ipv4Addr>,
    /// Peers accepted on them: the subnets of the containers' networks.
    pub peers: Vec<Subnet>,
    /// A Unix socket to listen on (a rootless engine: [`relay_socket`]);
    /// the relay in each instance container connects to it.
    pub socket: Option<PathBuf>,
}

impl ContainerReach {
    /// Whether there is nothing to listen on.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.binds.is_empty() && self.socket.is_none()
    }

    /// Whether the instance containers send their mail through the relay
    /// ([`RELAY_PORT`]) rather than to the host alias.
    #[must_use]
    pub fn relayed(&self) -> bool {
        self.socket.is_some()
    }

    /// Whether a connection from `peer` is accepted on a gateway listener.
    #[must_use]
    pub fn admits(&self, peer: IpAddr) -> bool {
        let IpAddr::V4(v4) = canonical(peer) else {
            return false;
        };
        self.peers.iter().any(|s| s.contains(v4))
    }
}

/// An IPv4-mapped IPv6 address as plain IPv4.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// Whether `ip` may be listened on for containers: a private (RFC 1918)
/// address, never this machine's outward (LAN) address.
#[must_use]
pub fn acceptable_gateway(ip: Ipv4Addr, outward: Option<Ipv4Addr>) -> bool {
    ip.is_private() && Some(ip) != outward
}

/// The listeners for containers on `nets` (the engine networks the
/// instance containers are on, and the default bridge a rootful Docker
/// points `host-gateway` at). A network whose gateway is not
/// [`acceptable_gateway`] adds neither a listener nor its peers; a subnet
/// that holds `outward` (the network is the LAN itself) is refused too.
#[must_use]
pub fn choose(nets: &[EngineNet], outward: Option<Ipv4Addr>) -> ContainerReach {
    let mut reach = ContainerReach::default();
    for n in nets {
        if !acceptable_gateway(n.gateway, outward)
            || outward.is_some_and(|o| n.subnet.contains(o))
            || !n.subnet.contains(n.gateway)
            // A /0../7 "subnet" would admit most of the internet.
            || n.subnet.prefix < 8
        {
            tracing::warn!(
                gateway = %n.gateway,
                subnet = %n.subnet,
                "mail catcher: engine network not used for containers (not a private bridge)"
            );
            continue;
        }
        if !reach.binds.contains(&n.gateway) {
            reach.binds.push(n.gateway);
        }
        if !reach.peers.contains(&n.subnet) {
            reach.peers.push(n.subnet);
        }
    }
    reach
}

/// The address this machine reaches the outside world from: the source
/// address of its default route, read by connecting a UDP socket (no packet
/// is sent). `None` without a default route.
#[must_use]
pub fn outward_address() -> Option<Ipv4Addr> {
    // TEST-NET-1: never answered, only routed.
    let probe = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9));
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect(probe).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
