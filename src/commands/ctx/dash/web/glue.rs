//! The two halves that connect the web UI to the dashboard: the loop copies plain data out of its
//! seats ([`overview_input`]), and a builder thread turns that, plus a few disk reads about
//! foreign sessions, into the overview document the server hands out.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::super::super::attention;
use super::super::super::graph_steps;
use super::super::super::sessions::{self, Liveness};
use super::super::super::snapshot::redact_text;
use super::super::facts_cache::FactsCache;
use super::super::pane::PaneState;
use super::super::seats::DashSeat;
use super::StateDir;
use super::bridge::{Bridge, Wait};
use super::transcript::transcript_for;
use super::view::{
    ApprovalIn, AttentionIn, Enrichment, ForeignIn, OverviewInput, PaneIn, SeatIn, WorkflowIn,
    build,
};

/// More foreign sessions than this are not listed (the oldest are cut).
const MAX_FOREIGN: usize = 200;
/// Live foreign sessions whose transcript is tailed for a "now" line, per rebuild.
const MAX_ACTIVITY_READS: usize = 24;
const REPO_WEB_TTL: Duration = Duration::from_secs(30);
const ACTIVITY_TTL: Duration = Duration::from_secs(5);
const REBUILD_EVERY: Duration = Duration::from_secs(2);
const ACTIVITY_CHARS: usize = 140;

fn clip(text: &str, max: usize) -> String {
    let line = redact_text(text.lines().next().unwrap_or_default().trim());
    match line.char_indices().nth(max) {
        Some((at, _)) => format!("{}\u{2026}", line.get(..at).unwrap_or_default()),
        None => line,
    }
}

