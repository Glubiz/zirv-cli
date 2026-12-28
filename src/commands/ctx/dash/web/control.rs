//! The browser's write path: `POST` endpoints that turn a JSON body into one `WebCommand`, queue
//! it for the dashboard loop and wait a few seconds for its answer.
//!
//! What gets here already passed the Host check and carries an `Origin` that is this server (a
//! missing or `null` one is a 403 in `server::handle`: that is the CSRF guard). This module adds
//! the key, the JSON content type and the body cap, and maps every refusal onto one HTTP status in
//! [`status_for`]. There is no "always allow" anywhere in the vocabulary: `decision` is
//! `allow_once` or `deny`, and anything else is a 400.
use std::net::TcpStream;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::commands::{
    Refusal, RefusalKind, Reply, WebAnswer, WebCommand, sanitise_message,
};
use super::super::control_sock::wire::{self, Answer};
use super::server::{Request, Shared, authorised, find_session, json_error, respond, valid_short};

/// A control body is a few short fields; anything larger is refused before it is parsed.
const MAX_CONTROL_BODY: usize = 16 * 1024;

/// How long a request waits for the dashboard loop before it answers 202.
const REPLY_WAIT: Duration = Duration::from_secs(3);

/// The one place a refusal becomes an HTTP status.
pub(super) fn status_for(kind: RefusalKind) -> u16 {
    match kind {
        RefusalKind::NotFound => 404,
        RefusalKind::ReadOnly | RefusalKind::Policy => 403,
        RefusalKind::BadRequest => 400,
        RefusalKind::Conflict | RefusalKind::PaneCap => 409,
        RefusalKind::Unavailable => 503,
    }
}

pub(in crate::commands::ctx::dash) fn kind_name(kind: RefusalKind) -> &'static str {
    match kind {
        RefusalKind::NotFound => "not_found",
        RefusalKind::ReadOnly => "read_only",
        RefusalKind::BadRequest => "bad_request",
        RefusalKind::Conflict => "conflict",
        RefusalKind::PaneCap => "pane_cap",
        RefusalKind::Policy => "policy",
        RefusalKind::Unavailable => "unavailable",
    }
}

fn answer(stream: &mut TcpStream, status: u16, body: &Value) {
    let _ = respond(
        stream,
        status,
        "application/json",
        body.to_string().as_bytes(),
        &[],
    );
}

fn refuse(stream: &mut TcpStream, refusal: &Refusal) {
    let body = json!({ "error": kind_name(refusal.kind), "message": refusal.message });
    answer(stream, status_for(refusal.kind), &body);
}

fn bad(message: &str) -> Refusal {
    Refusal {
        kind: RefusalKind::BadRequest,
        message: message.to_string(),
    }
}

/// Which command a path names, before any body is read; `None` is not a control endpoint.
fn route(path: &str) -> Option<Route> {
    let rest = path.strip_prefix("/api/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["session", short, verb] if valid_short(short) => {
            let verb = match *verb {
                "send" => Verb::Send,
                "interrupt" => Verb::Interrupt,
                "stop" => Verb::Stop,
                "approve" => Verb::Approve,
                _ => return None,
            };
            Some(Route::Session((*short).to_string(), verb))
        }
        ["seats"] => Some(Route::NewSeat),
        ["seats", seat, "workers"] if valid_short(seat) => {
            Some(Route::NewWorker((*seat).to_string()))
        }
        ["intake", id] => id.parse().ok().map(Route::Intake),
        _ => None,
    }
}

enum Verb {
    Send,
    Interrupt,
    Stop,
    Approve,
}

enum Route {
    Session(String, Verb),
    NewSeat,
    NewWorker(String),
    Intake(u64),
}

fn text_field(body: &Value, name: &str) -> Option<String> {
    body.get(name)?.as_str().map(str::to_string)
}

fn optional_text(body: &Value, name: &str) -> Result<Option<String>, Refusal> {
    match body.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(bad(&format!("{name} must be text"))),
    }
}

