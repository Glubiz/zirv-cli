//! What an applied skill change did: the apply-time baseline and the since-apply comparison.

use super::ImproveCtx;
use super::store::{LedgerKind, Proposal, Status, Store, TargetKind};
use crate::commands::workflow::skill_stats::{
    SkillMeasures, StatsWindow, load_stats_data, skill_snapshot,
};

/// Both sides need this many samples before a change in a rate counts.
const MIN_SAMPLES: usize = 5;
/// A rate must move by more than this many percentage points to be flagged.
const REGRESSION_POINTS: f64 = 10.0;

fn measures(ctx: &ImproveCtx, skill_id: &str, window: StatsWindow) -> Option<SkillMeasures> {
    let data = load_stats_data(ctx.state, ctx.repo).ok()?;
    Some(skill_snapshot(&data.input(&[]), window, skill_id))
}

fn is_skill(proposal: &Proposal) -> bool {
    matches!(
        proposal.target.kind,
        TargetKind::RepoSkill | TargetKind::OperatorSkill | TargetKind::BuiltinSkill
    )
}

/// The skill's measures over the last `improve.window_days`, stored on the proposal at apply
/// time. `None` for any other surface, or when telemetry cannot be read.
pub fn baseline_for(ctx: &ImproveCtx, proposal: &Proposal) -> Option<serde_json::Value> {
    if !is_skill(proposal) {
        return None;
    }
    let window = StatsWindow::last_days(ctx.now, ctx.cfg.improve.window_days);
    let snapshot = measures(ctx, proposal.target.skill_id.as_deref()?, window)?;
    serde_json::to_value(snapshot).ok()
}

struct Metric {
    name: &'static str,
    /// Share in percent and the sample count behind it; `None` below [`MIN_SAMPLES`].
    before: (Option<f64>, usize),
    after: (Option<f64>, usize),
    /// True when a higher value is worse.
    higher_is_worse: bool,
}

fn papercut_rate(measures: &SkillMeasures) -> (Option<f64>, usize) {
    let n = measures.activations;
    (
        (n >= MIN_SAMPLES).then(|| measures.papercuts as f64 * 100.0 / n as f64),
        n,
    )
}

fn percent(rate: &crate::commands::workflow::skill_stats::Rate) -> (Option<f64>, usize) {
    (
        rate.rate
            .filter(|_| rate.n >= MIN_SAMPLES)
            .map(|r| r * 100.0),
        rate.n,
    )
}

fn describe(value: (Option<f64>, usize)) -> String {
    match value {
        (Some(rate), n) => format!("{rate:.0}% (n={n})"),
        (None, n) => format!("insufficient data (n={n})"),
    }
}

/// Baseline against since-apply. A regression needs n >= 5 on both sides: more papercuts per
/// activation, or a lower first-attempt or completed rate, by more than 10 points.
pub fn compare(baseline: &SkillMeasures, since: &SkillMeasures, id: &str) -> Vec<String> {
    let metrics = [
        Metric {
            name: "papercuts per activation",
            before: papercut_rate(baseline),
            after: papercut_rate(since),
            higher_is_worse: true,
        },
        Metric {
            name: "verification first attempt",
            before: percent(&baseline.verification_first_attempt),
            after: percent(&since.verification_first_attempt),
            higher_is_worse: false,
        },
        Metric {
            name: "completed",
            before: percent(&baseline.completed),
            after: percent(&since.completed),
            higher_is_worse: false,
        },
    ];
    let mut lines = Vec::new();
    let mut regressed = Vec::new();
    for metric in &metrics {
        lines.push(format!(
            "  {}: baseline {}, since apply {}",
            metric.name,
            describe(metric.before),
            describe(metric.after)
        ));
        let (Some(before), Some(after)) = (metric.before.0, metric.after.0) else {
            continue;
        };
        let worse_by = if metric.higher_is_worse {
            after - before
        } else {
            before - after
        };
        if worse_by > REGRESSION_POINTS {
            regressed.push(metric.name);
        }
    }
    if metrics
        .iter()
        .all(|m| m.before.0.is_none() || m.after.0.is_none())
    {
        lines.push("  insufficient data: a comparison needs n >= 5 on both sides".to_string());
    } else if regressed.is_empty() {
        lines.push("  no regression".to_string());
    } else {
        lines.push(format!(
            "  REGRESSION in {}: consider `zirv improve rollback {id}`",
            regressed.join(", ")
        ));
    }
    lines
}

