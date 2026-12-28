//! The hand-off between the dashboard's event loop and the web threads. The loop publishes plain
//! data and reads which screens are watched; the web threads only ever read pre-serialised
//! snapshots. Mutexes guard swaps of an `Arc`, never any work.
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::view::OverviewInput;

/// How long a screen counts as watched after its stream last asked for it.
const WATCH_TTL: Duration = Duration::from_secs(5);

/// Remote watch starts held for the loop to announce; a flood past this is dropped.
const MAX_OPENED: usize = 8;

/// What [`Bridge::pump_screen`] hands its writer.
pub(in crate::commands::ctx::dash) enum Pumped<'a> {
    Frame(&'a str),
    Ping,
}

/// Why [`Bridge::pump_screen`] returned.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::commands::ctx::dash) enum PumpEnd {
    /// The pane left the own set.
    Ended,
    Stopped,
    /// The writer failed.
    Closed,
}

pub(in crate::commands::ctx::dash) enum Wait<T> {
    New(u64, T),
    Timeout,
    Stopped,
}

#[derive(Default)]
struct Inner {
    stopped: bool,
    overview_version: u64,
    overview: Option<Arc<str>>,
    input_version: u64,
    input: Option<Arc<OverviewInput>>,
    own: HashSet<String>,
    watched: HashMap<String, Instant>,
    screens: HashMap<String, (u64, Arc<str>)>,
    /// Monotonic across every screen, so a frame published after a drop never reuses a version a stream has seen.
    screen_seq: u64,
    /// `(short, peer pid)` of control-socket watches the loop has not announced yet.
    opened: Vec<(String, u32)>,
}

#[derive(Default)]
pub(in crate::commands::ctx::dash) struct Bridge {
    inner: Mutex<Inner>,
    changed: Condvar,
}

