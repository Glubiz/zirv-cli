//! The control socket's NDJSON messages: parsing what a peer sends and mapping outcomes both ways.

use serde::{Deserialize, Serialize};

use super::super::commands::{Outcome, Refusal, RefusalKind, Reply, WebCommand};
use super::super::web::control::kind_name;
use super::super::web::server::valid_short;
use super::super::web::view::ApprovalIn;

/// Longest line the owner reads from a peer (parity with the web server's control body cap).
pub(in crate::commands::ctx::dash) const MAX_CLIENT_LINE: u64 = 16 * 1024;

/// Largest screen frame an owner sends and a host accepts.
pub(in crate::commands::ctx::dash) const MAX_SCREEN_FRAME: usize = 1024 * 1024;

/// Longest line a host reads on a watch: escaping a frame as a JSON string at most doubles it,
/// which is past the default cap of `read_frame`.
pub(in crate::commands::ctx::dash) const MAX_SCREEN_LINE: u64 = 2 * MAX_SCREEN_FRAME as u64 + 1024;

/// Protocol version carried in `hello`.
pub(in crate::commands::ctx::dash) const VERSION: u32 = 1;

/// Refusal reasons that say nothing about trust: the host retries these soon.
pub(in crate::commands::ctx::dash) const BUSY: &str = "busy";
pub(in crate::commands::ctx::dash) const WRITE_FAILED: &str = "write failed";
pub(in crate::commands::ctx::dash) const NO_CHALLENGE_POST: &str =
    "the web port did not take the challenge";

/// What the dialler sends: the handshake (`hello`, `echo`), then exactly one op.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::commands::ctx::dash) enum ClientMsg {
    Hello {
        v: u32,
    },
    Echo {
        nonce: String,
    },
    Feed,
    /// Stream one pane's live screen, read-only.
    Watch {
        short: String,
    },
    Send {
        short: String,
        text: String,
    },
    Interrupt {
        short: String,
    },
    Approve {
        short: String,
        conn: u64,
        decision: String,
        digest: String,
    },
}

/// What the owner sends back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::commands::ctx::dash) enum OwnerMsg {
    Challenge {
        id: String,
    },
    Granted,
    Refused {
        reason: String,
    },
    Approvals {
        items: Vec<ApprovalIn>,
    },
    Ping,
    /// A watched pane's screen, as `web::screen::frame` produced it.
    Screen {
        frame: String,
    },
    /// The watched pane is no longer served.
    Ended,
    /// The watched pane's screen is over [`MAX_SCREEN_FRAME`]; the watch ends.
    TooLarge,
    Reply {
        /// `done`, `accepted`, `pending` or `refused`.
        status: String,
        kind: Option<String>,
        message: String,
    },
}

/// Parses one client line; anything else (unknown op or field, bad JSON) is `None`.
pub(in crate::commands::ctx::dash) fn parse_client(line: &str) -> Option<ClientMsg> {
    if line.len() as u64 > MAX_CLIENT_LINE {
        return None;
    }
    serde_json::from_str(line.trim()).ok()
}

fn bad(message: &str) -> Refusal {
    Refusal {
        kind: RefusalKind::BadRequest,
        message: message.to_string(),
    }
}

/// The command a post-handshake op asks for. Only send, interrupt and approve exist; the decision
/// is matched on the exact strings, so there is no always-allow to ask for.
pub(in crate::commands::ctx::dash) fn command(op: ClientMsg) -> Result<WebCommand, Refusal> {
    match op {
        ClientMsg::Send { short, text } if valid_short(&short) => {
            Ok(WebCommand::Send { short, text })
        }
        ClientMsg::Interrupt { short } if valid_short(&short) => {
            Ok(WebCommand::Interrupt { short })
        }
        ClientMsg::Approve {
            short,
            conn,
            decision,
            digest,
        } if valid_short(&short) => {
            let allow = match decision.as_str() {
                "allow_once" => true,
                "deny" => false,
                _ => return Err(bad("decision must be allow_once or deny")),
            };
            Ok(WebCommand::Approve {
                conn,
                short,
                allow,
                digest,
            })
        }
        ClientMsg::Send { .. } | ClientMsg::Interrupt { .. } | ClientMsg::Approve { .. } => {
            Err(bad("not a valid session"))
        }
        ClientMsg::Hello { .. }
        | ClientMsg::Echo { .. }
        | ClientMsg::Feed
        | ClientMsg::Watch { .. } => Err(bad("not a command")),
    }
}

