//! Machine-local store for the self-improving loop: `<state>/improve/<repo_slug>/`.
//!
//! Holds `proposals/<id>.json`, the append-only `ledger.jsonl` and `state.json`. Every mutation
//! happens under [`Store::lock`]; the store's own methods never take it, so one public
//! operation holds it exactly once. Papercuts live apart, in `<state>/improve-papercuts/
//! <repo_slug>/`, which a sandboxed worker may write; they take [`Store::lock_papercuts`].

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::commands::ctx::CtxResult;
use crate::commands::ctx::state::{
    FileLock, StateDir, acquire_lock, create_private_dir_all, hex_sha256, open_private_append,
    repo_slug, try_acquire_lock, write_private,
};

/// The hash of a target that does not exist.
pub const ABSENT_HASH: &str = "absent";

pub fn content_hash(content: Option<&str>) -> String {
    match content {
        Some(text) => hex_sha256(text.as_bytes()),
        None => ABSENT_HASH.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Open,
    Applied,
    AutoApplied,
    Rejected,
    RolledBack,
    Refused,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Applied => "applied",
            Status::AutoApplied => "auto-applied",
            Status::Rejected => "rejected",
            Status::RolledBack => "rolled-back",
            Status::Refused => "refused",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    Private,
    Shared,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Surface {
    Skill,
    Instructions,
    Context,
    Memory,
}

impl Surface {
    pub fn label(self) -> &'static str {
        match self {
            Surface::Skill => "skill",
            Surface::Instructions => "instructions",
            Surface::Context => "context",
            Surface::Memory => "memory",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TargetKind {
    RepoSkill,
    OperatorSkill,
    BuiltinSkill,
    Instructions,
    Context,
    SharedMemory,
    PrivateMemory,
    /// A refused draft whose target never resolved to an allowed surface.
    Unresolved,
}

impl TargetKind {
    pub fn label(self) -> &'static str {
        match self {
            TargetKind::RepoSkill => "repo-skill",
            TargetKind::OperatorSkill => "operator-skill",
            TargetKind::BuiltinSkill => "builtin-skill",
            TargetKind::Instructions => "instructions",
            TargetKind::Context => "context",
            TargetKind::SharedMemory => "shared-memory",
            TargetKind::PrivateMemory => "private-memory",
            TargetKind::Unresolved => "unresolved",
        }
    }

    /// Repo-committed surfaces are shared; machine-local ones are private.
    pub fn scope(self) -> Scope {
        match self {
            TargetKind::OperatorSkill | TargetKind::BuiltinSkill | TargetKind::PrivateMemory => {
                Scope::Private
            }
            _ => Scope::Shared,
        }
    }

    pub fn is_skill(self) -> bool {
        matches!(
            self,
            TargetKind::RepoSkill | TargetKind::OperatorSkill | TargetKind::BuiltinSkill
        )
    }

    /// Private surfaces every repository on this machine reads.
    pub fn is_global_private(self) -> bool {
        matches!(self, TargetKind::OperatorSkill | TargetKind::BuiltinSkill)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub kind: TargetKind,
    /// Display form: repo-relative, `~/`-relative, or a memory key. Never used to derive a
    /// write path on its own.
    pub path_or_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    #[serde(default)]
    pub builtin_override: bool,
    /// Content hash of the built-in the override was drafted against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_builtin_hash: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    CtxOptimize,
    ContextLint,
    Drift,
    MemoryOptimize,
    Learn,
    SkillLint,
    Model,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EvidenceKind {
    Papercut,
    Finding,
    Stat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    pub kind: EvidenceKind,
    #[serde(rename = "ref")]
    pub reference: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    /// `None` when the target did not exist.
    pub content: Option<String>,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct After {
    pub content: String,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub created_ts: u64,
    pub status: Status,
    pub scope: Scope,
    pub surface: Surface,
    pub target: Target,
    pub source: Source,
    pub rationale: String,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    pub before: Before,
    pub after: After,
    pub fingerprint: String,
    /// Why the guard refused or downgraded it, or why the operator rejected it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eval: Option<serde_json::Value>,
    /// Snapshot written at apply time; computed by a later phase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_metrics: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_issue: Option<String>,
    /// The full memory entry replaced at apply time, so rollback restores its header too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_memory_entry: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LedgerKind {
    Proposed,
    AutoApplied,
    Applied,
    Rejected,
    RolledBack,
    Refused,
    Downgraded,
    Evaluated,
    UpstreamReported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEvent {
    pub seq: u64,
    pub ts: u64,
    pub proposal_id: String,
    pub event: LedgerKind,
    pub detail: String,
}

/// What the last `zirv improve run` saw, for the Stop-hook trigger.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunState {
    pub last_run_ts: u64,
    pub sessions_seen_at_last_run: u64,
    pub papercuts_at_last_run: u64,
}

/// Distinct sessions the Stop hook has seen for this repo, for the unattended-run cadence.
/// `recent` only has to cover the sessions that can interleave, not every session ever seen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct SessionsSeen {
    total: u64,
    recent: Vec<String>,
}

const RECENT_SESSIONS_KEPT: usize = 64;

/// The last ledger event the session-start notice reported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoticeState {
    pub ledger_seq: u64,
}

/// Proposal and papercut ids: eight lowercase hex digits.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_string()
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 8
        && id
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    papercuts_dir: PathBuf,
}

/// The one place the papercut file's location is decided.
pub fn papercuts_path(state: &StateDir, repo: &Path) -> PathBuf {
    state
        .improve_papercuts()
        .join(repo_slug(repo))
        .join("papercuts.jsonl")
}

impl Store {
    pub fn open(state: &StateDir, repo: &Path) -> Self {
        Self {
            dir: state.improve().join(repo_slug(repo)),
            papercuts_dir: state.improve_papercuts().join(repo_slug(repo)),
        }
    }

    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn papercuts_path(&self) -> PathBuf {
        self.papercuts_dir.join("papercuts.jsonl")
    }

    fn proposals_dir(&self) -> PathBuf {
        self.dir.join("proposals")
    }

    pub fn ledger_path(&self) -> PathBuf {
        self.dir.join("ledger.jsonl")
    }

    pub fn state_path(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    /// Creates the store directory and takes its one lock. Hold it across a whole operation.
    pub fn lock(&self) -> CtxResult<FileLock> {
        create_private_dir_all(&self.dir)?;
        acquire_lock(&self.dir.join(".lock"))
    }

    /// Non-blocking [`Self::lock`] for hooks, which must never wait on another process.
    pub fn try_lock(&self) -> CtxResult<FileLock> {
        create_private_dir_all(&self.dir)?;
        try_acquire_lock(&self.dir.join(".lock"))
    }

    /// Monotonic count of distinct sessions seen by [`Self::note_session`].
    pub fn sessions_total(&self) -> u64 {
        self.load_sessions().total
    }

    fn load_sessions(&self) -> SessionsSeen {
        read_json_or_default(&self.dir.join("sessions.json"))
    }

    fn write_in_dir(&self, name: &str, body: &str) -> CtxResult<()> {
        create_private_dir_all(&self.dir)?;
        write_private(&self.dir.join(name), body)?;
        Ok(())
    }

    /// Counts `session` once. Writes only when it is new. The caller holds the store lock.
    pub fn note_session(&self, session: &str) -> CtxResult<u64> {
        let mut seen = self.load_sessions();
        if session.is_empty() || seen.recent.iter().any(|known| known == session) {
            return Ok(seen.total);
        }
        seen.total += 1;
        seen.recent.push(session.to_string());
        let excess = seen.recent.len().saturating_sub(RECENT_SESSIONS_KEPT);
        seen.recent.drain(..excess);
        self.write_in_dir("sessions.json", &serde_json::to_string(&seen)?)?;
        Ok(seen.total)
    }

    pub fn load_notice(&self) -> NoticeState {
        read_json_or_default(&self.dir.join("notice.json"))
    }

    pub fn save_notice(&self, notice: &NoticeState) -> CtxResult<()> {
        self.write_in_dir("notice.json", &serde_json::to_string(notice)?)
    }

    /// The papercut directory's own lock: the store lock's directory is not worker-writable.
    pub fn lock_papercuts(&self) -> CtxResult<FileLock> {
        create_private_dir_all(&self.papercuts_dir)?;
        acquire_lock(&self.papercuts_dir.join(".lock"))
    }

    pub fn save_proposal(&self, proposal: &Proposal) -> CtxResult<()> {
        if !valid_id(&proposal.id) {
            return Err(format!("invalid proposal id '{}'", proposal.id).into());
        }
        let dir = self.proposals_dir();
        create_private_dir_all(&dir)?;
        let body = serde_json::to_string_pretty(proposal)?;
        write_private(&dir.join(format!("{}.json", proposal.id)), &body)?;
        Ok(())
    }

    pub fn load_proposal(&self, id: &str) -> CtxResult<Proposal> {
        if !valid_id(id) {
            return Err(format!("'{id}' is not a proposal id (eight hex digits)").into());
        }
        let path = self.proposals_dir().join(format!("{id}.json"));
        let text = std::fs::read_to_string(&path)
            .map_err(|_| format!("no proposal '{id}'; see `zirv improve list --status all`"))?;
        let proposal: Proposal = serde_json::from_str(&text)
            .map_err(|e| format!("proposal '{id}' is unreadable: {e}"))?;
        if proposal.id != id {
            return Err(format!("proposal file '{id}' claims id '{}'", proposal.id).into());
        }
        Ok(proposal)
    }

    pub fn delete_proposal(&self, id: &str) -> CtxResult<()> {
        if !valid_id(id) {
            return Err(format!("invalid proposal id '{id}'").into());
        }
        std::fs::remove_file(self.proposals_dir().join(format!("{id}.json")))?;
        Ok(())
    }

    /// Every readable proposal, oldest first. An unreadable file is skipped.
    pub fn list_proposals(&self) -> Vec<Proposal> {
        let Ok(entries) = std::fs::read_dir(self.proposals_dir()) else {
            return Vec::new();
        };
        let mut proposals: Vec<Proposal> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let id = name.to_str()?.strip_suffix(".json")?;
                self.load_proposal(id).ok()
            })
            .collect();
        proposals.sort_by(|a, b| (a.created_ts, &a.id).cmp(&(b.created_ts, &b.id)));
        proposals
    }

    pub fn read_ledger(&self) -> Vec<LedgerEvent> {
        read_jsonl(&self.ledger_path())
    }

    pub fn append_ledger(
        &self,
        ts: u64,
        proposal_id: &str,
        event: LedgerKind,
        detail: &str,
    ) -> CtxResult<LedgerEvent> {
        create_private_dir_all(&self.dir)?;
        let row = LedgerEvent {
            seq: self
                .read_ledger()
                .iter()
                .map(|row| row.seq)
                .max()
                .map_or(1, |max| max + 1),
            ts,
            proposal_id: proposal_id.to_string(),
            event,
            detail: detail.to_string(),
        };
        let mut line = serde_json::to_string(&row)?;
        line.push('\n');
        // A torn last line must not swallow this row.
        if std::fs::read(self.ledger_path())
            .is_ok_and(|bytes| bytes.last().is_some_and(|b| *b != b'\n'))
        {
            line.insert(0, '\n');
        }
        open_private_append(&self.ledger_path())?.write_all(line.as_bytes())?;
        Ok(row)
    }

    pub fn load_state(&self) -> RunState {
        read_json_or_default(&self.state_path())
    }

    pub fn save_state(&self, state: &RunState) -> CtxResult<()> {
        self.write_in_dir("state.json", &serde_json::to_string_pretty(state)?)
    }
}

fn read_json_or_default<T: Default + serde::de::DeserializeOwned>(path: &Path) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Rows of a JSON-lines file; a missing file or an unparseable line reads as nothing.
pub(super) fn read_jsonl<T: serde::de::DeserializeOwned>(path: &Path) -> Vec<T> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(dir.path().join("state"));
        let store = Store::open(&state, &dir.path().join("repo"));
        (dir, store)
    }

    fn sample(id: &str) -> Proposal {
        Proposal {
            id: id.to_string(),
            created_ts: 10,
            status: Status::Open,
            scope: Scope::Shared,
            surface: Surface::Context,
            target: Target {
                kind: TargetKind::Context,
                path_or_key: ".zirv/context/common.md".to_string(),
                skill_id: None,
                builtin_override: false,
                base_builtin_hash: None,
            },
            source: Source::ContextLint,
            rationale: "shorter".to_string(),
            evidence: vec![Evidence {
                kind: EvidenceKind::Finding,
                reference: "CTX002".to_string(),
                summary: "duplicate rule".to_string(),
            }],
            before: Before {
                content: None,
                hash: ABSENT_HASH.to_string(),
            },
            after: After {
                content: "text".to_string(),
                hash: content_hash(Some("text")),
            },
            fingerprint: "f".to_string(),
            reason: None,
            eval: None,
            baseline_metrics: None,
            applied_hash: None,
            upstream_issue: None,
            replaced_memory_entry: None,
        }
    }

    #[test]
    fn the_store_lives_under_the_state_dir_per_repo_slug() {
        let (dir, store) = store();
        let root = dir.path().join("state").join("improve");
        assert!(store.dir().starts_with(&root), "{:?}", store.dir());
        let papercuts = dir.path().join("state").join("improve-papercuts");
        assert!(store.papercuts_path().starts_with(&papercuts));
        assert!(!store.papercuts_path().starts_with(store.dir()));
        assert_eq!(store.ledger_path(), store.dir().join("ledger.jsonl"));
        assert_eq!(store.state_path(), store.dir().join("state.json"));
        assert_eq!(store.proposals_dir(), store.dir().join("proposals"));
    }

    #[test]
    fn the_papercut_dir_is_workload_writable_and_the_proposals_dir_is_not() {
        let (dir, store) = store();
        let state = StateDir::from_root(dir.path().join("state"));
        let writable = state.workload_writable_dirs();
        assert!(
            writable
                .iter()
                .any(|d| store.papercuts_path().starts_with(d)),
            "papercuts must be writable by a worker: {writable:?}"
        );
        for path in [
            store.proposals_dir(),
            store.ledger_path(),
            store.state_path(),
        ] {
            assert!(
                !writable.iter().any(|d| path.starts_with(d)),
                "{path:?} must not be workload-writable"
            );
        }
        assert_eq!(
            papercuts_path(&state, &dir.path().join("repo")),
            store.papercuts_path()
        );
    }

    #[test]
    fn a_proposal_round_trips_and_uses_the_spec_field_names() {
        let (_dir, store) = store();
        let proposal = sample("0a1b2c3d");
        store.save_proposal(&proposal).expect("save");
        assert_eq!(store.load_proposal("0a1b2c3d").expect("load"), proposal);
        let raw =
            std::fs::read_to_string(store.proposals_dir().join("0a1b2c3d.json")).expect("raw");
        for field in [
            "\"ref\"",
            "\"path_or_key\"",
            "\"created_ts\"",
            "\"fingerprint\"",
        ] {
            assert!(raw.contains(field), "{field} missing from {raw}");
        }
        assert_eq!(store.list_proposals(), vec![proposal]);
    }

    #[test]
    fn a_proposal_id_that_is_not_eight_hex_digits_never_reaches_the_filesystem() {
        let (_dir, store) = store();
        for id in ["../../etc", "0A1B2C3D", "abc", "0a1b2c3d4"] {
            assert!(store.load_proposal(id).is_err(), "{id}");
        }
        assert!(store.save_proposal(&sample("../x")).is_err());
        assert!(valid_id(&new_id()));
    }

    #[test]
    fn the_ledger_appends_with_increasing_sequence_numbers() {
        let (_dir, store) = store();
        let first = store
            .append_ledger(1, "0a1b2c3d", LedgerKind::Proposed, "")
            .expect("append");
        let second = store
            .append_ledger(2, "0a1b2c3d", LedgerKind::AutoApplied, "ok")
            .expect("append");
        assert_eq!((first.seq, second.seq), (1, 2));
        assert_eq!(store.read_ledger(), vec![first, second]);
        let raw = std::fs::read_to_string(store.ledger_path()).expect("raw");
        assert!(raw.contains("\"event\":\"auto-applied\""), "{raw}");
    }

    #[test]
    fn an_append_after_a_torn_last_line_still_parses() {
        let (_dir, store) = store();
        let first = store
            .append_ledger(1, "0a1b2c3d", LedgerKind::Proposed, "")
            .expect("append");
        let mut raw = std::fs::read(store.ledger_path()).expect("raw");
        raw.extend_from_slice(b"{\"seq\":2,\"ts\"");
        std::fs::write(store.ledger_path(), raw).expect("tear");
        let next = store
            .append_ledger(3, "0a1b2c3d", LedgerKind::Rejected, "")
            .expect("append");
        assert_eq!(next.seq, 2);
        assert_eq!(store.read_ledger(), vec![first, next]);
    }

    #[test]
    fn run_state_defaults_when_absent_and_round_trips() {
        let (_dir, store) = store();
        assert_eq!(store.load_state(), RunState::default());
        let state = RunState {
            last_run_ts: 5,
            sessions_seen_at_last_run: 2,
            papercuts_at_last_run: 1,
        };
        store.save_state(&state).expect("save");
        assert_eq!(store.load_state(), state);
    }

    #[test]
    fn an_absent_target_hashes_differently_from_an_empty_one() {
        assert_eq!(content_hash(None), ABSENT_HASH);
        assert_ne!(content_hash(Some("")), ABSENT_HASH);
    }
}
