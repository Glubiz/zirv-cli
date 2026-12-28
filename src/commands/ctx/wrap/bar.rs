//! bar support for the interactive supervisor.

use super::super::dash::owner_api::KEY_OVERLAY_TTL;
use super::*;

/// Bar state degrades once; recovery clears its row and restores child size exactly once.
pub(super) struct BarRuntime {
    pub(super) chrome: super::chrome::Chrome,
    pub(super) disabled: bool,
    recovered: bool,
    pub(super) last_text: Option<String>,
    last_draw: Instant,
    pub(super) harness: String,
    /// Provider-specific usage source for this session.
    pub(super) provider: String,
    /// Short session id used to scope its unread mail count.
    pub(super) session_short: String,
    pub(super) mail_enabled: bool,
    pub(super) stdout_lock: std::sync::Arc<std::sync::Mutex<()>>,
    pub(super) rows: u16,
    pub(super) cols: u16,
    /// Last passive codex scan; zero permits an immediate first scan.
    last_codex_scan: u64,
    /// Stored reading age required before a passive codex scan.
    collector_max_age_secs: u64,
    /// The port this session serves the web UI on, while it does.
    web_port: Option<u16>,
    flash: Flash,
    /// A blocking pump call has taken the key off the row since the last tick.
    paused: bool,
    /// When the pump last came back from such a call: output read before then is old news.
    resumed: Option<Instant>,
    /// Where the bar row is written.
    out: Box<dyn Write + Send>,
}

/// The web key's time on the bar row: once when hosting starts, and once more at the operator's
/// next keystroke if nothing was typed meanwhile. Only the operator's input moves it on.
#[derive(Default)]
enum Flash {
    #[default]
    Off,
    /// Due as soon as the row can hold the whole line.
    Pending {
        again: bool,
    },
    Showing {
        again: bool,
        since: Instant,
        input: Instant,
        /// Holds the key: it goes to the bar row and nowhere else.
        line: String,
    },
    /// Unseen: due again at the next keystroke after `input`.
    Waiting {
        input: Instant,
    },
    Done,
}

