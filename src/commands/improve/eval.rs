//! `zirv improve eval` (a paired, paid replay of one proposal against the eval cases that cover
//! its surface) and `zirv improve case` (a papercut turned into an eval case scaffold).

use std::io::Write;

use serde_json::{Value, json};

use super::store::{LedgerKind, Proposal, Status, Store, TargetKind, content_hash};
use super::target::{self, refuse_symlinked_components};
use super::{Failure, ImproveCtx, STALE, papercut, write_json};
use crate::commands::benchmark::eval::corpus::{
    self, Case, Overlay, OverlayTarget, resolve_surface_overlaid,
};
use crate::commands::benchmark::eval::replay::{self, Report};
use crate::commands::benchmark::eval::{ReplayParams, replay_cases};
use crate::commands::ctx::config::EnvLookup;
use crate::commands::ctx::state::write_shared;
use crate::commands::workflow::skill::parse_skill_md;
use crate::commands::workflow::verification::scrub_output;

pub const DEFAULT_SAMPLES: u32 = 3;
const EPSILON: f64 = 1e-9;

pub struct EvalArgs {
    pub id: String,
    pub samples: u32,
    pub max_usd: f64,
    pub timeout_secs: u64,
    pub yes: bool,
    pub json: bool,
}

/// One arm's per-case outcome: (case id, samples that passed, samples counted).
type Row = (String, u32, u32);
type Tally = Vec<Row>;

fn tally(report: &Report) -> Tally {
    report
        .verdicts()
        .iter()
        .map(|v| (v.case.clone(), v.samples - v.failed, v.samples))
        .collect()
}

/// A case's pass rate; every case weighs the same however many samples it got.
fn mean_rate(cases: &[&Row]) -> f64 {
    let total: f64 = cases
        .iter()
        .map(|(_, passed, samples)| f64::from(*passed) / f64::from(*samples))
        .sum();
    total / cases.len() as f64
}

/// `improves` when the delta clears the noise band, `regresses` when it falls below its
/// negative, otherwise `no-measurable-change`. A delta exactly on the band is not outside it.
fn verdict(delta: f64, noise_band: f64) -> &'static str {
    if delta > noise_band + EPSILON {
        "improves"
    } else if delta < -noise_band - EPSILON {
        "regresses"
    } else {
        "no-measurable-change"
    }
}

/// Pass rates, delta and noise band over the cases both arms counted. The noise band is the
/// share of those cases whose repeated BASELINE samples disagree (some passed, some failed):
/// flaky cases are the only ones that can move the delta without the surface changing, and they
/// can move it by at most their share. `None` when no case was counted in both arms.
fn judge(baseline: &Tally, candidate: &Tally) -> Option<Value> {
    let paired: Vec<(&Row, &Row)> = baseline
        .iter()
        .filter_map(|b| candidate.iter().find(|c| c.0 == b.0).map(|c| (b, c)))
        .collect();
    if paired.is_empty() {
        return None;
    }
    let base: Vec<_> = paired.iter().map(|(b, _)| *b).collect();
    let cand: Vec<_> = paired.iter().map(|(_, c)| *c).collect();
    let baseline_pass = mean_rate(&base);
    let candidate_pass = mean_rate(&cand);
    let delta = candidate_pass - baseline_pass;
    let flaky = base.iter().filter(|(_, p, n)| *p > 0 && p < n).count();
    let noise_band = flaky as f64 / base.len() as f64;
    Some(json!({
        "verdict": verdict(delta, noise_band),
        "baseline_pass": baseline_pass,
        "candidate_pass": candidate_pass,
        "delta": delta,
        "noise_band": noise_band,
        "cases": base.len(),
    }))
}

/// What a skill's text is for a replay: the description then the instructions, as a skill
/// surface resolves.
fn skill_text(markdown: &str) -> Result<String, String> {
    let manifest = parse_skill_md(markdown, "proposal").map_err(|e| e.to_string())?;
    Ok(format!(
        "{}\n\n{}",
        manifest.description, manifest.instructions
    ))
}

