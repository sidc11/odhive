use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::*;

fn net(gateway: &str, subnet: &str) -> EngineNet {
    EngineNet {
        gateway: gateway.parse().unwrap(),
        subnet: Subnet::parse(subnet).unwrap(),
    }
}

fn ip(s: &str) -> Ipv4Addr {
    s.parse().unwrap()
}

#[test]
fn subnet_parses_and_clears_host_bits() {
    let s = Subnet::parse("172.17.0.1/16").unwrap();
    assert_eq!(s.network, ip("172.17.0.0"));
    assert_eq!(s.prefix, 16);
    assert_eq!(s.to_string(), "172.17.0.0/16");
    assert!(s.contains(ip("172.17.255.3")));
    assert!(!s.contains(ip("172.18.0.2")));
    assert_eq!(Subnet::parse("0.0.0.0/0").unwrap().prefix, 0);
    assert!(
        Subnet::parse("10.0.0.1/32")
            .unwrap()
            .contains(ip("10.0.0.1"))
    );
    for bad in ["172.17.0.0", "172.17.0.0/33", "fd00::/64", "x/8", ""] {
        assert_eq!(Subnet::parse(bad), None, "{bad}");
    }
}

#[test]
fn docker_default_bridge_is_chosen() {
    let r = choose(
        &[net("172.17.0.1", "172.17.0.0/16")],
        Some(ip("192.168.0.103")),
    );
    assert_eq!(r.binds, vec![ip("172.17.0.1")]);
    assert_eq!(r.peers, vec![Subnet::parse("172.17.0.0/16").unwrap()]);
    assert!(r.admits(IpAddr::V4(ip("172.17.0.2"))));
    assert!(!r.is_empty());
}

#[test]
fn a_postgres_network_adds_its_gateway_and_peers() {
    // Docker's host-gateway stays docker0 while the instance sits on the
    // PostgreSQL network: its peers come from 172.18.0.0/16.
    let r = choose(
        &[
            net("172.18.0.1", "172.18.0.0/16"),
            net("172.17.0.1", "172.17.0.0/16"),
            net("172.17.0.1", "172.17.0.0/16"),
        ],
        None,
    );
    assert_eq!(r.binds, vec![ip("172.18.0.1"), ip("172.17.0.1")]);
    assert_eq!(r.peers.len(), 2);
    assert!(r.admits(IpAddr::V4(ip("172.18.0.5"))));
}

#[test]
fn lan_public_loopback_and_unspecified_gateways_are_refused() {
    let lan = Some(ip("192.168.0.103"));
    for (gw, subnet) in [
        // The machine's own LAN address.
        ("192.168.0.103", "192.168.0.0/24"),
        // A bridge holding the LAN address.
        ("192.168.0.1", "192.168.0.0/24"),
        ("8.8.8.1", "8.8.8.0/24"),
        ("127.0.0.1", "127.0.0.0/8"),
        ("0.0.0.0", "0.0.0.0/0"),
        ("224.0.0.1", "224.0.0.0/4"),
        // Link-local and CGNAT (Tailscale) are not RFC 1918.
        ("169.254.1.2", "169.254.0.0/16"),
        ("100.64.0.1", "100.64.0.0/10"),
        // Gateway outside its own subnet, or a far too wide subnet.
        ("10.88.0.1", "10.89.0.0/16"),
        ("10.0.0.1", "0.0.0.0/0"),
    ] {
        let r = choose(&[net(gw, subnet)], lan);
        assert!(r.is_empty(), "{gw} {subnet}: {r:?}");
        assert!(r.peers.is_empty(), "{gw} {subnet}");
    }
}

#[test]
fn only_peers_in_the_networks_are_admitted() {
    let r = choose(&[net("10.88.0.1", "10.88.0.0/16")], None);
    assert!(r.admits(IpAddr::V4(ip("10.88.0.7"))));
    assert!(r.admits(IpAddr::V6(ip("10.88.0.7").to_ipv6_mapped())));
    assert!(!r.admits(IpAddr::V4(ip("10.89.0.7"))));
    assert!(!r.admits(IpAddr::V4(ip("192.168.0.20"))));
    assert!(!r.admits(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(!r.admits(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert!(!ContainerReach::default().admits(IpAddr::V4(ip("10.88.0.7"))));
}

#[test]
fn acceptable_gateway_is_private_and_not_outward() {
    assert!(acceptable_gateway(ip("172.17.0.1"), None));
    assert!(acceptable_gateway(ip("10.88.0.1"), Some(ip("10.0.0.5"))));
    assert!(!acceptable_gateway(ip("10.0.0.5"), Some(ip("10.0.0.5"))));
    assert!(!acceptable_gateway(ip("203.0.113.1"), None));
}

#[test]
fn the_outward_address_is_never_loopback() {
    if let Some(a) = outward_address() {
        assert!(!a.is_loopback() && !a.is_unspecified(), "{a}");
    }
}

#[test]
fn the_relay_socket_is_in_the_data_folder() {
    let s = relay_socket(Path::new("/home/dev/OdHive/projects/shop/data")).unwrap();
    assert_eq!(
        s,
        Path::new("/home/dev/OdHive/projects/shop/data/odhive-mail.sock")
    );
}

#[test]
fn a_data_folder_too_long_for_a_socket_gives_no_socket() {
    let fits = format!(
        "/{}",
        "d".repeat(MAX_SOCKET_PATH - 1 - 1 - MAIL_SOCKET.len())
    );
    let s = relay_socket(Path::new(&fits)).unwrap();
    assert_eq!(s.as_os_str().len(), MAX_SOCKET_PATH);
    let long = format!("{fits}x");
    assert_eq!(relay_socket(Path::new(&long)), None);
}

#[test]
fn a_socket_alone_is_a_reach_and_relays() {
    let gw = choose(&[net("172.17.0.1", "172.17.0.0/16")], None);
    assert!(!gw.is_empty());
    assert!(!gw.relayed());
    let sock = ContainerReach {
        socket: Some(PathBuf::from("/p/data/odhive-mail.sock")),
        ..ContainerReach::default()
    };
    assert!(!sock.is_empty());
    assert!(sock.relayed());
    // A socket admits no network peer.
    assert!(!sock.admits(IpAddr::V4(ip("127.0.0.1"))));
    assert!(ContainerReach::default().is_empty());
}
