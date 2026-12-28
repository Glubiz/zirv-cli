//! Class-A control of a dashboard's panes by ANOTHER dashboard (the one hosting the web UI).
//!
//! Each dashboard with `dash.web` on serves `<state>/s/c<pid>.sock`. The hosting dashboard dials
//! it, and the owner grants control only after it has verified the peer (see `trust`): same uid,
//! the peer serves this dashboard's own web port (a nonce round trip), a clean process ancestry
//! and a zirv executable. The dialler checks the OWNER the same way before it writes a byte, since
//! the state dir is writable by agents and anything can squat a socket name.
//!
//! One op per connection after the handshake: `feed` (long-lived approvals), `watch` (one
//! pane's live screen, read-only, long-lived), or one of `send`, `interrupt`, `approve`,
//! answered by one reply. Stop is never forwarded, and there is no always-allow value on the
//! wire. See `README.md` ("Web UI") for the trust boundaries.
//!
//! Release builds use `panic = "abort"`, so nothing in here may panic.
#![cfg_attr(not(unix), allow(dead_code))]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic
    )
)]

pub(in crate::commands::ctx) mod serve;
pub(super) mod trust;
pub(super) mod wire;

use std::collections::HashSet;
use std::sync::Arc;

use super::super::proc_tree;

/// `(pid, registry pids that may only refuse)` -> whether the ancestry is clean.
pub(in crate::commands::ctx) type AncestryCheck =
    Arc<dyn Fn(u32, &HashSet<u32>) -> bool + Send + Sync>;

/// What the dialler or the owner reads about a peer process. Injected so a test never asserts a
/// live ancestry verdict (the test binary itself runs under zirv and an agent).
#[derive(Clone)]
pub(in crate::commands::ctx) struct Checks {
    /// Whether `pid`'s ancestry is clean, given the registry pids that may only refuse.
    pub ancestry: AncestryCheck,
    /// Whether `pid` runs THIS process's own executable (canonical path, not just a name).
    pub same_exe: Arc<dyn Fn(u32) -> Option<bool> + Send + Sync>,
    /// The start stamp, to notice a recycled pid between two reads.
    pub start: Arc<dyn Fn(u32) -> Option<u64> + Send + Sync>,
}

impl Checks {
    pub(in crate::commands::ctx) fn live() -> Self {
        Self {
            ancestry: Arc::new(|pid, refused| {
                proc_tree::peer_ancestry_clean(pid, &|p| refused.contains(&p))
            }),
            same_exe: Arc::new(proc_tree::pid_is_this_exe),
            start: Arc::new(proc_tree::proc_start),
        }
    }
}

/// Injected checks that always agree: `ancestry` as given, a zirv exe and a stable start stamp.
#[cfg(test)]
pub(in crate::commands::ctx) fn checks(ancestry: bool) -> Checks {
    Checks {
        ancestry: Arc::new(move |_, _| ancestry),
        same_exe: Arc::new(|_| Some(true)),
        start: Arc::new(|_| Some(1)),
    }
}