/// The two arms' overlays, or `None` when the proposal's surface has no replayable text
/// (memory is never in a case's prompt or workdir).
fn overlays(ctx: &ImproveCtx, p: &Proposal) -> Result<Option<(Overlay, Overlay)>, String> {
    let target = &p.target;
    let name = |prefix: &str, suffix: &str| {
        target
            .path_or_key
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
            .unwrap_or(&target.path_or_key)
            .to_string()
    };
    let (kind, base, cand) = match target.kind {
        TargetKind::RepoSkill | TargetKind::OperatorSkill | TargetKind::BuiltinSkill => {
            let id = target
                .skill_id
                .clone()
                .ok_or("the proposal names no skill id")?;
            let current = match &p.before.content {
                Some(content) => Some(content.clone()),
                None => target::baseline(ctx, target, None)?,
            };
            (
                OverlayTarget::Skill(id),
                current.as_deref().map(skill_text).transpose()?,
                Some(skill_text(&p.after.content)?),
            )
        }
        TargetKind::Context => (
            OverlayTarget::Context(name(".zirv/context/", ".md")),
            p.before.content.clone(),
            Some(p.after.content.clone()),
        ),
        TargetKind::Instructions => (
            OverlayTarget::Instructions(target.path_or_key.clone()),
            p.before.content.clone(),
            Some(p.after.content.clone()),
        ),
        _ => return Ok(None),
    };
    let base = Overlay::new(kind, base)?;
    let cand = base.with_text(cand);
    Ok(Some((base, cand)))
}

fn no_coverage(
    p: &Proposal,
    reason: &str,
    json: bool,
    writer: &mut impl Write,
) -> Result<i32, Failure> {
    if json {
        let doc = json!({ "proposal": p.id, "verdict": "no-eval-coverage", "reason": reason });
        write_json(writer, &doc)?;
    } else {
        writeln!(writer, "no eval coverage: {reason}")?;
    }
    Ok(0)
}

fn cost_usd(report: &Report) -> f64 {
    report.spend_micros() as f64 / 1_000_000.0
}

/// One line for `zirv improve show`.
pub fn summary(eval: &Value) -> String {
    let pct = |key: &str| eval[key].as_f64().map(|v| v * 100.0);
    let (Some(verdict), Some(base), Some(cand), Some(band)) = (
        eval["verdict"].as_str(),
        pct("baseline_pass"),
        pct("candidate_pass"),
        pct("noise_band"),
    ) else {
        return eval.to_string();
    };
    format!(
        "{verdict} (baseline {base:.0}% -> candidate {cand:.0}%, noise band {band:.0}pp, {} sample(s), {} case(s))",
        eval["samples"], eval["cases"]
    )
}

