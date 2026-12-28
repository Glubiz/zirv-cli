//! The loopback HTTP server: a non-blocking accept loop, one thread per connection, `httparse`
//! for the request head. Every request passes the Host check; `/api/*` also needs the key.
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::commands::CommandSender;
use super::super::control_sock::Checks;
use super::auth::{Auth, Check};
use super::bridge::{Bridge, PumpEnd, Pumped, Wait};
use super::forward::Next;
use super::{StateDir, control, transcript};

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 32;
const MAX_STREAMS: usize = 8;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// The whole head and body must arrive within this, however the bytes are paced.
#[cfg(not(test))]
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);
#[cfg(test)]
const REQUEST_DEADLINE: Duration = Duration::from_secs(1);
const PING_EVERY: Duration = Duration::from_secs(15);
/// How often a foreign screen stream checks that the overview still lists its session.
const RELIST_EVERY: Duration = Duration::from_secs(1);
const ACCEPT_POLL: Duration = Duration::from_millis(25);

const INDEX_HTML: &str = include_str!("assets/index.html");
const APP_JS: &str = include_str!("assets/app.js");
const APP_CSS: &str = include_str!("assets/app.css");

/// Sent on every response. No CORS header is ever sent, and no cookie is ever set.
const SECURITY_HEADERS: &str = "Content-Security-Policy: default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n\
X-Content-Type-Options: nosniff\r\n\
Referrer-Policy: no-referrer\r\n\
Cache-Control: no-store\r\n\
Connection: close\r\n";

pub(super) struct Shared {
    pub bridge: Arc<Bridge>,
    pub auth: Auth,
    pub port: u16,
    pub state: StateDir,
    /// Where browser commands go; the dashboard loop drains the other end each tick.
    pub control: CommandSender,
    /// Nonces other dashboards left through `POST /api/control/challenge`.
    pub challenges: Arc<super::forward::Challenges>,
    /// The other dashboards this host dials for class-A control.
    pub links: Arc<super::forward::Links>,
    connections: AtomicUsize,
    streams: AtomicUsize,
}

impl Shared {
    pub(super) fn new(
        bridge: Arc<Bridge>,
        auth: Auth,
        port: u16,
        state: StateDir,
        control: CommandSender,
    ) -> Self {
        Self::with_checks(
            bridge,
            auth,
            port,
            state,
            control,
            Checks::live(),
            std::process::id(),
        )
    }

    /// `new` with the process checks and this host's pid injected (a test never asserts a live
    /// ancestry verdict).
    pub(super) fn with_checks(
        bridge: Arc<Bridge>,
        auth: Auth,
        port: u16,
        state: StateDir,
        control: CommandSender,
        checks: Checks,
        host_pid: u32,
    ) -> Self {
        let challenges = Arc::new(super::forward::Challenges::default());
        Self {
            links: Arc::new(super::forward::Links::new(
                state.clone(),
                Arc::clone(&challenges),
                Arc::clone(&bridge),
                checks,
                host_pid,
            )),
            bridge,
            auth,
            port,
            state,
            control,
            challenges,
            connections: AtomicUsize::new(0),
            streams: AtomicUsize::new(0),
        }
    }
}

/// Counts one use of a limited resource until dropped.
pub(in crate::commands::ctx::dash) struct Slot<'a>(&'a AtomicUsize);

