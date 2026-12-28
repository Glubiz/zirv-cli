//! The owner side: serves `<state>/s/c<pid>.sock`, grants class A to a verified peer and runs its
//! ops against the dashboard loop through the remote command path.
//!
//! The handshake, per connection: `hello` (2 s) -> uid and pid from the socket -> a random id sent
//! to the peer and a nonce POSTed to THIS dashboard's own web port (the literal 127.0.0.1, never
//! a port the peer names) -> the peer must echo the nonce within the budget -> `trust::decide`
//! over uid, pid, echo, ancestry, exe and start stamp -> `granted`. Anything else is `refused`
//! and the connection closes. Every wait is bounded; none of this runs on the dashboard loop.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use super::super::super::api::transport::{Connection, Endpoint, Listener, server_uid};
use super::super::super::sessions;
use super::super::super::state::StateDir;
use super::super::commands::{CommandSender, Refusal, RefusalKind, Reply};
use super::super::web::auth::constant_time_eq;
use super::super::web::bridge::{Bridge, PumpEnd, Pumped, Wait};
use super::super::web::server::{Slot, valid_short};
use super::super::web::view::ApprovalIn;
use super::wire::{self, ClientMsg, OwnerMsg};
use super::{Checks, trust};

const ACCEPT_POLL: Duration = Duration::from_millis(25);
const MAX_CONNECTIONS: usize = 16;
const MAX_HANDSHAKES: usize = 4;
/// Live screens at once, so watches never take the slots feeds and commands need.
const MAX_WATCHES: usize = 4;
const HELLO_WAIT: Duration = Duration::from_secs(2);
const OP_WAIT: Duration = Duration::from_secs(2);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const REPLY_WAIT: Duration = Duration::from_secs(3);
const POST_CONNECT: Duration = Duration::from_millis(500);
const POST_IO: Duration = Duration::from_secs(1);
/// From the challenge line to the echo, the relay POST included.
#[cfg(not(test))]
const ECHO_BUDGET: Duration = Duration::from_secs(2);
#[cfg(test)]
const ECHO_BUDGET: Duration = Duration::from_millis(600);
#[cfg(not(test))]
const PING_EVERY: Duration = Duration::from_secs(2);
#[cfg(test)]
const PING_EVERY: Duration = Duration::from_millis(200);

struct Serve {
    port: u16,
    sender: CommandSender,
    board: Arc<Bridge>,
    checks: Checks,
    own_uid: Option<u32>,
    /// Pids of live registry records that are a supervised child (`owner_pid != pid`): they can
    /// only make a peer's ancestry fail, never pass.
    agent_pids: Mutex<Arc<HashSet<u32>>>,
    stop: AtomicBool,
    connections: AtomicUsize,
    handshakes: AtomicUsize,
    watches: AtomicUsize,
}

