//! One seat of the dashboard: an orchestrator's repo, config, panes, spawn
//! channel and per-seat loop state. The dashboard process owns the terminal,
//! the approvals hub and the facts thread; everything else that used to be a
//! local of `run_dashboard_inner` and belongs to one orchestrator lives here.
use super::super::chat::intake::{DialogStep, IntakeAnswer, IntakeAsk, IntakeQuestion};
use super::*;

/// How a seat's first pane comes to exist.
pub(super) enum FirstPane {
    /// Spawned here, after the interactive pacing gate and the runtime-link refusal.
    Spawn {
        native: Option<native_pane::NativeDashboardSpec>,
        force_pace: bool,
        workflow_id: Option<String>,
    },
    /// A seat opened from inside the running dashboard: the gate never polls or prints over the alternate screen.
    Later {
        /// The workflow the seat's intake started, bound to the pane's registry record.
        workflow_id: Option<String>,
        /// A proxy decision shaped this launch, so hook intake must not decide again (#753).
        proxy_decided: bool,
    },
    /// Already live (a rollover successor taken over from another terminal host).
    Adopt(Box<Pane>),
}

pub(super) struct DashSeat<'a> {
    pub(super) repo: PathBuf,
    pub(super) cfg: CtxConfig,
    pub(super) agent_name: String,
    /// The header's standing disclosure of a configured model (`chat.model` is repo-settable on the strength of it).
    pub(super) harness_label: String,
    /// The seat's registry short id: the key of its request dir and facts, stable across rollover.
    pub(super) short: String,
    pub(super) requests_dir: PathBuf,
    pub(super) panes: Vec<Pane>,
    /// One FIFO nudge queue per pane, kept the same length as `panes`.
    pub(super) nudge_queues: Vec<VecDeque<String>>,
    /// Each pane's original spawn request, for restore and retry (#354).
    pub(super) kept_requests: HashMap<String, (spawnreq::SpawnRequest, Option<String>)>,
    /// Ended rows kept visible until their unread output is acknowledged (#354).
    pub(super) retained_ended: VecDeque<EndedRow>,
    /// Walks the combined sidebar (panes plus view-only registry rows); what a nudge is aimed at.
    pub(super) selected: usize,
    /// The pane on screen and under the keyboard; only ever names a pane.
    pub(super) focused: usize,
    pub(super) sidebar_offset: usize,
    pub(super) collapsed_groups: HashSet<String>,
    pub(super) restore_candidates: Vec<roster::RosterPane>,
    /// Restore candidates skipped by the pane cap, written back to the next roster.
    pub(super) deferred_restore: Vec<roster::RosterPane>,
    pub(super) auto_rollover: super::super::rollover::LiveAutoRollover<'a>,
    pub(super) reactive_pending: bool,
    pub(super) pending_rollover: Option<(String, u64, Instant)>,
    pub(super) last_rollover_eval: Instant,
    pub(super) seat_headroom_pct: Option<SeatHeadroom>,
    pub(super) last_rollover_settlement: Option<super::super::rollover::runtime::Settlement>,
    /// Each seat's own sweep clocks: one shared clock would let the first seat's sweep starve the rest.
    pub(super) last_mail_sweep: Instant,
    /// The spawn-request intake's own (much tighter) cadence -- see `SPAWN_REQUEST_POLL`.
    pub(super) last_spawn_intake: Instant,
    pub(super) last_budget_sweep: Instant,
    pub(super) last_deadline_sweep: Instant,
}

/// What the event loop is asked to do to its seats between ticks: a seat is only ever
/// opened or switched by the dashboard's own loop, never by a spawn request.
pub(super) enum SeatOp {
    /// `Ctrl+A w` / `Ctrl+A W`: step the active seat by this many places.
    Cycle(isize),
    /// An approval's `g` named a pane that lives in another seat.
    Goto(String),
    Open {
        repo: PathBuf,
        agent: Option<String>,
        task: Option<String>,
    },
    /// A click on a seat chip: make that seat active.
    Switch(usize),
    /// `Ctrl+A q`: quit every seat, confirming first while any pane is working.
    Quit,
}

/// The seat `step` places from `active`, wrapping.
pub(super) fn cycle_seat(active: usize, count: usize, step: isize) -> usize {
    if count == 0 {
        return 0;
    }
    (active as isize + step).rem_euclid(count as isize) as usize
}

/// An instant a full `throttle` in the past, so the first tick sweeps immediately.
fn before(throttle: Duration) -> Instant {
    Instant::now()
        .checked_sub(throttle)
        .unwrap_or_else(Instant::now)
}