fn required_text(body: &Value, name: &str) -> Result<String, Refusal> {
    text_field(body, name).ok_or_else(|| bad(&format!("{name} is required and must be text")))
}

fn index_field(value: &Value, name: &str) -> Result<Option<usize>, Refusal> {
    match value.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(number) => number
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| bad(&format!("{name} must be a small whole number"))),
    }
}

fn web_answer(body: &Value) -> Result<WebAnswer, Refusal> {
    let answer = body
        .get("answer")
        .ok_or_else(|| bad("answer is required"))?;
    let action = text_field(answer, "action").ok_or_else(|| bad("answer.action is required"))?;
    match action.as_str() {
        "cancel" => Ok(WebAnswer::Cancel),
        "skip" => Ok(WebAnswer::Skip),
        "text" => Ok(WebAnswer::Text(required_text(answer, "text")?)),
        "choose" => Ok(WebAnswer::Choice {
            index: index_field(answer, "index")?.ok_or_else(|| bad("answer.index is required"))?,
            model: index_field(answer, "model")?,
        }),
        _ => Err(bad("unknown answer action")),
    }
}

/// The command a route and body ask for; every field is checked here, before the loop sees it.
fn command(route: Route, body: &Value) -> Result<WebCommand, Refusal> {
    match route {
        Route::Session(short, Verb::Send) => Ok(WebCommand::Send {
            short,
            text: required_text(body, "text")?,
        }),
        Route::Session(short, Verb::Interrupt) => Ok(WebCommand::Interrupt { short }),
        Route::Session(short, Verb::Stop) => Ok(WebCommand::Stop { short }),
        Route::Session(short, Verb::Approve) => {
            let allow = match required_text(body, "decision")?.as_str() {
                "allow_once" => true,
                "deny" => false,
                _ => return Err(bad("decision must be allow_once or deny")),
            };
            let conn = body
                .get("conn")
                .and_then(Value::as_u64)
                .ok_or_else(|| bad("conn is required and must be a number"))?;
            Ok(WebCommand::Approve {
                conn,
                short,
                allow,
                digest: text_field(body, "digest").unwrap_or_default(),
            })
        }
        Route::NewSeat => Ok(WebCommand::NewSeat {
            repo: required_text(body, "repo")?,
            agent: optional_text(body, "agent")?,
            task: optional_text(body, "task")?,
        }),
        Route::NewWorker(seat) => Ok(WebCommand::NewWorker {
            seat,
            agent: optional_text(body, "agent")?,
            prompt: required_text(body, "prompt")?,
        }),
        Route::Intake(id) => Ok(WebCommand::IntakeAnswer {
            id,
            answer: web_answer(body)?,
        }),
    }
}

pub(super) fn is_json(request: &Request) -> bool {
    request.header("content-type").is_some_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
    })
}

