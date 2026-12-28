//! The web host's lifecycle inside one dashboard: it serves while the dashboard has a live pane
//! whose seat allows the web UI, and releases the port the moment the last such pane ends. The
//! loopback port is the lock between dashboards; a dashboard that fails the ancestry self-check
//! never binds it and never learns a key.
use std::collections::HashSet;
use std::io::ErrorKind;
use std::net::{Ipv6Addr, TcpListener};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::commands::CommandSender;
use super::auth::Auth;
use super::bridge::Bridge;
use super::server::{Server, Shared};
use super::view::OverviewInput;
use super::{StateDir, endpoint_path};

/// The port a configured `0` falls back to: a random port could never be found by a browser.
pub(in crate::commands::ctx) const DEFAULT_PORT: u16 = 7676;
/// How long the `^A U` key overlay stays open without a key press.
pub(in crate::commands::ctx) const KEY_OVERLAY_TTL: Duration = Duration::from_secs(10);

/// Whether a key overlay opened at `opened` has outlived its timeout at `now`.
pub(in crate::commands::ctx::dash) fn key_overlay_expired(opened: Instant, now: Instant) -> bool {
    now.saturating_duration_since(opened) >= KEY_OVERLAY_TTL
}

/// A follower retries the bind this often, so it takes over about a second after the host stops.
const RETRY: Duration = Duration::from_secs(1);

/// Who hosts: a dashboard, or a wrap session that serves while no dashboard does.
pub(in crate::commands::ctx) enum HostKind {
    Dashboard,
    Wrap { short: String },
}

enum Mode {
    Off,
    Hosting {
        server: Server,
        shared: Arc<Shared>,
    },
    /// Another dashboard holds the port; this one only retries the bind.
    Following,
    /// The ancestry self-check failed: this dashboard never binds and never shows a key.
    Tainted,
    Failed(String),
}

pub(in crate::commands::ctx) struct WebHost {
    kind: HostKind,
    /// The wrap session holding the port, as last seen while following.
    following_wrap: Option<String>,
    port: u16,
    state: StateDir,
    control: CommandSender,
    self_check: Box<dyn Fn() -> bool>,
    verdict: Option<bool>,
    mode: Mode,
    last_try: Option<Instant>,
    /// Told once, with the first tick that has a live pane.
    port_notice: Option<String>,
}

impl WebHost {
    pub(in crate::commands::ctx::dash) fn live(
        port: u16,
        state: StateDir,
        control: CommandSender,
    ) -> Self {
        Self::new(
            port,
            state,
            control,
            Box::new(crate::commands::ctx::proc_tree::passes_self_check),
        )
    }

    /// A wrap session's host: the same server, listing the registry instead of seats.
    pub(in crate::commands::ctx) fn wrap(
        port: u16,
        state: StateDir,
        control: CommandSender,
        self_check: fn() -> bool,
        short: String,
    ) -> Self {
        let mut host = Self::new(port, state, control, Box::new(self_check));
        host.kind = HostKind::Wrap { short };
        host
    }

    fn new(
        port: u16,
        state: StateDir,
        control: CommandSender,
        self_check: Box<dyn Fn() -> bool>,
    ) -> Self {
        let port_notice = (port == 0).then(|| {
            format!("web UI: web_port 0 is not allowed; using the default {DEFAULT_PORT}")
        });
        let port = if port == 0 { DEFAULT_PORT } else { port };
        Self {
            kind: HostKind::Dashboard,
            following_wrap: None,
            port_notice,
            port,
            state,
            control,
            self_check,
            verdict: None,
            mode: Mode::Off,
            last_try: None,
        }
    }

    /// Starts, keeps or stops the server for `live_web_panes` (live panes whose seat allows the
    /// web UI). Returns a one-line notice when something worth telling the operator changed.
    pub(in crate::commands::ctx) fn tick(
        &mut self,
        live_web_panes: usize,
        now: Instant,
    ) -> Option<String> {
        let notice = self.tick_inner(live_web_panes, now);
        if live_web_panes == 0 {
            return notice;
        }
        match (self.port_notice.take(), notice) {
            (Some(port), Some(other)) => Some(format!("{port}; {other}")),
            (port, other) => port.or(other),
        }
    }