impl<'a> DashSeat<'a> {
    /// Creates the seat's request channel and first pane. On failure the
    /// request directory is removed again.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open(
        cfg: &CtxConfig,
        repo: &Path,
        env: EnvLookup<'a>,
        state: &StateDir,
        first: PaneSpec,
        first_pane: FirstPane,
        size: (u16, u16),
        errors: &mut ErrorLog,
        announce: &mut dyn FnMut(String),
    ) -> CtxResult<Self> {
        // Reclaim worktrees owned by dead sessions at startup without blocking dashboard launch (#319).
        let _ = super::super::worktree::gc(
            state,
            repo,
            &sessions::is_alive,
            cfg.worktree.idle_ttl_secs,
        );
        let agent_name = first.agent_name.clone();
        let harness_label = match &cfg.chat.model {
            Some(model) => format!("{agent_name} ({model})"),
            None => agent_name.clone(),
        };
        let session_id = first.session_id.clone();
        // Treat the first dashboard pane as human-attended for launch policy (#147).
        let later = matches!(first_pane, FirstPane::Later { .. });
        let proxy_decided_here = matches!(
            first_pane,
            FirstPane::Later {
                proxy_decided: true,
                ..
            }
        );
        let (native, prebuilt) = match first_pane {
            FirstPane::Spawn {
                native,
                force_pace,
                workflow_id,
            } => (native, Err((force_pace, workflow_id))),
            FirstPane::Later { workflow_id, .. } => (None, Err((false, workflow_id))),
            FirstPane::Adopt(pane) => (None, Ok(*pane)),
        };
        let prebuilt_native = prebuilt.as_ref().is_ok_and(Pane::is_native);
        let (mut turn_env, turn_env_err) = if native.is_some() || prebuilt_native {
            (Vec::new(), None)
        } else {
            build_turn_env(
                cfg,
                state,
                repo,
                &agent_name,
                &session_id,
                super::super::adapters::LaunchMode::Interactive,
            )
        };
        if let Some(e) = turn_env_err {
            push_error(errors, e);
        }
        // The seat this pane sits in, for the `zirv ctx hook pretool` guard
        // running inside it. This `turn_env` belongs to the first pane and only
        // the first pane -- `fulfill_spawn_request` and the restore path each
        // build their own from scratch -- so a worker pane never picks it up,
        // and `Pane::spawn`'s own `scrub_supervision_env` clears any copy the
        // dashboard process itself might have inherited. `first.argv` is the
        // exact launch argv `build_launch`/`extra_with_model` built (config
        // model folded in, then the operator's own trailing flags appended after
        // it), so a passthrough `--model`/`--model=` in it is preferred over
        // `cfg.chat.model` the same way `wrap.rs`'s own orchestrator arm prefers
        // its own `rest`; see `adapters::seat_model_env`.
        turn_env.extend(super::super::adapters::seat_model_env(
            first.role,
            &first.argv,
            cfg.chat.model.as_deref(),
        ));
        // Issues #328/#334: which seat role this pane runs as, for the same
        // guard -- unlike `seat_model_env`, unconditional for every role.
        turn_env.extend(super::super::adapters::seat_role_env(first.role));
        // Skip hook intake for a proxy-decided launch already handled by the chat branch (#753).
        if proxy_decided_here
            || env(super::super::adapters::PROXY_DECIDED_ENV).as_deref() == Some("1")
        {
            turn_env.push((
                super::super::adapters::PROXY_DECIDED_ENV.to_string(),
                "1".to_string(),
            ));
        }
        // Fence automatic rollover by seat generation so a superseded session cannot keep coordinating (#358).
        if first.role == prompt::PromptRole::Orchestrator {
            let generation = super::super::seat::load(state, &sessions::short_id(&session_id))
                .map(|seat| seat.generation)
                .unwrap_or(1);
            turn_env.push((
                super::super::seat::GENERATION_ENV.to_string(),
                generation.to_string(),
            ));
        }

        // Create the request channel before panes spawn; the dashboard short ID is already known.
        let short = sessions::short_id(&session_id);
        let requests_token = spawn_token();
        let requests_dir = spawnreq::request_dir_for(state, &short, &requests_token);
        if let Err(e) = super::super::state::create_private_dir_all(&requests_dir) {
            push_error(
                errors,
                format!("dashboard: could not create the spawn-request directory: {e}"),
            );
        }
        // Give the orchestrator its own request channel so workers cannot claim its identity.
        let first_pane_channel = mint_pane_channel(&requests_dir, errors);
        turn_env.push((
            spawnreq::DASH_REQUESTS_ENV.to_string(),
            first_pane_channel.display().to_string(),
        ));
        // Record the owner PID so leaked token directories cannot masquerade as live dashboards.
        if let Err(e) = super::super::state::write_private(
            &spawnreq::owner_pid_path(&requests_dir),
            &std::process::id().to_string(),
        ) {
            push_error(
                errors,
                format!(
                    "dashboard: could not write {}, so no delegated agent can join this dashboard \
                     (it will still run headless instead): {e}",
                    spawnreq::owner_pid_path(&requests_dir).display()
                ),
            );
        }
        // Remove dead sibling token directories while keeping this launch's own directory.
        sweep_stale_token_dirs(state);

        // Apply the interactive pacing gate before spawning the first orchestrator pane.
        if let Err((force_pace, _)) = &prebuilt {
            // The `SEAT_MODEL_ENV` `seat_model_env` just pushed onto `turn_env`
            // above -- this pane's own resolved model, for the same reason
            // `wrap::run_with`'s matching gate call resolves one.
            let first_pane_model = turn_env
                .iter()
                .find(|(key, _)| key == super::super::adapters::SEAT_MODEL_ENV)
                .map(|(_, value)| value.as_str());
            let provider = super::super::adapters::provider_for_agent_and_model(
                Some(&agent_name),
                first_pane_model,
            );
            if later {
                // A seat opened mid-run may not poll or print: a soft limit opens with a notice, the hard ceiling refuses.
                match super::super::pace::interactive_gate(state, cfg, provider, false) {
                    pace::InteractiveGate::Launch => {}
                    pace::InteractiveGate::Pause { message, .. } => announce(message),
                    pace::InteractiveGate::Refuse { message } => {
                        remove_request_dir(&requests_dir);
                        return Err(message.into());
                    }
                }
            } else {
                // Read the pacing response before the dashboard event loop begins reading stdin.
                let gate = super::super::pace::interactive_gate(state, cfg, provider, true);
                super::super::wrap::apply_interactive_gate(gate, *force_pace)?;
            }
        }

        // Refuse a competing dashboard PTY when the persistent runtime already owns this seat (#489).
        if prebuilt.is_err()
            && let Some(mut link) = link::RuntimeLink::connect(state, cfg.session.persistent)
        {
            let slug = super::super::state::repo_slug(repo);
            match link.seat_for(&slug, &agent_name) {
                Ok(Some(seat)) => {
                    remove_request_dir(&requests_dir);
                    return Err(format!("{} ({})", link::RUNTIME_OWNS_IT, seat.short).into());
                }
                Ok(None) => {}
                // A runtime that cannot be read is not a reason to refuse to
                // start: the dashboard owns its own terminals in that case,
                // which is the pre-runtime behaviour and a working one.
                Err(error) => push_error(errors, format!("runtime link: {error}")),
            }
        }

        // Clean up the request directory if startup fails after creating it.
        let (first_spawn, workflow_id) = match prebuilt {
            Ok(pane) => (Ok(pane), None),
            Err((_, workflow_id)) => {
                let spawned = match native {
                    Some(spec) => Pane::spawn_native(
                        cfg,
                        state,
                        env,
                        repo,
                        first.verb,
                        first.title.clone(),
                        size,
                        spec,
                    ),
                    None => Pane::spawn(
                        first,
                        state,
                        repo,
                        repo,
                        size,
                        &turn_env,
                        turn_signal_capable_for(cfg, &agent_name),
                        Duration::from_millis(cfg.dash.idle_quiet_ms),
                    ),
                };
                (spawned, workflow_id)
            }
        };
        let first_pane = match first_spawn {
            Ok(mut pane) => {
                pane.set_intake_dir(first_pane_channel);
                pane
            }
            Err(e) => {
                remove_request_dir(&requests_dir);
                return Err(e);
            }
        };
        // Dash refresh PR1: binds the proxy's already-started workflow onto this
        // fresh orchestrator pane's own just-registered record, so the dashboard
        // resolves ITS workflow step from this pane's session rather than the
        // one repo-wide `engine::load_active` pointer. Best-effort, and only
        // ever `Some` for a freshly spawned (non-native, non-prebuilt) pane --
        // `chat.rs`'s only caller that ever has a `started_workflow_id` is the
        // wrapped-launch proxy intake, which always takes this exact branch.
        if let Some(workflow_id) = &workflow_id {
            sessions::bind_workflow_id(state, first_pane.short(), workflow_id);
        }
        let panes = vec![first_pane];
        let reactive_pending = panes
            .iter()
            .find(|pane| pane.role() == prompt::PromptRole::Orchestrator)
            .and_then(|pane| super::super::seat::load(state, pane.short()))
            .and_then(|seat| seat.pending)
            .is_some_and(|pending| {
                matches!(pending.cause, super::super::seat::Cause::Reactive { .. })
            });
        Ok(Self {
            repo: repo.to_path_buf(),
            cfg: cfg.clone(),
            agent_name,
            harness_label,
            short,
            requests_dir,
            nudge_queues: vec![VecDeque::new(); panes.len()],
            panes,
            kept_requests: HashMap::new(),
            retained_ended: VecDeque::new(),
            selected: 0,
            focused: 0,
            sidebar_offset: 0,
            collapsed_groups: HashSet::new(),
            restore_candidates: Vec::new(),
            deferred_restore: Vec::new(),
            // Recheck the auto-rollover config switch on cadence because startup config is held for the session (#780).
            auto_rollover: super::super::rollover::LiveAutoRollover::new(
                repo,
                env,
                cfg.auto_orchestrator_rollover(),
            ),
            reactive_pending,
            pending_rollover: None,
            last_rollover_eval: Instant::now(),
            seat_headroom_pct: None,
            last_rollover_settlement: None,
            last_mail_sweep: before(FACTS_THROTTLE),
            last_spawn_intake: before(SPAWN_REQUEST_POLL),
            last_budget_sweep: before(FACTS_THROTTLE),
            last_deadline_sweep: before(FACTS_THROTTLE),
        })
    }

    /// Takes a fresh consumed roster for this repo; live sessions stay deferred for the next launch.
    pub(super) fn take_restore(&mut self, state: &StateDir) {
        let repo_slug = super::super::state::repo_slug(&self.repo);
        let taken_candidates: Vec<roster::RosterPane> = roster::take_roster(
            state,
            &repo_slug,
            super::super::state::now_secs(),
            self.cfg.dash.roster_max_age_secs,
        )
        .map(restorable_candidates)
        .unwrap_or_default();
        // Filter live roster sessions before offering restoration, avoiding duplicate agents.
        (self.restore_candidates, self.deferred_restore) =
            roster::partition_live(taken_candidates, &|short| {
                super::super::sessions::short_is_live(state, short)
            });
    }

    /// Snapshots live panes for the roster before any shutdown releases their records.
    pub(super) fn save_roster(&self, unoffered: &[roster::RosterPane], state: &StateDir) {
        on_quit(
            &self.panes,
            unoffered,
            &self.deferred_restore,
            &self.requests_dir,
            state,
            &self.repo,
        );
    }

    pub(super) fn shutdown(&mut self, errors: &mut ErrorLog) {
        shutdown_all(&mut self.panes, &self.cfg, errors);
    }

    /// On setup failure, finish spawned panes explicitly and release the request directory.
    pub(super) fn abort_setup(&mut self) {
        abort_setup(&mut self.panes, &self.cfg, &self.requests_dir);
    }
}

