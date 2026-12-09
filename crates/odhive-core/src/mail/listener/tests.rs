use std::net::{IpAddr, UdpSocket};
use std::sync::Mutex;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

use super::*;
use crate::ports::{PortKind, PortOwner, PortRegistry};

#[derive(Default)]
struct Collect(Mutex<Vec<Envelope>>);

impl MailSink for Collect {
    fn deliver(&self, message: Envelope) -> io::Result<()> {
        self.0.lock().expect("lock").push(message);
        Ok(())
    }
}

impl Collect {
    fn taken(&self) -> Vec<Envelope> {
        std::mem::take(&mut *self.0.lock().expect("lock"))
    }
}

struct Failing;

impl MailSink for Failing {
    fn deliver(&self, _: Envelope) -> io::Result<()> {
        Err(io::Error::other("disk full"))
    }
}

fn options() -> ListenerOptions {
    ListenerOptions {
        limits: Limits {
            max_message_bytes: 1024,
            max_recipients: 5,
        },
        max_connections: 4,
        idle_timeout: Duration::from_secs(10),
    }
}

struct Client {
    rd: BufReader<OwnedReadHalf>,
    wr: OwnedWriteHalf,
}

impl Client {
    async fn connect(port: u16) -> Self {
        let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .expect("connect");
        let (rd, wr) = s.into_split();
        Self {
            rd: BufReader::new(rd),
            wr,
        }
    }

    /// Reads one (possibly multi-line) reply; returns its code, or "eof".
    async fn reply(&mut self) -> String {
        loop {
            let mut line = String::new();
            let n = tokio::time::timeout(Duration::from_secs(10), self.rd.read_line(&mut line))
                .await
                .expect("reply in time")
                .expect("read");
            if n == 0 {
                return "eof".to_owned();
            }
            assert!(line.ends_with("\r\n"), "{line:?}");
            if line.as_bytes().get(3) != Some(&b'-') {
                return line[..3].to_owned();
            }
        }
    }

    async fn replies(&mut self, n: usize) -> Vec<String> {
        let mut v = Vec::new();
        for _ in 0..n {
            v.push(self.reply().await);
        }
        v
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.wr.write_all(bytes).await.expect("write");
    }
}

const MESSAGE: &[u8] = b"EHLO odoo\r\nAUTH PLAIN AGFkbWluAHNlY3JldA==\r\nMAIL FROM:<admin@shop.test> SIZE=30\r\nRCPT TO:<client@example.com>\r\nDATA\r\nSubject: Reset\r\n\r\nYour link\r\n.\r\n";

#[tokio::test]
async fn a_message_is_kept_and_acknowledged() {
    let sink = Arc::new(Collect::default());
    let l = MailListener::bind(0, options(), Arc::clone(&sink))
        .await
        .expect("bind");
    let mut c = Client::connect(l.port()).await;
    assert_eq!(c.reply().await, "220");
    for line in MESSAGE.split_inclusive(|b| *b == b'\n') {
        c.send(line).await;
    }
    assert_eq!(
        c.replies(6).await,
        ["250", "235", "250", "250", "354", "250"]
    );
    c.send(b"QUIT\r\n").await;
    assert_eq!(c.replies(2).await, ["221", "eof"]);
    let got = sink.taken();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].from, "admin@shop.test");
    assert_eq!(got[0].to, ["client@example.com"]);
    assert_eq!(got[0].data, b"Subject: Reset\r\n\r\nYour link\r\n");
    l.stop().await;
}

#[tokio::test]
async fn a_browser_post_to_the_port_is_closed_and_nothing_kept() {
    let sink = Arc::new(Collect::default());
    let l = MailListener::bind(0, options(), Arc::clone(&sink))
        .await
        .expect("bind");
    let mut c = Client::connect(l.port()).await;
    let mut post = format!(
        "POST / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: https://evil.test\r\nContent-Type: text/plain\r\n\r\n",
        l.port()
    )
    .into_bytes();
    post.extend_from_slice(MESSAGE);
    post.extend_from_slice(b"QUIT\r\n");
    c.send(&post).await;
    assert_eq!(c.replies(3).await, ["220", "421", "eof"]);
    assert!(sink.taken().is_empty());
    l.stop().await;
}

#[tokio::test]
async fn pipelined_input_in_one_write_gets_every_reply_in_order() {
    let sink = Arc::new(Collect::default());
    let l = MailListener::bind(0, options(), Arc::clone(&sink))
        .await
        .expect("bind");
    let mut c = Client::connect(l.port()).await;
    let mut all = MESSAGE.to_vec();
    all.extend_from_slice(b"MAIL FROM:<>\r\nRCPT TO:<b@x>\r\nDATA\r\ntwo\r\n.\r\nQUIT\r\n");
    c.send(&all).await;
    assert_eq!(
        c.replies(12).await,
        [
            "220", "250", "235", "250", "250", "354", "250", "250", "250", "354", "250", "221"
        ]
    );
    assert_eq!(sink.taken().len(), 2);
}