impl BarRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        chrome: super::chrome::Chrome,
        harness: String,
        provider: String,
        session_short: String,
        mail_enabled: bool,
        stdout_lock: std::sync::Arc<std::sync::Mutex<()>>,
        size: (u16, u16),
        collector_max_age_secs: u64,
    ) -> Self {
        Self {
            disabled: !chrome.bar,
            chrome,
            recovered: false,
            // A fresh process can have less than one second of uptime; subtraction
            // must not panic when the first draw is due.
            last_text: None,
            last_draw: Instant::now()
                .checked_sub(BAR_THROTTLE)
                .unwrap_or_else(Instant::now),
            harness,
            provider,
            session_short,
            mail_enabled,
            stdout_lock,
            cols: size.0,
            rows: size.1,
            // The first scan is due immediately.
            last_codex_scan: 0,
            collector_max_age_secs,
            web_port: None,
            flash: Flash::Off,
            paused: false,
            resumed: None,
            out: Box::new(std::io::stdout()),
        }
    }

    /// Follows hosting and the key's flash. `input` is the operator's last keystroke, `output` the
    /// child's last: the flash starts only after `quiet` without any, never over a redraw.
    pub(super) fn web_tick(
        &mut self,
        port: Option<u16>,
        key: impl FnOnce() -> Option<String>,
        input: Instant,
        output: Instant,
        quiet: Duration,
        now: Instant,
    ) {
        if std::mem::take(&mut self.paused) {
            self.resumed = Some(now);
        }
        let output = self.resumed.map_or(output, |at| at.max(output));
        let idle = now.saturating_duration_since(output) >= quiet;
        if port != self.web_port {
            self.web_port = port;
            self.flash = match port {
                Some(_) => Flash::Pending { again: false },
                None => Flash::Off,
            };
            self.redraw_now(now);
        }
        let Some(port) = port else {
            return;
        };
        let next = match &self.flash {
            Flash::Pending { again } if idle && self.active() => key()
                .and_then(|key| key_line(&key, port, self.cols))
                .map(|line| Flash::Showing {
                    again: *again,
                    since: now,
                    input,
                    line,
                }),
            Flash::Showing {
                again,
                since,
                input: before,
                line,
            } => {
                if now.saturating_duration_since(*since) >= KEY_OVERLAY_TTL {
                    Some(if !*again && *before == input {
                        Flash::Waiting { input }
                    } else {
                        Flash::Done
                    })
                } else {
                    (line.len() > usize::from(self.cols))
                        .then_some(Flash::Pending { again: *again })
                }
            }
            Flash::Waiting { input: before } if *before != input => {
                Some(Flash::Pending { again: true })
            }
            _ => None,
        };
        if let Some(next) = next {
            self.flash = next;
            self.redraw_now(now);
        }
    }

    /// The next redraw ignores the throttle and the unchanged-text check.
    fn redraw_now(&mut self, now: Instant) {
        self.last_draw = now.checked_sub(BAR_THROTTLE).unwrap_or(now);
        self.last_text = None;
    }

    /// Before a resize moves the bar: blanks the old row while it shows the key, so the key is
    /// never left behind for the child's output to scroll away.
    pub(super) fn erase_key_row(&mut self) {
        if !matches!(self.flash, Flash::Showing { .. }) {
            return;
        }
        if let Ok(_guard) = self.stdout_lock.lock() {
            let _ = self
                .out
                .write_all(super::chrome::bar_redraw_sequence(self.rows, "").as_bytes())
                .and_then(|()| self.out.flush());
        }
        self.redraw_now(Instant::now());
    }

    /// Before a call that blocks the pump: the key leaves the row, and returns only once the
    /// child is quiet again.
    pub(super) fn withdraw_key(&mut self) {
        self.paused = true;
        let Flash::Showing { again, .. } = self.flash else {
            return;
        };
        self.erase_key_row();
        self.flash = Flash::Pending { again };
    }

    #[cfg(all(test, unix))]
    pub(super) fn showing_key(&self) -> bool {
        matches!(self.flash, Flash::Showing { .. })
    }

    pub(super) fn active(&self) -> bool {
        self.chrome.bar && !self.disabled
    }
}

/// The flash's line in the longest form the row holds whole. A key is never truncated.
fn key_line(key: &str, port: u16, cols: u16) -> Option<String> {
    [
        format!("web key {key}  http://127.0.0.1:{port}/"),
        format!("web key {key}  :{port}"),
    ]
    .into_iter()
    .find(|line| line.len() <= usize::from(cols))
}

/// Disk-backed bar data is read at most once per redraw interval.
const BAR_THROTTLE: Duration = Duration::from_secs(1);

/// A narrower bar keeps its own segments instead of the web address.
const WEB_SEGMENT_MIN_COLS: u16 = 60;

/// Passive rollout scans are costlier than redraws and never use HTTP here.
/// Share the scan floor with `pace::refresh_sources`.
use super::window::CODEX_SCAN_FLOOR_SECS as CODEX_BAR_SCAN_SECS;

/// Update dimensions before disabling: reset must address the current row,
/// or a terminal may clamp the cursor and erase child output.
pub(super) fn disable_bar_at_current_size(bar: &mut BarRuntime, size: (u16, u16)) {
    bar.cols = size.0;
    bar.rows = size.1;
    bar.disabled = true;
}

/// Clear the reserved row on degradation or final cleanup; no-op if unused.
pub(super) fn reset_bar(bar: &BarRuntime) {
    if !bar.chrome.bar {
        return;
    }
    let sequence = super::chrome::bar_reset_sequence(bar.rows);
    let mut reset_ok = false;
    if let Ok(_guard) = bar.stdout_lock.lock() {
        let mut stdout = std::io::stdout();
        reset_ok = stdout
            .write_all(sequence.as_bytes())
            .and_then(|()| stdout.flush())
            .is_ok();
    }
    // A failed reset leaves the scroll region active; the emergency handler
    // must still clear it.
    if reset_ok {
        super::term::set_bar_active(false);
    }
}

