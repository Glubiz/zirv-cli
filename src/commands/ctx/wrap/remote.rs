//! Class-A control of a wrap session from the web UI: serves `c<wrap pid>.sock` with the
//! dashboard's own control server, keeps a screen of the child's output, and types web messages
//! only at verified idle. While no dashboard hosts the web UI, a session with a status bar hosts
//! it itself. Every failure here leaves the terminal session as it was.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]

use std::collections::{HashSet, VecDeque};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::super::announce::{Announcer, Event};
use super::super::config::{CtxConfig, EnvLookup};
use super::super::dash::owner_api::{
    Bridge, Checks, CommandReceiver, CommandSender, ControlServer, DEFAULT_PORT, Outcome, Refusal,
    RefusalKind, Reply, WebCommand, WebHost, channel, frame, mail_blocked, refuse_foreign,
    sanitise_message, send_foreign, stop_foreign, supervised_child_pids,
};
use super::super::dash::pane::{
    codex_approval_dialog_shown, submit_is_due, write_injection_phase1, write_submit_cr,
};
use super::super::sessions;
use super::super::state::StateDir;
use super::super::{INJECTION_SUBMIT_DELAY, proc_tree};
use super::supervision::{InjectionState, PumpEvent, mail_inject_ready};

/// Child output chunks the screen may lag behind before it drops one and starts over.
const TAP_CAPACITY: usize = 256;
const SCREEN_POLL: Duration = Duration::from_millis(50);
/// Least gap between two frames, and between two reads of the screen for a Codex dialog.
const FRAME_EVERY: Duration = Duration::from_millis(100);
const AGENT_PIDS_EVERY: Duration = Duration::from_secs(5);
const MAX_QUEUED: usize = 8;
const MAX_PER_TICK: usize = 32;
const BLIND: &str = "the screen state is unknown; resize the terminal and try again";

/// What the output thread, the pump and the screen thread share.
struct TapState {
    /// `cols << 16 | rows`.
    size: AtomicU32,
    /// Bumped by a handover: older chunks belong to the replaced child.
    epoch: AtomicU32,
    codex: AtomicBool,
    lost: AtomicBool,
    /// Output was dropped, so a Codex dialog could be on screen unseen.
    blind: AtomicBool,
    dialog: AtomicBool,
}

impl TapState {
    fn codex_blocked(&self) -> Option<&'static str> {
        if !self.codex.load(Ordering::SeqCst) {
            return None;
        }
        if self.dialog.load(Ordering::SeqCst) {
            return Some("a Codex approval dialog is open; answer it in its terminal");
        }
        (self.blind.load(Ordering::SeqCst) || self.lost.load(Ordering::SeqCst)).then_some(BLIND)
    }
}

pub(super) struct Chunk {
    epoch: u32,
    pub(super) bytes: Vec<u8>,
}

/// The output thread's end of the screen: never blocks.
#[derive(Clone)]
pub(in crate::commands::ctx) struct ScreenTap {
    tx: mpsc::SyncSender<Chunk>,
    shared: Arc<TapState>,
    epoch: u32,
}

impl ScreenTap {
    /// A first child's tap and the end that reads what it is fed.
    pub(super) fn new(size: (u16, u16), codex: bool) -> (Self, mpsc::Receiver<Chunk>) {
        let shared = Arc::new(TapState {
            size: AtomicU32::new(pack(size)),
            epoch: AtomicU32::new(0),
            codex: AtomicBool::new(codex),
            lost: AtomicBool::new(false),
            blind: AtomicBool::new(false),
            dialog: AtomicBool::new(false),
        });
        let (tx, rx) = mpsc::sync_channel(TAP_CAPACITY);
        let tap = Self {
            tx,
            shared,
            epoch: 0,
        };
        (tap, rx)
    }

    pub(in crate::commands::ctx) fn feed(&self, bytes: &[u8]) {
        let chunk = Chunk {
            epoch: self.epoch,
            bytes: bytes.to_vec(),
        };
        if let Err(mpsc::TrySendError::Full(_)) = self.tx.try_send(chunk) {
            self.shared.lost.store(true, Ordering::SeqCst);
        }
    }
}

fn pack((cols, rows): (u16, u16)) -> u32 {
    u32::from(cols.max(2)) << 16 | u32::from(rows.max(2))
}

fn rows_cols(size: u32) -> (u16, u16) {
    (size as u16, (size >> 16) as u16)
}

fn parser_of(size: u32) -> vt100::Parser {
    let (rows, cols) = rows_cols(size);
    vt100::Parser::new(rows, cols, 0)
}

/// The bridge of the page this wrap serves, while it hosts.
type PageSlot = Arc<Mutex<Option<Arc<Bridge>>>>;

/// The screen thread's state; `step` is one turn of its loop.
struct ScreenView {
    short: String,
    board: Arc<Bridge>,
    page: PageSlot,
    shared: Arc<TapState>,
    parser: vt100::Parser,
    size: u32,
    epoch: u32,
    dirty: bool,
    unread: bool,
    framed: Option<Instant>,
    read: Option<Instant>,
}

impl ScreenView {
    fn new(short: &str, board: Arc<Bridge>, page: PageSlot, shared: Arc<TapState>) -> Self {
        let size = shared.size.load(Ordering::SeqCst);
        Self {
            short: short.to_string(),
            board,
            page,
            epoch: shared.epoch.load(Ordering::SeqCst),
            shared,
            parser: parser_of(size),
            size,
            dirty: false,
            unread: false,
            framed: None,
            read: None,
        }
    }

    fn step(&mut self, chunk: Option<Chunk>, now: Instant) {
        let epoch = self.shared.epoch.load(Ordering::SeqCst);
        let size = self.shared.size.load(Ordering::SeqCst);
        if epoch != self.epoch {
            (self.epoch, self.size) = (epoch, size);
            self.parser = parser_of(size);
            (self.dirty, self.unread) = (true, true);
            self.shared.blind.store(false, Ordering::SeqCst);
        } else if size != self.size {
            self.size = size;
            let (rows, cols) = rows_cols(size);
            self.parser.screen_mut().set_size(rows, cols);
            (self.dirty, self.unread) = (true, true);
            // A TUI redraws everything on a resize, so the screen is whole again.
            self.shared.blind.store(false, Ordering::SeqCst);
        }
        if self.shared.lost.swap(false, Ordering::SeqCst) {
            self.shared.blind.store(true, Ordering::SeqCst);
            self.parser = parser_of(size);
            (self.dirty, self.unread) = (true, true);
        }
        if let Some(chunk) = chunk.filter(|chunk| chunk.epoch == self.epoch) {
            self.parser.process(&chunk.bytes);
            (self.dirty, self.unread) = (true, true);
        }
        let due = |last: Option<Instant>| {
            last.is_none_or(|at| now.saturating_duration_since(at) >= FRAME_EVERY)
        };
        if self.unread && due(self.read) {
            let dialog = self.shared.codex.load(Ordering::SeqCst)
                && codex_approval_dialog_shown(&self.parser.screen().contents());
            self.shared.dialog.store(dialog, Ordering::SeqCst);
            (self.unread, self.read) = (false, Some(now));
        }
        let page = self.page.lock().ok().and_then(|page| page.clone());
        let watched: Vec<&Arc<Bridge>> = [Some(&self.board), page.as_ref()]
            .into_iter()
            .flatten()
            .filter(|board| board.watched(now).contains(&self.short))
            .collect();
        let stale = self.dirty && due(self.framed);
        if watched
            .iter()
            .any(|board| stale || !board.has_screen(&self.short))
        {
            let shown = frame(self.parser.screen());
            for board in watched {
                board.publish_screen(&self.short, shown.clone());
            }
            (self.dirty, self.framed) = (false, Some(now));
        }
    }
}

fn screen_loop(mut view: ScreenView, rx: &mpsc::Receiver<Chunk>, stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        let chunk = match rx.recv_timeout(SCREEN_POLL) {
            Ok(chunk) => Some(chunk),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        view.step(chunk, Instant::now());
    }
}

/// What must hold before a wrap serves its socket. Injected so a test never asserts a live verdict.
pub(in crate::commands::ctx) struct Gates<'a> {
    pub self_check: &'a dyn Fn() -> bool,
    pub checks: Checks,
    pub signal_bound: bool,
    pub no_supervise: bool,
}

/// What one pump tick lends the owner.
pub(in crate::commands::ctx) struct Tick<'a> {
    pub writer: &'a Arc<Mutex<Box<dyn Write + Send>>>,
    pub supervision: &'a mut InjectionState,
    pub turn_signal: bool,
    pub debounce: Duration,
    pub idle_quiet: Duration,
    /// Another zirv line still owes its submit.
    pub other_pending: bool,
    /// Zirv typed another line in this tick.
    pub other_typed: bool,
    /// The status bar can show a key right now.
    pub bar_active: bool,
    /// Where a message to a session whose repository is gone is sent from.
    pub repo: &'a Path,
    pub env: EnvLookup<'a>,
    pub now: Instant,
}

/// A typed message that still owes its carriage return.
struct Submit {
    typed: Instant,
    /// The operator's last input when the line was typed.
    input: Instant,
}

