//! The browser key: minted in memory by the hosting dashboard, compared in constant time and
//! guarded by a failed-attempt back-off. It is never written anywhere.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// No 0/O/1/I/L: typeable from a screen without guessing.
const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
/// 15 symbols of a 31-symbol alphabet is about 74 bits.
const KEY_LEN: usize = 15;
const GROUP: usize = 5;
/// Failed attempts per window before every key check answers 429.
const MAX_FAILED: usize = 10;
const WINDOW: Duration = Duration::from_secs(60);

pub(super) enum Check {
    Ok,
    Denied,
    Throttled,
}

pub(super) struct Auth {
    key: Vec<u8>,
    failed: Mutex<VecDeque<Instant>>,
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Auth(<redacted>)")
    }
}

impl Auth {
    pub(super) fn mint() -> Self {
        let mut key = Vec::with_capacity(KEY_LEN);
        // Rejection sampling over OS randomness keeps every symbol equally likely: 248 = 31 * 8.
        while key.len() < KEY_LEN {
            let mut bytes = [0u8; 32];
            // No OS randomness: an empty key never matches (`matches` refuses an empty key), so the server is simply locked.
            if getrandom::fill(&mut bytes).is_err() {
                return Self::with_key(Vec::new());
            }
            for byte in bytes {
                if byte < 248
                    && key.len() < KEY_LEN
                    && let Some(symbol) = ALPHABET.get(usize::from(byte) % ALPHABET.len())
                {
                    key.push(*symbol);
                }
            }
        }
        Self::with_key(key)
    }

    fn with_key(key: Vec<u8>) -> Self {
        Self {
            key,
            failed: Mutex::new(VecDeque::new()),
        }
    }

    /// The key as shown to the operator: `ABCDE-FGHJK-MNPQR`.
    pub(super) fn display(&self) -> String {
        self.key
            .chunks(GROUP)
            .map(|group| String::from_utf8_lossy(group).into_owned())
            .collect::<Vec<_>>()
            .join("-")
    }

    /// Checks a presented key. The correct key is always accepted, so key spam from a local
    /// agent cannot lock the operator out; only wrong keys are throttled (429) once the budget
    /// of failed attempts in the window is spent.
    pub(super) fn check(&self, presented: Option<&str>, now: Instant) -> Check {
        let mut failed = match self.failed.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        while failed
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) > WINDOW)
        {
            failed.pop_front();
        }
        if presented.is_some_and(|text| self.matches(text)) {
            return Check::Ok;
        }
        if failed.len() >= MAX_FAILED {
            return Check::Throttled;
        }
        failed.push_back(now);
        Check::Denied
    }

    fn matches(&self, presented: &str) -> bool {
        if self.key.is_empty() {
            return false;
        }
        let normalised: Vec<u8> = presented
            .bytes()
            .filter(|b| !matches!(b, b'-' | b' '))
            .map(|b| b.to_ascii_uppercase())
            .collect();
        constant_time_eq(&normalised, &self.key)
    }

    #[cfg(test)]
    pub(super) fn for_test(key: &str) -> Self {
        Self::with_key(key.bytes().filter(|b| *b != b'-').collect())
    }
}

/// Compares in time that depends only on the longer length, never on where the bytes differ.
pub(in crate::commands::ctx::dash) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minted_key_is_typeable_grouped_and_at_least_60_bits() {
        let auth = Auth::mint();
        let shown = auth.display();
        assert_eq!(shown.len(), KEY_LEN + 2, "{shown}");
        assert_eq!(shown.matches('-').count(), 2);
        assert!(
            shown
                .bytes()
                .filter(|b| *b != b'-')
                .all(|b| ALPHABET.contains(&b)),
            "{shown}"
        );
        for banned in ['0', 'O', '1', 'I', 'L'] {
            assert!(!shown.contains(banned), "{shown}");
        }
        let bits = KEY_LEN as f64 * (ALPHABET.len() as f64).log2();
        assert!(bits >= 60.0, "{bits}");
        assert_ne!(shown, Auth::mint().display(), "keys are random");
    }

    #[test]
    fn the_key_is_accepted_grouped_or_not_in_any_case_and_nothing_else_is() {
        let auth = Auth::for_test("ABCDE-FGHJK-MNPQR");
        let now = Instant::now();
        assert!(matches!(
            auth.check(Some("ABCDE-FGHJK-MNPQR"), now),
            Check::Ok
        ));
        assert!(matches!(
            auth.check(Some("abcdefghjkmnpqr"), now),
            Check::Ok
        ));
        assert!(matches!(
            auth.check(Some("ABCDE-FGHJK-MNPQ"), now),
            Check::Denied
        ));
        assert!(matches!(auth.check(None, now), Check::Denied));
        assert!(matches!(auth.check(Some(""), now), Check::Denied));
    }

    #[test]
    fn repeated_bad_keys_are_rate_limited() {
        let auth = Auth::for_test("ABCDE-FGHJK-MNPQR");
        let start = Instant::now();
        for _ in 0..MAX_FAILED {
            assert!(matches!(auth.check(Some("WRONG"), start), Check::Denied));
        }
        assert!(
            matches!(auth.check(Some("WRONG"), start), Check::Throttled),
            "a wrong key is throttled once the budget is spent"
        );
        let later = start + WINDOW + Duration::from_secs(1);
        assert!(matches!(auth.check(Some("WRONG"), later), Check::Denied));
    }

    #[test]
    fn the_correct_key_is_accepted_while_bad_keys_are_throttled() {
        let auth = Auth::for_test("ABCDE-FGHJK-MNPQR");
        let start = Instant::now();
        for _ in 0..MAX_FAILED {
            auth.check(Some("WRONG"), start);
        }
        assert!(matches!(auth.check(Some("WRONG"), start), Check::Throttled));
        assert!(
            matches!(auth.check(Some("ABCDE-FGHJK-MNPQR"), start), Check::Ok),
            "spam from a local agent must not lock the operator out"
        );
        assert!(matches!(auth.check(None, start), Check::Throttled));
    }

    #[test]
    fn the_debug_form_never_prints_the_key() {
        let auth = Auth::for_test("ABCDE-FGHJK-MNPQR");
        assert!(!format!("{auth:?}").contains("ABCDE"));
    }
}
