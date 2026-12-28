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
        .map(|(record, _)| foreign_row(record))
        .collect();
    foreign.sort_by_key(|f| std::cmp::Reverse(f.started_at));
    foreign.truncate(MAX_FOREIGN);
    let visible: std::collections::HashSet<&str> = seat_rows
        .iter()
        .flat_map(|seat| seat.panes.iter().map(|p| p.short.as_str()))
        .collect();
    let approvals = approvals
        .map(|hub| {
            visible_approvals(
                hub.items().iter().map(|item| (item.conn, &item.request)),
                &visible,
            )
        })
        .unwrap_or_default();
    OverviewInput {
        host_pid: std::process::id(),
        now,
        seats: seat_rows,
        foreign,
        approvals,
        intake: None,
    }
}

/// A session some other process owns, as the overview lists it.
fn foreign_row(record: &sessions::Record) -> ForeignIn {
    ForeignIn {
        short: record.short.clone(),
        agent: record.agent.clone(),
        repo: record.repo.display().to_string(),
        verb: record.verb.as_str().to_string(),
        role: record.role.clone(),
        pid: record.pid,
        owner_pid: record.owner_pid,
        started_at: record.started_at,
        control: false,
    }
}

/// The inputs of a host with no seats: the live registry. `own` is the hosting wrap session,
/// which this process controls itself; every other row has to be granted by its owner.
fn registry_input(state: &StateDir, host_pid: u32, own: &str, now: u64) -> OverviewInput {
    let mut foreign: Vec<ForeignIn> = sessions::list(state)
        .iter()
        .filter(|(_, liveness)| *liveness == Liveness::Live)
        .map(|(record, _)| ForeignIn {
            control: record.short == own,
            ..foreign_row(record)
        })
        .collect();
    // The own row first, so the cap never cuts it.
    foreign.sort_by_key(|f| std::cmp::Reverse((f.control, f.started_at)));
    foreign.truncate(MAX_FOREIGN);
    OverviewInput {
        host_pid,
        now,
        foreign,
        ..OverviewInput::default()
    }
}

