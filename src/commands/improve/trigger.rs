//! The Stop-hook trigger and the session-start notice for `zirv improve`. The hook only decides
//! and spawns; analysis and models run in the detached `zirv improve run --auto`.

use std::path::Path;

use super::papercut;
use super::store::{LedgerKind, NoticeState, Status, Store};
use crate::commands::ctx::config::{CtxConfig, ImproveAutoRun, ImproveConfig};
use crate::commands::ctx::log;
use crate::commands::ctx::state::StateDir;

/// The decision-log action queued when the unattended run could not be started.
pub const RECOMMEND_ACTION: &str = "improve-recommended";

/// A run stamped at spawn time counts as in flight for at least this long, whatever the cooldown.
const IN_FLIGHT_SECS: u64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    NotDue,
    Spawned,
    /// The spawn failed; a recommendation went to the decision log instead.
    Recommended,
}

/// Cadence only: sessions or papercuts since the last run, once the cooldown has passed.
pub fn is_due(
    cfg: &ImproveConfig,
    last_run_ts: u64,
    sessions_since: u64,
    papercuts_since: u64,
    now: u64,
) -> bool {
    if cfg.auto_run == ImproveAutoRun::Off {
        return false;
    }
    let quiet = cfg.auto_run_cooldown_secs.max(IN_FLIGHT_SECS);
    if now.saturating_sub(last_run_ts) < quiet {
        return false;
    }
    sessions_since >= cfg.auto_run_every_sessions as u64
        || papercuts_since >= cfg.papercut_threshold as u64
}

/// Starts `zirv improve run --auto` detached from the hook, in `repo`.
pub fn spawn_detached(repo: &Path, cfg: &ImproveConfig) -> std::io::Result<()> {
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.args(["improve", "run", "--auto"]);
    if cfg.auto_run != ImproveAutoRun::Model {
        command.arg("--no-model");
    }
    command
        .current_dir(repo)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    crate::commands::workflow::engine::cli::detach(&mut command);
    command.spawn().map(drop)
}

