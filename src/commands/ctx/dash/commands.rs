//! Browser-originated control of the dashboard (the web UI's write path), without the HTTP.
//!
//! The web server (`web/control.rs`) holds a [`CommandSender`]; the dashboard drains the matching
//! [`CommandReceiver`] once per tick, like the clipboard channel, and answers each command on its
//! own reply channel. Everything here is a decision about what a remote caller may do:
//!
//! - a pane this dashboard hosts takes the same paths the keyboard uses (nudge, quit, spawn, seat);
//! - any other live session may only be stopped, or sent mail, never typed into or approved;
//! - always-allow is not representable: [`WebCommand::Approve`] carries a `bool`, so the only
//!   decisions it can produce are allow-once and deny (`Hub::resolve_conn` refuses the rest too).

use std::path::Path;
use std::sync::mpsc;
use std::time::Instant;

use super::super::approvals::{self, Decision, Hub, Resolved};
use super::super::chat::intake::{IntakeAnswer, IntakeQuestion, PlanChoice, model_display_name};
use super::super::config::EnvLookup;
use super::super::sessions::{self, KillArgs, NudgeArgs};
use super::super::state::StateDir;
use super::delivery::submit_nudge;
use super::overlays::{NewSeatEffect, new_seat_submission, stop_pane};
use super::pane::InterruptError;
use super::pane_rollover::{ErrorLog, push_error};
use super::reap::insert_fixup;
use super::seats::{DashSeat, SeatOp};
use super::selection_clipboard::{Notice, has_live_notice, push_notice};
use super::spawn_policy::{SpawnRefusal, fulfill_spawn_request};
use super::web::bridge::Bridge;
use super::web::view::IntakeIn;
use super::{spawnreq, ui};

/// The longest message a browser may send, after control characters are stripped.
pub(super) const MAX_MESSAGE_BYTES: usize = 4096;

/// Most commands applied in one tick, so a flood from the browser cannot starve the event loop.
const MAX_PER_TICK: usize = 32;

/// Commands that may wait for the loop; past it the browser is told to try again.
const QUEUE_CAP: usize = 64;

/// What the browser may ask for. Never raw keystrokes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::commands::ctx) enum WebCommand {
    Send {
        short: String,
        text: String,
    },
    Interrupt {
        short: String,
    },
    Stop {
        short: String,
    },
    /// Allow once (`allow`) or deny a held request. There is no always-allow value to send.
    Approve {
        conn: u64,
        short: String,
        allow: bool,
        /// The digest of the request text the browser showed; an allow-once must match the live one.
        digest: String,
    },
    NewSeat {
        repo: String,
        agent: Option<String>,
        task: Option<String>,
    },
    NewWorker {
        /// The seat's key (`DashSeat::short`).
        seat: String,
        /// `None` takes the seat's own agent.
        agent: Option<String>,
        prompt: String,
    },
    /// An answer to the seat-intake question the dashboard has open (the browser's side of it).
    IntakeAnswer {
        id: u64,
        answer: WebAnswer,
    },
}

/// How a browser answers an intake question. Indexes are validated against the open question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::commands::ctx) enum WebAnswer {
    Cancel,
    Skip,
    Text(String),
    /// A plan choice by its position in the card; `model` indexes the model list for the
    /// "different model" choice.
    Choice {
        index: usize,
        model: Option<usize>,
    },
}

/// The intake question on screen: its id (new for every question) and what it asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenIntake {
    pub(super) id: u64,
    pub(super) question: IntakeQuestion,
}

/// A command that went through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::commands::ctx) enum Reply {
    Done(String),
    /// Started but not finished within the tick (a new seat runs its intake first).
    Accepted(String),
}

/// Why a command did not go through; each kind maps onto one HTTP status later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::commands::ctx) enum RefusalKind {
    NotFound,
    /// The session belongs to another process; only stop and mail reach it.
    ReadOnly,
    BadRequest,
    /// Valid, but not possible right now (a dialog is open, a seat operation is pending).
    Conflict,
    PaneCap,
    /// This operator's configuration says no (agent gate, argv guard, cwd).
    Policy,
    /// The dashboard is not taking commands.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::commands::ctx) struct Refusal {
    pub(in crate::commands::ctx) kind: RefusalKind,
    pub(in crate::commands::ctx) message: String,
}

impl Refusal {
    pub(in crate::commands::ctx) fn new(kind: RefusalKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

pub(in crate::commands::ctx) type Outcome = Result<Reply, Refusal>;

pub(super) struct Envelope {
    command: WebCommand,
    reply: mpsc::Sender<Outcome>,
    /// Came over the control socket from the dashboard with this pid: confined to this
    /// dashboard's own web-on panes (see `drain`), and announced to the operator.
    remote: Option<u32>,
}

/// The web server's end: cheap to clone, one per connection if it likes.
#[derive(Clone)]
pub(in crate::commands::ctx) struct CommandSender(mpsc::SyncSender<Envelope>);

impl CommandSender {
    /// Queue a command; the receiver yields its outcome once the dashboard has run it.
    pub(super) fn submit(&self, command: WebCommand) -> Result<mpsc::Receiver<Outcome>, Refusal> {
        self.enqueue(command, None)
    }

    /// [`Self::submit`] for a command from another dashboard's control socket.
    pub(in crate::commands::ctx) fn submit_remote(
        &self,
        command: WebCommand,
        peer_pid: u32,
    ) -> Result<mpsc::Receiver<Outcome>, Refusal> {
        self.enqueue(command, Some(peer_pid))
    }

    fn enqueue(
        &self,
        command: WebCommand,
        remote: Option<u32>,
    ) -> Result<mpsc::Receiver<Outcome>, Refusal> {
        let (reply, outcome) = mpsc::channel();
        self.0
            .try_send(Envelope {
                command,
                reply,
                remote,
            })
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => Refusal::new(
                    RefusalKind::Unavailable,
                    "the dashboard has too many commands waiting; try again in a moment",
                ),
                mpsc::TrySendError::Disconnected(_) => {
                    Refusal::new(RefusalKind::Unavailable, "the dashboard is not running")
                }
            })?;
        Ok(outcome)
    }
}

pub(in crate::commands::ctx) struct CommandReceiver(mpsc::Receiver<Envelope>);

impl CommandReceiver {
    /// Answers the next queued command with what `answer` makes of it and the remote peer's pid;
    /// false when none waits.
    pub(in crate::commands::ctx) fn answer_next_with(
        &self,
        answer: impl FnOnce(&WebCommand, Option<u32>) -> Outcome,
    ) -> bool {
        let Some((command, peer, reply)) = self.take_next() else {
            return false;
        };
        let _ = reply.send(answer(&command, peer));
        true
    }

    /// The next queued command, the remote peer's pid (`None` for this process's own page) and
    /// where its outcome goes, so it may be answered later.
    pub(in crate::commands::ctx) fn take_next(
        &self,
    ) -> Option<(WebCommand, Option<u32>, mpsc::Sender<Outcome>)> {
        let envelope = self.0.try_recv().ok()?;
        Some((envelope.command, envelope.remote, envelope.reply))
    }
}

#[cfg(all(test, unix))]
impl CommandSender {
    /// [`Self::submit`] for a test outside the dashboard.
    pub(in crate::commands::ctx) fn submit_local(
        &self,
        command: WebCommand,
    ) -> mpsc::Receiver<Outcome> {
        self.submit(command).expect("queued")
    }
}

#[cfg(test)]
impl CommandReceiver {
    /// The next queued command, taken off the queue without running it.
    pub(super) fn pending(&self) -> Option<WebCommand> {
        self.0.try_recv().ok().map(|envelope| envelope.command)
    }

    /// Answers the next queued command with what `answer` makes of it; false when none waits.
    pub(super) fn answer_next(&self, answer: impl FnOnce(&WebCommand) -> Outcome) -> bool {
        self.answer_next_with(|command, _| answer(command))
    }
}

pub(in crate::commands::ctx) fn channel() -> (CommandSender, CommandReceiver) {
    let (tx, rx) = mpsc::sync_channel(QUEUE_CAP);
    (CommandSender(tx), CommandReceiver(rx))
}