/// The "baseline vs since apply" block of `zirv improve show`; `None` when the proposal is not
/// an applied skill change with a stored baseline.
pub fn since_apply_report(ctx: &ImproveCtx, store: &Store, proposal: &Proposal) -> Option<String> {
    if !matches!(proposal.status, Status::Applied | Status::AutoApplied) || !is_skill(proposal) {
        return None;
    }
    let baseline: SkillMeasures =
        serde_json::from_value(proposal.baseline_metrics.clone()?).ok()?;
    let applied_at = store
        .read_ledger()
        .into_iter()
        .rev()
        .find(|row| {
            row.proposal_id == proposal.id
                && matches!(row.event, LedgerKind::Applied | LedgerKind::AutoApplied)
        })
        .map_or(proposal.created_ts, |row| row.ts);
    let since = measures(
        ctx,
        proposal.target.skill_id.as_deref()?,
        StatsWindow {
            since: applied_at,
            until: None,
        },
    )?;
    let lines = compare(&baseline, &since, &proposal.id);
    Some(format!(
        "since apply ({applied_at}):\n{}\n",
        lines.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::workflow::skill_stats::Rate;

    fn side(activations: usize, papercuts: usize, first: (usize, usize)) -> SkillMeasures {
        SkillMeasures {
            activations,
            papercuts,
            verification_first_attempt: Rate::new(first.0, first.1),
            ..SkillMeasures::default()
        }
    }

    #[test]
    fn a_rising_papercut_rate_with_enough_samples_on_both_sides_is_a_regression() {
        let result = compare(&side(10, 1, (0, 0)), &side(10, 4, (0, 0)), "0a1b2c3d");
        let text = result.join("\n");
        assert!(text.contains("REGRESSION"), "{text}");
        assert!(text.contains("zirv improve rollback 0a1b2c3d"), "{text}");
        assert!(
            text.contains("baseline 10% (n=10), since apply 40% (n=10)"),
            "{text}"
        );
    }

    #[test]
    fn a_falling_first_attempt_rate_is_a_regression_and_a_small_move_is_not() {
        let result = compare(&side(10, 0, (9, 10)), &side(10, 0, (6, 10)), "0a1b2c3d");
        assert!(result.join("\n").contains("REGRESSION"), "{result:?}");
        let result = compare(&side(10, 0, (9, 10)), &side(10, 0, (8, 10)), "0a1b2c3d");
        assert!(result.join("\n").contains("no regression"), "{result:?}");
    }

    #[test]
    fn fewer_than_five_samples_on_either_side_is_insufficient_data() {
        let result = compare(&side(10, 1, (9, 10)), &side(4, 4, (1, 4)), "0a1b2c3d");
        let text = result.join("\n");
        assert!(!text.contains("REGRESSION"), "{text}");
        assert!(text.contains("insufficient data (n=4)"), "{text}");
        assert!(
            text.contains("insufficient data: a comparison needs n >= 5"),
            "{text}"
        );
    }

    use crate::commands::improve::papercut::{self, PapercutInput};
    use crate::commands::improve::store::{
        ABSENT_HASH, After, Before, Scope, Source, Surface, Target, content_hash,
    };
    use crate::commands::improve::tests::Fixture;
    use crate::commands::workflow::telemetry::{
        self, TelemetryConfig, TelemetryEvent, TelemetryKind,
    };

    fn applied_skill_proposal(fx: &Fixture, baseline: &SkillMeasures) -> Proposal {
        let proposal = Proposal {
            id: "0a1b2c3d".to_string(),
            created_ts: 400,
            status: Status::Applied,
            scope: Scope::Shared,
            surface: Surface::Skill,
            target: Target {
                kind: TargetKind::RepoSkill,
                path_or_key: ".zirv/skills/demo/SKILL.md".to_string(),
                skill_id: Some("demo".to_string()),
                builtin_override: false,
                base_builtin_hash: None,
            },
            source: Source::Model,
            rationale: "tighter".to_string(),
            evidence: Vec::new(),
            before: Before {
                content: None,
                hash: ABSENT_HASH.to_string(),
            },
            after: After {
                content: "x".to_string(),
                hash: content_hash(Some("x")),
            },
            fingerprint: "f".to_string(),
            reason: None,
            eval: None,
            baseline_metrics: serde_json::to_value(baseline).ok(),
            applied_hash: None,
            upstream_issue: None,
            replaced_memory_entry: None,
        };
        let store = fx.store();
        store.save_proposal(&proposal).expect("save");
        store
            .append_ledger(500, &proposal.id, LedgerKind::Applied, "")
            .expect("ledger");
        proposal
    }

    fn activate(fx: &Fixture, count: usize) {
        let config = TelemetryConfig {
            enabled: true,
            max_events: 1000,
            retention_days: 0,
        };
        for index in 0..count {
            let mut event = TelemetryEvent::new(TelemetryKind::SkillActivated);
            event.timestamp = 600 + index as u64;
            event.skill_id = Some("demo".to_string());
            telemetry::record(fx.ctx().state, fx.repo(), &event, &config).expect("record");
        }
    }

    fn cuts(fx: &Fixture, count: usize) {
        let store = fx.store();
        let _lock = store.lock_papercuts().expect("lock");
        let retention = TelemetryConfig::from_config(&fx.cfg.workflow);
        for _ in 0..count {
            let input = PapercutInput {
                surface: "skill:demo".to_string(),
                tried: "t".to_string(),
                expected: "e".to_string(),
                got: "g".to_string(),
                ..PapercutInput::default()
            };
            papercut::record(&store, &input, 700, &retention).expect("record");
        }
    }

    fn shown(fx: &Fixture, id: &str) -> String {
        let mut out = Vec::new();
        super::super::run_show(&fx.ctx(), &fx.store(), id, false, &mut out).expect("show");
        String::from_utf8(out).expect("utf8")
    }

    #[test]
    fn show_flags_a_regression_with_enough_data_on_both_sides() {
        let fx = Fixture::new();
        let proposal = applied_skill_proposal(&fx, &side(10, 1, (0, 0)));
        activate(&fx, 10);
        cuts(&fx, 4);
        let text = shown(&fx, &proposal.id);
        assert!(text.contains("since apply (500):"), "{text}");
        assert!(
            text.contains("baseline 10% (n=10), since apply 40% (n=10)"),
            "{text}"
        );
        assert!(text.contains("REGRESSION"), "{text}");
        assert!(text.contains("zirv improve rollback 0a1b2c3d"), "{text}");
    }

    #[test]
    fn show_says_insufficient_data_when_the_window_is_thin() {
        let fx = Fixture::new();
        let proposal = applied_skill_proposal(&fx, &side(10, 1, (0, 0)));
        activate(&fx, 2);
        let text = shown(&fx, &proposal.id);
        assert!(text.contains("insufficient data (n=2)"), "{text}");
        assert!(!text.contains("REGRESSION"), "{text}");
    }
}