    fn tick_inner(&mut self, live_web_panes: usize, now: Instant) -> Option<String> {
        if live_web_panes == 0 {
            if matches!(self.mode, Mode::Off) {
                return None;
            }
            self.release();
            self.mode = Mode::Off;
            self.last_try = None;
            return None;
        }
        if let Mode::Hosting { server, .. } = &self.mode {
            if server.is_running() {
                return None;
            }
            self.release();
            self.mode = Mode::Failed("the web server stopped unexpectedly".to_string());
            return Some("web UI: the server stopped unexpectedly; retrying".to_string());
        }
        if matches!(self.mode, Mode::Tainted) {
            return None;
        }
        if self
            .last_try
            .is_some_and(|at| now.saturating_duration_since(at) < RETRY)
        {
            return None;
        }
        self.last_try = Some(now);
        let passes = match self.verdict {
            Some(passes) => passes,
            None => {
                let passes = (self.self_check)();
                self.verdict = Some(passes);
                passes
            }
        };
        if !passes {
            self.mode = Mode::Tainted;
            return Some(format!(
                "web UI: not hosted here (this {} runs under an agent, so it shows no key)",
                match self.kind {
                    HostKind::Dashboard => "dashboard",
                    HostKind::Wrap { .. } => "session",
                }
            ));
        }
        // A wrap leaves the port to the dashboard that replaces the wrap host which just stopped.
        if matches!(self.kind, HostKind::Wrap { .. }) && super::successor_pending(&self.state) {
            self.mode = Mode::Following;
            return None;
        }
        let was_following = matches!(self.mode, Mode::Following);
        match bind_loopback(self.port) {
            Ok(listeners) => match self.host(listeners) {
                Ok(()) => Some(self.hosting_notice(was_following)),
                Err(reason) => self.fail(reason),
            },
            Err(Bind::InUse) => {
                self.following_wrap = super::wrap_host_short(&self.state);
                self.mode = Mode::Following;
                None
            }
            Err(Bind::Failed(reason)) => self.fail(reason),
        }
    }

    /// Never carries the key.
    fn hosting_notice(&self, took_over: bool) -> String {
        let url = format!("http://127.0.0.1:{}", self.port);
        match (&self.kind, took_over) {
            (HostKind::Dashboard, true) => {
                "web UI: took over hosting; reopen the page and enter the key".to_string()
            }
            (HostKind::Dashboard, false) => format!("web UI: {url} (^A U shows the key)"),
            (HostKind::Wrap { .. }, took_over) => format!(
                "web UI: this session {} {url}/; its key shows in the status bar for {} s when the session is idle",
                if took_over {
                    "took over hosting"
                } else {
                    "now hosts"
                },
                KEY_OVERLAY_TTL.as_secs()
            ),
        }
    }

    fn fail(&mut self, reason: String) -> Option<String> {
        let changed = !matches!(&self.mode, Mode::Failed(old) if *old == reason);
        self.mode = Mode::Failed(reason.clone());
        changed.then(|| format!("web UI: {reason}"))
    }

    fn host(&mut self, listeners: Vec<TcpListener>) -> Result<(), String> {
        let shared = Arc::new(Shared::new(
            Arc::new(Bridge::default()),
            Auth::mint(),
            self.port,
            self.state.clone(),
            self.control.clone(),
        ));
        let server = Server::start(listeners, Arc::clone(&shared))
            .map_err(|e| format!("cannot start the server: {e}"))?;
        let own = match &self.kind {
            HostKind::Dashboard => None,
            HostKind::Wrap { short } => {
                shared.bridge.set_own(HashSet::from([short.clone()]));
                Some(short.clone())
            }
        };
        super::glue::spawn_builder(
            Arc::clone(&shared.bridge),
            self.state.clone(),
            Arc::clone(&shared.links),
            own,
        );
        self.write_endpoint();
        self.mode = Mode::Hosting { server, shared };
        Ok(())
    }

    /// Display-only `{pid, port}`, plus who a wrap host is; never the key, never authority.
    fn write_endpoint(&self) {
        let (pid, port) = (std::process::id(), self.port);
        self.write_record(&match &self.kind {
            HostKind::Dashboard => serde_json::json!({ "pid": pid, "port": port }),
            HostKind::Wrap { short } => {
                serde_json::json!({ "pid": pid, "port": port, "kind": "wrap", "short": short })
            }
        });
    }