/// Counts one live connection thread, whatever way it ends.
struct Held(Arc<Serve>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Registry pids that are a supervised child may only make a peer's ancestry fail.
pub(in crate::commands::ctx) fn supervised_child_pids(
    registry: &[(sessions::Record, sessions::Liveness)],
) -> HashSet<u32> {
    registry
        .iter()
        .filter(|(record, liveness)| {
            *liveness == sessions::Liveness::Live && record.owner_pid != Some(record.pid)
        })
        .map(|(record, _)| record.pid)
        .collect()
}

pub(in crate::commands::ctx) struct ControlServer {
    serve: Arc<Serve>,
    /// Kept so the socket file is unlinked when the server drops, after the accept thread ended.
    _listener: Arc<Listener>,
    accept: Option<JoinHandle<()>>,
}

impl ControlServer {
    /// Binds `c<pid>.sock` and starts accepting. `board` carries what feeds read (the approvals
    /// document); `port` is this dashboard's own effective web port.
    pub(in crate::commands::ctx) fn start(
        state: &StateDir,
        pid: u32,
        port: u16,
        sender: CommandSender,
        board: Arc<Bridge>,
        checks: Checks,
    ) -> Result<Self, String> {
        if !cfg!(unix) {
            return Err("control sockets are not available on this platform yet".to_string());
        }
        let listener = Listener::bind(&Endpoint::for_control(state, pid))
            .map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let listener = Arc::new(listener);
        let serve = Arc::new(Serve {
            port,
            sender,
            board,
            checks,
            own_uid: server_uid(),
            agent_pids: Mutex::new(Arc::new(HashSet::new())),
            stop: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            handshakes: AtomicUsize::new(0),
            watches: AtomicUsize::new(0),
        });
        let accept = {
            let serve = Arc::clone(&serve);
            let listener = Arc::clone(&listener);
            std::thread::Builder::new()
                .name("zirv-control-accept".to_string())
                .spawn(move || accept_loop(&listener, &serve))
                .map_err(|error| error.to_string())?
        };
        Ok(Self {
            serve,
            _listener: listener,
            accept: Some(accept),
        })
    }

    /// The registry's supervised-child pids, refreshed by the loop after each facts refresh.
    pub(in crate::commands::ctx) fn set_agent_pids(&self, pids: HashSet<u32>) {
        if let Ok(mut held) = self.serve.agent_pids.lock() {
            *held = Arc::new(pids);
        }
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        self.serve.stop.store(true, Ordering::SeqCst);
        self.serve.board.stop();
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

/// Polls rather than blocks, so stopping needs neither a wake-up connection to a path that may
/// have been unlinked or squatted, nor an unbounded join.
fn accept_loop(listener: &Listener, serve: &Arc<Serve>) {
    loop {
        if serve.stop.load(Ordering::SeqCst) {
            return;
        }
        let connection = match listener.try_accept() {
            Ok(Some(connection)) => connection,
            Ok(None) | Err(_) => {
                std::thread::sleep(ACCEPT_POLL);
                continue;
            }
        };
        if serve.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            serve.connections.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let held = Held(Arc::clone(serve));
        let spawned = std::thread::Builder::new()
            .name("zirv-control-conn".to_string())
            .spawn(move || handle(&held.0, connection));
        // A failed spawn drops the closure and its `Held`, which gives the slot back.
        drop(spawned);
    }
}

fn read_msg(connection: &mut Connection) -> Option<ClientMsg> {
    let line = connection
        .read_line_max(wire::MAX_CLIENT_LINE)
        .ok()
        .flatten()?;
    wire::parse_client(&line)
}

fn handle(serve: &Serve, mut connection: Connection) {
    connection.set_write_timeout(Some(WRITE_TIMEOUT));
    connection.set_read_deadline(Some(HELLO_WAIT));
    // A probe that connects and says nothing (or the wrong thing) never gets a challenge.
    let Some(ClientMsg::Hello { v: wire::VERSION }) = read_msg(&mut connection) else {
        return;
    };
    let granted = match Slot::take(&serve.handshakes, MAX_HANDSHAKES) {
        Some(_slot) => grant(serve, &mut connection),
        None => Err(wire::BUSY),
    };
    if let Err(reason) = granted {
        let _ = connection.write_frame(&OwnerMsg::Refused {
            reason: reason.to_string(),
        });
        return;
    }
    connection.set_read_deadline(Some(OP_WAIT));
    let Some(op) = read_msg(&mut connection) else {
        return;
    };
    match op {
        ClientMsg::Feed => feed(serve, &mut connection),
        ClientMsg::Watch { short } => watch(serve, &mut connection, &short),
        op => run(serve, &mut connection, op),
    }
}

fn grant(serve: &Serve, connection: &mut Connection) -> Result<(), &'static str> {
    let peer = connection.peer();
    let (Some(uid), Some(pid)) = (peer.uid, peer.pid) else {
        return Err("unknown peer");
    };
    if serve.own_uid != Some(uid) {
        return Err("another or unknown user");
    }
    let start0 = (serve.checks.start)(pid).ok_or("unreadable peer process")?;
    let id = random_hex().ok_or("no randomness")?;
    let nonce = random_hex().ok_or("no randomness")?;
    connection.set_read_deadline(Some(ECHO_BUDGET));
    connection
        .write_frame(&OwnerMsg::Challenge { id: id.clone() })
        .map_err(|_| wire::WRITE_FAILED)?;
    if !post_challenge(serve.port, &id, &nonce) {
        return Err(wire::NO_CHALLENGE_POST);
    }
    let echo_ok = matches!(
        read_msg(connection),
        Some(ClientMsg::Echo { nonce: echoed }) if constant_time_eq(echoed.as_bytes(), nonce.as_bytes())
    );
    let agents = serve
        .agent_pids
        .lock()
        .map(|held| Arc::clone(&held))
        .unwrap_or_default();
    trust::decide(&trust::Facts {
        peer_uid: Some(uid),
        own_uid: serve.own_uid,
        peer_pid: Some(pid),
        echo_ok,
        ancestry_clean: (serve.checks.ancestry)(pid, &agents),
        peer_same_exe: (serve.checks.same_exe)(pid) == Some(true),
        same_start: (serve.checks.start)(pid) == Some(start0),
    })?;
    connection
        .write_frame(&OwnerMsg::Granted)
        .map_err(|_| wire::WRITE_FAILED)
}

fn random_hex() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Leaves `nonce` at this dashboard's own web server: literal v4 loopback, our configured port,
/// no Origin. True only for a 204.
fn post_challenge(port: u16, id: &str, nonce: &str) -> bool {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, POST_CONNECT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(POST_IO));
    let _ = stream.set_write_timeout(Some(POST_IO));
    let body = format!(r#"{{"id":"{id}","nonce":"{nonce}"}}"#);
    let request = format!(
        "POST /api/control/challenge HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut status = [0u8; 12];
    stream.read_exact(&mut status).is_ok() && &status == b"HTTP/1.1 204"
}

/// One send, interrupt or approve: queued for the loop as a remote command, then one reply.
fn run(serve: &Serve, connection: &mut Connection, op: ClientMsg) {
    let peer_pid = connection.peer().pid.unwrap_or_default();
    let reply =
        match wire::command(op).and_then(|command| serve.sender.submit_remote(command, peer_pid)) {
            Err(refusal) => wire::reply(&Err(refusal)),
            Ok(outcome) => match outcome.recv_timeout(REPLY_WAIT) {
                Ok(outcome) => wire::reply(&outcome),
                // The command stays queued and may still run.
                Err(RecvTimeoutError::Timeout) => wire::pending(),
                Err(RecvTimeoutError::Disconnected) => wire::reply(&Err(Refusal {
                    kind: RefusalKind::Unavailable,
                    message: "the dashboard stopped before answering".to_string(),
                })),
            },
        };
    let _ = connection.write_frame(&reply);
}

/// Streams one web-on pane's screen until it leaves, the server stops or a write fails.
fn watch(serve: &Serve, connection: &mut Connection, short: &str) {
    let refuse = |connection: &mut Connection, kind: RefusalKind, message: &str| {
        let message = message.to_string();
        let _ = connection.write_frame(&wire::reply(&Err(Refusal { kind, message })));
    };
    let Some(_slot) = Slot::take(&serve.watches, MAX_WATCHES) else {
        return refuse(
            connection,
            RefusalKind::Unavailable,
            "too many live screens",
        );
    };
    if !valid_short(short) {
        return refuse(connection, RefusalKind::BadRequest, "not a valid session");
    }
    if !serve.board.is_own(short) {
        return refuse(
            connection,
            RefusalKind::NotFound,
            "no such session on this dashboard",
        );
    }
    let peer_pid = connection.peer().pid.unwrap_or_default();
    serve.board.announce_watch(short, peer_pid);
    let accepted = wire::reply(&Ok(Reply::Accepted("watching".to_string())));
    if connection.write_frame(&accepted).is_err() {
        return;
    }
    let end = serve.board.pump_screen(short, PING_EVERY, |pumped| {
        let msg = match pumped {
            // Ending is honest: skipping would leave a stale screen that looks live.
            Pumped::Frame(frame) if frame.len() > wire::MAX_SCREEN_FRAME => {
                let _ = connection.write_frame(&OwnerMsg::TooLarge);
                return false;
            }
            Pumped::Frame(frame) => OwnerMsg::Screen {
                frame: frame.to_string(),
            },
            Pumped::Ping => OwnerMsg::Ping,
        };
        connection.write_frame(&msg).is_ok()
    });
    if end == PumpEnd::Ended {
        let _ = connection.write_frame(&OwnerMsg::Ended);
    }
}

/// Pushes the held approvals: the current document at once, again on every change, and a ping
/// while idle so a dead peer is noticed within a write.
fn feed(serve: &Serve, connection: &mut Connection) {
    connection.set_read_deadline(None);
    let items = |json: &str| serde_json::from_str::<Vec<ApprovalIn>>(json).unwrap_or_default();
    let (mut seen, first) = serve
        .board
        .overview()
        .map_or((0, Vec::new()), |(version, json)| (version, items(&json)));
    if connection
        .write_frame(&OwnerMsg::Approvals { items: first })
        .is_err()
    {
        return;
    }
    loop {
        let sent = match serve.board.wait_overview(seen, PING_EVERY) {
            Wait::New(version, json) => {
                seen = version;
                connection.write_frame(&OwnerMsg::Approvals {
                    items: items(&json),
                })
            }
            Wait::Timeout => connection.write_frame(&OwnerMsg::Ping),
            Wait::Stopped => return,
        };
        if sent.is_err() || serve.stop.load(Ordering::SeqCst) {
            return;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::mpsc;
    use std::time::Instant;

    use super::super::super::super::api::transport;
    use super::super::super::commands::{self, CommandReceiver, WebCommand};
    use super::super::checks;
    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn sock_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("cs")
            .tempdir_in(std::env::temp_dir())
            .expect("tmp")
    }

    /// A stand-in for the hosting dashboard's web server: records the `{id, nonce}` it is POSTed
    /// and answers with `status`.
    struct Relay {
        port: u16,
        posts: mpsc::Receiver<(String, String)>,
        done: Arc<AtomicBool>,
    }

    impl Relay {
        fn new(status: &'static str) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let (tx, posts) = mpsc::channel();
            let done = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&done);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if flag.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(mut stream) = stream else { continue };
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 512];
                    while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => raw.extend_from_slice(&buf[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    let body = text.split("\r\n\r\n").nth(1).unwrap_or_default();
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
                        let field =
                            |name: &str| value[name].as_str().unwrap_or_default().to_string();
                        let _ = tx.send((field("id"), field("nonce")));
                    }
                    assert!(
                        !text.to_ascii_lowercase().contains("\r\norigin:"),
                        "no Origin"
                    );
                    let _ = stream.write_all(
                        format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n").as_bytes(),
                    );
                }
            });
            Self { port, posts, done }
        }
    }

    impl Drop for Relay {
        fn drop(&mut self) {
            self.done.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
        }
    }

    /// Field order is drop order: the server must go before the directory its socket lives in.
    struct Rig {
        state: StateDir,
        pid: u32,
        server: ControlServer,
        rx: CommandReceiver,
        board: Arc<Bridge>,
        relay: Relay,
        _dir: tempfile::TempDir,
    }

    fn rig(pid: u32, relay: Relay, checks: Checks) -> Rig {
        let dir = sock_dir();
        let state = StateDir::from_root(dir.path().to_path_buf());
        let (sender, rx) = commands::channel();
        let board = Arc::new(Bridge::default());
        let server =
            ControlServer::start(&state, pid, relay.port, sender, Arc::clone(&board), checks)
                .expect("start");
        Rig {
            _dir: dir,
            state,
            pid,
            server,
            rx,
            board,
            relay,
        }
    }

    fn dial(rig: &Rig) -> Connection {
        let connection =
            transport::connect(&Endpoint::for_control(&rig.state, rig.pid)).expect("connect");
        connection.set_read_deadline(Some(WAIT));
        connection
    }

    fn frame(connection: &mut Connection) -> Option<OwnerMsg> {
        connection.read_frame().ok().flatten()
    }

    /// Says hello and returns the challenge id.
    fn hello(connection: &mut Connection) -> String {
        connection
            .write_frame(&ClientMsg::Hello { v: wire::VERSION })
            .expect("hello");
        match frame(connection) {
            Some(OwnerMsg::Challenge { id }) => id,
            other => panic!("expected a challenge, got {other:?}"),
        }
    }

    /// The whole handshake as a faithful host; the reply to the echo.
    fn handshake(rig: &Rig, connection: &mut Connection) -> Option<OwnerMsg> {
        let id = hello(connection);
        let (posted, nonce) = rig
            .relay
            .posts
            .recv_timeout(WAIT)
            .expect("the relay was posted");
        assert_eq!(posted, id);
        connection
            .write_frame(&ClientMsg::Echo { nonce })
            .expect("echo");
        frame(connection)
    }

    fn send_op() -> ClientMsg {
        ClientMsg::Send {
            short: "abcd1234".to_string(),
            text: "hi".to_string(),
        }
    }

    fn watch_op(short: &str) -> ClientMsg {
        ClientMsg::Watch {
            short: short.to_string(),
        }
    }

    /// A granted connection that has asked to watch `short`, and the owner's answer.
    fn watching(rig: &Rig, short: &str) -> (Connection, Option<OwnerMsg>) {
        let mut connection = dial(rig);
        assert_eq!(handshake(rig, &mut connection), Some(OwnerMsg::Granted));
        connection.write_frame(&watch_op(short)).expect("watch");
        let reply = frame(&mut connection);
        (connection, reply)
    }

    fn status_of(reply: Option<OwnerMsg>) -> (String, Option<String>) {
        match reply {
            Some(OwnerMsg::Reply { status, kind, .. }) => (status, kind),
            other => panic!("expected a reply, got {other:?}"),
        }
    }

    fn accepted() -> (String, Option<String>) {
        ("accepted".to_string(), None)
    }

    fn refused(kind: &str) -> (String, Option<String>) {
        ("refused".to_string(), Some(kind.to_string()))
    }

    fn own(rig: &Rig, short: &str) {
        rig.board.set_own([short.to_string()].into_iter().collect());
    }

    /// The next message that is not a keep-alive.
    fn after_pings(connection: &mut Connection) -> Option<OwnerMsg> {
        loop {
            match frame(connection) {
                Some(OwnerMsg::Ping) => {}
                other => return other,
            }
        }
    }

    fn wait_watched(rig: &Rig) {
        let deadline = Instant::now() + WAIT;
        while rig.board.watched(Instant::now()).is_empty() {
            assert!(Instant::now() < deadline, "never watched");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn screen(text: &str) -> Option<OwnerMsg> {
        Some(OwnerMsg::Screen {
            frame: text.to_string(),
        })
    }

    #[test]
    fn a_granted_watch_streams_frames_and_ends_when_the_pane_leaves() {
        let rig = rig(4_100_030, Relay::new("204 No Content"), checks(true));
        own(&rig, "abcd1234");
        let (mut c, reply) = watching(&rig, "abcd1234");
        assert_eq!(status_of(reply), accepted());
        wait_watched(&rig);
        rig.board.publish_screen("abcd1234", "one".to_string());
        assert_eq!(after_pings(&mut c), screen("one"));
        assert_eq!(frame(&mut c), Some(OwnerMsg::Ping), "pings while idle");
        rig.board.set_own(HashSet::new());
        assert_eq!(after_pings(&mut c), Some(OwnerMsg::Ended));
        assert_eq!(frame(&mut c), None, "then closed");
    }

    #[test]
    fn a_remote_watch_raises_exactly_one_notice() {
        let rig = rig(4_100_031, Relay::new("204 No Content"), checks(true));
        own(&rig, "abcd1234");
        let mut notices = Vec::new();
        commands::note_remote_screens(&rig.board, &mut notices);
        assert!(notices.is_empty(), "nothing before a watch");
        let (mut c, reply) = watching(&rig, "abcd1234");
        assert_eq!(status_of(reply), accepted());
        for text in ["one", "two", "three"] {
            wait_watched(&rig);
            rig.board.publish_screen("abcd1234", text.to_string());
            assert_eq!(after_pings(&mut c), screen(text));
            commands::note_remote_screens(&rig.board, &mut notices);
        }
        let texts: Vec<&str> = notices.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(
            texts,
            [format!(
                "web: screen of abcd1234 opened by dashboard pid {}",
                std::process::id()
            )]
        );
    }

    #[test]
    fn a_watch_for_a_pane_that_is_not_web_on_is_refused() {
        let rig = rig(4_100_032, Relay::new("204 No Content"), checks(true));
        for (short, kind) in [("abcd1234", "not_found"), ("../x", "bad_request")] {
            let (mut c, reply) = watching(&rig, short);
            assert_eq!(status_of(reply), refused(kind), "{short}");
            assert_eq!(frame(&mut c), None, "closed");
        }
        assert!(rig.board.watched(Instant::now()).is_empty());
        assert!(rig.board.take_opened().is_empty(), "nothing to announce");
        assert_eq!(rig.rx.pending(), None);
    }

    #[test]
    fn watches_are_capped_and_ops_still_get_through() {
        let rig = rig(4_100_033, Relay::new("204 No Content"), checks(true));
        own(&rig, "abcd1234");
        let held: Vec<Connection> = (0..MAX_WATCHES)
            .map(|_| {
                let (connection, reply) = watching(&rig, "abcd1234");
                assert_eq!(status_of(reply), accepted());
                connection
            })
            .collect();
        let (_over, reply) = watching(&rig, "abcd1234");
        assert_eq!(status_of(reply), refused("unavailable"));
        let mut c = dial(&rig);
        assert_eq!(handshake(&rig, &mut c), Some(OwnerMsg::Granted));
        c.write_frame(&send_op()).expect("op");
        let deadline = Instant::now() + WAIT;
        while !rig.rx.answer_next(|_| Ok(Reply::Done("typed".to_string()))) {
            assert!(Instant::now() < deadline, "the send never arrived");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(held);
    }

    #[test]
    fn an_oversized_frame_is_not_sent_and_ends_the_watch() {
        let rig = rig(4_100_034, Relay::new("204 No Content"), checks(true));
        own(&rig, "abcd1234");
        let (mut c, reply) = watching(&rig, "abcd1234");
        assert_eq!(status_of(reply), accepted());
        wait_watched(&rig);
        rig.board
            .publish_screen("abcd1234", "x".repeat(wire::MAX_SCREEN_FRAME + 1));
        assert_eq!(after_pings(&mut c), Some(OwnerMsg::TooLarge));
        assert_eq!(frame(&mut c), None, "then closed");
    }

    #[test]
    fn a_frame_of_exactly_the_cap_is_sent_even_fully_escaped() {
        let rig = rig(4_100_036, Relay::new("204 No Content"), checks(true));
        own(&rig, "abcd1234");
        let (mut c, reply) = watching(&rig, "abcd1234");
        assert_eq!(status_of(reply), accepted());
        wait_watched(&rig);
        let worst = "\"".repeat(wire::MAX_SCREEN_FRAME);
        rig.board.publish_screen("abcd1234", worst.clone());
        // Read as a host does: the line is past the default cap.
        let message = loop {
            let line = c
                .read_line_max(wire::MAX_SCREEN_LINE)
                .expect("read")
                .expect("a line");
            match serde_json::from_str(line.trim()).expect("json") {
                OwnerMsg::Ping => {}
                other => break Some(other),
            }
        };
        assert_eq!(message, screen(&worst));
    }

    #[test]
    fn a_watcher_that_stops_reading_is_cut_off_and_frees_its_slot() {
        let rig = rig(4_100_035, Relay::new("204 No Content"), checks(true));
        own(&rig, "abcd1234");
        let (_unread, reply) = watching(&rig, "abcd1234");
        assert_eq!(status_of(reply), accepted());
        wait_watched(&rig);
        let big = "x".repeat(200 * 1024);
        let held = || rig.server.serve.watches.load(Ordering::SeqCst);
        assert_eq!(held(), 1);
        // A write that got partway reports success once, so the cut can take two timeouts.
        let deadline = Instant::now() + WRITE_TIMEOUT * 2 + Duration::from_secs(2);
        while held() != 0 {
            assert!(Instant::now() < deadline, "the slot was never freed");
            let started = Instant::now();
            rig.board.publish_screen("abcd1234", big.clone());
            assert!(started.elapsed() < Duration::from_millis(50));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// After a refusal the connection serves nothing: a send is dropped and nothing is queued.
    fn assert_no_a(rig: &Rig, connection: &mut Connection) {
        let _ = connection.write_frame(&send_op());
        assert_eq!(frame(connection), None, "closed");
        assert_eq!(rig.rx.pending(), None, "nothing reached the loop");
    }

    #[test]
    fn a_peer_that_cannot_echo_the_port_nonce_gets_no_a() {
        // No listener on the port.
        let closed = {
            let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            probe.local_addr().expect("addr").port()
        };
        let mut relay = Relay::new("204 No Content");
        relay.port = closed;
        let rig1 = rig(4_100_001, relay, checks(true));
        let mut c = dial(&rig1);
        hello(&mut c);
        assert!(matches!(frame(&mut c), Some(OwnerMsg::Refused { .. })));
        assert_no_a(&rig1, &mut c);

        // A wrong nonce.
        let rig2 = rig(4_100_002, Relay::new("204 No Content"), checks(true));
        let mut c = dial(&rig2);
        let id = hello(&mut c);
        let (posted, _) = rig2.relay.posts.recv_timeout(WAIT).expect("posted");
        assert_eq!(posted, id);
        c.write_frame(&ClientMsg::Echo {
            nonce: "0".repeat(32),
        })
        .expect("echo");
        assert!(matches!(frame(&mut c), Some(OwnerMsg::Refused { .. })));
        assert_no_a(&rig2, &mut c);

        // An echo after the budget.
        let rig3 = rig(4_100_003, Relay::new("204 No Content"), checks(true));
        let mut c = dial(&rig3);
        hello(&mut c);
        let (_, nonce) = rig3.relay.posts.recv_timeout(WAIT).expect("posted");
        std::thread::sleep(ECHO_BUDGET + Duration::from_millis(300));
        let _ = c.write_frame(&ClientMsg::Echo { nonce });
        assert!(
            matches!(frame(&mut c), Some(OwnerMsg::Refused { .. }) | None),
            "no grant"
        );
        assert_no_a(&rig3, &mut c);

        // A relay that answers 500.
        let rig4 = rig(
            4_100_004,
            Relay::new("500 Internal Server Error"),
            checks(true),
        );
        let mut c = dial(&rig4);
        hello(&mut c);
        assert!(matches!(frame(&mut c), Some(OwnerMsg::Refused { .. })));
        assert_no_a(&rig4, &mut c);
    }

    #[test]
    fn a_probe_that_sends_nothing_triggers_no_challenge() {
        let rig = rig(4_100_005, Relay::new("204 No Content"), checks(true));
        let mut probe = dial(&rig);
        probe.set_read_deadline(Some(Duration::from_millis(400)));
        assert_eq!(frame(&mut probe), None, "no challenge line");
        assert!(rig.relay.posts.try_recv().is_err(), "nothing was POSTed");
        // A wrong first message is no hello either.
        let mut wrong = dial(&rig);
        wrong.write_frame(&send_op()).expect("write");
        assert_eq!(frame(&mut wrong), None);
        assert!(
            rig.relay
                .posts
                .recv_timeout(Duration::from_millis(300))
                .is_err()
        );
    }

    fn live_connections(rig: &Rig) -> usize {
        rig.server.serve.connections.load(Ordering::SeqCst)
    }

    #[test]
    fn a_stalled_or_trickling_peer_is_cut_off_and_frees_its_slot() {
        let rig = rig(4_100_012, Relay::new("204 No Content"), checks(true));
        // Half a hello line, then silence.
        let mut half = dial(&rig);
        half.set_read_deadline(Some(Duration::from_secs(5)));
        half.write_raw(br#"{"op":"hel"#).expect("write");
        // One byte at a time, never a newline: the deadline covers the whole line.
        let mut trickle = dial(&rig);
        trickle.set_read_deadline(Some(Duration::from_secs(5)));
        let started = Instant::now();
        while started.elapsed() < HELLO_WAIT + Duration::from_millis(600) {
            if trickle.write_raw(b" ").is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(frame(&mut half), None, "closed without a challenge");
        assert!(rig.relay.posts.try_recv().is_err(), "nothing was POSTed");
        assert!(
            started.elapsed() < HELLO_WAIT + Duration::from_secs(2),
            "cut off near the hello deadline"
        );
        let deadline = Instant::now() + WAIT;
        while live_connections(&rig) != 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            live_connections(&rig),
            0,
            "no thread or slot is left pinned"
        );
        // And a faithful peer still gets through afterwards.
        let mut c = dial(&rig);
        assert_eq!(handshake(&rig, &mut c), Some(OwnerMsg::Granted));
    }

    #[test]
    fn a_granted_peer_that_never_sends_an_op_is_closed() {
        let rig = rig(4_100_013, Relay::new("204 No Content"), checks(true));
        let mut c = dial(&rig);
        assert_eq!(handshake(&rig, &mut c), Some(OwnerMsg::Granted));
        let started = Instant::now();
        assert_eq!(frame(&mut c), None, "closed without an op");
        assert!(started.elapsed() < OP_WAIT + Duration::from_secs(2));
        assert_eq!(rig.rx.pending(), None);
    }

    #[test]
    fn a_granted_peer_reaches_the_loop_through_the_remote_path() {
        let rig = rig(4_100_006, Relay::new("204 No Content"), checks(true));
        let mut c = dial(&rig);
        assert_eq!(handshake(&rig, &mut c), Some(OwnerMsg::Granted));
        c.write_frame(&send_op()).expect("op");
        let deadline = Instant::now() + WAIT;
        let mut seen = None;
        while Instant::now() < deadline {
            let answered = rig.rx.answer_next(|command| {
                seen = Some(command.clone());
                Ok(Reply::Done("typed".to_string()))
            });
            if answered {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            seen,
            Some(WebCommand::Send {
                short: "abcd1234".to_string(),
                text: "hi".to_string()
            })
        );
        assert_eq!(
            frame(&mut c),
            Some(OwnerMsg::Reply {
                status: "done".to_string(),
                kind: None,
                message: "typed".to_string()
            })
        );
        // A refused op is a reply, not a command: stop never reaches the loop.
        let mut c = dial(&rig);
        assert_eq!(handshake(&rig, &mut c), Some(OwnerMsg::Granted));
        c.write_frame(&ClientMsg::Approve {
            short: "abcd1234".to_string(),
            conn: 1,
            decision: "allow_always".to_string(),
            digest: String::new(),
        })
        .expect("op");
        assert!(matches!(
            frame(&mut c),
            Some(OwnerMsg::Reply { ref status, .. }) if status == "refused"
        ));
        assert_eq!(rig.rx.pending(), None);
    }

    #[test]
    fn a_registry_agent_pid_or_tainted_ancestry_gets_no_a() {
        // Wiring only: the injected check decides, fed the registry's agent pids.
        let injected = Checks {
            ancestry: Arc::new(|pid, refused| !refused.contains(&pid)),
            same_exe: Arc::new(|_| Some(true)),
            start: Arc::new(|_| Some(1)),
        };
        let rig = rig(4_100_007, Relay::new("204 No Content"), injected);
        let mut c = dial(&rig);
        assert_eq!(handshake(&rig, &mut c), Some(OwnerMsg::Granted));
        rig.server
            .set_agent_pids([std::process::id()].into_iter().collect());
        let mut c = dial(&rig);
        assert!(matches!(
            handshake(&rig, &mut c),
            Some(OwnerMsg::Refused { .. })
        ));
        assert_no_a(&rig, &mut c);
        // A tainted ancestry and a non-zirv exe refuse the same way.
        let tainted = self::rig(4_100_008, Relay::new("204 No Content"), checks(false));
        let mut c = dial(&tainted);
        assert!(matches!(
            handshake(&tainted, &mut c),
            Some(OwnerMsg::Refused { .. })
        ));
        let not_zirv = Checks {
            same_exe: Arc::new(|_| Some(false)),
            ..checks(true)
        };
        let other = self::rig(4_100_009, Relay::new("204 No Content"), not_zirv);
        let mut c = dial(&other);
        assert!(matches!(
            handshake(&other, &mut c),
            Some(OwnerMsg::Refused { .. })
        ));
    }

    fn approval(conn: u64) -> ApprovalIn {
        ApprovalIn {
            conn,
            short: "abcd1234".to_string(),
            tool: "Bash".to_string(),
            preview: "ls".to_string(),
            released: false,
            command: "ls".to_string(),
            cwd: None,
            reason: None,
            outside_sandbox: false,
            digest: "d".to_string(),
            complete: true,
        }
    }

    #[test]
    fn the_feed_pushes_approvals_on_change_and_pings_while_idle() {
        let rig = rig(4_100_010, Relay::new("204 No Content"), checks(true));
        let mut c = dial(&rig);
        assert_eq!(handshake(&rig, &mut c), Some(OwnerMsg::Granted));
        c.write_frame(&ClientMsg::Feed).expect("feed");
        assert_eq!(frame(&mut c), Some(OwnerMsg::Approvals { items: vec![] }));
        rig.board
            .set_overview(serde_json::to_string(&[approval(7)]).expect("json"));
        let mut next = frame(&mut c);
        if next == Some(OwnerMsg::Ping) {
            next = frame(&mut c);
        }
        assert_eq!(
            next,
            Some(OwnerMsg::Approvals {
                items: vec![approval(7)]
            })
        );
        // Idle: a ping within a couple of intervals.
        let mut pinged = false;
        for _ in 0..3 {
            if frame(&mut c) == Some(OwnerMsg::Ping) {
                pinged = true;
                break;
            }
        }
        assert!(pinged, "pings while idle");
    }

    #[test]
    fn removing_the_socket_file_never_hangs_shutdown() {
        for squat in [false, true] {
            let rig = rig(
                4_100_020 + u32::from(squat),
                Relay::new("204 No Content"),
                checks(true),
            );
            let path = Endpoint::for_control(&rig.state, rig.pid)
                .path()
                .to_path_buf();
            std::fs::remove_file(&path).expect("unlink the socket");
            // Another same-user process may even take the name.
            let _squatter =
                squat.then(|| std::os::unix::net::UnixListener::bind(&path).expect("squat"));
            let Rig { server, .. } = rig;
            let (done, finished) = mpsc::channel();
            std::thread::spawn(move || {
                drop(server);
                let _ = done.send(());
            });
            assert!(
                finished.recv_timeout(Duration::from_secs(2)).is_ok(),
                "shutdown must return promptly (squatted: {squat})"
            );
        }
    }

    #[test]
    fn dropping_the_server_removes_the_socket_and_ends_its_threads() {
        let rig = rig(4_100_011, Relay::new("204 No Content"), checks(true));
        let mut c = dial(&rig);
        assert_eq!(handshake(&rig, &mut c), Some(OwnerMsg::Granted));
        c.write_frame(&ClientMsg::Feed).expect("feed");
        assert!(matches!(frame(&mut c), Some(OwnerMsg::Approvals { .. })));
        own(&rig, "abcd1234");
        let (mut screen, reply) = watching(&rig, "abcd1234");
        assert_eq!(status_of(reply), accepted());
        let path = Endpoint::for_control(&rig.state, rig.pid)
            .path()
            .to_path_buf();
        assert!(path.exists());
        let Rig { server, .. } = rig;
        drop(server);
        assert!(!path.exists(), "the socket file is gone");
        assert_eq!(after_pings(&mut screen), None, "the watch closes too");
        // The feed thread ended: its connection closes.
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            match frame(&mut c) {
                Some(OwnerMsg::Ping) | Some(OwnerMsg::Approvals { .. }) => {}
                other => {
                    assert_eq!(other, None);
                    return;
                }
            }
        }
        panic!("the feed connection never closed");
    }
}