/// The op that forwards `command` to another dashboard; `None` for anything that is never
/// forwarded (stop, new seats and workers, intake answers).
pub(in crate::commands::ctx::dash) fn op(command: &WebCommand) -> Option<ClientMsg> {
    match command {
        WebCommand::Send { short, text } => Some(ClientMsg::Send {
            short: short.clone(),
            text: text.clone(),
        }),
        WebCommand::Interrupt { short } => Some(ClientMsg::Interrupt {
            short: short.clone(),
        }),
        WebCommand::Approve {
            conn,
            short,
            allow,
            digest,
        } => Some(ClientMsg::Approve {
            short: short.clone(),
            conn: *conn,
            decision: if *allow { "allow_once" } else { "deny" }.to_string(),
            digest: digest.clone(),
        }),
        _ => None,
    }
}

/// A reply as the owner writes it.
pub(in crate::commands::ctx::dash) fn reply(outcome: &Outcome) -> OwnerMsg {
    match outcome {
        Ok(Reply::Done(message)) => OwnerMsg::Reply {
            status: "done".to_string(),
            kind: None,
            message: message.clone(),
        },
        Ok(Reply::Accepted(message)) => OwnerMsg::Reply {
            status: "accepted".to_string(),
            kind: None,
            message: message.clone(),
        },
        Err(refusal) => OwnerMsg::Reply {
            status: "refused".to_string(),
            kind: Some(kind_name(refusal.kind).to_string()),
            message: refusal.message.clone(),
        },
    }
}

/// The owner gave up waiting for the loop; the command stays queued and may still run.
pub(in crate::commands::ctx::dash) fn pending() -> OwnerMsg {
    OwnerMsg::Reply {
        status: "pending".to_string(),
        kind: None,
        message: String::new(),
    }
}

/// How a forwarded command ended, as the host sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::commands::ctx::dash) enum Answer {
    Final(Outcome),
    Pending,
}

fn kind_from_name(name: &str) -> Option<RefusalKind> {
    [
        RefusalKind::NotFound,
        RefusalKind::ReadOnly,
        RefusalKind::BadRequest,
        RefusalKind::Conflict,
        RefusalKind::PaneCap,
        RefusalKind::Policy,
        RefusalKind::Unavailable,
    ]
    .into_iter()
    .find(|kind| kind_name(*kind) == name)
}