/// The panes of seats with the web UI on: all another dashboard may see or act on.
pub(in crate::commands::ctx::dash) fn web_on_shorts(
    seats: &[DashSeat<'_>],
) -> std::collections::HashSet<String> {
    seats
        .iter()
        .filter(|seat| seat.cfg.dash.web)
        .flat_map(|seat| seat.panes.iter().map(|p| p.short().to_string()))
        .collect()
}

/// The held approvals of this dashboard's web-on panes as the JSON array the control socket feeds
/// to the hosting dashboard.
pub(in crate::commands::ctx::dash) fn approvals_json(
    seats: &[DashSeat<'_>],
    approvals: Option<&super::super::super::approvals::Hub>,
) -> String {
    let on = web_on_shorts(seats);
    let visible: std::collections::HashSet<&str> = on.iter().map(String::as_str).collect();
    let items = approvals
        .map(|hub| {
            visible_approvals(
                hub.items().iter().map(|item| (item.conn, &item.request)),
                &visible,
            )
        })
        .unwrap_or_default();
    serde_json::to_string(&items).unwrap_or_default()
}

/// Held approvals, only for panes the overview shows: a seat with the web UI off lists none.
fn visible_approvals<'a>(
    held: impl Iterator<Item = (u64, &'a super::super::super::approvals::Request)>,
    visible: &std::collections::HashSet<&str>,
) -> Vec<ApprovalIn> {
    held.filter(|(_, request)| visible.contains(request.short.as_str()))
        .map(|(conn, request)| ApprovalIn {
            conn,
            short: request.short.clone(),
            tool: request.tool.clone(),
            preview: clip(&request.preview, 200),
            released: request.released,
            command: request.command.clone(),
            cwd: request.cwd.clone(),
            reason: request.reason.clone(),
            outside_sandbox: request.outside_sandbox,
            digest: request.digest(),
            complete: request.web_allowable(),
        })
        .collect()
}

/// The most of a repo config the web layer reads; a larger file is ignored.
const MAX_REPO_CONFIG: u64 = 64 * 1024;

/// Reads a repo-owned file that may be hostile: never through a symlink, only a regular file, at
/// most `MAX_REPO_CONFIG` bytes, and without ever blocking on a FIFO. `None` for anything else.
fn read_untrusted_file(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?
    };
    #[cfg(not(unix))]
    let file = {
        let before = std::fs::symlink_metadata(path).ok()?;
        if !before.is_file() || before.file_type().is_symlink() {
            return None;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // FILE_ATTRIBUTE_REPARSE_POINT
            if before.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
        std::fs::File::open(path).ok()?
    };
    // The handle's own metadata (fstat on unix), so a swap after the open changes nothing.
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_REPO_CONFIG {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_REPO_CONFIG + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_REPO_CONFIG {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Whether the repo's own config leaves the web UI on. Only the repo layer is read (`dash.web`
/// there can only turn it off); an unreadable, oversized, symlinked, non-regular or unparsable
/// file shows the session as before.
fn repo_web_enabled(repo: &str) -> bool {
    let path = std::path::Path::new(repo).join(".zirv").join("ctx.toml");
    let Some(text) = read_untrusted_file(&path) else {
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

/// Keeps a feed for every other dashboard that owns a shown session, marks the sessions of the
/// ones that granted class A, and adds their held approvals (for their listed sessions only).
fn add_remote_control(shown: &mut OverviewInput, links: &Arc<super::forward::Links>) {
    let owners: std::collections::HashSet<u32> = shown
        .foreign
        .iter()
        .filter_map(|session| session.owner_pid)
        .filter(|owner| *owner != links.me())
        .collect();
    links.sync(&owners);
    for &owner in &owners {
        if !links.is_trusted(owner) {
            continue;
        }
        let mut listed = std::collections::HashSet::new();
        for session in shown
            .foreign
            .iter_mut()
            .filter(|session| session.owner_pid == Some(owner))
        {
            session.control = true;
            listed.insert(session.short.clone());
        }
        let listed: std::collections::HashSet<&str> = listed.iter().map(String::as_str).collect();
        let items = links.approvals_for(owner, &listed);
        shown.approvals.extend(items);
    }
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
/// `own` is set by a wrap host: nothing publishes to it, so each turn reads the registry here.
pub(super) fn spawn_builder(
    bridge: Arc<Bridge>,
    state: StateDir,
    links: Arc<super::forward::Links>,
    own: Option<String>,
) {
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
            // A wrap host has its first inputs at once.
            let mut wait = if own.is_some() {
                Duration::ZERO
            } else {
                REBUILD_EVERY
            };
            loop {
                match bridge.next_input(seen, wait) {
                    Wait::Stopped => return,
                    Wait::New(version, input) => {
                        seen = version;
                        latest = input;
                    }
                    Wait::Timeout => {}
                }
                wait = REBUILD_EVERY;
                if let Some(own) = &own {
                    latest = Some(Arc::new(registry_input(
                        &reader.state,
                        links.me(),
                        own,
                        super::super::super::state::now_secs(),
                    )));
                }
                let Some(input) = latest.as_ref() else {
                    continue;
                };
                let mut shown = without_web_off_repos(input, &mut |repo| reader.repo_web(repo));
                add_remote_control(&mut shown, &links);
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
            control: false,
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

    fn repo_with_config(write: impl FnOnce(&std::path::Path)) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join(".zirv")).expect("mkdir");
        write(&dir.path().join(".zirv/ctx.toml"));
        let repo = dir.path().display().to_string();
        (dir, repo)
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_repo_config_is_ignored() {
        let (dir, repo) = repo_with_config(|link| {
            let target = link.with_file_name("real.toml");
            std::fs::write(&target, "[dash]\nweb = false\n").expect("write");
            std::os::unix::fs::symlink(&target, link).expect("symlink");
        });
        assert!(
            repo_web_enabled(&repo),
            "a symlinked config shows the session"
        );
        // The same text as a regular file does hide it.
        std::fs::remove_file(dir.path().join(".zirv/ctx.toml")).expect("rm");
        std::fs::copy(
            dir.path().join(".zirv/real.toml"),
            dir.path().join(".zirv/ctx.toml"),
        )
        .expect("copy");
        assert!(!repo_web_enabled(&repo));
    }

    #[test]
    fn an_oversized_repo_config_is_ignored() {
        let (_dir, repo) = repo_with_config(|path| {
            let mut text = "[dash]\nweb = false\n".to_string();
            text.push_str(&"# padding\n".repeat(8 * 1024));
            assert!(text.len() as u64 > MAX_REPO_CONFIG);
            std::fs::write(path, text).expect("write");
        });
        assert!(repo_web_enabled(&repo), "over 64 KiB shows the session");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_repo_config_never_blocks() {
        let (dir, repo) = repo_with_config(|path| {
            let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).expect("cstr");
            // SAFETY: `c` is a valid NUL-terminated path for the call.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(repo_web_enabled(&repo));
        });
        let shown = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the check must return, not block on the FIFO");
        assert!(shown, "a FIFO config shows the session");
        drop(dir);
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
        let seats = [SeatIn {
            key: "seat0001".to_string(),
            name: "on".to_string(),
            agent: "claude".to_string(),
            active: true,
            panes: vec![pane("aaaa1111")],
        }];
        let on = Request::new("aaaa1111", "Bash", "ls", "ls", 1);
        let off = Request::new("bbbb2222", "Bash", "rm -rf /tmp/x", "rm -rf /tmp/x", 1);
        let visible = seats
            .iter()
            .flat_map(|seat| seat.panes.iter().map(|p| p.short.as_str()))
            .collect();
        let listed = visible_approvals([(1, &on), (2, &off)].into_iter(), &visible);
        let shorts: Vec<&str> = listed.iter().map(|a| a.short.as_str()).collect();
        assert_eq!(shorts, vec!["aaaa1111"]);
    }

    fn register(
        state: &StateDir,
        session: &str,
        pid: u32,
        repo: &std::path::Path,
    ) -> sessions::SessionGuard {
        let mut record = sessions::Record::new(session, "claude", repo, sessions::Verb::Wrap);
        record.pid = pid;
        record.start_time = sessions::process_start_secs(pid);
        sessions::SessionGuard::register(state, record)
    }

    #[test]
    fn a_registry_overview_lists_live_sessions_and_marks_the_own_row_class_a() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(dir.path().join("state"));
        let me = std::process::id();
        let _own = register(
            &state,
            "aaaaaaaa-1111-4333-8444-555555555555",
            me,
            dir.path(),
        );
        let _other = register(
            &state,
            "bbbbbbbb-1111-4333-8444-555555555555",
            me,
            dir.path(),
        );
        let input = registry_input(&state, me, "aaaaaaaa", 9);
        let rows: Vec<(&str, bool)> = input
            .foreign
            .iter()
            .map(|f| (f.short.as_str(), f.control))
            .collect();
        assert_eq!(rows, [("aaaaaaaa", true), ("bbbbbbbb", false)]);
        assert!(input.seats.is_empty() && input.approvals.is_empty() && input.intake.is_none());
        assert_eq!((input.host_pid, input.now), (me, 9));
    }

    #[cfg(unix)]
    #[test]
    fn a_registry_overview_drops_dead_and_web_off_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(dir.path().join("state"));
        let off = dir.path().join("off");
        std::fs::create_dir_all(off.join(".zirv")).expect("mkdir");
        std::fs::write(off.join(".zirv/ctx.toml"), "[dash]\nweb = false\n").expect("write");
        let me = std::process::id();
        let mut gone = std::process::Command::new("true").spawn().expect("spawn");
        let dead = gone.id();
        gone.wait().expect("wait");
        let _off = register(&state, "aaaaaaaa-1111-4333-8444-555555555555", me, &off);
        let _dead = register(
            &state,
            "bbbbbbbb-1111-4333-8444-555555555555",
            dead,
            dir.path(),
        );
        let _on = register(
            &state,
            "cccccccc-1111-4333-8444-555555555555",
            me,
            dir.path(),
        );
        let input = registry_input(&state, me, "dddddddd", 0);
        let shown = without_web_off_repos(&input, &mut repo_web_enabled);
        let shorts: Vec<&str> = shown.foreign.iter().map(|f| f.short.as_str()).collect();
        assert_eq!(shorts, ["cccccccc"]);
    }

    #[test]
    fn the_dashboard_overview_input_is_unchanged_by_the_extraction() {
        let repo = std::path::Path::new("/tmp/demo");
        let record = sessions::Record::new(
            "eeeeeeee-1111-4333-8444-555555555555",
            "codex",
            repo,
            sessions::Verb::Exec,
        );
        let mut facts = FactsCache::new(Instant::now());
        facts.registry = vec![(record.clone(), Liveness::Live)];
        let input = overview_input(&[], 0, &facts, None, 9);
        assert_eq!(
            input.foreign,
            [ForeignIn {
                short: "eeeeeeee".to_string(),
                agent: "codex".to_string(),
                repo: "/tmp/demo".to_string(),
                verb: "exec".to_string(),
                role: None,
                pid: record.pid,
                owner_pid: record.owner_pid,
                started_at: record.started_at,
                control: false,
            }]
        );
    }
}