/// On degradation, clear the bar and restore the full child pty size once;
/// subsequent resizes must also use the full size.
pub(super) fn recover_bar_to_full_size(
    bar: &mut BarRuntime,
    pair: &mut portable_pty::PtyPair,
    size: (u16, u16),
) {
    if !super::chrome::bar_needs_recovery(bar.chrome.bar, bar.disabled, bar.recovered) {
        return;
    }
    bar.recovered = true;
    reset_bar(bar);
    let _ = pair.master.resize(PtySize {
        rows: size.1,
        cols: size.0,
        pixel_width: 0,
        pixel_height: 0,
    });
}

/// Redraws changed bar text after the throttle; disk reads stay off the byte
/// pump, and a write failure disables only the bar.
pub(super) fn redraw_bar_if_due(
    bar: &mut BarRuntime,
    supervision: &InjectionState,
    state_dir: &super::state::StateDir,
    repo: &Path,
    now: Instant,
) {
    if !bar.active() || now.saturating_duration_since(bar.last_draw) < BAR_THROTTLE {
        return;
    }
    bar.last_draw = now;
    // The key's line replaces the bar, and is redrawn each time in case the child cleared it.
    if let Flash::Showing { line, .. } = &bar.flash {
        let line = line.clone();
        draw_bar(bar, line);
        return;
    }

    // A wrapped codex session lacks a statusline tee; scan rollouts at a
    // bounded rate, with no network call on the redraw path.
    if bar.provider == super::window::CODEX_USAGE_PROVIDER {
        let now_secs = super::state::now_secs();
        if now_secs.saturating_sub(bar.last_codex_scan) >= CODEX_BAR_SCAN_SECS {
            bar.last_codex_scan = now_secs;
            // Use the overridable home path; Windows known-folder lookup ignores
            // HOME and USERPROFILE overrides.
            let sessions_dir = crate::utils::home_dir()
                .ok()
                .map(|h| h.join(".codex").join("sessions"));
            super::window::refresh_codex_usage(
                state_dir,
                sessions_dir.as_deref(),
                now_secs,
                bar.collector_max_age_secs,
            );
        }
    }

    // Read this provider's usage only; expired windows must not render as
    // current readings. Keep this redraw path free of scans and network calls.
    let windows = super::window::available(
        &super::window::load_for(state_dir, &bar.provider).unwrap_or_default(),
        super::state::now_secs(),
    );
    let usage_five_hour = windows.five_hour.map(|w| w.used_percentage);
    let usage_seven_day = windows.seven_day.map(|w| w.used_percentage);
    let unread_mail = unread_mail_counts(
        state_dir,
        repo,
        &bar.harness,
        &bar.session_short,
        bar.mail_enabled,
    );

    let state = super::chrome::BarState {
        harness: bar.harness.clone(),
        score: (supervision.signals_seen > 0).then_some(supervision.score),
        verdict: (supervision.signals_seen > 0).then_some(supervision.verdict),
        usage_five_hour,
        usage_seven_day,
        unread_mail,
        degraded: supervision.degraded,
    };
    // While hosting, the address alone, when the row has room for it beside the bar.
    let web = bar
        .web_port
        .filter(|_| bar.cols >= WEB_SEGMENT_MIN_COLS)
        .map(|port| format!("  web :{port}"))
        .unwrap_or_default();
    let cols = bar.cols.saturating_sub(web.len() as u16);
    let text = super::chrome::status_bar(&state, cols, bar.chrome.colour) + &web;
    if !super::chrome::bar_text_changed(bar.last_text.as_deref(), &text) {
        return;
    }
    draw_bar(bar, text);
}