#[tokio::test]
async fn oversized_and_malformed_input_is_refused_and_nothing_kept() {
    let sink = Arc::new(Collect::default());
    let l = MailListener::bind(0, options(), Arc::clone(&sink))
        .await
        .expect("bind");
    let mut c = Client::connect(l.port()).await;
    c.send(
        b"EHLO x\r\nMAIL FROM:<a@x> SIZE=999999\r\nMAIL FROM:<a@x>\r\nRCPT TO:<b@x>\r\nDATA\r\n",
    )
    .await;
    assert_eq!(
        c.replies(6).await,
        ["220", "250", "552", "250", "250", "354"]
    );
    // 64 KiB of body against a 1 KiB limit.
    for _ in 0..64 {
        c.send(&[b'z'; 1024]).await;
    }
    c.send(b"\r\n.\r\n\x00\x01garbage\r\nRCPT TO:<b@x>\r\nQUIT\r\n")
        .await;
    assert_eq!(c.replies(5).await, ["552", "500", "503", "221", "eof"]);
    assert!(sink.taken().is_empty());
}

#[tokio::test]
async fn a_failing_store_gives_a_temporary_refusal() {
    let l = MailListener::bind(0, options(), Arc::new(Failing))
        .await
        .expect("bind");
    let mut c = Client::connect(l.port()).await;
    c.send(MESSAGE).await;
    assert_eq!(
        c.replies(7).await,
        ["220", "250", "235", "250", "250", "354", "451"]
    );
}

#[tokio::test]
async fn a_silent_client_is_closed_after_the_idle_time() {
    let opts = ListenerOptions {
        idle_timeout: Duration::from_millis(200),
        ..options()
    };
    let l = MailListener::bind(0, opts, Arc::new(Collect::default()))
        .await
        .expect("bind");
    let mut c = Client::connect(l.port()).await;
    assert_eq!(c.replies(3).await, ["220", "421", "eof"]);
}

#[tokio::test]
async fn extra_connections_wait_for_a_free_slot() {
    let opts = ListenerOptions {
        max_connections: 1,
        ..options()
    };
    let l = MailListener::bind(0, opts, Arc::new(Collect::default()))
        .await
        .expect("bind");
    let mut first = Client::connect(l.port()).await;
    assert_eq!(first.reply().await, "220");
    let mut second = Client::connect(l.port()).await;
    let mut line = String::new();
    let waited =
        tokio::time::timeout(Duration::from_millis(300), second.rd.read_line(&mut line)).await;
    assert!(waited.is_err(), "second client greeted early: {line:?}");
    first.send(b"QUIT\r\n").await;
    assert_eq!(first.replies(2).await, ["221", "eof"]);
    assert_eq!(second.reply().await, "220");
}

#[tokio::test]
async fn stopping_closes_connections_and_the_port() {
    let l = MailListener::bind(0, options(), Arc::new(Collect::default()))
        .await
        .expect("bind");
    let port = l.port();
    let mut c = Client::connect(port).await;
    assert_eq!(c.reply().await, "220");
    l.stop().await;
    assert_eq!(c.replies(2).await, ["421", "eof"]);
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_err()
    );
}

