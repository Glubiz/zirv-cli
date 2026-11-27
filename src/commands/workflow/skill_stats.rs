//! `zirv skill stats`: what each skill's activations look like next to the
//! sessions they happened in.
//!
//! The aggregation ([`aggregate_skill_stats`], [`skill_snapshot`]) is pure
//! over an explicit [`StatsInput`]; [`load_stats_data`] and [`run`] own the
//! I/O. Every measure is CORRELATIONAL: a skill loaded in sessions that went
//! well is not thereby the reason they went well. Each rate and mean carries
//! its sample size, and is withheld below [`MIN_RATE_SAMPLES`].

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Args;
use serde::{Deserialize, Serialize};

use super::engine::WorkflowStatus;
use super::outcomes::{OutcomeKind, OutcomeRow};
use super::telemetry::{TelemetryEvent, TelemetryKind};
use crate::commands::ctx::CtxResult;
use crate::commands::ctx::state::{StateDir, now_secs, repo_slug};

/// A rate or mean over fewer samples than this is reported as insufficient data.
pub const MIN_RATE_SAMPLES: usize = 5;
pub const DEFAULT_WINDOW_DAYS: u64 = 30;
const CO_USE_LIMIT: usize = 3;
const UNKNOWN: &str = "unknown";

/// The fields of a papercut row (`zirv improve papercut`) the stats read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PapercutRef {
    pub ts: u64,
    #[serde(default)]
    pub session_id: Option<String>,
    pub surface: String,
}

/// Read `<state>/improve/<repo slug>/papercuts.jsonl`. A missing file is no
/// papercuts; a line that does not carry the three fields is skipped.
pub fn load_papercut_refs(state: &StateDir, repo: &Path) -> Vec<PapercutRef> {
    let path = state
        .root()
        .join("improve")
        .join(repo_slug(repo))
        .join("papercuts.jsonl");
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// `since <= timestamp`, and `timestamp < until` when an end is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsWindow {
    pub since: u64,
    pub until: Option<u64>,
}

impl StatsWindow {
    pub fn last_days(now: u64, days: u64) -> Self {
        Self {
            since: now.saturating_sub(days.saturating_mul(86_400)),
            until: None,
        }
    }

    fn contains(&self, timestamp: u64) -> bool {
        timestamp >= self.since && self.until.is_none_or(|until| timestamp < until)
    }
}

/// Everything the aggregation reads, already loaded.
#[derive(Debug, Clone, Copy)]
pub struct StatsInput<'a> {
    /// Telemetry events; only `SkillActivated` ones are counted.
    pub activations: &'a [TelemetryEvent],
    /// Outcome rows, joined to a skill by session id or workflow id.
    pub outcomes: &'a [OutcomeRow],
    /// Cost in micro-dollars per session id.
    pub session_costs: &'a BTreeMap<String, u64>,
    pub papercuts: &'a [PapercutRef],
    /// Skill ids in the resolved registry, for the unused list.
    pub registry_ids: &'a [String],
}

/// `hits` out of `n`; `rate` is withheld below [`MIN_RATE_SAMPLES`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Rate {
    pub hits: usize,
    pub n: usize,
    pub rate: Option<f64>,
}

impl Rate {
    pub fn new(hits: usize, n: usize) -> Self {
        Self {
            hits,
            n,
            rate: (n >= MIN_RATE_SAMPLES).then(|| hits as f64 / n as f64),
        }
    }
}

/// `total` over `n` samples; `mean` is withheld below [`MIN_RATE_SAMPLES`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Mean {
    pub total: u64,
    pub n: usize,
    pub mean: Option<f64>,
}

impl Mean {
    pub fn new(total: u64, n: usize) -> Self {
        Self {
            total,
            n,
            mean: (n >= MIN_RATE_SAMPLES).then(|| total as f64 / n as f64),
        }
    }
}