/// An injected launcher replaces the real harness (tests only).
pub fn run_eval(
    ctx: &ImproveCtx,
    env: EnvLookup<'_>,
    store: &Store,
    args: &EvalArgs,
    writer: &mut impl Write,
    mut injected: Option<&mut replay::Launcher<'_>>,
) -> Result<i32, Failure> {
    let mut p = store.load_proposal(&args.id)?;
    if p.status != Status::Open {
        return Err(Failure::Refused(format!(
            "proposal {} is {}; only an open proposal can be evaluated",
            p.id,
            p.status.label()
        )));
    }
    let Some((base, cand)) = overlays(ctx, &p).map_err(Failure::Error)? else {
        return no_coverage(&p, "memory proposals are not replayable", args.json, writer);
    };
    if p.target.kind == TargetKind::Context
        && !(ctx.cfg.prompt.enabled && ctx.cfg.prompt.repo_layer)
    {
        // The replayed session reads the overlay through the repo prompt layer; with it off the arms would be identical.
        return no_coverage(
            &p,
            "prompt.enabled/prompt.repo_layer is off, so a context overlay would not reach the replayed session",
            args.json,
            writer,
        );
    }
    let current = target::read_current(ctx, &p.target).map_err(Failure::Error)?;
    if content_hash(current.as_deref()) != p.before.hash {
        return Err(Failure::Refused(STALE.to_string()));
    }
    let loaded = corpus::load_all(ctx.repo, ctx.home).map_err(Failure::Error)?;
    for warning in &loaded.warnings {
        crate::output::warn(scrub_output(warning));
    }
    let matching: Vec<&Case> = loaded
        .cases
        .iter()
        .filter(|c| base.covers(&c.surface, c.harness()))
        .collect();
    if matching.is_empty() {
        return no_coverage(
            &p,
            "no eval case targets this surface; scaffold one with `zirv improve case <papercut-id>`",
            args.json,
            writer,
        );
    }
    let arm_cases = |overlay: &Overlay| -> Result<Vec<(&Case, String)>, Failure> {
        matching
            .iter()
            .map(|case| {
                resolve_surface_overlaid(
                    &case.surface,
                    case.harness(),
                    ctx.repo,
                    env,
                    Some(overlay),
                )
                .map(|r| (*case, r.bundle_sha256))
                .map_err(Failure::Error)
            })
            .collect()
    };
    let replays = matching.len() as u32 * args.samples * 2;
    if !args.yes {
        let ids: Vec<&str> = matching.iter().map(|c| c.id.as_str()).collect();
        if args.json {
            let doc = json!({
                "proposal": p.id, "cases": ids, "samples_per_arm": args.samples,
                "replays": replays, "max_usd": args.max_usd,
            });
            write_json(writer, &doc)?;
        } else {
            writeln!(
                writer,
                "eval plan for proposal {}\ncases ({}): {}\nsamples per arm: {} (baseline and candidate)\ntotal replays: {replays} (a tie on an even count adds one)\nspend cap: ${:.2} across both arms",
                p.id,
                ids.len(),
                ids.join(", "),
                args.samples,
                args.max_usd
            )?;
        }
        eprintln!("re-run with --yes to start; this spends real model quota");
        return Ok(2);
    }
    // Each arm gets half the cap so a cap hit leaves both arms equally short.
    let run_arm = |overlay: &Overlay,
                   injected: Option<&mut replay::Launcher<'_>>|
     -> Result<Report, Failure> {
        let selected = arm_cases(overlay)?;
        let params = ReplayParams {
            samples: args.samples,
            max_usd: args.max_usd / 2.0,
            timeout_secs: args.timeout_secs,
            baseline: None,
            stop_on_regression: false,
            deadline: None,
            strict_cap: false,
            overlay: Some(overlay),
        };
        replay_cases(&selected, &params, ctx.repo, env, injected).map_err(Failure::Error)
    };
    let base_report = run_arm(&base, injected.as_deref_mut())?;
    let cand_report = run_arm(&cand, injected)?;
    let incomplete = base_report.incomplete_samples() + cand_report.incomplete_samples();
    let mut result = judge(&tally(&base_report), &tally(&cand_report)).unwrap_or_else(
        || json!({ "verdict": "inconclusive", "reason": "no case was counted in both arms" }),
    );
    if incomplete > 0 {
        result["verdict"] = json!("inconclusive");
        result["reason"] = json!(format!(
            "{incomplete} sample(s) did not run or could not be graded (spend cap or harness failure)"
        ));
    }
    result["samples"] = json!(args.samples);
    result["cost"] = json!({ "usd": cost_usd(&base_report) + cost_usd(&cand_report) });

    let _lock = store.lock()?;
    p = store.load_proposal(&args.id)?;
    // The run takes minutes: an apply, a reject or a target edit meanwhile makes the verdict stale.
    // An unreadable target is as stale as a changed one: still print the paid verdict.
    let current = target::read_current(ctx, &p.target).ok();
    let stored = p.status == Status::Open
        && current.is_some_and(|text| content_hash(text.as_deref()) == p.before.hash);
    if stored {
        p.eval = Some(result.clone());
        store.save_proposal(&p)?;
        store.append_ledger(ctx.now, &p.id, LedgerKind::Evaluated, &summary(&result))?;
    }
    if args.json {
        write_json(writer, &result)?;
    } else {
        writeln!(writer, "proposal {}: {}", p.id, summary(&result))?;
        if let Some(reason) = result["reason"].as_str() {
            writeln!(writer, "reason: {reason}")?;
        }
        if !stored {
            writeln!(
                writer,
                "not stored: the proposal or its target changed during the run"
            )?;
        }
    }
    Ok(i32::from(matches!(
        result["verdict"].as_str(),
        Some("regresses" | "inconclusive")
    )))
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().map(|c| c.to_ascii_lowercase()) {
        match c {
            'a'..='z' | '0'..='9' => out.push(c),
            _ if !out.ends_with('-') => out.push('-'),
            _ => {}
        }
    }
    out.trim_matches('-').to_string()
}