    fn write_record(&self, body: &serde_json::Value) {
        let path = endpoint_path(&self.state);
        let Some(dir) = path.parent() else {
            return;
        };
        let _ = std::fs::create_dir_all(dir);
        let _ = write_private(&path, body.to_string().as_bytes());
    }

    /// Releases the port for the dashboard this process is about to become. The record it leaves
    /// keeps other wraps off the port for a few seconds; a dashboard ignores it.
    pub(in crate::commands::ctx) fn release_to_successor(&mut self) {
        if !self.is_hosting() {
            return;
        }
        // Written before the port is free, so no wrap can bind in between.
        self.write_record(&serde_json::json!({
            "pid": std::process::id(), "port": self.port, "successor": true,
        }));
        self.mode = Mode::Off;
    }

    pub(in crate::commands::ctx) fn hosting_port(&self) -> Option<u16> {
        self.is_hosting().then_some(self.port)
    }

    /// The access key, for the hosting wrap's own status bar and nothing else.
    pub(in crate::commands::ctx) fn display_key(&self) -> Option<String> {
        match &self.mode {
            Mode::Hosting { shared, .. } => Some(shared.auth.display()),
            _ => None,
        }
    }

    /// The bridge the served page reads screens from.
    pub(in crate::commands::ctx) fn page_board(&self) -> Option<Arc<Bridge>> {
        self.bridge().cloned()
    }