/// One skill's (or one skill version's) measures over a window. Stored as the
/// apply-time baseline of an improvement, so it round-trips through JSON.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillMeasures {
    pub activations: usize,
    /// Reach: distinct sessions that activated it.
    pub sessions: usize,
    /// Activations recorded without a session id; they join to nothing.
    pub unattributed_activations: usize,
    pub first_seen: Option<u64>,
    pub last_seen: Option<u64>,
    pub papercuts: usize,
    pub latest_papercut: Option<u64>,
    /// Workflow outcome rows joined through a session id or workflow id.
    pub joined_outcomes: usize,
    /// Share of joined workflows whose verification passed on the first attempt.
    pub verification_first_attempt: Rate,
    /// Share of joined workflows that reached `completed`.
    pub completed: Rate,
    pub review_rounds: Mean,
    /// Micro-dollars per session, over the sessions that have a known cost.
    pub session_cost_micros: Mean,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CoUse {
    pub skill_id: String,
    pub sessions: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VersionStats {
    pub content_hash: String,
    #[serde(flatten)]
    pub measures: SkillMeasures,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SkillStats {
    pub id: String,
    /// False for a skill that was activated in the window but is no longer in the registry.
    pub registered: bool,
    #[serde(flatten)]
    pub measures: SkillMeasures,
    pub sources: BTreeMap<String, usize>,
    pub surfaces: BTreeMap<String, usize>,
    /// The skills most often loaded in the same session, at most three.
    pub co_use: Vec<CoUse>,
    /// Per content hash, oldest first: the before/after split of an edit.
    pub versions: Vec<VersionStats>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SkillStatsReport {
    pub window: StatsWindow,
    /// Most activated first.
    pub skills: Vec<SkillStats>,
    /// Registry skills with no activation in the window.
    pub unused: Vec<String>,
}

fn windowed_activations<'a>(
    input: &StatsInput<'a>,
    window: StatsWindow,
) -> BTreeMap<&'a str, Vec<&'a TelemetryEvent>> {
    let mut by_skill: BTreeMap<&str, Vec<&TelemetryEvent>> = BTreeMap::new();
    for event in input.activations {
        if event.kind != TelemetryKind::SkillActivated || !window.contains(event.timestamp) {
            continue;
        }
        let Some(id) = event.skill_id.as_deref() else {
            continue;
        };
        by_skill.entry(id).or_default().push(event);
    }
    by_skill
}

/// A version's papercuts are the skill's papercuts filed from a session that loaded that version.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PapercutScope {
    Skill,
    JoinedSessions,
}

fn measures(
    skill_id: &str,
    events: &[&TelemetryEvent],
    input: &StatsInput<'_>,
    window: StatsWindow,
    papercut_scope: PapercutScope,
) -> SkillMeasures {
    let sessions: BTreeSet<&str> = events
        .iter()
        .filter_map(|event| event.session_id.as_deref())
        .collect();
    let workflows: BTreeSet<&str> = events
        .iter()
        .filter_map(|event| event.workflow_id.as_deref())
        .filter(|id| !id.is_empty())
        .collect();

    let surface = format!("skill:{skill_id}");
    let papercuts: Vec<&PapercutRef> = input
        .papercuts
        .iter()
        .filter(|papercut| papercut.surface == surface && window.contains(papercut.ts))
        .filter(|papercut| {
            papercut_scope == PapercutScope::Skill
                || papercut
                    .session_id
                    .as_deref()
                    .is_some_and(|session| sessions.contains(session))
        })
        .collect();

    // A direct row records only that a session ran; it carries no workflow verdict.
    let outcomes: Vec<&OutcomeRow> = input
        .outcomes
        .iter()
        .filter(|row| row.kind == OutcomeKind::Workflow)
        .filter(|row| {
            row.session
                .as_deref()
                .is_some_and(|session| sessions.contains(session))
                || workflows.contains(row.workflow_id.as_str())
        })
        .collect();
    let verified: Vec<bool> = outcomes
        .iter()
        .filter_map(|row| row.verification_first_attempt)
        .collect();
    let costs: Vec<u64> = sessions
        .iter()
        .filter_map(|session| input.session_costs.get(*session).copied())
        .collect();

    SkillMeasures {
        activations: events.len(),
        sessions: sessions.len(),
        unattributed_activations: events
            .iter()
            .filter(|event| event.session_id.is_none())
            .count(),
        first_seen: events.iter().map(|event| event.timestamp).min(),
        last_seen: events.iter().map(|event| event.timestamp).max(),
        papercuts: papercuts.len(),
        latest_papercut: papercuts.iter().map(|papercut| papercut.ts).max(),
        joined_outcomes: outcomes.len(),
        verification_first_attempt: Rate::new(
            verified.iter().filter(|passed| **passed).count(),
            verified.len(),
        ),
        completed: Rate::new(
            outcomes
                .iter()
                .filter(|row| row.terminal == WorkflowStatus::Completed)
                .count(),
            outcomes.len(),
        ),
        review_rounds: Mean::new(
            outcomes
                .iter()
                .map(|row| u64::from(row.review_rounds))
                .sum(),
            outcomes.len(),
        ),
        session_cost_micros: Mean::new(costs.iter().sum(), costs.len()),
    }
}

/// One skill's measures for `window`: the baseline an improvement stores at
/// apply time and later compares with the since-apply window. All zero for a
/// skill with no activation in the window.
pub fn skill_snapshot(
    input: &StatsInput<'_>,
    window: StatsWindow,
    skill_id: &str,
) -> SkillMeasures {
    let by_skill = windowed_activations(input, window);
    let events = by_skill.get(skill_id).map_or(&[][..], Vec::as_slice);
    measures(skill_id, events, input, window, PapercutScope::Skill)
}

fn count_by<'a>(
    events: &[&'a TelemetryEvent],
    field: impl Fn(&'a TelemetryEvent) -> Option<&'a str>,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for event in events {
        *counts
            .entry(field(event).unwrap_or(UNKNOWN).to_string())
            .or_default() += 1;
    }
    counts
}

/// Per-skill measures over `window`, plus the registry skills nobody loaded.
pub fn aggregate_skill_stats(input: &StatsInput<'_>, window: StatsWindow) -> SkillStatsReport {
    let by_skill = windowed_activations(input, window);
    let mut skills_by_session: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (id, events) in &by_skill {
        for session in events
            .iter()
            .filter_map(|event| event.session_id.as_deref())
        {
            skills_by_session.entry(session).or_default().insert(id);
        }
    }

    let mut skills: Vec<SkillStats> = by_skill
        .iter()
        .map(|(id, events)| {
            let mut co_loaded: BTreeMap<&str, usize> = BTreeMap::new();
            for others in skills_by_session
                .values()
                .filter(|loaded| loaded.contains(id))
            {
                for other in others.iter().filter(|other| *other != id) {
                    *co_loaded.entry(other).or_default() += 1;
                }
            }
            let mut co_use: Vec<CoUse> = co_loaded
                .into_iter()
                .map(|(skill_id, sessions)| CoUse {
                    skill_id: skill_id.to_string(),
                    sessions,
                })
                .collect();
            co_use.sort_by(|a, b| {
                b.sessions
                    .cmp(&a.sessions)
                    .then_with(|| a.skill_id.cmp(&b.skill_id))
            });
            co_use.truncate(CO_USE_LIMIT);

            let mut by_version: BTreeMap<&str, Vec<&TelemetryEvent>> = BTreeMap::new();
            for event in events {
                by_version
                    .entry(event.skill_content_hash.as_deref().unwrap_or(UNKNOWN))
                    .or_default()
                    .push(event);
            }
            let mut versions: Vec<VersionStats> = by_version
                .into_iter()
                .map(|(content_hash, events)| VersionStats {
                    content_hash: content_hash.to_string(),
                    measures: measures(id, &events, input, window, PapercutScope::JoinedSessions),
                })
                .collect();
            versions.sort_by(|a, b| {
                a.measures
                    .first_seen
                    .cmp(&b.measures.first_seen)
                    .then_with(|| a.content_hash.cmp(&b.content_hash))
            });

            SkillStats {
                id: (*id).to_string(),
                registered: input.registry_ids.iter().any(|known| known == id),
                measures: measures(id, events, input, window, PapercutScope::Skill),
                sources: count_by(events, |event| event.skill_source.as_deref()),
                surfaces: count_by(events, |event| event.skill_surface.as_deref()),
                co_use,
                versions,
            }
        })
        .collect();
    skills.sort_by(|a, b| {
        b.measures
            .activations
            .cmp(&a.measures.activations)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut unused: Vec<String> = input
        .registry_ids
        .iter()
        .filter(|id| !by_skill.contains_key(id.as_str()))
        .cloned()
        .collect();
    unused.sort();
    SkillStatsReport {
        window,
        skills,
        unused,
    }
}

/// The loaded inputs of one repository, owned.
#[derive(Debug, Clone, Default)]
pub struct StatsData {
    pub activations: Vec<TelemetryEvent>,
    pub outcomes: Vec<OutcomeRow>,
    pub session_costs: BTreeMap<String, u64>,
    pub papercuts: Vec<PapercutRef>,
}

impl StatsData {
    pub fn input<'a>(&'a self, registry_ids: &'a [String]) -> StatsInput<'a> {
        StatsInput {
            activations: &self.activations,
            outcomes: &self.outcomes,
            session_costs: &self.session_costs,
            papercuts: &self.papercuts,
            registry_ids,
        }
    }
}

/// Load this repository's telemetry, outcome rows and papercuts.
///
/// Session cost is the sum of `cost_micros` over the repository's workflow
/// telemetry events that name the session: the one source already on disk per
/// session. It covers priced workflow phases only, never a whole transcript
/// (`session_spend` re-reads transcripts and is too slow to run per session).
pub fn load_stats_data(state: &StateDir, repo: &Path) -> CtxResult<StatsData> {
    let events = super::telemetry::list(state, repo)?;
    let mut session_costs: BTreeMap<String, u64> = BTreeMap::new();
    for event in &events {
        if let (Some(session), Some(cost)) = (&event.session_id, event.cost_micros) {
            let total = session_costs.entry(session.clone()).or_default();
            *total = total.saturating_add(cost);
        }
    }
    Ok(StatsData {
        activations: events
            .into_iter()
            .filter(|event| event.kind == TelemetryKind::SkillActivated)
            .collect(),
        outcomes: super::outcomes::read_all(state),
        session_costs,
        papercuts: load_papercut_refs(state, repo),
    })
}

#[derive(Debug, Args)]
pub struct SkillStatsArgs {
    /// Report only this skill; every activated skill otherwise.
    pub id: Option<String>,
    /// Window length in days, ending now. Defaults to `improve.window_days`.
    #[arg(long, value_name = "DAYS")]
    pub since: Option<u64>,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    /// Ignore operator-global and repository-provided skills.
    #[arg(long)]
    pub built_in_only: bool,
    /// Repository root; defaults to the current directory.
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

fn day(timestamp: Option<u64>) -> String {
    timestamp
        .and_then(|secs| i64::try_from(secs).ok())
        .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0))
        .map_or_else(|| "-".to_string(), |at| at.format("%Y-%m-%d").to_string())
}

fn rate_text(rate: &Rate) -> String {
    match rate.rate {
        Some(value) => format!("{:.0}% (n={})", value * 100.0, rate.n),
        None => format!("insufficient data (n={})", rate.n),
    }
}

fn mean_text(mean: &Mean, render: impl Fn(f64) -> String) -> String {
    match mean.mean {
        Some(value) => format!("{} (n={})", render(value), mean.n),
        None => format!("insufficient data (n={})", mean.n),
    }
}

fn outcome_text(measures: &SkillMeasures) -> String {
    format!(
        "verification first-attempt {}; completed {}; mean review rounds {}; mean session cost {}",
        rate_text(&measures.verification_first_attempt),
        rate_text(&measures.completed),
        mean_text(&measures.review_rounds, |value| format!("{value:.1}")),
        mean_text(&measures.session_cost_micros, |value| {
            crate::commands::ctx::price::format_usd(value as u64, false)
        }),
    )
}

fn counts_text(counts: &BTreeMap<String, usize>) -> String {
    counts
        .iter()
        .map(|(name, count)| format!("{name} {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn write_skill(writer: &mut impl Write, skill: &SkillStats) -> CtxResult<()> {
    let measures = &skill.measures;
    writeln!(
        writer,
        "{}{}",
        skill.id,
        if skill.registered {
            ""
        } else {
            " (not in the registry)"
        }
    )?;
    writeln!(
        writer,
        "  usage: {} activations, {} sessions, {} without a session id",
        measures.activations, measures.sessions, measures.unattributed_activations
    )?;
    writeln!(
        writer,
        "  sources: {}; surfaces: {}",
        counts_text(&skill.sources),
        counts_text(&skill.surfaces)
    )?;
    if !skill.co_use.is_empty() {
        let co_use: Vec<String> = skill
            .co_use
            .iter()
            .map(|other| format!("{} ({} sessions)", other.skill_id, other.sessions))
            .collect();
        writeln!(writer, "  co-use: {}", co_use.join(", "))?;
    }
    writeln!(
        writer,
        "  papercuts: {} (latest {})",
        measures.papercuts,
        day(measures.latest_papercut)
    )?;
    writeln!(
        writer,
        "  outcomes ({} joined workflows): {}",
        measures.joined_outcomes,
        outcome_text(measures)
    )?;
    for version in &skill.versions {
        let measures = &version.measures;
        writeln!(
            writer,
            "  version {}: {} activations, {} sessions, {} to {}, {} papercuts; {}",
            &version.content_hash[..version.content_hash.len().min(12)],
            measures.activations,
            measures.sessions,
            day(measures.first_seen),
            day(measures.last_seen),
            measures.papercuts,
            outcome_text(measures)
        )?;
    }
    Ok(())
}

/// `zirv skill stats [<id>] [--since <days>] [--json]`.
pub fn run(args: &SkillStatsArgs, writer: &mut impl Write) -> CtxResult<i32> {
    let registry = super::skill::registry(args.repo.as_deref(), args.built_in_only)?;
    super::skill::report_warnings(&registry);
    let repo = match args.repo.as_deref() {
        Some(repo) => repo.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let state = StateDir::resolve(&|key| std::env::var(key).ok())?;
    let days = args.since.unwrap_or_else(|| {
        crate::commands::ctx::config::CtxConfig::load(
            &repo,
            &crate::commands::ctx::config::env_from_process(),
        )
        .map_or(DEFAULT_WINDOW_DAYS, |cfg| cfg.improve.window_days)
    });
    let data = load_stats_data(&state, &repo)?;
    let registry_ids: Vec<String> = registry
        .list()
        .map(|skill| skill.manifest.id.clone())
        .collect();
    let mut report = aggregate_skill_stats(
        &data.input(&registry_ids),
        StatsWindow::last_days(now_secs(), days),
    );
    if let Some(id) = &args.id {
        let id = super::skill_tools::strip_host_prefix(id);
        registry.get(id)?;
        report.skills.retain(|skill| skill.id == id);
        report.unused.retain(|unused| unused == id);
    }
    if args.json {
        serde_json::to_writer_pretty(&mut *writer, &report)?;
        writeln!(writer)?;
        return Ok(0);
    }
    writeln!(
        writer,
        "skill stats, last {} days. Measures are correlational: they describe the sessions a \
         skill was loaded in, not what the skill caused. Session cost counts priced workflow \
         events only.",
        days
    )?;
    for skill in &report.skills {
        write_skill(writer, skill)?;
    }
    if !report.unused.is_empty() {
        writeln!(
            writer,
            "unused in this window ({}): {}",
            report.unused.len(),
            report.unused.join(", ")
        )?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::ctx::attribution::Attribution;
    use crate::commands::workflow::classify::{Complexity, RiskBand};
    use crate::commands::workflow::engine::WorkflowProfile;
    use crate::commands::workflow::outcomes::OUTCOME_SCHEMA_VERSION;

    const DAY: u64 = 86_400;
    const NOW: u64 = 100 * DAY;

    fn activation(skill: &str, hash: &str, session: Option<&str>, ts: u64) -> TelemetryEvent {
        let mut event = TelemetryEvent::new(TelemetryKind::SkillActivated);
        event.timestamp = ts;
        event.skill_id = Some(skill.to_string());
        event.skill_content_hash = Some(hash.to_string());
        event.skill_source = Some("built-in".to_string());
        event.skill_surface = Some("cli".to_string());
        event.session_id = session.map(str::to_string);
        event
    }

    fn outcome(session: &str, first_attempt: Option<bool>, rounds: u8) -> OutcomeRow {
        OutcomeRow {
            schema_version: OUTCOME_SCHEMA_VERSION,
            ts: NOW,
            workflow_id: format!("wf-{session}"),
            pack: "feature".into(),
            profile: WorkflowProfile::Standard,
            complexity: Complexity::Bounded,
            risk: RiskBand::Low,
            seat_tier: None,
            review_rounds: rounds,
            verification_first_attempt: first_attempt,
            verification_passed: first_attempt.map(|_| true),
            terminal: WorkflowStatus::Completed,
            duration_secs: 60,
            kind: OutcomeKind::Workflow,
            session: Some(session.to_string()),
            attribution: Attribution::default(),
            harness: None,
            model: None,
            effort: None,
            policy: None,
        }
    }

    fn papercut(surface: &str, session: Option<&str>, ts: u64) -> PapercutRef {
        PapercutRef {
            ts,
            session_id: session.map(str::to_string),
            surface: surface.to_string(),
        }
    }

    fn window() -> StatsWindow {
        StatsWindow::last_days(NOW, 30)
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    fn skill<'a>(report: &'a SkillStatsReport, id: &str) -> &'a SkillStats {
        report
            .skills
            .iter()
            .find(|skill| skill.id == id)
            .unwrap_or_else(|| panic!("no stats for {id}"))
    }

    #[test]
    fn activations_join_to_outcomes_costs_and_papercuts_by_session() {
        let sessions = ["s1", "s2", "s3", "s4", "s5"];
        let mut data = StatsData::default();
        for (index, session) in sessions.iter().enumerate() {
            data.activations
                .push(activation("review", "h1", Some(session), NOW - DAY));
            data.outcomes
                .push(outcome(session, Some(index < 3), index as u8));
            data.session_costs.insert((*session).to_string(), 1_000_000);
        }
        // Twice in one session is two activations and one session.
        data.activations
            .push(activation("review", "h1", Some("s1"), NOW - DAY));
        data.activations
            .push(activation("review", "h1", None, NOW - DAY));
        // Not joined: another session's outcome, a direct row, another skill's papercut.
        data.outcomes.push(outcome("elsewhere", Some(false), 9));
        let mut direct = outcome("s1", None, 0);
        direct.kind = OutcomeKind::Direct;
        data.outcomes.push(direct);
        data.session_costs
            .insert("elsewhere".to_string(), 99_000_000);
        data.papercuts = vec![
            papercut("skill:review", Some("s1"), NOW - 2 * DAY),
            papercut("skill:review", None, NOW - DAY),
            papercut("skill:tdd", Some("s1"), NOW - DAY),
            papercut("instructions", Some("s1"), NOW - DAY),
        ];
        let registry = ids(&["review"]);

        let report = aggregate_skill_stats(&data.input(&registry), window());
        let review = &skill(&report, "review").measures;
        assert_eq!(review.activations, 7);
        assert_eq!(review.sessions, 5);
        assert_eq!(review.unattributed_activations, 1);
        assert_eq!(review.papercuts, 2);
        assert_eq!(review.latest_papercut, Some(NOW - DAY));
        assert_eq!(review.joined_outcomes, 5);
        assert_eq!(review.verification_first_attempt, Rate::new(3, 5));
        assert_eq!(review.verification_first_attempt.rate, Some(0.6));
        assert_eq!(review.completed.rate, Some(1.0));
        assert_eq!(review.review_rounds.mean, Some(2.0));
        assert_eq!(review.session_cost_micros.mean, Some(1_000_000.0));
    }

    #[test]
    fn an_outcome_joins_through_the_activations_workflow_id_too() {
        let mut event = activation("review", "h1", Some("worker"), NOW - DAY);
        event.workflow_id = Some("wf-owner".to_string());
        let data = StatsData {
            activations: vec![event],
            // Recorded by the session that owns the workflow, not the one that loaded the skill.
            outcomes: vec![outcome("owner", Some(true), 1)],
            ..StatsData::default()
        };
        let registry = ids(&["review"]);
        let report = aggregate_skill_stats(&data.input(&registry), window());
        assert_eq!(skill(&report, "review").measures.joined_outcomes, 1);
    }

    #[test]
    fn co_use_lists_the_top_three_skills_loaded_in_the_same_session() {
        let mut data = StatsData::default();
        for (session, skills) in [
            ("s1", &["review", "tdd", "verify", "plan", "design"][..]),
            ("s2", &["review", "tdd", "verify"]),
            ("s3", &["review", "tdd"]),
            ("s4", &["design"]),
        ] {
            for id in skills {
                data.activations
                    .push(activation(id, "h1", Some(session), NOW - DAY));
            }
        }
        // No session id: never co-used with anything.
        data.activations
            .push(activation("simplify", "h1", None, NOW - DAY));
        let registry = ids(&[]);

        let report = aggregate_skill_stats(&data.input(&registry), window());
        let co_use: Vec<(&str, usize)> = skill(&report, "review")
            .co_use
            .iter()
            .map(|other| (other.skill_id.as_str(), other.sessions))
            .collect();
        assert_eq!(co_use, [("tdd", 3), ("verify", 2), ("design", 1)]);
        assert!(skill(&report, "simplify").co_use.is_empty());
    }

    #[test]
    fn versions_split_measures_by_content_hash_oldest_first() {
        let mut data = StatsData::default();
        for index in 0..5 {
            let old = format!("old{index}");
            let new = format!("new{index}");
            data.activations
                .push(activation("review", "h-old", Some(&old), NOW - 20 * DAY));
            data.activations
                .push(activation("review", "h-new", Some(&new), NOW - 2 * DAY));
            data.outcomes.push(outcome(&old, Some(index < 1), 3));
            data.outcomes.push(outcome(&new, Some(index < 4), 1));
        }
        data.papercuts = vec![
            papercut("skill:review", Some("old0"), NOW - 20 * DAY),
            papercut("skill:review", Some("old1"), NOW - 19 * DAY),
            papercut("skill:review", None, NOW - DAY),
        ];
        let registry = ids(&["review"]);

        let report = aggregate_skill_stats(&data.input(&registry), window());
        let review = skill(&report, "review");
        let hashes: Vec<&str> = review
            .versions
            .iter()
            .map(|version| version.content_hash.as_str())
            .collect();
        assert_eq!(hashes, ["h-old", "h-new"]);
        let (old, new) = (&review.versions[0].measures, &review.versions[1].measures);
        assert_eq!((old.activations, new.activations), (5, 5));
        assert_eq!(old.verification_first_attempt.rate, Some(0.2));
        assert_eq!(new.verification_first_attempt.rate, Some(0.8));
        assert_eq!(
            (old.review_rounds.mean, new.review_rounds.mean),
            (Some(3.0), Some(1.0))
        );
        assert_eq!(
            (old.first_seen, old.last_seen),
            (Some(NOW - 20 * DAY), Some(NOW - 20 * DAY))
        );
        // A papercut with no session counts for the skill, never for one version.
        assert_eq!((old.papercuts, new.papercuts), (2, 0));
        assert_eq!(review.measures.papercuts, 3);
        assert_eq!(review.measures.verification_first_attempt, Rate::new(5, 10));
    }

    #[test]
    fn a_rate_or_mean_under_five_samples_is_withheld_and_printed_as_insufficient() {
        let mut data = StatsData::default();
        for session in ["s1", "s2", "s3", "s4"] {
            data.activations
                .push(activation("review", "h1", Some(session), NOW - DAY));
            data.outcomes.push(outcome(session, Some(true), 2));
            data.session_costs.insert(session.to_string(), 500_000);
        }
        let registry = ids(&["review"]);
        let report = aggregate_skill_stats(&data.input(&registry), window());
        let review = &skill(&report, "review").measures;
        assert_eq!(
            review.verification_first_attempt,
            Rate {
                hits: 4,
                n: 4,
                rate: None
            }
        );
        assert_eq!(review.completed.rate, None);
        assert_eq!(
            review.review_rounds,
            Mean {
                total: 8,
                n: 4,
                mean: None
            }
        );
        assert_eq!(review.session_cost_micros.mean, None);

        let text = outcome_text(review);
        assert_eq!(text.matches("insufficient data (n=4)").count(), 4, "{text}");
        assert_eq!(rate_text(&Rate::new(3, 5)), "60% (n=5)");
    }

    #[test]
    fn registry_skills_with_no_activation_in_the_window_are_unused() {
        let data = StatsData {
            activations: vec![
                activation("review", "h1", Some("s1"), NOW - DAY),
                activation("tdd", "h1", Some("s1"), NOW - 40 * DAY),
                activation("retired", "h1", Some("s1"), NOW - DAY),
            ],
            ..StatsData::default()
        };
        let registry = ids(&["verify", "tdd", "review"]);

        let report = aggregate_skill_stats(&data.input(&registry), window());
        assert_eq!(report.unused, ["tdd", "verify"]);
        assert!(skill(&report, "review").registered);
        assert!(!skill(&report, "retired").registered);
    }

    #[test]
    fn skill_snapshot_is_one_skills_measures_for_the_given_window() {
        let mut data = StatsData::default();
        for index in 0..5 {
            let before = format!("before{index}");
            let after = format!("after{index}");
            data.activations
                .push(activation("review", "h-old", Some(&before), NOW - 20 * DAY));
            data.activations
                .push(activation("review", "h-new", Some(&after), NOW - 2 * DAY));
            data.outcomes.push(outcome(&before, Some(false), 2));
            data.outcomes.push(outcome(&after, Some(true), 0));
        }
        data.papercuts = vec![papercut("skill:review", None, NOW - 15 * DAY)];
        let registry = ids(&["review"]);
        let input = data.input(&registry);
        let applied_at = NOW - 10 * DAY;

        let baseline = skill_snapshot(
            &input,
            StatsWindow {
                since: NOW - 30 * DAY,
                until: Some(applied_at),
            },
            "review",
        );
        let since_apply = skill_snapshot(
            &input,
            StatsWindow {
                since: applied_at,
                until: None,
            },
            "review",
        );
        assert_eq!((baseline.activations, since_apply.activations), (5, 5));
        assert_eq!(baseline.verification_first_attempt.rate, Some(0.0));
        assert_eq!(since_apply.verification_first_attempt.rate, Some(1.0));
        assert_eq!((baseline.papercuts, since_apply.papercuts), (1, 0));

        let stored = serde_json::to_string(&baseline).expect("serialize");
        let restored: SkillMeasures = serde_json::from_str(&stored).expect("deserialize");
        assert_eq!(restored, baseline);
        assert_eq!(
            skill_snapshot(&input, window(), "never-loaded"),
            SkillMeasures::default()
        );
    }

    #[test]
    fn papercut_refs_load_from_the_improve_store_and_tolerate_a_missing_file() {
        let repo = tempfile::tempdir().expect("repo");
        let root = tempfile::tempdir().expect("state");
        let state = StateDir::from_root(root.path().to_path_buf());
        assert_eq!(load_papercut_refs(&state, repo.path()), Vec::new());

        let dir = root.path().join("improve").join(repo_slug(repo.path()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join("papercuts.jsonl"),
            concat!(
                r#"{"id":"a1b2c3d4","ts":10,"session_id":"s1","harness":"claude","surface":"skill:review","tried":"x","expected":"y","got":"z"}"#,
                "\n",
                r#"{"id":"e5f6a7b8","ts":20,"surface":"instructions","tried":"x","expected":"y","got":"z","fix":"w"}"#,
                "\nnot json\n",
                r#"{"id":"no-surface","ts":30}"#,
                "\n",
            ),
        )
        .expect("write");
        assert_eq!(
            load_papercut_refs(&state, repo.path()),
            [
                papercut("skill:review", Some("s1"), 10),
                papercut("instructions", None, 20),
            ]
        );
    }

    #[test]
    fn stats_data_loads_activations_and_sums_priced_events_per_session() {
        use crate::commands::workflow::telemetry::{TelemetryConfig, record};

        let repo = tempfile::tempdir().expect("repo");
        let root = tempfile::tempdir().expect("state");
        let state = StateDir::from_root(root.path().to_path_buf());
        let config = TelemetryConfig {
            enabled: true,
            max_events: 100,
            retention_days: 0,
        };
        let mut events = vec![activation("review", "h1", Some("s1"), NOW)];
        for cost in [300_000, 200_000] {
            let mut phase = TelemetryEvent::new(TelemetryKind::PhaseCompleted);
            phase.timestamp = NOW;
            phase.session_id = Some("s1".to_string());
            phase.cost_micros = Some(cost);
            events.push(phase);
        }
        for event in &events {
            record(&state, repo.path(), event, &config).expect("record");
        }

        let data = load_stats_data(&state, repo.path()).expect("load");
        assert_eq!(data.activations.len(), 1);
        assert_eq!(data.session_costs.get("s1"), Some(&500_000));
        assert!(data.papercuts.is_empty());
    }
}
