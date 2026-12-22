use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use sha2::{Digest, Sha256};

use super::CtxResult;
use super::config::EnvLookup;

pub const STATE_ENV: &str = "ZIRV_CTX_STATE_DIR";

/// Seconds since the unix epoch. Zero-padded decimal seconds sort
/// lexicographically in chronological order, which is how handoffs and log
/// lines stay ordered without a date library.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Wall-clock milliseconds. Only the entry points that have no injected
/// clock of their own use it -- `NativeLoop` takes one, so every
/// loop-correctness test stays deterministic.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

/// Canonicalizes first, then replaces every character outside `[A-Za-z0-9-]`
/// with `-`, then appends eight hex digits of the canonical display path
/// SHA-256 so punctuation folding does not alias different repositories.
///
/// The canonicalization is what makes this a single answer per repository.
/// Callers reach it from both sides: some pass a path they canonicalized
/// (`artifact::register`), some pass the raw `--repo` value or a bare
/// `current_dir()` (`workflow stats`, verification reports, workflow state).
/// On a machine where the two spellings differ -- macOS's `/var` ->
/// `/private/var`, any symlinked checkout -- that split one repository's state
/// across two slugs, so events were written where the reader never looked. A
/// path that cannot be canonicalized (it does not exist yet, or is not
/// readable) falls back to its own text, which is the pre-existing behavior.
pub fn repo_slug(path: &Path) -> String {
    let (path, legacy, current) = slug_parts(path);

    static ADOPTED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let mut adopted = ADOPTED
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !adopted.contains(&path)
        && path.is_dir()
        && path.ancestors().any(|parent| parent.join(".git").exists())
    {
        adopted.insert(path);
        match StateDir::resolve(&|key| std::env::var(key).ok()) {
            Ok(state) => adopt_legacy_slug_state(state.root(), &legacy, &current),
            Err(error) => eprintln!("zirv: could not migrate repository state: {error}"),
        }
    }
    current
}

/// Resolve the current bucket without adopting or renaming legacy state.
/// Read-only services must use this path, including through their callees.
pub(crate) fn repo_slug_read_only(path: &Path) -> String {
    slug_parts(path).2
}

fn slug_parts(path: &Path) -> (PathBuf, String, String) {
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let rendered = display_path(&path);
    let legacy: String = rendered
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let hash: String = Sha256::digest(rendered.as_bytes())[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let current = format!("{legacy}-{hash}");

    (path, legacy, current)
}

#[derive(Clone, Copy)]
enum SlugEntry {
    Directory,
    File(&'static str, &'static str),
    HomeFile(&'static str),
}

impl SlugEntry {
    fn path(self, state: &Path, home: Option<&Path>, dir: &str, slug: &str) -> Option<PathBuf> {
        Some(match self {
            Self::Directory => state.join(dir).join(slug),
            Self::File(prefix, suffix) => state.join(dir).join(format!("{prefix}{slug}{suffix}")),
            Self::HomeFile(suffix) => home?
                .join(crate::utils::SCRIPT_DIR_NAME)
                .join(dir)
                .join(format!("{slug}{suffix}")),
        })
    }
}

// Each row names a storage layout and its consumers (relative to src).
// Session records embed the slug but are keyed by session id; their callers
// are listed with the buckets they address. Worktree archives use a basename,
// and harness transcript directories use the adapter's separate project slug.
// The compaction ledger (issue #422) embeds the slug as a plain `repo` row
// value inside one shared `<state>/ledger.sqlite` file rather than as a path
// component at all -- its "ledger" row below is never a real directory
// `adopt_legacy_slug_state` can find (so the rename it attempts always no-ops
// as `NotFound`); it exists only to keep this consumer audit complete.
const LEGACY_SLUG_LAYOUTS: &[(&str, SlugEntry, &[&str])] = &[
    (
        "memory",
        SlugEntry::Directory,
        &[
            "commands/setup.rs",
            "commands/ctx/memory.rs",
            "commands/ctx/memory_cli.rs",
            "commands/improve/run.rs",
            "commands/ctx/learn.rs",
            "commands/ctx/compile.rs",
            "commands/ctx/runtime/context.rs",
            "commands/ctx/runtime/tools/memory.rs",
            "commands/ctx/runtime/tools/team.rs",
            "commands/ctx/context_status.rs",
            "commands/ctx/status.rs",
            "commands/ctx/chat/mod.rs",
            "commands/ctx/handover.rs",
            "commands/ctx/wrap/mail_watch.rs",
            "commands/ctx/wrap/launch.rs",
            "commands/ctx/wrap/relaunch.rs",
            "commands/ctx/wrap/mod.rs",
            "commands/workflow/review.rs",
        ],
    ),
    (
        "mail",
        SlugEntry::Directory,
        &[
            "commands/ctx/mail.rs",
            "commands/ctx/pr_watch/run.rs",
            "commands/ctx/sessions/bookkeeping.rs",
            "commands/ctx/sessions/mod.rs",
            "commands/ctx/sessions/ops.rs",
            "commands/ctx/hook/mod.rs",
            "commands/ctx/hook/posttool.rs",
            "commands/ctx/hook/prompt.rs",
            "commands/ctx/hook/session_events.rs",
            "commands/ctx/run_loop.rs",
            "commands/ctx/dash/pane.rs",
        ],
    ),
    (
        "handoffs",
        SlugEntry::Directory,
        &["commands/ctx/handoff.rs"],
    ),
    (
        "optimize",
        SlugEntry::Directory,
        &["commands/ctx/surface_collect.rs"],
    ),
    (
        "search",
        SlugEntry::Directory,
        &["commands/ctx/search.rs", "commands/ctx/search_index.rs"],
    ),
    (
        "workflows",
        SlugEntry::Directory,
        &[
            "commands/workflow/engine/cli.rs",
            "commands/workflow/engine/lifecycle.rs",
            "commands/workflow/engine/state.rs",
        ],
    ),
    (
        "verification",
        SlugEntry::Directory,
        &["commands/workflow/verification.rs"],
    ),
    (
        "artifacts",
        SlugEntry::Directory,
        &["commands/workflow/artifact.rs"],
    ),
    (
        "workflow-telemetry",
        SlugEntry::Directory,
        &["commands/workflow/telemetry.rs"],
    ),
    (
        "frontend",
        SlugEntry::Directory,
        &[
            "commands/workflow/frontend.rs",
            "commands/workflow/frontend_detector.rs",
            "commands/workflow/frontend_render.rs",
        ],
    ),
    (
        "maintenance",
        SlugEntry::Directory,
        &["commands/workflow/maintain.rs"],
    ),
    (
        "diagnostics",
        SlugEntry::Directory,
        &["commands/ctx/diagnostics.rs"],
    ),
    // Issue #483: browser evidence a native capability tool captured. The
    // path is zirv-chosen (a slugified caller label under this bucket), never
    // caller-supplied, which is why it lives here beside the other
    // per-repository buckets rather than anywhere a tool argument could name.
    (
        "native-evidence",
        SlugEntry::Directory,
        &["commands/ctx/runtime/tools/capability.rs"],
    ),
    ("outputs", SlugEntry::Directory, &["commands/ctx/output.rs"]),
    (
        "improve",
        SlugEntry::Directory,
        &[
            "commands/improve/store.rs",
            "commands/improve/target.rs",
            "commands/improve/mod.rs",
        ],
    ),
    (
        "improve-papercuts",
        SlugEntry::Directory,
        &["commands/improve/store.rs"],
    ),
    (
        "tasks",
        SlugEntry::Directory,
        &[
            "commands/ctx/task.rs",
            "commands/ctx/agent/mod.rs",
            "commands/ctx/agent/run.rs",
            "commands/ctx/agent/worktree_lifecycle.rs",
            "commands/ctx/native_worker.rs",
            "commands/ctx/reconcile.rs",
        ],
    ),
    // Issue #479. Delegation records live under `<state>/delegations/<slug>/`;
    // the bucket is newer than every legacy slug scheme, so the adoption
    // rename always no-ops, and the row exists to keep this audit complete.
    (
        "delegations",
        SlugEntry::Directory,
        &["commands/ctx/delegation.rs"],
    ),
    (
        "worktrees",
        SlugEntry::File("", ".jsonl"),
        &["commands/ctx/worktree.rs", "commands/ctx/checkpoint.rs"],
    ),
    // Issue #717: completed workspace setup steps are grouped beneath the
    // source repository slug, alongside the existing worktree ownership
    // file but in a directory of per-checkout JSONL files.
    (
        "worktrees",
        SlugEntry::Directory,
        &["commands/ctx/workspace.rs"],
    ),
    (
        "objective",
        SlugEntry::File("", ".json"),
        &["commands/ctx/objective.rs"],
    ),
    // Issue #485 (roadmap N16). The native coordinator's task graph, one
    // slug-keyed JSON file per repository, exactly like `objective` above.
    (
        "coordinator",
        SlugEntry::File("", ".json"),
        &["commands/ctx/coordinator.rs"],
    ),
    (
        "restart-chains",
        SlugEntry::File("", ".json"),
        &[
            "commands/ctx/exec/mod.rs",
            "commands/ctx/exec/entry.rs",
            "commands/ctx/exec/argv.rs",
            "commands/ctx/exec/command.rs",
            "commands/ctx/exec/supervision.rs",
            "commands/ctx/exec/accounting.rs",
            "commands/ctx/exec/restart.rs",
            "commands/ctx/chain.rs",
        ],
    ),
    (
        "probes",
        SlugEntry::File("", ".json"),
        &["commands/ctx/adapters/mod.rs"],
    ),
    (
        "dash",
        SlugEntry::File("roster-", ".json"),
        &[
            "commands/ctx/dash/delivery.rs",
            "commands/ctx/dash/facts_cache.rs",
            "commands/ctx/dash/mod.rs",
            "commands/ctx/dash/overlays.rs",
            "commands/ctx/dash/pane_rollover.rs",
            "commands/ctx/dash/reap.rs",
            "commands/ctx/dash/seats.rs",
            "commands/ctx/dash/sidebar_facts.rs",
            "commands/ctx/dash/spawn_policy.rs",
            "commands/ctx/dash/roster.rs",
            // The native pane uses the slug only to locate this repo's seat;
            // it owns no slug-keyed state entry (#490).
            "commands/ctx/dash/native_pane.rs",
        ],
    ),
    (
        "dash",
        SlugEntry::File("roster-", ".consumed.json"),
        &["commands/ctx/dash/roster.rs"],
    ),
    (
        "test-baseline",
        SlugEntry::HomeFile(".json"),
        &["commands/workflow/verification.rs"],
    ),
    (
        "test-baseline",
        SlugEntry::HomeFile(".lock"),
        &["commands/workflow/verification.rs"],
    ),
    (
        "ctx-measure-baseline",
        SlugEntry::HomeFile(".json"),
        &["commands/ctx/measure.rs"],
    ),
    // See this array's own doc comment: `ledger.rs` embeds the slug as a row
    // value in `<state>/ledger.sqlite`, never a `<state>/ledger/...` path.
    (
        "ledger",
        SlugEntry::File("", ".sqlite"),
        &["commands/ctx/ledger.rs"],
    ),
    // Runtime state is namespace-keyed; these consumers only read a repo
    // slug for seat lookup, so migration has no slug-keyed path to move (#352).
    (
        "runtime",
        SlugEntry::Directory,
        &[
            "commands/ctx/session/host.rs",
            "commands/ctx/session/mod.rs",
            // Issue #489: the service test that proves mail reaches a
            // detached session addresses the mailbox by the same slug.
            "commands/ctx/session/service.rs",
            // Issue #489: native conversations publish the same slug in their
            // protocol facts and address the mailbox by it.
            "commands/ctx/session/native.rs",
        ],
    ),
    // Issue #466: `<state>/obfuscate/<slug>.jsonl` is the per-repository
    // placeholder vault -- one JSONL file, exactly like `worktrees` above.
    (
        "obfuscate",
        SlugEntry::File("", ".jsonl"),
        &["commands/ctx/obfuscate_store.rs"],
    ),
];

// The existence check is only a fast path: another process can create the
// destination before rename. The OS must enforce no replacement as well.
fn rename_legacy_entry(source: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let source = std::ffi::CString::new(source.as_os_str().as_bytes())?;
        let target = std::ffi::CString::new(target.as_os_str().as_bytes())?;
        // SAFETY: both C strings remain live for the call, and the flags
        // request an atomic rename that fails if the destination exists.
        let result = unsafe {
            #[cfg(target_vendor = "apple")]
            {
                libc::renamex_np(source.as_ptr(), target.as_ptr(), libc::RENAME_EXCL)
                    as libc::c_long
            }
            #[cfg(target_os = "linux")]
            {
                libc::syscall(
                    libc::SYS_renameat2,
                    libc::AT_FDCWD,
                    source.as_ptr(),
                    libc::AT_FDCWD,
                    target.as_ptr(),
                    libc::RENAME_NOREPLACE,
                )
            }
        };
        if result == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
        let target: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: both paths are NUL-terminated and live for the call. Zero
        // flags deliberately omit MOVEFILE_REPLACE_EXISTING.
        if unsafe {
            windows_sys::Win32::Storage::FileSystem::MoveFileExW(
                source.as_ptr(),
                target.as_ptr(),
                0,
            )
        } != 0
        {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "linux", windows)))]
    {
        let _ = (source, target);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "atomic no-replace repository state migration is unavailable on this platform",
        ))
    }
}

