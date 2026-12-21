//! A session's transcript as redacted chat items for the browser: what was asked, what the agent
//! said, the tool calls it made (summarised, never the raw input) and what they returned.
//! Claude rows come from the project transcript, Codex rows from its rollout. Read in
//! line-aligned windows from the end, so a long session costs one window per request.
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Value, json};

use super::super::super::adapters::{AgentAdapter, claude::ClaudeAdapter, codex::CodexAdapter};
use super::super::super::event::{SessionId, SessionRef};
use super::super::super::graph_steps::codex_step;
use super::super::super::sessions;
use super::super::super::snapshot::redact_text;
use super::super::tree_view::subagent_view::{block_text, brief_body, shorten_paths, tool_summary};
use super::StateDir;

/// One request reads at most this much of the transcript.
const WINDOW_BYTES: u64 = 512 * 1024;
/// A single item is cut here, with a marker; the page never receives an unbounded blob.
const ITEM_CAP: usize = 16 * 1024;

/// Turns a transcript window's text into chat items.
pub(super) type Parser = fn(&str) -> Vec<Item>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Item {
    /// `user`, `assistant`, `tool` or `result`.
    pub role: &'static str,
    pub text: String,
}

fn item(role: &'static str, text: &str) -> Option<Item> {
    let redacted = redact_text(text);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        return None;
    }
    let text = if trimmed.len() > ITEM_CAP {
        let cut = trimmed.floor_char_boundary(ITEM_CAP);
        format!("{}\u{2026} (cut)", trimmed.get(..cut).unwrap_or_default())
    } else {
        trimmed.to_string()
    };
    Some(Item { role, text })
}

/// Claude transcript rows, oldest first. Thinking and bookkeeping rows are not shown.
pub(super) fn parse_claude(text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    let mut cwd = String::new();
    for line in text.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(dir) = row.get("cwd").and_then(Value::as_str) {
            dir.clone_into(&mut cwd);
        }
        if row.get("isMeta").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(content) = row.pointer("/message/content") else {
            continue;
        };
        let kind = row.get("type").and_then(Value::as_str);
        match (kind, content) {
            (Some("user"), Value::String(text)) => {
                items.extend(item("user", brief_body(text)));
            }
            (Some("user"), Value::Array(blocks)) => {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_result") => {
                            let body = block.get("content").map(block_text).unwrap_or_default();
                            items.extend(item("result", &shorten_paths(&body, &cwd)));
                        }
                        Some("text") => items.extend(item(
                            "user",
                            brief_body(block.get("text").and_then(Value::as_str).unwrap_or("")),
                        )),
                        _ => {}
                    }
                }
            }
            (Some("assistant"), Value::Array(blocks)) => {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => items.extend(item(
                            "assistant",
                            block.get("text").and_then(Value::as_str).unwrap_or(""),
                        )),
                        Some("tool_use") => {
                            let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                            let input = block.get("input").cloned().unwrap_or(Value::Null);
                            items.extend(item("tool", &tool_summary(name, &input, &cwd)));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    items
}

/// Codex rollout rows: messages, tool calls (through the shared `codex_step` summary) and their outputs.
pub(super) fn parse_codex(text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    for line in text.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if row.get("type").and_then(Value::as_str) != Some("response_item") {
            continue;
        }
        let Some(payload) = row.get("payload") else {
            continue;
        };
        match payload.get("type").and_then(Value::as_str) {
            Some("message") => {
                let role = match payload.get("role").and_then(Value::as_str) {
                    Some("user") => "user",
                    Some("assistant") => "assistant",
                    _ => continue,
                };
                let body: String = payload
                    .get("content")
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|part| part.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .unwrap_or_default();
                items.extend(item(role, &body));
            }
            Some("function_call_output" | "custom_tool_call_output") => {
                let output = payload.get("output").map(block_text).unwrap_or_default();
                items.extend(item("result", &output));
            }
            Some(_) => {
                if let Some(step) = codex_step(0, payload) {
                    items.extend(item("tool", &format!("{}({})", step.tool, step.arg)));
                }
            }
            None => {}
        }
    }
    items
}

/// One window of a transcript: the parsed items and where the next older window ends.
pub(super) struct Page {
    pub items: Vec<Item>,
    /// Pass as `before` to read the window ending where this one starts; `None` at the file start.
    pub older: Option<u64>,
}

/// Reads the line-aligned window ending at `before` (the file end when `None`).
pub(super) fn read_window(
    path: &Path,
    before: Option<u64>,
    parse: Parser,
) -> std::io::Result<Page> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let end = before.map_or(len, |b| b.min(len));
    let start = end.saturating_sub(WINDOW_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(end - start).read_to_end(&mut bytes)?;
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    let mut older = None;
    if start > 0 {
        // The window began inside a row: that partial row belongs to the older window.
        let skip = text.find('\n').map_or(text.len(), |at| at + 1);
        older = Some(start + skip as u64);
        text = text.get(skip..).unwrap_or_default().to_string();
    }
    Ok(Page {
        items: parse(&text),
        older,
    })
}