    /// Stops serving and releases the port; removes the endpoint record only if it is ours.
    fn release(&mut self) {
        if let Mode::Hosting { .. } = self.mode {
            self.mode = Mode::Off;
            let path = endpoint_path(&self.state);
            let ours = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                .and_then(|v| v.get("pid").and_then(serde_json::Value::as_u64))
                == Some(u64::from(std::process::id()));
            if ours {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    fn bridge(&self) -> Option<&Arc<Bridge>> {
        match &self.mode {
            Mode::Hosting { shared, .. } => Some(&shared.bridge),
            _ => None,
        }
    }

    /// Hands the loop's latest overview inputs to the server; a no-op unless hosting.
    pub(in crate::commands::ctx::dash) fn publish(&self, input: impl FnOnce() -> OverviewInput) {
        if let Some(bridge) = self.bridge() {
            bridge.publish_input(input());
        }
    }

    /// The panes a browser is watching right now: the only screens worth serialising.
    pub(in crate::commands::ctx::dash) fn watched(&self, now: Instant) -> Vec<String> {
        self.bridge().map(|b| b.watched(now)).unwrap_or_default()
    }

    pub(in crate::commands::ctx::dash) fn has_screen(&self, short: &str) -> bool {
        self.bridge().is_some_and(|b| b.has_screen(short))
    }

    pub(in crate::commands::ctx::dash) fn publish_screen(&self, short: &str, frame: String) {
        if let Some(bridge) = self.bridge() {
            bridge.publish_screen(short, frame);
        }
    }

    /// The page address, with no key in it. A follower names the host's address; a tainted
    /// dashboard only does so while a record shows a live host.
    pub(in crate::commands::ctx::dash) fn url(&self) -> Option<String> {
        let url = format!("http://127.0.0.1:{}/", self.port);
        match self.mode {
            Mode::Hosting { .. } | Mode::Following => Some(url),
            Mode::Tainted => super::status_line(&self.state).map(|_| url),
            Mode::Off | Mode::Failed(_) => None,
        }
    }

    /// What `^A U` puts on the clipboard: the address alone. The clipboard is readable by every
    /// process of this user, so it never carries the key.
    pub(in crate::commands::ctx::dash) fn copy_text(&self) -> Option<String> {
        self.url()
    }

    /// The lines of the `^A U` overlay. Only a dashboard that hosts (and so passed the
    /// self-check) lists the key; anything else says who hosts, or why nobody does. These lines
    /// are drawn on the dashboard's own screen and nowhere else.
    pub(in crate::commands::ctx::dash) fn overlay_lines(&self) -> Vec<String> {
        let url = format!("http://127.0.0.1:{}/", self.port);
        match &self.mode {
            Mode::Hosting { shared, .. } => vec![
                format!("address  {url}"),
                format!("key      {}", shared.auth.display()),
                "Open the address and type the key. It is shown only here.".to_string(),
                "^A U copied the address; the key is never copied.".to_string(),
            ],
            Mode::Following | Mode::Tainted => {
                let wrap = super::wrap_host_short(&self.state);
                let host = match (super::live_endpoint(&self.state), &wrap) {
                    (Some((pid, _)), Some(short)) => {
                        format!("hosted by zirv session {short} (pid {pid})")
                    }
                    (Some((pid, _)), None) => format!("hosted by dashboard pid {pid}"),
                    (None, _) => "no live host recorded".to_string(),
                };
                let why = if matches!(self.mode, Mode::Tainted) {
                    "this dashboard runs under an agent and never hosts"
                } else if wrap.is_some() {
                    "a zirv session holds the port"
                } else {
                    "another dashboard holds the port"
                };
                let place = if wrap.is_some() {
                    "status bar, when it starts hosting and is idle"
                } else {
                    "own dashboard"
                };
                vec![
                    format!("address  {url}"),
                    host,
                    format!("{why}: the key is shown only in the host's {place}."),
                ]
            }
            Mode::Failed(reason) => vec![format!("web UI: {reason}")],
            Mode::Off => vec![
                "The web UI starts with the first live pane and stops with the last.".to_string(),
            ],
        }
    }

    /// The header segment: the address only. The key is on the `^A U` overlay and nowhere else,
    /// because a header repeats on every frame a terminal multiplexer can capture.
    pub(in crate::commands::ctx::dash) fn header_label(&self) -> Option<String> {
        match &self.mode {
            Mode::Hosting { .. } => Some(format!("web :{}", self.port)),
            Mode::Following => Some(match &self.following_wrap {
                Some(short) => format!("web :{} (hosted by session {short})", self.port),
                None => format!("web :{} (hosted by another dashboard)", self.port),
            }),
            Mode::Tainted => self
                .url()
                .map(|_| format!("web :{} (read-only here)", self.port)),
            Mode::Off | Mode::Failed(_) => None,
        }
    }

    pub(in crate::commands::ctx) fn is_hosting(&self) -> bool {
        matches!(self.mode, Mode::Hosting { .. })
    }

    #[cfg(test)]
    fn key_for_test(&self) -> Option<String> {
        match &self.mode {
            Mode::Hosting { shared, .. } => Some(shared.auth.display()),
            _ => None,
        }
    }
}

impl Drop for WebHost {
    fn drop(&mut self) {
        self.release();
    }
}

enum Bind {
    /// Another process holds the v4 or the v6 loopback port.
    InUse,
    Failed(String),
}

/// Binds the loopback port on v4 and v6. Browsers send `localhost` to `::1` first, so a process
/// holding `[::1]:port` could pose as this server and ask for the key: a held v6 port means no
/// hosting. A machine without IPv6 hosts on v4 only.
fn bind_loopback(port: u16) -> Result<Vec<TcpListener>, Bind> {
    let v4 = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => listener,
        Err(e) if e.kind() == ErrorKind::AddrInUse => return Err(Bind::InUse),
        Err(e) => {
            return Err(Bind::Failed(format!(
                "cannot listen on 127.0.0.1:{port}: {e}"
            )));
        }
    };
    match TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
        Ok(v6) => Ok(vec![v4, v6]),
        Err(e) if e.kind() == ErrorKind::AddrInUse => Err(Bind::InUse),
        Err(e) if ipv6_unavailable(&e) => Ok(vec![v4]),
        Err(e) => Err(Bind::Failed(format!("cannot listen on [::1]:{port}: {e}"))),
    }
}

/// EADDRNOTAVAIL or EAFNOSUPPORT: the machine has no IPv6 loopback.
fn ipv6_unavailable(e: &std::io::Error) -> bool {
    // 99/97 Linux, 49/47 macOS, 10049/10047 Windows.
    e.kind() == ErrorKind::AddrNotAvailable
        || e.kind() == ErrorKind::Unsupported
        || matches!(e.raw_os_error(), Some(97 | 47 | 10047))
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn free_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    }