/// An address of this machine that is not loopback, if it has one.
fn outward_ip() -> Option<IpAddr> {
    // Connecting a UDP socket sends nothing; it only picks the source address.
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

#[tokio::test]
async fn only_ipv4_loopback_is_listened_on() {
    let l = MailListener::bind(0, options(), Arc::new(Collect::default()))
        .await
        .expect("bind");
    let port = l.port();
    assert!(
        TcpStream::connect((std::net::Ipv6Addr::LOCALHOST, port))
            .await
            .is_err()
    );
    if let Some(ip) = outward_ip() {
        assert!(
            TcpStream::connect((ip, port)).await.is_err(),
            "reachable on {ip}"
        );
    }
}

#[tokio::test]
async fn a_reserved_port_is_used_and_freed_on_stop() {
    let reg = PortRegistry::new();
    let r = reg
        .allocate_mail("shop", None, 24_500, 200)
        .expect("reserve");
    let port = r.port();
    let l = MailListener::start(r, options(), Arc::new(Collect::default()))
        .await
        .expect("start");
    assert_eq!(l.port(), port);
    assert_eq!(reg.owner_of(port), Some(PortOwner::mail("shop")));
    // The next scan skips it: it is reserved (and in use).
    let next = reg
        .allocate_mail("other", None, port, 200)
        .expect("other reserve");
    assert_ne!(next.port(), port);
    let change = next.change().expect("moved");
    assert_eq!(change.kind, PortKind::Smtp);
    l.stop().await;
    assert_eq!(reg.owner_of(port), None);
}

#[test]
fn options_follow_the_project_settings() {
    let o = ListenerOptions::from_settings(&MailSettings::default());
    assert_eq!(o.limits.max_message_bytes, 10 * 1024 * 1024);
    assert_eq!(o.max_connections, MAX_CONNECTIONS);
    assert_eq!(o.idle_timeout, Duration::from_secs(IDLE_TIMEOUT_SECS));
}

fn serving(sink: Arc<Collect>) -> Serving {
    Serving {
        options: options(),
        sink,
        slots: Arc::new(Semaphore::new(2)),
    }
}

/// A gateway-style socket (on loopback, so the test can reach it) accepting
/// the peers of `reach`.
async fn gateway_socket(reach: ContainerReach) -> (u16, watch::Sender<bool>, Arc<Collect>) {
    let sink = Arc::new(Collect::default());
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind");
    let port = socket.local_addr().expect("addr").port();
    let (stop, stopped) = watch::channel(false);
    let peers = Peers::Containers(Arc::new(RwLock::new(reach)));
    tokio::spawn(accept_loop(
        Acceptor::Tcp(socket, peers),
        serving(Arc::clone(&sink)),
        stopped,
    ));
    (port, stop, sink)
}

#[tokio::test]
async fn a_gateway_socket_closes_peers_outside_the_container_networks() {
    use super::super::gateway::Subnet;
    // Only a container network: the loopback peer is not in it.
    let reach = ContainerReach {
        binds: Vec::new(),
        peers: vec![Subnet::parse("172.17.0.0/16").expect("subnet")],
        socket: None,
    };
    let (port, _stop, _sink) = gateway_socket(reach).await;
    let mut c = Client::connect(port).await;
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), c.rd.read_line(&mut line))
        .await
        .expect("closed in time")
        .unwrap_or(0);
    assert_eq!(n, 0, "no greeting for a refused peer: {line:?}");
}

#[tokio::test]
async fn a_gateway_socket_serves_peers_inside_the_container_networks() {
    use super::super::gateway::Subnet;
    let reach = ContainerReach {
        binds: Vec::new(),
        peers: vec![Subnet::parse("127.0.0.0/8").expect("subnet")],
        socket: None,
    };
    let (port, _stop, sink) = gateway_socket(reach).await;
    let mut c = Client::connect(port).await;
    let mut line = String::new();
    c.rd.read_line(&mut line).await.expect("greeting");
    assert!(line.starts_with("220 "), "{line}");
    for cmd in [
        "EHLO odoo\r\n",
        "MAIL FROM:<a@x.test>\r\n",
        "RCPT TO:<b@x.test>\r\n",
        "DATA\r\n",
        "Subject: from a container\r\n\r\nhi\r\n.\r\n",
        "QUIT\r\n",
    ] {
        c.wr.write_all(cmd.as_bytes()).await.expect("write");
    }
    let mut rest = String::new();
    while c.rd.read_line(&mut rest).await.expect("read") > 0 {}
    assert!(rest.contains("250"), "{rest}");
    let got = sink.taken();
    assert_eq!(got.len(), 1, "{rest}");
}

#[tokio::test]
async fn an_address_not_on_this_machine_or_loopback_adds_no_socket() {
    let sink = Arc::new(Collect::default());
    let mut l = MailListener::bind(0, options(), sink).await.expect("bind");
    let reach = ContainerReach {
        // TEST-NET-2 is on no interface; loopback and unspecified are never
        // listened on as gateways.
        binds: vec![
            Ipv4Addr::new(198, 51, 100, 7),
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::UNSPECIFIED,
        ],
        peers: Vec::new(),
        socket: None,
    };
    assert!(l.add_gateways(&reach).is_empty());
    assert!(l.gateways().is_empty());
    // The loopback listener still works.
    let mut c = Client::connect(l.port()).await;
    let mut line = String::new();
    c.rd.read_line(&mut line).await.expect("greeting");
    assert!(line.starts_with("220 "), "{line}");
    l.stop().await;
}

