//! Papercuts: the always-on channel an agent uses to report that a skill, instruction,
//! context or memory entry misled it or cost a retry.

use serde::{Deserialize, Serialize};

use super::store::{Store, new_id, read_jsonl, valid_id};
use crate::commands::ctx::CtxResult;
use crate::commands::ctx::obfuscate::{self, EmailDomain, EntropyMode, Options, Vault};
use crate::commands::ctx::state::{create_private_dir_all, write_private};
use crate::commands::workflow::capability::valid_id as valid_skill_id;
use crate::commands::workflow::telemetry::TelemetryConfig;
use crate::commands::workflow::verification::scrub_output;

/// Cap on every free-text field, applied after redaction.
const MAX_FIELD_BYTES: usize = 1024;
const MAX_LABEL_BYTES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Papercut {
    pub id: String,
    pub ts: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    pub surface: String,
    pub tried: String,
    pub expected: String,
    pub got: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct PapercutInput {
    pub surface: String,
    pub tried: String,
    pub expected: String,
    pub got: String,
    pub fix: Option<String>,
    pub session_id: Option<String>,
    pub harness: Option<String>,
}

fn is_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_LABEL_BYTES
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '/'))
}

/// `skill:<id>`, `instructions`, `context`, `memory:<key>`, `tool:<name>` or `other`.
fn validate_surface(surface: &str) -> Result<String, String> {
    let surface = surface.trim();
    let valid = match surface.split_once(':') {
        None => matches!(surface, "instructions" | "context" | "other"),
        Some(("skill", id)) => valid_skill_id(id) && id.len() <= MAX_LABEL_BYTES,
        Some(("memory" | "tool", name)) => is_label(name),
        Some(_) => false,
    };
    if !valid {
        return Err(format!(
            "invalid surface '{}': expected skill:<id>, instructions, context, memory:<key>, \
             tool:<name> or other",
            scrub(surface)
        ));
    }
    Ok(surface.to_string())
}

fn scrub(text: &str) -> String {
    scrub_output(text).replace(['\n', '\t'], " ")
}

/// Control characters out, secrets and personal data masked, then capped: masking runs on the
/// whole value so a cap can never split a secret into an unrecognisable half.
fn sanitize(text: &str, vault: &mut Vault, cap: usize) -> String {
    let options = Options {
        entropy: EntropyMode::Obfuscate,
        email_domain: EmailDomain::Mask,
        ..Options::default()
    };
    let (masked, _) = obfuscate::obfuscate(scrub(text).trim(), vault, &options, "papercut");
    crate::utils::truncate_bytes(masked, Some(cap))
}

/// Validates, sanitizes and appends one papercut, then prunes the file the way workflow
/// telemetry is pruned (age, then newest-N). The caller holds [`Store::lock_papercuts`].
pub fn record(
    store: &Store,
    input: &PapercutInput,
    now: u64,
    retention: &TelemetryConfig,
) -> CtxResult<Papercut> {
    let surface = validate_surface(&input.surface)?;
    let mut vault = Vault::default();
    let mut text = |value: &str| sanitize(value, &mut vault, MAX_FIELD_BYTES);
    let tried = text(&input.tried);
    let expected = text(&input.expected);
    let got = text(&input.got);
    if tried.is_empty() || expected.is_empty() || got.is_empty() {
        return Err("--tried, --expected and --got must not be empty".into());
    }
    let fix = input
        .fix
        .as_deref()
        .map(&mut text)
        .filter(|f| !f.is_empty());
    let mut label = |value: &Option<String>| {
        value
            .as_deref()
            .map(|v| sanitize(v, &mut vault, MAX_LABEL_BYTES))
            .filter(|v| !v.is_empty())
    };
    let papercut = Papercut {
        id: new_id(),
        ts: now,
        session_id: label(&input.session_id),
        harness: label(&input.harness),
        surface,
        tried,
        expected,
        got,
        fix,
    };

    let mut rows = load(store);
    rows.push(papercut.clone());
    if retention.retention_days > 0 {
        let cutoff = now.saturating_sub(retention.retention_days.saturating_mul(86_400));
        rows.retain(|row| row.ts >= cutoff);
    }
    let excess = rows.len().saturating_sub(retention.max_events.max(1));
    rows.drain(..excess);
    let mut body = String::new();
    for row in &rows {
        body.push_str(&serde_json::to_string(row)?);
        body.push('\n');
    }
    if let Some(parent) = store.papercuts_path().parent() {
        create_private_dir_all(parent)?;
    }
    write_private(&store.papercuts_path(), &body)?;
    Ok(papercut)
}

