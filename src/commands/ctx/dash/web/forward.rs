//! The hosting dashboard's side of class-A control of other dashboards' panes: the challenge store
//! its keyless endpoint fills, and (below) the dialler that verifies an owner and forwards to it.
//! See `control_sock` for the protocol and `README.md` ("Web UI") for the trust boundaries.
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::super::super::api::transport::{self, Connection, Endpoint, server_uid};
use super::super::super::approvals;
use super::super::commands::{Refusal, RefusalKind, Reply};
use super::super::control_sock::Checks;
use super::super::control_sock::wire::{self, Answer, ClientMsg, OwnerMsg};
use super::StateDir;
use super::bridge::Bridge;
use super::control::is_json;
use super::screen;
use super::server::{Request, Shared, Slot, json_error, respond, valid_short};
use super::view::ApprovalIn;

/// How long a stored challenge can still be taken.
#[cfg(not(test))]
const CHALLENGE_TTL: Duration = Duration::from_secs(5);
#[cfg(test)]
const CHALLENGE_TTL: Duration = Duration::from_millis(300);

/// Challenges held at once; the oldest is evicted past it.
const MAX_CHALLENGES: usize = 32;

/// The challenge body is two 32-character hex strings in a small object.
const MAX_CHALLENGE_BODY: usize = 256;

/// Nonces owners posted to this server, keyed by challenge id. Write-only from the network: the
/// only reader is the dialling thread that holds the id, and nothing ever echoes a nonce.
#[derive(Default)]
pub(super) struct Challenges {
    entries: Mutex<VecDeque<(String, String, Instant)>>,
}

impl Challenges {
    pub(super) fn insert(&self, id: String, nonce: String) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let now = Instant::now();
        entries.retain(|(_, _, at)| now.duration_since(*at) < CHALLENGE_TTL);
        while entries.len() >= MAX_CHALLENGES {
            entries.pop_front();
        }
        entries.push_back((id, nonce, now));
    }

    /// The nonce stored for `id`, once: it is gone after this, and after the TTL.
    pub(super) fn take(&self, id: &str) -> Option<String> {
        let mut entries = self.entries.lock().ok()?;
        let index = entries.iter().position(|(stored, _, _)| stored == id)?;
        let (_, nonce, at) = entries.remove(index)?;
        (at.elapsed() < CHALLENGE_TTL).then_some(nonce)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.lock().map_or(0, |entries| entries.len())
    }
}

/// Dials at once, so the owner's challenge POST always finds a free HTTP connection slot.
const MAX_DIALS: usize = 4;
/// Other dashboards' screens streamed at once, across all owners.
const MAX_FOREIGN_SCREENS: usize = 4;
/// Owners with a feed at once.
const MAX_FEEDS: usize = 16;
const STEP_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(20);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// A forwarded command may wait for the owner's loop (3 s) before it answers `pending`.
const REPLY_WAIT: Duration = Duration::from_secs(5);
#[cfg(not(test))]
const FEED_DEADLINE: Duration = Duration::from_secs(6);
#[cfg(test)]
const FEED_DEADLINE: Duration = Duration::from_secs(1);
/// After an owner refused us, or after its socket failed.
const REFUSED_BACKOFF: Duration = Duration::from_secs(30);
const FAILED_BACKOFF: Duration = Duration::from_secs(5);
/// Held approvals taken from one owner (the hub's own cap is 32).
const MAX_ITEMS: usize = 32;
/// A held request's text is already capped to a few hundred columns; far past that is not ours.
const MAX_ITEM_BYTES: usize = 8 * 1024;

pub(super) struct DialError {
    reason: String,
    /// The owner (or its check) said no, as opposed to the socket failing.
    refused: bool,
}

impl DialError {
    fn refused(reason: &str) -> Self {
        Self {
            reason: reason.to_string(),
            refused: true,
        }
    }

    /// What the owner said when it would not serve: transient reasons are not a trust refusal.
    fn from_owner(reason: &str) -> Self {
        if [wire::BUSY, wire::WRITE_FAILED, wire::NO_CHALLENGE_POST].contains(&reason) {
            return Self::failed(reason);
        }
        Self::refused(reason)
    }

    fn failed(reason: impl ToString) -> Self {
        Self {
            reason: reason.to_string(),
            refused: false,
        }
    }
}

/// One open `watch` on an owner: its connection and the host's screen slot.
pub(super) struct Watching<'a> {
    connection: Connection,
    _slot: Slot<'a>,
}

/// The owner's next message, as the host may use it.
pub(super) enum Next {
    /// Re-cleaned and re-serialised here.
    Frame(String),
    Ping,
    Ended,
    /// The owner's screen is over the size it may send.
    TooLarge,
    /// Closed, silent, unexpected or a frame that failed the re-clean.
    Lost,
}

impl Watching<'_> {
    pub(super) fn next(&mut self) -> Next {
        self.connection.set_read_deadline(Some(FEED_DEADLINE));
        let line = self.connection.read_line_max(wire::MAX_SCREEN_LINE);
        let message = line
            .ok()
            .flatten()
            .and_then(|line| serde_json::from_str::<OwnerMsg>(line.trim()).ok());
        match message {
            Some(OwnerMsg::Screen { frame }) => {
                screen::clean_foreign(&frame).map_or(Next::Lost, Next::Frame)
            }
            Some(OwnerMsg::Ping) => Next::Ping,
            Some(OwnerMsg::Ended) => Next::Ended,
            Some(OwnerMsg::TooLarge) => Next::TooLarge,
            _ => Next::Lost,
        }
    }
}

enum Link {
    /// A feed runs (generation `epoch`); `trusted` once the owner granted it.
    Live {
        epoch: u64,
        trusted: bool,
        approvals: Vec<ApprovalIn>,
    },
    Backoff(Instant),
}

/// The other dashboards this host dials: one approvals feed per owner pid.
pub(super) struct Links {
    state: StateDir,
    challenges: Arc<Challenges>,
    bridge: Arc<Bridge>,
    checks: Checks,
    /// This dashboard's own pid: never dialled, whatever the registry says.
    me: u32,
    links: Mutex<HashMap<u32, Link>>,
    next_epoch: AtomicU64,
    dials: AtomicUsize,
    feeds: AtomicUsize,
    watches: AtomicUsize,
}