/// Best-effort adoption of the pre-hash buckets; never merges existing state.
pub(crate) fn adopt_legacy_slug_state(state_dir: &Path, legacy: &str, current: &str) {
    if legacy == super::memory::GLOBAL_SLUG
        || current == super::memory::GLOBAL_SLUG
        || legacy == current
    {
        return;
    }
    let home = crate::utils::home_dir().ok();
    let mut moved = false;
    for &(dir, kind, _) in LEGACY_SLUG_LAYOUTS {
        let Some(source) = kind.path(state_dir, home.as_deref(), dir, legacy) else {
            continue;
        };
        let Some(target) = kind.path(state_dir, home.as_deref(), dir, current) else {
            continue;
        };
        let rename = || -> std::io::Result<bool> {
            std::fs::symlink_metadata(&source)?;
            match std::fs::symlink_metadata(&target) {
                Ok(_) => return Ok(false),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            rename_legacy_entry(&source, &target)?;
            Ok(true)
        };
        match rename() {
            Ok(renamed) => moved |= renamed,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::AlreadyExists
                ) => {}
            Err(error) => eprintln!(
                "zirv: could not migrate repository state {} -> {}: {error}",
                source.display(),
                target.display()
            ),
        }
    }
    if moved {
        eprintln!("zirv: migrated repository state {legacy} -> {current}");
    }
}