/// The dashboard ends only when no seat is open and none is still opening, so a seat's intake
/// thread is never abandoned with its result unread.
pub(super) fn dashboard_is_done(seats: &[DashSeat<'_>], pending: &[PendingSeat]) -> bool {
    seats.is_empty() && pending.is_empty()
}

/// Closes every seat that has no panes and no pending restore, writing its roster and
/// removing only its own request directory. The dashboard exits when `seats` ends up empty.
#[allow(clippy::too_many_arguments)]
pub(super) fn close_empty_seats(
    seats: &mut Vec<DashSeat<'_>>,
    active: &mut usize,
    overlay: &mut ui::Overlay,
    tree_view: &mut tree_view::TreeView,
    notices: &mut Vec<Notice>,
    state: &StateDir,
    errors: &mut ErrorLog,
) -> usize {
    let mut closed = 0;
    let mut idx = 0;
    while idx < seats.len() {
        let restore_pending = matches!(overlay, ui::Overlay::Restore(_)) && idx == *active;
        if !should_exit_empty(seats[idx].panes.len(), restore_pending) {
            idx += 1;
            continue;
        }
        let mut gone = seats.remove(idx);
        gone.save_roster(&[], state);
        gone.shutdown(errors);
        if idx < *active {
            *active -= 1;
        } else if idx == *active {
            tree_view.reset_for_seat_switch();
            if overlay_is_seat_bound(overlay) {
                *overlay = ui::Overlay::None;
                push_notice(
                    notices,
                    Instant::now(),
                    format!("closed a dialog with its seat in {}", gone.repo.display()),
                );
            }
        }
        closed += 1;
    }
    *active = (*active).min(seats.len().saturating_sub(1));
    closed
}

/// Whether an overlay acts on the active seat's panes, repo or roster, so it cannot outlive that
/// seat or follow `active` to another one.
fn overlay_is_seat_bound(overlay: &ui::Overlay) -> bool {
    !matches!(
        overlay,
        ui::Overlay::None
            | ui::Overlay::QuitConfirm(_)
            | ui::Overlay::NewSeat(_)
            | ui::Overlay::SeatIntake(_)
            | ui::Overlay::Errors(_)
            | ui::Overlay::JevErrors(_)
            | ui::Overlay::Approvals(_)
            | ui::Overlay::WebKey(..)
    )
}

/// Writes every seat's roster and shuts its panes down: `^A q` ends the whole dashboard.
pub(super) fn quit_all_seats(
    seats: &mut [DashSeat<'_>],
    active: usize,
    overlay: &ui::Overlay,
    state: &StateDir,
    errors: &mut ErrorLog,
) {
    for (idx, seat) in seats.iter_mut().enumerate() {
        let offered = if idx == active {
            unoffered_candidates(overlay, &seat.restore_candidates)
        } else {
            &[]
        };
        seat.save_roster(offered, state);
    }
    shutdown_seats(seats, SHUTDOWN_GRACE, errors);
}

/// Shuts every seat's panes down inside one shared grace window, never one window per seat.
pub(super) fn shutdown_seats(seats: &mut [DashSeat<'_>], grace: Duration, errors: &mut ErrorLog) {
    let mut groups: Vec<(&mut [Pane], &CtxConfig)> = seats
        .iter_mut()
        .map(|seat| (seat.panes.as_mut_slice(), &seat.cfg))
        .collect();
    shutdown_groups(&mut groups, grace, errors);
}

/// The header's seat chips; a seat needs you when one of its panes is blocked on the operator
/// or holds a pending approval.
pub(super) fn seat_chips(
    seats: &[DashSeat<'_>],
    active: usize,
    pending: &[PendingSeat],
    attention: &HashMap<String, super::attention::SessionStatus>,
    approvals: &HashSet<&str>,
) -> Vec<ui::SeatChip> {
    let opening = pending.iter().map(|seat| ui::SeatChip {
        label: format!("{} opening\u{2026}", repo_name(&seat.repo)),
        active: false,
        needs_you: false,
    });
    seats
        .iter()
        .enumerate()
        .map(|(idx, seat)| {
            let name = repo_name(&seat.repo);
            let needs_you = seat.panes.iter().any(|pane| {
                approvals.contains(pane.short())
                    || attention.get(pane.short()).is_some_and(|status| {
                        matches!(
                            super::attention::project(status),
                            super::attention::Projection::Blocked(_)
                        )
                    })
            });
            ui::SeatChip {
                label: format!("{name} {}", seat.harness_label),
                active: idx == active,
                needs_you,
            }
        })
        .chain(opening)
        .collect()
}

fn repo_name(repo: &Path) -> String {
    repo.file_name().map_or_else(
        || repo.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// A seat whose intake is still running on a worker thread: the intake may call a model, so it
/// never runs on the event loop. The header shows it as opening until `finish_pending_seats`
/// takes the result.
pub(super) struct PendingSeat {
    pub(super) repo: PathBuf,
    agent: Option<String>,
    result: mpsc::Receiver<(
        Result<super::super::chat::DashSeatLaunch, String>,
        Vec<String>,
    )>,
    /// Questions the intake thread needs the operator to answer; it waits on each one's reply.
    asks: mpsc::Receiver<IntakeAsk>,
}

type IntakeJob = Box<
    dyn FnOnce(
            &mut dyn FnMut(String),
            &mut dyn FnMut(IntakeQuestion) -> IntakeAnswer,
        ) -> Result<super::super::chat::DashSeatLaunch, String>
        + Send,
>;

impl PendingSeat {
    fn start(repo: PathBuf, agent: Option<String>, task: Option<String>, state: &StateDir) -> Self {
        let (job_repo, job_state, job_agent) = (repo.clone(), state.clone(), agent.clone());
        Self::start_with(
            repo,
            agent,
            Box::new(move |announce, ask| {
                let env = |key: &str| std::env::var(key).ok();
                super::super::chat::prepare_dash_seat(
                    &job_repo,
                    &env,
                    &job_state,
                    job_agent.as_deref(),
                    task.as_deref(),
                    announce,
                    ask,
                )
                .map_err(|e| e.to_string())
            }),
        )
    }

    /// Runs `job` on its own thread. Its questions arrive through `next_intake_ask`; a dashboard
    /// that stops listening (cancel, quit) makes every pending and future question a cancel.
    fn start_with(repo: PathBuf, agent: Option<String>, job: IntakeJob) -> Self {
        let (tx, result) = mpsc::channel();
        let (ask_tx, asks) = mpsc::channel();
        // A failed spawn drops the sender, which `finish_pending_seats` reports as a lost intake.
        let _ = std::thread::Builder::new()
            .name("zirv-dash-seat-intake".to_string())
            .spawn(move || {
                let mut said = Vec::new();
                let mut ask = |question: IntakeQuestion| {
                    let (reply, answer) = mpsc::channel();
                    if ask_tx.send(IntakeAsk { question, reply }).is_err() {
                        return IntakeAnswer::Cancel;
                    }
                    answer.recv().unwrap_or(IntakeAnswer::Cancel)
                };
                let launch = job(&mut |line| said.push(line), &mut ask);
                let _ = tx.send((launch, said));
            });
        Self {
            repo,
            agent,
            result,
            asks,
        }
    }
}

/// The new-seat dialog an "Edit the task" ending reopens: repo, agent and task filled in, cursor
/// in the task field. `None` for any other ending.
fn edit_task_draft(repo: &Path, agent: Option<&str>, error: &str) -> Option<ui::NewSeatDraft> {
    let task = error.strip_prefix(super::super::chat::SEAT_EDIT_TASK)?;
    Some(ui::NewSeatDraft {
        repo: repo.display().to_string(),
        agent: agent.unwrap_or_default().to_string(),
        task: task.to_string(),
        field: 2,
    })
}

/// The next question a pending seat's intake is waiting on, if any.
pub(super) fn next_intake_ask(pending: &[PendingSeat]) -> Option<IntakeAsk> {
    pending.iter().find_map(|seat| seat.asks.try_recv().ok())
}

/// Feeds one key to the open intake dialog; its answer goes back to the waiting intake thread.
pub(super) fn drive_intake_dialog(
    overlay: &mut ui::Overlay,
    reply: &mut Option<mpsc::Sender<IntakeAnswer>>,
    key: KeyEvent,
) {
    let ui::Overlay::SeatIntake(dialog) = overlay else {
        return;
    };
    let DialogStep::Done(answer) = dialog.key(key.code, key.modifiers) else {
        return;
    };
    if let Some(reply) = reply.take() {
        let _ = reply.send(answer);
    }
    *overlay = ui::Overlay::None;
}

/// How long quitting waits for intake threads that were already past their last question.
pub(super) const INTAKE_EXIT_WAIT: Duration = Duration::from_secs(3);

/// Cancels every intake still running: the open dialog is answered with a cancel and the pending
/// seats are dropped, so a question asked later is cancelled too. An intake that already finished
/// (or finishes within `wait`) has its workflow and proxy profile closed, because its seat will
/// never open. The dashboard quits through here.
pub(super) fn cancel_pending_intakes(
    pending: &mut Vec<PendingSeat>,
    reply: &mut Option<mpsc::Sender<IntakeAnswer>>,
    overlay: &mut ui::Overlay,
    state: &StateDir,
    wait: Duration,
    errors: &mut ErrorLog,
) {
    if let Some(reply) = reply.take() {
        let _ = reply.send(IntakeAnswer::Cancel);
    }
    if matches!(overlay, ui::Overlay::SeatIntake(_)) {
        *overlay = ui::Overlay::None;
    }
    // Dropping each seat's question channel makes any later question a cancel.
    let results: Vec<_> = pending.drain(..).map(|seat| seat.result).collect();
    let deadline = Instant::now() + wait;
    for result in results {
        let left = deadline.saturating_duration_since(Instant::now());
        if let Ok((Ok(launch), _)) = result.recv_timeout(left) {
            super::super::chat::abandon_dash_seat(
                launch.workflow_id.as_deref(),
                &launch.repo,
                &launch.spec.session_id,
                state,
                |text| push_error(errors, text),
            );
        }
    }
}

/// Opens every seat whose intake has finished; a failed intake becomes an error, never a seat.
#[allow(clippy::too_many_arguments)]
pub(super) fn finish_pending_seats<'a>(
    pending: &mut Vec<PendingSeat>,
    seats: &mut Vec<DashSeat<'a>>,
    active: &mut usize,
    env: EnvLookup<'a>,
    state: &StateDir,
    errors: &mut ErrorLog,
    notices: &mut Vec<Notice>,
    overlay: &mut ui::Overlay,
    tree_view: &mut tree_view::TreeView,
    facts_refresher: &FactsRefresher,
    size: (u16, u16),
    intake_open: bool,
) {
    // With no seat open nothing owns a leftover dialog, and it would hold a finished seat back
    // forever; only an intake dialog still has something to wait for.
    if seats.is_empty() && !matches!(overlay, ui::Overlay::None | ui::Overlay::SeatIntake(_)) {
        *overlay = ui::Overlay::None;
        push_notice(
            notices,
            Instant::now(),
            "closed a dialog: no seat is open".to_string(),
        );
    }
    let mut idx = 0;
    while idx < pending.len() {
        // Overlay handlers act on the active seat and carry no seat identity, so a finished seat
        // waits (unread) until no dialog is open and no intake is waiting on an answer.
        if intake_open || !matches!(overlay, ui::Overlay::None) {
            return;
        }
        let finished = match pending[idx].result.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) => {
                idx += 1;
                continue;
            }
            Err(mpsc::TryRecvError::Disconnected) => (
                Err("the intake thread ended without a result".to_string()),
                Vec::new(),
            ),
        };
        let gone = pending.remove(idx);
        let (launch, mut said) = finished;
        let opened = launch.and_then(|launch| {
            let (workflow_id, repo, session) = (
                launch.workflow_id.clone(),
                launch.repo.clone(),
                launch.spec.session_id.clone(),
            );
            DashSeat::open(
                &launch.cfg,
                &launch.repo,
                env,
                state,
                launch.spec,
                FirstPane::Later {
                    workflow_id: launch.workflow_id,
                    proxy_decided: launch.proxy_decided,
                },
                size,
                errors,
                &mut |line| said.push(line),
            )
            .map_err(|e| {
                super::super::chat::abandon_dash_seat(
                    workflow_id.as_deref(),
                    &repo,
                    &session,
                    state,
                    |text| said.push(text),
                );
                e.to_string()
            })
        });
        for line in said {
            push_notice(notices, Instant::now(), line);
        }
        match opened {
            Ok(mut seat) => {
                seat.take_restore(state);
                if !seat.restore_candidates.is_empty() {
                    *overlay = ui::Overlay::Restore(build_restore_view(&seat.restore_candidates));
                }
                seats.push(seat);
                *active = seats.len() - 1;
                tree_view.reset_for_seat_switch();
                facts_refresher.publish_owners(seats.iter().map(OwnerInputs::of).collect());
            }
            Err(e) => {
                let draft = edit_task_draft(&gone.repo, gone.agent.as_deref(), &e)
                    .filter(|_| matches!(overlay, ui::Overlay::None));
                if let Some(draft) = draft {
                    *overlay = ui::Overlay::NewSeat(draft);
                } else if e.starts_with(super::super::chat::SEAT_CANCELLED) {
                    push_notice(
                        notices,
                        Instant::now(),
                        format!("new seat in {}: {e}", gone.repo.display()),
                    );
                } else {
                    push_error(errors, format!("new seat in {}: {e}", gone.repo.display()));
                }
            }
        }
    }
}

/// Two paths name one repo when they are equal or resolve to the same directory.
fn same_repo(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (a.canonicalize(), b.canonicalize()),
            (Ok(a), Ok(b)) if a == b
        )
}

/// Applies a seat operation queued by the input handler. Failures are reported as notices and
/// errors; nothing here ever touches the terminal.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_seat_op<'a>(
    op: SeatOp,
    seats: &mut Vec<DashSeat<'a>>,
    active: &mut usize,
    state: &StateDir,
    notices: &mut Vec<Notice>,
    tree_view: &mut tree_view::TreeView,
    pending: &mut Vec<PendingSeat>,
) -> Option<String> {
    match op {
        SeatOp::Cycle(step) => {
            let next = cycle_seat(*active, seats.len(), step);
            if next != *active {
                *active = next;
                tree_view.reset_for_seat_switch();
            }
            None
        }
        SeatOp::Switch(index) => {
            if index < seats.len() && index != *active {
                *active = index;
                tree_view.reset_for_seat_switch();
            }
            None
        }
        SeatOp::Goto(short) => {
            let found = seats
                .iter()
                .position(|seat| seat.panes.iter().any(|pane| pane.short() == short));
            if let Some(idx) = found {
                *active = idx;
                tree_view.reset_for_seat_switch();
            }
            found.map(|_| short)
        }
        SeatOp::Open { repo, agent, task } => {
            if let Some(idx) = seats.iter().position(|seat| same_repo(&seat.repo, &repo)) {
                push_notice(
                    notices,
                    Instant::now(),
                    format!(
                        "{} is already open as a seat; switched to it",
                        repo.display()
                    ),
                );
                if idx != *active {
                    *active = idx;
                    tree_view.reset_for_seat_switch();
                }
                return None;
            }
            if pending.iter().any(|seat| same_repo(&seat.repo, &repo)) {
                push_notice(
                    notices,
                    Instant::now(),
                    format!("a seat in {} is already opening", repo.display()),
                );
                return None;
            }
            push_notice(
                notices,
                Instant::now(),
                format!("opening a seat in {}\u{2026}", repo.display()),
            );
            pending.push(PendingSeat::start(repo, agent, task, state));
            None
        }
        SeatOp::Quit => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::pane::tests::long_lived_argv;
    use super::super::tests::spawn_request;
    use super::*;
    use crate::commands::ctx::chat::intake::IntakeDialog;

    const SEAT_A: &str = "aaaaaaaa-1111-4222-8333-444444444444";
    const SEAT_B: &str = "bbbbbbbb-1111-4222-8333-444444444444";

    fn open_seat<'a>(
        state: &StateDir,
        env: EnvLookup<'a>,
        repo: &Path,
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
            &CtxConfig::default(),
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

    fn close(
        seats: &mut Vec<DashSeat<'_>>,
        active: &mut usize,
        overlay: &mut ui::Overlay,
        state: &StateDir,
        errors: &mut ErrorLog,
    ) -> usize {
        close_empty_seats(
            seats,
            active,
            overlay,
            &mut tree_view::TreeView::default(),
            &mut Vec::new(),
            state,
            errors,
        )
    }

    fn git_repo(path: &Path) {
        std::fs::create_dir_all(path).expect("mkdir");
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(["-c", "user.email=t@example.com", "-c", "user.name=t"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .current_dir(path)
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init", "-q"]);
        std::fs::write(path.join("README.md"), "hello\n").expect("write");
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "base"]);
    }

    fn start_workflow(state: &StateDir, repo: &Path) -> String {
        use crate::commands::ctx::proxy::launch::{WorkflowStart, start_named_workflow};
        use crate::commands::workflow::classify::{Complexity, RiskBand};
        let started = start_named_workflow(
            Some("bugfix".to_string()),
            Some((Complexity::Trivial, RiskBand::Low)),
            state.root(),
            repo,
            "fix a database retry bug",
            None,
        )
        .expect("starts");
        let WorkflowStart::Started { id } = started else {
            panic!("expected a started workflow: {started:?}");
        };
        id
    }

    fn workflow_status(
        state: &StateDir,
        repo: &Path,
        id: &str,
    ) -> crate::commands::workflow::engine::WorkflowStatus {
        crate::commands::workflow::engine::load(state, repo, id)
            .expect("on disk")
            .status
    }

    fn launch_for(
        repo: &Path,
        session_id: &str,
        workflow_id: Option<String>,
        argv: Vec<String>,
    ) -> super::super::super::chat::DashSeatLaunch {
        super::super::super::chat::DashSeatLaunch {
            cfg: CtxConfig::default(),
            repo: repo.to_path_buf(),
            spec: PaneSpec {
                agent_name: "test-agent".to_string(),
                argv,
                role: prompt::PromptRole::Orchestrator,
                verb: sessions::Verb::Dash,
                session_id: session_id.to_string(),
                title: "orch".to_string(),
            },
            workflow_id,
            proxy_decided: true,
        }
    }

    /// A pending seat whose job has already finished with `result`.
    fn finished_seat(
        repo: &Path,
        result: Result<super::super::super::chat::DashSeatLaunch, String>,
    ) -> PendingSeat {
        let (done_tx, done) = mpsc::channel();
        let seat = PendingSeat::start_with(
            repo.to_path_buf(),
            None,
            Box::new(move |_, _| {
                let _ = done_tx.send(());
                result
            }),
        );
        done.recv_timeout(Duration::from_secs(10))
            .expect("the job ran");
        std::thread::sleep(Duration::from_millis(100));
        seat
    }

    #[allow(clippy::too_many_arguments)]
    fn finish<'a>(
        pending: &mut Vec<PendingSeat>,
        seats: &mut Vec<DashSeat<'a>>,
        active: &mut usize,
        env: EnvLookup<'a>,
        state: &StateDir,
        overlay: &mut ui::Overlay,
        intake_open: bool,
    ) -> (ErrorLog, Vec<Notice>) {
        let (mut errors, mut notices) = (ErrorLog::default(), Vec::new());
        finish_pending_seats(
            pending,
            seats,
            active,
            env,
            state,
            &mut errors,
            &mut notices,
            overlay,
            &mut tree_view::TreeView::default(),
            &FactsRefresher::spawn(state, Vec::new(), &CtxConfig::default()),
            (80, 24),
            intake_open,
        );
        (errors, notices)
    }

    #[test]
    fn a_seat_with_web_off_is_not_listed_or_streamed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut seats = vec![
            open_seat(&state, &env, &repo_a, SEAT_A),
            open_seat(&state, &env, &repo_b, SEAT_B),
        ];
        seats[1].cfg.dash.web = false;
        let facts = super::super::facts_cache::FactsCache::new(Instant::now());
        let input = super::super::web::glue::overview_input(&seats, 0, &facts, None, 0);
        let keys: Vec<&str> = input.seats.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![seats[0].short.as_str()],
            "the web-off seat is not listed"
        );
        let own = input.own_shorts();
        assert!(
            seats[1].panes.iter().all(|p| !own.contains(p.short())),
            "and none of its panes is a streamable own pane"
        );
    }

    #[test]
    fn a_finished_seat_never_replaces_an_open_intake_dialog() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let question = IntakeQuestion::Clarify {
            question: "Which part?".to_string(),
        };
        let dialog = ui::Overlay::SeatIntake(IntakeDialog::new(&question));
        let mut overlay = dialog.clone();
        let mut pending = vec![finished_seat(&repo_b, Err("boom".to_string()))];
        let mut seats = vec![open_seat(&state, &env, &repo_a, SEAT_A)];
        let mut active = 0;

        let (errors, _) = finish(
            &mut pending,
            &mut seats,
            &mut active,
            &env,
            &state,
            &mut overlay,
            true,
        );

        assert_eq!(overlay, dialog, "the open dialog is untouched");
        assert_eq!(pending.len(), 1, "the finished seat waits unread");
        assert!(errors.entries.is_empty());
        // The dialog answered and closed: now the result is processed.
        overlay = ui::Overlay::None;
        let (errors, _) = finish(
            &mut pending,
            &mut seats,
            &mut active,
            &env,
            &state,
            &mut overlay,
            false,
        );
        assert!(pending.is_empty());
        assert!(
            !errors.entries.is_empty(),
            "the failed seat is reported once it is read"
        );
        seats[0].shutdown(&mut ErrorLog::default());
    }

    #[test]
    fn a_finished_seat_opens_even_if_an_overlay_was_left_open_when_the_last_seat_closed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (_, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let launch = launch_for(&repo_b, SEAT_B, None, long_lived_argv());
        let mut pending = vec![finished_seat(&repo_b, Ok(launch))];
        let (mut seats, mut active) = (Vec::new(), 0);
        let mut overlay = ui::Overlay::Errors(ui::ErrorsView::default());

        let (_, notices) = finish(
            &mut pending,
            &mut seats,
            &mut active,
            &env,
            &state,
            &mut overlay,
            false,
        );

        assert_eq!(seats.len(), 1, "the finished seat opened");
        assert!(
            notices.iter().any(|n| n.text.contains("no seat is open")),
            "and the operator was told the dialog went"
        );
        seats[0].shutdown(&mut ErrorLog::default());
    }

    #[test]
    fn a_finished_seat_waits_until_no_overlay_is_open_before_switching() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let launch = launch_for(&repo_b, SEAT_B, None, long_lived_argv());
        let mut pending = vec![finished_seat(&repo_b, Ok(launch))];
        let mut seats = vec![open_seat(&state, &env, &repo_a, SEAT_A)];
        let mut active = 0;
        let mut overlay = ui::Overlay::Spawn(ui::SpawnDraft::default());

        finish(
            &mut pending,
            &mut seats,
            &mut active,
            &env,
            &state,
            &mut overlay,
            false,
        );
        assert_eq!(
            (seats.len(), active),
            (1, 0),
            "a spawn dialog stays on its own seat"
        );
        assert!(matches!(overlay, ui::Overlay::Spawn(_)));

        overlay = ui::Overlay::None;
        finish(
            &mut pending,
            &mut seats,
            &mut active,
            &env,
            &state,
            &mut overlay,
            false,
        );
        assert_eq!(
            (seats.len(), active),
            (2, 1),
            "now the new seat opens and is shown"
        );
        for seat in seats.iter_mut() {
            seat.shutdown(&mut ErrorLog::default());
        }
    }

    #[test]
    fn closing_the_active_seat_closes_its_seat_bound_overlay() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut errors = ErrorLog::default();
        let mut first = open_seat(&state, &env, &repo_a, SEAT_A);
        first.shutdown(&mut errors);
        first.panes.clear();
        first.nudge_queues.clear();
        let mut seats = vec![first, open_seat(&state, &env, &repo_b, SEAT_B)];
        let mut active = 0;
        let mut overlay = ui::Overlay::Spawn(ui::SpawnDraft::default());
        let mut notices = Vec::new();

        close_empty_seats(
            &mut seats,
            &mut active,
            &mut overlay,
            &mut tree_view::TreeView::default(),
            &mut notices,
            &state,
            &mut errors,
        );

        assert_eq!(
            overlay,
            ui::Overlay::None,
            "the dialog of the closed seat is gone"
        );
        assert_eq!(notices.len(), 1, "and says so");
        assert_eq!(seats.len(), 1);

        // A seat-independent overlay survives its neighbour closing.
        let mut second = open_seat(&state, &env, &repo_a, SEAT_A);
        second.shutdown(&mut errors);
        second.panes.clear();
        second.nudge_queues.clear();
        seats.insert(0, second);
        active = 0;
        let mut quit = ui::Overlay::QuitConfirm(vec!["x".into()]);
        close(&mut seats, &mut active, &mut quit, &state, &mut errors);
        assert!(matches!(quit, ui::Overlay::QuitConfirm(_)));
        seats[0].shutdown(&mut errors);
    }

    #[test]
    fn a_seat_that_fails_to_open_after_intake_closes_its_workflow() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let repo = tmp.path().join("repo-a");
        git_repo(&repo);
        let env = |_: &str| None::<String>;
        let id = start_workflow(&state, &repo);
        let launch = launch_for(
            &repo,
            SEAT_A,
            Some(id.clone()),
            vec!["/nonexistent/zirv-test-binary".to_string()],
        );
        let mut pending = vec![finished_seat(&repo, Ok(launch))];
        let (mut seats, mut active) = (Vec::new(), 0);
        let mut overlay = ui::Overlay::None;

        finish(
            &mut pending,
            &mut seats,
            &mut active,
            &env,
            &state,
            &mut overlay,
            false,
        );

        assert!(seats.is_empty(), "the seat never opened");
        assert_eq!(
            workflow_status(&state, &repo, &id),
            crate::commands::workflow::engine::WorkflowStatus::Closed,
            "the workflow its intake started was closed"
        );
    }

    #[test]
    fn exiting_with_a_seat_past_its_last_question_leaves_no_workflow_open() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let repo = tmp.path().join("repo-a");
        git_repo(&repo);
        let job_state = state.clone();
        let job_repo = repo.clone();
        let (started_tx, started) = mpsc::channel();
        let mut pending = vec![PendingSeat::start_with(
            repo.clone(),
            None,
            Box::new(move |_, _| {
                std::thread::sleep(Duration::from_millis(200));
                let id = start_workflow(&job_state, &job_repo);
                let _ = started_tx.send(id.clone());
                Ok(launch_for(&job_repo, SEAT_A, Some(id), long_lived_argv()))
            }),
        )];

        cancel_pending_intakes(
            &mut pending,
            &mut None,
            &mut ui::Overlay::None,
            &state,
            Duration::from_secs(20),
            &mut ErrorLog::default(),
        );

        let id = started
            .recv_timeout(Duration::from_secs(10))
            .expect("a workflow was started");
        assert_eq!(
            workflow_status(&state, &repo, &id),
            crate::commands::workflow::engine::WorkflowStatus::Closed
        );
    }

    #[test]
    fn opening_an_already_open_repo_switches_to_its_seat() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut seats = vec![
            open_seat(&state, &env, &repo_a, SEAT_A),
            open_seat(&state, &env, &repo_b, SEAT_B),
        ];
        let mut active = 0;
        let (mut notices, mut pending) = (Vec::new(), Vec::new());

        // The same directory spelled another way still counts.
        let alias = repo_b.join(".");
        apply_seat_op(
            SeatOp::Open {
                repo: alias,
                agent: None,
                task: None,
            },
            &mut seats,
            &mut active,
            &state,
            &mut notices,
            &mut tree_view::TreeView::default(),
            &mut pending,
        );

        assert_eq!(active, 1, "the existing seat is shown");
        assert!(pending.is_empty(), "no second seat is started");
        assert!(notices.iter().any(|n| n.text.contains("already open")));
        for seat in seats.iter_mut() {
            seat.shutdown(&mut ErrorLog::default());
        }
    }

    fn two_repos(tmp: &Path) -> (PathBuf, PathBuf) {
        let (a, b) = (tmp.join("repo-a"), tmp.join("repo-b"));
        std::fs::create_dir_all(&a).expect("mkdir a");
        std::fs::create_dir_all(&b).expect("mkdir b");
        (a, b)
    }

    fn live_request_dirs(state: &StateDir) -> usize {
        std::fs::read_dir(state.dash()).map_or(0, |entries| entries.flatten().count())
    }

    #[test]
    fn opening_two_seats_creates_two_live_request_dirs_owned_by_this_pid() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut errors = ErrorLog::default();
        let mut first = open_seat(&state, &env, &repo_a, SEAT_A);
        let mut second = open_seat(&state, &env, &repo_b, SEAT_B);

        assert_ne!(first.requests_dir, second.requests_dir);
        for seat in [&first, &second] {
            assert!(seat.requests_dir.is_dir(), "{:?}", seat.requests_dir);
            let owner = std::fs::read_to_string(spawnreq::owner_pid_path(&seat.requests_dir))
                .expect("owner pid file");
            assert_eq!(owner.trim(), std::process::id().to_string());
        }
        assert_eq!(live_request_dirs(&state), 2);

        first.shutdown(&mut errors);
        second.shutdown(&mut errors);
    }

    #[test]
    fn a_seats_intake_refuses_a_request_for_another_seats_repo() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut errors = ErrorLog::default();
        let mut seat = open_seat(&state, &env, &repo_a, SEAT_A);
        let mut other = open_seat(&state, &env, &repo_b, SEAT_B);

        let path = spawnreq::write_request(&seat.requests_dir, &spawn_request("do it", &repo_b))
            .expect("write");
        let stem = spawnreq::request_stem(&path).expect("stem");
        let before = seat.panes.len();
        handle_spawn_requests(
            &seat.requests_dir,
            &mut seat.panes,
            &mut seat.nudge_queues,
            &seat.cfg,
            &state,
            &seat.repo,
            (80, 24),
            &mut errors,
            &mut Vec::new(),
            &mut seat.kept_requests,
        );

        let ack = spawnreq::wait_for_ack(&seat.requests_dir, &stem, Duration::from_millis(50))
            .expect("the refusal is acked");
        assert!(!ack.ok);
        assert_eq!(
            seat.panes.len(),
            before,
            "nothing was spawned in either seat"
        );
        assert_eq!(other.panes.len(), 1);

        seat.shutdown(&mut errors);
        other.shutdown(&mut errors);
    }

    #[test]
    fn the_file_drop_channel_never_opens_a_seat() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut errors = ErrorLog::default();
        let mut seat = open_seat(&state, &env, &repo_a, SEAT_A);

        // A dropped file can name any role and any repo; neither yields an orchestrator or a seat.
        let mut request = spawn_request("be an orchestrator elsewhere", &repo_b);
        for spelling in ["orchestrator", "Orchestrator", "seat"] {
            request.role = Some(spelling.to_string());
            assert_eq!(
                spawnreq::role_of(&request),
                prompt::PromptRole::Worker,
                "{spelling}"
            );
        }
        assert!(
            depth_refusal(
                prompt::PromptRole::SubOrchestrator,
                prompt::PromptRole::Orchestrator
            )
            .is_some()
        );
        let path = spawnreq::write_request(&seat.requests_dir, &request).expect("write");
        let stem = spawnreq::request_stem(&path).expect("stem");
        handle_spawn_requests(
            &seat.requests_dir,
            &mut seat.panes,
            &mut seat.nudge_queues,
            &seat.cfg,
            &state,
            &seat.repo,
            (80, 24),
            &mut errors,
            &mut Vec::new(),
            &mut seat.kept_requests,
        );

        let ack = spawnreq::wait_for_ack(&seat.requests_dir, &stem, Duration::from_millis(50))
            .expect("the refusal is acked");
        assert!(!ack.ok, "{:?}", ack.reason);
        assert_eq!(seat.panes.len(), 1, "no pane was added");
        assert_eq!(
            live_request_dirs(&state),
            1,
            "and no second seat's channel appeared"
        );

        seat.shutdown(&mut errors);
    }

    fn restore_pane(short: &str, session_id: &str) -> roster::RosterPane {
        roster::RosterPane {
            agent: "test-agent".to_string(),
            session_id: session_id.to_string(),
            role: "worker".to_string(),
            short: short.to_string(),
            title: "wrk".to_string(),
            ..roster::RosterPane::default()
        }
    }

    #[test]
    fn closing_a_seats_last_pane_writes_its_roster_and_removes_only_its_request_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut errors = ErrorLog::default();
        let mut gone = open_seat(&state, &env, &repo_a, SEAT_A);
        let mut kept = open_seat(&state, &env, &repo_b, SEAT_B);
        let gone_dir = gone.requests_dir.clone();
        let kept_dir = kept.requests_dir.clone();
        gone.shutdown(&mut errors);
        gone.panes.clear();
        gone.nudge_queues.clear();
        let owed = restore_pane("cccc3333", "33333333-2222-4333-8444-555555555555");
        gone.deferred_restore = vec![owed.clone()];
        let mut seats = vec![gone, kept];
        let mut active = 0;

        let closed = close(
            &mut seats,
            &mut active,
            &mut ui::Overlay::None,
            &state,
            &mut errors,
        );

        assert_eq!(closed, 1);
        assert_eq!(seats.len(), 1);
        assert!(!gone_dir.parent().expect("token dir").exists());
        assert!(kept_dir.is_dir(), "the other seat's channel is untouched");
        let slug = super::super::super::state::repo_slug(&repo_a);
        let written = roster::take_roster(
            &state,
            &slug,
            super::super::super::state::now_secs(),
            999_999,
        )
        .expect("the closed seat wrote its roster");
        assert_eq!(written.panes, vec![owed]);

        kept = seats.remove(0);
        kept.shutdown(&mut errors);
    }

    #[test]
    fn the_dashboard_exits_only_when_every_seat_is_empty() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut errors = ErrorLog::default();
        let mut first = open_seat(&state, &env, &repo_a, SEAT_A);
        let mut second = open_seat(&state, &env, &repo_b, SEAT_B);
        first.shutdown(&mut errors);
        first.panes.clear();
        first.nudge_queues.clear();
        let mut seats = vec![first, second];
        let mut active = 1;

        close(
            &mut seats,
            &mut active,
            &mut ui::Overlay::None,
            &state,
            &mut errors,
        );
        assert_eq!(seats.len(), 1, "one empty seat does not end the dashboard");
        assert_eq!(active, 0, "and the active index follows the surviving seat");

        // A seat holding a pending restore dialog is not empty either.
        second = seats.remove(0);
        second.shutdown(&mut errors);
        second.panes.clear();
        second.nudge_queues.clear();
        let mut seats = vec![second];
        let mut active = 0;
        let mut restoring = ui::Overlay::Restore(build_restore_view(&[]));
        close(&mut seats, &mut active, &mut restoring, &state, &mut errors);
        assert_eq!(seats.len(), 1, "a pending restore keeps the last seat open");
        close(
            &mut seats,
            &mut active,
            &mut ui::Overlay::None,
            &state,
            &mut errors,
        );
        assert!(seats.is_empty(), "the last empty seat ends the dashboard");
    }

    #[test]
    fn a_pending_seat_shows_an_opening_chip_until_its_intake_finishes() {
        let (_tx, result) = mpsc::channel();
        let (_ask_tx, asks) = mpsc::channel();
        let pending = [PendingSeat {
            repo: PathBuf::from("/work/billing"),
            agent: None,
            result,
            asks,
        }];
        let chips = seat_chips(&[], 0, &pending, &HashMap::new(), &HashSet::new());
        assert_eq!(chips.len(), 1);
        assert!(
            chips[0].label.starts_with("billing opening"),
            "{:?}",
            chips[0]
        );
        assert!(!chips[0].active && !chips[0].needs_you);
        assert!(
            matches!(pending[0].result.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "polling an unfinished intake never blocks"
        );
    }

    /// A pending seat whose intake asks one clarifying question and reports the answer it got.
    fn asking_seat(answers: mpsc::Sender<IntakeAnswer>) -> PendingSeat {
        PendingSeat::start_with(
            PathBuf::from("/work/billing"),
            None,
            Box::new(move |_, ask| {
                let answer = ask(IntakeQuestion::Clarify {
                    question: "Which part should change?".to_string(),
                });
                let _ = answers.send(answer);
                Err("cancelled".to_string())
            }),
        )
    }

    fn wait_for_ask(pending: &[PendingSeat]) -> IntakeAsk {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(ask) = next_intake_ask(pending) {
                return ask;
            }
            assert!(Instant::now() < deadline, "the intake never asked");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn an_edit_the_task_ending_prefills_the_new_seat_dialog_with_the_cursor_in_the_task() {
        let ending = format!("{}fix it", crate::commands::ctx::chat::SEAT_EDIT_TASK);
        let draft =
            edit_task_draft(Path::new("/work/billing"), Some("codex"), &ending).expect("a draft");
        assert_eq!(
            draft,
            ui::NewSeatDraft {
                repo: "/work/billing".into(),
                agent: "codex".into(),
                task: "fix it".into(),
                field: 2,
            }
        );
        assert_eq!(edit_task_draft(Path::new("/x"), None, "cancelled"), None);
    }

    #[test]
    fn the_dashboard_stays_open_while_a_seat_is_opening() {
        let (answers, _unread) = mpsc::channel();
        let mut pending = vec![asking_seat(answers)];
        assert!(
            !dashboard_is_done(&[], &pending),
            "no seat is open but one is still opening"
        );
        pending.clear();
        assert!(
            dashboard_is_done(&[], &pending),
            "nothing open, nothing opening"
        );
    }

    #[test]
    fn a_pending_seats_dialog_answer_reaches_its_intake_thread() {
        let (answers, answered) = mpsc::channel();
        let pending = vec![asking_seat(answers)];
        let ask = wait_for_ask(&pending);
        let mut overlay = ui::Overlay::SeatIntake(IntakeDialog::new(&ask.question));
        let mut reply = Some(ask.reply);
        for code in [KeyCode::Char('x'), KeyCode::Enter] {
            drive_intake_dialog(
                &mut overlay,
                &mut reply,
                KeyEvent::new(code, KeyModifiers::NONE),
            );
        }
        assert_eq!(overlay, ui::Overlay::None);
        assert_eq!(
            answered.recv_timeout(Duration::from_secs(10)),
            Ok(IntakeAnswer::Answer("x".to_string()))
        );
    }

    #[test]
    fn quitting_with_an_intake_dialog_open_cancels_the_pending_seat() {
        let (answers, answered) = mpsc::channel();
        let mut pending = vec![asking_seat(answers)];
        let ask = wait_for_ask(&pending);
        let mut overlay = ui::Overlay::SeatIntake(IntakeDialog::new(&ask.question));
        let mut reply = Some(ask.reply);

        cancel_pending_intakes(
            &mut pending,
            &mut reply,
            &mut overlay,
            &StateDir::from_root(std::env::temp_dir().join("zirv-seat-cancel-test")),
            Duration::from_secs(1),
            &mut ErrorLog::default(),
        );

        assert_eq!(overlay, ui::Overlay::None);
        assert!(pending.is_empty() && reply.is_none());
        assert_eq!(
            answered.recv_timeout(Duration::from_secs(10)),
            Ok(IntakeAnswer::Cancel),
            "the waiting intake thread reads the quit as a cancel"
        );
    }

    #[test]
    fn quitting_several_seats_waits_one_grace_window() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let (repo_a, repo_b) = two_repos(tmp.path());
        let env = |_: &str| None::<String>;
        let mut errors = ErrorLog::default();
        let mut seats = vec![
            open_seat(&state, &env, &repo_a, SEAT_A),
            open_seat(&state, &env, &repo_b, SEAT_B),
        ];
        // The test harness never answers a quit request, so each pane lasts the whole window.
        let grace = Duration::from_millis(1500);
        let started = Instant::now();
        shutdown_seats(&mut seats, grace, &mut errors);
        let elapsed = started.elapsed();
        assert!(elapsed >= grace, "the window was waited out: {elapsed:?}");
        // A serial wait would take two windows (3s); the bound leaves half a window of slack
        // over the one shared window, far more than the force-and-reap overhead.
        assert!(
            elapsed < grace * 3 / 2,
            "two seats must share one window, not wait one each: {elapsed:?}"
        );
        for seat in seats.iter_mut() {
            assert!(seat.panes.iter_mut().all(|pane| pane.try_exited()));
        }
    }

    #[test]
    fn cycle_seat_wraps_in_both_directions() {
        assert_eq!(cycle_seat(0, 3, 1), 1);
        assert_eq!(cycle_seat(2, 3, 1), 0);
        assert_eq!(cycle_seat(0, 3, -1), 2);
        assert_eq!(cycle_seat(0, 0, 1), 0);
    }
}