/// Every stored papercut, oldest first.
pub fn load(store: &Store) -> Vec<Papercut> {
    // The directory is workload-writable, so a planted id must never reach a prompt or a path.
    let mut rows: Vec<Papercut> = read_jsonl(&store.papercuts_path());
    rows.retain(|row| valid_id(&row.id));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::ctx::state::StateDir;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = StateDir::from_root(dir.path().join("state"));
        let store = Store::open(&state, &dir.path().join("repo"));
        (dir, store)
    }

    fn retention(days: u64, max: usize) -> TelemetryConfig {
        TelemetryConfig {
            enabled: true,
            max_events: max,
            retention_days: days,
        }
    }

    fn input(tried: &str) -> PapercutInput {
        PapercutInput {
            surface: "skill:review".to_string(),
            tried: tried.to_string(),
            expected: "it to work".to_string(),
            got: "an error".to_string(),
            ..PapercutInput::default()
        }
    }

    #[test]
    fn the_surface_grammar_accepts_the_six_forms_and_nothing_else() {
        for ok in [
            "skill:review",
            "instructions",
            "context",
            "memory:build-cmd",
            "tool:mcp__zirv__skill_load",
            "other",
        ] {
            assert_eq!(validate_surface(ok).as_deref(), Ok(ok), "{ok}");
        }
        for bad in [
            "",
            "skill",
            "skill:",
            "skill:Bad Id",
            "memory:",
            "memory:has space",
            "tool:a\nb",
            "instructions:x",
            "prompt",
            "skill:../x",
        ] {
            assert!(validate_surface(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn a_field_is_capped_at_one_kibibyte_on_a_char_boundary() {
        let (_dir, store) = store();
        let long = "é".repeat(2_000);
        let cut = record(&store, &input(&long), 100, &retention(30, 100)).expect("record");
        assert!(cut.tried.len() <= MAX_FIELD_BYTES, "{}", cut.tried.len());
        assert!(cut.tried.len() >= MAX_FIELD_BYTES - 1);
        assert!(cut.tried.chars().all(|c| c == 'é'));
    }

    #[test]
    fn control_characters_are_stripped_from_every_field() {
        let (_dir, store) = store();
        let mut raw = input("ran\u{1b}[2J the\nskill\tsteps\u{7}");
        raw.fix = Some("say\r\nso".to_string());
        raw.session_id = Some("abc\u{1b}[0m".to_string());
        let cut = record(&store, &raw, 100, &retention(30, 100)).expect("record");
        for field in [Some(&cut.tried), cut.fix.as_ref(), cut.session_id.as_ref()] {
            let field = field.expect("field");
            assert!(!field.chars().any(char::is_control), "{field:?}");
        }
        assert_eq!(cut.tried, "ran [2J the skill steps");
    }

    #[test]
    fn secrets_and_emails_are_redacted_before_the_row_is_stored() {
        let (_dir, store) = store();
        let key = format!("sk-{}", "a1B2".repeat(8));
        let token = format!("ghp_{}", "Zx9".repeat(10));
        let mut raw = input(&format!("exported OPENAI_API_KEY={key} then ran it"));
        raw.got = format!("401 for {token}, mailed dev@example.com");
        let cut = record(&store, &raw, 100, &retention(30, 100)).expect("record");
        let stored = std::fs::read_to_string(store.papercuts_path()).expect("read");
        for secret in [key.as_str(), token.as_str(), "dev@example.com"] {
            assert!(!stored.contains(secret), "{secret} leaked into {stored}");
        }
        assert!(cut.tried.contains("ZIRV_SECRET_"), "{}", cut.tried);
        assert!(cut.got.contains("ZIRV_SECRET_"), "{}", cut.got);
    }

    #[test]
    fn a_secret_straddling_the_cap_is_still_redacted() {
        let (_dir, store) = store();
        let key = format!("sk-{}", "a1B2".repeat(8));
        let raw = input(&format!("{}{key}", "x ".repeat(505)));
        let cut = record(&store, &raw, 100, &retention(30, 100)).expect("record");
        assert!(!cut.tried.contains("sk-a1B2"), "{}", cut.tried);
        assert!(cut.tried.len() <= MAX_FIELD_BYTES);
    }

    #[test]
    fn an_invalid_surface_or_an_empty_field_stores_nothing() {
        let (_dir, store) = store();
        let mut bad = input("x");
        bad.surface = "nonsense".to_string();
        assert!(record(&store, &bad, 100, &retention(30, 100)).is_err());
        assert!(record(&store, &input(" \n "), 100, &retention(30, 100)).is_err());
        assert!(load(&store).is_empty());
    }

    #[test]
    fn rows_append_with_distinct_ids_and_the_session_id() {
        let (_dir, store) = store();
        let mut raw = input("one");
        raw.session_id = Some("sess-1".to_string());
        raw.harness = Some("claude".to_string());
        let first = record(&store, &raw, 100, &retention(30, 100)).expect("record");
        let second = record(&store, &input("two"), 101, &retention(30, 100)).expect("record");
        assert_ne!(first.id, second.id);
        assert_eq!(first.session_id.as_deref(), Some("sess-1"));
        assert_eq!(first.harness.as_deref(), Some("claude"));
        assert_eq!(second.session_id, None);
        assert_eq!(load(&store), vec![first, second]);
    }

    #[test]
    fn a_planted_row_with_a_hostile_id_is_ignored() {
        let (_dir, store) = store();
        let good = record(&store, &input("one"), 100, &retention(30, 100)).expect("record");
        let mut planted = good.clone();
        planted.id = "../../x".to_string();
        let line = serde_json::to_string(&planted).expect("json");
        let mut body = std::fs::read_to_string(store.papercuts_path()).expect("read");
        body.push_str(&format!("{line}\n"));
        std::fs::write(store.papercuts_path(), body).expect("write");
        assert_eq!(load(&store), vec![good]);
    }

    #[test]
    fn retention_drops_expired_rows_then_keeps_the_newest() {
        let (_dir, store) = store();
        let day = 86_400;
        record(&store, &input("old"), 1, &retention(0, 100)).expect("record");
        record(&store, &input("mid"), 20 * day, &retention(0, 100)).expect("record");
        record(&store, &input("new"), 40 * day, &retention(30, 100)).expect("record");
        let tried: Vec<String> = load(&store).into_iter().map(|row| row.tried).collect();
        assert_eq!(
            tried,
            ["mid", "new"],
            "the 40-day-old row is past retention"
        );

        record(&store, &input("newest"), 41 * day, &retention(0, 2)).expect("record");
        let tried: Vec<String> = load(&store).into_iter().map(|row| row.tried).collect();
        assert_eq!(tried, ["new", "newest"], "capped to the newest two");
    }
}
