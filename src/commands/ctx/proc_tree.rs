//! Process ancestry: is a pid this process or one of its ancestors?
//!
//! The decision is a pure function over a process-table lookup (pid -> parent pid and start
//! stamp); each platform only fills that lookup. A pid taken from the registry or a session record
//! may only ever cause a refusal here: trust comes from the live process tree, never from the file.

/// One row of the process table: the parent pid and a start stamp that is comparable only
/// between processes read by the same platform reader in the same boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcInfo {
    pub ppid: u32,
    pub start: u64,
}

/// Longest parent chain the walk follows.
pub const MAX_STEPS: usize = 64;

/// Whether `target` is `me` or one of its ancestors in the table `lookup` describes. Fails closed:
/// an unreadable row, a parent that started after its child (a recycled pid), a cycle, or a chain
/// longer than [`MAX_STEPS`] all answer "no".
#[cfg_attr(not(unix), allow(dead_code))] // the approvals hook that calls it is unix-only
pub fn is_ancestor_in(lookup: &dyn Fn(u32) -> Option<ProcInfo>, me: u32, target: u32) -> bool {
    if target == 0 {
        return false;
    }
    if me == target {
        return true;
    }
    let Some(ProcInfo {
        ppid: mut parent,
        start: mut child_start,
    }) = lookup(me)
    else {
        return false;
    };
    for _ in 0..MAX_STEPS {
        if parent == 0 {
            return false;
        }
        let Some(row) = lookup(parent) else {
            return false;
        };
        if row.start > child_start {
            return false;
        }
        if parent == target {
            return true;
        }
        (parent, child_start) = (row.ppid, row.start);
    }
    false
}

/// Whether `pid` is this process or one of its ancestors, read from the live process table.
#[cfg_attr(not(unix), allow(dead_code))]
pub fn is_self_or_ancestor(pid: u32) -> bool {
    is_ancestor_in(&read, std::process::id(), pid)
}

/// One row of the process table the self-check reads: the ancestry facts plus whether the
/// executable is a zirv binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcRow {
    pub ppid: u32,
    pub start: u64,
    pub is_zirv: bool,
}

/// Whether `me` may host the web UI: no ancestor is an "agent edge" (a process that is not a zirv
/// executable but whose parent is one: an agent, hook or MCP child of a supervisor).
#[cfg(test)]
pub fn passes_self_check_in(lookup: &dyn Fn(u32) -> Option<ProcRow>, me: u32) -> bool {
    ancestry_clean_in(lookup, me, &|_| false)
}

/// [`passes_self_check_in`] for any pid, which additionally fails when `refused` holds for `me` or
/// for any ancestor pid the walk reaches. `refused` is how a registry record may influence the
/// answer: it can only refuse, never turn a tainted chain clean.
pub fn ancestry_clean_in(
    lookup: &dyn Fn(u32) -> Option<ProcRow>,
    me: u32,
    refused: &dyn Fn(u32) -> bool,
) -> bool {
    if refused(me) {
        return false;
    }
    // An unreadable self row cannot prove anything.
    let Some(mut child) = lookup(me) else {
        return false;
    };
    let mut child_is_zirv_exe = child.is_zirv;
    for _ in 0..MAX_STEPS {
        let parent = child.ppid;
        if parent == 0 {
            return true;
        }
        if refused(parent) {
            return false;
        }
        // An unreadable ancestor (another user's, or gone) ends the walk: a zirv parent is ours and readable.
        let Some(row) = lookup(parent) else {
            return true;
        };
        // A parent that started after its child is a recycled pid, not a real ancestor.
        if row.start > child.start {
            return true;
        }
        if row.is_zirv && !child_is_zirv_exe {
            return false;
        }
        child_is_zirv_exe = row.is_zirv;
        child = row;
    }
    true
}

/// Whether the executable at `path` is a zirv binary: the file name is exactly `zirv` (ignoring a
/// Windows `.exe` suffix and case), or it is this process's own executable (a renamed or test
/// binary). A same-NAME rule would let an agent run a zirv copy named like its own agent binary.
pub fn exe_is_zirv(path: &str, own: &str) -> bool {
    if name_of(path) == "zirv" {
        return true;
    }
    if path.is_empty() || own.is_empty() {
        return false;
    }
    let canon = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| p.into());
    canon(path) == canon(own)
}