/// The inverse of [`reply`] and [`pending`]; `None` for any other message or an unknown status.
pub(in crate::commands::ctx::dash) fn outcome(msg: OwnerMsg) -> Option<Answer> {
    let OwnerMsg::Reply {
        status,
        kind,
        message,
    } = msg
    else {
        return None;
    };
    match status.as_str() {
        "done" => Some(Answer::Final(Ok(Reply::Done(message)))),
        "accepted" => Some(Answer::Final(Ok(Reply::Accepted(message)))),
        "pending" => Some(Answer::Pending),
        "refused" => Some(Answer::Final(Err(Refusal {
            kind: kind_from_name(&kind?)?,
            message,
        }))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(json: &str) -> Option<WebCommand> {
        command(parse_client(json)?).ok()
    }

    #[test]
    fn a_watch_op_parses_but_is_never_a_command() {
        let parsed = parse_client(r#"{"op":"watch","short":"abcd1234"}"#);
        assert_eq!(
            parsed,
            Some(ClientMsg::Watch {
                short: "abcd1234".to_string()
            })
        );
        assert!(parse_client(r#"{"op":"watch","short":"abcd1234","x":1}"#).is_none());
        assert!(line(r#"{"op":"watch","short":"abcd1234"}"#).is_none());
        let short = || "abcd1234".to_string();
        for command in [
            WebCommand::Send {
                short: short(),
                text: "hi".to_string(),
            },
            WebCommand::Interrupt { short: short() },
            WebCommand::Stop { short: short() },
            WebCommand::Approve {
                conn: 1,
                short: short(),
                allow: true,
                digest: String::new(),
            },
        ] {
            assert!(!matches!(op(&command), Some(ClientMsg::Watch { .. })));
        }
    }

    #[test]
    fn screen_and_ended_round_trip_and_are_not_replies() {
        for msg in [
            OwnerMsg::Screen {
                frame: "{\"rows\":0}".to_string(),
            },
            OwnerMsg::Ended,
            OwnerMsg::TooLarge,
        ] {
            let text = serde_json::to_string(&msg).expect("json");
            assert_eq!(serde_json::from_str::<OwnerMsg>(&text).expect("parse"), msg);
            assert_eq!(outcome(msg), None);
        }
    }

    #[test]
    fn allow_always_is_never_accepted_from_web() {
        let approve = |decision: &str| {
            format!(
                r#"{{"op":"approve","short":"abcd1234","conn":3,"decision":"{decision}","digest":"d"}}"#
            )
        };
        for bad in ["allow_always", "always", "allow", "ALLOW_ONCE", ""] {
            assert_eq!(line(&approve(bad)), None, "{bad:?}");
        }
        assert_eq!(
            line(&approve("allow_once")),
            Some(WebCommand::Approve {
                conn: 3,
                short: "abcd1234".into(),
                allow: true,
                digest: "d".into()
            })
        );
        assert!(matches!(
            line(&approve("deny")),
            Some(WebCommand::Approve { allow: false, .. })
        ));
        for op in [
            r#"{"op":"stop","short":"abcd1234"}"#,
            r#"{"op":"new_seat","repo":"x"}"#,
            r#"{"op":"keys","short":"abcd1234","keys":"x"}"#,
            r#"{"op":"send","short":"abcd1234","text":"hi","extra":1}"#,
            r#"{"op":"hello","v":1}"#,
            r#"{"op":"feed"}"#,
            r#"{"op":"send","short":"../x","text":"hi"}"#,
        ] {
            assert_eq!(line(op), None, "{op}");
        }
        assert!(matches!(
            line(r#"{"op":"send","short":"abcd1234","text":"hi"}"#),
            Some(WebCommand::Send { .. })
        ));
    }

    #[test]
    fn a_forwarded_op_round_trips_and_stop_is_never_forwarded() {
        for command in [
            WebCommand::Send {
                short: "abcd1234".into(),
                text: "hi".into(),
            },
            WebCommand::Interrupt {
                short: "abcd1234".into(),
            },
            WebCommand::Approve {
                conn: 4,
                short: "abcd1234".into(),
                allow: false,
                digest: "d".into(),
            },
        ] {
            let wire = serde_json::to_string(&op(&command).expect("forwarded")).unwrap();
            assert_eq!(line(&wire), Some(command));
        }
        assert_eq!(
            op(&WebCommand::Stop {
                short: "abcd1234".into()
            }),
            None
        );
    }

    #[test]
    fn a_reply_round_trips_every_refusal_kind() {
        for kind in [
            RefusalKind::NotFound,
            RefusalKind::ReadOnly,
            RefusalKind::BadRequest,
            RefusalKind::Conflict,
            RefusalKind::PaneCap,
            RefusalKind::Policy,
            RefusalKind::Unavailable,
        ] {
            let outcome_in: Outcome = Err(Refusal {
                kind,
                message: "m".into(),
            });
            let wire: OwnerMsg =
                serde_json::from_str(&serde_json::to_string(&reply(&outcome_in)).unwrap()).unwrap();
            assert_eq!(outcome(wire), Some(Answer::Final(outcome_in)));
        }
        for ok in [Ok(Reply::Done("d".into())), Ok(Reply::Accepted("a".into()))] {
            assert_eq!(outcome(reply(&ok)), Some(Answer::Final(ok)));
        }
        assert_eq!(outcome(pending()), Some(Answer::Pending));
        assert_eq!(outcome(OwnerMsg::Ping), None);
        let unknown = OwnerMsg::Reply {
            status: "refused".into(),
            kind: Some("nope".into()),
            message: String::new(),
        };
        assert_eq!(outcome(unknown), None);
    }

    #[test]
    fn malformed_or_oversized_lines_never_panic() {
        let huge = format!(
            r#"{{"op":"send","short":"abcd1234","text":"{}"}}"#,
            "x".repeat(1 << 20)
        );
        for input in [
            "",
            "{",
            "null",
            "[]",
            "\"op\"",
            r#"{"op":null}"#,
            r#"{"op":"send"}"#,
            "\u{0}\u{1}",
            r#"{"op":"reboot"}"#,
            r#"{"op":"send","short":"abcd1234","text":"hi","extra":1}"#,
            &huge,
        ] {
            assert_eq!(line(input), None, "{input:.60}");
        }
    }
}