pub(in crate::commands::ctx) struct RemoteOwner {
    /// Set once the status bar is up; the port is the lock between all hosts.
    web: Option<WebHost>,
    page: PageSlot,
    server: Option<ControlServer>,
    board: Arc<Bridge>,
    /// The socket and the page this wrap serves share one queue.
    sender: CommandSender,
    commands: CommandReceiver,
    /// Page commands for other sessions that a handover held back; the next tick runs them.
    deferred: Vec<(WebCommand, Sender<Outcome>)>,
    tap: ScreenTap,
    state: StateDir,
    short: String,
    queue: VecDeque<String>,
    submit: Option<Submit>,
    other_typed_at: Option<Instant>,
    /// The turn count when the web last typed or the child was replaced: one line per turn. This is
    /// the web's own cooldown, so a printed advisory or a finished compaction does not hold it.
    held_at_signal: Option<u64>,
    handed_over: bool,
    /// Set by a web interrupt (the agent may put the prompt back in the input box) or a withheld
    /// submit: the box may hold text until the operator submits a line after this.
    held_since: Option<Instant>,
    submitted: bool,
    /// Whether a dialog was open at the last tick: the hooks may close it before the pump reads
    /// the Enter that answered it.
    dialog_open: bool,
    agents_at: Instant,
    stop: Arc<AtomicBool>,
    screen: Option<JoinHandle<()>>,
}

impl RemoteOwner {
    /// `Ok(None)` when this session is not meant to serve; `Err` is why it cannot.
    pub(in crate::commands::ctx) fn start_with(
        cfg: &CtxConfig,
        state: &StateDir,
        pid: u32,
        short: &str,
        size: (u16, u16),
        agent: &str,
        gates: Gates<'_>,
    ) -> Result<Option<Self>, String> {
        if !cfg!(unix) || !cfg.dash.web || gates.no_supervise || !gates.signal_bound {
            return Ok(None);
        }
        if !(gates.self_check)() {
            return Err("this process runs under an agent".to_string());
        }
        let port = match cfg.dash.web_port {
            0 => DEFAULT_PORT,
            port => port,
        };
        Self::serve(state, pid, port, short, size, agent, gates.checks).map(Some)
    }

    fn serve(
        state: &StateDir,
        pid: u32,
        port: u16,
        short: &str,
        size: (u16, u16),
        agent: &str,
        checks: Checks,
    ) -> Result<Self, String> {
        let board = Arc::new(Bridge::default());
        board.set_own(HashSet::from([short.to_string()]));
        board.set_overview("[]".to_string());
        let (tap, rx) = ScreenTap::new(size, agent == "codex");
        let stop = Arc::new(AtomicBool::new(false));
        let page = PageSlot::default();
        let view = ScreenView::new(
            short,
            Arc::clone(&board),
            Arc::clone(&page),
            Arc::clone(&tap.shared),
        );
        let screen = {
            let stop = Arc::clone(&stop);
            std::thread::Builder::new()
                .name("zirv-wrap-screen".to_string())
                .spawn(move || screen_loop(view, &rx, &stop))
                .map_err(|error| error.to_string())?
        };
        let (sender, commands) = channel();
        let mut owner = Self {
            web: None,
            page,
            server: None,
            board: Arc::clone(&board),
            sender: sender.clone(),
            commands,
            deferred: Vec::new(),
            tap,
            state: state.clone(),
            short: short.to_string(),
            queue: VecDeque::new(),
            submit: None,
            other_typed_at: None,
            held_at_signal: None,
            handed_over: false,
            held_since: None,
            submitted: false,
            dialog_open: false,
            agents_at: Instant::now(),
            stop,
            screen: Some(screen),
        };
        owner.server = Some(ControlServer::start(
            state, pid, port, sender, board, checks,
        )?);
        owner.refresh_agent_pids();
        Ok(owner)
    }

    /// Lets this session host the web UI while nothing else does. A session without a status bar
    /// never hosts: nobody could read its key, and it would block every later host.
    pub(in crate::commands::ctx) fn join_web(
        &mut self,
        port: u16,
        bar_installed: bool,
        self_check: fn() -> bool,
    ) {
        if !bar_installed {
            return;
        }
        self.web = Some(WebHost::wrap(
            port,
            self.state.clone(),
            self.sender.clone(),
            self_check,
            self.short.clone(),
        ));
    }

    /// The port this session serves the web UI on, while it does.
    pub(in crate::commands::ctx) fn hosting_port(&self) -> Option<u16> {
        self.web.as_ref().and_then(WebHost::hosting_port)
    }

    /// For the status bar only.
    pub(in crate::commands::ctx) fn display_key(&self) -> Option<String> {
        self.web.as_ref().and_then(WebHost::display_key)
    }

    /// Keeps, takes over or follows the web port: one bind attempt a second while another holds it.
    fn tick_web(&mut self, bar_active: bool, now: Instant) -> Option<String> {
        let web = self.web.as_mut()?;
        let wanted = bar_active || web.is_hosting();
        let notice = web.tick(usize::from(wanted), now);
        if let Ok(mut page) = self.page.lock() {
            *page = web.page_board();
        }
        notice
    }

    pub(in crate::commands::ctx) fn tap(&self) -> ScreenTap {
        self.tap.clone()
    }

    pub(in crate::commands::ctx) fn resize(&self, size: (u16, u16)) {
        self.tap.shared.size.store(pack(size), Ordering::SeqCst);
    }

    /// The child is being replaced: nothing queued for the old one reaches the new one, while what
    /// the page asked of other sessions runs at the next tick. Returns the new child's tap and,
    /// when messages were lost, the notice saying so.
    pub(in crate::commands::ctx) fn handover(
        &mut self,
        size: (u16, u16),
        agent: &str,
    ) -> (ScreenTap, Option<String>) {
        let mut refused_send = false;
        for _ in 0..MAX_PER_TICK {
            let Some((command, peer, reply)) = self.commands.take_next() else {
                break;
            };
            let elsewhere = matches!(
                &command,
                WebCommand::Send { short, .. } | WebCommand::Stop { short } if *short != self.short
            );
            if peer.is_none() && elsewhere && self.deferred.len() < MAX_PER_TICK {
                self.deferred.push((command, reply));
                continue;
            }
            refused_send |= peer.is_none() && matches!(command, WebCommand::Send { .. });
            let _ = reply.send(refused(RefusalKind::Conflict, "a handover is in progress"));
        }
        let mut notice = self.drop_queued("the session was handed over");
        if refused_send {
            let lost = "web: a message from the web page was refused during the handover; resend";
            notice = Some(notice.map_or_else(|| lost.to_string(), |n| format!("{n}; {lost}")));
        }
        self.resize(size);
        self.tap
            .shared
            .codex
            .store(agent == "codex", Ordering::SeqCst);
        self.tap.shared.dialog.store(false, Ordering::SeqCst);
        self.tap.epoch = self.tap.shared.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.handed_over = true;
        (self.tap(), notice)
    }

    pub(in crate::commands::ctx) fn drop_queued(&mut self, why: &str) -> Option<String> {
        let unsubmitted = self.submit.take().is_some();
        let dropped = self.queue.len();
        self.queue.clear();
        let mut lost = Vec::new();
        if unsubmitted {
            lost.push("a typed message was not submitted".to_string());
        }
        if dropped > 0 {
            lost.push(format!("{dropped} queued message(s) dropped"));
        }
        (!lost.is_empty()).then(|| format!("web: {}, {why}; resend", lost.join(" and ")))
    }

    /// Whether a web message was submitted since the last call.
    pub(in crate::commands::ctx) fn take_submitted(&mut self) -> bool {
        std::mem::take(&mut self.submitted)
    }

    pub(in crate::commands::ctx) fn has_pending_submit(&self) -> bool {
        self.submit.is_some()
    }

    fn refresh_agent_pids(&mut self) {
        self.agents_at = Instant::now();
        let Some(server) = &self.server else {
            return;
        };
        server.set_agent_pids(supervised_child_pids(&sessions::list(&self.state)));
    }

    /// Runs what the web queued, then types at most one step of a waiting message. Returns the
    /// lines the operator must see.
    pub(in crate::commands::ctx) fn tick(&mut self, cx: Tick<'_>) -> Vec<String> {
        let mut notices = Vec::new();
        notices.extend(self.tick_web(cx.bar_active, cx.now));
        if cx.now.saturating_duration_since(self.agents_at) >= AGENT_PIDS_EVERY {
            self.refresh_agent_pids();
        }
        for (short, pid) in self.board.take_opened() {
            notices.push(format!("web: screen of {short} opened by pid {pid}"));
        }
        self.dialog_open = self.dialog_now();
        if std::mem::take(&mut self.handed_over) {
            // The successor has an empty input box and has not finished a turn.
            self.held_at_signal = Some(cx.supervision.signals_seen);
            self.held_since = None;
            cx.supervision.unsent_input = false;
        }
        for (command, reply) in std::mem::take(&mut self.deferred) {
            self.run(command, None, reply, &cx, &mut notices);
        }
        for _ in 0..MAX_PER_TICK {
            let Some((command, peer, reply)) = self.commands.take_next() else {
                break;
            };
            self.run(command, peer, reply, &cx, &mut notices);
        }
        if cx.other_typed {
            self.other_typed_at = Some(cx.now);
        }
        self.submit_due(&cx, &mut notices);
        self.type_next(cx, &mut notices);
        notices
    }