/// Whether the live process `pid` runs a zirv executable; `None` when its image cannot be read.
pub fn pid_is_zirv(pid: u32) -> Option<bool> {
    let own = exe_path(std::process::id()).unwrap_or_default();
    exe_path(pid).map(|path| exe_is_zirv(&path, &own))
}

/// Whether the live process `pid` runs the very executable this process runs (canonical path),
/// for the control socket where a binary merely NAMED zirv is not enough. `None` when either
/// image cannot be read; a Linux image whose file was replaced or deleted never matches.
pub fn pid_is_this_exe(pid: u32) -> Option<bool> {
    let own = exe_path_raw(std::process::id())?;
    let theirs = exe_path_raw(pid)?;
    Some(same_exe(&own, &theirs))
}

/// Equal canonical paths, and neither a Linux `(deleted)` link: an unreadable path is not equal.
fn same_exe(a: &str, b: &str) -> bool {
    if a.ends_with(" (deleted)") || b.ends_with(" (deleted)") {
        return false;
    }
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// `exe_path`, but a Linux link keeps its ` (deleted)` suffix so the caller can refuse it.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn exe_path_raw(pid: u32) -> Option<String> {
    let link = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    Some(link.to_string_lossy().into_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn exe_path_raw(pid: u32) -> Option<String> {
    exe_path(pid)
}

fn name_of(path: &str) -> String {
    let base = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let lower = base.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

/// Whether this process may host the web UI, read from the live process table.
pub fn passes_self_check() -> bool {
    peer_ancestry_clean(std::process::id(), &|_| false)
}

/// [`ancestry_clean_in`] for `pid`, read from the live process table.
pub fn peer_ancestry_clean(pid: u32, refused: &dyn Fn(u32) -> bool) -> bool {
    // This process's own image path, so a renamed or test binary still counts as zirv.
    let own = exe_path(std::process::id()).unwrap_or_default();
    ancestry_clean_in(
        &|pid| {
            let info = read(pid)?;
            let is_zirv = exe_path(pid).is_some_and(|path| exe_is_zirv(&path, &own));
            Some(ProcRow {
                ppid: info.ppid,
                start: info.start,
                is_zirv,
            })
        },
        pid,
        refused,
    )
}

/// The start stamp of a live process, to notice a pid recycled between two reads.
pub fn proc_start(pid: u32) -> Option<u64> {
    read(pid).map(|info| info.start)
}

#[cfg(target_os = "macos")]
fn exe_path(pid: u32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    // SAFETY: `buf` is a live buffer of the length passed; the kernel writes at most that many bytes.
    let got = unsafe {
        libc::proc_pidpath(
            i32::try_from(pid).ok()?,
            buf.as_mut_ptr().cast(),
            u32::try_from(buf.len()).ok()?,
        )
    };
    let got = usize::try_from(got).ok().filter(|n| *n > 0)?;
    Some(String::from_utf8_lossy(buf.get(..got)?).into_owned())
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn exe_path(pid: u32) -> Option<String> {
    let link = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let text = link.to_string_lossy();
    Some(text.strip_suffix(" (deleted)").unwrap_or(&text).to_string())
}

#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "linux", target_os = "android"))
))]
fn exe_path(_pid: u32) -> Option<String> {
    None
}

/// Windows: the parent link from the Toolhelp snapshot, the creation time as the start stamp (a
/// parent created after its child is a recycled pid) and `QueryFullProcessImageNameW` for the
/// executable. Compiles behind cfg; not exercised on a Windows host in this change.
#[cfg(windows)]
fn read(pid: u32) -> Option<ProcInfo> {
    let ppid = super::supervise::native_tree::parent_links()?
        .into_iter()
        .find_map(|(p, parent)| (p == pid).then_some(parent))?;
    let start = super::supervise::native_tree::created(pid)?;
    Some(ProcInfo { ppid, start })
}

#[cfg(windows)]
fn exe_path(pid: u32) -> Option<String> {
    super::supervise::native_tree::image_path(pid)
}

#[cfg(target_os = "macos")]
fn read(pid: u32) -> Option<ProcInfo> {
    // SAFETY: `info` is a plain POD the kernel fills; the byte count it reports back is checked.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let got = libc::proc_pidinfo(
            i32::try_from(pid).ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::addr_of_mut!(info).cast(),
            size,
        );
        (got == size).then_some(ProcInfo {
            ppid: info.pbi_ppid,
            start: info
                .pbi_start_tvsec
                .saturating_mul(1_000_000)
                .saturating_add(info.pbi_start_tvusec),
        })
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn read(pid: u32) -> Option<ProcInfo> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_linux_stat(&stat)
}