/// A session's transcript file and the parser for its harness's format; `None` for a harness
/// with no readable transcript.
pub(super) fn transcript_for(
    state: &StateDir,
    record: &sessions::Record,
) -> Option<(std::path::PathBuf, Parser)> {
    let session = SessionRef {
        id: SessionId::parse(&record.session),
        cwd: record.repo.clone(),
    };
    match record.agent.as_str() {
        "claude" => {
            let adapter = ClaudeAdapter::new(None);
            let path = super::super::super::adapters::claude::session_transcript(
                &adapter, state, &session,
            );
            Some((path, parse_claude as Parser))
        }
        "codex" => Some((
            CodexAdapter::new(None).transcript_path(&session),
            parse_codex as Parser,
        )),
        _ => None,
    }
}

/// The chat document for session `short`, or an HTTP status and message.
pub(super) fn load(
    state: &StateDir,
    short: &str,
    before: Option<u64>,
) -> Result<String, (u16, &'static str)> {
    let record = sessions::load_record(state, short).ok_or((404, "no such session"))?;
    let (path, parse) =
        transcript_for(state, &record).ok_or((404, "this harness has no readable transcript"))?;
    let page =
        read_window(&path, before, parse).map_err(|_| (404, "the transcript is not readable"))?;
    Ok(json!({
        "short": short,
        "agent": record.agent,
        "items": page.items.iter().map(|i| json!({"role": i.role, "text": i.text})).collect::<Vec<_>>(),
        "older": page.older,
    })
    .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(rel: &str) -> String {
        std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(rel),
        )
        .expect("fixture")
    }

    #[test]
    fn claude_and_codex_transcripts_become_redacted_chat_items_with_tool_calls() {
        let claude = parse_claude(&fixture("claude-real-session.jsonl"));
        assert!(claude.iter().any(|i| i.role == "tool"), "tool calls shown");
        assert!(claude.iter().any(|i| i.role == "assistant"));
        assert!(claude.iter().any(|i| i.role == "result"));
        assert!(claude.iter().any(|i| i.role == "user"));

        let codex = parse_codex(&fixture("graph-steps/codex-rollout.jsonl"));
        let tools: Vec<&str> = codex
            .iter()
            .filter(|i| i.role == "tool")
            .map(|i| i.text.as_str())
            .collect();
        assert!(tools.iter().any(|t| t.contains("git status")), "{tools:?}");
        assert!(codex.iter().any(|i| i.role == "result"));

        // A credential in a tool call or an answer never reaches the page.
        let secret = fixture("graph-steps/redaction.jsonl");
        let items = parse_claude(&secret);
        assert!(!items.is_empty());
        assert!(
            items.iter().all(|i| !i.text.contains("ghp_1234567890")),
            "{items:?}"
        );
        let leaked = concat!(
            "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":",
            "\"the key is ghp_1234567890abcdefghijklmnopqrstuvwx ok\"}]}}"
        );
        let shown = parse_claude(leaked);
        assert!(
            shown.iter().all(|i| !i.text.contains("ghp_1234567890")),
            "{shown:?}"
        );
    }

    #[test]
    fn a_window_is_line_aligned_and_pages_back_to_the_start() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("t.jsonl");
        let row = |n: usize| {
            format!(
                "{{\"type\":\"user\",\"message\":{{\"content\":\"row {n} {}\"}}}}\n",
                (0..400)
                    .map(|w| format!("w{w}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        };
        let rows: String = (0..1200).map(row).collect();
        std::fs::write(&path, &rows).expect("write");
        let newest = read_window(&path, None, parse_claude).expect("window");
        assert!(newest.older.is_some(), "more history exists");
        let last = newest
            .items
            .last()
            .map(|i| i.text.chars().take(60).collect::<String>());
        assert!(
            last.as_deref().is_some_and(|t| t.starts_with("row 1199 ")),
            "{last:?}"
        );
        let first = newest
            .items
            .first()
            .map(|i| i.text.clone())
            .unwrap_or_default();
        assert!(first.starts_with("row "), "no half row: {first}");
        let mut seen = newest.items.len();
        let mut older = newest.older;
        while let Some(at) = older {
            let page = read_window(&path, Some(at), parse_claude).expect("older window");
            seen += page.items.len();
            older = page.older;
        }
        assert_eq!(
            seen, 1200,
            "every row appears exactly once across the windows"
        );
    }
}