/// Strips a Windows verbatim path prefix (`\\?\`, or `\\?\UNC\` for a UNC
/// path) for user-facing display. `std::fs::canonicalize` yields a verbatim
/// path on Windows (`\\?\D:\...`) -- correct for filesystem calls, but
/// confusing and often un-copy-pasteable printed to a terminal (`setup.rs`
/// was doing this raw: "Zirv AI setup for \\?\D:\..."). A no-op on
/// non-Windows and on any path that was never in verbatim form. `repo_slug`
/// above uses this same stripping so callers get one answer, not two
/// (2026-08-23, issue #101).
pub fn display_path(path: &Path) -> String {
    let rendered = path.to_string_lossy();
    #[cfg(windows)]
    let rendered = if let Some(rest) = rendered.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else {
        rendered
            .strip_prefix(r"\\?\")
            .unwrap_or(rendered.as_ref())
            .to_string()
    };
    #[cfg(not(windows))]
    let rendered = rendered.into_owned();
    rendered
}

/// Filesystem-safe form of an adapter's provider slug
/// (`AgentAdapter::provider`), for the per-provider usage files. Lowercased
/// first, then every character outside `[a-z0-9-]` replaced with `-`, the
/// same character set as `repo_slug` above: a provider name is a `&'static str` an
/// adapter chose, but the rule is what guarantees it can never carry a
/// separator or a `..` out of the state directory. An empty result (a slug
/// of nothing but punctuation) becomes `unknown` rather than an empty file
/// name.
pub fn provider_slug(provider: &str) -> String {
    let slug: String = provider
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if slug.is_empty() {
        return "unknown".to_string();
    }
    slug
}

/// The state dir holds transcript paths, prompts, distilled handoffs and a
/// decision log: on a shared machine, none of that is anyone else's business.
/// Directories are created 0700 and files 0600. Both are no-ops on Windows,
/// which has no equivalent single call, and neither touches a path that
/// already exists.
#[cfg(unix)]
pub fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

#[cfg(not(unix))]
pub fn create_private_dir_all(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

#[cfg(unix)]
pub fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
pub fn open_private_append(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

/// Opens (creating if needed) the file backing an advisory OS lock at
/// `path`. Moved here from `group.rs` (issue #728): every module that hand-
/// rolls a per-record lock (`group`, `task`, `reservation`, `attention`,
/// `memory`, `health_store`, `delegation`, `permit`, `seat`) shares this one
/// opener rather than re-deriving the unix-mode-0600-vs-portable
/// `OpenOptions` split.
#[cfg(unix)]
pub(crate) fn open_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
pub(crate) fn open_lock_file(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// One advisory OS lock, shared by every ctx state store instead of each
/// hand-rolling its own identical newtype-plus-`Drop` (issue #728). The file
/// intentionally remains after release: deleting a lock path can split two
/// contenders across old and new inodes, while an unlocked empty file is
/// harmless and lets the OS release a crashed process's lock automatically.
pub(crate) struct FileLock(std::fs::File);

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Opens (creating if needed) and blocking-locks `path`. Callers still do
/// their own directory creation first -- each store's lock file lives in a
/// different parent directory.
pub(crate) fn acquire_lock(path: &Path) -> CtxResult<FileLock> {
    let file = open_lock_file(path)?;
    file.lock()?;
    Ok(FileLock(file))
}

/// Same as [`acquire_lock`], but non-blocking (`try_lock`): returns an error
/// immediately on contention instead of waiting. `health_store`'s hot-path
/// callers must never block on another process's I/O (review round 2,
/// finding 2).
pub(crate) fn try_acquire_lock(path: &Path) -> CtxResult<FileLock> {
    let file = open_lock_file(path)?;
    file.try_lock()?;
    Ok(FileLock(file))
}

/// Shared by `mail` and `memory`: claims `<dir>/<base>.md`, falling back to
/// `<dir>/<base>_NNN.md` on collision. `OpenOptions::create_new` makes the
/// open itself the atomic claim: it fails with `AlreadyExists` rather than
/// truncating a winner, so a genuine race is what drives the retry onto the
/// next suffix, the same guarantee a single process already had. `_NNN` (not
/// `-N`) is deliberate: `-` (0x2D) sorts *before* `.` (0x2E), which would put
/// a collision's suffixed file ahead of the unsuffixed one it collided with;
/// `_` (0x5F) sorts after, so the zero-padded seconds prefix this shares with
/// every other mail filename keeps sorting messages oldest-first even across
/// a same-second collision.
pub(crate) fn claim_and_write(dir: &Path, base: &str, contents: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;

    let mut n = 0u32;
    loop {
        let candidate = if n == 0 {
            dir.join(format!("{base}.md"))
        } else {
            dir.join(format!("{base}_{n:03}.md"))
        };

        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        match opts.open(&candidate) {
            Ok(mut file) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
                }
                file.write_all(contents.as_bytes())?;
                return Ok(candidate);
            }
            // Lost the race (or a genuine same-second collision, the single-
            // process case this always had to handle): try the next suffix.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                n += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// A unique temp sibling of `target`, in the *same* directory so the `rename`
/// in `write_private` is a same-filesystem atomic replace. The pid plus a
/// process-local counter keeps two concurrent writers -- or two writes from
/// one process -- from ever colliding on the same temp path.
fn temp_sibling(target: &Path) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let name = match target.file_name().and_then(|n| n.to_str()) {
        Some(base) => format!(".{base}.tmp-{pid}-{n}"),
        None => format!(".tmp-{pid}-{n}"),
    };
    match target.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

/// Shared machinery behind `write_private`/`write_shared`: write to a temp
/// sibling, then `rename` it over `path` (atomic on the same filesystem, on
/// both Windows and Unix), so a concurrent reader ever sees either the whole
/// old file or the whole new one -- never the zero-length truncation window a
/// plain create-truncate-write leaves. That window was a real hazard: a
/// session refreshing its registry record while a dashboard `sessions::list`
/// read it could have the record read as absent (and its pending nudge
/// swept). `rename` replaces the directory entry itself rather than writing
/// through it, so this is also safe when `path` already exists as a symlink:
/// the link is replaced by a regular file, never dereferenced and written
/// through to wherever it pointed.
///
/// `force_owner_only` applies `write_private`'s 0600-regardless-of-umask
/// hardening; `write_shared` leaves it off, since that content lives in a
/// normal repository checkout and should get ordinary, umask-respecting
/// permissions like any other file zirv writes into a checkout, not the
/// machine-local-secret treatment state-dir content gets. Existing regular
/// files retain their permissions when `force_owner_only` is false.
pub(crate) fn write_atomic(
    path: &Path,
    contents: &str,
    force_owner_only: bool,
) -> std::io::Result<()> {
    write_atomic_bytes(path, contents.as_bytes(), force_owner_only)
}

/// Byte-preserving counterpart used by native coding tools for files whose
/// existing UTF BOM/encoding must survive an atomic edit.
pub(crate) fn write_atomic_bytes(
    path: &Path,
    contents: &[u8],
    force_owner_only: bool,
) -> std::io::Result<()> {
    use std::io::Write;

    let tmp = temp_sibling(path);

    // Write (and close) the temp file first; the handle must be dropped before
    // the rename on Windows.
    let write_tmp = || -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        if force_owner_only {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        #[cfg(unix)]
        if force_owner_only {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        if !force_owner_only
            && let Ok(metadata) = std::fs::symlink_metadata(path)
            && metadata.is_file()
        {
            file.set_permissions(metadata.permissions())?;
        }
        file.write_all(contents)?;
        file.flush()
    };

    if let Err(e) = write_tmp() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Same atomic write as [`write_atomic_bytes`], but re-verifies `path`'s
/// SHA-256 immediately before the `rename` replaces it, refusing the
/// replace when it no longer matches `expected_before_sha256`. Issue #582
/// (roadmap N05): a patch's own hash-then-replace precondition was
/// otherwise validated once at the start and never re-checked, so a write
/// that landed in the window between that check and the (potentially slow,
/// for a large replacement) unconditional rename was silently overwritten.
/// Checking again right here, as close to the rename as this function can
/// get, narrows that window to the two syscalls between the check and the
/// rename -- a plain filesystem `rename` gives no cross-process
/// transactional guard to close it entirely.
///
/// Returns the destination's current sha256 when the write was refused for
/// that reason (the temp file is discarded either way); `None` on a
/// successful replace. A dedicated function rather than a parameter on
/// [`write_atomic_bytes`]: that function's other callers persist
/// machine-local/session state where an unconditional replace is exactly
/// the intended semantics, and this adds one extra read plus a full-file
/// hash that only a stale-content-sensitive caller like `apply_patch`
/// should pay for.
pub(crate) fn write_atomic_bytes_if_unchanged(
    path: &Path,
    contents: &[u8],
    force_owner_only: bool,
    expected_before_sha256: &str,
) -> std::io::Result<Option<String>> {
    use std::io::Write;

    let tmp = temp_sibling(path);

    let write_tmp = || -> std::io::Result<()> {
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        if force_owner_only {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp)?;
        #[cfg(unix)]
        if force_owner_only {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        if !force_owner_only
            && let Ok(metadata) = std::fs::symlink_metadata(path)
            && metadata.is_file()
        {
            file.set_permissions(metadata.permissions())?;
        }
        file.write_all(contents)?;
        file.flush()
    };

    if let Err(e) = write_tmp() {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    let verify = |tmp: &Path| -> std::io::Result<Option<String>> {
        let current = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                let _ = std::fs::remove_file(tmp);
                return Err(e);
            }
        };
        let current_sha256 = hex_sha256(&current);
        if current_sha256 != expected_before_sha256 {
            let _ = std::fs::remove_file(tmp);
            return Ok(Some(current_sha256));
        }
        Ok(None)
    };

    if let Some(hash) = verify(&tmp)? {
        return Ok(Some(hash));
    }

    // Test-only seam (issue #582 review round 2): a yield-loop racer proved
    // non-deterministic under CI (#630 -- the racer sometimes lost the race
    // entirely, and `apply_patch` legitimately succeeded). A no-op here in
    // every non-test build; in a test, this is the exact point -- after the
    // check above, before the rename below -- a real concurrent write would
    // need to land in to be caught, so a test can perform that write
    // directly instead of racing a real thread against real disk I/O.
    call_pre_rename_hook();

    // Re-verify one more time, immediately before the rename itself: the
    // hook above is a no-op in production, so this repeats the same check
    // with nothing having changed in between (accepted, tiny cost, paid
    // only by this already-more-expensive stale-content-sensitive path) --
    // but it is what actually catches whatever a test's hook just did.
    if let Some(hash) = verify(&tmp)? {
        return Ok(Some(hash));
    }

    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(None),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[cfg(test)]
thread_local! {
    static PRE_RENAME_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Installs [`write_atomic_bytes_if_unchanged`]'s test-only pre-rename hook
/// for the current thread and returns a guard that clears it on drop --
/// including on a panicking assertion, the same reason `testenv::EnvGuard`
/// restores on every path. Nextest isolates each test into its own process,
/// but this repo's own serial gate (`cargo test -- --test-threads=1`) runs
/// every test on one thread in one process, so a hook a test forgot to
/// clear would otherwise leak into whichever test ran next.
#[cfg(test)]
pub(crate) fn set_pre_rename_hook(hook: impl FnMut() + 'static) -> PreRenameHookGuard {
    PRE_RENAME_HOOK.with(|cell| *cell.borrow_mut() = Some(Box::new(hook)));
    PreRenameHookGuard
}

#[cfg(test)]
pub(crate) struct PreRenameHookGuard;

#[cfg(test)]
impl Drop for PreRenameHookGuard {
    fn drop(&mut self) {
        PRE_RENAME_HOOK.with(|cell| *cell.borrow_mut() = None);
    }
}

#[cfg(test)]
fn call_pre_rename_hook() {
    PRE_RENAME_HOOK.with(|cell| {
        if let Some(hook) = cell.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(not(test))]
fn call_pre_rename_hook() {}

pub(crate) fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Writes `contents` to `path` atomically. On Unix the file is 0600, forced
/// on the fresh temp regardless of umask, so writing over an operator's
/// pre-existing world-readable file still yields a private one.
pub fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    write_atomic(path, contents, true)
}

/// Creates `path` exclusively and writes `contents`, failing if it already
/// exists. Uses umask-respecting 0600 on Unix; does not create parent directories.
#[cfg(unix)]
pub(crate) fn create_new_private(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(contents.as_bytes())
}

#[cfg(not(unix))]
pub(crate) fn create_new_private(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(contents.as_bytes())
}

/// Infix used by [`write_atomic_private`] so directory pollers can skip
/// incomplete writes.
pub(crate) const TMP_INFIX: &str = ".tmp-";

/// Creates private parent directories and writes through an exclusive
/// `<name>.tmp-<uuid>` sibling before atomically renaming it over `<name>`.
/// Unlike [`write_private`], the temporary uses umask-respecting 0600 and
/// remains on a write error; a failed rename removes it. Dashboard pollers
/// ignore temporaries so they only read complete requests and acknowledgements.
pub(crate) fn write_atomic_private(dir: &Path, name: &str, contents: &str) -> CtxResult<PathBuf> {
    create_private_dir_all(dir)?;
    let tmp = dir.join(format!("{name}{TMP_INFIX}{}", uuid::Uuid::new_v4()));
    create_new_private(&tmp, contents)?;
    let path = dir.join(name);
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(path)
}

/// Same atomic temp-sibling-then-`rename` guarantee as `write_private`, for
/// content meant to live in the repository checkout itself
/// (`<repo>/.zirv/memory/`, the shared memory scope) rather than the
/// machine-local state dir. Deliberately does NOT force 0600: a shared-scope
/// file is ordinary, human-editable repository content and should get
/// whatever permissions the process umask would give any other file zirv
/// writes into a checkout (the same convention `zirv init` already uses for
/// `.zirv/` itself), not `write_private`'s "private machine secret"
/// treatment. `memory::upsert_shared` is its consumer, wired end to end
/// through the `zirv memory`/`zirv ctx remember --repo` CLI verbs
/// (`memory_cli.rs`).
pub fn write_shared(path: &Path, contents: &str) -> std::io::Result<()> {
    write_atomic(path, contents, false)
}

/// How many files the per-session directories keep. High enough that no live
/// session is ever pruned out from under itself, low enough that a machine
/// running zirv for months does not accumulate one file per session forever.
pub const KEEP_NEWEST: usize = 200;

/// Drops all but the `keep` newest files in `dir`. Best-effort in every
/// direction: a directory that cannot be read, a file whose mtime cannot be
/// read, or one that cannot be removed, is simply left alone. Housekeeping
/// must never be the reason a session fails to start.
///
/// Only for directories zirv writes one file per session into. Handoffs, logs
/// and reports have their own retention and are not touched.
pub fn prune_to_newest(dir: &Path, keep: usize) {
    prune_to_newest_except(dir, keep, &std::collections::HashSet::new());
}

/// [`prune_to_newest`], but a file whose name is in `protected` is never removed (it still
/// counts toward `keep`).
pub fn prune_to_newest_except(
    dir: &Path,
    keep: usize,
    protected: &std::collections::HashSet<std::ffi::OsString>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file()
                .then(|| Some((meta.modified().ok()?, entry.path())))?
        })
        .collect();
    if files.len() <= keep {
        return;
    }
    // Newest first, so everything past `keep` is the oldest.
    files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, path) in files.iter().skip(keep) {
        if path
            .file_name()
            .is_some_and(|name| protected.contains(name))
        {
            continue;
        }
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(not(test))]
fn state_override(env: EnvLookup<'_>) -> Option<String> {
    env(STATE_ENV)
}

/// A test never reaches a real state dir: only an override inside the system temp dir is
/// honoured; any other (or none) resolves to a per-process temp dir.
#[cfg(test)]
fn state_override(env: EnvLookup<'_>) -> Option<String> {
    let temp = std::env::temp_dir();
    let temp = temp.canonicalize().unwrap_or(temp);
    let honoured = env(STATE_ENV).filter(|raw| {
        let path = Path::new(raw);
        let Some((ancestor, canonical)) = path
            .ancestors()
            .find_map(|a| Some((a, a.canonicalize().ok()?)))
        else {
            return false;
        };
        let Ok(rest) = path.strip_prefix(ancestor) else {
            return false;
        };
        let escapes = rest
            .components()
            .any(|c| c == std::path::Component::ParentDir);
        !escapes && canonical.join(rest).starts_with(&temp)
    });
    honoured.or_else(|| {
        let fallback = temp
            .join(format!("zirv-test-state-{}", std::process::id()))
            .join("zirv")
            .join("ctx");
        Some(fallback.display().to_string())
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateDir(PathBuf);

impl StateDir {
    /// Test seam: production always goes through `resolve`.
    #[cfg(test)]
    pub fn from_root(root: PathBuf) -> Self {
        Self(root)
    }

    /// Wraps an already-resolved state directory root without going through
    /// `resolve`'s own env/platform lookup (issue #537 seam). The harness
    /// proxy's public surface (`proxy::decide`/`persist`/`latest_for_repo`)
    /// takes its state directory as a plain `&Path` -- the same value a
    /// caller obtained from its own `StateDir::resolve` earlier -- so it can
    /// rebuild a `StateDir` locally to reuse `pace`/`log`/`window` helpers
    /// that require one, without threading a `StateDir` through the whole
    /// proxy module boundary.
    pub(crate) fn from_path(root: PathBuf) -> Self {
        Self(root)
    }

    /// `ZIRV_CTX_STATE_DIR`, else the platform state dir, else the platform
    /// local data dir (macOS and Windows have no state dir), plus `zirv/ctx`.
    pub fn resolve(env: EnvLookup<'_>) -> CtxResult<Self> {
        if let Some(raw) = state_override(env) {
            return Ok(Self(PathBuf::from(raw)));
        }
        let base = dirs::state_dir()
            .or_else(dirs::data_local_dir)
            .ok_or("could not determine a platform state directory")?;
        Ok(Self(base.join("zirv").join("ctx")))
    }

    pub fn root(&self) -> &Path {
        &self.0
    }

    /// Authoritative native conversation and tool-execution journal
    /// (`<state>/native-journal.sqlite`, issue #472). This is one
    /// machine-local database shared by native sessions; every row is keyed
    /// by the full logical session id and the journal keeps provider/account
    /// identity separate from repository state.
    pub fn native_journal(&self) -> PathBuf {
        self.0.join("native-journal.sqlite")
    }

    /// Portable native checkpoints (`<state>/native-checkpoints/`, issue
    /// #486). One JSON export per committed checkpoint. The journal's own
    /// `Checkpoint` event is the AUTHORITY -- these files are the portable,
    /// inspectable copy a cross-provider continuation or an operator can
    /// read without opening the database, so a missing or corrupt export is
    /// never a reason to refuse a resume.
    pub fn native_checkpoints(&self) -> PathBuf {
        self.0.join("native-checkpoints")
    }

    pub fn handoffs(&self) -> PathBuf {
        self.0.join("handoffs")
    }

    pub fn optimize_reports(&self) -> PathBuf {
        self.0.join("optimize")
    }

    /// Inter-agent mailbox: `<state>/mail/<repo_slug>/...`. See
    /// `super::mail` for the storage layout and message format.
    pub fn mail(&self) -> PathBuf {
        self.0.join("mail")
    }

    /// Self-improving loop: `<state>/improve/<repo_slug>/` holds proposals, the
    /// lifecycle ledger and run state. Not workload-writable: proposals carry content that
    /// `zirv improve apply` writes into instruction surfaces.
    pub fn improve(&self) -> PathBuf {
        self.0.join("improve")
    }

    /// Papercuts apart from [`Self::improve`], so a sandboxed worker can file one
    /// (`<state>/improve-papercuts/<repo_slug>/papercuts.jsonl`) without proposals becoming writable.
    pub fn improve_papercuts(&self) -> PathBuf {
        self.0.join("improve-papercuts")
    }

    /// PR/MR watches: `<state>/pr-watch/<session short>/<hash(url)>.json`.
    pub fn pr_watch(&self) -> PathBuf {
        self.0.join("pr-watch")
    }

    /// The state subdirectories a sandboxed worker's own `zirv` calls persist
    /// to (#845): mail, memory, sessions, logs, tasks/groups, workflow,
    /// verification, artifact and telemetry state. Deliberately NOT the bare
    /// root: policy snapshots, the decision log, approvals and hook baselines
    /// must stay unwritable by the workload.
    pub fn workload_writable_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.mail(),
            self.memory(),
            self.sessions(),
            self.logs(),
            self.tasks(),
            self.groups(),
            self.workflows(),
            self.verification(),
            self.artifacts(),
            self.workflow_telemetry(),
            self.adoption(),
            self.intake(),
            self.frontend(),
            self.status_snapshots(),
            self.outputs(),
            self.improve_papercuts(),
        ]
    }

    /// Cross-session memory banks: `<state>/memory/<repo_slug>/...` and the
    /// machine-wide `<state>/memory/_global/...`. See `super::memory` for the
    /// storage layout and entry format.
    pub fn memory(&self) -> PathBuf {
        self.0.join("memory")
    }

    /// `zirv ctx search`'s persisted per-file index: `<state>/search/
    /// <repo_slug>/index.json` (issue #315). See `super::search_index` for
    /// the file layout and change-detection cache.
    pub fn search(&self) -> PathBuf {
        self.0.join("search")
    }

    /// Durable provider-neutral workflow state. Each repository gets an
    /// isolated slug directory; workflow prompts contain only the current
    /// step, while completed-step state stays here across compaction/restart.
    pub fn workflows(&self) -> PathBuf {
        self.0.join("workflows")
    }

    /// Structured verification evidence, separate from workflow state so a
    /// check run can be used before a workflow exists and referenced by later
    /// review/verification phases without embedding its raw logs in prompts.
    pub fn verification(&self) -> PathBuf {
        self.0.join("verification")
    }

    /// Artifact metadata and stable IDs. Artifact payloads remain normal
    /// repository/static files; only compact references are persisted here.
    pub fn artifacts(&self) -> PathBuf {
        self.0.join("artifacts")
    }

    /// Privacy-conscious workflow telemetry. Each event is a bounded
    /// structured record; prompts, source code, and model responses never
    /// enter this tree.
    pub fn workflow_telemetry(&self) -> PathBuf {
        self.0.join("workflow-telemetry")
    }

    /// Issue #223: per-session workflow-adoption bookkeeping, one file per
    /// session id (`<state>/adoption/<session-id>.json`). Session ids are
    /// unique per harness process, so unlike `workflow_telemetry` above this
    /// is not further sliced by repository.
    pub fn adoption(&self) -> PathBuf {
        self.0.join("adoption")
    }

    /// Issue #753: one empty marker file per session whose first prompt the
    /// `UserPromptSubmit` hook has already classified
    /// (`<state>/intake/<hash>`), mirroring `adoption()`'s layout.
    pub fn intake(&self) -> PathBuf {
        self.0.join("intake")
    }

    /// Issue #788 follow-up: the `[headless.effort]` lever's decision, made
    /// ONCE at a session's first headless launch and replayed for every later
    /// launch of the SAME session id (`--resume`, in-place compaction) --
    /// one record per session id (`<state>/headless-effort/<hash>.json`),
    /// mirroring `adoption()`'s own per-session layout. Flipping the
    /// classified effort mid-conversation invalidates Claude's whole prompt
    /// cache, so this exists to make the decision sticky rather than
    /// re-derived from each relaunch's own, possibly differently classified,
    /// prompt text. See `exec.rs`'s `sticky_headless_effort`.
    pub fn headless_effort(&self) -> PathBuf {
        self.0.join("headless-effort")
    }

    /// Issue #246: `status --diff`'s per-session snapshot of the previous
    /// `--diff` call's rendered sections, one file per session id
    /// (`<state>/status-snapshots/<session-id>.json`), mirroring
    /// `adoption()`'s own per-session layout above.
    pub fn status_snapshots(&self) -> PathBuf {
        self.0.join("status-snapshots")
    }

    /// Scope-guard bookkeeping (`zirv skill`-adjacent scope-creep guard on
    /// the Claude hooks): one small per-session record
    /// (`<state>/scope-guard/<hash>.json`), keyed the same way `adoption()`
    /// is -- a hash of the session id, refreshed on every `UserPromptSubmit`
    /// and read back (never re-derived) by the `PreToolUse` checkpoint and
    /// the `Stop` backstop. Mirrors `adoption()`'s own per-session layout.
    pub fn scope_guard(&self) -> PathBuf {
        self.0.join("scope-guard")
    }

    /// Autonomous frontend profiles and visual evidence. Profiles are local
    /// derived state: repository files remain the source of truth and are
    /// never modified while Zirv infers a design direction.
    pub fn frontend(&self) -> PathBuf {
        self.0.join("frontend")
    }

    /// Issue #349: the composed per-session attention model
    /// (`super::attention::SessionStatus`), one file per session
    /// (`<state>/attention/<short>.json`), keyed by the same stable short id
    /// the session registry (`sessions::Record::short`) uses -- mirroring
    /// `adoption()`'s own per-session layout above.
    pub fn attention(&self) -> PathBuf {
        self.0.join("attention")
    }

    /// The dashboard's own state: today, only the spawn-request capability-
    /// token directories `super::dash::spawnreq::request_dir_for` names
    /// under `<state>/dash/<dash_short>-<token>/requests`. A future roster
    /// file (`super::dash::roster`) hangs off this same root.
    pub fn dash(&self) -> PathBuf {
        self.0.join("dash")
    }

    /// Issue #480 (roadmap N11): a native pane's persisted composer draft and
    /// queued input, one file per pane session id
    /// (`<state>/native-panes/<session>.json`), mirroring `adoption()`'s own
    /// per-session layout above. Transient presentation (scroll, selection,
    /// focus, expanded tool calls) is never written here -- only what must
    /// survive a reconnect/resume: the in-progress draft and anything queued
    /// but not yet submitted. See `super::dash::native_pane`.
    pub fn native_panes(&self) -> PathBuf {
        self.0.join("native-panes")
    }

    /// Short on purpose: unix socket paths are capped near 104 bytes on macOS.
    pub fn sockets(&self) -> PathBuf {
        self.0.join("s")
    }

    pub fn logs(&self) -> PathBuf {
        self.0.join("logs")
    }

    /// Machine-wide usage-window state, shared by every session that runs the
    /// statusline tee. One file, not per-session: the windows are per account.
    pub fn usage(&self) -> PathBuf {
        self.0.join("usage.json")
    }

    /// Per-provider usage-window state: `<state>/usage-<provider>.json`. The
    /// windows are per *account*, and one machine can hold accounts with two
    /// different vendors at once (an Anthropic subscription and an OpenAI
    /// one), which the single `usage()` file above cannot represent. The
    /// slug is sanitised by [`provider_slug`], so no provider name can name a
    /// path outside this directory.
    pub fn usage_for(&self, provider: &str) -> PathBuf {
        self.0
            .join(format!("usage-{}.json", provider_slug(provider)))
    }

    /// Poll-marker file: `<state>/poll-<provider>.json`, one `{"last_attempt":
    /// u64}` per provider. `poll::maybe_poll` uses this to throttle real
    /// network polls to `poll_min_interval_secs`, independent of how stale the
    /// stored usage reading looks -- a failed attempt still writes the marker,
    /// so a provider with no working token does not retry every call. The slug
    /// is sanitised by [`provider_slug`], mirroring [`Self::usage_for`].
    pub fn poll_marker_for(&self, provider: &str) -> PathBuf {
        self.0
            .join(format!("poll-{}.json", provider_slug(provider)))
    }

    /// Per-transcript scoring checkpoints. The Stop hook is a fresh process on
    /// every turn, so the only place it can leave its parse position is a file.
    pub fn scoring(&self) -> PathBuf {
        self.0.join("scoring")
    }

    /// Per-transcript usage-scan cache (issue #779): `<state>/usage-scan/
    /// <hash>.json`, one file per transcript, keyed the same way
    /// `scoring()`'s checkpoints are -- a hash of the transcript's own path,
    /// since the path itself is far too long for a filename. Lets
    /// `window::session_spend`/`sum_transcripts` answer from the cache alone
    /// in steady state instead of re-reading and re-parsing every transcript
    /// on the machine on every `zirv ctx usage`/`status` call.
    pub fn usage_scan_cache(&self) -> PathBuf {
        self.0.join("usage-scan")
    }

    /// Session registry: `<state>/sessions/<short8>.json`, one file per live
    /// supervisor. See `super::sessions` for the record format and the short
    /// id derivation, which matches `socket_for`'s own exactly.
    pub fn sessions(&self) -> PathBuf {
        self.0.join("sessions")
    }

    /// `<state>/groups` -- one JSON file per work group (issue #155). A
    /// sibling of `sessions()`, and deliberately NOT inside it: a session is
    /// a live process, a group outlives every process in it and is the
    /// record of what a batch of delegated work was launched under.
    /// `<state>/rollouts` -- one tiny pointer file per session naming the
    /// codex rollout that session actually created. `codex exec` mints its
    /// OWN session id, so a rollout is never named after the zirv session id
    /// and has to be identified once, by start time, and then remembered;
    /// see `adapters::codex::CodexAdapter::transcript_path`.
    pub fn rollouts(&self) -> PathBuf {
        self.0.join("rollouts")
    }

    pub fn groups(&self) -> PathBuf {
        self.0.join("groups")
    }

    /// `<state>/shadow` -- one `<short>.jsonl` file per session (issue #382),
    /// a sibling of [`Self::rollouts`] with the same short-id derivation
    /// (`sessions::short_id`). A harness whose own
    /// transcript is a JSON snapshot or a SQLite database has no line-local
    /// JSONL for the unchanged rot engine to read; `super::transcript_source`
    /// materializes the rows that engine needs into a shadow file here. See
    /// that module for the sync/pruning behaviour -- this method only names
    /// the path, exactly like every other subdirectory accessor on this
    /// type.
    ///
    /// `#[allow(dead_code)]` for the same reason `write_shared` above carries
    /// one: `transcript_source` is dormant until a wave-1 adapter (issues
    /// #384-#386) exists to call it, so nothing outside that module's own
    /// tests names this method yet.
    pub fn shadow(&self) -> PathBuf {
        self.0.join("shadow")
    }

    /// `<state>/reservations/<provider-slug>.json` -- one ledger per provider
    /// of expected token spend for admitted-but-unsettled delegated work
    /// (issue #358, task T3). A sibling of `groups()`, not inside it: a work
    /// group's own `reserved_tokens` tracks a ceiling per GROUP, while this
    /// ledger tracks the same in-flight-spend idea per PROVIDER, across every
    /// group and every ungrouped delegation, so a capacity snapshot can ask
    /// "how much does this provider already owe, machine-wide" without
    /// walking every group record. The slug is sanitised by [`provider_slug`],
    /// mirroring [`Self::usage_for`].
    pub fn reservations(&self) -> PathBuf {
        self.0.join("reservations")
    }

    /// Issue #319: worktree ownership records -- one append-only JSONL file
    /// per repository slug, `<state>/worktrees/<repo-slug>.jsonl`. See
    /// `super::worktree` for the record format and the "materialized by
    /// path" read contract (later lines for the same `path` supersede
    /// earlier ones).
    pub fn worktrees(&self) -> PathBuf {
        self.0.join("worktrees")
    }

    /// Issue #319: where `super::worktree::archive_untracked` copies a
    /// pruned worktree's untracked files before `git worktree remove` ever
    /// runs -- `<state>/archive/worktree-prune/<slug>-<unix-ts>/...`.
    /// Untracked content a prune decision leaves behind is moved here, never
    /// destroyed outright.
    pub fn worktree_archive(&self) -> PathBuf {
        self.0.join("archive").join("worktree-prune")
    }

    /// `<state>/objective` -- one JSON file per repository's durable
    /// objective (issue #285), keyed by `state::repo_slug`. Outlives any one
    /// `exec`/`loop` session or restart the way `groups()` outlives any one
    /// delegated worker.
    pub fn objective(&self) -> PathBuf {
        self.0.join("objective")
    }

    /// `<state>/coordinator` -- one JSON file per repository holding the
    /// native coordinator's task graph, decisions, evidence references and
    /// user constraints (issue #485, roadmap N16), keyed by
    /// `state::repo_slug` exactly the way `objective()` is, and for the same
    /// reason: the plan outlives any one coordinating session, which is what
    /// lets a restarted coordinator pick the graph back up instead of
    /// re-deriving it from a transcript.
    pub fn coordinator(&self) -> PathBuf {
        self.0.join("coordinator")
    }

    /// `<state>/restart-chains` -- one JSON file per chain key (issue #310,
    /// 3b), keyed by `state::repo_slug` the same way `objective()` is: a
    /// sibling of it, and for the same reason -- this outlives any one
    /// `exec`/`loop` invocation or restart, chaining inter-boot gaps ACROSS
    /// process boundaries rather than within one.
    pub fn restart_chains(&self) -> PathBuf {
        self.0.join("restart-chains")
    }

    /// `<state>/tasks/<repo-slug>/events.jsonl` -- durable task-card event log
    /// (issue #317). One append-only event stream per repository, keyed by
    /// `state::repo_slug` the same way `objective()`/`restart_chains()` are: a
    /// task card outlives any one delegated worker or supervising process,
    /// which is exactly why it is an event log rather than a per-record file
    /// like `groups()` -- replaying it (`task::materialize`) is what lets a
    /// fresh orchestrator or a human reconstruct every card's current state
    /// after a crash.
    pub fn tasks(&self) -> PathBuf {
        self.0.join("tasks")
    }

    /// `<state>/delegations/<repo-slug>/<delegation-id>.json` -- one durable
    /// record per delegation (issue #479, roadmap N10), keyed by
    /// `state::repo_slug` the same way `tasks()` is. A delegation record
    /// outlives the worker it launched and the process that launched it: it
    /// carries the launch receipt written BEFORE anything ran, the stable
    /// worker handle, and every terminal outcome already published, so a
    /// consumer that saw a completion twice can tell the second copy apart
    /// from a genuinely new one.
    pub fn delegations(&self) -> PathBuf {
        self.0.join("delegations")
    }

    /// Issue #178: captured operator-approved permission prompts, ready for
    /// `permissions::propose`'s safe-list classifier -- `<state>/approvals/
    /// *.jsonl`, one file per day (see `log::append_safety`'s own doc
    /// comment for why day-bucketing: a hard time boundary without a
    /// cross-process truncate race between concurrent writers). A sibling of
    /// `logs()`, not inside it: these are the operator's own approval
    /// decisions distilled from transcripts, not a hook's own rotation
    /// verdicts.
    pub fn approvals(&self) -> PathBuf {
        self.0.join("approvals")
    }

    /// Issue #298: cached harness-liveness probe verdicts, one file per
    /// repository slug (`<state>/probes/<repo-slug>.json`). Keyed by repo
    /// rather than by session id, unlike `adoption()`/`status_snapshots()`
    /// above: a session id is minted fresh per harness process (see
    /// `adoption()`'s own doc comment), and `run_loop` in particular mints a
    /// new one every cycle, so a strictly per-session file would never be
    /// read back by the one launch path that most needs reuse. See
    /// `adapters::ProbeCache`'s own doc comment for the TTL that keeps a
    /// repo-scoped cache from going stale forever instead.
    pub fn probes(&self) -> PathBuf {
        self.0.join("probes")
    }

    /// Issue #420: the hook-integrity baseline -- `<state>/hooks/
    /// baseline.json`, one SHA-256 per hook slot (`"<event>|<matcher-or-
    /// empty>"`) per target settings/hooks file path, recorded whenever
    /// `setup::install_claude_integration`/`install_codex_hooks` actually
    /// write a hook entry. See `super::hook_integrity` for the classify/
    /// heal/warn logic built on it.
    pub fn hook_baseline(&self) -> PathBuf {
        self.0.join("hooks").join("baseline.json")
    }

    /// Issue #420: the once-a-day drift-warning marker -- `<state>/hooks/
    /// warn-marker`, an empty file whose mtime gates the "at most once per
    /// 24h" repeat. A sibling of [`Self::hook_baseline`], not inside it: the
    /// baseline is durable integrity data, this is a disposable throttle a
    /// missing or unreadable file always fails open on (see
    /// `super::hook_integrity::warning_due`).
    pub fn hook_warn_marker(&self) -> PathBuf {
        self.0.join("hooks").join("warn-marker")
    }

    /// First 8 hex characters of the session id keep the socket path short.
    pub fn socket_for(&self, session: &str) -> PathBuf {
        let short: String = session
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(8)
            .collect();
        self.sockets().join(format!("{short}.sock"))
    }

    /// Test seam: production creates each subdirectory as it first writes
    /// to it, so nothing needs the whole tree up front.
    #[cfg(test)]
    pub fn ensure(&self) -> CtxResult<()> {
        create_private_dir_all(&self.handoffs())?;
        create_private_dir_all(&self.sockets())?;
        create_private_dir_all(&self.logs())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn a_test_never_resolves_a_state_dir_outside_the_temp_dir() {
        let fallback = std::env::temp_dir()
            .canonicalize()
            .expect("temp")
            .join(format!("zirv-test-state-{}", std::process::id()))
            .join("zirv/ctx");
        for outside in [
            Some("/Users/someone/Library/Application Support/zirv/ctx".to_string()),
            Some(format!("{}/../escape", std::env::temp_dir().display())),
            None,
        ] {
            let env: HashMap<String, String> = outside
                .iter()
                .map(|raw| (STATE_ENV.to_string(), raw.clone()))
                .collect();
            let state = StateDir::resolve(&|k| env.get(k).cloned()).expect("resolve");
            assert_eq!(state.root(), fallback, "{outside:?}");
        }
        let inside = tempfile::tempdir().expect("tempdir").keep().join("state");
        let env: HashMap<String, String> =
            [(STATE_ENV.to_string(), inside.display().to_string())].into();
        let state = StateDir::resolve(&|k| env.get(k).cloned()).expect("resolve");
        assert_eq!(state.root(), inside);
    }

    #[test]
    fn env_override_wins_and_paths_hang_off_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let env: HashMap<String, String> =
            [(STATE_ENV.to_string(), tmp.path().display().to_string())].into();
        let state = StateDir::resolve(&|k| env.get(k).cloned()).expect("resolve");

        assert_eq!(state.root(), tmp.path());
        assert_eq!(state.handoffs(), tmp.path().join("handoffs"));
        assert_eq!(state.sockets(), tmp.path().join("s"));
        assert_eq!(state.logs(), tmp.path().join("logs"));

        state.ensure().expect("ensure");
        assert!(state.handoffs().is_dir());
        assert!(state.sockets().is_dir());
        assert!(state.logs().is_dir());
    }

    #[test]
    fn create_new_private_never_overwrites_an_existing_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("requests");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("req-collision.json");
        std::fs::write(&path, "already here").expect("pre-create");

        // `create_new_private` refuses to clobber an existing file; simulate
        // the collision directly against the private writer rather than
        // hoping for an actual uuid collision.
        let err = create_new_private(&path, "{}").expect_err("must not overwrite");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    }

    /// M6 only held for files zirv created. Writing over one that already
    /// existed kept whatever permissions it had, so `--out` onto a path the
    /// operator had touched first produced a world-readable report full of
    /// transcript excerpts.
    #[cfg(unix)]
    #[test]
    fn writing_over_an_existing_file_still_makes_it_private() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("report.md");
        std::fs::write(&path, "placeholder").expect("pre-create");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

        write_private(&path, "secrets").expect("write");

        let mode = std::fs::metadata(&path).expect("stat").permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "an existing file is made private too");
    }

    /// One file per session, and nothing else ever removed them: the scoring
    /// checkpoints and prompt files grew for the life of the machine.
    #[test]
    fn pruning_keeps_the_newest_and_drops_the_rest() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        let base = std::time::SystemTime::now();

        for index in 0..10u32 {
            let path = dir.join(format!("{index}.json"));
            std::fs::write(&path, "x").expect("write");
            // Explicit mtimes: the filesystem's own resolution is too coarse
            // to order ten writes made in the same instant.
            std::fs::File::options()
                .write(true)
                .open(&path)
                .expect("open")
                .set_modified(base + std::time::Duration::from_secs(index as u64))
                .expect("set_modified");
        }

        prune_to_newest(dir, 3);

        let mut left: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        left.sort();
        assert_eq!(left, vec!["7.json", "8.json", "9.json"]);
    }

    #[test]
    fn pruning_a_directory_that_is_not_there_is_not_an_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        prune_to_newest(&tmp.path().join("absent"), 3);
    }

    #[test]
    fn default_root_ends_with_zirv_ctx() {
        let env: HashMap<String, String> = HashMap::new();
        let state = StateDir::resolve(&|k| env.get(k).cloned()).expect("resolve");
        assert!(
            state.root().ends_with("zirv/ctx"),
            "got {}",
            state.root().display()
        );
    }

    #[test]
    fn socket_paths_stay_short_enough_for_macos() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        let path = state.socket_for("00000000-0000-4000-8000-000000000001");
        assert!(
            path.ends_with(std::path::Path::new("s").join("00000000.sock")),
            "got {}",
            path.display()
        );
    }

    #[test]
    fn repo_slug_is_filesystem_safe() {
        let path = Path::new("/Users/x/Documents/my repo.git");
        let slug = repo_slug(path);
        assert!(slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert_eq!(slug, repo_slug(path));
        let (folded, hash) = slug.rsplit_once('-').expect("hash suffix");
        assert_eq!(folded, "-Users-x-Documents-my-repo-git");
        assert_eq!(hash, "61193613");
    }

    #[test]
    fn the_global_memory_slug_cannot_collide_with_a_repository_slug() {
        let repo = tempfile::tempdir().expect("tempdir");
        let slug = repo_slug(&repo.path().join("_global"));
        assert_ne!(slug, super::super::memory::GLOBAL_SLUG);
        assert!(
            super::super::memory::GLOBAL_SLUG
                .chars()
                .any(|ch| !ch.is_ascii_alphanumeric() && ch != '-'),
            "the reserved global slug must contain a character repo_slug never emits"
        );
    }

    #[test]
    fn repository_slugs_distinguish_paths_that_fold_to_the_same_stem() {
        for (left, right) in [
            ("/x/client_a", "/x/client-a"),
            ("/x/foo.bar", "/x/foo-bar"),
            ("/a/b-c", "/a-b/c"),
        ] {
            assert_ne!(repo_slug(Path::new(left)), repo_slug(Path::new(right)));
        }
    }

    fn legacy_fixture(root: &Path, home: &Path, slug: &str, contents: &str) -> Vec<PathBuf> {
        LEGACY_SLUG_LAYOUTS
            .iter()
            .map(|&(dir, kind, _)| {
                let path = kind.path(root, Some(home), dir, slug).expect("layout path");
                let payload = if matches!(kind, SlugEntry::Directory) {
                    path.join("entry")
                } else {
                    path
                };
                std::fs::create_dir_all(payload.parent().expect("parent")).expect("mkdir");
                std::fs::write(&payload, contents).expect("write");
                payload
            })
            .collect()
    }

    #[test]
    fn legacy_state_moves_every_layout_once_with_contents_intact() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let _home = super::super::testenv::HomeGuard::set(&home);
        let root = tmp.path().join("state");
        let sources = legacy_fixture(&root, &home, "legacy", "retained");
        adopt_legacy_slug_state(&root, "legacy", "current");
        adopt_legacy_slug_state(&root, "legacy", "current");
        for (source, &(dir, kind, _)) in sources.iter().zip(LEGACY_SLUG_LAYOUTS) {
            assert!(!source.exists(), "{}", source.display());
            let target = kind
                .path(&root, Some(&home), dir, "current")
                .expect("target");
            let payload = if matches!(kind, SlugEntry::Directory) {
                target.join("entry")
            } else {
                target
            };
            assert_eq!(std::fs::read_to_string(payload).expect("read"), "retained");
        }
    }

    #[test]
    fn legacy_workspace_setup_progress_moves_with_its_repository_slug() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let source = tmp
            .path()
            .join("worktrees")
            .join("legacy")
            .join("abcd1234-setup.jsonl");
        std::fs::create_dir_all(source.parent().expect("parent")).expect("mkdir");
        std::fs::write(&source, "completed-step").expect("write");

        adopt_legacy_slug_state(tmp.path(), "legacy", "current");

        assert!(!source.exists());
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("worktrees/current/abcd1234-setup.jsonl"))
                .expect("migrated progress"),
            "completed-step"
        );
    }

    #[test]
    fn a_destination_created_before_the_rename_is_never_replaced() {
        let tmp = tempfile::tempdir().expect("tempdir");
        for directory in [false, true] {
            let source = tmp
                .path()
                .join(if directory { "old-dir" } else { "old-file" });
            let target = tmp
                .path()
                .join(if directory { "new-dir" } else { "new-file" });
            if directory {
                std::fs::create_dir(&source).expect("source");
                std::fs::create_dir(&target).expect("target");
            } else {
                std::fs::write(&source, "old").expect("source");
                std::fs::write(&target, "current").expect("target");
            }
            assert_eq!(
                rename_legacy_entry(&source, &target)
                    .expect_err("destination exists")
                    .kind(),
                std::io::ErrorKind::AlreadyExists
            );
            assert!(source.exists());
            if !directory {
                assert_eq!(std::fs::read_to_string(&target).expect("target"), "current");
            }
        }
    }

    #[test]
    fn legacy_state_never_overwrites_an_existing_current_bucket() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let _home = super::super::testenv::HomeGuard::set(&home);
        let root = tmp.path().join("state");
        let sources = legacy_fixture(&root, &home, "legacy", "old");
        let targets = legacy_fixture(&root, &home, "current", "new");
        adopt_legacy_slug_state(&root, "legacy", "current");
        for (source, target) in sources.iter().zip(targets) {
            assert_eq!(std::fs::read_to_string(source).expect("legacy"), "old");
            assert_eq!(std::fs::read_to_string(target).expect("current"), "new");
        }
    }

    #[test]
    fn legacy_state_migration_never_moves_or_targets_the_global_slug() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let home = tmp.path().join("home");
        let _home = super::super::testenv::HomeGuard::set(&home);
        let global = super::super::memory::GLOBAL_SLUG;
        let sources = legacy_fixture(tmp.path(), &home, global, "global");
        let legacy = legacy_fixture(tmp.path(), &home, "legacy", "repo");
        adopt_legacy_slug_state(tmp.path(), global, "current");
        adopt_legacy_slug_state(tmp.path(), "legacy", global);
        for path in sources {
            assert_eq!(std::fs::read_to_string(path).expect("global"), "global");
        }
        for path in legacy {
            assert_eq!(std::fs::read_to_string(path).expect("legacy"), "repo");
        }
        assert!(!tmp.path().join("memory/current").exists());
    }

    #[test]
    fn only_a_repository_adopts_state_even_if_its_slug_was_resolved_before_it_existed() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = tmp.path().join("state");
        let _env = super::super::testenv::VarGuard::set(&[(
            STATE_ENV,
            Some(state.to_str().expect("state")),
        )]);
        let canonical_root = tmp.path().canonicalize().expect("canonical root");
        for path in [
            canonical_root.join("ordinary-directory"),
            canonical_root.join("missing"),
        ] {
            if path.ends_with("ordinary-directory") {
                std::fs::create_dir(&path).expect("mkdir");
            }
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            let legacy: String = display_path(&canonical)
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            let bank = state.join("memory").join(&legacy);
            std::fs::create_dir_all(&bank).expect("bank");
            let slug = repo_slug(&path);
            assert!(bank.exists());
            assert!(!state.join("memory").join(&slug).exists());
            std::fs::create_dir_all(path.join(".git")).expect("repository");
            let current = repo_slug(&path);
            assert!(!bank.exists());
            assert!(state.join("memory").join(current).exists());
        }
    }

    #[test]
    fn every_repo_slug_consumer_is_represented_in_the_migration_layouts() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let consumers: HashSet<&str> = LEGACY_SLUG_LAYOUTS
            .iter()
            .flat_map(|(_, _, modules)| modules.iter().copied())
            .collect();
        let pattern = regex::Regex::new(r"\brepo_slug\s*\(").expect("regex");
        let mut pending = vec![root.clone()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(dir).expect("source directory") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let module = path
                    .strip_prefix(&root)
                    .expect("relative")
                    .to_string_lossy()
                    .replace('\\', "/");
                if module != "commands/ctx/state.rs"
                    && pattern.is_match(&std::fs::read_to_string(&path).expect("source"))
                {
                    assert!(
                        consumers.contains(module.as_str()),
                        "{module} needs a migration layout or an entry with the bucket it consumes"
                    );
                }
            }
        }
    }

    // -- display_path (issue #101) ---------------------------------------

    #[cfg(windows)]
    #[test]
    fn display_path_strips_the_windows_verbatim_prefix() {
        assert_eq!(display_path(std::path::Path::new(r"\\?\D:\x\y")), r"D:\x\y");
    }

    #[cfg(windows)]
    #[test]
    fn display_path_strips_the_windows_verbatim_unc_prefix() {
        assert_eq!(
            display_path(std::path::Path::new(r"\\?\UNC\srv\share\x")),
            r"\\srv\share\x"
        );
    }

    #[test]
    fn display_path_leaves_a_plain_path_alone() {
        let plain = std::path::Path::new("some/plain/path");
        assert_eq!(display_path(plain), plain.to_string_lossy());
    }

    #[cfg(windows)]
    #[test]
    fn repo_slug_preserves_claudes_transcript_stem_before_the_hash() {
        let repo = crate::commands::ctx::testenv::repo();
        assert_eq!(
            repo_slug(repo.path()).rsplit_once('-').expect("suffix").0,
            super::super::adapters::claude::project_slug(repo.path())
        );
    }

    /// One repository, one slug, whichever spelling of its path a caller
    /// happens to hold. Callers reach this from both sides -- a canonicalized
    /// path in one place, a raw `--repo` value or `current_dir()` in another --
    /// and a split slug means events written where the reader never looks.
    #[cfg(unix)]
    #[test]
    fn two_spellings_of_one_repository_share_a_slug() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let real = tmp.path().join("repo");
        std::fs::create_dir(&real).expect("mkdir");
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        assert_eq!(repo_slug(&link), repo_slug(&real));
        assert_eq!(
            repo_slug(&real.join(".")),
            repo_slug(&real),
            "a path that needs normalising resolves to the same slug"
        );
        // A path that does not exist keeps its own text, as before.
        let missing = tmp.path().join("gone");
        assert_eq!(repo_slug(&missing), {
            let mut expected = String::new();
            for ch in missing.to_string_lossy().chars() {
                expected.push(if ch.is_ascii_alphanumeric() || ch == '-' {
                    ch
                } else {
                    '-'
                });
            }
            let hash: String = Sha256::digest(display_path(&missing).as_bytes())[..4]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            format!("{expected}-{hash}")
        });
    }

    #[cfg(unix)]
    fn mode_of(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
            .permissions()
            .mode()
            & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn the_state_directory_is_private_to_its_owner() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        state.ensure().expect("ensure");

        for dir in [
            state.root().to_path_buf(),
            state.handoffs(),
            state.sockets(),
            state.logs(),
        ] {
            assert_eq!(
                mode_of(&dir),
                0o700,
                "{} is readable by other users",
                dir.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn state_files_are_private_to_their_owner() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("state");
        create_private_dir_all(&root).expect("mkdir");

        let appended = root.join("appended.jsonl");
        drop(open_private_append(&appended).expect("append"));
        assert_eq!(mode_of(&appended), 0o600);

        let written = root.join("written.md");
        write_private(&written, "handoff").expect("write");
        assert_eq!(mode_of(&written), 0o600);
        assert_eq!(
            std::fs::read_to_string(&written).expect("read"),
            "handoff",
            "a private file is still a normal file"
        );
    }

    /// MED-2: `write_private` is atomic (temp sibling + rename), so a reader
    /// racing a rewrite never observes the zero-length truncation window a
    /// plain `std::fs::write` leaves. Hammer a rewrite in one thread while
    /// another reads and asserts the file, when present, is always one of the
    /// two whole contents -- never empty or partial.
    #[test]
    fn concurrent_reads_of_a_rewritten_file_never_see_a_partial_write() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("record.json");
        let a = "A".repeat(64 * 1024);
        let b = "B".repeat(64 * 1024);
        let (a_len, b_len) = (a.len(), b.len());
        // Seed one so the reader always finds a file to read.
        write_private(&path, &a).expect("seed");

        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = stop.clone();
        let reader_path = path.clone();
        let reader = std::thread::spawn(move || {
            while !reader_stop.load(Ordering::Relaxed) {
                if let Ok(contents) = std::fs::read_to_string(&reader_path) {
                    assert!(
                        contents.len() == a_len || contents.len() == b_len,
                        "a reader must never observe a partial/empty file: saw {} bytes",
                        contents.len()
                    );
                }
            }
        });

        for i in 0..1000 {
            let contents = if i % 2 == 0 { &a } else { &b };
            write_private(&path, contents).expect("write");
        }
        stop.store(true, Ordering::Relaxed);
        reader
            .join()
            .expect("reader thread panicked on a partial read");
    }

    /// `write_shared` gets the same atomic temp-sibling-then-`rename`
    /// guarantee as `write_private` -- required for the memory shared
    /// scope's key-addressed files, where a concurrent reader/writer race on
    /// the very same path is the expected case, not an edge case. Same
    /// pattern as `concurrent_reads_of_a_rewritten_file_never_see_a_partial_
    /// write` above, using `write_shared` instead of `write_private`: a
    /// sequential write-then-read only proves two full writes each
    /// round-trip, not that a reader racing a rewrite never sees a partial
    /// one.
    #[test]
    fn concurrent_reads_of_a_rewritten_shared_file_never_see_a_partial_write() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("shared-entry.md");
        let a = "A".repeat(64 * 1024);
        let b = "B".repeat(64 * 1024);
        let (a_len, b_len) = (a.len(), b.len());
        write_shared(&path, &a).expect("seed");

        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = stop.clone();
        let reader_path = path.clone();
        let reader = std::thread::spawn(move || {
            while !reader_stop.load(Ordering::Relaxed) {
                if let Ok(contents) = std::fs::read_to_string(&reader_path) {
                    assert!(
                        contents.len() == a_len || contents.len() == b_len,
                        "a reader must never observe a partial/empty shared file: saw {} bytes",
                        contents.len()
                    );
                }
            }
        });

        for i in 0..1000 {
            let contents = if i % 2 == 0 { &a } else { &b };
            write_shared(&path, contents).expect("write");
        }
        stop.store(true, Ordering::Relaxed);
        reader
            .join()
            .expect("reader thread panicked on a partial read");
    }

    /// Review round 1 on #582's fix: a direct unit test of the guard itself,
    /// covering the three cases its doc comment promises -- the race tests
    /// on `apply_patch`/`write_file` only exercise the "mismatch" branch,
    /// synchronized on real thread timing; this pins all three
    /// deterministically, with no threads at all.
    #[test]
    fn write_atomic_bytes_if_unchanged_covers_its_three_outcomes() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("guarded.txt");

        // Unchanged: the destination still matches what the caller
        // validated, so the replace goes through.
        std::fs::write(&path, "before").expect("seed");
        let before_sha = hex_sha256(b"before");
        let result = write_atomic_bytes_if_unchanged(&path, b"after", false, &before_sha)
            .expect("io must succeed");
        assert_eq!(result, None, "an unchanged destination must be replaced");
        assert_eq!(std::fs::read(&path).expect("read"), b"after");

        // Mismatch: the destination changed since the caller's own
        // precondition check landed on `before_sha` -- refused, and the
        // external bytes must survive untouched.
        std::fs::write(&path, "raced").expect("simulate an external edit");
        let result = write_atomic_bytes_if_unchanged(&path, b"clobber", false, &before_sha)
            .expect("io must succeed");
        assert_eq!(
            result,
            Some(hex_sha256(b"raced")),
            "a changed destination must be refused and report its current hash"
        );
        assert_eq!(
            std::fs::read(&path).expect("read"),
            b"raced",
            "the racing external edit must survive, never the refused replacement"
        );

        // Missing destination vs. a non-empty expected hash: a destination
        // that vanished since the caller's check is exactly as much "the
        // destination changed" as one whose content differs, and must be
        // refused the same way rather than treated as a fresh create.
        let missing = tmp.path().join("never-existed.txt");
        let result = write_atomic_bytes_if_unchanged(&missing, b"content", false, &before_sha)
            .expect("io must succeed");
        assert_eq!(
            result,
            Some(hex_sha256(b"")),
            "a missing destination must report the empty-bytes hash, not silently write"
        );
        assert!(
            !missing.exists(),
            "a refused write must never create the destination"
        );
    }

    /// Unlike `write_private`, `write_shared` must not force 0600: it writes
    /// ordinary repository content, so it should get whatever permissions a
    /// plain file write in the same directory would (whatever the process
    /// umask says), not the "machine-local secret" treatment.
    #[cfg(unix)]
    #[test]
    fn write_shared_uses_ordinary_permissions_not_write_privates_forced_0600() {
        let tmp = tempfile::tempdir().expect("tempdir");

        let shared_path = tmp.path().join("shared.md");
        write_shared(&shared_path, "hello").expect("write_shared");
        let control_path = tmp.path().join("control.md");
        std::fs::write(&control_path, "hello").expect("control write");
        assert_eq!(
            mode_of(&shared_path),
            mode_of(&control_path),
            "write_shared must use the same ordinary, umask-respecting permissions as a plain file write, not write_private's forced 0600"
        );

        let private_path = tmp.path().join("private.md");
        write_private(&private_path, "hello").expect("write_private");
        assert_eq!(
            mode_of(&private_path),
            0o600,
            "sanity: write_private is still forced 0600 regardless of umask"
        );
    }

    /// `rename` replaces the directory entry itself rather than following
    /// it, so writing over a path that is currently a symlink must replace
    /// the link with a regular file -- never dereference it and write
    /// through to wherever it pointed. Load-bearing for the memory shared
    /// scope: a repo could otherwise commit `.zirv/memory/some-key.md` as a
    /// symlink to an arbitrary file on the machine.
    #[cfg(unix)]
    #[test]
    fn write_shared_replaces_a_symlinked_target_rather_than_writing_through_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, "secret").expect("write outside");
        let linked = tmp.path().join("linked.md");
        std::os::unix::fs::symlink(&outside, &linked).expect("symlink");

        write_shared(&linked, "new content").expect("write over symlink");

        assert_eq!(
            std::fs::read_to_string(&outside).expect("read outside"),
            "secret",
            "the symlink target must never be written through"
        );
        assert!(
            !std::fs::symlink_metadata(&linked)
                .expect("meta")
                .file_type()
                .is_symlink(),
            "the symlink itself must be replaced by a regular file"
        );
        assert_eq!(
            std::fs::read_to_string(&linked).expect("read linked"),
            "new content"
        );
    }

    #[test]
    fn the_usage_file_hangs_off_the_state_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        assert_eq!(state.usage(), tmp.path().join("usage.json"));
    }

    #[test]
    fn the_per_provider_usage_file_hangs_off_the_state_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        assert_eq!(
            state.usage_for("anthropic"),
            tmp.path().join("usage-anthropic.json")
        );
        assert_eq!(
            state.usage(),
            tmp.path().join("usage.json"),
            "the legacy global file is untouched"
        );
    }

    /// A provider slug names a file, so it must never be able to name a
    /// path: every separator and every `.` is folded to `-`, so the result
    /// always stays a single component inside the state root.
    #[test]
    fn a_provider_slug_can_never_escape_the_state_directory() {
        assert_eq!(provider_slug("anthropic"), "anthropic");
        assert_eq!(provider_slug("OpenAI"), "openai");
        assert_eq!(provider_slug("../../etc/passwd"), "------etc-passwd");
        assert_eq!(provider_slug("a b\\c"), "a-b-c");
        assert_eq!(provider_slug(""), "unknown");
        assert_eq!(provider_slug("..."), "---");

        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        let escaped = state.usage_for("../../../etc/passwd");
        assert_eq!(
            escaped.parent(),
            Some(tmp.path()),
            "still a direct child of the state root: {}",
            escaped.display()
        );
    }

    #[test]
    fn the_dash_dir_hangs_off_the_state_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        assert_eq!(state.dash(), tmp.path().join("dash"));
    }

    #[test]
    fn the_objective_dir_hangs_off_the_state_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        assert_eq!(state.objective(), tmp.path().join("objective"));
    }

    #[test]
    fn the_restart_chains_dir_hangs_off_the_state_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        assert_eq!(state.restart_chains(), tmp.path().join("restart-chains"));
    }

    #[test]
    fn the_tasks_dir_hangs_off_the_state_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        assert_eq!(state.tasks(), tmp.path().join("tasks"));
    }

    #[test]
    fn the_reservations_dir_hangs_off_the_state_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        assert_eq!(state.reservations(), tmp.path().join("reservations"));
    }

    #[test]
    fn the_shadow_dir_hangs_off_the_state_root() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        assert_eq!(state.shadow(), tmp.path().join("shadow"));
    }

    /// `shadow()` itself is a pure path accessor, exactly like every sibling
    /// above -- the actual mkdir-plus-prune sweep happens in
    /// `transcript_source::ShadowTranscript::for_session` the first time a
    /// session touches it (see that module's own pruning test for the
    /// behaviour); this only pins down that the path stays a direct child of
    /// the state root and is not created just by asking for it.
    #[test]
    fn the_shadow_dir_is_not_created_merely_by_naming_it() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().to_path_buf());
        let dir = state.shadow();
        assert!(!dir.exists(), "naming the path must not be a side effect");
    }
}