impl Links {
    pub(super) fn new(
        state: StateDir,
        challenges: Arc<Challenges>,
        bridge: Arc<Bridge>,
        checks: Checks,
        me: u32,
    ) -> Self {
        Self {
            state,
            challenges,
            bridge,
            checks,
            me,
            links: Mutex::new(HashMap::new()),
            next_epoch: AtomicU64::new(1),
            dials: AtomicUsize::new(0),
            feeds: AtomicUsize::new(0),
            watches: AtomicUsize::new(0),
        }
    }

    pub(super) fn me(&self) -> u32 {
        self.me
    }

    /// Whether `owner`'s feed is granted right now.
    pub(super) fn is_trusted(&self, owner: u32) -> bool {
        self.links
            .lock()
            .is_ok_and(|links| matches!(links.get(&owner), Some(Link::Live { trusted: true, .. })))
    }

    /// Keeps a feed for each of `owners` (the owners of the sessions the page shows) and drops
    /// the rest. A feed starts only for a pid other than this host's with a control socket file,
    /// and not while a backoff is running. Never blocks: dialling happens on its own thread.
    pub(super) fn sync(self: &Arc<Self>, owners: &HashSet<u32>) {
        if !cfg!(unix) || self.bridge.is_stopped() {
            return;
        }
        let Ok(mut links) = self.links.lock() else {
            return;
        };
        links.retain(|owner, _| owners.contains(owner));
        for &owner in owners {
            let free = match links.get(&owner) {
                None => true,
                Some(Link::Backoff(until)) => Instant::now() >= *until,
                Some(Link::Live { .. }) => false,
            };
            if !free || owner == self.me || owner == 0 || links.len() >= MAX_FEEDS {
                continue;
            }
            if !Endpoint::for_control(&self.state, owner).path().exists() {
                continue;
            }
            let epoch = self.next_epoch.fetch_add(1, Ordering::SeqCst);
            links.insert(
                owner,
                Link::Live {
                    epoch,
                    trusted: false,
                    approvals: Vec::new(),
                },
            );
            self.feeds.fetch_add(1, Ordering::SeqCst);
            let this = Arc::clone(self);
            let spawned = std::thread::Builder::new()
                .name("zirv-web-feed".to_string())
                .spawn(move || {
                    this.feed(owner, epoch);
                    this.feeds.fetch_sub(1, Ordering::SeqCst);
                });
            if spawned.is_err() {
                self.feeds.fetch_sub(1, Ordering::SeqCst);
                links.remove(&owner);
            }
        }
    }

    /// Runs `change` on the entry of this feed generation; false when the entry is gone or
    /// belongs to a newer feed, which ends the thread.
    fn update(&self, owner: u32, epoch: u64, change: impl FnOnce(&mut Link)) -> bool {
        let Ok(mut links) = self.links.lock() else {
            return false;
        };
        match links.get_mut(&owner) {
            Some(link) if matches!(&*link, Link::Live { epoch: g, .. } if *g == epoch) => {
                change(link);
                true
            }
            _ => false,
        }
    }

    fn feed(&self, owner: u32, epoch: u64) {
        let backoff = match self.dial(owner, &ClientMsg::Feed) {
            Err(error) if error.refused => REFUSED_BACKOFF,
            Err(_) => FAILED_BACKOFF,
            Ok(mut connection) => {
                let granted = self.update(owner, epoch, |link| {
                    if let Link::Live { trusted, .. } = link {
                        *trusted = true;
                    }
                });
                self.bridge.poke();
                if granted {
                    self.read_feed(&mut connection, owner, epoch);
                }
                FAILED_BACKOFF
            }
        };
        self.update(owner, epoch, |link| {
            *link = Link::Backoff(Instant::now() + backoff)
        });
        self.bridge.poke();
    }

    fn read_feed(&self, connection: &mut Connection, owner: u32, epoch: u64) {
        while !self.bridge.is_stopped() {
            connection.set_read_deadline(Some(FEED_DEADLINE));
            let alive = match connection.read_frame::<OwnerMsg>() {
                Ok(Some(OwnerMsg::Approvals { items })) => {
                    let kept = self.update(owner, epoch, |link| {
                        if let Link::Live { approvals, .. } = link {
                            *approvals = items;
                        }
                    });
                    self.bridge.poke();
                    kept
                }
                Ok(Some(OwnerMsg::Ping)) => self.update(owner, epoch, |_| {}),
                _ => false,
            };
            if !alive {
                return;
            }
        }
    }

    /// `owner`'s held approvals that are safe to show for `shorts`, the sessions the overview
    /// lists for that owner. An item for any other session, or one whose text a re-clean would
    /// change (control or invisible characters), is dropped: the owner is verified, not obeyed.
    pub(super) fn approvals_for(&self, owner: u32, shorts: &HashSet<&str>) -> Vec<ApprovalIn> {
        let Ok(links) = self.links.lock() else {
            return Vec::new();
        };
        let Some(Link::Live {
            trusted: true,
            approvals,
            ..
        }) = links.get(&owner)
        else {
            return Vec::new();
        };
        approvals
            .iter()
            .filter(|item| shorts.contains(item.short.as_str()) && item_is_clean(item))
            .take(MAX_ITEMS)
            .cloned()
            .collect()
    }