fn draw_bar(bar: &mut BarRuntime, text: String) {
    let sequence = super::chrome::bar_redraw_sequence(bar.rows, &text);
    let wrote = match bar.stdout_lock.lock() {
        Ok(_guard) => bar
            .out
            .write_all(sequence.as_bytes())
            .and_then(|()| bar.out.flush()),
        Err(_) => Err(std::io::Error::other("stdout lock poisoned")),
    };
    bar.disabled = super::chrome::after_redraw_attempt(bar.disabled, wrote.is_ok());
    if wrote.is_ok() {
        bar.last_text = Some(text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_bar(size: (u16, u16)) -> BarRuntime {
        BarRuntime::new(
            super::super::chrome::Chrome {
                banner: true,
                bar: true,
                colour: false,
            },
            "claude".to_string(),
            "anthropic".to_string(),
            "sess0000".to_string(),
            true,
            std::sync::Arc::new(std::sync::Mutex::new(())),
            size,
            900,
        )
    }

    /// Finding 5 (2026-08-24 review): `run_with` used to hardcode
    /// `LaunchMode::Interactive` for both `compile()` and `policy_launch_
    /// args()` regardless of whether stdio was actually a terminal. This
    /// tests the corrected pure mapping directly -- no pty, no process
    /// stdio -- since that is the one piece of the fix that does not
    /// require an actual terminal to exercise.
    #[test]
    fn launch_mode_from_interactive_maps_the_boolean_to_the_right_mode() {
        assert_eq!(
            launch_mode_from_interactive(true),
            super::super::adapters::LaunchMode::Interactive
        );
        assert_eq!(
            launch_mode_from_interactive(false),
            super::super::adapters::LaunchMode::Headless
        );
    }

    /// Item 2 (Usage and Pacing follow-up): the status bar used to read the
    /// single legacy `usage.json` regardless of which adapter it was
    /// wrapping, so a codex (`openai`) session's bar rendered whatever
    /// Anthropic numbers a claude session happened to leave there. It now
    /// reads `window::load_for(state_dir, &bar.provider)`, so a codex
    /// session's usage segment must show the placeholder dash (no usage
    /// source) even while a real claude reading sits in the legacy file --
    /// and a claude session must still see it, via the same legacy-file
    /// fallback `load_for` already gives `anthropic`.
    #[test]
    fn a_codex_sessions_bar_does_not_inherit_claudes_own_legacy_usage_reading() {
        let tmp = tempfile::tempdir().expect("tempdir");
        // The codex bar below is due for its own passive rollout scan (never
        // scanned yet), which resolves `~/.codex/sessions` via `HOME`/
        // `USERPROFILE` -- must not be left pointed at this machine's real
        // home directory. An empty one yields no rollouts, so the assertions
        // below still hold: the passive scan itself is exercised (it runs,
        // finds nothing, leaves the stored state untouched), not bypassed.
        let home = tmp.path().join("home");
        let _home = crate::commands::ctx::testenv::HomeGuard::set(&home);
        let state = StateDir::from_root(tmp.path().join("state"));
        super::super::window::store(
            &state,
            &super::super::window::UsageWindows {
                five_hour: Some(super::super::window::Window {
                    used_percentage: 42.0,
                    resets_at: 0,
                    // Fresh, not epoch-1: this test is about the legacy-file
                    // fallback, not about `window::available`'s own staleness
                    // filter (covered separately), so the reading must still
                    // be inside its own five_hour span.
                    observed_at: super::super::state::now_secs(),
                    overage_covered: false,
                    limit_reached: false,
                }),
                seven_day: None,
            },
        )
        .expect("store the legacy (claude) reading");

        let mut codex_bar = test_bar((80, 1));
        codex_bar.provider = "openai".to_string();
        redraw_bar_if_due(
            &mut codex_bar,
            &InjectionState::new(),
            &state,
            tmp.path(),
            Instant::now(),
        );
        let codex_text = codex_bar.last_text.expect("the bar drew something");
        assert!(
            !codex_text.contains("42%"),
            "codex must not inherit claude's own legacy reading: {codex_text}"
        );
        assert!(
            codex_text.contains("\u{25d4} \u{2013}\u{b7}\u{2013}"),
            "and must show the placeholder, not a fabricated zero: {codex_text}"
        );

        let mut claude_bar = test_bar((80, 1));
        redraw_bar_if_due(
            &mut claude_bar,
            &InjectionState::new(),
            &state,
            tmp.path(),
            Instant::now(),
        );
        let claude_text = claude_bar.last_text.expect("the bar drew something");
        assert!(
            claude_text.contains("42%"),
            "claude keeps reading the legacy file via its own provider fallback: {claude_text}"
        );
    }

    /// A reading whose window has certainly reset (`resets_at` long past)
    /// must not render as a live percentage just because it is the newest
    /// thing on disk -- that is exactly the stale-14%-months-old bug this
    /// fix addresses. The bar must fall back to its usual placeholder, same
    /// as the true no-source case.
    #[test]
    fn a_bar_with_an_expired_window_shows_the_placeholder_not_a_stale_percent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        super::super::window::store(
            &state,
            &super::super::window::UsageWindows {
                five_hour: Some(super::super::window::Window {
                    used_percentage: 14.0,
                    resets_at: 1, // long past any real wall clock
                    observed_at: 1,
                    overage_covered: false,
                    limit_reached: false,
                }),
                seven_day: None,
            },
        )
        .expect("store an expired reading");

        let mut bar = test_bar((80, 1));
        redraw_bar_if_due(
            &mut bar,
            &InjectionState::new(),
            &state,
            tmp.path(),
            Instant::now(),
        );
        let text = bar.last_text.expect("the bar drew something");
        assert!(
            !text.contains("14%"),
            "an expired window must not render as a current percent: {text}"
        );
        assert!(
            text.contains("\u{25d4} \u{2013}\u{b7}\u{2013}"),
            "expired-and-nothing-else renders the placeholder: {text}"
        );
    }

    /// Item 2 (regression): a shrink that disables the bar must move
    /// `bar.rows`/`bar.cols` to the *current* size before disabling, so the
    /// reset sequence that follows (recovery, or the final session cleanup)
    /// addresses the row that is actually still on screen. Left stale (the
    /// old, larger row number), the real terminal clamps the out-of-range
    /// cursor move to its own last row and blanks a line of the child's own
    /// live output there.
    #[test]
    fn reset_after_a_shrink_degrade_targets_the_current_last_row() {
        let mut bar = test_bar((100, 30));
        assert_eq!(bar.rows, 30, "launched tall");

        disable_bar_at_current_size(&mut bar, (100, 5));

        assert_eq!(
            bar.rows, 5,
            "the dims move to the current size before disabling"
        );
        assert_eq!(bar.cols, 100);
        assert!(bar.disabled);

        let reset = super::super::chrome::bar_reset_sequence(bar.rows);
        assert!(
            reset.contains("\x1b[5;1H"),
            "the reset must address the CURRENT last row: {reset:?}"
        );
        assert!(
            !reset.contains("\x1b[30;1H"),
            "must not address the stale, now out-of-range row: {reset:?}"
        );
    }

    /// Item 5 (regression): a restart's fresh pty has to reserve the bottom
    /// row while the bar is still alive, exactly like the initial launch
    /// and an ordinary resize -- otherwise the freshly relaunched child gets
    /// the full terminal height and the bar immediately starts drawing over
    /// its own last line.
    #[test]
    fn a_relaunch_while_the_bar_is_active_keeps_the_reserved_row() {
        let bar = test_bar((100, 30));
        assert!(bar.active(), "sanity: freshly constructed and eligible");
        assert_eq!(
            relaunch_size(&bar, (100, 30)),
            (100, 29),
            "the relaunch must reserve the same row the live session already has"
        );
    }

    /// And once the bar has degraded, a restart is ordinary full-size
    /// forwarding, exactly like every other pty operation once `bar.active()`
    /// is false (B1).
    #[test]
    fn a_relaunch_after_the_bar_has_degraded_uses_the_full_size() {
        let mut bar = test_bar((100, 30));
        bar.disabled = true;
        assert_eq!(relaunch_size(&bar, (100, 30)), (100, 30));
    }

    const KEY: &str = "ABCDE-FGHJK-MNPQR";

    fn web_bar(cols: u16) -> (tempfile::TempDir, BarRuntime, StateDir) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(tmp.path().join("state"));
        let mut bar = test_bar((cols, 24));
        bar.out = Box::new(Row::default());
        (tmp, bar, state)
    }

    /// What the bar wrote to its row.
    #[derive(Clone, Default)]
    struct Row(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl Row {
        fn take(&self) -> String {
            String::from_utf8_lossy(&std::mem::take(&mut *self.0.lock().expect("row"))).into_owned()
        }
    }

    impl Write for Row {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("row").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// One pump tick: the flash moves on, then the bar is drawn if due.
    fn pump_tick(bar: &mut BarRuntime, state: &StateDir, input: Instant, now: Instant) -> String {
        bar.web_tick(
            Some(7676),
            || Some(KEY.to_string()),
            input,
            now,
            Duration::ZERO,
            now,
        );
        redraw_bar_if_due(bar, &InjectionState::new(), state, Path::new("."), now);
        bar.last_text.clone().unwrap_or_default()
    }

    #[test]
    fn the_key_shows_in_the_bar_for_ten_seconds_when_hosting_starts() {
        let (_tmp, mut bar, state) = web_bar(80);
        let t0 = Instant::now();
        let shown = pump_tick(&mut bar, &state, t0, t0);
        assert_eq!(shown, format!("web key {KEY}  http://127.0.0.1:7676/"));
        let typed = t0 + Duration::from_secs(1);
        let late = pump_tick(&mut bar, &state, typed, t0 + Duration::from_millis(9_900));
        assert!(late.contains(KEY), "{late}");
        let after = pump_tick(&mut bar, &state, typed, t0 + KEY_OVERLAY_TTL);
        assert!(!after.contains(KEY), "{after}");
        assert!(after.ends_with("web :7676"), "{after}");
        let more = typed + Duration::from_secs(1);
        let again = pump_tick(&mut bar, &state, more, t0 + KEY_OVERLAY_TTL * 3);
        assert!(
            !again.contains(KEY),
            "an operator who typed saw it: {again}"
        );
    }

    #[test]
    fn the_flash_rearms_once_for_the_next_operator_keystroke() {
        let (_tmp, mut bar, state) = web_bar(80);
        let t0 = Instant::now();
        pump_tick(&mut bar, &state, t0, t0);
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        assert!(!pump_tick(&mut bar, &state, t0, at(10)).contains(KEY));
        assert!(
            !pump_tick(&mut bar, &state, t0, at(60)).contains(KEY),
            "no keystroke"
        );
        pump_tick(&mut bar, &state, at(61), at(61));
        assert!(pump_tick(&mut bar, &state, at(61), at(62)).contains(KEY));
        assert!(!pump_tick(&mut bar, &state, at(61), at(73)).contains(KEY));
        pump_tick(&mut bar, &state, at(80), at(80));
        assert!(
            !pump_tick(&mut bar, &state, at(81), at(82)).contains(KEY),
            "only once"
        );
        // A new hosting period shows it again.
        bar.web_tick(None, || None, at(90), at(90), Duration::ZERO, at(90));
        assert!(pump_tick(&mut bar, &state, at(90), at(91)).contains(KEY));
    }

    #[test]
    fn a_bar_too_narrow_for_the_whole_key_shows_no_key() {
        let (_tmp, mut bar, state) = web_bar(30);
        let t0 = Instant::now();
        let shown = pump_tick(&mut bar, &state, t0, t0);
        assert!(!shown.contains("ABCDE"), "{shown}");
        bar.cols = 80;
        let widened = pump_tick(&mut bar, &state, t0, t0 + Duration::from_secs(30));
        assert!(widened.contains(KEY), "it re-arms: {widened}");
        bar.cols = 30;
        let narrowed = pump_tick(&mut bar, &state, t0, t0 + Duration::from_secs(31));
        assert!(!narrowed.contains("ABCDE"), "{narrowed}");
    }

    #[test]
    fn a_resize_erases_the_key_row_and_redraws() {
        let (_tmp, mut bar, state) = web_bar(80);
        let row = Row::default();
        bar.out = Box::new(row.clone());
        let t0 = Instant::now();
        pump_tick(&mut bar, &state, t0, t0);
        assert!(row.take().contains(KEY));
        bar.erase_key_row();
        assert_eq!(row.take(), "\u{1b}7\u{1b}[24;1H\u{1b}[2K\u{1b}8");
        assert!(bar.last_text.is_none(), "the next tick draws again");
    }

    #[test]
    fn a_key_taken_off_for_a_blocking_call_returns_only_after_quiet() {
        let (_tmp, mut bar, state) = web_bar(80);
        let row = Row::default();
        bar.out = Box::new(row.clone());
        let t0 = Instant::now();
        pump_tick(&mut bar, &state, t0, t0);
        row.take();
        bar.withdraw_key();
        assert_eq!(row.take(), "\u{1b}7\u{1b}[24;1H\u{1b}[2K\u{1b}8");
        let quiet = Duration::from_secs(3);
        // The call took a minute; the child's output from before it looks old by now.
        let back = t0 + Duration::from_secs(60);
        for (after, shown) in [(0, false), (2, false), (3, true)] {
            let now = back + Duration::from_secs(after);
            bar.web_tick(Some(7676), || Some(KEY.to_string()), t0, t0, quiet, now);
            redraw_bar_if_due(
                &mut bar,
                &InjectionState::new(),
                &state,
                Path::new("."),
                now,
            );
            assert_eq!(row.take().contains(KEY), shown, "{after} s after");
        }
    }

    #[test]
    fn the_flash_waits_until_the_childs_output_is_quiet() {
        let (_tmp, mut bar, state) = web_bar(80);
        let t0 = Instant::now();
        let quiet = Duration::from_secs(3);
        let mut tick = |output: u64, now: u64| {
            let (output, now) = (
                t0 + Duration::from_secs(output),
                t0 + Duration::from_secs(now),
            );
            bar.web_tick(Some(7676), || Some(KEY.to_string()), t0, output, quiet, now);
            redraw_bar_if_due(
                &mut bar,
                &InjectionState::new(),
                &state,
                Path::new("."),
                now,
            );
            bar.last_text.clone().unwrap_or_default()
        };
        assert!(!tick(0, 0).contains(KEY), "the startup redraw");
        assert!(!tick(20, 22).contains(KEY), "mid-turn");
        assert!(tick(20, 23).contains(KEY), "quiet");
        assert!(tick(24, 25).contains(KEY), "output does not take it back");
    }

    #[test]
    fn a_narrow_bar_shows_the_key_with_the_port_alone() {
        for cols in [40, 48] {
            let (_tmp, mut bar, state) = web_bar(cols);
            let t0 = Instant::now();
            let shown = pump_tick(&mut bar, &state, t0, t0);
            assert_eq!(shown, format!("web key {KEY}  :7676"), "{cols}");
        }
    }

    #[test]
    fn the_bar_shows_only_the_address_while_hosting() {
        let (_tmp, mut bar, state) = web_bar(80);
        let t0 = Instant::now();
        redraw_bar_if_due(&mut bar, &InjectionState::new(), &state, Path::new("."), t0);
        assert!(!bar.last_text.clone().unwrap_or_default().contains("web"));
        pump_tick(&mut bar, &state, t0, t0);
        let idle = pump_tick(
            &mut bar,
            &state,
            t0 + Duration::from_secs(1),
            t0 + KEY_OVERLAY_TTL,
        );
        assert!(
            idle.ends_with("web :7676") && !idle.contains("key"),
            "{idle}"
        );
        bar.web_tick(
            None,
            || None,
            t0,
            t0 + KEY_OVERLAY_TTL,
            Duration::ZERO,
            t0 + KEY_OVERLAY_TTL,
        );
        redraw_bar_if_due(
            &mut bar,
            &InjectionState::new(),
            &state,
            Path::new("."),
            t0 + KEY_OVERLAY_TTL * 2,
        );
        assert!(!bar.last_text.clone().unwrap_or_default().contains("web"));
    }

    #[test]
    fn a_host_retired_mid_flash_takes_the_key_off_the_row() {
        let (_tmp, mut bar, state) = web_bar(80);
        let t0 = Instant::now();
        assert!(pump_tick(&mut bar, &state, t0, t0).contains(KEY));
        let soon = t0 + Duration::from_millis(100);
        bar.web_tick(None, || None, t0, soon, Duration::ZERO, soon);
        redraw_bar_if_due(
            &mut bar,
            &InjectionState::new(),
            &state,
            Path::new("."),
            soon,
        );
        let shown = bar.last_text.clone().expect("redrawn inside the throttle");
        assert!(!shown.contains(KEY), "{shown}");
    }
}