/// Called from the Stop hook once per turn. Never fails the hook: every error is swallowed.
/// `spawn` is injected so tests never start a real zirv.
pub fn on_stop(
    state: &StateDir,
    repo: &Path,
    session: &str,
    cfg: &CtxConfig,
    now: u64,
    spawn: &dyn Fn() -> std::io::Result<()>,
) -> Trigger {
    if cfg.improve.auto_run == ImproveAutoRun::Off {
        return Trigger::NotDue;
    }
    let store = Store::open(state, repo);
    // A contended lock means another hook is deciding right now.
    let Ok(_lock) = store.try_lock() else {
        return Trigger::NotDue;
    };
    let Ok(sessions) = store.note_session(session) else {
        return Trigger::NotDue;
    };
    let mut run = store.load_state();
    let papercuts = papercut::load(&store).len() as u64;
    if !is_due(
        &cfg.improve,
        run.last_run_ts,
        sessions.saturating_sub(run.sessions_seen_at_last_run),
        papercuts.saturating_sub(run.papercuts_at_last_run),
        now,
    ) {
        return Trigger::NotDue;
    }
    // Stamped before the spawn: it is the cooldown and the in-flight marker in one.
    run.last_run_ts = now;
    if store.save_state(&run).is_err() {
        return Trigger::NotDue;
    }
    if spawn().is_ok() {
        return Trigger::Spawned;
    }
    let _ = log::append(
        state,
        &log::Decision {
            ts: now,
            session,
            verb: "hook",
            verdict: "ok",
            score: 0,
            action: RECOMMEND_ACTION,
            detail: "could not start the unattended run; run `zirv improve`",
            observed_at: None,
        },
    );
    Trigger::Recommended
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The one-line session-start notice, or `None` when nothing is new since the last one.
/// Read-mostly: it writes only when it reports.
pub fn session_notice(state: &StateDir, repo: &Path) -> Option<String> {
    let store = Store::open(state, repo);
    let ledger = store.read_ledger();
    let latest = ledger.last()?.seq;
    let notice = store.load_notice();
    if latest <= notice.ledger_seq {
        return None;
    }
    let _lock = store.try_lock().ok()?;
    // Another session may have reported while this one waited for the lock.
    let notice = store.load_notice();
    let proposals = store.list_proposals();
    let is_open = |id: &str| {
        proposals
            .iter()
            .any(|p| p.id == id && p.status == Status::Open)
    };
    let new = ledger.iter().filter(|event| event.seq > notice.ledger_seq);
    let (mut new_open, mut new_auto) = (false, 0);
    for event in new {
        match event.event {
            LedgerKind::Proposed if is_open(&event.proposal_id) => new_open = true,
            LedgerKind::AutoApplied => new_auto += 1,
            _ => {}
        }
    }
    if !new_open && new_auto == 0 {
        return None;
    }
    store
        .save_notice(&NoticeState { ledger_seq: latest })
        .ok()?;
    let open = proposals
        .iter()
        .filter(|p| p.status == Status::Open)
        .count();
    let mut parts = Vec::new();
    if open > 0 {
        parts.push(format!(
            "{} await review",
            plural(open, "proposal", "proposals")
        ));
    }
    if new_auto > 0 {
        parts.push(format!(
            "{} auto-applied",
            plural(new_auto, "private improvement", "private improvements")
        ));
    }
    Some(format!(
        "zirv improve: {} -- `zirv improve list`",
        parts.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::improve::store::{
        ABSENT_HASH, After, Before, Proposal, RunState, Scope, Source, Surface, Target, TargetKind,
        content_hash,
    };
    use std::cell::Cell;

    fn cfg_with(f: impl FnOnce(&mut ImproveConfig)) -> CtxConfig {
        let mut cfg = CtxConfig::default();
        f(&mut cfg.improve);
        cfg
    }

    struct Fx {
        _dir: tempfile::TempDir,
        repo: std::path::PathBuf,
        state: StateDir,
    }

    fn fx() -> Fx {
        let dir = tempfile::tempdir().expect("tempdir");
        Fx {
            repo: dir.path().join("repo"),
            state: StateDir::from_root(dir.path().join("state")),
            _dir: dir,
        }
    }

    const NOW: u64 = 10_000_000;

    fn stop(fx: &Fx, session: &str, cfg: &CtxConfig, now: u64, ok: bool) -> (Trigger, u32) {
        let calls = Cell::new(0);
        let outcome = on_stop(&fx.state, &fx.repo, session, cfg, now, &|| {
            calls.set(calls.get() + 1);
            if ok {
                Ok(())
            } else {
                Err(std::io::Error::other("no exec"))
            }
        });
        (outcome, calls.get())
    }

    #[test]
    fn due_by_sessions_by_papercuts_and_not_by_either_alone_below_threshold() {
        let cfg = ImproveConfig::default();
        assert!(is_due(&cfg, 0, 5, 0, NOW));
        assert!(is_due(&cfg, 0, 0, 2, NOW));
        assert!(!is_due(&cfg, 0, 4, 1, NOW));
    }

    #[test]
    fn the_cooldown_and_the_off_switch_hold_a_due_run_back() {
        let cfg = ImproveConfig::default();
        assert!(!is_due(&cfg, NOW - 10, 99, 99, NOW), "cooldown not elapsed");
        assert!(is_due(&cfg, NOW - cfg.auto_run_cooldown_secs, 5, 0, NOW));
        let off = ImproveConfig {
            auto_run: ImproveAutoRun::Off,
            ..ImproveConfig::default()
        };
        assert!(!is_due(&off, 0, 99, 99, NOW));
    }

    #[test]
    fn a_zero_cooldown_still_waits_out_the_in_flight_window() {
        let cfg = ImproveConfig {
            auto_run_cooldown_secs: 0,
            ..ImproveConfig::default()
        };
        assert!(!is_due(&cfg, NOW - 5, 99, 99, NOW));
        assert!(is_due(&cfg, NOW - IN_FLIGHT_SECS, 99, 99, NOW));
    }

    #[test]
    fn the_fifth_session_spawns_once_and_the_in_flight_run_blocks_a_respawn() {
        let fx = fx();
        let cfg = cfg_with(|_| {});
        for n in 1..5 {
            assert_eq!(
                stop(&fx, &format!("s{n}"), &cfg, NOW, true),
                (Trigger::NotDue, 0)
            );
        }
        assert_eq!(stop(&fx, "s5", &cfg, NOW, true), (Trigger::Spawned, 1));
        // More sessions arrive while that run is still going: the spawn-time stamp blocks them.
        for n in 6..20 {
            assert_eq!(
                stop(&fx, &format!("s{n}"), &cfg, NOW + 60, true),
                (Trigger::NotDue, 0),
                "session {n}"
            );
        }
        let stamped = Store::open(&fx.state, &fx.repo).load_state();
        assert_eq!(stamped.last_run_ts, NOW);
    }

    #[test]
    fn a_session_is_counted_once_however_many_turns_it_takes() {
        let fx = fx();
        let cfg = cfg_with(|_| {});
        for _ in 0..30 {
            stop(&fx, "same", &cfg, NOW, true);
        }
        assert_eq!(Store::open(&fx.state, &fx.repo).sessions_total(), 1);
    }

    #[test]
    fn papercuts_since_the_last_run_trigger_it_early() {
        let fx = fx();
        let cfg = cfg_with(|_| {});
        let store = Store::open(&fx.state, &fx.repo);
        let retention = crate::commands::workflow::telemetry::TelemetryConfig {
            enabled: true,
            max_events: 100,
            retention_days: 30,
        };
        for n in 0..2 {
            let _lock = store.lock_papercuts().expect("lock");
            papercut::record(
                &store,
                &papercut::PapercutInput {
                    surface: "instructions".into(),
                    tried: format!("t{n}"),
                    expected: "e".into(),
                    got: "g".into(),
                    ..Default::default()
                },
                NOW,
                &retention,
            )
            .expect("record");
        }
        assert_eq!(stop(&fx, "s1", &cfg, NOW, true), (Trigger::Spawned, 1));
        // The run records what it saw; no new papercuts means the next stop is quiet.
        store
            .save_state(&RunState {
                last_run_ts: NOW,
                sessions_seen_at_last_run: store.sessions_total(),
                papercuts_at_last_run: 2,
            })
            .expect("save");
        assert_eq!(
            stop(&fx, "s2", &cfg, NOW + 90_000, true),
            (Trigger::NotDue, 0)
        );
    }

    #[test]
    fn auto_run_off_never_spawns_or_counts() {
        let fx = fx();
        let cfg = cfg_with(|c| c.auto_run = ImproveAutoRun::Off);
        for n in 0..10 {
            assert_eq!(
                stop(&fx, &format!("s{n}"), &cfg, NOW, true),
                (Trigger::NotDue, 0)
            );
        }
        assert_eq!(Store::open(&fx.state, &fx.repo).sessions_total(), 0);
    }

    #[test]
    fn a_failed_spawn_falls_back_to_a_decision_log_recommendation() {
        let fx = fx();
        let cfg = cfg_with(|c| c.auto_run_every_sessions = 1);
        assert_eq!(stop(&fx, "s1", &cfg, NOW, false), (Trigger::Recommended, 1));
        let log = std::fs::read_to_string(fx.state.logs().join("decisions.jsonl")).expect("log");
        assert!(
            log.contains(RECOMMEND_ACTION) && log.contains("zirv improve"),
            "{log}"
        );
        // The stamp stands, so a broken spawn does not retry on every turn.
        assert_eq!(stop(&fx, "s2", &cfg, NOW + 60, false), (Trigger::NotDue, 0));
    }

    fn open_proposal(id: &str, scope: Scope, status: Status) -> Proposal {
        Proposal {
            id: id.to_string(),
            created_ts: 1,
            status,
            scope,
            surface: Surface::Context,
            target: Target {
                kind: TargetKind::Context,
                path_or_key: ".zirv/context/common.md".to_string(),
                skill_id: None,
                builtin_override: false,
                base_builtin_hash: None,
            },
            source: Source::ContextLint,
            rationale: "r".to_string(),
            evidence: Vec::new(),
            before: Before {
                content: None,
                hash: ABSENT_HASH.to_string(),
            },
            after: After {
                content: "x".to_string(),
                hash: content_hash(Some("x")),
            },
            fingerprint: id.to_string(),
            reason: None,
            eval: None,
            baseline_metrics: None,
            applied_hash: None,
            upstream_issue: None,
            replaced_memory_entry: None,
        }
    }

    #[test]
    fn the_notice_appears_once_then_is_silent_until_something_new() {
        let fx = fx();
        let store = Store::open(&fx.state, &fx.repo);
        assert_eq!(session_notice(&fx.state, &fx.repo), None, "nothing yet");

        for id in ["0a000001", "0a000002"] {
            store
                .save_proposal(&open_proposal(id, Scope::Shared, Status::Open))
                .expect("save");
            store
                .append_ledger(1, id, LedgerKind::Proposed, "")
                .expect("ledger");
        }
        store
            .save_proposal(&open_proposal(
                "0a000003",
                Scope::Private,
                Status::AutoApplied,
            ))
            .expect("save");
        store
            .append_ledger(2, "0a000003", LedgerKind::Proposed, "")
            .expect("ledger");
        store
            .append_ledger(2, "0a000003", LedgerKind::AutoApplied, "")
            .expect("ledger");

        let line = session_notice(&fx.state, &fx.repo).expect("a notice");
        assert_eq!(
            line,
            "zirv improve: 2 proposals await review, 1 private improvement auto-applied -- `zirv improve list`"
        );
        assert_eq!(
            session_notice(&fx.state, &fx.repo),
            None,
            "already reported"
        );

        store
            .append_ledger(3, "0a000003", LedgerKind::RolledBack, "")
            .expect("ledger");
        assert_eq!(
            session_notice(&fx.state, &fx.repo),
            None,
            "a rollback is not news"
        );

        store
            .save_proposal(&open_proposal("0a000004", Scope::Shared, Status::Open))
            .expect("save");
        store
            .append_ledger(4, "0a000004", LedgerKind::Proposed, "")
            .expect("ledger");
        assert_eq!(
            session_notice(&fx.state, &fx.repo).as_deref(),
            Some("zirv improve: 3 proposals await review -- `zirv improve list`")
        );
    }

    #[test]
    fn a_new_open_private_proposal_triggers_the_notice() {
        let fx = fx();
        let store = Store::open(&fx.state, &fx.repo);
        store
            .save_proposal(&open_proposal("0a000001", Scope::Private, Status::Open))
            .expect("save");
        store
            .append_ledger(1, "0a000001", LedgerKind::Proposed, "")
            .expect("ledger");
        assert_eq!(
            session_notice(&fx.state, &fx.repo).as_deref(),
            Some("zirv improve: 1 proposal await review -- `zirv improve list`")
        );
    }

    #[test]
    fn a_proposal_already_decided_is_not_news() {
        let fx = fx();
        let store = Store::open(&fx.state, &fx.repo);
        store
            .save_proposal(&open_proposal("0a000001", Scope::Shared, Status::Rejected))
            .expect("save");
        store
            .append_ledger(1, "0a000001", LedgerKind::Proposed, "")
            .expect("ledger");
        assert_eq!(session_notice(&fx.state, &fx.repo), None);
    }
}