/// Copies what the overview shows out of the seats, the facts cache and the approvals hub.
pub(in crate::commands::ctx::dash) fn overview_input(
    seats: &[DashSeat<'_>],
    active: usize,
    facts: &FactsCache,
    approvals: Option<&super::super::super::approvals::Hub>,
    now: u64,
) -> OverviewInput {
    let own: std::collections::HashSet<&str> = seats
        .iter()
        .flat_map(|seat| seat.panes.iter().map(|p| p.short()))
        .collect();
    // A seat whose config turned the web UI off is invisible here; its panes still count as own
    // above, so the registry does not list them again as foreign sessions.
    let seat_rows: Vec<SeatIn> =
        seats
            .iter()
            .enumerate()
            .filter(|(_, seat)| seat.cfg.dash.web)
            .map(|(index, seat)| SeatIn {
                key: seat.short.clone(),
                name: seat
                    .repo
                    .file_name()
                    .map_or_else(|| "?".to_string(), |n| n.to_string_lossy().into_owned()),
                agent: seat.harness_label.clone(),
                active: index == active,
                panes: seat
                    .panes
                    .iter()
                    .map(|pane| {
                        let short = pane.short();
                        PaneIn {
                            short: short.to_string(),
                            title: clip(pane.title(), 80),
                            agent: pane.agent().to_string(),
                            role: pane.role().label().to_string(),
                            state: match pane.state() {
                                PaneState::Working => "working",
                                PaneState::Idle => "idle",
                                PaneState::Ended(_) => "ended",
                            },
                            attention: facts.disk.attention.get(short).map(|status| AttentionIn {
                                label: attention::project(status).label().to_string(),
                                reason: clip(&attention::reason(status), ACTIVITY_CHARS),
                            }),
                            activity: clip(&pane.last_line(), ACTIVITY_CHARS),
                            workflow: facts.disk.workflow_by_session.get(short).map(|w| {
                                WorkflowIn {
                                    kind: w.kind.clone(),
                                    step: w.step.clone(),
                                    index: w.index,
                                    total: w.total,
                                }
                            }),
                            parent: pane
                                .parent_session()
                                .map(|p| p.chars().take(8).collect::<String>()),
                            unread_mail: facts.disk.mail_by_session.get(short).map_or(0, |m| m.0),
                            rot: facts.disk.scores.get(short).map(|(score, _)| *score),
                        }
                    })
                    .collect(),
            })
            .collect();
    let mut foreign: Vec<ForeignIn> = facts
        .registry
        .iter()
        .filter(|(record, liveness)| {
            *liveness == Liveness::Live && !own.contains(record.short.as_str())
        })
        .map(|(record, _)| ForeignIn {
            short: record.short.clone(),
            agent: record.agent.clone(),
            repo: record.repo.display().to_string(),
            verb: record.verb.as_str().to_string(),
            role: record.role.clone(),
            pid: record.pid,
            owner_pid: record.owner_pid,
            started_at: record.started_at,
        })
        .collect();
    foreign.sort_by_key(|f| std::cmp::Reverse(f.started_at));
    foreign.truncate(MAX_FOREIGN);
    let approvals = approvals
        .map(|hub| {
            visible_approvals(
                hub.items().iter().map(|item| (item.conn, &item.request)),
                &seat_rows,
            )
        })
        .unwrap_or_default();
    OverviewInput {
        host_pid: std::process::id(),
        now,
        seats: seat_rows,
        foreign,
        approvals,
    }
}

/// Held approvals, only for panes the overview shows: a seat with the web UI off lists none.
fn visible_approvals<'a>(
    held: impl Iterator<Item = (u64, &'a super::super::super::approvals::Request)>,
    seats: &[SeatIn],
) -> Vec<ApprovalIn> {
    let visible: std::collections::HashSet<&str> = seats
        .iter()
        .flat_map(|seat| seat.panes.iter().map(|p| p.short.as_str()))
        .collect();
    held.filter(|(_, request)| visible.contains(request.short.as_str()))
        .map(|(conn, request)| ApprovalIn {
            conn,
            short: request.short.clone(),
            tool: request.tool.clone(),
            preview: clip(&request.preview, 200),
            released: request.released,
        })
        .collect()
}

/// Whether the repo's own config leaves the web UI on. Only the repo layer is read (`dash.web`
/// there can only turn it off); an unreadable or unparsable file shows the session as before.
fn repo_web_enabled(repo: &str) -> bool {
    let path = std::path::Path::new(repo).join(".zirv").join("ctx.toml");
    let Ok(text) = std::fs::read_to_string(path) else {
        return true;
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return true;
    };
    table
        .get("dash")
        .and_then(|dash| dash.get("web"))
        .and_then(toml::Value::as_bool)
        != Some(false)
}

/// `input` without the foreign sessions of repos that turned the web UI off. `web_on` is asked
/// once per distinct repo per call.
fn without_web_off_repos(
    input: &OverviewInput,
    web_on: &mut dyn FnMut(&str) -> bool,
) -> OverviewInput {
    let mut asked: HashMap<String, bool> = HashMap::new();
    let mut shown = input.clone();
    shown.foreign.retain(|session| {
        *asked
            .entry(session.repo.clone())
            .or_insert_with(|| web_on(&session.repo))
    });
    shown
}

/// Foreign-session facts read from disk, cached briefly so a rebuild stays cheap.
struct Reader {
    state: StateDir,
    activity: HashMap<String, (Instant, Option<String>)>,
    repo_web: HashMap<String, (Instant, bool)>,
}

impl Reader {
    /// `repo_web_enabled`, remembered for a while: the config files are not re-read every rebuild.
    fn repo_web(&mut self, repo: &str) -> bool {
        let now = Instant::now();
        if let Some((at, on)) = self.repo_web.get(repo)
            && now.saturating_duration_since(*at) < REPO_WEB_TTL
        {
            return *on;
        }
        let on = repo_web_enabled(repo);
        self.repo_web.insert(repo.to_string(), (now, on));
        on
    }

    fn activity(&mut self, short: &str, budget: &mut usize) -> Option<String> {
        let now = Instant::now();
        if let Some((at, text)) = self.activity.get(short)
            && now.saturating_duration_since(*at) < ACTIVITY_TTL
        {
            return text.clone();
        }
        if *budget == 0 {
            return self.activity.get(short).and_then(|(_, text)| text.clone());
        }
        *budget -= 1;
        let text = sessions::load_record(&self.state, short)
            .and_then(|record| transcript_for(&self.state, &record))
            .and_then(|(path, _)| graph_steps::latest(&path).pop())
            .map(|step| clip(&format!("{}({})", step.tool, step.arg), ACTIVITY_CHARS));
        self.activity.insert(short.to_string(), (now, text.clone()));
        text
    }
}

/// Rebuilds the overview whenever the loop publishes new inputs, and every couple of seconds
/// otherwise (ages and foreign sessions move on their own). Ends when the bridge stops.
pub(super) fn spawn_builder(bridge: Arc<Bridge>, state: StateDir) {
    let _ = std::thread::Builder::new()
        .name("zirv-web-overview".to_string())
        .spawn(move || {
            let mut reader = Reader {
                state,
                activity: HashMap::new(),
                repo_web: HashMap::new(),
            };
            let mut seen = 0;
            let mut latest: Option<Arc<OverviewInput>> = None;
            loop {
                match bridge.next_input(seen, REBUILD_EVERY) {
                    Wait::Stopped => return,
                    Wait::New(version, input) => {
                        seen = version;
                        latest = input;
                    }
                    Wait::Timeout => {}
                }
                let Some(input) = latest.as_ref() else {
                    continue;
                };
                let shown = without_web_off_repos(input, &mut |repo| reader.repo_web(repo));
                let mut budget = MAX_ACTIVITY_READS;
                let json = build(&shown, &mut |short: &str| Enrichment {
                    attention: {
                        let status = attention::load(&reader.state, short);
                        Some(AttentionIn {
                            label: attention::project(&status).label().to_string(),
                            reason: clip(&attention::reason(&status), ACTIVITY_CHARS),
                        })
                    },
                    activity: reader.activity(short, &mut budget),
                });
                bridge.set_overview(json);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn foreign(short: &str, repo: &str) -> ForeignIn {
        ForeignIn {
            short: short.to_string(),
            agent: "claude".to_string(),
            repo: repo.to_string(),
            verb: "wrap".to_string(),
            role: None,
            pid: 1,
            owner_pid: None,
            started_at: 0,
        }
    }

    #[test]
    fn a_foreign_session_in_a_web_off_repo_is_not_listed() {
        let off = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(off.path().join(".zirv")).expect("mkdir");
        std::fs::write(off.path().join(".zirv/ctx.toml"), "[dash]\nweb = false\n").expect("write");
        let on = tempfile::tempdir().expect("tempdir");
        let broken = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(broken.path().join(".zirv")).expect("mkdir");
        std::fs::write(broken.path().join(".zirv/ctx.toml"), "[dash\nweb = ").expect("write");
        let (off, on, broken) = (
            off.path().display().to_string(),
            on.path().display().to_string(),
            broken.path().display().to_string(),
        );
        let input = OverviewInput {
            foreign: vec![
                foreign("offoffoff", &off),
                foreign("onononon", &on),
                foreign("brokenbrk", &broken),
                foreign("offagain1", &off),
            ],
            ..OverviewInput::default()
        };
        let mut asked: Vec<String> = Vec::new();
        let shown = without_web_off_repos(&input, &mut |repo| {
            asked.push(repo.to_string());
            repo_web_enabled(repo)
        });
        let shorts: Vec<&str> = shown.foreign.iter().map(|f| f.short.as_str()).collect();
        assert_eq!(
            shorts,
            vec!["onononon", "brokenbrk"],
            "unreadable config shows the session"
        );
        assert_eq!(asked.len(), 3, "once per distinct repo: {asked:?}");
    }

    #[test]
    fn a_web_off_seats_approvals_are_not_listed() {
        use super::super::super::super::approvals::Request;
        let pane = |short: &str| PaneIn {
            short: short.to_string(),
            title: String::new(),
            agent: "claude".to_string(),
            role: String::new(),
            state: "idle",
            attention: None,
            activity: String::new(),
            workflow: None,
            parent: None,
            unread_mail: 0,
            rot: None,
        };
        // Only the web-on seat's pane is among the visible rows; the web-off seat's pane is not.
        let seats = vec![SeatIn {
            key: "seat0001".to_string(),
            name: "on".to_string(),
            agent: "claude".to_string(),
            active: true,
            panes: vec![pane("aaaa1111")],
        }];
        let on = Request::new("aaaa1111", "Bash", "ls", "ls", 1);
        let off = Request::new("bbbb2222", "Bash", "rm -rf /tmp/x", "rm -rf /tmp/x", 1);
        let listed = visible_approvals([(1, &on), (2, &off)].into_iter(), &seats);
        let shorts: Vec<&str> = listed.iter().map(|a| a.short.as_str()).collect();
        assert_eq!(shorts, vec!["aaaa1111"]);
    }
}