/// Handles one `POST /api/...`. The Host and Origin checks have already passed.
pub(super) fn post(stream: &mut TcpStream, shared: &Shared, request: &Request) {
    let Some(route) = route(&request.path) else {
        let _ = respond(
            stream,
            405,
            "application/json",
            b"{}",
            &[("Allow", "GET, HEAD")],
        );
        return;
    };
    if !authorised(stream, shared, request, false) {
        return;
    }
    // Like every per-session read: only a session the overview lists can be controlled, so a
    // seat or repo with the web UI off is a 404 here too.
    let row = match &route {
        Route::Session(short, _) => match find_session(shared, short) {
            Ok(row) => Some(row),
            Err((status, message)) => return json_error(stream, status, message),
        },
        _ => None,
    };
    if !is_json(request) {
        return json_error(stream, 415, "send application/json");
    }
    if request.body.len() > MAX_CONTROL_BODY {
        return json_error(stream, 413, "body too large");
    }
    // An action with no fields may send no body at all.
    let body: Value = if request.body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&request.body) {
            Ok(body) => body,
            Err(_) => return json_error(stream, 400, "the body is not valid JSON"),
        }
    };
    let mut command = match command(route, &body) {
        Ok(command) => command,
        Err(refusal) => return refuse(stream, &refusal),
    };
    // A session another dashboard owns, whose owner granted this host class A: the owner types,
    // interrupts or answers it. A link that looked granted and fails is a 503, never mail.
    if let Some(owner) = row
        .as_ref()
        .and_then(|row| class_a_owner(shared, row, &command))
    {
        // The local path's own cleaning and cap, so an over-long message is its 400 here too.
        if let WebCommand::Send { text, .. } = &mut command {
            match sanitise_message(text) {
                Ok(clean) => *text = clean,
                Err(refusal) => return refuse(stream, &refusal),
            }
        }
        let Some(op) = wire::op(&command) else {
            return json_error(stream, 500, "not forwardable");
        };
        let answer = shared.links.forward(owner, &op).unwrap_or_else(|message| {
            Answer::Final(Err(Refusal {
                kind: RefusalKind::Unavailable,
                message,
            }))
        });
        return finish(stream, answer);
    }
    let outcome = match shared.control.submit(command) {
        Ok(outcome) => outcome,
        Err(refusal) => return refuse(stream, &refusal),
    };
    let answer = match outcome.recv_timeout(REPLY_WAIT) {
        Ok(outcome) => Answer::Final(outcome),
        // The command stays queued: it may still run, so the page must look again, not retry.
        Err(RecvTimeoutError::Timeout) => Answer::Pending,
        Err(RecvTimeoutError::Disconnected) => Answer::Final(Err(Refusal {
            kind: RefusalKind::Unavailable,
            message: "the dashboard stopped before answering".to_string(),
        })),
    };
    finish(stream, answer);
}

/// The owner pid to forward `command` to: the row is another dashboard's session (not one of this
/// host's own panes, not owned by this process) and that owner's feed is granted right now.
fn class_a_owner(shared: &Shared, row: &Value, command: &WebCommand) -> Option<u32> {
    let (WebCommand::Send { short, .. }
    | WebCommand::Interrupt { short }
    | WebCommand::Approve { short, .. }) = command
    else {
        return None;
    };
    let owner = u32::try_from(row.get("owner_pid")?.as_u64()?).ok()?;
    (!shared.bridge.is_own(short) && owner != shared.links.me() && shared.links.is_trusted(owner))
        .then_some(owner)
}

fn finish(stream: &mut TcpStream, result: Answer) {
    match result {
        Answer::Final(Ok(Reply::Done(message))) => answer(
            stream,
            200,
            &json!({ "status": "done", "message": message }),
        ),
        Answer::Final(Ok(Reply::Accepted(message))) => answer(
            stream,
            202,
            &json!({ "status": "accepted", "message": message }),
        ),
        Answer::Final(Err(refusal)) => refuse(stream, &refusal),
        Answer::Pending => answer(stream, 202, &json!({ "status": "pending" })),
    }
}

#[cfg(test)]
mod tests {
    use super::super::server::tests::{KEY, exchange, fixture};
    use super::*;