impl<'a> Slot<'a> {
    pub(in crate::commands::ctx::dash) fn take(
        counter: &'a AtomicUsize,
        max: usize,
    ) -> Option<Self> {
        if counter.fetch_add(1, Ordering::SeqCst) >= max {
            counter.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Self(counter))
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(super) struct Server {
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
    alive: Arc<AtomicBool>,
}

impl Server {
    /// Serves `listeners` (loopback v4 and, where available, v6) until dropped. Dropping stops
    /// every stream, joins the accept loop and releases the ports before it returns.
    pub(super) fn start(listeners: Vec<TcpListener>, shared: Arc<Shared>) -> std::io::Result<Self> {
        for listener in &listeners {
            listener.set_nonblocking(true)?;
        }
        let alive = Arc::new(AtomicBool::new(true));
        let loop_shared = Arc::clone(&shared);
        let loop_alive = Arc::clone(&alive);
        let accept = std::thread::Builder::new()
            .name("zirv-web-accept".to_string())
            .spawn(move || {
                accept_loop(&listeners, &loop_shared);
                loop_alive.store(false, Ordering::SeqCst);
            })?;
        Ok(Self {
            shared,
            accept: Some(accept),
            alive,
        })
    }

    pub(super) fn is_running(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.bridge.stop();
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
    }
}

fn accept_loop(listeners: &[TcpListener], shared: &Arc<Shared>) {
    while !shared.bridge.is_stopped() {
        let accepted = listeners.iter().find_map(|l| match l.accept() {
            Ok((stream, _)) => Some(stream),
            Err(_) => None,
        });
        let Some(stream) = accepted else {
            std::thread::sleep(ACCEPT_POLL);
            continue;
        };
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
        let conn_shared = Arc::clone(shared);
        let spawned = std::thread::Builder::new()
            .name("zirv-web-conn".to_string())
            .spawn(move || {
                let mut stream = stream;
                let Some(_slot) = Slot::take(&conn_shared.connections, MAX_CONNECTIONS) else {
                    let _ = respond(&mut stream, 503, "text/plain", b"busy", &[]);
                    return;
                };
                handle(&mut stream, &conn_shared);
            });
        let _ = spawned;
    }
}

pub(super) struct Request {
    pub(super) method: String,
    pub(super) path: String,
    query: String,
    headers: Vec<(String, String)>,
    pub(super) body: Vec<u8>,
}

impl Request {
    pub(super) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn query_value(&self, name: &str) -> Option<String> {
        self.query.split('&').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            (key == name).then(|| percent_decode(value))
        })
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let hex = |at: usize| {
            bytes
                .get(at)
                .and_then(|c| char::from(*c).to_digit(16))
                .and_then(|d| u8::try_from(d).ok())
        };
        match (b, hex(i + 1), hex(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push(hi * 16 + lo);
                i += 3;
            }
            (b'+', _, _) => {
                out.push(b' ');
                i += 1;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A malformed or oversized request: the status to answer and nothing else.
struct Refusal(u16, &'static str);

fn read_request(stream: &mut TcpStream) -> Result<Request, Refusal> {
    let deadline = Instant::now() + REQUEST_DEADLINE;
    // Each read waits at most the per-read timeout and never past the overall deadline.
    let arm = |stream: &mut TcpStream| -> Result<(), Refusal> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Refusal(408, "request too slow"));
        }
        let _ = stream.set_read_timeout(Some(left.min(IO_TIMEOUT)));
        Ok(())
    };
    let mut buf: Vec<u8> = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let (head_len, method, target, headers) = loop {
        let mut raw = [httparse::EMPTY_HEADER; 48];
        let mut parsed = httparse::Request::new(&mut raw);
        match parsed.parse(&buf) {
            Ok(httparse::Status::Complete(n)) => {
                let method = parsed.method.unwrap_or_default().to_string();
                let target = parsed.path.unwrap_or_default().to_string();
                let headers: Vec<(String, String)> = parsed
                    .headers
                    .iter()
                    .map(|h| {
                        (
                            h.name.to_ascii_lowercase(),
                            String::from_utf8_lossy(h.value).trim().to_string(),
                        )
                    })
                    .collect();
                break (n, method, target, headers);
            }
            Ok(httparse::Status::Partial) => {}
            Err(_) => return Err(Refusal(400, "bad request")),
        }
        if buf.len() >= MAX_HEAD {
            return Err(Refusal(431, "request head too large"));
        }
        arm(stream)?;
        let got = stream
            .read(&mut chunk)
            .map_err(|_| Refusal(408, "read timed out"))?;
        if got == 0 {
            return Err(Refusal(400, "incomplete request"));
        }
        buf.extend_from_slice(chunk.get(..got).unwrap_or_default());
    };
    if head_len > MAX_HEAD {
        return Err(Refusal(431, "request head too large"));
    }
    let count = |name: &str| headers.iter().filter(|(k, _)| k == name).count();
    if count("host") > 1 || count("content-length") > 1 || count("transfer-encoding") > 0 {
        return Err(Refusal(400, "unsupported framing"));
    }
    let length = match headers.iter().find(|(k, _)| k == "content-length") {
        Some((_, v)) => v.parse::<usize>().map_err(|_| Refusal(400, "bad length"))?,
        None => 0,
    };
    if length > MAX_BODY {
        return Err(Refusal(413, "body too large"));
    }
    let mut body: Vec<u8> = buf.get(head_len..).unwrap_or_default().to_vec();
    while body.len() < length {
        arm(stream)?;
        let got = stream
            .read(&mut chunk)
            .map_err(|_| Refusal(408, "read timed out"))?;
        if got == 0 {
            return Err(Refusal(400, "incomplete body"));
        }
        body.extend_from_slice(chunk.get(..got).unwrap_or_default());
        if body.len() > MAX_BODY {
            return Err(Refusal(413, "body too large"));
        }
    }
    if !target.starts_with('/') {
        return Err(Refusal(400, "bad target"));
    }
    let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
    Ok(Request {
        method,
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body: body.get(..length).unwrap_or_default().to_vec(),
    })
}

pub(super) fn respond(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra: &[(&str, &str)],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{SECURITY_HEADERS}",
        body.len()
    );
    for (name, value) in extra {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}

pub(super) fn json_error(stream: &mut TcpStream, status: u16, message: &str) {
    let body = json!({ "error": message }).to_string();
    let _ = respond(stream, status, "application/json", body.as_bytes(), &[]);
}

fn host_is_ours(host: Option<&str>, port: u16) -> bool {
    let Some(host) = host else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    host == format!("127.0.0.1:{port}")
        || host == format!("localhost:{port}")
        || host == format!("[::1]:{port}")
}

fn origin_is_ours(origin: Option<&str>, port: u16) -> bool {
    let Some(origin) = origin else {
        return false;
    };
    let origin = origin.to_ascii_lowercase();
    origin == format!("http://127.0.0.1:{port}")
        || origin == format!("http://localhost:{port}")
        || origin == format!("http://[::1]:{port}")
}

/// A session short id: letters and digits only, so it can never name a path.
pub(in crate::commands::ctx::dash) fn valid_short(short: &str) -> bool {
    !short.is_empty() && short.len() <= 32 && short.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn handle(stream: &mut TcpStream, shared: &Arc<Shared>) {
    let request = match read_request(stream) {
        Ok(request) => request,
        Err(Refusal(status, message)) => {
            json_error(stream, status, message);
            return;
        }
    };
    if !host_is_ours(request.header("host"), shared.port) {
        json_error(stream, 403, "unexpected Host header");
        return;
    }
    if request.method == "OPTIONS" {
        let _ = respond(
            stream,
            405,
            "application/json",
            b"{}",
            &[("Allow", "GET, HEAD")],
        );
        return;
    }
    // Before the Origin check, because the owner dashboard posting here is not a browser and has
    // none; `forward::challenge` refuses any request that does carry one.
    if request.method == "POST" && request.path == "/api/control/challenge" {
        super::forward::challenge(stream, shared, &request);
        return;
    }
    if request.method != "GET" && request.method != "HEAD" {
        if !origin_is_ours(request.header("origin"), shared.port) {
            json_error(stream, 403, "cross-origin request refused");
            return;
        }
        if request.method == "POST" && request.path.starts_with("/api/") {
            control::post(stream, shared, &request);
            return;
        }
        let _ = respond(
            stream,
            405,
            "application/json",
            b"{}",
            &[("Allow", "GET, HEAD")],
        );
        return;
    }
    let head_only = request.method == "HEAD";
    let asset = |stream: &mut TcpStream, content_type: &str, body: &str| {
        let body = if head_only { "" } else { body };
        let _ = respond(stream, 200, content_type, body.as_bytes(), &[]);
    };
    match request.path.as_str() {
        "/" | "/index.html" => asset(stream, "text/html; charset=utf-8", INDEX_HTML),
        "/app.js" => asset(stream, "text/javascript; charset=utf-8", APP_JS),
        "/app.css" => asset(stream, "text/css; charset=utf-8", APP_CSS),
        path if path.starts_with("/api/") => api(stream, shared, &request, path),
        _ => json_error(stream, 404, "not found"),
    }
}

/// The key from `Authorization: Bearer`, or from `?k=` for the stream endpoints only: an
/// `EventSource` cannot set a header.
fn presented_key(request: &Request, allow_query: bool) -> Option<String> {
    let bearer = request
        .header("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(|key| key.trim().to_string());
    bearer.or_else(|| allow_query.then(|| request.query_value("k")).flatten())
}

/// Checks the key, answering 401 or 429 itself when it is missing, wrong or throttled.
pub(super) fn authorised(
    stream: &mut TcpStream,
    shared: &Shared,
    request: &Request,
    allow_query: bool,
) -> bool {
    let key = presented_key(request, allow_query);
    match shared.auth.check(key.as_deref(), Instant::now()) {
        Check::Ok => true,
        Check::Denied => {
            json_error(stream, 401, "a valid access key is required");
            false
        }
        Check::Throttled => {
            let body = json!({ "error": "too many failed attempts" }).to_string();
            let _ = respond(
                stream,
                429,
                "application/json",
                body.as_bytes(),
                &[("Retry-After", "60")],
            );
            false
        }
    }
}

fn api(stream: &mut TcpStream, shared: &Arc<Shared>, request: &Request, path: &str) {
    let rest = path.strip_prefix("/api/").unwrap_or_default();
    let parts: Vec<&str> = rest.split('/').collect();
    let is_stream = matches!(parts.as_slice(), ["events"] | ["session", _, "screen"]);
    if is_stream && request.method == "HEAD" {
        let _ = respond(stream, 405, "application/json", b"{}", &[("Allow", "GET")]);
        return;
    }
    if !authorised(stream, shared, request, is_stream) {
        return;
    }
    match parts.as_slice() {
        ["overview"] => match shared.bridge.overview() {
            Some((_, overview)) => {
                let _ = respond(stream, 200, "application/json", overview.as_bytes(), &[]);
            }
            None => json_error(stream, 503, "the overview is not ready yet"),
        },
        ["events"] => stream_overview(stream, shared),
        ["session", short, rest @ ..] if valid_short(short) => {
            // Every per-session route serves only what the overview lists: a session of a seat or
            // repo with the web UI off is not there, whatever the registry knows about it.
            let row = match find_session(shared, short) {
                Ok(row) => row,
                Err((status, message)) => return json_error(stream, status, message),
            };
            match rest {
                [] => {
                    let _ = respond(
                        stream,
                        200,
                        "application/json",
                        row.to_string().as_bytes(),
                        &[],
                    );
                }
                ["chat"] => {
                    let before = request.query_value("before").and_then(|v| v.parse().ok());
                    match transcript::load(&shared.state, short, before) {
                        Ok(body) => {
                            let _ = respond(stream, 200, "application/json", body.as_bytes(), &[]);
                        }
                        Err((status, message)) => json_error(stream, status, message),
                    }
                }
                ["screen"] => stream_screen(stream, shared, short, &row),
                _ => json_error(stream, 404, "not found"),
            }
        }
        _ => json_error(stream, 404, "not found"),
    }
}

/// The overview's entry for one session, whichever list it sits in.
pub(super) fn find_session(shared: &Shared, short: &str) -> Result<Value, (u16, &'static str)> {
    let Some((_, overview)) = shared.bridge.overview() else {
        return Err((503, "the overview is not ready yet"));
    };
    let doc: Value = serde_json::from_str(&overview).unwrap_or(Value::Null);
    let find = |list: &Value| -> Option<Value> {
        list.as_array()?
            .iter()
            .find(|row| row.get("short").and_then(Value::as_str) == Some(short))
            .cloned()
    };
    let own = doc
        .get("seats")
        .and_then(Value::as_array)
        .and_then(|seats| seats.iter().find_map(|seat| find(seat.get("panes")?)));
    own.or_else(|| find(doc.get("foreign").unwrap_or(&Value::Null)))
        .ok_or((404, "no such session"))
}

fn start_stream(stream: &mut TcpStream) -> std::io::Result<()> {
    let head =
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n{SECURITY_HEADERS}\r\n");
    stream.write_all(head.as_bytes())?;
    stream.flush()
}

fn event(stream: &mut TcpStream, name: &str, data: &str) -> std::io::Result<()> {
    // A JSON document has no raw newline, so one `data:` line carries it.
    stream.write_all(format!("event: {name}\ndata: {data}\n\n").as_bytes())?;
    stream.flush()
}

fn ping(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(b": ping\n\n")?;
    stream.flush()
}

fn stream_overview(stream: &mut TcpStream, shared: &Arc<Shared>) {
    let Some(_slot) = Slot::take(&shared.streams, MAX_STREAMS) else {
        return json_error(stream, 503, "too many open streams");
    };
    if start_stream(stream).is_err() {
        return;
    }
    let mut seen = 0;
    if let Some((version, overview)) = shared.bridge.overview() {
        if event(stream, "overview", &overview).is_err() {
            return;
        }
        seen = version;
    }
    loop {
        let wait = shared.bridge.wait_overview(seen, PING_EVERY);
        let sent = match wait {
            Wait::New(version, overview) => {
                seen = version;
                event(stream, "overview", &overview)
            }
            Wait::Timeout => ping(stream),
            Wait::Stopped => {
                let _ = event(stream, "stopped", "{}");
                return;
            }
        };
        if sent.is_err() {
            return;
        }
    }
}

fn stream_screen(stream: &mut TcpStream, shared: &Arc<Shared>, short: &str, row: &Value) {
    if !shared.bridge.is_own(short) {
        return match control::class_a_owner(shared, row) {
            Some(owner) => stream_foreign_screen(stream, shared, owner, short),
            None => json_error(stream, 404, "this session has no live screen here"),
        };
    }
    let Some(_slot) = Slot::take(&shared.streams, MAX_STREAMS) else {
        return json_error(stream, 503, "too many open streams");
    };
    if start_stream(stream).is_err() {
        return;
    }
    let end = shared
        .bridge
        .pump_screen(short, PING_EVERY, |pumped| match pumped {
            Pumped::Frame(frame) => event(stream, "screen", frame).is_ok(),
            Pumped::Ping => ping(stream).is_ok(),
        });
    let _ = match end {
        PumpEnd::Ended => event(stream, "ended", "{}"),
        PumpEnd::Stopped => event(stream, "stopped", "{}"),
        PumpEnd::Closed => Ok(()),
    };
}

/// Another dashboard's screen, proxied: one owner connection for this one browser stream, and
/// the grant, the listing and the server itself are checked again after every owner message.
fn stream_foreign_screen(stream: &mut TcpStream, shared: &Arc<Shared>, owner: u32, short: &str) {
    let Some(_slot) = Slot::take(&shared.streams, MAX_STREAMS) else {
        return json_error(stream, 503, "too many open streams");
    };
    let mut watching = match shared.links.watch(owner, short) {
        Ok(watching) => watching,
        Err(refusal) => {
            return json_error(stream, control::status_for(refusal.kind), &refusal.message);
        }
    };
    if start_stream(stream).is_err() {
        return;
    }
    let still_listed = || {
        find_session(shared, short)
            .is_ok_and(|row| row.get("owner_pid").and_then(Value::as_u64) == Some(owner.into()))
    };
    let mut listed_at = Instant::now();
    loop {
        let next = watching.next();
        if shared.bridge.is_stopped() {
            let _ = event(stream, "stopped", "{}");
            return;
        }
        if !shared.links.is_trusted(owner) {
            let _ = event(stream, "unavailable", "{}");
            return;
        }
        if listed_at.elapsed() >= RELIST_EVERY {
            if !still_listed() {
                let _ = event(stream, "ended", "{}");
                return;
            }
            listed_at = Instant::now();
        }
        let sent = match next {
            Next::Frame(frame) => event(stream, "screen", &frame),
            Next::Ping => ping(stream),
            Next::Ended => {
                let _ = event(stream, "ended", "{}");
                return;
            }
            Next::Lost => {
                let _ = event(stream, "unavailable", "{}");
                return;
            }
        };
        if sent.is_err() {
            return;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::commands::ctx::dash::web) const KEY: &str = "ABCDE-FGHJK-MNPQR";

    pub(in crate::commands::ctx::dash::web) struct Fixture {
        pub server: Server,
        pub shared: Arc<Shared>,
        pub port: u16,
        /// What the dashboard loop would drain: browser commands the server queued.
        pub control_rx: crate::commands::ctx::dash::commands::CommandReceiver,
        _dir: tempfile::TempDir,
    }

    pub(in crate::commands::ctx::dash::web) fn fixture() -> Fixture {
        fixture_with(Checks::live(), std::process::id())
    }

    /// `fixture` with injected process checks and host pid.
    pub(in crate::commands::ctx::dash::web) fn fixture_with(
        checks: Checks,
        host_pid: u32,
    ) -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let (control, control_rx) = crate::commands::ctx::dash::commands::channel();
        let shared = Arc::new(Shared::with_checks(
            Arc::new(Bridge::default()),
            Auth::for_test(KEY),
            port,
            StateDir::from_root(dir.path().to_path_buf()),
            control,
            checks,
            host_pid,
        ));
        let server = Server::start(vec![listener], Arc::clone(&shared)).expect("start");
        Fixture {
            server,
            shared,
            port,
            control_rx,
            _dir: dir,
        }
    }

    /// Sends `raw` and returns everything the server answers until it closes the connection.
    pub(in crate::commands::ctx::dash::web) fn exchange(port: u16, raw: &[u8]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        stream.write_all(raw).expect("write");
        // Half-close so a request that is incomplete ends at once instead of at the read timeout.
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out);
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Sets which panes the hosting dashboard owns.
    fn own(fx: &Fixture, shorts: &[&str]) {
        use crate::commands::ctx::dash::web::view::{OverviewInput, PaneIn, SeatIn};
        let panes = shorts
            .iter()
            .map(|short| PaneIn {
                short: short.to_string(),
                title: String::new(),
                agent: String::new(),
                role: String::new(),
                state: "working",
                attention: None,
                activity: String::new(),
                workflow: None,
                parent: None,
                unread_mail: 0,
                rot: None,
            })
            .collect();
        fx.shared.bridge.publish_input(OverviewInput {
            host_pid: 1,
            now: 0,
            seats: vec![SeatIn {
                key: "orch0001".to_string(),
                name: String::new(),
                agent: String::new(),
                active: true,
                panes,
            }],
            foreign: vec![],
            approvals: vec![],
            intake: None,
        });
    }

    fn get(port: u16, path: &str, extra: &str) -> String {
        exchange(
            port,
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}\r\n").as_bytes(),
        )
    }

    fn status(response: &str) -> u16 {
        response
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    #[test]
    fn a_second_bind_on_the_same_loopback_port_fails_while_the_first_listens() {
        let fx = fixture();
        assert!(TcpListener::bind(("127.0.0.1", fx.port)).is_err());
        let port = fx.port;
        drop(fx);
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_ok(),
            "the port is free the moment the server is dropped"
        );
    }

    #[test]
    fn api_without_key_is_401() {
        let fx = fixture();
        for path in [
            "/api/overview",
            "/api/session/abcd1234",
            "/api/session/abcd1234/chat",
        ] {
            assert_eq!(status(&get(fx.port, path, "")), 401, "{path}");
        }
        assert_eq!(
            status(&get(
                fx.port,
                "/api/overview",
                "Authorization: Bearer WRONG\r\n"
            )),
            401
        );
        // `?k=` is for the streams only: a plain GET never accepts the key in its URL.
        assert_eq!(
            status(&get(fx.port, &format!("/api/overview?k={KEY}"), "")),
            401
        );
        // The page itself carries no data and needs no key.
        assert_eq!(status(&get(fx.port, "/", "")), 200);
    }

    #[test]
    fn the_right_key_reads_the_overview() {
        let fx = fixture();
        assert_eq!(
            status(&get(
                fx.port,
                "/api/overview",
                &format!("Authorization: Bearer {KEY}\r\n")
            )),
            503,
            "authenticated, but nothing published yet"
        );
        fx.shared.bridge.set_overview("{\"seats\":[]}".to_string());
        let response = get(
            fx.port,
            "/api/overview",
            &format!("Authorization: Bearer {KEY}\r\n"),
        );
        assert_eq!(status(&response), 200);
        assert!(response.ends_with("{\"seats\":[]}"));
        let spaced = get(
            fx.port,
            "/api/overview",
            "Authorization: Bearer abcde fghjk mnpqr\r\n",
        );
        assert_eq!(status(&spaced), 200, "the key is typeable in any case");
    }

    #[test]
    fn foreign_host_header_is_rejected() {
        let fx = fixture();
        for host in [
            "evil.example",
            "127.0.0.1",
            "127.0.0.1:1",
            "localhost.evil.com:80",
        ] {
            let raw = format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n");
            assert_eq!(status(&exchange(fx.port, raw.as_bytes())), 403, "{host}");
        }
        let none = exchange(fx.port, b"GET / HTTP/1.0\r\n\r\n");
        assert_eq!(status(&none), 403, "no Host header");
        let local = format!("GET / HTTP/1.1\r\nHost: localhost:{}\r\n\r\n", fx.port);
        assert_eq!(status(&exchange(fx.port, local.as_bytes())), 200);
    }

    #[test]
    fn post_with_foreign_origin_is_403() {
        let fx = fixture();
        let post = |origin: &str| {
            let origin_line = if origin.is_empty() {
                String::new()
            } else {
                format!("Origin: {origin}\r\n")
            };
            exchange(
                fx.port,
                format!(
                    "POST /api/overview HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{origin_line}Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}",
                    fx.port
                )
                .as_bytes(),
            )
        };
        assert_eq!(status(&post("https://evil.example")), 403);
        assert_eq!(
            status(&post("")),
            403,
            "no Origin is as bad as a foreign one"
        );
        assert_eq!(
            status(&post(&format!("http://127.0.0.1:{}", fx.port))),
            405,
            "this version has no write endpoint"
        );
    }

    #[test]
    fn options_is_405_and_no_cors_header_is_ever_sent() {
        let fx = fixture();
        let preflight = exchange(
            fx.port,
            format!(
                "OPTIONS /api/overview HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: https://evil.example\r\nAccess-Control-Request-Method: GET\r\n\r\n",
                fx.port
            )
            .as_bytes(),
        );
        assert_eq!(status(&preflight), 405);
        let responses = [
            preflight,
            get(fx.port, "/", "Origin: https://evil.example\r\n"),
            get(fx.port, "/api/overview", "Origin: https://evil.example\r\n"),
            get(fx.port, "/nope", ""),
        ];
        for response in &responses {
            let lower = response.to_ascii_lowercase();
            assert!(!lower.contains("access-control-"), "{response}");
        }
    }

    #[test]
    fn no_set_cookie_header_is_ever_sent() {
        let fx = fixture();
        fx.shared.bridge.set_overview("{}".to_string());
        let auth = format!("Authorization: Bearer {KEY}\r\n");
        let responses = [
            get(fx.port, "/", ""),
            get(fx.port, "/app.js", ""),
            get(fx.port, "/app.css", ""),
            get(fx.port, "/api/overview", &auth),
            get(fx.port, "/api/overview", "Authorization: Bearer WRONG\r\n"),
            get(fx.port, "/api/session/abcd1234", &auth),
            get(fx.port, "/missing", ""),
            exchange(fx.port, b"garbage\r\n\r\n"),
        ];
        for response in &responses {
            assert!(
                !response.to_ascii_lowercase().contains("set-cookie"),
                "{response}"
            );
        }
    }

    #[test]
    fn repeated_bad_keys_are_throttled_at_the_server() {
        let fx = fixture();
        for _ in 0..10 {
            assert_eq!(
                status(&get(
                    fx.port,
                    "/api/overview",
                    "Authorization: Bearer NOPE\r\n"
                )),
                401
            );
        }
        let throttled = get(fx.port, "/api/overview", "Authorization: Bearer NOPE\r\n");
        assert_eq!(status(&throttled), 429);
        assert!(throttled.contains("Retry-After"));
        let right = get(
            fx.port,
            "/api/overview",
            &format!("Authorization: Bearer {KEY}\r\n"),
        );
        assert_ne!(status(&right), 429, "the right key still gets in");
    }

    #[test]
    fn malformed_or_oversized_requests_never_panic() {
        let fx = fixture();
        let big_head = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Pad: {}\r\n\r\n",
            fx.port,
            "a".repeat(40_000)
        );
        let big_body = format!(
            "POST /x HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Length: 10000000\r\n\r\n",
            fx.port
        );
        let cases: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"\r\n\r\n".to_vec(),
            b"GET\r\n\r\n".to_vec(),
            b"GET / HTTP/9.9\r\n\r\n".to_vec(),
            b"\xff\xfe\x00\x01\r\n\r\n".to_vec(),
            big_head.into_bytes(),
            big_body.into_bytes(),
            format!("GET http://evil/ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", fx.port).into_bytes(),
            format!(
                "GET / HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nHost: 127.0.0.1:{p}\r\n\r\n",
                p = fx.port
            )
            .into_bytes(),
            format!(
                "POST / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
                fx.port
            )
            .into_bytes(),
            format!(
                "GET /api/session/..%2F..%2Fetc/chat HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {KEY}\r\n\r\n",
                fx.port
            )
            .into_bytes(),
        ];
        for raw in cases {
            let _ = exchange(fx.port, &raw);
        }
        // The server is still answering after all of that.
        assert_eq!(status(&get(fx.port, "/", "")), 200);
        assert!(fx.server.is_running());
    }

    #[test]
    fn sse_sends_overview_on_version_change_and_ends_on_stop() {
        let fx = fixture();
        fx.shared.bridge.set_overview("{\"v\":1}".to_string());
        let port = fx.port;
        let reader = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .expect("timeout");
            stream
                .write_all(
                    format!("GET /api/events?k={KEY} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n")
                        .as_bytes(),
                )
                .expect("write");
            let mut out = Vec::new();
            let _ = stream.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        });
        std::thread::sleep(Duration::from_millis(300));
        fx.shared.bridge.set_overview("{\"v\":2}".to_string());
        std::thread::sleep(Duration::from_millis(300));
        drop(fx);
        let body = reader.join().expect("join");
        assert!(body.contains("text/event-stream"), "{body}");
        let first = body.find("data: {\"v\":1}").expect("first overview");
        let second = body.find("data: {\"v\":2}").expect("second overview");
        assert!(first < second);
        assert!(
            body.contains("event: stopped"),
            "the stream ends on stop: {body}"
        );
    }

    /// Reads an SSE stream into `seen` until it holds `needle` (or the peer closes).
    fn read_until(stream: &mut TcpStream, seen: &mut String, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buf = [0u8; 4096];
        while !seen.contains(needle) && Instant::now() < deadline {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => seen.push_str(&String::from_utf8_lossy(&buf[..n])),
            }
        }
        assert!(seen.contains(needle), "no {needle:?} in: {seen}");
    }

    #[test]
    fn the_local_screen_stream_sends_frames_and_ends_when_the_pane_leaves() {
        let fx = fixture();
        fx.shared
            .bridge
            .set_overview("{\"seats\":[{\"panes\":[{\"short\":\"aaaa1111\"}]}]}".to_string());
        own(&fx, &["aaaa1111"]);
        let mut stream = TcpStream::connect(("127.0.0.1", fx.port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        stream
            .write_all(
                format!(
                    "GET /api/session/aaaa1111/screen?k={KEY} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
                    fx.port
                )
                .as_bytes(),
            )
            .expect("write");
        let deadline = Instant::now() + Duration::from_secs(5);
        while fx.shared.bridge.watched(Instant::now()).is_empty() {
            assert!(Instant::now() < deadline, "never watched");
            std::thread::sleep(Duration::from_millis(10));
        }
        fx.shared
            .bridge
            .publish_screen("aaaa1111", "{\"rows\":1}".to_string());
        let mut seen = String::new();
        read_until(
            &mut stream,
            &mut seen,
            "event: screen\ndata: {\"rows\":1}\n\n",
        );
        assert!(seen.contains("text/event-stream"), "{seen}");
        own(&fx, &[]);
        read_until(&mut stream, &mut seen, "event: ended\ndata: {}\n\n");
    }

    #[test]
    fn a_foreign_session_has_no_screen_stream() {
        let fx = fixture();
        fx.shared
            .bridge
            .set_overview("{\"seats\":[],\"foreign\":[{\"short\":\"abcd1234\"}]}".to_string());
        let response = get(
            fx.port,
            &format!("/api/session/abcd1234/screen?k={KEY}"),
            "",
        );
        assert_eq!(status(&response), 404);
    }

    #[test]
    fn a_slow_request_hits_the_overall_deadline_and_head_on_a_stream_is_405() {
        let fx = fixture();
        // One byte every 300 ms never trips the per-read timeout but must trip the deadline.
        let mut stream = TcpStream::connect(("127.0.0.1", fx.port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .expect("timeout");
        let started = Instant::now();
        for byte in b"GET /api/overview HTTP/1.1\r\nHost: 127.0.0.1:1\r\nX: " {
            if stream.write_all(&[*byte]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
            if started.elapsed() > Duration::from_secs(3) {
                break;
            }
        }
        let mut out = String::new();
        let _ = stream.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 408"), "{out}");
        assert!(started.elapsed() < Duration::from_secs(5));

        let head = exchange(
            fx.port,
            format!(
                "HEAD /api/events HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {KEY}\r\n\r\n",
                fx.port
            )
            .as_bytes(),
        );
        assert_eq!(status(&head), 405, "{head}");
        let head = exchange(
            fx.port,
            format!(
                "HEAD /api/session/abcd1234/screen HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {KEY}\r\n\r\n",
                fx.port
            )
            .as_bytes(),
        );
        assert_eq!(status(&head), 405, "{head}");
    }

    #[test]
    fn chat_for_a_session_outside_the_overview_is_404() {
        use crate::commands::ctx::sessions::{Record, SessionGuard, Verb};
        let fx = fixture();
        // A registered session the overview does not list: the registry knows it, the page must not.
        let guard = SessionGuard::register(
            &fx.shared.state,
            Record::new(
                "11111111-2222-4333-8444-555555555555",
                "codex",
                std::path::Path::new("/repo"),
                Verb::Dash,
            ),
        );
        let short = guard.record().short.clone();
        fx.shared
            .bridge
            .set_overview("{\"seats\":[],\"foreign\":[{\"short\":\"zzzz9999\"}]}".to_string());
        let auth = format!("Authorization: Bearer {KEY}\r\n");
        for route in ["", "/chat"] {
            let response = get(fx.port, &format!("/api/session/{short}{route}"), &auth);
            assert_eq!(status(&response), 404, "{route}: {response}");
            assert!(response.contains("no such session"), "{route}: {response}");
        }
        // A listed session passes the gate (its transcript is simply absent here).
        let listed = get(fx.port, "/api/session/zzzz9999", &auth);
        assert_eq!(status(&listed), 200, "{listed}");
    }
}
