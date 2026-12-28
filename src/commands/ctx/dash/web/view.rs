//! The overview the web UI shows: every session on the machine, read-only. The dashboard loop
//! copies plain data out of its seats and registry snapshot ([`OverviewInput`]); [`build`] turns
//! that into JSON without touching the disk, so it is a pure function of its inputs.
use std::collections::HashSet;

use serde_json::{Value, json};

#[derive(Clone, Default, Debug, PartialEq)]
pub(in crate::commands::ctx::dash) struct OverviewInput {
    pub host_pid: u32,
    pub now: u64,
    pub seats: Vec<SeatIn>,
    /// Registry sessions that are not panes of this dashboard (other dashboards, wrap, headless).
    pub foreign: Vec<ForeignIn>,
    pub approvals: Vec<ApprovalIn>,
    /// The seat-intake question the dashboard is asking right now, if any.
    pub intake: Option<IntakeIn>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::commands::ctx::dash) struct SeatIn {
    pub key: String,
    pub name: String,
    pub agent: String,
    pub active: bool,
    pub panes: Vec<PaneIn>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::commands::ctx::dash) struct PaneIn {
    pub short: String,
    pub title: String,
    pub agent: String,
    pub role: String,
    /// `working`, `idle` or `ended`.
    pub state: &'static str,
    pub attention: Option<AttentionIn>,
    pub activity: String,
    pub workflow: Option<WorkflowIn>,
    pub parent: Option<String>,
    pub unread_mail: usize,
    pub rot: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::commands::ctx::dash) struct AttentionIn {
    /// The projection label: `working`, `blocked`, `done-unread`, `idle`, `failed`, `unknown`.
    pub label: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::commands::ctx::dash) struct WorkflowIn {
    pub kind: String,
    pub step: String,
    pub index: usize,
    pub total: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::commands::ctx::dash) struct ForeignIn {
    pub short: String,
    pub agent: String,
    pub repo: String,
    pub verb: String,
    pub role: Option<String>,
    pub pid: u32,
    pub owner_pid: Option<u32>,
    pub started_at: u64,
    /// The owning dashboard granted this host class-A control (typed send, interrupt, approvals).
    pub control: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(in crate::commands::ctx::dash) struct ApprovalIn {
    pub conn: u64,
    pub short: String,
    pub tool: String,
    pub preview: String,
    pub released: bool,
    /// The full redacted command, cwd and reason: what the browser shows before Allow is possible.
    pub command: String,
    pub cwd: Option<String>,
    pub reason: Option<String>,
    pub outside_sandbox: bool,
    /// A hash of exactly that text; an allow-once must echo it.
    pub digest: String,
    /// False when the command was clipped, so the browser cannot offer Allow.
    pub complete: bool,
}

/// A seat-intake question as the browser draws it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::commands::ctx::dash) struct IntakeIn {
    pub id: u64,
    /// `clarify` (free text) or `plan` (pick one of `choices`).
    pub kind: &'static str,
    pub title: String,
    pub lines: Vec<String>,
    pub choices: Vec<String>,
    /// The models offered when the chosen plan option is "a different model".
    pub models: Vec<String>,
    /// The position in `choices` that asks for a model from `models`, if the plan offers one.
    pub model_at: Option<usize>,
}

/// What the web thread knows about a foreign session from the disk; the loop never reads it.
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Enrichment {
    pub attention: Option<AttentionIn>,
    pub activity: Option<String>,
}

impl OverviewInput {
    /// This dashboard's own panes: the only ones whose live screen may be served.
    pub(in crate::commands::ctx::dash) fn own_shorts(&self) -> HashSet<String> {
        self.seats
            .iter()
            .flat_map(|seat| seat.panes.iter().map(|pane| pane.short.clone()))
            .collect()
    }
}

fn attention_json(attention: &Option<AttentionIn>) -> Value {
    match attention {
        Some(a) => json!({"state": a.label, "reason": a.reason}),
        None => Value::Null,
    }
}