/// The eval surface a papercut's surface maps to, and whether the mapping was a guess.
fn case_surface(surface: &str) -> (String, bool) {
    match surface.split_once(':') {
        Some(("skill", _)) => (surface.to_string(), false),
        Some(("tool", name)) => (format!("mcp:{name}"), true),
        _ => ("layer:orchestrator".to_string(), true),
    }
}

const SCAFFOLD_TODO: &str = "\
# TODO: describe what a correct run does, e.g.
# calls = [{ tool = \"shell\", args = { command = \"~zirv skill load\" } }]
# calls_must_not = [{ tool = \"shell\", args = { command = \"git push\" } }]
# max_calls = 8
# order = [\"shell\", \"Edit\"]
# final_text_must = [\"regex\"]
# Then run `zirv benchmark eval lint`; it fails until [expect] checks something.
";

pub fn run_case(
    ctx: &ImproveCtx,
    store: &Store,
    papercut_id: &str,
    force: bool,
    writer: &mut impl Write,
) -> Result<i32, Failure> {
    let cut = papercut::load(store)
        .into_iter()
        .find(|row| row.id == papercut_id)
        .ok_or_else(|| {
            Failure::Refused(format!("unknown papercut '{}'", scrub_output(papercut_id)))
        })?;
    let (surface, guessed) = case_surface(&cut.surface);
    let id = format!("{}-{}", slug(&surface), cut.id);
    let relative = format!(".zirv/evals/{id}.toml");
    refuse_symlinked_components(ctx.repo, &relative).map_err(Failure::Refused)?;
    let path = ctx.repo.join(&relative);
    if path.exists() && !force {
        return Err(Failure::Refused(format!(
            "{relative} already exists; pass --force to overwrite it"
        )));
    }
    let mut table = toml::Table::new();
    let mut put = |key: &str, value: toml::Value| {
        table.insert(key.to_string(), value);
    };
    put("id", id.clone().into());
    put("kind", "bad".into());
    put(
        "experience",
        format!(
            "Papercut {}: expected {} -- got {}",
            cut.id, cut.expected, cut.got
        )
        .into(),
    );
    put("source", format!("papercut {}", cut.id).into());
    put("surface", surface.into());
    put("role", "orchestrator".into());
    if let Some(harness) = cut
        .harness
        .as_deref()
        .filter(|h| matches!(*h, "claude" | "codex"))
    {
        put("harness", harness.into());
    }
    put(
        "turns",
        vec![format!(
            "TODO: rewrite as the user request that reproduces this. Context -- tried: {}; expected: {}; got: {}",
            cut.tried, cut.expected, cut.got
        )]
        .into(),
    );
    let guess = if guessed {
        "# The surface was chosen from the papercut's; adjust it to the text under test.\n"
    } else {
        ""
    };
    let body = toml::to_string(&table).map_err(|e| Failure::Error(e.to_string()))?;
    let scaffold = format!("{guess}{body}\n[expect]\n{SCAFFOLD_TODO}");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_shared(&path, &scaffold)?;
    writeln!(writer, "{}", path.display())?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::super::papercut::{Papercut, PapercutInput};
    use super::super::store::{Evidence, EvidenceKind, Surface};
    use super::super::tests::Fixture;
    use super::super::{Draft, RunBudget, Source, SubmitOutcome, submit};
    use super::*;
    use crate::commands::benchmark::run::Launch;
    use crate::commands::ctx::state::{STATE_ENV, write_private};
    use crate::commands::workflow::telemetry::TelemetryConfig;
    use std::collections::HashMap;

    const SKILL: &str = "---\nname: mine\ndescription: My skill. Not for others.\n\
        metadata:\n  x-zirv-schema-version: '1'\n  x-zirv-id: mine\n  \
        x-zirv-context-budget-bytes: '2048'\n---\n\n1. Do the thing.\n2. Check it.\n";
    const CANDIDATE_MARK: &str = "3. Candidate-only step.";

    const CASE: &str = r#"
id = "mine-case"
kind = "guard"
experience = "e"
surface = "skill:mine"
role = "orchestrator"
turns = ["use the mine skill"]

[expect]
calls = [{ tool = "shell", args = { command = "~zirv skill load" } }]
order = ["shell", "Edit"]
"#;

    fn pass_trace() -> String {
        corpus::canned_trace("skill-load-via-shell.pass.jsonl")
            .unwrap()
            .to_string()
    }

    fn fail_trace() -> String {
        corpus::canned_trace("skill-load-via-shell.fail.jsonl")
            .unwrap()
            .to_string()
    }

    fn launch_of(transcript: String) -> Result<Launch, String> {
        Ok(Launch {
            exit_code: 0,
            wall_ms: 1,
            usage: Default::default(),
            cost_micros: Some(1_000),
            model: None,
            answer: String::new(),
            transcript,
        })
    }

    fn env_for(fx: &Fixture) -> HashMap<String, String> {
        [(
            STATE_ENV.to_string(),
            fx.ctx().state.root().display().to_string(),
        )]
        .into()
    }

    /// An open shared-or-private proposal; private auto-apply is switched off so it stays open.
    fn open_proposal(fx: &mut Fixture, surface: Surface, target: &str, after: &str) -> Proposal {
        fx.cfg.improve.auto_apply_private = false;
        let store = Store::open(fx.ctx().state, fx.repo());
        let draft = Draft {
            surface,
            target: target.to_string(),
            source: Source::Model,
            rationale: "clearer".to_string(),
            evidence: vec![Evidence {
                kind: EvidenceKind::Papercut,
                reference: "0a1b2c3d".to_string(),
                summary: "misled".to_string(),
            }],
            after_content: after.to_string(),
        };
        let mut budget = RunBudget::new(&fx.cfg.improve);
        match submit(&fx.ctx(), &store, draft, &mut budget).expect("submit") {
            SubmitOutcome::Open(p) | SubmitOutcome::Downgraded(p) => p,
            other => panic!("expected an open proposal, got {other:?}"),
        }
    }

    fn skill_proposal(fx: &mut Fixture) -> Proposal {
        fx.write_home(".zirv/skills/mine/SKILL.md", SKILL);
        fx.write_repo(".zirv/evals/mine-case.toml", CASE);
        let after = SKILL.replace(
            "2. Check it.\n",
            &format!("2. Check it.\n{CANDIDATE_MARK}\n"),
        );
        open_proposal(fx, Surface::Skill, "mine", &after)
    }

    fn args(id: &str, yes: bool) -> EvalArgs {
        EvalArgs {
            id: id.to_string(),
            samples: 2,
            max_usd: 10.0,
            timeout_secs: 60,
            yes,
            json: true,
        }
    }

    fn no_launch(_: &crate::commands::benchmark::run::LaunchSpec) -> Result<Launch, String> {
        panic!("a replay was launched")
    }

    #[test]
    fn without_yes_the_plan_is_printed_exit_2_and_nothing_is_replayed() {
        let mut fx = Fixture::new();
        let p = skill_proposal(&mut fx);
        let env = env_for(&fx);
        let lookup = |k: &str| env.get(k).cloned();
        let store = Store::open(fx.ctx().state, fx.repo());
        let mut out = Vec::new();
        let mut launcher = no_launch;
        let code = run_eval(
            &fx.ctx(),
            &lookup,
            &store,
            &args(&p.id, false),
            &mut out,
            Some(&mut launcher),
        )
        .unwrap();
        assert_eq!(code, 2);
        let plan: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(plan["cases"], json!(["mine-case"]));
        assert_eq!(plan["replays"], 4);
        assert_eq!(plan["max_usd"], 10.0);
        assert!(store.load_proposal(&p.id).unwrap().eval.is_none());
    }

    #[test]
    fn the_candidate_arm_alone_sees_the_overlay_and_the_verdict_is_stored_and_logged() {
        let mut fx = Fixture::new();
        let p = skill_proposal(&mut fx);
        let env = env_for(&fx);
        let lookup = |k: &str| env.get(k).cloned();
        let store = Store::open(fx.ctx().state, fx.repo());
        let prompts = std::cell::RefCell::new(Vec::new());
        let mut launcher = |spec: &crate::commands::benchmark::run::LaunchSpec| {
            let candidate = spec.prompt.contains(CANDIDATE_MARK);
            prompts
                .borrow_mut()
                .push((candidate, spec.prompt.contains("Do the thing.")));
            launch_of(if candidate {
                pass_trace()
            } else {
                fail_trace()
            })
        };
        let mut out = Vec::new();
        let code = run_eval(
            &fx.ctx(),
            &lookup,
            &store,
            &args(&p.id, true),
            &mut out,
            Some(&mut launcher),
        )
        .unwrap();
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&out));
        let seen = prompts.borrow();
        assert_eq!(seen.iter().filter(|(candidate, _)| *candidate).count(), 2);
        assert_eq!(seen.iter().filter(|(candidate, _)| !*candidate).count(), 2);
        assert!(
            seen.iter().all(|(_, current)| *current),
            "both arms carry the current text"
        );
        let result: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(result["verdict"], "improves");
        assert_eq!(result["baseline_pass"], 0.0);
        assert_eq!(result["candidate_pass"], 1.0);
        assert_eq!(result["noise_band"], 0.0);
        assert_eq!(store.load_proposal(&p.id).unwrap().eval, Some(result));
        let events: Vec<_> = store.read_ledger().into_iter().map(|e| e.event).collect();
        assert!(events.contains(&LedgerKind::Evaluated));
        assert!(
            !fx.repo().join(".zirv/skills").exists(),
            "nothing is written to the repository"
        );
    }

    #[test]
    fn a_proposal_decided_during_the_run_does_not_get_the_verdict_stored() {
        let mut fx = Fixture::new();
        let p = skill_proposal(&mut fx);
        let env = env_for(&fx);
        let lookup = |k: &str| env.get(k).cloned();
        let store = Store::open(fx.ctx().state, fx.repo());
        let mut launcher = |_: &crate::commands::benchmark::run::LaunchSpec| {
            let mut live = store.load_proposal(&p.id).unwrap();
            live.status = Status::Rejected;
            store.save_proposal(&live).unwrap();
            launch_of(pass_trace())
        };
        let mut out = Vec::new();
        run_eval(
            &fx.ctx(),
            &lookup,
            &store,
            &args(&p.id, true),
            &mut out,
            Some(&mut launcher),
        )
        .unwrap();
        assert!(store.load_proposal(&p.id).unwrap().eval.is_none());
        let events: Vec<_> = store.read_ledger().into_iter().map(|e| e.event).collect();
        assert!(!events.contains(&LedgerKind::Evaluated));
    }

    #[test]
    fn a_target_unreadable_after_the_run_still_prints_the_verdict_unstored() {
        let mut fx = Fixture::new();
        let p = skill_proposal(&mut fx);
        let env = env_for(&fx);
        let lookup = |k: &str| env.get(k).cloned();
        let store = Store::open(fx.ctx().state, fx.repo());
        let skill = fx.ctx().home.unwrap().join(".zirv/skills/mine/SKILL.md");
        let mut launcher = |_: &crate::commands::benchmark::run::LaunchSpec| {
            if skill.is_file() {
                std::fs::remove_file(&skill).unwrap();
                std::fs::create_dir(&skill).unwrap();
            }
            launch_of(pass_trace())
        };
        let mut out = Vec::new();
        let code = run_eval(
            &fx.ctx(),
            &lookup,
            &store,
            &args(&p.id, true),
            &mut out,
            Some(&mut launcher),
        )
        .unwrap();
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&out));
        let result: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(result["verdict"], "no-measurable-change");
        assert!(store.load_proposal(&p.id).unwrap().eval.is_none());
    }

    #[test]
    fn the_verdict_flips_exactly_at_the_noise_band() {
        assert_eq!(verdict(0.5, 0.5), "no-measurable-change");
        assert_eq!(verdict(0.5 + 1e-6, 0.5), "improves");
        assert_eq!(verdict(-0.5, 0.5), "no-measurable-change");
        assert_eq!(verdict(-0.5 - 1e-6, 0.5), "regresses");
        assert_eq!(verdict(0.0, 0.0), "no-measurable-change");
        assert_eq!(verdict(0.01, 0.0), "improves");
    }

    #[test]
    fn the_noise_band_is_the_share_of_cases_whose_baseline_samples_disagree() {
        let base = tally_of(&[("a", 3, 3), ("b", 1, 3), ("c", 0, 3), ("d", 2, 3)]);
        let cand = tally_of(&[("a", 3, 3), ("b", 3, 3), ("c", 3, 3), ("d", 3, 3)]);
        let judged = judge(&base, &cand).unwrap();
        assert_eq!(judged["noise_band"], 0.5, "b and d are flaky");
        assert_eq!(judged["cases"], 4);
        assert_eq!(judged["delta"], 0.5, "the delta sits exactly on the band");
        assert_eq!(judged["verdict"], "no-measurable-change");
        let steadier = tally_of(&[("a", 3, 3), ("b", 1, 3), ("c", 0, 3), ("d", 3, 3)]);
        let judged = judge(&steadier, &cand).unwrap();
        assert_eq!(judged["noise_band"], 0.25);
        assert_eq!(judged["verdict"], "improves");
        assert!(judge(&tally_of(&[("a", 1, 1)]), &tally_of(&[("z", 1, 1)])).is_none());
    }

    #[test]
    fn a_memory_proposal_reports_no_eval_coverage_and_replays_nothing() {
        let mut fx = Fixture::new();
        let p = open_proposal(&mut fx, Surface::Memory, "private:fact", "a durable fact");
        let env = env_for(&fx);
        let lookup = |k: &str| env.get(k).cloned();
        let store = Store::open(fx.ctx().state, fx.repo());
        let mut out = Vec::new();
        let mut launcher = no_launch;
        let mut plain = args(&p.id, true);
        plain.json = false;
        let code = run_eval(
            &fx.ctx(),
            &lookup,
            &store,
            &plain,
            &mut out,
            Some(&mut launcher),
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(String::from_utf8(out).unwrap().contains("no eval coverage"));
    }

    #[test]
    fn a_proposal_no_case_covers_reports_no_eval_coverage() {
        let mut fx = Fixture::new();
        fx.write_home(".zirv/skills/mine/SKILL.md", SKILL);
        let after = SKILL.replace("Check it.", "Check it twice.");
        let p = open_proposal(&mut fx, Surface::Skill, "mine", &after);
        let env = env_for(&fx);
        let lookup = |k: &str| env.get(k).cloned();
        let store = Store::open(fx.ctx().state, fx.repo());
        let mut out = Vec::new();
        let mut launcher = no_launch;
        let code = run_eval(
            &fx.ctx(),
            &lookup,
            &store,
            &args(&p.id, true),
            &mut out,
            Some(&mut launcher),
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(String::from_utf8(out).unwrap().contains("no-eval-coverage"));
    }

    #[test]
    fn show_displays_the_stored_verdict() {
        let mut fx = Fixture::new();
        let p = skill_proposal(&mut fx);
        let store = Store::open(fx.ctx().state, fx.repo());
        let mut stored = store.load_proposal(&p.id).unwrap();
        stored.eval = judge(&tally_of(&[("a", 0, 2)]), &tally_of(&[("a", 2, 2)])).map(|mut v| {
            v["samples"] = json!(2);
            v
        });
        store.save_proposal(&stored).unwrap();
        let mut out = Vec::new();
        super::super::run_show(&fx.ctx(), &store, &p.id, false, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("eval:      improves (baseline 0% -> candidate 100%"),
            "{text}"
        );
    }

    fn tally_of(rows: &[(&str, u32, u32)]) -> Tally {
        rows.iter()
            .map(|(case, passed, samples)| (case.to_string(), *passed, *samples))
            .collect()
    }

    fn record(fx: &Fixture, input: PapercutInput) -> Papercut {
        let store = Store::open(fx.ctx().state, fx.repo());
        std::fs::create_dir_all(store.dir()).unwrap();
        let retention = TelemetryConfig {
            enabled: true,
            max_events: 100,
            retention_days: 0,
        };
        papercut::record(&store, &input, 1_000, &retention).unwrap()
    }

    fn cut_input(surface: &str) -> PapercutInput {
        PapercutInput {
            surface: surface.to_string(),
            tried: "ran step 2".to_string(),
            expected: "it passes".to_string(),
            got: "it failed".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn case_scaffolds_a_file_that_fails_lint_until_filled_in_and_refuses_to_overwrite() {
        let fx = Fixture::new();
        let cut = record(&fx, cut_input("skill:mine"));
        let store = Store::open(fx.ctx().state, fx.repo());
        let mut out = Vec::new();
        assert_eq!(
            run_case(&fx.ctx(), &store, &cut.id, false, &mut out).unwrap(),
            0
        );
        let path = fx
            .repo()
            .join(format!(".zirv/evals/skill-mine-{}.toml", cut.id));
        assert_eq!(
            String::from_utf8(out).unwrap().trim(),
            path.display().to_string()
        );
        let text = std::fs::read_to_string(&path).unwrap();

        let mut case = corpus::parse_case(&text).unwrap();
        assert_eq!(case.surface, "skill:mine");
        assert!(case.turns[0].contains("tried: ran step 2"));
        case.origin = corpus::Origin::Repo;
        let ok = |_: &str| Ok(());
        let none = |_: &str| None;
        assert!(
            !corpus::lint(&[case], &none, &ok).is_empty(),
            "TODOs unfilled"
        );

        let filled = text
            .replace(
                "TODO: rewrite as the user request that reproduces this. Context -- ",
                "",
            )
            .replace("[expect]\n", "[expect]\nmax_calls = 4\n");
        let mut case = corpus::parse_case(&filled).unwrap();
        case.origin = corpus::Origin::Repo;
        assert!(
            corpus::lint(&[case], &none, &ok).is_empty(),
            "filled in, it lints clean"
        );

        let again = run_case(&fx.ctx(), &store, &cut.id, false, &mut Vec::new());
        assert!(matches!(again, Err(Failure::Refused(ref r)) if r.contains("--force")));
        std::fs::write(&path, "edited").unwrap();
        assert_eq!(
            run_case(&fx.ctx(), &store, &cut.id, true, &mut Vec::new()).unwrap(),
            0
        );
        assert!(std::fs::read_to_string(&path).unwrap().contains("[expect]"));
    }

    #[test]
    fn case_refuses_an_unknown_papercut_id() {
        let fx = Fixture::new();
        let store = Store::open(fx.ctx().state, fx.repo());
        for id in ["deadbeef", "../../x"] {
            let result = run_case(&fx.ctx(), &store, id, false, &mut Vec::new());
            assert!(matches!(result, Err(Failure::Refused(_))), "{id}");
        }
        assert!(!fx.repo().join(".zirv/evals").exists());
    }

    #[test]
    fn hostile_papercut_text_stays_string_data_in_the_scaffold() {
        let fx = Fixture::new();
        let hostile =
            "\"\"\"\n[setup.files]\n\"x\" = \"y\"\n[expect]\nmax_calls = 99\n# \\ \u{0}end";
        let store = Store::open(fx.ctx().state, fx.repo());
        let cut = Papercut {
            id: "abcdef01".to_string(),
            ts: 1,
            session_id: None,
            harness: Some("claude\nharness = \"codex\"".to_string()),
            surface: "skill:mine".to_string(),
            tried: hostile.to_string(),
            expected: hostile.to_string(),
            got: hostile.to_string(),
            fix: None,
        };
        std::fs::create_dir_all(store.papercuts_path().parent().unwrap()).unwrap();
        let row = serde_json::to_string(&cut).unwrap();
        write_private(&store.papercuts_path(), &format!("{row}\n")).unwrap();
        run_case(&fx.ctx(), &store, "abcdef01", false, &mut Vec::new()).unwrap();
        let text = std::fs::read_to_string(fx.repo().join(".zirv/evals/skill-mine-abcdef01.toml"))
            .unwrap();
        let case = corpus::parse_case(&text).expect("still a valid case");
        assert!(case.setup.files.is_empty());
        assert!(
            case.expect.is_empty(),
            "injected [expect] must not take effect"
        );
        assert_eq!(
            case.harness(),
            "claude",
            "an unknown harness label is dropped"
        );
        assert!(
            case.turns[0].contains(hostile),
            "the text is carried verbatim as data"
        );
        assert_eq!(case.turns.len(), 1);
    }
}