/// `comm` may hold spaces and parens, so everything after the LAST `)` is the plain fields:
/// state, ppid (field 4), ..., starttime (field 22, in clock ticks since boot).
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_linux_stat(stat: &str) -> Option<ProcInfo> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut fields = rest.split_whitespace();
    let ppid = fields.nth(1)?.parse().ok()?;
    let start = fields.nth(17)?.parse().ok()?;
    Some(ProcInfo { ppid, start })
}

/// A unix without a reader cannot prove ancestry.
#[cfg(all(
    unix,
    not(any(target_os = "macos", target_os = "linux", target_os = "android"))
))]
fn read(_pid: u32) -> Option<ProcInfo> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn table(rows: &[(u32, u32, u64)]) -> HashMap<u32, ProcInfo> {
        rows.iter()
            .map(|&(pid, ppid, start)| (pid, ProcInfo { ppid, start }))
            .collect()
    }

    fn check(rows: &HashMap<u32, ProcInfo>, me: u32, target: u32) -> bool {
        is_ancestor_in(&|pid| rows.get(&pid).copied(), me, target)
    }

    /// 1 (init) -> 10 (dashboard) -> 20 (agent) -> 30 (hook); 40 is unrelated.
    fn tree() -> HashMap<u32, ProcInfo> {
        table(&[
            (1, 0, 1),
            (10, 1, 100),
            (20, 10, 200),
            (30, 20, 300),
            (40, 1, 150),
        ])
    }

    fn rows(rows: &[(u32, u32, u64, bool)]) -> HashMap<u32, ProcRow> {
        rows.iter()
            .map(|&(pid, ppid, start, is_zirv)| {
                (
                    pid,
                    ProcRow {
                        ppid,
                        start,
                        is_zirv,
                    },
                )
            })
            .collect()
    }

    fn passes(table: &HashMap<u32, ProcRow>, me: u32) -> bool {
        passes_self_check_in(&|pid| table.get(&pid).copied(), me)
    }

    #[test]
    fn a_dashboard_started_from_a_shell_passes_the_self_check() {
        // launchd -> terminal -> shell -> zirv dashboard.
        let t = rows(&[
            (1, 0, 1, false),
            (10, 1, 10, false),
            (20, 10, 20, false),
            (30, 20, 30, true),
        ]);
        assert!(passes(&t, 30));
    }

    #[test]
    fn a_dashboard_under_an_agent_that_a_supervisor_launched_is_tainted() {
        // zirv wrap (10) -> claude (20) -> bash (25) -> zirv dashboard (30): claude is the edge.
        let t = rows(&[
            (1, 0, 1, false),
            (10, 1, 10, true),
            (20, 10, 20, false),
            (25, 20, 25, false),
            (30, 25, 30, true),
        ]);
        assert!(!passes(&t, 30));
        // The agent's direct child is just as tainted.
        let direct = rows(&[
            (1, 0, 1, false),
            (10, 1, 10, true),
            (20, 10, 20, false),
            (30, 20, 30, true),
        ]);
        assert!(!passes(&direct, 30));
    }

    fn clean(table: &HashMap<u32, ProcRow>, pid: u32, refused: &[u32]) -> bool {
        ancestry_clean_in(&|p| table.get(&p).copied(), pid, &|p| refused.contains(&p))
    }

    /// launchd -> shell -> zirv dashboard (30); and supervisor zirv (11) -> claude (21) -> zirv (31).
    fn two_chains() -> HashMap<u32, ProcRow> {
        rows(&[
            (1, 0, 1, false),
            (10, 1, 10, false),
            (30, 10, 30, true),
            (11, 1, 11, true),
            (21, 11, 21, false),
            (31, 21, 31, true),
        ])
    }

    #[test]
    fn an_agent_edge_in_the_ancestry_gets_no_a() {
        let t = two_chains();
        assert!(
            clean(&t, 30, &[]),
            "the same table without the edge is clean"
        );
        assert!(!clean(&t, 31, &[]), "the peer sits under claude");
    }

    #[test]
    fn a_registry_entry_can_only_refuse() {
        let t = two_chains();
        // A refused pid on the chain (the peer itself, or an ancestor) answers false.
        assert!(!clean(&t, 30, &[30]));
        assert!(!clean(&t, 30, &[10]));
        // Refused pids off the chain change nothing.
        assert!(clean(&t, 30, &[31, 21, 99]));
        // No refused set turns a tainted chain clean.
        assert!(!clean(&t, 31, &[99]));
        // An empty set is exactly the self check, on every fixture.
        for me in [1, 10, 30, 11, 21, 31, 99] {
            assert_eq!(clean(&t, me, &[]), passes(&t, me), "pid {me}");
        }
    }

    #[test]
    fn a_zirv_chain_without_a_foreign_link_passes() {
        // A zirv script runner starting the dashboard: zirv -> zirv, parents all zirv or shell.
        let t = rows(&[
            (1, 0, 1, false),
            (10, 1, 10, false),
            (20, 10, 20, true),
            (30, 20, 30, true),
        ]);
        assert!(passes(&t, 30));
    }

    #[test]
    fn an_unreadable_self_row_refuses_and_an_unreadable_ancestor_ends_the_walk() {
        let t = rows(&[(30, 20, 30, true), (20, 10, 20, false)]);
        assert!(passes(&t, 30), "10 is unreadable: the chain ends clean");
        assert!(!passes(&t, 99), "an unreadable self row refuses");
    }

    #[test]
    fn a_recycled_parent_ends_the_walk_and_a_cycle_cannot_loop() {
        // 10 started after its child 30, so it is a recycled pid and not followed (an agent edge above it is not seen).
        let t = rows(&[(30, 10, 30, true), (10, 1, 900, true), (1, 0, 1, false)]);
        assert!(passes(&t, 30));
        let cycle = rows(&[(1, 2, 5, false), (2, 1, 5, false)]);
        assert!(passes(&cycle, 1), "terminates");
    }

    #[test]
    fn a_renamed_binary_named_zirv_is_refused() {
        let dir = std::env::temp_dir().join(format!("zirv-exe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let real = dir.join("real");
        let copy = dir.join("zirv");
        std::fs::write(&real, b"binary").expect("write");
        std::fs::write(&copy, b"binary").expect("write");
        let (real_s, copy_s) = (real.display().to_string(), copy.display().to_string());
        // The name rule would accept the copy; the exact check does not.
        assert!(exe_is_zirv(&copy_s, &real_s));
        assert!(!same_exe(&real_s, &copy_s));
        assert!(same_exe(&real_s, &real_s));
        // A symlink to the same file is the same executable.
        let link = dir.join("link");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real, &link).expect("symlink");
            assert!(same_exe(&real_s, &link.display().to_string()));
        }
        let _ = &link;
        // Unreadable, or a replaced Linux image, fails closed.
        assert!(!same_exe(
            &real_s,
            &dir.join("missing").display().to_string()
        ));
        // A real file with the suffix, so only the suffix check can refuse it.
        let deleted = dir.join("real (deleted)");
        std::fs::write(&deleted, b"binary").expect("write");
        let deleted_s = deleted.display().to_string();
        assert!(!same_exe(&deleted_s, &deleted_s));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_zirv_named_or_own_executables_count_as_zirv() {
        assert!(exe_is_zirv("/usr/local/bin/zirv", "/x/zirv-3fa9"));
        assert!(exe_is_zirv("C:\\bin\\Zirv.exe", "/x/zirv"));
        assert!(exe_is_zirv(
            "/tmp/target/debug/deps/zirv-3fa9",
            "/tmp/target/debug/deps/zirv-3fa9"
        ));
        assert!(!exe_is_zirv("/usr/bin/node", "/x/zirv"));
        assert!(!exe_is_zirv("/opt/zirv-evil/claude", "/x/zirv"));
        assert!(!exe_is_zirv("", "/x/zirv"));
        assert!(!exe_is_zirv("", ""));
    }

    #[test]
    fn a_zirv_copy_named_like_its_agent_parent_fails_the_self_check() {
        // The agent runs a zirv copy named "claude"; the real agent is another "claude".
        assert!(!exe_is_zirv("/usr/local/bin/claude", "/tmp/evil/claude"));
        // Through the table: supervisor (zirv) -> agent -> zirv copy: the agent edge must be seen.
        let own = "/tmp/evil/claude";
        let t = rows(&[
            (1, 0, 1, false),
            (10, 1, 10, exe_is_zirv("/usr/local/bin/zirv", own)),
            (20, 10, 20, exe_is_zirv("/usr/local/bin/claude", own)),
            (30, 20, 30, exe_is_zirv(own, own)),
        ]);
        assert!(!passes(&t, 30));
    }

    #[test]
    fn an_ancestor_with_an_unreadable_exe_under_a_zirv_parent_is_an_edge() {
        // An unreadable exe reads as not-zirv, so it is an edge; unreadable rows elsewhere stay clean.
        let edge = rows(&[
            (1, 0, 1, false),
            (10, 1, 10, true),
            (20, 10, 20, false),
            (30, 20, 30, true),
        ]);
        assert!(!passes(&edge, 30));
        let login = rows(&[(1, 0, 1, false), (10, 1, 10, false), (30, 10, 30, true)]);
        assert!(passes(&login, 30));
    }

    #[test]
    fn self_parent_and_grandparent_are_accepted() {
        let rows = tree();
        assert!(check(&rows, 30, 30), "self");
        assert!(check(&rows, 30, 20), "parent");
        assert!(check(&rows, 30, 10), "grandparent");
    }

    #[test]
    fn an_unrelated_a_descendant_and_a_dead_pid_are_refused() {
        let rows = tree();
        assert!(!check(&rows, 30, 40), "unrelated live pid");
        assert!(!check(&rows, 20, 30), "a descendant is not an ancestor");
        assert!(!check(&rows, 30, 99), "dead pid");
        assert!(!check(&rows, 30, 0), "pid 0");
        assert!(!check(&rows, 99, 10), "the hook itself unreadable");
    }

    #[test]
    fn a_parent_that_started_after_its_child_is_a_recycled_pid() {
        let rows = table(&[(10, 1, 900), (30, 10, 300), (1, 0, 1)]);
        assert!(!check(&rows, 30, 10));
    }

    #[test]
    fn a_vanished_link_mid_chain_refuses() {
        let rows = table(&[(30, 20, 300), (20, 10, 200)]);
        assert!(!check(&rows, 30, 10), "10 has no row");
    }

    #[test]
    fn a_cycle_and_an_over_long_chain_are_refused() {
        let cycle = table(&[(1, 2, 5), (2, 1, 5)]);
        assert!(!check(&cycle, 1, 3));
        let rows: HashMap<u32, ProcInfo> = (1..=(MAX_STEPS as u32 + 5))
            .map(|pid| {
                (
                    pid,
                    ProcInfo {
                        ppid: pid + 1,
                        start: 1000 - u64::from(pid),
                    },
                )
            })
            .collect();
        let far = MAX_STEPS as u32 + 3;
        assert!(check(&rows, 1, MAX_STEPS as u32), "within the bound");
        assert!(!check(&rows, 1, far), "past the bound");
    }

    #[test]
    fn a_linux_stat_line_with_awkward_comm_parses() {
        let stat = "123 (a) b (c) S 77 1 1 0 -1 4194560 100 0 0 0 1 1 0 0 20 0 1 0 98765 1000 100 18446744073709551615";
        assert_eq!(
            parse_linux_stat(stat),
            Some(ProcInfo {
                ppid: 77,
                start: 98765
            })
        );
        assert_eq!(parse_linux_stat("garbage"), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_live_reader_accepts_self_and_the_real_parent_and_refuses_the_rest() {
        assert!(is_self_or_ancestor(std::process::id()), "self");
        assert!(
            is_self_or_ancestor(std::os::unix::process::parent_id()),
            "the real parent"
        );
        assert!(!is_self_or_ancestor(0));
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("sleep");
        assert!(
            !is_self_or_ancestor(child.id()),
            "a live child, not an ancestor"
        );
        child.kill().expect("kill");
        child.wait().expect("reap");
        assert!(!is_self_or_ancestor(child.id()), "a dead pid");
    }
}