impl Bridge {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn wait<'a>(&self, guard: MutexGuard<'a, Inner>, timeout: Duration) -> MutexGuard<'a, Inner> {
        match self.changed.wait_timeout(guard, timeout) {
            Ok((guard, _)) => guard,
            Err(poisoned) => poisoned.into_inner().0,
        }
    }

    pub(in crate::commands::ctx::dash) fn stop(&self) {
        self.lock().stopped = true;
        self.changed.notify_all();
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    /// The dashboard's latest overview inputs, for the builder thread.
    pub(super) fn publish_input(&self, input: OverviewInput) {
        let mut inner = self.lock();
        inner.own = input.own_shorts();
        inner.input = Some(Arc::new(input));
        inner.input_version += 1;
        drop(inner);
        self.changed.notify_all();
    }

    /// Makes the builder rebuild from the same inputs (something it reads elsewhere changed).
    pub(super) fn poke(&self) {
        self.lock().input_version += 1;
        self.changed.notify_all();
    }

    /// Blocks until the inputs are newer than `seen` or `timeout` passes.
    pub(super) fn next_input(
        &self,
        seen: u64,
        timeout: Duration,
    ) -> Wait<Option<Arc<OverviewInput>>> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.lock();
        loop {
            if inner.stopped {
                return Wait::Stopped;
            }
            if inner.input_version > seen {
                return Wait::New(inner.input_version, inner.input.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Wait::Timeout;
            }
            inner = self.wait(inner, left);
        }
    }

    pub(in crate::commands::ctx::dash) fn set_overview(&self, json: String) {
        let mut inner = self.lock();
        if inner.overview.as_deref() == Some(json.as_str()) {
            return;
        }
        inner.overview = Some(Arc::from(json));
        inner.overview_version += 1;
        drop(inner);
        self.changed.notify_all();
    }

    pub(in crate::commands::ctx::dash) fn overview(&self) -> Option<(u64, Arc<str>)> {
        let inner = self.lock();
        Some((inner.overview_version, inner.overview.clone()?))
    }

    /// Blocks until the overview is newer than `seen`, the timeout passes or the server stops.
    pub(in crate::commands::ctx::dash) fn wait_overview(
        &self,
        seen: u64,
        timeout: Duration,
    ) -> Wait<Arc<str>> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.lock();
        loop {
            if inner.stopped {
                return Wait::Stopped;
            }
            if inner.overview_version > seen
                && let Some(overview) = inner.overview.clone()
            {
                return Wait::New(inner.overview_version, overview);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Wait::Timeout;
            }
            inner = self.wait(inner, left);
        }
    }

    /// The own set of a bridge that has no overview inputs (the control socket's).
    pub(in crate::commands::ctx::dash) fn set_own(&self, own: HashSet<String>) {
        self.lock().own = own;
        self.changed.notify_all();
    }

    /// Records that the dashboard with `pid` started watching `short`.
    pub(in crate::commands::ctx::dash) fn announce_watch(&self, short: &str, pid: u32) {
        let mut inner = self.lock();
        if inner.opened.len() < MAX_OPENED {
            inner.opened.push((short.to_string(), pid));
        }
    }

    pub(in crate::commands::ctx::dash) fn take_opened(&self) -> Vec<(String, u32)> {
        std::mem::take(&mut self.lock().opened)
    }

    /// Whether `short` is a pane of the hosting dashboard: only those have a live screen.
    pub(in crate::commands::ctx::dash) fn is_own(&self, short: &str) -> bool {
        self.lock().own.contains(short)
    }

    /// A screen stream asks for `short`'s frames; the dashboard serialises only watched panes.
    pub(super) fn watch(&self, short: &str, now: Instant) {
        self.lock().watched.insert(short.to_string(), now);
    }

    pub(in crate::commands::ctx::dash) fn watched(&self, now: Instant) -> Vec<String> {
        let mut inner = self.lock();
        inner
            .watched
            .retain(|_, at| now.saturating_duration_since(*at) <= WATCH_TTL);
        // An unwatched screen keeps no frame: a re-watch must wait for a fresh one, not replay a stale one.
        let Inner {
            watched, screens, ..
        } = &mut *inner;
        screens.retain(|short, _| watched.contains_key(short));
        inner.watched.keys().cloned().collect()
    }

    pub(in crate::commands::ctx::dash) fn has_screen(&self, short: &str) -> bool {
        self.lock().screens.contains_key(short)
    }

    pub(in crate::commands::ctx::dash) fn publish_screen(&self, short: &str, frame: String) {
        let mut inner = self.lock();
        inner.screen_seq += 1;
        let version = inner.screen_seq;
        inner
            .screens
            .insert(short.to_string(), (version, Arc::from(frame)));
        drop(inner);
        self.changed.notify_all();
    }

    pub(super) fn wait_screen(&self, short: &str, seen: u64, timeout: Duration) -> Wait<Arc<str>> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.lock();
        loop {
            if inner.stopped {
                return Wait::Stopped;
            }
            if let Some((version, frame)) = inner.screens.get(short)
                && *version > seen
            {
                return Wait::New(*version, frame.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Wait::Timeout;
            }
            inner = self.wait(inner, left);
        }
    }

    /// Feeds `send` the newest frame of `short` for as long as it stays an own pane, renewing the
    /// watch each round, with a `Ping` after `ping_every` of silence. A slow `send` skips frames;
    /// the lock is never held while it runs.
    pub(in crate::commands::ctx::dash) fn pump_screen(
        &self,
        short: &str,
        ping_every: Duration,
        mut send: impl FnMut(Pumped<'_>) -> bool,
    ) -> PumpEnd {
        let step = ping_every.min(Duration::from_secs(1));
        let mut seen = 0;
        let mut last_sent = Instant::now();
        loop {
            self.watch(short, Instant::now());
            if !self.is_own(short) {
                return PumpEnd::Ended;
            }
            let sent = match self.wait_screen(short, seen, step) {
                Wait::New(version, frame) => {
                    seen = version;
                    last_sent = Instant::now();
                    send(Pumped::Frame(&frame))
                }
                Wait::Timeout if last_sent.elapsed() >= ping_every => {
                    last_sent = Instant::now();
                    send(Pumped::Ping)
                }
                Wait::Timeout => true,
                Wait::Stopped => return PumpEnd::Stopped,
            };
            if !sent {
                return PumpEnd::Closed;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiter_wakes_on_a_new_overview_and_ends_on_stop() {
        let bridge = Arc::new(Bridge::default());
        bridge.set_overview("{\"a\":1}".to_string());
        let (version, _) = bridge.overview().expect("overview");
        let waiter = {
            let bridge = Arc::clone(&bridge);
            std::thread::spawn(move || bridge.wait_overview(version, Duration::from_secs(5)))
        };
        std::thread::sleep(Duration::from_millis(50));
        bridge.set_overview("{\"a\":2}".to_string());
        assert!(matches!(waiter.join().expect("join"), Wait::New(2, _)));
        let ender = {
            let bridge = Arc::clone(&bridge);
            std::thread::spawn(move || bridge.wait_overview(2, Duration::from_secs(5)))
        };
        std::thread::sleep(Duration::from_millis(50));
        bridge.stop();
        assert!(matches!(ender.join().expect("join"), Wait::Stopped));
    }

    #[test]
    fn an_unchanged_overview_does_not_bump_the_version() {
        let bridge = Bridge::default();
        bridge.set_overview("x".to_string());
        bridge.set_overview("x".to_string());
        assert_eq!(bridge.overview().map(|(v, _)| v), Some(1));
    }

    #[test]
    fn a_watch_expires_unless_renewed() {
        let bridge = Bridge::default();
        let t0 = Instant::now();
        bridge.watch("aaaa1111", t0);
        assert_eq!(bridge.watched(t0), vec!["aaaa1111".to_string()]);
        assert!(
            bridge
                .watched(t0 + WATCH_TTL + Duration::from_secs(1))
                .is_empty()
        );
    }

    #[test]
    fn pump_hands_over_only_the_newest_frame_and_ends_when_the_pane_leaves() {
        let bridge = Arc::new(Bridge::default());
        bridge.set_own(["aaaa1111".to_string()].into_iter().collect());
        bridge.watch("aaaa1111", Instant::now());
        for frame in ["f1", "f2", "f3"] {
            bridge.publish_screen("aaaa1111", frame.to_string());
        }
        let mut frames = Vec::new();
        let mut leaver = None;
        let end = bridge.pump_screen("aaaa1111", Duration::from_secs(5), |pumped| {
            if let Pumped::Frame(frame) = pumped {
                frames.push(frame.to_string());
                let bridge = Arc::clone(&bridge);
                leaver = Some(std::thread::spawn(move || bridge.set_own(HashSet::new())));
            }
            true
        });
        assert_eq!(end, PumpEnd::Ended);
        assert_eq!(frames, ["f3"]);
        leaver.expect("spawned").join().expect("join");
    }

    #[test]
    fn pump_ends_on_stop_and_when_the_writer_fails() {
        let bridge = Bridge::default();
        bridge.set_own(["aaaa1111".to_string()].into_iter().collect());
        let end = bridge.pump_screen("aaaa1111", Duration::from_millis(20), |pumped| {
            !matches!(pumped, Pumped::Ping)
        });
        assert_eq!(end, PumpEnd::Closed);
        bridge.stop();
        let end = bridge.pump_screen("aaaa1111", Duration::from_millis(20), |_| false);
        assert_eq!(end, PumpEnd::Stopped);
    }

    #[test]
    fn publishing_never_waits_for_a_reader_and_keeps_one_frame_per_screen() {
        let bridge = Arc::new(Bridge::default());
        bridge.set_own(["aaaa1111".to_string()].into_iter().collect());
        bridge.publish_screen("aaaa1111", "first".to_string());
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel::<()>();
        // A writer stuck in `send` for as long as the publishes take.
        let reader = {
            let bridge = Arc::clone(&bridge);
            std::thread::spawn(move || {
                bridge.pump_screen("aaaa1111", Duration::from_secs(5), |_| {
                    let _ = entered_tx.send(());
                    let _ = held.recv_timeout(Duration::from_secs(5));
                    false
                })
            })
        };
        entered
            .recv_timeout(Duration::from_secs(5))
            .expect("reading");
        let started = Instant::now();
        for n in 0..10_000 {
            bridge.publish_screen("aaaa1111", n.to_string());
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(bridge.lock().screens.len(), 1);
        release.send(()).expect("release");
        assert_eq!(reader.join().expect("join"), PumpEnd::Closed);
    }

    #[test]
    fn a_rewatched_screen_gets_a_fresh_frame() {
        let bridge = Bridge::default();
        let t0 = Instant::now();
        bridge.watch("aaaa1111", t0);
        bridge.publish_screen("aaaa1111", "old".to_string());
        assert!(matches!(
            bridge.wait_screen("aaaa1111", 0, Duration::from_millis(10)),
            Wait::New(_, _)
        ));
        // The watch lapses; the frame goes with it (and a pane that ended is pruned the same way).
        bridge.publish_screen("gone0000", "x".to_string());
        assert!(
            bridge
                .watched(t0 + WATCH_TTL + Duration::from_secs(1))
                .is_empty()
        );
        assert!(
            bridge.lock().screens.is_empty(),
            "no frame outlives its watch"
        );
        bridge.watch("aaaa1111", t0 + WATCH_TTL + Duration::from_secs(2));
        assert!(
            matches!(
                bridge.wait_screen("aaaa1111", 0, Duration::from_millis(10)),
                Wait::Timeout
            ),
            "a re-watch never sees the old frame"
        );
        bridge.publish_screen("aaaa1111", "new".to_string());
        assert!(
            matches!(bridge.wait_screen("aaaa1111", 0, Duration::from_millis(10)), Wait::New(_, f) if &*f == "new")
        );
    }
}
