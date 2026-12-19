//! One seat of the dashboard: an orchestrator's repo, config, panes, spawn
//! channel and per-seat loop state. The dashboard process owns the terminal,
//! the approvals hub and the facts thread; everything else that used to be a
//! local of `run_dashboard_inner` and belongs to one orchestrator lives here.
use super::*;

/// How a seat's first pane comes to exist.
pub(super) enum FirstPane {
    /// Spawned here, after the interactive pacing gate and the runtime-link refusal.
    Spawn {
        native: Option<native_pane::NativeDashboardSpec>,
        force_pace: bool,
        workflow_id: Option<String>,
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
    ) -> CtxResult<Self> {
        let agent_name = first.agent_name.clone();
        let harness_label = match &cfg.chat.model {
            Some(model) => format!("{agent_name} ({model})"),
            None => agent_name.clone(),
        };
        let session_id = first.session_id.clone();
        // Treat the first dashboard pane as human-attended for launch policy (#147).
        let (native, prebuilt) = match first_pane {
            FirstPane::Spawn {
                native,
                force_pace,
                workflow_id,
            } => (native, Err((force_pace, workflow_id))),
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
        if env(super::super::adapters::PROXY_DECIDED_ENV).as_deref() == Some("1") {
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
            // Read the pacing response before the dashboard event loop begins reading stdin.
            let gate = super::super::pace::interactive_gate(state, cfg, provider, true);
            super::super::wrap::apply_interactive_gate(gate, *force_pace)?;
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