/// Everything a command may touch, borrowed from the event loop for one drain.
pub(super) struct Control<'c, 'a> {
    pub(super) seats: &'c mut [DashSeat<'a>],
    /// `None` where the approvals hub does not run (Windows, or its socket failed to bind).
    pub(super) hub: Option<&'c mut Hub>,
    pub(super) state: &'c StateDir,
    pub(super) env: EnvLookup<'c>,
    pub(super) pane_size: (u16, u16),
    /// The seat on screen: a relative repo path in a new-seat command resolves next to its repo.
    pub(super) active: usize,
    /// The same slot the keyboard's new-seat dialog fills; applied at the top of the next tick.
    pub(super) pending_seat_op: &'c mut Option<SeatOp>,
    /// The open intake question (if any), the channel its answer goes back on, and the overlay
    /// showing it: whichever side answers first takes the reply and closes the other.
    pub(super) intake_open: Option<&'c OpenIntake>,
    pub(super) intake_reply: &'c mut Option<mpsc::Sender<IntakeAnswer>>,
    pub(super) overlay: &'c mut ui::Overlay,
    pub(super) errors: &'c mut ErrorLog,
    pub(super) notices: &'c mut Vec<Notice>,
}

/// Run what the browser queued since the last tick, answering each command on its reply channel.
pub(super) fn drain(rx: &CommandReceiver, cx: &mut Control<'_, '_>) {
    for _ in 0..MAX_PER_TICK {
        let Ok(Envelope {
            command,
            reply,
            remote,
        }) = rx.0.try_recv()
        else {
            return;
        };
        let note = remote.map(|pid| remote_note(&command, pid, cx));
        if remote.is_some() && !remote_may_touch(&command, cx) {
            let _ = reply.send(Err(Refusal::new(
                RefusalKind::NotFound,
                "no such session on this dashboard",
            )));
            continue;
        }
        // A foreign stop can wait seconds for the process to die: it runs off the loop thread
        // and answers on its own; every other command is quick and runs here.
        if let WebCommand::Stop { short } = &command
            && own_seat(cx.seats, short).is_none()
        {
            stop_foreign(short, cx.state, cx.env, reply);
            continue;
        }
        // A browser that stopped waiting is no reason to skip the command.
        let outcome = apply(command, cx);
        // Every remote command that was carried out is shown to the operator.
        if let (Some(mut note), Ok(reply)) = (note, &outcome) {
            // This notice covers the send's own, so it has to say the message is still waiting.
            if let Reply::Done(message) = reply
                && message.starts_with("nudge queued")
            {
                note = format!("{note} ({message})");
            }
            push_notice(cx.notices, Instant::now(), note);
        }
        let _ = reply.send(outcome);
    }
}

/// One notice for each live screen another dashboard has started watching since the last tick.
pub(super) fn note_remote_screens(board: &Bridge, notices: &mut Vec<Notice>) {
    for (short, pid) in board.take_opened() {
        let note = format!("web: screen of {short} opened by dashboard pid {pid}");
        // Reopening must not push the notices of remote sends and approvals off the short list.
        if !has_live_notice(notices, Instant::now(), &note) {
            push_notice(notices, Instant::now(), note);
        }
    }
}

/// The one-line notice for a command another dashboard (`pid`) is about to run here.
fn remote_note(command: &WebCommand, pid: u32, cx: &Control<'_, '_>) -> String {
    match command {
        WebCommand::Send { short, .. } => {
            format!("web: message for {short} from dashboard pid {pid}")
        }
        WebCommand::Interrupt { short } => {
            format!("web: interrupted {short} from dashboard pid {pid}")
        }
        WebCommand::Approve {
            conn, short, allow, ..
        } => {
            let tool = cx
                .hub
                .as_ref()
                .and_then(|hub| hub.items().iter().find(|item| item.conn == *conn))
                .map_or_else(
                    || "a request".to_string(),
                    |item| approvals::clean(&item.request.tool, 40),
                );
            let verb = if *allow { "allowed" } else { "denied" };
            format!("web: {verb} {tool} on {short} from dashboard pid {pid}")
        }
        _ => format!("web: a command from dashboard pid {pid}"),
    }
}

/// Whether a command from another dashboard may run here: only typing, interrupting or answering
/// for a pane this dashboard hosts in a seat with the web UI on. Anything else (a foreign short,
/// a web-off seat, any other command) is refused before it can reach the mail or kill paths.
fn remote_may_touch(command: &WebCommand, cx: &Control<'_, '_>) -> bool {
    let (WebCommand::Send { short, .. }
    | WebCommand::Interrupt { short }
    | WebCommand::Approve { short, .. }) = command
    else {
        return false;
    };
    own_seat(cx.seats, short)
        .and_then(|index| cx.seats.get(index))
        .is_some_and(|seat| seat.cfg.dash.web)
}

/// The drain while no seat is open (the last one ended and another is still opening): there is
/// nothing to act on, so every command is answered at once instead of queueing to run late.
/// Only the answer to the open intake question still works: both overlay and browser show it.
pub(super) fn drain_without_seats(
    rx: &CommandReceiver,
    intake_open: Option<&OpenIntake>,
    intake_reply: &mut Option<mpsc::Sender<IntakeAnswer>>,
    overlay: &mut ui::Overlay,
) {
    for _ in 0..MAX_PER_TICK {
        let Ok(Envelope { command, reply, .. }) = rx.0.try_recv() else {
            return;
        };
        let outcome = match command {
            WebCommand::IntakeAnswer { id, answer } => {
                intake_answer(id, answer, intake_open, intake_reply, overlay)
            }
            _ => Err(Refusal::new(
                RefusalKind::Unavailable,
                "no seat is open right now",
            )),
        };
        let _ = reply.send(outcome);
    }
}