#[test]
fn loopback_peers_only_on_the_loopback_socket() {
    assert!(Peers::Loopback.admits(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(!Peers::Loopback.admits(IpAddr::V4(Ipv4Addr::new(172, 17, 0, 2))));
    let gw = Peers::Containers(Arc::default());
    assert!(!gw.admits(IpAddr::V4(Ipv4Addr::LOCALHOST)));
}

/// Sends one message over the containers' Unix socket at `path`; the
/// replies, in one string.
async fn send_over_unix(path: &Path, extra: &[u8]) -> String {
    let s = tokio::net::UnixStream::connect(path)
        .await
        .expect("connect");
    let (rd, mut wr) = s.into_split();
    let mut rd = BufReader::new(rd);
    wr.write_all(extra).await.expect("write");
    wr.write_all(MESSAGE).await.expect("write");
    wr.write_all(b"QUIT\r\n").await.expect("write");
    let mut all = String::new();
    while tokio::time::timeout(Duration::from_secs(10), rd.read_line(&mut all))
        .await
        .expect("in time")
        .expect("read")
        > 0
    {}
    all
}

fn socket_reach(path: &Path) -> ContainerReach {
    ContainerReach {
        socket: Some(path.to_path_buf()),
        ..ContainerReach::default()
    }
}

#[tokio::test]
async fn the_containers_socket_keeps_mail_and_is_owner_only() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join(super::super::gateway::MAIL_SOCKET);
    let sink = Arc::new(Collect::default());
    let mut l = MailListener::bind(0, options(), Arc::clone(&sink))
        .await
        .expect("bind");
    assert!(
        l.add_gateways(&socket_reach(&path)).is_empty(),
        "no TCP gateway"
    );
    assert_eq!(l.socket(), Some(path.as_path()));
    let meta = std::fs::symlink_metadata(&path).expect("socket");
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    // Asked again (a restart of an instance): still the one socket.
    l.add_gateways(&socket_reach(&path));

    let said = send_over_unix(&path, b"").await;
    assert!(said.starts_with("220 "), "{said}");
    assert!(said.contains("\r\n221 "), "{said}");
    let got = sink.taken();
    assert_eq!(got.len(), 1, "{said}");
    assert_eq!(got[0].to, ["client@example.com"]);

    // The loopback listener is unchanged.
    let mut c = Client::connect(l.port()).await;
    assert_eq!(c.reply().await, "220");
    l.stop().await;
    assert!(!path.exists(), "socket removed on stop");
}

#[tokio::test]
async fn the_containers_socket_refuses_a_browser_post_like_loopback() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("s.sock");
    let sink = Arc::new(Collect::default());
    let mut l = MailListener::bind(0, options(), Arc::clone(&sink))
        .await
        .expect("bind");
    l.add_gateways(&socket_reach(&path));
    let said = send_over_unix(&path, b"POST / HTTP/1.1\r\nHost: x\r\n\r\n").await;
    assert!(said.contains("421"), "{said}");
    assert!(sink.taken().is_empty());
    drop(l);
    assert!(!path.exists(), "socket removed on drop");
}

#[tokio::test]
async fn a_stale_socket_or_link_is_replaced_and_a_file_is_left_alone() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // A socket left by a crash.
    let stale = tmp.path().join("stale.sock");
    drop(std::os::unix::net::UnixListener::bind(&stale).expect("stale"));
    assert!(stale.exists());
    let sink = Arc::new(Collect::default());
    let mut l = MailListener::bind(0, options(), Arc::clone(&sink))
        .await
        .expect("bind");
    l.add_gateways(&socket_reach(&stale));
    assert_eq!(l.socket(), Some(stale.as_path()));
    assert!(send_over_unix(&stale, b"").await.contains("221"));
    l.stop().await;

    // A link (e.g. put there from inside a container): the link goes, its
    // target stays.
    let target = tmp.path().join("target.txt");
    std::fs::write(&target, "keep").expect("write");
    let link = tmp.path().join("link.sock");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");
    let mut l = MailListener::bind(0, options(), Arc::clone(&sink))
        .await
        .expect("bind");
    l.add_gateways(&socket_reach(&link));
    assert_eq!(l.socket(), Some(link.as_path()));
    assert_eq!(std::fs::read_to_string(&target).expect("read"), "keep");
    l.stop().await;

    // A plain file: refused, kept.
    let file = tmp.path().join("file.sock");
    std::fs::write(&file, "mine").expect("write");
    let mut l = MailListener::bind(0, options(), sink).await.expect("bind");
    l.add_gateways(&socket_reach(&file));
    assert_eq!(l.socket(), None);
    assert_eq!(std::fs::read_to_string(&file).expect("read"), "mine");
    l.stop().await;
    assert!(file.exists(), "a file is never removed");
}