    /// Connects to `owner`'s control socket, verifies the OWNER before writing a byte (the state
    /// dir is writable by agents, so anything can squat the name), completes the challenge and
    /// sends `op`. `Ok` is a granted connection with `op` written.
    pub(super) fn dial(&self, owner: u32, op: &ClientMsg) -> Result<Connection, DialError> {
        if !cfg!(unix) {
            return Err(DialError::failed("not available on this platform"));
        }
        let _slot = Slot::take(&self.dials, MAX_DIALS).ok_or_else(|| DialError::failed("busy"))?;
        let mut connection = transport::connect(&Endpoint::for_control(&self.state, owner))
            .map_err(DialError::failed)?;
        let peer = connection.peer();
        if peer.pid != Some(owner) || peer.uid.is_none() || peer.uid != server_uid() {
            return Err(DialError::refused("the socket is not served by its owner"));
        }
        if (self.checks.same_exe)(owner) != Some(true) {
            return Err(DialError::refused(
                "the owner is not this dashboard's own zirv binary",
            ));
        }
        if !(self.checks.ancestry)(owner, &HashSet::new()) {
            return Err(DialError::refused("the owner runs under an agent"));
        }
        let start0 = (self.checks.start)(owner)
            .ok_or_else(|| DialError::refused("the owner process is unreadable"))?;
        connection.set_write_timeout(Some(WRITE_TIMEOUT));
        let io = DialError::failed;
        connection.set_read_deadline(Some(STEP_WAIT));
        connection
            .write_frame(&ClientMsg::Hello { v: wire::VERSION })
            .map_err(io)?;
        let id = match connection.read_frame().map_err(io)? {
            Some(OwnerMsg::Challenge { id }) => id,
            Some(OwnerMsg::Refused { reason }) => return Err(DialError::from_owner(&reason)),
            // A full owner just closes.
            None => return Err(DialError::failed("the owner closed the connection")),
            Some(_) => return Err(DialError::refused("no challenge")),
        };
        let deadline = Instant::now() + STEP_WAIT;
        let nonce = loop {
            if let Some(nonce) = self.challenges.take(&id) {
                break nonce;
            }
            if Instant::now() >= deadline {
                return Err(DialError::failed("the challenge never arrived"));
            }
            std::thread::sleep(POLL);
        };
        connection
            .write_frame(&ClientMsg::Echo { nonce })
            .map_err(io)?;
        connection.set_read_deadline(Some(STEP_WAIT));
        match connection.read_frame().map_err(io)? {
            Some(OwnerMsg::Granted) => {}
            Some(OwnerMsg::Refused { reason }) => return Err(DialError::from_owner(&reason)),
            None => return Err(DialError::failed("the owner closed the connection")),
            Some(_) => return Err(DialError::refused("no grant")),
        }
        if (self.checks.start)(owner) != Some(start0) {
            return Err(DialError::refused("the owner process changed"));
        }
        connection.write_frame(op).map_err(io)?;
        Ok(connection)
    }

    /// One send, interrupt or approve to `owner`'s dashboard and its one reply. `Err` is why the
    /// owner could not be reached (never a silent fall back to mail).
    pub(super) fn forward(&self, owner: u32, op: &ClientMsg) -> Result<Answer, String> {
        let mut connection = self.dial(owner, op).map_err(|error| error.reason)?;
        connection.set_read_deadline(Some(REPLY_WAIT));
        match connection.read_frame::<OwnerMsg>() {
            Ok(Some(reply)) => wire::outcome(reply).ok_or_else(|| "unexpected reply".to_string()),
            _ => Err("the owner did not answer".to_string()),
        }
    }

    /// Asks `owner` for `short`'s live screen, over the same verified dial as everything else.
    /// The dial slot is free again once this returns.
    pub(super) fn watch(&self, owner: u32, short: &str) -> Result<Watching<'_>, Refusal> {
        let unavailable = |message: String| Refusal {
            kind: RefusalKind::Unavailable,
            message,
        };
        let slot = Slot::take(&self.watches, MAX_FOREIGN_SCREENS)
            .ok_or_else(|| unavailable("too many live screens".to_string()))?;
        let op = ClientMsg::Watch {
            short: short.to_string(),
        };
        let mut connection = self
            .dial(owner, &op)
            .map_err(|error| unavailable(error.reason))?;
        connection.set_read_deadline(Some(STEP_WAIT));
        let reply = connection.read_frame::<OwnerMsg>().ok().flatten();
        match reply.and_then(wire::outcome) {
            Some(Answer::Final(Ok(Reply::Accepted(_)))) => Ok(Watching {
                connection,
                _slot: slot,
            }),
            Some(Answer::Final(Err(refusal))) => Err(refusal),
            _ => Err(unavailable(
                "the owner did not start the screen".to_string(),
            )),
        }
    }
}