    /// One command: from another dashboard's socket (`peer`), which only ever reaches this
    /// session, or from the page this wrap serves, which also reaches others as a dashboard does.
    fn run(
        &mut self,
        command: WebCommand,
        peer: Option<u32>,
        reply: Sender<Outcome>,
        cx: &Tick<'_>,
        notices: &mut Vec<String>,
    ) {
        let from = peer.map_or_else(|| "the web page".to_string(), |pid| format!("pid {pid}"));
        if peer.is_none() {
            let other = |short: &String| *short != self.short;
            let outcome = match &command {
                WebCommand::Send { short, text } if other(short) => {
                    let sent = sanitise_message(text).and_then(|text| {
                        send_foreign(&self.state, short, text, Some(cx.repo), cx.env)
                    });
                    if sent.is_ok() {
                        notices.push(format!("web: mail for {short} from {from}"));
                    }
                    sent
                }
                WebCommand::Stop { short } if other(short) => {
                    notices.push(format!("web: stop of {short} asked from {from}"));
                    stop_foreign(short, &self.state, cx.env, reply);
                    return;
                }
                WebCommand::Stop { .. } => refused(
                    RefusalKind::Conflict,
                    "that is the session serving this page; quit it from its own terminal",
                ),
                WebCommand::Interrupt { short } if other(short) => {
                    Err(refuse_foreign(&self.state, short, "an interrupt"))
                }
                WebCommand::Approve { short, .. } if other(short) => {
                    Err(refuse_foreign(&self.state, short, "an approval"))
                }
                WebCommand::NewSeat { .. }
                | WebCommand::NewWorker { .. }
                | WebCommand::IntakeAnswer { .. } => refused(
                    RefusalKind::Conflict,
                    "this page is served by a single zirv session, which cannot open seats or \
                     workers; start a dashboard for that",
                ),
                WebCommand::Send { .. }
                | WebCommand::Interrupt { .. }
                | WebCommand::Approve { .. } => {
                    return self.run_own(command, from, reply, cx, notices);
                }
            };
            let _ = reply.send(outcome);
            return;
        }
        self.run_own(command, from, reply, cx, notices);
    }

    /// A command for this session; anything else is not found.
    fn run_own(
        &mut self,
        command: WebCommand,
        from: String,
        reply: Sender<Outcome>,
        cx: &Tick<'_>,
        notices: &mut Vec<String>,
    ) {
        let supervision = &cx.supervision;
        let delivers = if supervision.unsent_input || held(self.held_since, supervision.last_submit)
        {
            "delivers after a line is submitted in its terminal"
        } else if self.dialog_open {
            "delivers once the prompt in its terminal is answered"
        } else {
            "delivers when idle"
        };
        let short = &self.short;
        let outcome = apply(
            &command,
            short,
            &mut self.queue,
            &self.tap.shared,
            cx.writer,
            delivers,
        );
        if outcome.is_ok() {
            if matches!(command, WebCommand::Interrupt { .. }) {
                self.held_since = Some(cx.now);
            }
            notices.push(match command {
                WebCommand::Send { .. } => format!("web: message for {short} from {from}"),
                _ => format!("web: interrupted {short} from {from}"),
            });
        }
        let _ = reply.send(outcome);
    }

    /// Whether a permission or question dialog is open: a key typed now would answer it.
    fn dialog_now(&self) -> bool {
        let shared = &self.tap.shared;
        (shared.codex.load(Ordering::SeqCst) && shared.dialog.load(Ordering::SeqCst))
            || mail_blocked(&self.state, &self.short).is_some()
    }

    /// Whether a typed or queued line must be held right now.
    fn blocked(&self, supervision: &InjectionState) -> bool {
        held(self.held_since, supervision.last_submit)
            || self.tap.shared.codex_blocked().is_some()
            || mail_blocked(&self.state, &self.short).is_some()
    }

    fn submit_due(&mut self, cx: &Tick<'_>, notices: &mut Vec<String>) {
        let Some(submit) = &self.submit else {
            return;
        };
        if !submit_is_due(Some(submit.typed + INJECTION_SUBMIT_DELAY), cx.now) {
            return;
        }
        if cx.supervision.last_input != submit.input || self.blocked(cx.supervision) {
            // The line stays in the input box: nothing more is typed onto it.
            self.held_since = self.held_since.max(Some(submit.typed));
            self.submit = None;
            notices.push("web: message typed but not submitted; check the input line".to_string());
            notices.extend(self.drop_queued("the input line is in use"));
            return;
        }
        // A failed write stays owed and is retried next tick.
        if let Ok(mut sink) = cx.writer.lock()
            && write_submit_cr(&mut *sink).is_ok()
        {
            self.submit = None;
            self.submitted = true;
        }
    }

    fn type_next(&mut self, cx: Tick<'_>, notices: &mut Vec<String>) {
        if self.queue.is_empty()
            || self.submit.is_some()
            || cx.other_pending
            || self
                .other_typed_at
                .is_some_and(|at| cx.now.saturating_duration_since(at) < cx.debounce)
            || cx.supervision.unsent_input
        {
            return;
        }
        // The mail advisory's idle rule, with the web's own cooldown.
        let mut gate = cx.supervision.clone();
        gate.cooldown_at_signal = self.held_at_signal;
        let ready = mail_inject_ready(cx.turn_signal, &gate, cx.now, cx.debounce, cx.idle_quiet);
        if !ready || self.blocked(cx.supervision) {
            return;
        }
        let Some(text) = self.queue.pop_front() else {
            return;
        };
        let typed = cx.writer.lock().is_ok_and(|mut sink| {
            write_injection_phase1(&mut *sink, "message from operator (web)", &text).is_ok()
        });
        if !typed {
            notices.push("web: a message could not be typed and was dropped".to_string());
            return;
        }
        self.submit = Some(Submit {
            typed: cx.now,
            input: cx.supervision.last_input,
        });
        self.held_at_signal = Some(cx.supervision.signals_seen);
        // Nothing else zirv types lands before the next turn either.
        cx.supervision.cooldown_at_signal = Some(cx.supervision.signals_seen);
    }
}

/// Whether a hold set at `since` still stands: no line was submitted after it.
fn held(since: Option<Instant>, last_submit: Option<Instant>) -> bool {
    since.is_some_and(|since| last_submit.is_none_or(|at| at <= since))
}

fn refused(kind: RefusalKind, message: &str) -> Outcome {
    Err(Refusal::new(kind, message))
}

fn apply(
    command: &WebCommand,
    own: &str,
    queue: &mut VecDeque<String>,
    shared: &TapState,
    writer: &Arc<Mutex<Box<dyn Write + Send>>>,
    delivers: &str,
) -> Outcome {
    let not_found = || refused(RefusalKind::NotFound, "no such session on this owner");
    match command {
        WebCommand::Send { short, text } if short == own => {
            let text = sanitise_message(text)?;
            if let Some(reason) = shared.codex_blocked().filter(|reason| *reason == BLIND) {
                return refused(RefusalKind::Conflict, reason);
            }
            if queue.len() >= MAX_QUEUED {
                return refused(RefusalKind::Conflict, "too many messages are waiting");
            }
            queue.push_back(text);
            Ok(Reply::Done(format!("nudge queued -- {delivers}")))
        }
        WebCommand::Interrupt { short } if short == own => {
            if let Some(reason) = shared.codex_blocked() {
                return refused(RefusalKind::Conflict, reason);
            }
            let written = writer
                .lock()
                .is_ok_and(|mut sink| sink.write_all(b"\x1b").and_then(|()| sink.flush()).is_ok());
            if !written {
                return refused(RefusalKind::Conflict, "could not write to the session");
            }
            Ok(Reply::Done(
                "interrupted; web messages wait until a line is submitted in its terminal"
                    .to_string(),
            ))
        }
        WebCommand::Approve { short, .. } if short == own => {
            refused(RefusalKind::Conflict, "answer this one in its terminal")
        }
        _ => not_found(),
    }
}

impl Drop for RemoteOwner {
    /// Frees the web port and unlinks the socket before returning, so a successor under the same
    /// pid can bind both.
    fn drop(&mut self) {
        self.web = None;
        if let Ok(mut page) = self.page.lock() {
            *page = None;
        }
        self.board.stop();
        self.server = None;
        self.stop.store(true, Ordering::SeqCst);
        if let Some(screen) = self.screen.take() {
            let _ = screen.join();
        }
    }
}

/// The live gates for a wrap launch.
pub(in crate::commands::ctx) fn live_gates(
    signal_bound: bool,
    no_supervise: bool,
) -> Gates<'static> {
    Gates {
        self_check: &proc_tree::passes_self_check,
        checks: Checks::live(),
        signal_bound,
        no_supervise,
    }
}

/// A remote action is shown even under `--quiet`: the operator must know what was typed here.
pub(in crate::commands::ctx) fn notify(stdout_lock: &Mutex<()>, detail: &str) {
    // Between two output writes, never inside one.
    let _guard = stdout_lock.lock().unwrap_or_else(|e| e.into_inner());
    Announcer::new(true, console::colors_enabled_stderr()).emit(&Event::RemoteControl {
        detail: detail.to_string(),
    });
}

/// The pump's event step: an Enter that only answers a dialog submits nothing, so a draft typed
/// before it is still in the input box.
pub(in crate::commands::ctx) fn on_event(
    owner: Option<&RemoteOwner>,
    supervision: &mut InjectionState,
    event: PumpEvent,
    now: Instant,
) {
    if event == PumpEvent::Submitted
        && owner.is_some_and(|owner| owner.dialog_open || owner.dialog_now())
    {
        return;
    }
    supervision.on_event(event, now);
}

/// Stops serving before a native successor's dashboard binds the same pid's socket; dropping
/// later would unlink the successor's. With a `successor`, the web port is left for it.
/// Returns the notice for messages lost with it.
pub(in crate::commands::ctx) fn stop_before_successor(
    owner: &mut Option<RemoteOwner>,
    successor: bool,
) -> Option<String> {
    let mut owner = owner.take()?;
    if successor && let Some(web) = &mut owner.web {
        web.release_to_successor();
    }
    owner.drop_queued("the session ended")
}