    fn host(port: u16, state: &StateDir, passes: bool) -> WebHost {
        WebHost::new(
            port,
            state.clone(),
            crate::commands::ctx::dash::commands::channel().0,
            Box::new(move || passes),
        )
    }

    fn state() -> (tempfile::TempDir, StateDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(dir.path().to_path_buf());
        (dir, state)
    }

    #[test]
    fn web_host_starts_with_the_first_live_pane_and_stops_with_the_last() {
        let (_dir, state) = state();
        let port = free_port();
        let mut web = host(port, &state, true);
        let t0 = Instant::now();
        assert!(web.tick(0, t0).is_none());
        assert!(!web.is_hosting(), "no live pane, no server");
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_ok(),
            "port untouched"
        );

        let notice = web.tick(1, t0);
        assert!(web.is_hosting());
        let key = web.key_for_test().expect("key");
        assert!(notice.is_some_and(|n| n.contains(&port.to_string()) && !n.contains(&key)));
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_err(),
            "the port is held"
        );
        assert!(endpoint_path(&state).exists());

        assert!(web.tick(2, t0).is_none(), "more panes change nothing");
        assert!(web.is_hosting());

        web.tick(0, t0);
        assert!(!web.is_hosting());
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_ok(),
            "the last pane ending frees the port"
        );
        assert!(
            !endpoint_path(&state).exists(),
            "the record goes with the host"
        );
    }

    #[test]
    fn a_follower_never_binds_while_the_host_listens_and_takes_over_after_it_stops() {
        let (_dir, state) = state();
        let port = free_port();
        let mut first = host(port, &state, true);
        let mut second = host(port, &state, true);
        let t0 = Instant::now();
        first.tick(1, t0);
        assert!(first.is_hosting());

        second.tick(1, t0);
        assert!(!second.is_hosting(), "the port is the lock");
        assert!(second.header_label().is_some_and(|l| !l.contains("key")));
        assert!(second.key_for_test().is_none());
        assert!(
            second.url().is_some(),
            "a follower still names the read-only address"
        );

        first.tick(0, t0);
        assert!(!second.is_hosting(), "not before its retry is due");
        second.tick(1, t0 + Duration::from_millis(100));
        assert!(!second.is_hosting(), "retries about once a second");
        let notice = second.tick(1, t0 + RETRY + Duration::from_millis(100));
        assert!(second.is_hosting(), "takes over once the host stopped");
        assert!(notice.is_some_and(|n| n.contains("took over")));
    }

    #[test]
    fn a_tainted_dashboard_never_binds_the_web_port() {
        let (_dir, state) = state();
        let port = free_port();
        let mut web = host(port, &state, false);
        let t0 = Instant::now();
        let notice = web.tick(1, t0);
        assert!(!web.is_hosting());
        assert!(notice.is_some_and(|n| n.contains("not hosted here")));
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_ok(),
            "it never bound"
        );
        for step in 1..5 {
            web.tick(1, t0 + RETRY * step);
        }
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_ok(),
            "and never retries"
        );
        assert!(web.bridge().is_none());
    }

    #[test]
    fn the_key_is_never_displayed_by_a_supervisor_that_fails_its_self_check() {
        let (_dir, state) = state();
        let port = free_port();
        // A real host elsewhere holds the port and has a key.
        let mut real = host(port, &state, true);
        real.tick(1, Instant::now());
        let key = real.key_for_test().expect("host key");
        for label in [host(port, &state, false).header_label(), {
            let mut tainted = host(port, &state, false);
            tainted.tick(1, Instant::now());
            tainted.header_label()
        }] {
            let shown = label.unwrap_or_default();
            assert!(!shown.contains(&key), "{shown}");
            assert!(!shown.contains("key "), "{shown}");
        }
        assert!(real.header_label().is_some_and(|l| !l.contains(&key)));
    }

    #[test]
    fn the_host_key_is_never_written_under_the_state_dir() {
        let (dir, state) = state();
        let port = free_port();
        let mut web = host(port, &state, true);
        web.tick(1, Instant::now());
        let key = web.key_for_test().expect("key");
        let plain = key.replace('-', "");
        let mut files = 0;
        let mut stack = vec![dir.path().to_path_buf()];
        while let Some(path) = stack.pop() {
            for entry in std::fs::read_dir(&path).expect("dir").flatten() {
                let p = entry.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                files += 1;
                let text = String::from_utf8_lossy(&std::fs::read(&p).expect("read")).into_owned();
                assert!(
                    !text.contains(&key) && !text.contains(&plain),
                    "{}",
                    p.display()
                );
            }
        }
        assert!(files >= 1, "the endpoint record exists and was scanned");
        let endpoint = std::fs::read_to_string(endpoint_path(&state)).expect("endpoint");
        assert!(endpoint.contains(&port.to_string()));
    }

    #[test]
    fn status_shows_the_web_url_without_the_key() {
        let (_dir, state) = state();
        assert!(
            super::super::status_line(&state).is_none(),
            "no host, no line"
        );
        let port = free_port();
        let mut web = host(port, &state, true);
        web.tick(1, Instant::now());
        let key = web.key_for_test().expect("key");
        let line = super::super::status_line(&state).expect("a line while hosting");
        assert!(line.contains(&format!("http://127.0.0.1:{port}")), "{line}");
        assert!(
            !line.contains(&key) && !line.contains(&key.replace('-', "")),
            "{line}"
        );
        web.tick(0, Instant::now());
        assert!(super::super::status_line(&state).is_none());
    }

    #[test]
    fn ctrl_a_u_copies_no_secret() {
        let (_dir, state) = state();
        let mut web = host(free_port(), &state, true);
        assert!(web.copy_text().is_none(), "nothing to copy while off");
        web.tick(1, Instant::now());
        let key = web.key_for_test().expect("key");
        let copied = web.copy_text().expect("an address");
        assert_eq!(copied, format!("http://127.0.0.1:{}/", web.port));
        assert!(!copied.contains(&key) && !copied.contains(&key.replace('-', "")));
        assert!(
            !copied.contains('#') && !copied.contains('?'),
            "no fragment or query"
        );
    }

    #[test]
    fn a_hosted_dashboard_serves_the_published_overview_and_frees_the_port() {
        use std::io::{Read, Write};
        let (_dir, state) = state();
        let port = free_port();
        let mut web = host(port, &state, true);
        web.tick(1, Instant::now());
        let key = web.key_for_test().expect("key");
        web.publish(|| OverviewInput {
            host_pid: std::process::id(),
            now: 5,
            seats: vec![super::super::view::SeatIn {
                key: "orch0001".to_string(),
                name: "demo".to_string(),
                agent: "claude".to_string(),
                active: true,
                panes: Vec::new(),
            }],
            ..OverviewInput::default()
        });
        let ask = |auth: &str| {
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
            stream
                .write_all(
                    format!("GET /api/overview HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{auth}\r\n")
                        .as_bytes(),
                )
                .expect("write");
            let mut out = String::new();
            let _ = stream.read_to_string(&mut out);
            out
        };
        assert!(ask("").starts_with("HTTP/1.1 401"), "no key, no data");
        let bearer = format!("Authorization: Bearer {key}\r\n");
        let mut answer = String::new();
        for _ in 0..100 {
            answer = ask(&bearer);
            if answer.starts_with("HTTP/1.1 200") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("\"name\":\"demo\""), "{answer}");
        web.tick(0, Instant::now());
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_ok(),
            "the port is free once the host stops"
        );
    }

    #[test]
    fn ctrl_a_u_shows_the_key_in_an_overlay_on_the_host_only() {
        let (_dir, state) = state();
        let port = free_port();
        let mut host_web = host(port, &state, true);
        host_web.tick(1, Instant::now());
        let key = host_web.key_for_test().expect("key");
        let hosting = host_web.overlay_lines().join("\n");
        assert!(hosting.contains(&key), "{hosting}");
        assert!(hosting.contains(&format!("http://127.0.0.1:{port}/")));

        let mut follower = host(port, &state, true);
        follower.tick(1, Instant::now());
        let tainted_state = {
            let mut t = host(port, &state, false);
            t.tick(1, Instant::now());
            t
        };
        for other in [&follower, &tainted_state] {
            let text = other.overlay_lines().join("\n");
            assert!(
                !text.contains(&key) && !text.contains(&key.replace('-', "")),
                "{text}"
            );
            assert!(
                text.contains(&format!("pid {}", std::process::id())),
                "names the host: {text}"
            );
        }
        let off = host(free_port(), &state, true).overlay_lines().join("\n");
        assert!(
            !off.contains(&key) && off.contains("first live pane"),
            "{off}"
        );
    }

    #[test]
    fn a_pane_less_dashboard_is_off_and_names_no_url() {
        let (_dir, state) = state();
        let web = host(free_port(), &state, true);
        assert!(web.url().is_none() && web.header_label().is_none());
    }

    #[test]
    fn the_header_never_contains_the_key() {
        let (_dir, state) = state();
        let port = free_port();
        let mut web = host(port, &state, true);
        web.tick(1, Instant::now());
        let key = web.key_for_test().expect("key");
        let label = web.header_label().expect("a label while hosting");
        assert!(label.contains(&port.to_string()), "{label}");
        assert!(
            !label.contains(&key) && !label.contains(&key.replace('-', "")),
            "{label}"
        );
        assert!(!label.to_ascii_lowercase().contains("key"), "{label}");
    }

    #[test]
    fn the_key_overlay_closes_itself_after_its_timeout() {
        let t0 = Instant::now();
        assert!(!key_overlay_expired(t0, t0));
        assert!(!key_overlay_expired(
            t0,
            t0 + KEY_OVERLAY_TTL - Duration::from_millis(1)
        ));
        assert!(key_overlay_expired(t0, t0 + KEY_OVERLAY_TTL));
        assert!(KEY_OVERLAY_TTL <= Duration::from_secs(10));
    }

    #[test]
    fn a_held_ipv6_loopback_port_prevents_hosting() {
        let (_dir, state) = state();
        // Hold a v6 loopback port whose v4 twin is free; skip where the machine has no IPv6.
        let Ok(held) = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) else {
            return;
        };
        let port = held.local_addr().expect("addr").port();
        if TcpListener::bind(("127.0.0.1", port)).is_err() {
            return;
        }
        let mut web = host(port, &state, true);
        web.tick(1, Instant::now());
        assert!(!web.is_hosting(), "another process holds [::1]:{port}");
        assert!(web.key_for_test().is_none());
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_ok(),
            "the v4 listener is not kept"
        );
        drop(held);
        web.tick(1, Instant::now() + RETRY * 2);
        assert!(web.is_hosting(), "hosts once the v6 port is free");
        if let Ok(v6) = TcpListener::bind((Ipv6Addr::LOCALHOST, port)) {
            panic!("the host should hold [::1] too: {v6:?}");
        }
    }

    #[test]
    fn dropping_the_web_host_removes_its_endpoint_record() {
        let (_dir, state) = state();
        let mut web = host(free_port(), &state, true);
        web.tick(1, Instant::now());
        assert!(endpoint_path(&state).exists());
        drop(web);
        assert!(!endpoint_path(&state).exists());
    }

    #[test]
    fn web_port_zero_falls_back_to_the_default_with_a_notice() {
        let (_dir, state) = state();
        let web = host(0, &state, true);
        assert_eq!(web.port, DEFAULT_PORT);
        assert!(
            web.port_notice
                .clone()
                .is_some_and(|n| n.contains("0") && n.contains("7676"))
        );
    }

    fn wrap_host(port: u16, state: &StateDir) -> WebHost {
        WebHost::wrap(
            port,
            state.clone(),
            crate::commands::ctx::dash::commands::channel().0,
            || true,
            "abcd1234".to_string(),
        )
    }

    fn has_key(text: &str, key: &str) -> bool {
        text.contains(key) || text.contains(&key.replace('-', ""))
    }

    #[test]
    fn a_wrap_host_marks_only_its_own_session_as_own() {
        let (_dir, state) = state();
        let mut web = wrap_host(free_port(), &state);
        web.tick(1, Instant::now());
        let board = web.page_board().expect("hosting");
        assert!(board.is_own("abcd1234"));
        assert!(!board.is_own("eeee5678"));
    }

    #[test]
    fn a_wrap_host_records_kind_and_short_in_the_endpoint_record() {
        let (_dir, state) = state();
        let mut web = wrap_host(free_port(), &state);
        web.tick(1, Instant::now());
        let text = std::fs::read_to_string(endpoint_path(&state)).expect("record");
        let record: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(record["kind"], "wrap");
        assert_eq!(record["short"], "abcd1234");
        assert!(!has_key(&text, &web.display_key().expect("key")));
    }

    #[test]
    fn wrap_host_notices_never_contain_the_key() {
        let (_dir, state) = state();
        let port = free_port();
        let t0 = Instant::now();
        let mut first = wrap_host(port, &state);
        let started = first.tick(1, t0).expect("a notice");
        assert!(started.contains("now hosts"), "{started}");
        assert!(!has_key(&started, &first.display_key().expect("key")));
        let mut second = wrap_host(port, &state);
        assert!(second.tick(1, t0).is_none());
        drop(first);
        let took = second.tick(1, t0 + RETRY).expect("a notice");
        assert!(took.contains("took over"), "{took}");
        assert!(!has_key(&took, &second.display_key().expect("key")));
    }

    #[test]
    fn a_dashboard_following_a_wrap_host_names_the_session_and_shows_no_key() {
        let (_dir, state) = state();
        let port = free_port();
        let mut wrap = wrap_host(port, &state);
        wrap.tick(1, Instant::now());
        let key = wrap.display_key().expect("key");
        let mut dashboard = host(port, &state, true);
        dashboard.tick(1, Instant::now());
        let header = dashboard.header_label().expect("label");
        assert!(header.contains("session abcd1234"), "{header}");
        let overlay = dashboard.overlay_lines().join("\n");
        assert!(overlay.contains("zirv session abcd1234"), "{overlay}");
        assert!(!overlay.contains("dashboard holds"), "{overlay}");
        assert!(!has_key(&overlay, &key) && !has_key(&header, &key));
    }

    #[test]
    fn status_line_names_a_wrap_host() {
        let (_dir, state) = state();
        let mut web = wrap_host(free_port(), &state);
        web.tick(1, Instant::now());
        let line = super::super::status_line(&state).expect("a line");
        assert!(line.contains("zirv session abcd1234"), "{line}");
        assert!(!has_key(&line, &web.display_key().expect("key")));
        // A hand-written record never puts control characters on a terminal.
        std::fs::write(
            endpoint_path(&state),
            serde_json::json!({
                "pid": std::process::id(), "port": 1, "kind": "wrap", "short": "\u{1b}[2J",
            })
            .to_string(),
        )
        .expect("write");
        let forged = super::super::status_line(&state).expect("a line");
        assert!(!forged.contains('\u{1b}'), "{forged}");
    }

    #[cfg(unix)]
    fn successor_record(state: &StateDir, pid: u32, age: Duration) {
        let path = endpoint_path(state);
        std::fs::create_dir_all(path.parent().expect("dir")).expect("mkdir");
        std::fs::write(
            &path,
            serde_json::json!({ "pid": pid, "port": 1, "successor": true }).to_string(),
        )
        .expect("write");
        std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(std::time::SystemTime::now() - age))
            .expect("mtime");
    }

    #[cfg(unix)]
    #[test]
    fn a_wrap_follower_defers_to_a_fresh_successor_record_at_most_five_seconds() {
        let (_dir, state) = state();
        let other = std::os::unix::process::parent_id();
        let port = free_port();
        let t0 = Instant::now();
        let mut web = wrap_host(port, &state);
        successor_record(&state, other, Duration::ZERO);
        web.tick(1, t0);
        assert!(!web.is_hosting(), "the port is left to the successor");
        assert!(super::super::status_line(&state).is_none());
        successor_record(&state, other, Duration::from_secs(6));
        web.tick(1, t0 + RETRY);
        assert!(web.is_hosting(), "no successor showed up");
    }

    #[cfg(unix)]
    #[test]
    fn a_dashboard_never_defers() {
        let (_dir, state) = state();
        successor_record(&state, std::os::unix::process::parent_id(), Duration::ZERO);
        let mut web = host(free_port(), &state, true);
        web.tick(1, Instant::now());
        assert!(web.is_hosting());
    }
}