/// An item a verified owner sent still has to look like one `approvals::clean` produced.
fn item_is_clean(item: &ApprovalIn) -> bool {
    let tidy =
        |text: &str| text.len() <= MAX_ITEM_BYTES && approvals::clean(text, usize::MAX) == text;
    valid_short(&item.short)
        && item.digest.len() <= 64
        && item.digest.bytes().all(|b| b.is_ascii_hexdigit())
        && tidy(&item.tool)
        && tidy(&item.preview)
        && tidy(&item.command)
        && item.cwd.as_deref().is_none_or(tidy)
        && item.reason.as_deref().is_none_or(tidy)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChallengeBody {
    id: String,
    nonce: String,
}

fn is_token(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `POST /api/control/challenge`: an owner dashboard proves it can reach this server's port by
/// leaving a nonce here. No key, so it must be unreachable from a browser: any `Origin` header
/// (which every browser-made POST carries) is refused. Never answers with the nonce.
pub(super) fn challenge(stream: &mut TcpStream, shared: &Shared, request: &Request) {
    if request.header("origin").is_some() {
        return json_error(stream, 403, "not for browsers");
    }
    if !is_json(request) {
        return json_error(stream, 415, "send application/json");
    }
    let parsed = (request.body.len() <= MAX_CHALLENGE_BODY)
        .then(|| serde_json::from_slice::<ChallengeBody>(&request.body).ok())
        .flatten()
        .filter(|body| is_token(&body.id) && is_token(&body.nonce));
    let Some(body) = parsed else {
        return json_error(stream, 400, "expected {id, nonce}");
    };
    shared.challenges.insert(body.id, body.nonce);
    let _ = respond(stream, 204, "application/json", b"", &[]);
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::super::super::config::CtxConfig;
    #[cfg(unix)]
    use super::super::super::super::wrap::InjectionState;
    #[cfg(unix)]
    use super::super::super::super::wrap::remote::{Gates, RemoteOwner, Tick};
    #[cfg(unix)]
    use super::super::super::commands::{self, CommandReceiver, Reply, WebCommand};
    use super::super::super::control_sock::checks;
    #[cfg(unix)]
    use super::super::super::control_sock::serve::ControlServer;
    #[cfg(unix)]
    use super::super::server::tests::{Fixture, KEY, fixture_with};
    use super::super::server::tests::{exchange, fixture};
    #[cfg(unix)]
    use super::screen;
    use super::*;

    #[cfg(unix)]
    /// This process stands in for the owner dashboard (the in-process socket reports its pid).
    struct Owner {
        rx: CommandReceiver,
        /// What the owner's loop would fill: its panes and their frames.
        board: Arc<Bridge>,
        _server: ControlServer,
    }

    #[cfg(unix)]
    /// Declared after the fixture in a test, so it drops first: its socket lives in the fixture's dir.
    fn owner(fx: &Fixture, checks: Checks) -> Owner {
        let (sender, rx) = commands::channel();
        let board = Arc::new(Bridge::default());
        let server = ControlServer::start(
            &fx.shared.state,
            std::process::id(),
            fx.port,
            sender,
            Arc::clone(&board),
            checks,
        )
        .expect("owner starts");
        Owner {
            rx,
            board,
            _server: server,
        }
    }

    const FOREIGN_HOST: u32 = 4_200_000;

    #[cfg(unix)]
    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    fn list_foreign(fx: &Fixture) {
        fx.shared.bridge.set_overview(format!(
            r#"{{"seats":[],"foreign":[{{"short":"abcd1234","owner_pid":{}}}]}}"#,
            std::process::id()
        ));
    }

    #[cfg(unix)]
    /// A browser's `POST /api/session/abcd1234/send`, on its own thread.
    fn browser_send(port: u16, text: &str) -> std::thread::JoinHandle<String> {
        let body = format!(r#"{{"text":"{text}"}}"#);
        std::thread::spawn(move || {
            exchange(
                port,
                format!(
                    "POST /api/session/abcd1234/send HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {KEY}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
        })
    }

    #[cfg(unix)]
    fn answer_one(rx: &CommandReceiver) -> Option<WebCommand> {
        let mut seen = None;
        wait_until("a queued command", || {
            rx.answer_next(|command| {
                seen = Some(command.clone());
                Ok(Reply::Done("done".to_string()))
            })
        });
        seen
    }

    #[cfg(unix)]
    #[test]
    fn the_host_refuses_an_owner_socket_served_by_another_pid() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let squatted = 4_200_001;
        let listener =
            transport::Listener::bind(&Endpoint::for_control(&fx.shared.state, squatted))
                .expect("bind");
        let watch = ClientMsg::Watch {
            short: "abcd1234".to_string(),
        };
        let reader = std::thread::spawn(move || {
            let lines: Vec<Option<String>> = (0..2)
                .map(|_| {
                    let mut connection = listener.accept().expect("accept");
                    connection.set_read_deadline(Some(Duration::from_secs(3)));
                    connection.read_line().ok().flatten()
                })
                .collect();
            (lines, listener)
        });
        for op in [ClientMsg::Feed, watch] {
            let error = fx
                .shared
                .links
                .dial(squatted, &op)
                .expect_err("the dial is refused");
            assert!(error.refused, "{op:?}");
        }
        let (lines, _listener) = reader.join().expect("reader");
        assert_eq!(
            lines,
            [None, None],
            "not a byte was written to the squatter"
        );
    }

    #[cfg(unix)]
    /// Sends a browser's `GET /api/session/abcd1234/screen`; the caller reads the stream.
    fn request_screen(port: u16, query: &str, read_timeout: Duration) -> TcpStream {
        let raw = format!(
            "GET /api/session/abcd1234/screen{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        );
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream
            .set_read_timeout(Some(read_timeout))
            .expect("timeout");
        std::io::Write::write_all(&mut stream, raw.as_bytes()).expect("write");
        stream
    }

    #[cfg(unix)]
    /// [`request_screen`] on its own thread, read to the end.
    fn browser_screen(port: u16, query: &str) -> std::thread::JoinHandle<String> {
        let query = query.to_string();
        std::thread::spawn(move || {
            let mut stream = request_screen(port, &query, Duration::from_secs(10));
            // Bounded overall: a stream that wrongly stays open keeps pinging and never ends.
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut out = Vec::new();
            let mut buf = [0u8; 4096];
            while Instant::now() < deadline {
                match std::io::Read::read(&mut stream, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => out.extend_from_slice(&buf[..n]),
                }
            }
            String::from_utf8_lossy(&out).into_owned()
        })
    }

    #[cfg(unix)]
    /// A granted owner with `abcd1234` web-on, listed on the host as its session.
    fn granted_owner(fx: &Fixture) -> Owner {
        let owner = owner(fx, checks(true));
        owner
            .board
            .set_own(["abcd1234".to_string()].into_iter().collect());
        let me = std::process::id();
        fx.shared.links.sync(&[me].into_iter().collect());
        wait_until("the owner's grant", || fx.shared.links.is_trusted(me));
        list_foreign(fx);
        owner
    }

    #[cfg(unix)]
    fn wait_watched(owner: &Owner) {
        wait_until("the owner's watch", || {
            !owner.board.watched(Instant::now()).is_empty()
        });
    }

    // A `zirv ctx wrap` as the owner: the host treats it exactly as another dashboard.

    #[cfg(unix)]
    fn wrap_owner(fx: &Fixture) -> RemoteOwner {
        let mut cfg = CtxConfig::default();
        cfg.dash.web_port = fx.port;
        RemoteOwner::start_with(
            &cfg,
            &fx.shared.state,
            std::process::id(),
            "abcd1234",
            (20, 4),
            "claude",
            Gates {
                self_check: &|| true,
                checks: checks(true),
                signal_bound: true,
                no_supervise: false,
            },
        )
        .expect("starts")
        .expect("serves")
    }

    #[cfg(unix)]
    fn granted_wrap(fx: &Fixture) -> RemoteOwner {
        let owner = wrap_owner(fx);
        let me = std::process::id();
        fx.shared.links.sync(&[me].into_iter().collect());
        wait_until("the wrap's grant", || fx.shared.links.is_trusted(me));
        list_foreign(fx);
        owner
    }

    /// Ticks the wrap as its pump does until the browser has its answer; returns what was typed.
    #[cfg(unix)]
    fn tick_until_answered(
        owner: &mut RemoteOwner,
        browser: std::thread::JoinHandle<String>,
    ) -> (String, Vec<u8>) {
        let typed = Typed::default();
        let writer: Arc<Mutex<Box<dyn std::io::Write + Send>>> =
            Arc::new(Mutex::new(Box::new(typed.clone())));
        let mut supervision = InjectionState::new();
        wait_until("the browser's reply", || {
            owner.tick(Tick {
                writer: &writer,
                supervision: &mut supervision,
                turn_signal: true,
                debounce: Duration::from_millis(500),
                idle_quiet: Duration::from_secs(10),
                other_pending: false,
                other_typed: false,
                bar_active: true,
                repo: std::path::Path::new("."),
                env: &|_| None,
                now: Instant::now(),
            });
            browser.is_finished()
        });
        let bytes = typed.0.lock().expect("lock").clone();
        (browser.join().expect("browser"), bytes)
    }

    #[cfg(unix)]
    #[derive(Clone, Default)]
    struct Typed(Arc<Mutex<Vec<u8>>>);

    #[cfg(unix)]
    impl std::io::Write for Typed {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("lock").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_wrap_owner_is_granted_class_a_by_the_host() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let _owner = granted_wrap(&fx);
        assert!(fx.shared.links.is_trusted(std::process::id()));
    }

    #[cfg(unix)]
    #[test]
    fn a_wrap_screen_streams_to_the_host_page() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_wrap(&fx);
        owner.tap().feed(b"hello");
        let mut stream = request_screen(fx.port, &format!("?k={KEY}"), Duration::from_millis(100));
        let mut body = Vec::new();
        let mut buf = [0u8; 4096];
        wait_until("the screen on the page", || {
            if let Ok(n) = std::io::Read::read(&mut stream, &mut buf) {
                body.extend_from_slice(&buf[..n]);
            }
            let text = String::from_utf8_lossy(&body);
            text.contains("event: screen\n") && text.contains("hello")
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_stopped_wrap_owner_ends_the_hosts_screen() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_wrap(&fx);
        let browser = browser_screen(fx.port, &format!("?k={KEY}"));
        std::thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        drop(owner);
        let body = browser.join().expect("browser");
        assert!(
            body.contains("event: unavailable\n") || body.contains("event: ended\n"),
            "{body}"
        );
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[cfg(unix)]
    #[test]
    fn a_forwarded_send_to_a_wrap_is_queued_not_mailed() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let mut owner = granted_wrap(&fx);
        let (response, typed) = tick_until_answered(&mut owner, browser_send(fx.port, "hi"));
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("nudge queued"), "{response}");
        assert!(typed.is_empty(), "no turn signal yet, so nothing is typed");
        assert_eq!(fx.control_rx.pending(), None, "the host mailed nothing");
    }

    #[cfg(unix)]
    #[test]
    fn a_forwarded_interrupt_reaches_the_wrap_writer() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let mut owner = granted_wrap(&fx);
        let port = fx.port;
        let browser = std::thread::spawn(move || {
            exchange(
                port,
                format!(
                    "POST /api/session/abcd1234/interrupt HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {KEY}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
                )
                .as_bytes(),
            )
        });
        let (response, typed) = tick_until_answered(&mut owner, browser);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert_eq!(typed, b"\x1b");
    }

    #[cfg(unix)]
    #[test]
    fn live_screen_is_never_served_below_class_a() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let refusing = owner(&fx, checks(false));
        refusing
            .board
            .set_own(["abcd1234".to_string()].into_iter().collect());
        let me = std::process::id();
        fx.shared.links.sync(&[me].into_iter().collect());
        wait_until("the feed to end", || {
            fx.shared.links.feeds.load(Ordering::SeqCst) == 0
        });
        list_foreign(&fx);
        for query in ["", "?k=WRONG"] {
            let response = browser_screen(fx.port, query).join().expect("browser");
            assert_eq!(status(&response), 401, "{query}: {response}");
        }
        let response = browser_screen(fx.port, &format!("?k={KEY}"))
            .join()
            .expect("browser");
        assert_eq!(status(&response), 404, "{response}");
        assert!(refusing.board.watched(Instant::now()).is_empty());
        assert!(refusing.board.take_opened().is_empty(), "never asked");
        drop(refusing);

        // A granted owner serves only rows it owns: not an unknown pid's, nor this host's own.
        let fx2 = fixture_with(checks(true), FOREIGN_HOST);
        let granted = granted_owner(&fx2);
        for owner_pid in [4_200_009, FOREIGN_HOST] {
            fx2.shared.bridge.set_overview(format!(
                r#"{{"seats":[],"foreign":[{{"short":"abcd1234","owner_pid":{owner_pid}}}]}}"#
            ));
            let response = browser_screen(fx2.port, &format!("?k={KEY}"))
                .join()
                .expect("browser");
            assert_eq!(status(&response), 404, "{owner_pid}: {response}");
        }
        assert!(granted.board.take_opened().is_empty(), "never asked");
    }

    #[cfg(unix)]
    #[test]
    fn an_oversized_frame_ends_the_watch_as_unavailable() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_owner(&fx);
        let browser = browser_screen(fx.port, &format!("?k={KEY}"));
        wait_watched(&owner);
        owner
            .board
            .publish_screen("abcd1234", "x".repeat(wire::MAX_SCREEN_FRAME + 1));
        let body = browser.join().expect("browser");
        assert!(
            body.contains("event: unavailable\ndata: {\"reason\":\"too_large\"}\n\n"),
            "{body}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_frame_near_the_cap_reaches_the_page_though_its_line_is_far_longer() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_owner(&fx);
        let browser = browser_screen(fx.port, &format!("?k={KEY}"));
        wait_watched(&owner);
        // Quotes: each is two bytes in the frame and four on the owner's line.
        let quotes = "\\\"".repeat(wire::MAX_SCREEN_FRAME / 2 - 100);
        let sent = format!(
            r#"{{"rows":1,"cols":1,"cursor":{{"row":0,"col":0,"hidden":true}},"lines":[[["{quotes}",null,null,0]]]}}"#
        );
        assert!(sent.len() <= wire::MAX_SCREEN_FRAME);
        owner.board.publish_screen("abcd1234", sent);
        std::thread::sleep(Duration::from_millis(1500));
        owner.board.set_own(HashSet::new());
        let body = browser.join().expect("browser");
        assert!(body.contains("event: screen\n"), "{:.400}", body);
        assert!(body.contains("event: ended\n"));
    }

    #[cfg(unix)]
    #[test]
    fn end_to_end_a_trusted_host_streams_an_owner_pane_screen() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_owner(&fx);
        let browser = browser_screen(fx.port, &format!("?k={KEY}"));
        wait_watched(&owner);
        let mut parser = vt100::Parser::new(2, 8, 0);
        parser.process(b"\x1b[31mhi\x1b[0m");
        let sent = screen::frame(parser.screen());
        owner.board.publish_screen("abcd1234", sent.clone());
        std::thread::sleep(Duration::from_millis(400));
        owner.board.set_own(HashSet::new());
        let body = browser.join().expect("browser");
        let data = body
            .split("event: screen\ndata: ")
            .nth(1)
            .and_then(|rest| rest.split("\n\n").next())
            .unwrap_or_else(|| panic!("no screen event: {body}"));
        let value = |text: &str| serde_json::from_str::<serde_json::Value>(text).expect("json");
        assert_eq!(value(data), value(&sent));
        assert!(body.contains("event: ended\n"), "{body}");
        assert_eq!(
            fx.control_rx.pending(),
            None,
            "the host's own loop saw nothing"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_dropped_link_ends_a_foreign_screen() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_owner(&fx);
        let browser = browser_screen(fx.port, &format!("?k={KEY}"));
        wait_watched(&owner);
        fx.shared.links.sync(&HashSet::new());
        let started = Instant::now();
        let body = browser.join().expect("browser");
        assert!(body.contains("event: unavailable\n"), "{body}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn a_hostile_frame_from_a_verified_owner_never_reaches_the_page_raw() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let me = std::process::id();
        let listener =
            transport::Listener::bind(&Endpoint::for_control(&fx.shared.state, me)).expect("bind");
        let port = fx.port;
        // A scripted owner: a faithful handshake, first for the feed, then for the watch.
        let owner = std::thread::spawn(move || {
            let serve = |id: &str| {
                let mut connection = listener.accept().expect("accept");
                connection.set_read_deadline(Some(Duration::from_secs(5)));
                let _ = connection.read_line();
                connection
                    .write_frame(&OwnerMsg::Challenge { id: id.to_string() })
                    .expect("challenge");
                let posted = post(port, JSON, &format!(r#"{{"id":"{id}","nonce":"{NONCE}"}}"#));
                assert_eq!(status(&posted), 204);
                let _ = connection.read_line();
                connection.write_frame(&OwnerMsg::Granted).expect("granted");
                let _ = connection.read_line();
                connection
            };
            let mut feed = serve(ID);
            feed.write_frame(&OwnerMsg::Approvals { items: Vec::new() })
                .expect("feed");
            let pinger = std::thread::spawn(move || {
                while feed.write_frame(&OwnerMsg::Ping).is_ok() {
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let mut watch = serve(&ID.replace('0', "a"));
            watch
                .write_frame(&wire::reply(&Ok(Reply::Accepted("watching".to_string()))))
                .expect("reply");
            watch
                .write_frame(&OwnerMsg::Screen {
                    frame: "{\"rows\":0,\"cols\":0,\"cursor\":{\"row\":0,\"col\":0,\"hidden\":true},\"lines\":[]}\n\nevent: stopped\ndata: {}".to_string(),
                })
                .expect("frame");
            (watch, pinger, listener)
        });
        fx.shared.links.sync(&[me].into_iter().collect());
        wait_until("the owner's grant", || fx.shared.links.is_trusted(me));
        list_foreign(&fx);
        let body = browser_screen(fx.port, &format!("?k={KEY}"))
            .join()
            .expect("browser");
        let held = owner.join().expect("owner");
        assert!(body.contains("event: unavailable\n"), "{body}");
        assert!(!body.contains("event: stopped"), "{body}");
        assert!(!body.contains("event: screen"), "{body}");
        fx.shared.bridge.stop();
        drop(held);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifth_foreign_screen_is_a_503_and_the_owner_is_not_asked() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_owner(&fx);
        let browsers: Vec<_> = (0..MAX_FOREIGN_SCREENS)
            .map(|_| browser_screen(fx.port, &format!("?k={KEY}")))
            .collect();
        wait_until("four watches", || {
            fx.shared.links.watches.load(Ordering::SeqCst) == MAX_FOREIGN_SCREENS
        });
        let mut announced = 0;
        wait_until("four announcements", || {
            announced += owner.board.take_opened().len();
            announced == MAX_FOREIGN_SCREENS
        });
        let fifth = browser_screen(fx.port, &format!("?k={KEY}"))
            .join()
            .expect("browser");
        assert_eq!(status(&fifth), 503, "{fifth}");
        assert!(fifth.contains("too many live screens"), "{fifth}");
        assert!(owner.board.take_opened().is_empty(), "never asked");
        owner.board.set_own(HashSet::new());
        for browser in browsers {
            let body = browser.join().expect("browser");
            assert!(body.contains("event: ended\n"), "{body}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_foreign_screen_ends_when_the_host_no_longer_lists_the_session() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_owner(&fx);
        let browser = browser_screen(fx.port, &format!("?k={KEY}"));
        wait_watched(&owner);
        fx.shared
            .bridge
            .set_overview(r#"{"seats":[],"foreign":[]}"#.to_string());
        let started = Instant::now();
        let body = browser.join().expect("browser");
        assert!(body.contains("event: ended\n"), "{body}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn a_stopping_host_ends_a_foreign_screen_with_stopped() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = granted_owner(&fx);
        let browser = browser_screen(fx.port, &format!("?k={KEY}"));
        wait_watched(&owner);
        fx.shared.bridge.stop();
        let body = browser.join().expect("browser");
        assert!(body.contains("event: stopped\n"), "{body}");
    }

    #[test]
    fn foreign_screens_are_capped_on_the_host() {
        let (links, _dir) = links_for_test();
        let held: Vec<_> = (0..MAX_FOREIGN_SCREENS)
            .map(|_| Slot::take(&links.watches, MAX_FOREIGN_SCREENS).expect("slot"))
            .collect();
        let refusal = links.watch(5, "abcd1234").err().expect("refused");
        assert_eq!(refusal.message, "too many live screens");
        drop(held);
    }

    #[cfg(unix)]
    #[test]
    fn the_host_refuses_an_owner_that_is_not_its_own_executable() {
        let other_exe = Checks {
            same_exe: Arc::new(|_| Some(false)),
            ..checks(true)
        };
        let fx = fixture_with(other_exe, FOREIGN_HOST);
        let me = std::process::id();
        let listener =
            transport::Listener::bind(&Endpoint::for_control(&fx.shared.state, me)).expect("bind");
        let reader = std::thread::spawn(move || {
            let mut connection = listener.accept().expect("accept");
            connection.set_read_deadline(Some(Duration::from_secs(3)));
            (connection.read_line().ok().flatten(), listener)
        });
        let error = fx
            .shared
            .links
            .dial(me, &ClientMsg::Feed)
            .expect_err("the dial is refused");
        assert!(error.refused);
        let (line, _listener) = reader.join().expect("reader");
        assert_eq!(line, None, "not a byte was written to the owner");
    }

    #[cfg(unix)]
    #[test]
    fn end_to_end_a_trusted_host_types_into_an_owner_pane() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = owner(&fx, checks(true));
        let me = std::process::id();
        fx.shared.links.sync(&[me].into_iter().collect());
        wait_until("the owner's grant", || fx.shared.links.is_trusted(me));
        list_foreign(&fx);
        let browser = browser_send(fx.port, "hi");
        let seen = answer_one(&owner.rx);
        assert_eq!(
            seen,
            Some(WebCommand::Send {
                short: "abcd1234".to_string(),
                text: "hi".to_string()
            })
        );
        let response = browser.join().expect("browser");
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert_eq!(
            fx.control_rx.pending(),
            None,
            "the host's own loop saw nothing"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_message_from_a_non_a_peer_is_mail_not_typed_host_half() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        // The owner refuses this host (its ancestry check fails), so the link backs off.
        let owner = owner(&fx, checks(false));
        let me = std::process::id();
        fx.shared.links.sync(&[me].into_iter().collect());
        wait_until("the feed to end", || {
            fx.shared.links.feeds.load(Ordering::SeqCst) == 0
        });
        assert!(!fx.shared.links.is_trusted(me));
        list_foreign(&fx);
        let browser = browser_send(fx.port, "hi");
        // PR3's path: the host's own loop gets it (it mails a foreign session), nothing is dialled.
        let seen = answer_one(&fx.control_rx);
        assert!(matches!(seen, Some(WebCommand::Send { .. })));
        assert!(browser.join().expect("browser").starts_with("HTTP/1.1 200"));
        assert_eq!(owner.rx.pending(), None, "the owner was not typed into");
    }

    fn item(short: &str, command: &str) -> ApprovalIn {
        ApprovalIn {
            conn: 1,
            short: short.to_string(),
            tool: "Bash".to_string(),
            preview: "ls".to_string(),
            released: false,
            command: command.to_string(),
            cwd: None,
            reason: None,
            outside_sandbox: false,
            digest: "abc123".to_string(),
            complete: true,
        }
    }

    fn links_for_test() -> (Links, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let links = Links::new(
            StateDir::from_root(dir.path().to_path_buf()),
            Arc::new(Challenges::default()),
            Arc::new(Bridge::default()),
            checks(true),
            FOREIGN_HOST,
        );
        (links, dir)
    }

    #[test]
    fn foreign_approvals_are_listed_only_for_that_owners_sessions_and_only_when_clean() {
        let (links, _dir) = links_for_test();
        let held = vec![
            item("abcd1234", "ls"),
            item("zzzz9999", "ls"),
            item("abcd1234", "ls\u{1b}[31m"),
            item("abcd1234", "ls\u{202e}"),
            item("abcd1234", "two\nlines"),
        ];
        let put = |trusted| {
            links.links.lock().expect("lock").insert(
                7,
                Link::Live {
                    epoch: 1,
                    trusted,
                    approvals: held.clone(),
                },
            );
        };
        let listed: HashSet<&str> = ["abcd1234"].into_iter().collect();
        put(true);
        assert_eq!(
            links.approvals_for(7, &listed),
            vec![item("abcd1234", "ls")]
        );
        assert!(
            links.approvals_for(8, &listed).is_empty(),
            "another owner's"
        );
        put(false);
        assert!(links.approvals_for(7, &listed).is_empty(), "not granted");
    }

    #[cfg(unix)]
    #[test]
    fn feeds_stop_with_the_host_and_back_off_after_a_refusal() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let refusing = owner(&fx, checks(false));
        let me = std::process::id();
        let owners: HashSet<u32> = [me].into_iter().collect();
        fx.shared.links.sync(&owners);
        wait_until("the refused feed to end", || {
            fx.shared.links.feeds.load(Ordering::SeqCst) == 0
        });
        fx.shared.links.sync(&owners);
        assert_eq!(
            fx.shared.links.feeds.load(Ordering::SeqCst),
            0,
            "no redial during the backoff"
        );
        assert!(!fx.shared.links.is_trusted(me));
        drop(refusing);

        // A granted feed ends when the host stops.
        let fx2 = fixture_with(checks(true), FOREIGN_HOST);
        let _granting = owner(&fx2, checks(true));
        fx2.shared.links.sync(&owners);
        wait_until("the grant", || fx2.shared.links.is_trusted(me));
        fx2.shared.bridge.stop();
        wait_until("the feed to stop", || {
            fx2.shared.links.feeds.load(Ordering::SeqCst) == 0
        });
    }

    /// How long the link backs off after an owner answers `hello` with `reason`.
    #[cfg(unix)]
    fn backoff_after_refusal(reason: &str) -> Duration {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let me = std::process::id();
        let listener =
            transport::Listener::bind(&Endpoint::for_control(&fx.shared.state, me)).expect("bind");
        let reason = reason.to_string();
        let owner = std::thread::spawn(move || {
            let mut connection = listener.accept().expect("accept");
            connection.set_read_deadline(Some(Duration::from_secs(3)));
            let _ = connection.read_line();
            let _ = connection.write_frame(&OwnerMsg::Refused { reason });
            listener
        });
        fx.shared.links.sync(&[me].into_iter().collect());
        wait_until("the feed to end", || {
            fx.shared.links.feeds.load(Ordering::SeqCst) == 0
        });
        let _listener = owner.join().expect("owner");
        let links = fx.shared.links.links.lock().expect("lock");
        let Some(Link::Backoff(until)) = links.get(&me) else {
            panic!("expected a backoff");
        };
        until.saturating_duration_since(Instant::now())
    }

    #[cfg(unix)]
    #[test]
    fn a_busy_owner_is_retried_soon() {
        for transient in [wire::BUSY, wire::WRITE_FAILED, wire::NO_CHALLENGE_POST] {
            assert!(
                backoff_after_refusal(transient) <= FAILED_BACKOFF,
                "{transient}"
            );
        }
        assert!(backoff_after_refusal("the peer runs under an agent") > FAILED_BACKOFF);
    }

    #[cfg(unix)]
    #[test]
    fn an_over_cap_message_is_a_400_and_never_forwarded() {
        let fx = fixture_with(checks(true), FOREIGN_HOST);
        let owner = owner(&fx, checks(true));
        let me = std::process::id();
        fx.shared.links.sync(&[me].into_iter().collect());
        wait_until("the owner's grant", || fx.shared.links.is_trusted(me));
        list_foreign(&fx);
        let text = "x".repeat(commands::MAX_MESSAGE_BYTES + 1);
        let response = browser_send(fx.port, &text).join().expect("browser");
        assert!(response.starts_with("HTTP/1.1 400"), "{response}");
        assert_eq!(owner.rx.pending(), None, "nothing was forwarded");
    }

    #[test]
    fn dials_are_capped_so_challenges_always_find_a_connection_slot() {
        let (links, _dir) = links_for_test();
        let held: Vec<_> = (0..MAX_DIALS)
            .map(|_| Slot::take(&links.dials, MAX_DIALS).expect("slot"))
            .collect();
        let error = links
            .dial(5, &ClientMsg::Feed)
            .expect_err("a fifth dial is refused");
        assert_eq!(error.reason, "busy");
        drop(held);
    }

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const NONCE: &str = "fedcba9876543210fedcba9876543210";

    fn post(port: u16, headers: &str, body: &str) -> String {
        exchange(
            port,
            format!(
                "POST /api/control/challenge HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
    }

    fn status(response: &str) -> u16 {
        response
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    fn body() -> String {
        format!(r#"{{"id":"{ID}","nonce":"{NONCE}"}}"#)
    }

    const JSON: &str = "Content-Type: application/json\r\n";

    #[test]
    fn the_challenge_endpoint_takes_no_key_but_refuses_any_origin() {
        let fx = fixture();
        let port = fx.port;
        for origin in [
            format!("Origin: http://127.0.0.1:{port}\r\n"),
            "Origin: null\r\n".to_string(),
            "Origin: https://evil.example\r\n".to_string(),
            "Origin: \r\n".to_string(),
        ] {
            let response = post(port, &format!("{origin}{JSON}"), &body());
            assert_eq!(status(&response), 403, "{origin:?}");
        }
        assert_eq!(fx.shared.challenges.len(), 0, "nothing was stored");
        // No key and no Origin: stored.
        assert_eq!(status(&post(port, JSON, &body())), 204);
        assert_eq!(fx.shared.challenges.len(), 1);
        // Wrong type, wrong shape, too big, wrong Host.
        assert_eq!(status(&post(port, "", &body())), 415);
        for bad in [
            "{}".to_string(),
            r#"{"id":"x","nonce":"y"}"#.to_string(),
            format!(r#"{{"id":"{ID}","nonce":"{NONCE}","extra":1}}"#),
            format!(r#"{{"id":"{}","nonce":"{NONCE}"}}"#, ID.to_uppercase()),
            format!(r#"{{"id":"{ID}","nonce":"{NONCE}"}}{}"#, " ".repeat(300)),
        ] {
            assert_eq!(status(&post(port, JSON, &bad)), 400, "{bad:.60}");
        }
        let wrong_host = exchange(
            port,
            format!(
                "POST /api/control/challenge HTTP/1.1\r\nHost: evil.example\r\n{JSON}Content-Length: {}\r\n\r\n{}",
                body().len(),
                body()
            )
            .as_bytes(),
        );
        assert_eq!(status(&wrong_host), 403);
        // Every other POST still needs our Origin.
        let other = exchange(
            port,
            format!(
                "POST /api/session/abcd1234/send HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{JSON}Content-Length: 2\r\n\r\n{{}}"
            )
            .as_bytes(),
        );
        assert_eq!(status(&other), 403);
    }

    #[test]
    fn a_challenge_is_stored_once_expires_and_is_never_echoed() {
        let fx = fixture();
        let response = post(fx.port, JSON, &body());
        assert_eq!(status(&response), 204);
        assert!(
            !response.contains(NONCE),
            "the nonce is never echoed: {response}"
        );
        assert!(response.ends_with("\r\n\r\n"), "an empty body");
        assert_eq!(fx.shared.challenges.take(ID).as_deref(), Some(NONCE));
        assert_eq!(fx.shared.challenges.take(ID), None, "taken once");
        post(fx.port, JSON, &body());
        std::thread::sleep(CHALLENGE_TTL + Duration::from_millis(100));
        assert_eq!(fx.shared.challenges.take(ID), None, "expired");
    }

    #[test]
    fn the_challenge_store_is_bounded() {
        let store = Challenges::default();
        for n in 0..(MAX_CHALLENGES + 10) {
            store.insert(format!("{n:032x}"), NONCE.to_string());
        }
        assert_eq!(store.len(), MAX_CHALLENGES);
        assert_eq!(store.take(&format!("{:032x}", 0)), None, "the oldest went");
        assert!(
            store
                .take(&format!("{:032x}", MAX_CHALLENGES + 9))
                .is_some()
        );
    }
}