/// A degraded wrap is pure passthrough: it stops serving. Returns the notice for messages lost.
pub(in crate::commands::ctx) fn retire_if_degraded(
    owner: &mut Option<RemoteOwner>,
    supervision: &InjectionState,
) -> Option<String> {
    if !supervision.degraded {
        return None;
    }
    owner.take()?.drop_queued("supervision degraded")
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::super::super::dash::owner_api::checks;
    #[cfg(unix)]
    use super::super::tests::RecordingWriter;
    use super::*;

    const SHORT: &str = "abcd1234";
    const DIALOG: &[u8] = b"Would you like to run the following command?\r\n\r\n$ rm x\r\n\r\n> 1. Yes, proceed (y)\r\n  2. No, and tell Codex what to do differently (esc)\r\n";

    fn view(agent: &str) -> (ScreenTap, mpsc::Receiver<Chunk>, ScreenView, Arc<Bridge>) {
        let (tap, rx) = ScreenTap::new((60, 12), agent == "codex");
        let board = Arc::new(Bridge::default());
        board.set_own(HashSet::from([SHORT.to_string()]));
        let view = ScreenView::new(
            SHORT,
            Arc::clone(&board),
            PageSlot::default(),
            Arc::clone(&tap.shared),
        );
        (tap, rx, view, board)
    }

    fn run(view: &mut ScreenView, rx: &mpsc::Receiver<Chunk>, now: Instant) {
        while let Ok(chunk) = rx.try_recv() {
            view.step(Some(chunk), now);
        }
        view.step(None, now + FRAME_EVERY);
    }

    /// The published frame, read the way the host's page stream reads it.
    fn published(board: &Arc<Bridge>) -> Option<serde_json::Value> {
        let mut seen = None;
        board.pump_screen(SHORT, Duration::from_millis(20), |pumped| {
            if let super::super::super::dash::owner_api::Pumped::Frame(frame) = pumped {
                seen = serde_json::from_str(frame).ok();
            }
            false
        });
        seen
    }

    fn line0(frame: &serde_json::Value) -> String {
        frame["lines"][0]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|run| run[0].as_str())
            .collect()
    }

    fn watch(board: &Bridge) {
        board.watch(SHORT, Instant::now());
    }

    #[test]
    fn a_watched_wrap_screen_publishes_a_frame_of_the_fed_bytes() {
        let (tap, rx, mut view, board) = view("claude");
        tap.feed(b"hello");
        watch(&board);
        run(&mut view, &rx, Instant::now());
        let frame = published(&board).expect("a frame");
        assert!(line0(&frame).starts_with("hello"), "{frame}");
    }

    #[test]
    fn an_unwatched_wrap_screen_publishes_nothing() {
        let (tap, rx, mut view, board) = view("claude");
        tap.feed(b"hello");
        run(&mut view, &rx, Instant::now());
        assert!(!board.has_screen(SHORT));
    }

    #[test]
    fn a_resize_and_a_reset_change_the_frame_size() {
        let (tap, rx, mut view, board) = view("claude");
        let now = Instant::now();
        watch(&board);
        tap.shared.size.store(pack((30, 5)), Ordering::SeqCst);
        run(&mut view, &rx, now);
        let frame = published(&board).expect("a frame");
        assert_eq!((&frame["rows"], &frame["cols"]), (&5.into(), &30.into()));
        tap.feed(b"old child");
        tap.shared.size.store(pack((40, 7)), Ordering::SeqCst);
        tap.shared.epoch.store(1, Ordering::SeqCst);
        watch(&board);
        run(&mut view, &rx, now + Duration::from_secs(1));
        let frame = published(&board).expect("a frame");
        assert_eq!((&frame["rows"], &frame["cols"]), (&7.into(), &40.into()));
        assert!(
            line0(&frame).trim().is_empty(),
            "the replaced child's bytes: {frame}"
        );
    }

    #[test]
    fn a_full_tap_never_blocks_and_resets_the_screen() {
        let (tap, rx, mut view, board) = view("codex");
        view.step(
            Some(Chunk {
                epoch: 0,
                bytes: b"before".to_vec(),
            }),
            Instant::now(),
        );
        let started = Instant::now();
        for _ in 0..300 {
            tap.feed(b"\r");
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(tap.shared.lost.load(Ordering::SeqCst));
        assert!(tap.shared.codex_blocked().is_some());
        watch(&board);
        run(&mut view, &rx, Instant::now());
        let frame = published(&board).expect("a frame");
        assert!(line0(&frame).trim().is_empty(), "{frame}");
        assert!(
            tap.shared.codex_blocked().is_some(),
            "a dropped chunk could have drawn a dialog"
        );
        tap.shared.size.store(pack((61, 12)), Ordering::SeqCst);
        view.step(None, Instant::now());
        assert_eq!(tap.shared.codex_blocked(), None, "a resize redraws");
    }

    #[test]
    fn feeding_a_stopped_tap_is_a_no_op() {
        let (tap, rx, _view, _board) = view("claude");
        drop(rx);
        tap.feed(b"hello");
        assert!(!tap.shared.lost.load(Ordering::SeqCst));
    }

    #[test]
    fn a_codex_dialog_on_the_wrap_screen_sets_the_flag() {
        for (agent, blocked) in [("codex", true), ("claude", false)] {
            let (tap, rx, mut view, _board) = view(agent);
            tap.feed(DIALOG);
            run(&mut view, &rx, Instant::now());
            assert_eq!(tap.shared.codex_blocked().is_some(), blocked, "{agent}");
        }
    }

    // Owner lifecycle, unix only: it binds a socket.

    #[cfg(unix)]
    fn sock_dir() -> (tempfile::TempDir, StateDir) {
        let dir = tempfile::Builder::new()
            .prefix("wr")
            .tempdir_in(std::env::temp_dir())
            .expect("tmp");
        let state = StateDir::from_root(dir.path().to_path_buf());
        (dir, state)
    }

    #[cfg(unix)]
    fn start(
        cfg: &CtxConfig,
        state: &StateDir,
        tainted: bool,
        signal_bound: bool,
        no_supervise: bool,
    ) -> Result<Option<RemoteOwner>, String> {
        let self_check = move || !tainted;
        RemoteOwner::start_with(
            cfg,
            state,
            std::process::id(),
            SHORT,
            (60, 12),
            "claude",
            Gates {
                self_check: &self_check,
                checks: checks(true),
                signal_bound,
                no_supervise,
            },
        )
    }

    #[cfg(unix)]
    fn socket(state: &StateDir) -> bool {
        crate::commands::ctx::api::transport::Endpoint::for_control(state, std::process::id())
            .path()
            .exists()
    }

    #[cfg(unix)]
    fn owner(state: &StateDir) -> RemoteOwner {
        start(&CtxConfig::default(), state, false, true, false)
            .expect("starts")
            .expect("serves")
    }

    #[cfg(unix)]
    #[test]
    fn wrap_serves_no_control_socket_when_web_is_off() {
        let (_dir, state) = sock_dir();
        let mut cfg = CtxConfig::default();
        cfg.dash.web = false;
        assert!(matches!(start(&cfg, &state, false, true, false), Ok(None)));
        assert!(!socket(&state));
    }

    #[cfg(unix)]
    #[test]
    fn wrap_serves_no_control_socket_under_no_supervise() {
        let (_dir, state) = sock_dir();
        let cfg = CtxConfig::default();
        assert!(matches!(start(&cfg, &state, false, true, true), Ok(None)));
        assert!(!socket(&state));
    }

    #[cfg(unix)]
    #[test]
    fn wrap_serves_no_control_socket_without_a_turn_signal_socket() {
        let (_dir, state) = sock_dir();
        let cfg = CtxConfig::default();
        assert!(matches!(start(&cfg, &state, false, false, false), Ok(None)));
        assert!(!socket(&state));
    }

    #[cfg(unix)]
    #[test]
    fn a_tainted_wrap_serves_no_control_socket() {
        let (_dir, state) = sock_dir();
        assert!(start(&CtxConfig::default(), &state, true, true, false).is_err());
        assert!(!socket(&state));
    }

    #[cfg(unix)]
    #[test]
    fn stopping_the_wrap_owner_unlinks_its_socket() {
        let (_dir, state) = sock_dir();
        let owner = owner(&state);
        assert!(socket(&state));
        drop(owner);
        assert!(!socket(&state));
    }

    #[cfg(unix)]
    #[test]
    fn a_wrap_owner_stopped_before_a_successor_leaves_the_successors_socket_alone() {
        let (_dir, state) = sock_dir();
        let mut held = Some(owner(&state));
        // What the launch path does before it starts the dashboard in this same process.
        stop_before_successor(&mut held, false);
        let (sender, _rx) = channel();
        let _successor = ControlServer::start(
            &state,
            std::process::id(),
            DEFAULT_PORT,
            sender,
            Arc::new(Bridge::default()),
            checks(true),
        )
        .expect("successor binds");
        drop(held);
        assert!(socket(&state), "the successor's socket was unlinked");
    }

    #[cfg(unix)]
    #[test]
    fn a_degraded_wrap_stops_serving() {
        let (_dir, state) = sock_dir();
        let mut held = Some(owner(&state));
        let mut supervision = InjectionState::new();
        retire_if_degraded(&mut held, &supervision);
        assert!(socket(&state));
        supervision.degraded = true;
        retire_if_degraded(&mut held, &supervision);
        assert!(held.is_none());
        assert!(!socket(&state));
    }

    // Drain and typing.

    #[cfg(unix)]
    struct Rig {
        _dir: tempfile::TempDir,
        owner: RemoteOwner,
        sender: super::super::super::dash::owner_api::CommandSender,
        writer: Arc<Mutex<Box<dyn Write + Send>>>,
        chunks: Arc<Mutex<Vec<Vec<u8>>>>,
        supervision: InjectionState,
        now: Instant,
    }

    #[cfg(unix)]
    const DEBOUNCE: Duration = Duration::from_millis(500);

    #[cfg(unix)]
    impl Rig {
        fn new() -> Self {
            let (dir, state) = sock_dir();
            let mut owner = owner(&state);
            // The rig submits as the socket's connection threads do.
            let (sender, commands) = channel();
            owner.commands = commands;
            let recorder = RecordingWriter::default();
            let chunks = Arc::clone(&recorder.chunks);
            let writer: Arc<Mutex<Box<dyn Write + Send>>> =
                Arc::new(Mutex::new(Box::new(recorder)));
            Self {
                _dir: dir,
                owner,
                sender,
                writer,
                chunks,
                supervision: InjectionState::new(),
                now: Instant::now() + Duration::from_secs(2),
            }
        }

        fn turn(&mut self) {
            self.supervision.on_turn(&super::super::tests::turn_signal(
                1,
                crate::commands::ctx::rot::Verdict::Healthy,
            ));
        }

        fn submit(&self, command: WebCommand) -> mpsc::Receiver<Outcome> {
            self.sender.submit_remote(command, 77).expect("queued")
        }

        fn send(&self, text: &str) -> mpsc::Receiver<Outcome> {
            self.submit(WebCommand::Send {
                short: SHORT.to_string(),
                text: text.to_string(),
            })
        }

        fn interrupt(&self, short: &str) -> mpsc::Receiver<Outcome> {
            self.submit(WebCommand::Interrupt {
                short: short.to_string(),
            })
        }

        fn tick(&mut self) -> Vec<String> {
            self.owner.tick(Tick {
                writer: &self.writer,
                supervision: &mut self.supervision,
                turn_signal: true,
                debounce: DEBOUNCE,
                idle_quiet: Duration::from_secs(10),
                other_pending: false,
                other_typed: false,
                bar_active: true,
                repo: Path::new("."),
                env: &|_| None,
                now: self.now,
            })
        }

        fn after(&mut self, wait: Duration) -> Vec<String> {
            self.now += wait;
            self.tick()
        }

        fn written(&self) -> Vec<String> {
            self.chunks
                .lock()
                .expect("lock")
                .iter()
                .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
                .collect()
        }
    }

    #[cfg(unix)]
    const LINE: &str = "[zirv \u{25b8} message from operator (web)] hi";

    #[cfg(unix)]
    #[test]
    fn a_web_message_waits_for_verified_idle_then_types_one_visible_line() {
        let mut rig = Rig::new();
        let reply = rig.send("hi");
        rig.tick();
        assert_eq!(
            reply.recv().expect("reply"),
            Ok(Reply::Done(
                "nudge queued -- delivers when idle".to_string()
            ))
        );
        assert!(rig.written().is_empty(), "no turn signal yet");
        rig.turn();
        rig.after(DEBOUNCE);
        assert_eq!(rig.written(), [LINE]);
        rig.after(INJECTION_SUBMIT_DELAY);
        assert_eq!(rig.written(), [LINE, "\r"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_web_message_is_never_typed_while_the_operator_is_typing() {
        let mut rig = Rig::new();
        rig.turn();
        rig.supervision
            .on_event(super::super::PumpEvent::Input(1), rig.now);
        rig.send("hi");
        rig.after(Duration::from_secs(60));
        assert!(rig.written().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_web_message_cr_is_withheld_if_the_operator_typed_after_phase_one() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.tick();
        assert_eq!(rig.written(), [LINE]);
        rig.supervision
            .on_event(super::super::PumpEvent::Input(1), rig.now);
        // Even a turn boundary clearing the typed flag must not release the submit.
        rig.turn();
        let notices = rig.after(INJECTION_SUBMIT_DELAY);
        assert_eq!(rig.written(), [LINE]);
        assert!(notices.iter().any(|n| n.contains("not submitted")));
    }

    #[cfg(unix)]
    #[test]
    fn a_second_web_message_waits_for_the_next_turn() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.send("again");
        rig.tick();
        rig.after(INJECTION_SUBMIT_DELAY);
        rig.after(Duration::from_secs(60));
        assert_eq!(rig.written().len(), 2);
        rig.turn();
        rig.tick();
        assert_eq!(rig.written().len(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn a_web_message_waits_after_another_zirv_line() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.owner.other_typed_at = Some(rig.now);
        rig.tick();
        assert!(rig.written().is_empty());
        rig.after(DEBOUNCE);
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn a_full_web_message_queue_is_a_conflict() {
        let mut rig = Rig::new();
        let replies: Vec<_> = (0..=MAX_QUEUED).map(|_| rig.send("hi")).collect();
        rig.tick();
        let outcomes: Vec<Outcome> = replies.iter().map(|r| r.recv().expect("reply")).collect();
        assert!(outcomes.iter().take(MAX_QUEUED).all(Result::is_ok));
        assert!(matches!(
            outcomes.last(),
            Some(Err(Refusal {
                kind: RefusalKind::Conflict,
                ..
            }))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_web_message_loses_its_control_characters() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("h\u{1b}i\r\n\u{3}");
        rig.tick();
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn an_interrupt_writes_one_escape() {
        let mut rig = Rig::new();
        let reply = rig.interrupt(SHORT);
        rig.tick();
        assert_eq!(
            reply.recv().expect("reply"),
            Ok(Reply::Done(
                "interrupted; web messages wait until a line is submitted in its terminal"
                    .to_string()
            ))
        );
        assert_eq!(rig.written(), ["\u{1b}"]);
    }

    #[cfg(unix)]
    #[test]
    fn an_interrupt_is_refused_while_a_codex_dialog_shows() {
        let mut rig = Rig::new();
        rig.owner.tap.shared.codex.store(true, Ordering::SeqCst);
        rig.owner.tap.shared.dialog.store(true, Ordering::SeqCst);
        let reply = rig.interrupt(SHORT);
        rig.tick();
        assert!(matches!(
            reply.recv().expect("reply"),
            Err(Refusal {
                kind: RefusalKind::Conflict,
                ..
            })
        ));
        assert!(rig.written().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_web_message_is_not_typed_into_a_codex_dialog() {
        let mut rig = Rig::new();
        rig.owner.tap.shared.codex.store(true, Ordering::SeqCst);
        rig.turn();
        rig.send("hi");
        rig.owner.tap.shared.dialog.store(true, Ordering::SeqCst);
        rig.after(DEBOUNCE);
        assert!(rig.written().is_empty());
        rig.owner.tap.shared.dialog.store(false, Ordering::SeqCst);
        rig.tick();
        assert_eq!(rig.written(), [LINE]);
        // A dialog that opens before the submit keeps the CR from answering it.
        rig.owner.tap.shared.dialog.store(true, Ordering::SeqCst);
        rig.after(INJECTION_SUBMIT_DELAY);
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn an_approve_is_answered_in_the_terminal() {
        let mut rig = Rig::new();
        let reply = rig.submit(WebCommand::Approve {
            conn: 1,
            short: SHORT.to_string(),
            allow: true,
            digest: "d".to_string(),
        });
        rig.tick();
        let refusal = reply.recv().expect("reply").expect_err("refused");
        assert_eq!(refusal.message, "answer this one in its terminal");
        assert!(rig.written().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_command_for_another_short_is_not_found() {
        let mut rig = Rig::new();
        let reply = rig.interrupt("ffff0000");
        rig.tick();
        assert!(matches!(
            reply.recv().expect("reply"),
            Err(Refusal {
                kind: RefusalKind::NotFound,
                ..
            })
        ));
        assert!(rig.written().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn every_carried_out_remote_command_raises_one_notice() {
        let mut rig = Rig::new();
        rig.send("hi");
        rig.interrupt(SHORT);
        rig.interrupt("ffff0000");
        assert_eq!(
            rig.tick(),
            [
                format!("web: message for {SHORT} from pid 77"),
                format!("web: interrupted {SHORT} from pid 77"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_handover_drops_the_queued_message_with_a_notice() {
        let mut rig = Rig::new();
        rig.send("hi");
        rig.tick();
        let (_tap, notice) = rig.owner.handover((60, 12), "codex");
        assert!(notice.expect("a notice").contains("handed over"));
        rig.turn();
        rig.after(DEBOUNCE);
        assert!(rig.written().is_empty());
    }

    #[test]
    fn a_degenerate_or_shrunk_size_with_wide_characters_still_publishes() {
        let (tap, rx, mut view, board) = view("claude");
        let now = Instant::now();
        watch(&board);
        tap.feed("\u{4e16}\u{4e16}\u{4e16}".as_bytes());
        run(&mut view, &rx, now);
        tap.shared.size.store(pack((0, 0)), Ordering::SeqCst);
        tap.feed("\r\n\u{4e16}x\u{4e16}".as_bytes());
        watch(&board);
        run(&mut view, &rx, now + Duration::from_secs(1));
        let frame = published(&board).expect("a frame");
        assert_eq!((&frame["rows"], &frame["cols"]), (&2.into(), &2.into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_handover_refuses_commands_that_were_still_waiting() {
        let mut rig = Rig::new();
        let send = rig.send("hi");
        let interrupt = rig.interrupt(SHORT);
        let (_tap, notice) = rig.owner.handover((60, 12), "claude");
        assert_eq!(notice, None, "nothing had been accepted yet");
        for reply in [send, interrupt] {
            let outcome = reply.recv_timeout(Duration::from_secs(5)).expect("reply");
            assert_eq!(
                outcome.expect_err("refused").message,
                "a handover is in progress"
            );
        }
        rig.turn();
        rig.after(DEBOUNCE);
        assert!(rig.written().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn after_a_handover_only_the_successor_reaches_the_screen_and_its_dialog_blocks() {
        let mut rig = Rig::new();
        let old = rig.owner.tap();
        let (new, _) = rig.owner.handover((60, 12), "codex");
        old.feed(b"replaced child");
        new.feed(DIALOG);
        let deadline = Instant::now() + Duration::from_secs(5);
        let frame = loop {
            watch(&rig.owner.board);
            let frame = published(&rig.owner.board).map(|frame| frame.to_string());
            if let Some(frame) = frame.filter(|frame| frame.contains("Would you like")) {
                break frame;
            }
            assert!(Instant::now() < deadline, "no frame of the successor");
        };
        assert!(!frame.contains("replaced child"), "{frame}");
        let reply = rig.interrupt(SHORT);
        rig.tick();
        let refusal = reply.recv().expect("reply").expect_err("refused");
        assert_eq!(refusal.kind, RefusalKind::Conflict);
        assert!(rig.written().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_codex_screen_that_dropped_output_refuses_send_and_interrupt() {
        for (codex, refused_both) in [(true, true), (false, false)] {
            let mut rig = Rig::new();
            rig.owner.tap.shared.codex.store(codex, Ordering::SeqCst);
            rig.owner.tap.shared.blind.store(true, Ordering::SeqCst);
            let send = rig.send("hi");
            let interrupt = rig.interrupt(SHORT);
            rig.tick();
            for reply in [send, interrupt] {
                let outcome = reply.recv().expect("reply");
                assert_eq!(outcome.is_err(), refused_both, "codex {codex}: {outcome:?}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_web_message_waits_while_another_zirv_line_owes_its_submit() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.now += DEBOUNCE;
        rig.owner.tick(Tick {
            writer: &rig.writer,
            supervision: &mut rig.supervision,
            turn_signal: true,
            debounce: DEBOUNCE,
            idle_quiet: Duration::from_secs(10),
            other_pending: true,
            other_typed: false,
            bar_active: true,
            repo: std::path::Path::new("."),
            env: &|_| None,
            now: rig.now,
        });
        assert!(rig.written().is_empty());
        rig.tick();
        assert_eq!(rig.written(), [LINE]);
    }

    /// Refuses the first `0` writes, then records.
    #[cfg(unix)]
    struct Flaky(usize, RecordingWriter);

    #[cfg(unix)]
    impl Write for Flaky {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0 > 0 {
                self.0 -= 1;
                return Err(std::io::Error::other("pty gone"));
            }
            self.1.write(buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_is_reported_and_leaves_no_half_state() {
        let mut rig = Rig::new();
        rig.writer = Arc::new(Mutex::new(Box::new(Flaky(usize::MAX, Default::default()))));
        rig.turn();
        let interrupt = rig.interrupt(SHORT);
        rig.send("hi");
        let notices = rig.tick();
        let refusal = interrupt.recv().expect("reply").expect_err("refused");
        assert_eq!(refusal.message, "could not write to the session");
        assert!(
            notices.iter().any(|n| n.contains("was dropped")),
            "{notices:?}"
        );
        assert!(!rig.owner.has_pending_submit());
        assert!(rig.owner.queue.is_empty());
        assert_eq!(rig.supervision.cooldown_at_signal, None);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_submit_is_retried_on_the_next_tick() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.tick();
        let recorder = RecordingWriter::default();
        let chunks = Arc::clone(&recorder.chunks);
        rig.writer = Arc::new(Mutex::new(Box::new(Flaky(1, recorder))));
        rig.after(INJECTION_SUBMIT_DELAY);
        assert!(rig.owner.has_pending_submit());
        rig.tick();
        assert!(!rig.owner.has_pending_submit());
        assert_eq!(chunks.lock().expect("lock").concat(), b"\r");
    }

    #[cfg(unix)]
    #[test]
    fn a_screen_opened_by_another_process_raises_one_notice() {
        let mut rig = Rig::new();
        rig.owner.board.announce_watch(SHORT, 77);
        assert_eq!(
            rig.tick(),
            [format!("web: screen of {SHORT} opened by pid 77")]
        );
        assert!(rig.tick().is_empty());
    }

    #[cfg(unix)]
    impl Rig {
        /// The operator types, then maybe submits, as the input thread reports it.
        fn operator(&mut self, bytes: &[u8]) {
            for event in super::super::supervision::input_events(bytes, None)
                .into_iter()
                .flatten()
            {
                on_event(Some(&self.owner), &mut self.supervision, event, self.now);
            }
        }

        fn open_dialog(&self) {
            crate::commands::ctx::attention::open_prompt(
                &self.owner.state,
                SHORT,
                crate::commands::ctx::attention::OpenPrompt {
                    id: "toolu_1".to_string(),
                    agent: String::new(),
                    at: 1,
                    confirmed: false,
                    evidence: String::new(),
                },
            );
        }

        fn close_dialog(&self) {
            crate::commands::ctx::attention::close_prompts(&self.owner.state, SHORT, |_| true);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_dialog_prompt_holds_the_web_message() {
        let mut rig = Rig::new();
        rig.turn();
        rig.open_dialog();
        rig.send("hi");
        rig.after(Duration::from_secs(60));
        assert!(rig.written().is_empty(), "Enter would answer the dialog");
        rig.close_dialog();
        rig.tick();
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn a_dialog_that_opens_before_the_submit_withholds_the_cr() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.tick();
        rig.open_dialog();
        let notices = rig.after(INJECTION_SUBMIT_DELAY);
        assert_eq!(rig.written(), [LINE]);
        assert!(notices.iter().any(|n| n.contains("not submitted")));
        assert!(!rig.owner.take_submitted());
    }

    #[cfg(unix)]
    #[test]
    fn an_advisory_does_not_hold_the_web_message() {
        use crate::commands::ctx::rot::Verdict;
        let mut rig = Rig::new();
        rig.turn();
        rig.supervision.verdict = Verdict::Advise;
        assert_eq!(
            super::super::action_for(&rig.supervision, rig.now, DEBOUNCE),
            super::super::Action::Advise
        );
        // What the pump does after printing it.
        rig.supervision.cooldown_at_signal = Some(rig.supervision.signals_seen);
        rig.send("hi");
        rig.tick();
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn a_web_message_is_typed_after_a_finished_compaction() {
        let mut rig = Rig::new();
        rig.turn();
        // The compaction arms the shared cooldown; no turn signal follows it.
        rig.supervision.cooldown_at_signal = Some(rig.supervision.signals_seen);
        rig.owner.other_typed_at = Some(rig.now);
        rig.send("hi");
        rig.tick();
        assert!(rig.written().is_empty());
        rig.after(DEBOUNCE);
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn a_web_message_after_an_interrupt_waits_for_a_submitted_line() {
        let mut rig = Rig::new();
        rig.turn();
        rig.interrupt(SHORT);
        rig.tick();
        let reply = rig.send("hi");
        rig.after(Duration::from_secs(60));
        assert_eq!(
            reply.recv().expect("reply"),
            Ok(Reply::Done(
                "nudge queued -- delivers after a line is submitted in its terminal".to_string()
            ))
        );
        // A turn that ends on its own leaves the restored prompt in the box.
        rig.turn();
        rig.after(Duration::from_secs(60));
        assert_eq!(rig.written(), ["\u{1b}"]);
        rig.now += Duration::from_secs(1);
        rig.operator(b"go on\r");
        rig.turn();
        rig.after(DEBOUNCE);
        assert_eq!(rig.written(), ["\u{1b}", LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn a_tick_that_interrupts_types_nothing() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.interrupt(SHORT);
        rig.tick();
        assert_eq!(rig.written(), ["\u{1b}"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_draft_typed_during_a_turn_holds_the_web_message() {
        let mut rig = Rig::new();
        rig.operator(b"half a li");
        rig.turn();
        rig.send("hi");
        rig.after(Duration::from_secs(60));
        assert!(rig.written().is_empty(), "the draft would be submitted");
        rig.operator(b"ne\r");
        rig.turn();
        rig.after(DEBOUNCE);
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn a_withheld_submit_drops_the_rest_of_the_queue() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.send("again");
        rig.tick();
        rig.now += Duration::from_millis(1);
        rig.operator(b"x");
        let notices = rig.after(INJECTION_SUBMIT_DELAY);
        assert!(
            notices
                .iter()
                .any(|n| n.contains("1 queued message(s) dropped")),
            "{notices:?}"
        );
        rig.now += Duration::from_secs(1);
        rig.operator(b"\r");
        rig.turn();
        rig.after(Duration::from_secs(60));
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn a_web_submit_is_reported_once() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.tick();
        assert!(!rig.owner.take_submitted());
        rig.after(INJECTION_SUBMIT_DELAY);
        assert!(rig.owner.take_submitted());
        assert!(!rig.owner.take_submitted());
    }

    #[cfg(unix)]
    #[test]
    fn a_degraded_wrap_names_the_lost_messages() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.send("again");
        rig.tick();
        rig.supervision.degraded = true;
        let mut held = Some(rig.owner);
        let notice = retire_if_degraded(&mut held, &rig.supervision).expect("a notice");
        assert!(held.is_none());
        assert!(
            notice.contains("a typed message was not submitted"),
            "{notice}"
        );
        assert!(notice.contains("1 queued message(s) dropped"), "{notice}");
    }

    #[cfg(unix)]
    #[test]
    fn a_typed_unsubmitted_message_is_named_at_a_handover() {
        let mut rig = Rig::new();
        rig.turn();
        rig.send("hi");
        rig.tick();
        let (_tap, notice) = rig.owner.handover((60, 12), "claude");
        assert!(notice.expect("a notice").contains("not submitted"));
    }

    #[test]
    fn a_notice_waits_for_the_output_thread_to_finish_its_write() {
        let lock = Arc::new(Mutex::new(()));
        let writing = lock.lock().expect("lock");
        let notice = {
            let lock = Arc::clone(&lock);
            std::thread::spawn(move || notify(&lock, "web: test"))
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!notice.is_finished());
        drop(writing);
        notice.join().expect("notice");
    }

    #[cfg(unix)]
    #[test]
    fn an_enter_that_answers_a_dialog_keeps_the_draft_hold() {
        let mut rig = Rig::new();
        rig.turn();
        rig.operator(b"half a li");
        rig.open_dialog();
        rig.tick();
        // The hooks can close the prompt before the pump reads the Enter.
        rig.close_dialog();
        rig.operator(b"\r");
        assert_eq!(
            rig.supervision.last_submit, None,
            "the dialog took that Enter"
        );
        rig.tick();
        rig.open_dialog();
        // And a dialog that opened since the last tick counts too.
        rig.operator(b"\r");
        assert_eq!(rig.supervision.last_submit, None, "and this one");
        rig.close_dialog();
        rig.turn();
        rig.send("hi");
        rig.after(Duration::from_secs(60));
        assert!(rig.written().is_empty(), "the draft would be submitted");
        rig.operator(b"\r");
        rig.turn();
        rig.after(DEBOUNCE);
        assert_eq!(rig.written(), [LINE]);
    }

    #[cfg(unix)]
    #[test]
    fn the_send_reply_names_the_hold() {
        let mut rig = Rig::new();
        rig.turn();
        let reply = |rig: &mut Rig| {
            let reply = rig.send("hi");
            rig.tick();
            match reply.recv().expect("reply") {
                Ok(Reply::Done(text)) => text,
                other => panic!("{other:?}"),
            }
        };
        rig.open_dialog();
        assert_eq!(
            reply(&mut rig),
            "nudge queued -- delivers once the prompt in its terminal is answered"
        );
        rig.close_dialog();
        rig.operator(b"draft");
        assert_eq!(
            reply(&mut rig),
            "nudge queued -- delivers after a line is submitted in its terminal"
        );
    }

    #[cfg(unix)]
    fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    }

    #[cfg(unix)]
    fn port_free(port: u16) -> bool {
        std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
    }

    /// A rig whose owner hosts the web UI on the returned port.
    #[cfg(unix)]
    fn hosting() -> (Rig, u16) {
        let mut rig = Rig::new();
        let port = free_port();
        // The host's page submits on the queue the rig drains.
        let (sender, commands) = channel();
        (rig.sender, rig.owner.sender, rig.owner.commands) = (sender.clone(), sender, commands);
        rig.owner.join_web(port, true, || true);
        rig.tick();
        assert_eq!(rig.owner.hosting_port(), Some(port));
        (rig, port)
    }

    #[cfg(unix)]
    fn local(rig: &Rig, command: WebCommand) -> mpsc::Receiver<Outcome> {
        rig.sender.submit(command).expect("queued")
    }

    /// A live session of another process, stopped with the returned child.
    #[cfg(unix)]
    fn other_session(
        rig: &Rig,
        script: &str,
    ) -> (sessions::SessionGuard, std::process::Child, String) {
        let child = std::process::Command::new("sh")
            .args(["-c", script])
            .spawn()
            .expect("spawn");
        let repo = rig._dir.path().to_path_buf();
        let mut record = sessions::Record::new(
            "eeeeeeee-2222-4333-8444-555555555555",
            "claude",
            &repo,
            sessions::Verb::Exec,
        );
        record.pid = child.id();
        record.start_time = sessions::process_start_secs(child.id());
        let short = record.short.clone();
        let guard = sessions::SessionGuard::register(&rig.owner.state, record);
        (guard, child, short)
    }

    #[cfg(unix)]
    fn mail_of(rig: &Rig, slug: &str, short: &str) -> usize {
        crate::commands::ctx::mail::list(&rig.owner.state, slug, None, Some(short))
            .expect("list")
            .len()
    }

    /// Ticks with an env that resolves this rig's state, as the pump's does.
    #[cfg(unix)]
    fn tick_env(rig: &mut Rig) -> Vec<String> {
        let root = rig.owner.state.root().display().to_string();
        let env =
            move |key: &str| (key == crate::commands::ctx::state::STATE_ENV).then(|| root.clone());
        rig.owner.tick(Tick {
            writer: &rig.writer,
            supervision: &mut rig.supervision,
            turn_signal: true,
            debounce: DEBOUNCE,
            idle_quiet: Duration::from_secs(10),
            other_pending: false,
            other_typed: false,
            bar_active: true,
            repo: Path::new("."),
            env: &env,
            now: rig.now,
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_command_for_a_foreign_short_never_mails_or_stops() {
        let (mut rig, _port) = hosting();
        let (guard, mut child, short) = other_session(&rig, "sleep 30");
        let send = rig.submit(WebCommand::Send {
            short: short.clone(),
            text: "do it".to_string(),
        });
        let stop = rig.submit(WebCommand::Stop {
            short: short.clone(),
        });
        let notices = tick_env(&mut rig);
        for reply in [send, stop] {
            let refusal = reply
                .recv_timeout(Duration::from_secs(10))
                .expect("answered")
                .expect_err("refused");
            assert_eq!(refusal.kind, RefusalKind::NotFound);
        }
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(mail_of(&rig, &guard.record().repo_slug, &short), 0);
        assert!(sessions::claim_nudge_marker(&rig.owner.state, &short).is_none());
        assert!(child.try_wait().expect("wait").is_none(), "still running");
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(unix)]
    #[test]
    fn a_page_message_to_a_foreign_session_from_a_wrap_host_is_mail() {
        let (mut rig, _port) = hosting();
        let (guard, mut child, short) = other_session(&rig, "sleep 30");
        let reply = local(
            &rig,
            WebCommand::Send {
                short: short.clone(),
                text: "look at this".to_string(),
            },
        );
        let notices = tick_env(&mut rig);
        let outcome = reply.recv().expect("reply");
        assert!(outcome.is_ok(), "{outcome:?}");
        assert_eq!(
            notices,
            [format!("web: mail for {short} from the web page")]
        );
        assert_eq!(mail_of(&rig, &guard.record().repo_slug, &short), 1);
        assert!(rig.written().is_empty(), "never typed here");
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(unix)]
    #[test]
    fn a_page_stop_of_a_foreign_session_runs_off_the_pump() {
        let (mut rig, _port) = hosting();
        // Ignoring TERM makes the stop wait out its grace period.
        let (_guard, mut child, short) = other_session(&rig, "trap '' TERM; sleep 30");
        std::thread::sleep(Duration::from_millis(200));
        let reply = local(&rig, WebCommand::Stop { short });
        tick_env(&mut rig);
        assert!(reply.try_recv().is_err(), "the pump did not wait for it");
        let reaper = std::thread::spawn(move || child.wait());
        let outcome = reply.recv_timeout(Duration::from_secs(30)).expect("reply");
        assert!(outcome.is_ok(), "{outcome:?}");
        let _ = reaper.join();
    }

    #[cfg(unix)]
    #[test]
    fn a_page_stop_of_the_hosting_session_is_refused() {
        let (mut rig, _port) = hosting();
        let reply = local(
            &rig,
            WebCommand::Stop {
                short: SHORT.to_string(),
            },
        );
        rig.tick();
        let refusal = reply.recv().expect("reply").expect_err("refused");
        assert_eq!(refusal.kind, RefusalKind::Conflict);
        assert!(refusal.message.contains("its own terminal"), "{refusal:?}");
    }

    #[cfg(unix)]
    #[test]
    fn new_seat_worker_and_intake_are_refused_by_a_wrap_host() {
        let (mut rig, _port) = hosting();
        let replies = [
            local(
                &rig,
                WebCommand::NewSeat {
                    repo: ".".to_string(),
                    agent: None,
                    task: None,
                },
            ),
            local(
                &rig,
                WebCommand::NewWorker {
                    seat: SHORT.to_string(),
                    agent: None,
                    prompt: "x".to_string(),
                },
            ),
            local(
                &rig,
                WebCommand::IntakeAnswer {
                    id: 1,
                    answer: crate::commands::ctx::dash::owner_api::WebAnswer::Skip,
                },
            ),
        ];
        rig.tick();
        for reply in replies {
            let refusal = reply.recv().expect("reply").expect_err("refused");
            assert_eq!(refusal.kind, RefusalKind::Conflict);
            assert!(refusal.message.contains("dashboard"), "{refusal:?}");
        }
    }

    /// The page's own send goes to the local queue: nothing dials this process's socket.
    #[cfg(unix)]
    #[test]
    fn a_local_page_notice_names_the_page_not_pid_zero() {
        let (mut rig, port) = hosting();
        let key = rig.owner.display_key().expect("key");
        let body = r#"{"text":"hi"}"#;
        let request = format!(
            "POST /api/session/{SHORT}/send HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        // The overview is built on its own thread; wait until it lists the session.
        let mut registry = sessions::Record::new(
            "abcd1234-2222-4333-8444-555555555555",
            "claude",
            rig._dir.path(),
            sessions::Verb::Wrap,
        );
        registry.owner_pid = Some(std::process::id());
        let _guard = sessions::SessionGuard::register(&rig.owner.state, registry);
        let mut notices = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        let response = loop {
            assert!(Instant::now() < deadline, "never listed");
            let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
            stream.write_all(request.as_bytes()).expect("write");
            let browser = std::thread::spawn(move || {
                let mut out = String::new();
                let _ = std::io::Read::read_to_string(&mut stream, &mut out);
                out
            });
            while !browser.is_finished() {
                notices.extend(rig.tick());
                std::thread::sleep(Duration::from_millis(10));
            }
            let response = browser.join().expect("browser");
            if !response.starts_with("HTTP/1.1 404") {
                break response;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("nudge queued"), "{response}");
        assert_eq!(
            notices,
            [format!("web: message for {SHORT} from the web page")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_wrap_without_a_bar_never_binds_the_web_port() {
        let mut rig = Rig::new();
        let port = free_port();
        rig.owner.join_web(port, false, || true);
        rig.tick();
        assert_eq!(rig.owner.hosting_port(), None);
        assert!(port_free(port));
    }

    #[cfg(unix)]
    #[test]
    fn a_wrap_follower_takes_over_after_the_host_drops() {
        let (rig, port) = hosting();
        let mut follower = Rig::new();
        follower.owner.join_web(port, true, || true);
        follower.tick();
        assert_eq!(follower.owner.hosting_port(), None);
        drop(rig);
        follower.after(Duration::from_secs(2));
        assert_eq!(follower.owner.hosting_port(), Some(port));
    }

    #[cfg(unix)]
    #[test]
    fn the_own_screen_reaches_the_web_bridge_when_the_page_watches_it() {
        let (rig, _port) = hosting();
        let page = rig.owner.web.as_ref().and_then(WebHost::page_board);
        let page = page.expect("page bridge");
        rig.owner.tap().feed(b"hello page");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            watch(&page);
            if let Some(frame) = published(&page)
                && line0(&frame).starts_with("hello page")
            {
                break;
            }
            assert!(Instant::now() < deadline, "no frame reached the page");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn dropping_the_owner_releases_the_port_and_the_socket() {
        let (rig, port) = hosting();
        let state = rig.owner.state.clone();
        assert!(!port_free(port) && socket(&state));
        let Rig { owner, _dir, .. } = rig;
        drop(owner);
        assert!(port_free(port) && !socket(&state));
    }

    #[cfg(unix)]
    #[test]
    fn a_degraded_wrap_releases_the_web_port() {
        let (rig, port) = hosting();
        let Rig {
            owner,
            mut supervision,
            _dir,
            ..
        } = rig;
        supervision.degraded = true;
        let mut held = Some(owner);
        let _ = retire_if_degraded(&mut held, &supervision);
        assert!(port_free(port));
    }

    #[cfg(unix)]
    #[test]
    fn the_wrap_host_releases_before_the_native_successor_binds() {
        for successor in [true, false] {
            let (rig, port) = hosting();
            let state = rig.owner.state.clone();
            let Rig { owner, _dir, .. } = rig;
            let mut held = Some(owner);
            let _ = stop_before_successor(&mut held, successor);
            assert!(port_free(port) && !socket(&state));
            let record = std::fs::read_to_string(state.root().join("web/endpoint.json"));
            assert_eq!(
                record.is_ok_and(|text| text.contains("\"successor\":true")),
                successor
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_key_never_reaches_the_child_pty_or_a_notice() {
        let mut rig = Rig::new();
        let port = free_port();
        rig.owner.join_web(port, true, || true);
        let mut notices = rig.tick();
        let key = rig.owner.display_key().expect("key");
        rig.turn();
        notices.extend(rig.after(DEBOUNCE));
        let everything = notices.join("\n") + &rig.written().join("");
        assert!(
            notices.iter().any(|n| n.contains("status bar")),
            "{notices:?}"
        );
        assert!(!everything.contains(&key) && !everything.contains(&key.replace('-', "")));
    }

    #[cfg(unix)]
    #[test]
    fn a_follower_shows_no_key_and_mints_its_own_when_it_takes_over() {
        let (rig, port) = hosting();
        let first = rig.owner.display_key().expect("key");
        let mut follower = Rig::new();
        follower.owner.join_web(port, true, || true);
        follower.tick();
        assert_eq!(follower.owner.display_key(), None);
        drop(rig);
        follower.after(Duration::from_secs(2));
        let second = follower.owner.display_key().expect("key");
        assert_ne!(first, second);
    }

    #[cfg(unix)]
    fn tick_without_bar(rig: &mut Rig) {
        rig.now += Duration::from_secs(2);
        rig.owner.tick(Tick {
            writer: &rig.writer,
            supervision: &mut rig.supervision,
            turn_signal: true,
            debounce: DEBOUNCE,
            idle_quiet: Duration::from_secs(10),
            other_pending: false,
            other_typed: false,
            bar_active: false,
            repo: Path::new("."),
            env: &|_| None,
            now: rig.now,
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_follower_that_lost_its_bar_never_takes_over_but_a_host_keeps_serving() {
        let (mut rig, port) = hosting();
        let mut follower = Rig::new();
        follower.owner.join_web(port, true, || true);
        follower.tick();
        tick_without_bar(&mut rig);
        assert_eq!(rig.owner.hosting_port(), Some(port));
        drop(rig);
        tick_without_bar(&mut follower);
        assert_eq!(follower.owner.hosting_port(), None);
        assert!(port_free(port));
    }

    #[cfg(unix)]
    #[test]
    fn a_follower_leaving_for_a_successor_keeps_the_hosts_record() {
        let (rig, port) = hosting();
        let path = rig.owner.state.root().join("web/endpoint.json");
        let before = std::fs::read_to_string(&path).expect("record");
        let mut follower = Rig::new();
        follower.owner.state = rig.owner.state.clone();
        follower.owner.join_web(port, true, || true);
        follower.tick();
        assert_eq!(follower.owner.hosting_port(), None);
        let mut held = Some(follower.owner);
        let _ = stop_before_successor(&mut held, true);
        assert_eq!(std::fs::read_to_string(&path).expect("record"), before);
        assert_eq!(rig.owner.hosting_port(), Some(port));
    }

    #[cfg(unix)]
    #[test]
    fn the_key_is_written_to_no_file_under_the_state_dir() {
        fn files(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("dir").flatten() {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => files(&entry.path(), found),
                    Ok(kind) if kind.is_file() => found.push(entry.path()),
                    _ => {}
                }
            }
        }
        let (mut rig, _port) = hosting();
        let key = rig.owner.display_key().expect("key");
        rig.turn();
        rig.after(DEBOUNCE);
        let mut found = Vec::new();
        files(rig.owner.state.root(), &mut found);
        assert!(found.iter().any(|path| path.ends_with("web/endpoint.json")));
        for path in found {
            let text = String::from_utf8_lossy(&std::fs::read(&path).expect("read")).into_owned();
            assert!(
                !text.contains(&key) && !text.contains(&key.replace('-', "")),
                "{path:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_handover_runs_the_pages_commands_for_other_sessions_at_the_next_tick() {
        let (mut rig, _port) = hosting();
        let (guard, mut child, short) = other_session(&rig, "sleep 30");
        let send = local(
            &rig,
            WebCommand::Send {
                short: short.clone(),
                text: "look at this".to_string(),
            },
        );
        let stop = local(
            &rig,
            WebCommand::Stop {
                short: short.clone(),
            },
        );
        let own = local(
            &rig,
            WebCommand::Send {
                short: SHORT.to_string(),
                text: "hi".to_string(),
            },
        );
        let (_, notice) = rig.owner.handover((60, 12), "claude");
        let refusal = own.recv().expect("reply").expect_err("the old child's");
        assert_eq!(refusal.kind, RefusalKind::Conflict);
        assert!(
            notice.is_some_and(|n| n.contains("from the web page was refused")),
            "a refused page send is shown"
        );
        assert!(
            send.try_recv().is_err() && stop.try_recv().is_err(),
            "held back"
        );
        tick_env(&mut rig);
        let sent = send.recv().expect("reply");
        assert!(sent.is_ok(), "{sent:?}");
        assert_eq!(mail_of(&rig, &guard.record().repo_slug, &short), 1);
        let reaper = std::thread::spawn(move || child.wait());
        let stopped = stop.recv_timeout(Duration::from_secs(30)).expect("reply");
        assert!(stopped.is_ok(), "{stopped:?}");
        let _ = reaper.join();
    }

    #[cfg(unix)]
    #[test]
    fn a_wrap_hosts_refusals_do_not_speak_of_a_dashboard() {
        let (mut rig, _port) = hosting();
        let reply = local(
            &rig,
            WebCommand::Interrupt {
                short: "gone0000".to_string(),
            },
        );
        rig.tick();
        let refusal = reply.recv().expect("reply").expect_err("unknown");
        assert_eq!(refusal.kind, RefusalKind::NotFound);
        assert!(!refusal.message.contains("dashboard"), "{refusal:?}");
    }
}