/// Control characters never reach a pane: line breaks and tabs become spaces (a typed newline would
/// submit early), every other control character is dropped.
pub(in crate::commands::ctx) fn sanitise_message(text: &str) -> Result<String, Refusal> {
    let clean: String = text
        .chars()
        .filter_map(|c| match c {
            '\n' | '\r' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    let clean = clean.trim().to_string();
    if clean.is_empty() {
        return Err(Refusal::new(
            RefusalKind::BadRequest,
            "the message is empty",
        ));
    }
    if clean.len() > MAX_MESSAGE_BYTES {
        return Err(Refusal::new(
            RefusalKind::BadRequest,
            format!("the message is over {MAX_MESSAGE_BYTES} bytes"),
        ));
    }
    Ok(clean)
}

/// The seat hosting this session's pane, if this dashboard owns it.
fn own_seat(seats: &[DashSeat<'_>], short: &str) -> Option<usize> {
    seats
        .iter()
        .position(|seat| seat.panes.iter().any(|pane| pane.short() == short))
}

/// A live session of another process, by its exact short id.
fn foreign_record(state: &StateDir, short: &str) -> Option<sessions::Record> {
    sessions::resolve_prefix(state, short)
        .ok()
        .filter(|record| record.short == short)
}

fn read_only(record: &sessions::Record, action: &str) -> Refusal {
    Refusal::new(
        RefusalKind::ReadOnly,
        format!(
            "read-only: {} is owned by pid {}; {action} from here would need that process to take it",
            record.short,
            record.owner_pid.unwrap_or(record.pid)
        ),
    )
}

fn not_found(short: &str) -> Refusal {
    Refusal::new(
        RefusalKind::NotFound,
        format!("no live session {short} is known to this dashboard"),
    )
}

/// Per-command scratch logs, folded into the dashboard's own afterwards, so a command can tell
/// what it caused.
struct Scratch {
    errors: ErrorLog,
    notices: Vec<Notice>,
}

impl Scratch {
    fn new() -> Self {
        Self {
            errors: ErrorLog::default(),
            notices: Vec::new(),
        }
    }

    /// The first error text, if any; every error and notice moves on to the dashboard's own.
    fn fold_into(self, cx: &mut Control<'_, '_>) -> (Option<String>, Option<String>) {
        let error = self.errors.entries.first().map(|e| e.text.clone());
        let notice = self.notices.first().map(|n| n.text.clone());
        for entry in self.errors.entries {
            push_error(cx.errors, entry.text);
        }
        cx.notices.extend(self.notices);
        (error, notice)
    }
}

fn apply(command: WebCommand, cx: &mut Control<'_, '_>) -> Outcome {
    match command {
        WebCommand::Send { short, text } => send(&short, &text, cx),
        WebCommand::Interrupt { short } => interrupt(&short, cx),
        WebCommand::Stop { short } => stop(&short, cx),
        WebCommand::Approve {
            conn,
            short,
            allow,
            digest,
        } => approve(conn, &short, allow, &digest, cx),
        WebCommand::NewSeat { repo, agent, task } => new_seat(&repo, agent, task, cx),
        WebCommand::NewWorker {
            seat,
            agent,
            prompt,
        } => new_worker(&seat, agent, prompt, cx),
        WebCommand::IntakeAnswer { id, answer } => {
            intake_answer(id, answer, cx.intake_open, cx.intake_reply, cx.overlay)
        }
    }
}

fn send(short: &str, text: &str, cx: &mut Control<'_, '_>) -> Outcome {
    let text = sanitise_message(text)?;
    if let Some(index) = own_seat(cx.seats, short) {
        let seat = &mut cx.seats[index];
        let mut scratch = Scratch::new();
        submit_nudge(
            ui::NudgeTarget::AttachedPane(short.to_string()),
            &text,
            &mut seat.panes,
            &mut seat.nudge_queues,
            &seat.repo,
            cx.env,
            &mut scratch.errors,
            &mut scratch.notices,
            Instant::now(),
        );
        let (error, notice) = scratch.fold_into(cx);
        return match error {
            Some(error) => Err(Refusal::new(RefusalKind::Conflict, error)),
            None => Ok(Reply::Done(
                notice.unwrap_or_else(|| "message delivered".to_string()),
            )),
        };
    }
    let fallback = cx.seats.get(cx.active).map(|seat| seat.repo.as_path());
    send_foreign(cx.state, short, text, fallback, cx.env)
}

/// A message for another process's session. `text` is already sanitised.
pub(in crate::commands::ctx) fn send_foreign(
    state: &StateDir,
    short: &str,
    text: String,
    fallback_repo: Option<&Path>,
    env: EnvLookup<'_>,
) -> Outcome {
    let Some(record) = foreign_record(state, short) else {
        return Err(not_found(short));
    };
    // Mail plus a wake-up marker, exactly what `zirv ctx nudge` does: never typed into a TTY.
    // It is sent from the target's own repo, so that repo's mail settings and slug apply.
    let repo = if record.repo.is_dir() {
        record.repo.as_path()
    } else {
        fallback_repo.ok_or_else(|| Refusal::new(RefusalKind::Unavailable, "no seat is open"))?
    };
    let args = NudgeArgs {
        prefix: short.to_string(),
        message: Some(text),
        message_file: None,
    };
    let mut out = Vec::new();
    sessions::run_nudge_with(&args, &mut out, repo, env, &mut std::io::empty())
        .map_err(|e| Refusal::new(RefusalKind::Conflict, e.to_string()))?;
    Ok(Reply::Done(first_line(&out, "queued as mail")))
}

fn first_line(output: &[u8], fallback: &str) -> String {
    String::from_utf8_lossy(output)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

/// Why `action` cannot reach a session another process owns.
pub(in crate::commands::ctx) fn refuse_foreign(
    state: &StateDir,
    short: &str,
    action: &str,
) -> Refusal {
    match foreign_record(state, short) {
        Some(record) => read_only(&record, action),
        None => not_found(short),
    }
}

fn interrupt(short: &str, cx: &mut Control<'_, '_>) -> Outcome {
    let Some(index) = own_seat(cx.seats, short) else {
        return Err(refuse_foreign(cx.state, short, "an interrupt"));
    };
    // A held request is a dialog too: Esc would answer it.
    if cx
        .hub
        .as_ref()
        .is_some_and(|hub| hub.shorts().contains(short))
    {
        return Err(Refusal::new(
            RefusalKind::Conflict,
            "an approval is waiting for this session; answer it first",
        ));
    }
    let Some(pane) = cx.seats[index]
        .panes
        .iter_mut()
        .find(|pane| pane.short() == short)
    else {
        return Err(not_found(short));
    };
    match pane.interrupt() {
        Ok(()) => Ok(Reply::Done("interrupted".to_string())),
        Err(InterruptError::DialogOpen) => Err(Refusal::new(
            RefusalKind::Conflict,
            "an approval dialog is open in that pane; answer it first",
        )),
        Err(InterruptError::Write(error)) => Err(Refusal::new(RefusalKind::Conflict, error)),
    }
}

fn stop(short: &str, cx: &mut Control<'_, '_>) -> Outcome {
    if let Some(index) = own_seat(cx.seats, short) {
        let seat = &mut cx.seats[index];
        let mut scratch = Scratch::new();
        stop_pane(
            short,
            &mut seat.panes,
            &seat.cfg,
            &mut scratch.errors,
            &mut scratch.notices,
            Instant::now(),
        );
        let (error, notice) = scratch.fold_into(cx);
        return match error {
            Some(error) => Err(Refusal::new(RefusalKind::Conflict, error)),
            None => Ok(Reply::Done(
                notice.unwrap_or_else(|| format!("asked {short} to stop")),
            )),
        };
    }
    Err(not_found(short))
}

/// Stops another process's session. The kill can take seconds (SIGTERM, a grace period, SIGKILL),
/// so after the checks it runs on its own thread and answers `reply` when it is over.
pub(in crate::commands::ctx) fn stop_foreign(
    short: &str,
    state: &StateDir,
    env: EnvLookup<'_>,
    reply: mpsc::Sender<Outcome>,
) {
    let refuse = |refusal: Refusal| {
        let _ = reply.send(Err(refusal));
    };
    let Some(record) = foreign_record(state, short) else {
        return refuse(not_found(short));
    };
    // Never the dashboard's own process, whatever the registry says.
    if record.pid == std::process::id() {
        return refuse(Refusal::new(
            RefusalKind::Conflict,
            "that is this dashboard itself; quit it from its own terminal",
        ));
    }
    // The registry is a file anyone may write: only signal a pid that is zirv itself, or one that
    // started when the record says it did.
    if !stop_target_is_zirv_session(&record) {
        return refuse(Refusal::new(
            RefusalKind::Conflict,
            format!("pid {} is not a zirv session", record.pid),
        ));
    }
    // The kill's own environment lookups: only the two keys it reads, copied for the thread.
    let keep: std::collections::HashMap<String, String> =
        [super::super::state::STATE_ENV, spawnreq::DASH_REQUESTS_ENV]
            .into_iter()
            .filter_map(|key| Some((key.to_string(), env(key)?)))
            .collect();
    let args = KillArgs {
        prefix: short.to_string(),
    };
    let Some(slot) = StopSlot::take() else {
        return refuse(Refusal::new(
            RefusalKind::Unavailable,
            "other stops are still running; try again in a moment",
        ));
    };
    let spawned = std::thread::Builder::new()
        .name("web-foreign-stop".to_string())
        .spawn({
            let reply = reply.clone();
            move || {
                let _slot = slot;
                let mut out = Vec::new();
                let outcome = sessions::run_kill_with(&args, &mut out, &|k| keep.get(k).cloned())
                    .map(|_| Reply::Done(first_line(&out, "stopped")))
                    .map_err(|e| Refusal::new(RefusalKind::Conflict, e.to_string()));
                let _ = reply.send(outcome);
            }
        });
    if spawned.is_err() {
        refuse(Refusal::new(
            RefusalKind::Unavailable,
            "could not start the stop",
        ));
    }
}

/// Foreign stops running now: each holds a thread for up to the kill grace period.
static STOPS_RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
const MAX_STOPS: usize = 4;

/// One of the few places a foreign stop may run; released when dropped.
struct StopSlot;

impl StopSlot {
    fn take() -> Option<Self> {
        use std::sync::atomic::Ordering::SeqCst;
        if STOPS_RUNNING.fetch_add(1, SeqCst) >= MAX_STOPS {
            STOPS_RUNNING.fetch_sub(1, SeqCst);
            return None;
        }
        Some(Self)
    }
}

impl Drop for StopSlot {
    fn drop(&mut self) {
        STOPS_RUNNING.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Whether the pid in a registry record is a zirv process, or at least the process that registered.
/// A stale or recycled-pid guard, not authentication: a forged record can carry a real start time.
fn stop_target_is_zirv_session(record: &sessions::Record) -> bool {
    match super::super::proc_tree::pid_is_zirv(record.pid) {
        Some(true) => true,
        // Not zirv, or unreadable: only the process that registered at that start time counts.
        Some(false) | None => {
            let current = sessions::process_start_secs(record.pid);
            record.start_time.is_some()
                && current.is_some()
                && !sessions::start_time_disambiguates_dead(record.start_time, current)
        }
    }
}

fn approve(conn: u64, short: &str, allow: bool, digest: &str, cx: &mut Control<'_, '_>) -> Outcome {
    if own_seat(cx.seats, short).is_none() {
        return match foreign_record(cx.state, short) {
            Some(record) => Err(read_only(&record, "an approval")),
            None => Err(not_found(short)),
        };
    }
    let in_pane = || {
        Refusal::new(
            RefusalKind::Conflict,
            "answer this one in its pane (^A g goes there)",
        )
    };
    let Some(hub) = cx.hub.as_deref_mut() else {
        return Err(in_pane());
    };
    let decision = if allow {
        Decision::Allow
    } else {
        Decision::Deny
    };
    match hub.resolve_conn(conn, short, decision, digest) {
        Resolved::Sent => Ok(Reply::Done(
            if allow { "allowed once" } else { "denied" }.to_string(),
        )),
        Resolved::NotFullyShown => Err(Refusal::new(
            RefusalKind::Conflict,
            "that request can't be shown in full (long, multi-line, masked or invisible characters): answer in the pane",
        )),
        Resolved::DigestMismatch => Err(Refusal::new(
            RefusalKind::Conflict,
            "that request is not the one you were shown; answer in its pane (^A g goes there)",
        )),
        Resolved::InPane => Err(in_pane()),
        Resolved::Nothing => Err(Refusal::new(
            RefusalKind::NotFound,
            "that request is no longer pending",
        )),
        Resolved::NoAlways | Resolved::Refused => Err(Refusal::new(
            RefusalKind::BadRequest,
            "only allow once or deny can be answered from here",
        )),
    }
}

/// Answer the open intake question from the browser. The overlay and the browser share one reply
/// channel: the first answer takes it and closes the overlay, every later one is a conflict.
fn intake_answer(
    id: u64,
    answer: WebAnswer,
    intake_open: Option<&OpenIntake>,
    intake_reply: &mut Option<mpsc::Sender<IntakeAnswer>>,
    overlay: &mut ui::Overlay,
) -> Outcome {
    let late = || {
        Refusal::new(
            RefusalKind::Conflict,
            "that question was already answered or is gone",
        )
    };
    let Some(open) = intake_open.filter(|open| open.id == id) else {
        return Err(late());
    };
    if intake_reply.is_none() {
        return Err(late());
    }
    let answer = match (answer, &open.question) {
        (WebAnswer::Cancel, _) => IntakeAnswer::Cancel,
        (WebAnswer::Skip, IntakeQuestion::Clarify { .. }) => IntakeAnswer::Skip,
        (WebAnswer::Text(text), IntakeQuestion::Clarify { .. }) if !text.trim().is_empty() => {
            IntakeAnswer::Answer(text.trim().to_string())
        }
        (WebAnswer::Choice { index, model }, IntakeQuestion::Plan { card, .. }) => {
            let Some(&choice) = card.choices.get(index) else {
                return Err(Refusal::new(RefusalKind::BadRequest, "no such choice"));
            };
            let model_ok = match (choice, model) {
                (PlanChoice::DifferentModel, Some(m)) => m < card.model_choices.len(),
                (PlanChoice::DifferentModel, None) => false,
                (_, None) => true,
                (_, Some(_)) => false,
            };
            if !model_ok {
                return Err(Refusal::new(
                    RefusalKind::BadRequest,
                    "pick a model for that choice",
                ));
            }
            IntakeAnswer::Choice { choice, model }
        }
        _ => {
            return Err(Refusal::new(
                RefusalKind::BadRequest,
                "that answer does not fit the question",
            ));
        }
    };
    if let Some(reply) = intake_reply.take() {
        let _ = reply.send(answer);
    }
    if matches!(overlay, ui::Overlay::SeatIntake(_)) {
        *overlay = ui::Overlay::None;
    }
    Ok(Reply::Done("answered".to_string()))
}

/// The open question as the browser draws it.
pub(super) fn intake_view(open: &OpenIntake) -> IntakeIn {
    match &open.question {
        IntakeQuestion::Clarify { question } => IntakeIn {
            id: open.id,
            kind: "clarify",
            title: "New seat: one question".to_string(),
            lines: vec![question.clone()],
            choices: Vec::new(),
            models: Vec::new(),
            model_at: None,
        },
        IntakeQuestion::Plan { card, fallback } => {
            let mut lines = Vec::new();
            if let Some((warning, details)) = fallback {
                lines.push(warning.clone());
                lines.push(details.clone());
            }
            lines.push(card.sentence.clone());
            lines.extend(
                card.seat_rows
                    .iter()
                    .chain([&card.workflow_row, &card.why_row])
                    .map(|(label, value)| format!("{label}: {value}")),
            );
            IntakeIn {
                id: open.id,
                kind: "plan",
                title: "New seat: plan".to_string(),
                lines,
                choices: card.choices.iter().map(|c| c.text().to_string()).collect(),
                models: card
                    .model_choices
                    .iter()
                    .map(|seat| model_display_name(&seat.harness, &seat.model))
                    .collect(),
                model_at: card
                    .choices
                    .iter()
                    .position(|c| *c == PlanChoice::DifferentModel),
            }
        }
    }
}

fn new_seat(
    repo: &str,
    agent: Option<String>,
    task: Option<String>,
    cx: &mut Control<'_, '_>,
) -> Outcome {
    if cx.pending_seat_op.is_some() {
        return Err(Refusal::new(
            RefusalKind::Conflict,
            "another seat operation is waiting; try again in a moment",
        ));
    }
    let Some(active) = cx.seats.get(cx.active) else {
        return Err(Refusal::new(RefusalKind::Unavailable, "no seat is open"));
    };
    // The new seat is resolved relative to the active one: if that one opted out of the web UI,
    // so does everything opened from it here.
    if !active.cfg.dash.web {
        return Err(Refusal::new(RefusalKind::NotFound, "no seat is open"));
    }
    let base = active.repo.clone();
    let effect = new_seat_submission(
        repo,
        agent.as_deref().unwrap_or_default(),
        task.as_deref().unwrap_or_default(),
        &base,
    )
    .map_err(|note| Refusal::new(RefusalKind::BadRequest, note))?;
    let NewSeatEffect::Submit { repo, agent, task } = effect else {
        return Err(Refusal::new(
            RefusalKind::BadRequest,
            "new seat: nothing to open",
        ));
    };
    let message = format!(
        "opening a seat in {}; its intake questions are asked here and in the dashboard",
        repo.display()
    );
    // The intake questions then show in the overlay and, through `OpenIntake`, in the browser.
    *cx.pending_seat_op = Some(SeatOp::Open { repo, agent, task });
    Ok(Reply::Accepted(message))
}

fn new_worker(
    seat_key: &str,
    agent: Option<String>,
    prompt: String,
    cx: &mut Control<'_, '_>,
) -> Outcome {
    let prompt = prompt.trim().to_string();
    if prompt.is_empty() {
        return Err(Refusal::new(
            RefusalKind::BadRequest,
            "a worker needs a prompt",
        ));
    }
    // A seat with the web UI off is not in the overview and cannot be driven from the page.
    let Some(index) = cx
        .seats
        .iter()
        .position(|seat| seat.short == seat_key && seat.cfg.dash.web)
    else {
        return Err(Refusal::new(
            RefusalKind::NotFound,
            format!("no open seat {seat_key}"),
        ));
    };
    let seat = &mut cx.seats[index];
    let agent = agent
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| seat.agent_name.clone());
    let req = overlay_spawn_request(agent, prompt, &seat.repo, &seat.short);
    let mut scratch = Scratch::new();
    let panes_before = seat.panes.len();
    // `trusted_interactive: true` is the dashboard's own live spawn overlay asserting a human
    // is present; the same gates (pane cap, depth, cwd, agent) run either way.
    let fulfilled = fulfill_spawn_request(
        &req,
        true,
        Some(&seat.short),
        &mut seat.panes,
        &mut seat.nudge_queues,
        &seat.cfg,
        cx.state,
        &seat.repo,
        cx.pane_size,
        &seat.requests_dir,
        &mut scratch.errors,
    );
    seat.selected = insert_fixup(panes_before, seat.panes.len(), seat.selected);
    scratch.fold_into(cx);
    match fulfilled {
        Ok((short, _, advisory)) => {
            let note = format!("spawned {} as {short}", req.agent);
            push_spawn_notice(cx, &note, advisory.as_deref());
            Ok(Reply::Done(note))
        }
        Err(refusal) => Err(Refusal::new(spawn_refusal_kind(&refusal), refusal.reason)),
    }
}

/// The pane cap is a typed flag on the refusal, never a match on its text.
fn spawn_refusal_kind(refusal: &SpawnRefusal) -> RefusalKind {
    if refusal.pane_cap {
        RefusalKind::PaneCap
    } else if refusal.retryable {
        RefusalKind::Conflict
    } else {
        RefusalKind::Policy
    }
}

fn push_spawn_notice(cx: &mut Control<'_, '_>, note: &str, advisory: Option<&str>) {
    let now = Instant::now();
    super::selection_clipboard::push_notice(cx.notices, now, note.to_string());
    if let Some(text) = advisory {
        super::selection_clipboard::push_notice(cx.notices, now, text.to_string());
    }
}

/// The request a worker spawned from this dashboard's own overlay (keyboard or browser) carries.
pub(super) fn overlay_spawn_request(
    agent: String,
    prompt: String,
    repo: &Path,
    requested_by: &str,
) -> spawnreq::SpawnRequest {
    spawnreq::SpawnRequest {
        kill: None,
        name: None,
        agent,
        prompt,
        cwd: repo.to_path_buf(),
        requested_by: requested_by.to_string(),
        // The overlay asks for an agent and
        // a prompt, nothing else, so this
        // spawn takes the operator's own
        // configured worker default.
        model: None,
        // Only a direct action in this live dashboard can assert a human is present for a spawned pane.
        interactive: true,
        // The overlay asks for an agent and
        // a prompt, nothing else: no role,
        // no group, and no parent session --
        // this spawn IS the delegation root,
        // the same as an operator typing
        // `zirv ctx agent` at a plain
        // terminal (`parent_role_for` reads
        // an absent `parent_session` as
        // `PromptRole::Orchestrator`).
        role: None,
        parent_session: None,
        work_group_id: None,
        budget_tokens: None,
        // The Spawn overlay has no
        // `--force` of its own (see
        // `fulfill_spawn_request`'s
        // own gate comment): an
        // operator who wants to
        // override the ceiling from
        // here raises `pace.
        // spawn_hard_pct`, or runs
        // `zirv ctx agent --force`
        // directly instead.
        force: false,
        // Overlay spawns use this dashboard's repo as their workdir (#228).
        workdir: None,
        // Overlay spawns use ordinary writing mode (#267).
        mode: super::permit::WorkerMode::Writing,
        owns_workdir: false,
        // Overlay spawns declare no result contract (#318).
        result_schema: None,
        // Overlay spawns inherit the dashboard root envelope without extra path or network flags (#262).
        envelope: None,
        path_scope: Vec::new(),
        no_network: false,
        network: false,
        depth: None,
        // Overlay spawns carry only the chosen agent and prompt.
        max_restarts: None,
        timeout_secs: None,
        max_tool_calls: None,
        flags: Vec::new(),
        // And no seat instructions
        // of its own (R1-4): this
        // pane gets exactly the
        // prompt this dashboard
        // composes for it.
        system_prompt: None,
        // An overlay spawn is a root delegation with no requester seat to fence (#543).
        parent_seat_generation: None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_receiver_answers_with_the_remote_peer_pid() {
        let (sender, rx) = channel();
        let command = WebCommand::Interrupt {
            short: "abcd1234".to_string(),
        };
        let reply = sender.submit_remote(command.clone(), 77).expect("queued");
        assert!(rx.answer_next_with(|seen, peer| {
            assert_eq!((seen, peer), (&command, Some(77)));
            Ok(Reply::Done("ok".to_string()))
        }));
        assert_eq!(
            reply.recv().expect("reply"),
            Ok(Reply::Done("ok".to_string()))
        );
        assert!(!rx.answer_next_with(|_, _| Ok(Reply::Done(String::new()))));
    }

    use super::super::pane::tests::long_lived_argv;
    use super::super::seats::FirstPane;
    use super::super::{PaneSpec, prompt};
    use super::*;
    use crate::commands::ctx::config::CtxConfig;
    use crate::commands::ctx::sessions::{SessionGuard, Verb};
    use crate::commands::ctx::testenv::HomeGuard;

    const SEAT: &str = "aaaaaaaa-1111-4222-8333-444444444444";

    fn open_seat<'a>(
        state: &StateDir,
        env: EnvLookup<'a>,
        repo: &Path,
        cfg: &CtxConfig,
    ) -> DashSeat<'a> {
        open_seat_as(state, env, repo, cfg, SEAT)
    }

    fn open_seat_as<'a>(
        state: &StateDir,
        env: EnvLookup<'a>,
        repo: &Path,
        cfg: &CtxConfig,
        session_id: &str,
    ) -> DashSeat<'a> {
        let first = PaneSpec {
            agent_name: "test-agent".to_string(),
            argv: long_lived_argv(),
            role: prompt::PromptRole::Orchestrator,
            verb: sessions::Verb::Dash,
            session_id: session_id.to_string(),
            title: "orch".to_string(),
        };
        DashSeat::open(
            cfg,
            repo,
            env,
            state,
            first,
            FirstPane::Later {
                workflow_id: None,
                proxy_decided: false,
            },
            (80, 24),
            &mut ErrorLog::default(),
            &mut |_| {},
        )
        .expect("open a seat")
    }

    struct Rig {
        _tmp: tempfile::TempDir,
        _home: tempfile::TempDir,
        _home_guard: HomeGuard,
        state: StateDir,
        repo: std::path::PathBuf,
        env: std::collections::HashMap<String, String>,
    }

    fn rig() -> Rig {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tempfile::tempdir().expect("home");
        let guard = HomeGuard::set(home.path());
        let state_dir = tmp.path().join("state");
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).expect("repo");
        let mut env = std::collections::HashMap::new();
        env.insert(
            crate::commands::ctx::state::STATE_ENV.to_string(),
            state_dir.display().to_string(),
        );
        Rig {
            state: StateDir::from_root(state_dir),
            repo,
            env,
            _tmp: tmp,
            _home: home,
            _home_guard: guard,
        }
    }

    /// Run one command against a control context over the given seats, with no hub.
    fn run(
        command: WebCommand,
        rig: &Rig,
        seats: &mut [DashSeat<'_>],
        pending: &mut Option<SeatOp>,
    ) -> Outcome {
        run_with(command, rig, seats, pending, &mut IntakeRig::none())
    }

    /// The intake side of a control context: what is open, where its answer goes, what shows it.
    struct IntakeRig {
        open: Option<OpenIntake>,
        reply: Option<mpsc::Sender<IntakeAnswer>>,
        overlay: ui::Overlay,
    }

    impl IntakeRig {
        fn none() -> Self {
            Self {
                open: None,
                reply: None,
                overlay: ui::Overlay::None,
            }
        }

        /// A clarify question shown in the overlay, with the receiving end of its reply.
        fn clarify(id: u64) -> (Self, mpsc::Receiver<IntakeAnswer>) {
            let question = IntakeQuestion::Clarify {
                question: "Which part should change?".to_string(),
            };
            let (tx, rx) = mpsc::channel();
            let rig = Self {
                overlay: ui::Overlay::SeatIntake(
                    crate::commands::ctx::chat::intake::IntakeDialog::new(&question),
                ),
                open: Some(OpenIntake { id, question }),
                reply: Some(tx),
            };
            (rig, rx)
        }
    }

    fn run_with(
        command: WebCommand,
        rig: &Rig,
        seats: &mut [DashSeat<'_>],
        pending: &mut Option<SeatOp>,
        intake: &mut IntakeRig,
    ) -> Outcome {
        // A foreign stop answers from its own thread, after the process is gone.
        start_with(command, rig, seats, pending, intake)
            .recv_timeout(std::time::Duration::from_secs(15))
            .expect("the command was answered")
    }

    /// Submits and drains once, returning the reply channel without waiting on it.
    fn start_with(
        command: WebCommand,
        rig: &Rig,
        seats: &mut [DashSeat<'_>],
        pending: &mut Option<SeatOp>,
        intake: &mut IntakeRig,
    ) -> mpsc::Receiver<Outcome> {
        start_as(false, command, rig, seats, pending, intake)
    }

    /// `start_with`, as a command that came over the control socket when `remote`.
    fn start_as(
        remote: bool,
        command: WebCommand,
        rig: &Rig,
        seats: &mut [DashSeat<'_>],
        pending: &mut Option<SeatOp>,
        intake: &mut IntakeRig,
    ) -> mpsc::Receiver<Outcome> {
        let (tx, rx) = channel();
        let peer = remote.then_some(REMOTE_PID);
        start_on(
            &tx,
            &rx,
            peer,
            command,
            rig,
            seats,
            pending,
            intake,
            &mut Vec::new(),
        )
    }

    const REMOTE_PID: u32 = 4242;

    /// Submits on `tx` (as a remote command from that pid, if any) and drains `rx` once; the
    /// notices the drain raised land in `notices`.
    #[allow(clippy::too_many_arguments)]
    fn start_on(
        tx: &CommandSender,
        rx: &CommandReceiver,
        remote: Option<u32>,
        command: WebCommand,
        rig: &Rig,
        seats: &mut [DashSeat<'_>],
        pending: &mut Option<SeatOp>,
        intake: &mut IntakeRig,
        notices: &mut Vec<Notice>,
    ) -> mpsc::Receiver<Outcome> {
        let env = |k: &str| rig.env.get(k).cloned();
        let outcome = match remote {
            Some(pid) => tx.submit_remote(command, pid),
            None => tx.submit(command),
        }
        .expect("queue");
        let mut errors = ErrorLog::default();
        let mut cx = Control {
            seats,
            hub: None,
            state: &rig.state,
            env: &env,
            pane_size: (80, 24),
            active: 0,
            pending_seat_op: pending,
            intake_open: intake.open.as_ref(),
            intake_reply: &mut intake.reply,
            overlay: &mut intake.overlay,
            errors: &mut errors,
            notices,
        };
        drain(rx, &mut cx);
        outcome
    }

    fn foreign_session(rig: &Rig, pid: u32) -> (SessionGuard, String) {
        let mut record = sessions::Record::new(
            "eeeeeeee-2222-4333-8444-555555555555",
            "claude",
            &rig.repo,
            Verb::Exec,
        );
        record.pid = pid;
        record.start_time = sessions::process_start_secs(pid);
        let short = record.short.clone();
        (SessionGuard::register(&rig.state, record), short)
    }

    #[test]
    fn web_send_queues_a_sanitised_nudge() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut seats = vec![open_seat(
            &rig.state,
            &env,
            &rig.repo,
            &CtxConfig::default(),
        )];
        let short = seats[0].panes[0].short().to_string();
        let mut pending = None;
        let reply = run(
            WebCommand::Send {
                short: short.clone(),
                text: "run the\u{1b}[31m tests\r\nnow\u{7}".to_string(),
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert!(reply.is_ok(), "{reply:?}");
        // A just-started pane is not idle, so the nudge waits in its queue, control characters gone.
        let queued: Vec<&String> = seats[0].nudge_queues.iter().flatten().collect();
        assert_eq!(queued, ["run the[31m tests  now"]);
        let oversized = run(
            WebCommand::Send {
                short,
                text: "x".repeat(MAX_MESSAGE_BYTES + 1),
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert_eq!(
            oversized.expect_err("over the cap").kind,
            RefusalKind::BadRequest
        );
        let _ = seats[0].panes[0].finish_shutdown();
    }

    #[test]
    fn control_on_a_foreign_session_is_read_only() {
        let rig = rig();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn a process to stop");
        let (_guard, short) = foreign_session(&rig, child.id());
        let reaper = std::thread::spawn(move || child.wait());
        let mut pending = None;
        for command in [
            WebCommand::Interrupt {
                short: short.clone(),
            },
            WebCommand::Approve {
                conn: 1,
                short: short.clone(),
                allow: true,
                digest: String::new(),
            },
        ] {
            let refusal = run(command, &rig, &mut [], &mut pending).expect_err("read-only");
            assert_eq!(refusal.kind, RefusalKind::ReadOnly);
            assert!(
                refusal.message.contains(&std::process::id().to_string()),
                "names the owner pid: {}",
                refusal.message
            );
        }
        let stopped = run(WebCommand::Stop { short }, &rig, &mut [], &mut pending);
        assert!(
            stopped.is_ok(),
            "a stop reaches a foreign session: {stopped:?}"
        );
        let _ = reaper.join();
    }

    #[test]
    fn a_message_to_a_foreign_session_is_mail_not_typed() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut seats = vec![open_seat(
            &rig.state,
            &env,
            &rig.repo,
            &CtxConfig::default(),
        )];
        let capture = rig._tmp.path().join("typed");
        let (guard, short) = foreign_session(&rig, std::process::id());
        let mut pending = None;
        let reply = run(
            WebCommand::Send {
                short: short.clone(),
                text: "please look at the failing test".to_string(),
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert!(reply.is_ok(), "{reply:?}");
        let slug = guard.record().repo_slug.clone();
        let listed =
            crate::commands::ctx::mail::list(&rig.state, &slug, None, Some(&short)).expect("list");
        assert_eq!(listed.len(), 1, "stored as ordinary mail");
        assert_eq!(listed[0].1.body, "please look at the failing test");
        assert!(
            sessions::claim_nudge_marker(&rig.state, &short).is_some(),
            "a wake-up marker accompanies the mail"
        );
        assert!(seats[0].nudge_queues.iter().all(|q| q.is_empty()));
        assert!(!capture.exists());
        let _ = seats[0].panes[0].finish_shutdown();
    }

    #[test]
    fn the_owner_screen_set_holds_only_web_on_panes() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut off = CtxConfig::default();
        off.dash.web = false;
        let mut seats = vec![
            open_seat(&rig.state, &env, &rig.repo, &CtxConfig::default()),
            open_seat_as(
                &rig.state,
                &env,
                &rig.repo,
                &off,
                "ffffffff-2222-4333-8444-555555555555",
            ),
        ];
        let on = seats[0].panes[0].short().to_string();
        assert_eq!(
            crate::commands::ctx::dash::web::glue::web_on_shorts(&seats),
            [on].into_iter().collect()
        );
        for seat in &mut seats {
            let _ = seat.panes[0].finish_shutdown();
        }
    }

    #[test]
    fn a_repeated_watch_does_not_repeat_a_live_notice() {
        let board = Bridge::default();
        let mut notices = Vec::new();
        for (short, pid) in [("abcd1234", 7), ("abcd1234", 7), ("abcd1234", 8)] {
            board.announce_watch(short, pid);
            note_remote_screens(&board, &mut notices);
        }
        board.announce_watch("ffff9999", 7);
        board.announce_watch("ffff9999", 7);
        note_remote_screens(&board, &mut notices);
        let texts: Vec<&str> = notices.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "web: screen of abcd1234 opened by dashboard pid 7",
                "web: screen of abcd1234 opened by dashboard pid 8",
                "web: screen of ffff9999 opened by dashboard pid 7",
            ]
        );
    }

    #[test]
    fn a_remote_command_reaches_only_own_web_on_panes() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut off = CtxConfig::default();
        off.dash.web = false;
        let mut seats = vec![
            open_seat(&rig.state, &env, &rig.repo, &CtxConfig::default()),
            open_seat_as(
                &rig.state,
                &env,
                &rig.repo,
                &off,
                "ffffffff-2222-4333-8444-555555555555",
            ),
        ];
        let on_short = seats[0].panes[0].short().to_string();
        let off_short = seats[1].panes[0].short().to_string();
        let (guard, foreign) = foreign_session(&rig, std::process::id());
        let mut pending = None;
        let mut remote = |command: WebCommand, seats: &mut [DashSeat<'_>]| {
            start_as(
                true,
                command,
                &rig,
                seats,
                &mut pending,
                &mut IntakeRig::none(),
            )
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("answered")
        };
        let send = |short: &str| WebCommand::Send {
            short: short.to_string(),
            text: "hello".to_string(),
        };
        // A foreign short never takes the mail path.
        let refusal = remote(send(&foreign), &mut seats).expect_err("foreign");
        assert_eq!(refusal.kind, RefusalKind::NotFound);
        let slug = guard.record().repo_slug.clone();
        let mail = crate::commands::ctx::mail::list(&rig.state, &slug, None, Some(&foreign))
            .expect("list");
        assert!(mail.is_empty(), "no mail was written");
        assert!(sessions::claim_nudge_marker(&rig.state, &foreign).is_none());
        // Nor does a pane of a seat with the web UI off.
        let refusal = remote(send(&off_short), &mut seats).expect_err("web off");
        assert_eq!(refusal.kind, RefusalKind::NotFound);
        assert!(seats[1].nudge_queues.iter().all(|q| q.is_empty()));
        // Interrupt and approve are confined the same way.
        let refusal = remote(
            WebCommand::Interrupt {
                short: foreign.clone(),
            },
            &mut seats,
        )
        .expect_err("foreign interrupt");
        assert_eq!(refusal.kind, RefusalKind::NotFound);
        // An own pane in a web-on seat is typed into.
        let done = remote(send(&on_short), &mut seats);
        assert!(done.is_ok(), "{done:?}");
        assert_eq!(seats[0].nudge_queues.iter().flatten().count(), 1);
        let _ = seats[0].panes[0].finish_shutdown();
        let _ = seats[1].panes[0].finish_shutdown();
    }

    #[test]
    fn a_remote_command_that_runs_raises_exactly_one_notice() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut seats = vec![open_seat(
            &rig.state,
            &env,
            &rig.repo,
            &CtxConfig::default(),
        )];
        let short = seats[0].panes[0].short().to_string();
        let (tx, rx) = channel();
        let mut pending = None;
        let mut notices = Vec::new();
        let mut go = |peer, command, notices: &mut Vec<Notice>| {
            start_on(
                &tx,
                &rx,
                peer,
                command,
                &rig,
                &mut seats,
                &mut pending,
                &mut IntakeRig::none(),
                notices,
            )
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("answered")
        };
        let send = WebCommand::Send {
            short: short.clone(),
            text: "hello".to_string(),
        };
        assert!(go(Some(REMOTE_PID), send.clone(), &mut notices).is_ok());
        let ours: Vec<&str> = notices
            .iter()
            .map(|n| n.text.as_str())
            .filter(|t| t.starts_with("web:"))
            .collect();
        // The pane is still starting, so the message is queued and the notice says so.
        assert_eq!(
            ours,
            [format!(
                "web: message for {short} from dashboard pid {REMOTE_PID} (nudge queued -- delivers when idle)"
            )]
        );
        // A refused remote command and a local one raise none of their own.
        let before = notices.len();
        let foreign = WebCommand::Send {
            short: "zzzz9999".to_string(),
            text: "x".to_string(),
        };
        assert!(go(Some(REMOTE_PID), foreign, &mut notices).is_err());
        assert_eq!(notices.len(), before);
        assert!(go(None, send, &mut notices).is_ok());
        assert!(
            !notices
                .iter()
                .skip(before)
                .any(|n| n.text.starts_with("web:"))
        );
        let _ = seats[0].panes[0].finish_shutdown();
    }

    #[test]
    fn allow_always_is_never_representable_from_a_web_command() {
        // Compile-level: `Approve` carries a `bool`, so the only decisions a command can name are
        // `Decision::Allow` and `Decision::Deny`; this match is exhaustive over what `approve`
        // builds, and adding a third arm would be a visible change to this function.
        for allow in [true, false] {
            let decision = if allow {
                Decision::Allow
            } else {
                Decision::Deny
            };
            assert!(matches!(decision, Decision::Allow | Decision::Deny));
        }
        // And the hub refuses the rest even when handed them directly (see approvals tests).
        let WebCommand::Approve { allow, .. } = (WebCommand::Approve {
            conn: 1,
            short: String::new(),
            allow: true,
            digest: String::new(),
        }) else {
            unreachable!("constructed as Approve")
        };
        assert!(allow);
    }

    #[test]
    fn web_new_worker_hits_the_same_pane_cap_refusal() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut cfg = CtxConfig::default();
        cfg.dash.max_panes = 1;
        let mut seats = vec![open_seat(&rig.state, &env, &rig.repo, &cfg)];
        let seat = seats[0].short.clone();
        let mut pending = None;
        let refusal = run(
            WebCommand::NewWorker {
                seat,
                agent: Some("claude".to_string()),
                prompt: "do the work".to_string(),
            },
            &rig,
            &mut seats,
            &mut pending,
        )
        .expect_err("the cap is full");
        assert_eq!(refusal.kind, RefusalKind::PaneCap, "{}", refusal.message);
        assert_eq!(seats[0].panes.len(), 1);
        let _ = seats[0].panes[0].finish_shutdown();
    }

    #[test]
    fn web_new_seat_uses_the_keyboard_seat_path() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut seats = vec![open_seat(
            &rig.state,
            &env,
            &rig.repo,
            &CtxConfig::default(),
        )];
        let mut pending = None;
        let reply = run(
            WebCommand::NewSeat {
                repo: rig.repo.display().to_string(),
                agent: Some("  codex ".to_string()),
                task: Some(String::new()),
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert!(matches!(reply, Ok(Reply::Accepted(_))), "{reply:?}");
        // The same validation the dialog applies gives the same op the dialog queues.
        let Some(SeatOp::Open { repo, agent, task }) = pending.take() else {
            unreachable!("a seat open was queued");
        };
        let keyboard =
            new_seat_submission(&rig.repo.display().to_string(), "  codex ", "", &rig.repo);
        assert_eq!(
            keyboard,
            Ok(NewSeatEffect::Submit {
                repo,
                agent: agent.clone(),
                task: task.clone()
            })
        );
        assert_eq!((agent.as_deref(), task), (Some("codex"), None));
        // A second one while the first waits is a conflict, and a non-directory never queues.
        pending = Some(SeatOp::Quit);
        let busy = run(
            WebCommand::NewSeat {
                repo: rig.repo.display().to_string(),
                agent: None,
                task: None,
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert_eq!(busy.expect_err("pending").kind, RefusalKind::Conflict);
        pending = None;
        let missing = run(
            WebCommand::NewSeat {
                repo: rig.repo.join("nope").display().to_string(),
                agent: None,
                task: None,
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert_eq!(
            missing.expect_err("not a dir").kind,
            RefusalKind::BadRequest
        );
        assert!(pending.is_none());
        let _ = seats[0].panes[0].finish_shutdown();
    }

    #[test]
    fn pane_cap_is_detected_without_matching_message_text() {
        // The kind follows the typed flag: other wording is still the cap, and the cap's old
        // wording on an ordinary policy refusal is not.
        assert_eq!(
            spawn_refusal_kind(&SpawnRefusal::pane_cap("too many")),
            RefusalKind::PaneCap
        );
        assert_eq!(
            spawn_refusal_kind(&SpawnRefusal::policy("pane limit reached (0 live panes)")),
            RefusalKind::Policy
        );
        assert_eq!(
            spawn_refusal_kind(&SpawnRefusal::channel("channel down")),
            RefusalKind::Conflict
        );
    }

    #[test]
    fn foreign_send_mails_from_the_target_sessions_repo() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut seats = vec![open_seat(
            &rig.state,
            &env,
            &rig.repo,
            &CtxConfig::default(),
        )];
        // The target lives in another repo whose own settings cap a message at 64 bytes: that
        // repo's mail limits apply to the send, not the first seat's (4096).
        let other = rig._tmp.path().join("other-repo");
        std::fs::create_dir_all(other.join(".zirv")).expect("mkdir");
        std::fs::write(
            other.join(".zirv").join("ctx.toml"),
            "[mail]\nmax_message_bytes = 64\n",
        )
        .expect("config");
        let mut record = sessions::Record::new(
            "dddddddd-2222-4333-8444-555555555555",
            "claude",
            &other,
            Verb::Exec,
        );
        record.pid = std::process::id();
        let short = record.short.clone();
        let slug = record.repo_slug.clone();
        let _guard = SessionGuard::register(&rig.state, record);
        let mut pending = None;
        let reply = run(
            WebCommand::Send {
                short: short.clone(),
                text: "long ".repeat(40),
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert!(reply.is_ok(), "{reply:?}");
        let listed =
            crate::commands::ctx::mail::list(&rig.state, &slug, None, Some(&short)).expect("list");
        assert_eq!(listed.len(), 1);
        assert!(
            listed[0].1.body.contains("[truncated"),
            "the target repo's 64-byte cap applied: {}",
            listed[0].1.body
        );
        let _ = seats[0].panes[0].finish_shutdown();
    }

    #[test]
    fn an_intake_question_reaches_the_browser_and_the_first_answer_wins() {
        let rig = rig();
        let (mut intake, answers) = IntakeRig::clarify(9);
        // The question is published for the browser with its id.
        let open = intake.open.clone().expect("open");
        let view = intake_view(&open);
        assert_eq!((view.id, view.kind), (9, "clarify"));
        // The browser answers first: the overlay closes and the intake thread gets the text.
        let mut pending = None;
        let reply = run_with(
            WebCommand::IntakeAnswer {
                id: 9,
                answer: WebAnswer::Text("  the parser  ".to_string()),
            },
            &rig,
            &mut [],
            &mut pending,
            &mut intake,
        );
        assert!(reply.is_ok(), "{reply:?}");
        assert_eq!(
            answers.try_recv(),
            Ok(IntakeAnswer::Answer("the parser".to_string()))
        );
        assert!(matches!(intake.overlay, ui::Overlay::None));
        assert!(intake.reply.is_none());
        // The overlay answering first is the other order: the reply is already taken.
        let (mut intake, answers) = IntakeRig::clarify(10);
        let mut overlay = std::mem::replace(&mut intake.overlay, ui::Overlay::None);
        super::super::seats::drive_intake_dialog(
            &mut overlay,
            &mut intake.reply,
            crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Esc,
                crossterm::event::KeyModifiers::NONE,
            ),
        );
        assert_eq!(answers.try_recv(), Ok(IntakeAnswer::Cancel));
        let late = run_with(
            WebCommand::IntakeAnswer {
                id: 10,
                answer: WebAnswer::Text("too late".to_string()),
            },
            &rig,
            &mut [],
            &mut pending,
            &mut intake,
        );
        assert_eq!(late.expect_err("late").kind, RefusalKind::Conflict);
        assert!(
            answers.try_recv().is_err(),
            "nothing more reached the thread"
        );
    }

    #[test]
    fn a_late_intake_answer_is_a_conflict() {
        let rig = rig();
        let mut pending = None;
        let (mut intake, answers) = IntakeRig::clarify(3);
        let first = WebCommand::IntakeAnswer {
            id: 3,
            answer: WebAnswer::Skip,
        };
        assert!(run_with(first.clone(), &rig, &mut [], &mut pending, &mut intake).is_ok());
        assert_eq!(answers.try_recv(), Ok(IntakeAnswer::Skip));
        // The same answer again, an answer for another id, and one with nothing open: all conflicts.
        let again = run_with(first, &rig, &mut [], &mut pending, &mut intake);
        assert_eq!(again.expect_err("answered").kind, RefusalKind::Conflict);
        let (mut other, _rx) = IntakeRig::clarify(4);
        let wrong_id = run_with(
            WebCommand::IntakeAnswer {
                id: 3,
                answer: WebAnswer::Cancel,
            },
            &rig,
            &mut [],
            &mut pending,
            &mut other,
        );
        assert_eq!(
            wrong_id.expect_err("another question").kind,
            RefusalKind::Conflict
        );
        assert!(other.reply.is_some(), "the open question is untouched");
    }

    #[cfg(unix)]
    #[test]
    fn a_slow_foreign_stop_never_blocks_the_drain() {
        let rig = rig();
        // Ignores SIGTERM, so the stop has to wait out its grace period before it kills. It
        // writes a marker once the trap is in place.
        let marker = rig._tmp.path().join("trapped");
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "trap '' TERM; : > \"$1\"; while :; do sleep 1; done",
                "sh",
            ])
            .arg(&marker)
            .spawn()
            .expect("spawn a stubborn process");
        for _ in 0..200 {
            if marker.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(marker.exists(), "the child installed its trap");
        let (_guard, short) = foreign_session(&rig, child.id());
        let mut pending = None;
        let started = Instant::now();
        let reply = start_with(
            WebCommand::Stop { short },
            &rig,
            &mut [],
            &mut pending,
            &mut IntakeRig::none(),
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "the drain returned in {:?}",
            started.elapsed()
        );
        assert!(
            reply.try_recv().is_err(),
            "not answered yet: still stopping"
        );
        let outcome = reply
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("answered once it is over");
        let _ = child.kill();
        let _ = child.wait();
        assert!(outcome.is_ok(), "{outcome:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_foreign_stop_refuses_a_pid_that_is_not_the_registered_process() {
        let rig = rig();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn");
        // The record claims a start time long before the process ran, and the process is no zirv.
        let mut record = sessions::Record::new(
            "eeeeeeee-2222-4333-8444-555555555555",
            "claude",
            &rig.repo,
            Verb::Exec,
        );
        record.pid = child.id();
        record.start_time = Some(1);
        let short = record.short.clone();
        let _guard = SessionGuard::register(&rig.state, record);
        let mut pending = None;
        let refusal = run(WebCommand::Stop { short }, &rig, &mut [], &mut pending)
            .expect_err("not a zirv session");
        assert_eq!(refusal.kind, RefusalKind::Conflict);
        assert!(
            refusal.message.contains("not a zirv session"),
            "{}",
            refusal.message
        );
        assert!(child.try_wait().expect("wait").is_none(), "still running");
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn a_full_command_queue_is_refused() {
        let (tx, rx) = channel();
        let command = || WebCommand::Stop {
            short: "abcd1234".to_string(),
        };
        let mut waiting = Vec::new();
        for _ in 0..QUEUE_CAP {
            waiting.push(tx.submit(command()).expect("room in the queue"));
        }
        let refusal = tx.submit(command()).expect_err("the queue is full");
        assert_eq!(refusal.kind, RefusalKind::Unavailable);
        // Draining makes room again.
        assert!(rx.pending().is_some());
        assert!(tx.submit(command()).is_ok());
    }

    #[test]
    fn remote_commands_while_no_seat_is_open_are_answered_not_queued() {
        let (tx, rx) = channel();
        let (mut intake, _answers) = IntakeRig::clarify(5);
        let outcomes: Vec<_> = [
            WebCommand::Send {
                short: "abcd1234".to_string(),
                text: "late".to_string(),
            },
            WebCommand::Interrupt {
                short: "abcd1234".to_string(),
            },
            WebCommand::Approve {
                conn: 1,
                short: "abcd1234".to_string(),
                allow: true,
                digest: "stale".to_string(),
            },
        ]
        .into_iter()
        .map(|command| tx.submit_remote(command, REMOTE_PID).expect("queued"))
        .collect();
        drain_without_seats(
            &rx,
            intake.open.as_ref(),
            &mut intake.reply,
            &mut intake.overlay,
        );
        for outcome in outcomes {
            let refusal = outcome
                .try_recv()
                .expect("answered at once")
                .expect_err("refused");
            assert_eq!(refusal.kind, RefusalKind::Unavailable);
        }
        assert!(rx.pending().is_none(), "nothing stays queued");
    }

    #[test]
    fn commands_while_no_seat_is_open_are_answered_not_queued() {
        let (tx, rx) = channel();
        let (mut intake, answers) = IntakeRig::clarify(5);
        let stale = tx
            .submit(WebCommand::Send {
                short: "abcd1234".to_string(),
                text: "stale".to_string(),
            })
            .expect("queued");
        let stop = tx
            .submit(WebCommand::Stop {
                short: "abcd1234".to_string(),
            })
            .expect("queued");
        let intake_answer = tx
            .submit(WebCommand::IntakeAnswer {
                id: 5,
                answer: WebAnswer::Text("the parser".to_string()),
            })
            .expect("queued");
        drain_without_seats(
            &rx,
            intake.open.as_ref(),
            &mut intake.reply,
            &mut intake.overlay,
        );
        for outcome in [stale, stop] {
            let refusal = outcome
                .try_recv()
                .expect("answered at once")
                .expect_err("refused");
            assert_eq!(refusal.kind, RefusalKind::Unavailable);
        }
        assert!(intake_answer.try_recv().expect("answered").is_ok());
        assert_eq!(
            answers.try_recv(),
            Ok(IntakeAnswer::Answer("the parser".to_string()))
        );
        assert!(rx.pending().is_none(), "nothing is left to run late");
    }

    #[test]
    fn a_seat_with_the_web_ui_off_cannot_be_driven_from_the_page() {
        let rig = rig();
        let env = |k: &str| rig.env.get(k).cloned();
        let mut cfg = CtxConfig::default();
        cfg.dash.web = false;
        let mut seats = vec![open_seat(&rig.state, &env, &rig.repo, &cfg)];
        let key = seats[0].short.clone();
        let mut pending = None;
        let worker = run(
            WebCommand::NewWorker {
                seat: key,
                agent: None,
                prompt: "do it".to_string(),
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert_eq!(worker.expect_err("web off").kind, RefusalKind::NotFound);
        let seat = run(
            WebCommand::NewSeat {
                repo: rig.repo.display().to_string(),
                agent: None,
                task: None,
            },
            &rig,
            &mut seats,
            &mut pending,
        );
        assert_eq!(seat.expect_err("web off").kind, RefusalKind::NotFound);
        assert!(pending.is_none());
        let _ = seats[0].panes[0].finish_shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn foreign_stops_beyond_the_cap_are_refused() {
        let rig = rig();
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn");
        let (_guard, short) = foreign_session(&rig, child.id());
        let held: Vec<StopSlot> = (0..MAX_STOPS)
            .map(|_| StopSlot::take().expect("a free slot"))
            .collect();
        assert!(StopSlot::take().is_none(), "the cap is {MAX_STOPS}");
        let mut pending = None;
        let refusal = run(WebCommand::Stop { short }, &rig, &mut [], &mut pending)
            .expect_err("no slot is free");
        assert_eq!(refusal.kind, RefusalKind::Unavailable);
        assert!(
            child.try_wait().expect("wait").is_none(),
            "nothing was signalled"
        );
        drop(held);
        assert!(StopSlot::take().is_some(), "slots come back when released");
        let _ = child.kill();
        let _ = child.wait();
    }
}