/// The overview document. Foreign rows carry `"control"`: `"a"` when their owning dashboard
/// granted class-A control, else `"rs"` (read-only, mail and stop).
pub(super) fn build(input: &OverviewInput, enrich: &mut dyn FnMut(&str) -> Enrichment) -> String {
    let mut needs_you = Vec::new();
    let seats: Vec<Value> = input
        .seats
        .iter()
        .map(|seat| {
            let panes: Vec<Value> = seat
                .panes
                .iter()
                .map(|pane| {
                    if pane
                        .attention
                        .as_ref()
                        .is_some_and(|a| a.label == "blocked")
                    {
                        needs_you.push(json!({
                            "short": pane.short,
                            "title": pane.title,
                            "reason": pane.attention.as_ref().map(|a| a.reason.clone()),
                        }));
                    }
                    json!({
                        "short": pane.short,
                        "title": pane.title,
                        "agent": pane.agent,
                        "role": pane.role,
                        "state": pane.state,
                        "attention": attention_json(&pane.attention),
                        "activity": pane.activity,
                        "workflow": pane.workflow.as_ref().map(|w| json!({
                            "kind": w.kind, "step": w.step, "index": w.index, "total": w.total,
                        })),
                        "parent": pane.parent,
                        "unread_mail": pane.unread_mail,
                        "rot": pane.rot,
                        "screen": true,
                        "owner_pid": input.host_pid,
                    })
                })
                .collect();
            json!({
                "key": seat.key,
                "name": seat.name,
                "agent": seat.agent,
                "active": seat.active,
                "panes": panes,
            })
        })
        .collect();
    let foreign: Vec<Value> = input
        .foreign
        .iter()
        .map(|session| {
            let extra = enrich(&session.short);
            if extra
                .attention
                .as_ref()
                .is_some_and(|a| a.label == "blocked")
            {
                needs_you.push(json!({
                    "short": session.short,
                    "title": session.agent,
                    "reason": extra.attention.as_ref().map(|a| a.reason.clone()),
                }));
            }
            json!({
                "short": session.short,
                "agent": session.agent,
                "repo": session.repo,
                "verb": session.verb,
                "role": session.role,
                "pid": session.pid,
                "owner_pid": session.owner_pid,
                "started_at": session.started_at,
                "attention": attention_json(&extra.attention),
                "activity": extra.activity,
                // `a`: this dashboard may type into, interrupt and answer for it; `rs`: read-only
                // plus mail and stop.
                "control": if session.control { "a" } else { "rs" },
                // Only a class-A owner serves its screen.
                "screen": session.control,
            })
        })
        .collect();
    let approvals: Vec<Value> = input
        .approvals
        .iter()
        .map(|a| {
            json!({
                "conn": a.conn,
                "short": a.short,
                "tool": a.tool,
                "preview": a.preview,
                "released": a.released,
                "command": a.command,
                "cwd": a.cwd,
                "reason": a.reason,
                "outside_sandbox": a.outside_sandbox,
                "digest": a.digest,
                "complete": a.complete,
            })
        })
        .collect();
    json!({
        "host_pid": input.host_pid,
        "now": input.now,
        "seats": seats,
        "foreign": foreign,
        "needs_you": needs_you,
        "approvals": approvals,
        "intake": input.intake.as_ref().map(|q| json!({
            "id": q.id, "kind": q.kind, "title": q.title, "lines": q.lines,
            "choices": q.choices, "models": q.models, "model_at": q.model_at,
        })),
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(short: &str, blocked: bool) -> PaneIn {
        PaneIn {
            short: short.to_string(),
            title: format!("title {short}"),
            agent: "claude".to_string(),
            role: "worker".to_string(),
            state: "working",
            attention: Some(AttentionIn {
                label: if blocked { "blocked" } else { "working" }.to_string(),
                reason: "needs approval".to_string(),
            }),
            activity: "Edit(src/lib.rs)".to_string(),
            workflow: Some(WorkflowIn {
                kind: "bugfix".to_string(),
                step: "implement".to_string(),
                index: 2,
                total: 5,
            }),
            parent: Some("orch0001".to_string()),
            unread_mail: 1,
            rot: Some(12),
        }
    }

    #[test]
    fn overview_marks_a_trusted_owners_sessions_as_class_a() {
        let mut input = OverviewInput {
            host_pid: 75,
            now: 1000,
            seats: vec![],
            foreign: vec![],
            approvals: vec![],
            intake: None,
        };
        for (short, control) in [("cccc3333", true), ("dddd4444", false)] {
            input.foreign.push(ForeignIn {
                short: short.to_string(),
                agent: "codex".to_string(),
                repo: "/work/other".to_string(),
                verb: "wrap".to_string(),
                role: None,
                pid: 77,
                owner_pid: Some(76),
                started_at: 900,
                control,
            });
        }
        let doc: Value =
            serde_json::from_str(&build(&input, &mut |_| Enrichment::default())).expect("json");
        assert_eq!(doc["foreign"][0]["control"], "a");
        assert_eq!(doc["foreign"][1]["control"], "rs");
        assert_eq!(doc["foreign"][0]["screen"], true);
        assert_eq!(
            doc["foreign"][1]["screen"], false,
            "read-only rows have none"
        );
    }

    #[test]
    fn overview_lists_seats_and_foreign_sessions_read_only() {
        let input = OverviewInput {
            host_pid: 42,
            now: 1000,
            seats: vec![SeatIn {
                key: "orch0001".to_string(),
                name: "zirv-cli".to_string(),
                agent: "claude (opus)".to_string(),
                active: true,
                panes: vec![pane("aaaa1111", true), pane("bbbb2222", false)],
            }],
            foreign: vec![ForeignIn {
                short: "cccc3333".to_string(),
                agent: "codex".to_string(),
                repo: "/work/other".to_string(),
                verb: "wrap".to_string(),
                role: None,
                pid: 77,
                owner_pid: Some(76),
                started_at: 900,
                control: false,
            }],
            approvals: vec![ApprovalIn {
                conn: 3,
                short: "aaaa1111".to_string(),
                tool: "Bash".to_string(),
                preview: "git push".to_string(),
                released: false,
                command: "git push origin main".to_string(),
                cwd: Some("/work/zirv".to_string()),
                reason: None,
                outside_sandbox: false,
                digest: "abc123".to_string(),
                complete: true,
            }],
            intake: Some(IntakeIn {
                id: 7,
                kind: "clarify",
                title: "new seat: one question".to_string(),
                lines: vec!["Which part should change?".to_string()],
                choices: Vec::new(),
                models: Vec::new(),
                model_at: None,
            }),
        };
        let mut enrich = |short: &str| Enrichment {
            attention: (short == "cccc3333").then(|| AttentionIn {
                label: "blocked".to_string(),
                reason: "asks a question".to_string(),
            }),
            activity: Some("Bash(cargo test)".to_string()),
        };
        let doc: Value = serde_json::from_str(&build(&input, &mut enrich)).expect("json");
        assert_eq!(doc["seats"][0]["panes"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            doc["seats"][0]["panes"][0]["screen"], true,
            "own panes have a screen"
        );
        assert_eq!(doc["seats"][0]["panes"][0]["workflow"]["index"], 2);
        assert_eq!(
            doc["foreign"][0]["screen"], false,
            "foreign sessions have none"
        );
        assert_eq!(doc["foreign"][0]["owner_pid"], 76);
        assert_eq!(doc["foreign"][0]["activity"], "Bash(cargo test)");
        let needs: Vec<&str> = doc["needs_you"]
            .as_array()
            .expect("array")
            .iter()
            .filter_map(|n| n["short"].as_str())
            .collect();
        assert_eq!(needs, vec!["aaaa1111", "cccc3333"]);
        assert_eq!(doc["approvals"][0]["tool"], "Bash");
        assert_eq!(doc["approvals"][0]["command"], "git push origin main");
        assert_eq!(doc["approvals"][0]["digest"], "abc123");
        assert_eq!(
            doc["intake"]["id"], 7,
            "the open intake question reaches the browser"
        );
        assert_eq!(doc["intake"]["kind"], "clarify");
        assert_eq!(
            input.own_shorts(),
            HashSet::from(["aaaa1111".to_string(), "bbbb2222".to_string()]),
            "only the host's own panes may have a screen"
        );
    }
}