    fn post_to(port: u16, path: &str, origin: Option<&str>, key: bool, body: &str) -> String {
        let origin_line = origin.map_or_else(String::new, |o| format!("Origin: {o}\r\n"));
        let auth = if key {
            format!("Authorization: Bearer {KEY}\r\n")
        } else {
            String::new()
        };
        exchange(
            port,
            format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{origin_line}{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
    }

    fn ours(port: u16) -> String {
        format!("http://127.0.0.1:{port}")
    }

    fn status(response: &str) -> u16 {
        response
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    fn body_of(response: &str) -> Value {
        let text = response.split("\r\n\r\n").nth(1).unwrap_or_default();
        serde_json::from_str(text).unwrap_or(Value::Null)
    }

    const SEND: &str = "/api/session/abcd1234/send";

    /// Publishes an overview that lists the session `abcd1234`, as the dashboard loop would.
    fn listed(fx: &super::super::server::tests::Fixture) {
        fx.shared.bridge.set_overview(
            r#"{"seats":[{"panes":[{"short":"abcd1234"}]}],"foreign":[]}"#.to_string(),
        );
    }

    #[test]
    fn post_without_origin_is_refused() {
        let fx = fixture();
        for origin in [None, Some("null"), Some("https://evil.example")] {
            let response = post_to(fx.port, SEND, origin, true, r#"{"text":"hi"}"#);
            assert_eq!(status(&response), 403, "origin {origin:?}");
        }
        assert!(
            fx.control_rx.pending().is_none(),
            "a refused request queues nothing"
        );
    }

    #[test]
    fn post_without_the_key_is_unauthorised() {
        let fx = fixture();
        let origin = ours(fx.port);
        let response = post_to(fx.port, SEND, Some(&origin), false, r#"{"text":"hi"}"#);
        assert_eq!(status(&response), 401);
        assert!(fx.control_rx.pending().is_none());
        // A wrong key is no better, and the key never travels in the URL for a POST.
        let in_url = post_to(
            fx.port,
            &format!("{SEND}?k={KEY}"),
            Some(&origin),
            false,
            r#"{"text":"hi"}"#,
        );
        assert_eq!(status(&in_url), 401);
        assert!(fx.control_rx.pending().is_none());
    }

    #[test]
    fn refusal_kinds_map_to_http_statuses() {
        let expected = [
            (RefusalKind::NotFound, 404),
            (RefusalKind::ReadOnly, 403),
            (RefusalKind::BadRequest, 400),
            (RefusalKind::Conflict, 409),
            (RefusalKind::PaneCap, 409),
            (RefusalKind::Policy, 403),
            (RefusalKind::Unavailable, 503),
        ];
        for (kind, status) in expected {
            assert_eq!(status_for(kind), status, "{kind:?}");
        }
    }

    #[test]
    fn an_unknown_decision_value_is_a_bad_request() {
        let fx = fixture();
        listed(&fx);
        let origin = ours(fx.port);
        for decision in ["always", "allow_always", "allow", "ALLOW_ONCE", ""] {
            let body = format!(r#"{{"conn":1,"decision":"{decision}","digest":"x"}}"#);
            let response = post_to(
                fx.port,
                "/api/session/abcd1234/approve",
                Some(&origin),
                true,
                &body,
            );
            assert_eq!(status(&response), 400, "decision {decision:?}");
        }
        assert!(fx.control_rx.pending().is_none());
    }

    #[test]
    fn a_slow_command_answers_202() {
        let fx = fixture();
        listed(&fx);
        let origin = ours(fx.port);
        // Nobody drains the channel, so the wait runs out.
        let response = post_to(fx.port, SEND, Some(&origin), true, r#"{"text":"hi"}"#);
        assert_eq!(status(&response), 202);
        assert_eq!(body_of(&response)["status"], "pending");
        assert_eq!(
            fx.control_rx.pending(),
            Some(WebCommand::Send {
                short: "abcd1234".to_string(),
                text: "hi".to_string()
            }),
            "the command is still queued"
        );
    }

    #[test]
    fn a_command_is_answered_with_its_reply_and_refusals_keep_their_status() {
        let fx = fixture();
        listed(&fx);
        let origin = ours(fx.port);
        let port = fx.port;
        let cases = [
            (
                "/api/session/abcd1234/approve",
                r#"{"conn":5,"decision":"allow_once","digest":"abc"}"#,
                Ok(Reply::Done("allowed once".to_string())),
                200,
                Some(WebCommand::Approve {
                    conn: 5,
                    short: "abcd1234".to_string(),
                    allow: true,
                    digest: "abc".to_string(),
                }),
            ),
            (
                "/api/session/abcd1234/stop",
                "",
                Err(Refusal {
                    kind: RefusalKind::ReadOnly,
                    message: "read-only".to_string(),
                }),
                403,
                Some(WebCommand::Stop {
                    short: "abcd1234".to_string(),
                }),
            ),
            (
                "/api/seats",
                r#"{"repo":"/work/x","task":"fix it"}"#,
                Ok(Reply::Accepted("opening".to_string())),
                202,
                Some(WebCommand::NewSeat {
                    repo: "/work/x".to_string(),
                    agent: None,
                    task: Some("fix it".to_string()),
                }),
            ),
            (
                "/api/seats/orch0001/workers",
                r#"{"prompt":"do it"}"#,
                Err(Refusal {
                    kind: RefusalKind::PaneCap,
                    message: "full".to_string(),
                }),
                409,
                Some(WebCommand::NewWorker {
                    seat: "orch0001".to_string(),
                    agent: None,
                    prompt: "do it".to_string(),
                }),
            ),
            (
                "/api/intake/7",
                r#"{"answer":{"action":"choose","index":1,"model":0}}"#,
                Ok(Reply::Done("answered".to_string())),
                200,
                Some(WebCommand::IntakeAnswer {
                    id: 7,
                    answer: WebAnswer::Choice {
                        index: 1,
                        model: Some(0),
                    },
                }),
            ),
        ];
        for (path, body, outcome, want_status, want_command) in cases {
            let (path, body, origin) = (path.to_string(), body.to_string(), origin.clone());
            let client =
                std::thread::spawn(move || post_to(port, &path, Some(&origin), true, &body));
            let mut seen = None;
            for _ in 0..200 {
                let mut slot = Some(outcome.clone());
                if fx.control_rx.answer_next(|command| {
                    seen = Some(command.clone());
                    slot.take().unwrap_or_else(|| Err(bad("twice")))
                }) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let response = client.join().expect("client");
            assert_eq!(status(&response), want_status, "{response}");
            assert_eq!(seen, want_command);
        }
    }

    #[test]
    fn malformed_bodies_and_foreign_content_types_never_reach_the_loop() {
        let fx = fixture();
        listed(&fx);
        let origin = ours(fx.port);
        for body in ["{", "[]", r#"{"text":5}"#, r#"{}"#] {
            let response = post_to(fx.port, SEND, Some(&origin), true, body);
            assert_eq!(status(&response), 400, "{body}");
        }
        let big = format!(r#"{{"text":"{}"}}"#, "x".repeat(MAX_CONTROL_BODY));
        assert_eq!(
            status(&post_to(fx.port, SEND, Some(&origin), true, &big)),
            413
        );
        let form = exchange(
            fx.port,
            format!(
                "POST {SEND} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: {origin}\r\nAuthorization: Bearer {KEY}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nhi",
                p = fx.port
            )
            .as_bytes(),
        );
        assert_eq!(status(&form), 415);
        assert_eq!(
            status(&post_to(
                fx.port,
                "/api/overview",
                Some(&origin),
                true,
                "{}"
            )),
            405,
            "only the control endpoints take a POST"
        );
        assert!(fx.control_rx.pending().is_none());
    }

    #[test]
    fn a_control_post_for_a_session_outside_the_overview_is_404() {
        let fx = fixture();
        let origin = ours(fx.port);
        // Before the first overview there is nothing to match: 503, like the reads.
        let early = post_to(fx.port, SEND, Some(&origin), true, r#"{"text":"hi"}"#);
        assert_eq!(status(&early), 503);
        // A session the overview does not list (a web-off seat or repo is dropped from it) is 404
        // for every per-session verb, and nothing is queued.
        listed(&fx);
        for verb in ["send", "interrupt", "stop", "approve"] {
            let path = format!("/api/session/feedf00d/{verb}");
            let body = r#"{"text":"hi","conn":1,"decision":"deny"}"#;
            let response = post_to(fx.port, &path, Some(&origin), true, body);
            assert_eq!(status(&response), 404, "{verb}");
        }
        assert!(fx.control_rx.pending().is_none());
    }
}
