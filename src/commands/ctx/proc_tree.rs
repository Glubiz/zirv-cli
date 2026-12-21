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
pub fn is_self_or_ancestor(pid: u32) -> bool {
    is_ancestor_in(&read, std::process::id(), pid)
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
