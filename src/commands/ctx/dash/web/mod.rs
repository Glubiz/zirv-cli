//! The dashboard's local web UI: a loopback HTTP server hosted by the dashboard while it has a
//! live pane, serving a view of every session on the machine, live screens for this dashboard's
//! own panes, and control of its own sessions. Other dashboards that grant it add control and a
//! read-only live screen of their panes (see `forward`). See `README.md` ("Web UI") for the trust
//! boundaries.
//!
//! Release builds use `panic = "abort"`, so nothing in here may panic: no `unwrap`, `expect` or
//! slice indexing outside tests.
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

pub(super) mod auth;
pub(in crate::commands::ctx) mod bridge;
pub(super) mod control;
pub(super) mod forward;
pub(super) mod glue;
pub(in crate::commands::ctx) mod host;
pub(in crate::commands::ctx) mod screen;
pub(super) mod server;
pub(super) mod transcript;
pub(super) mod view;

use super::StateDir;

/// The display-only record of the running host: `{pid, port}`, never the key and never authority.
pub(super) fn endpoint_path(state: &StateDir) -> std::path::PathBuf {
    state.root().join("web").join("endpoint.json")
}

/// A successor record keeps wraps off the port for this long.
const SUCCESSOR_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// The host record, only while its pid is alive. Display-only, never authority.
fn record(state: &StateDir) -> Option<(u32, serde_json::Value)> {
    let text = std::fs::read_to_string(endpoint_path(state)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let pid = u32::try_from(value.get("pid")?.as_u64()?).ok()?;
    super::super::sessions::is_alive(pid).then_some((pid, value))
}

fn is_successor(value: &serde_json::Value) -> bool {
    value.get("successor").and_then(serde_json::Value::as_bool) == Some(true)
}

/// The recorded host `(pid, port)`, only while that pid is alive. Display-only, never authority.
pub(super) fn live_endpoint(state: &StateDir) -> Option<(u32, u16)> {
    let (pid, value) = record(state).filter(|(_, value)| !is_successor(value))?;
    let port = u16::try_from(value.get("port")?.as_u64()?).ok()?;
    Some((pid, port))
}

/// The short id of the wrap session recorded as host; `None` for a dashboard.
pub(super) fn wrap_host_short(state: &StateDir) -> Option<String> {
    let (_, value) = record(state).filter(|(_, value)| !is_successor(value))?;
    if value.get("kind")?.as_str()? != "wrap" {
        return None;
    }
    // A file anyone may write: only a plain id ever reaches a terminal.
    let short = value.get("short")?.as_str()?;
    server::valid_short(short).then(|| short.to_string())
}

/// Whether another process just left the port to its successor dashboard.
pub(super) fn successor_pending(state: &StateDir) -> bool {
    let fresh = std::fs::metadata(endpoint_path(state))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < SUCCESSOR_GRACE);
    fresh
        && record(state)
            .is_some_and(|(pid, value)| pid != std::process::id() && is_successor(&value))
}

/// The `web:` line of `zirv ctx status`: where the UI listens and who hosts it. Never the key:
/// that exists only in the host's memory and on its own terminal.
pub fn status_line(state: &StateDir) -> Option<String> {
    let (pid, port) = live_endpoint(state)?;
    Some(match wrap_host_short(state) {
        Some(short) => format!(
            "http://127.0.0.1:{port} (hosted by zirv session {short}, pid {pid}; the access key is shown in that session's status bar when it starts hosting and is idle)"
        ),
        None => format!(
            "http://127.0.0.1:{port} (hosted by dashboard pid {pid}; the access key is shown in that dashboard's header)"
        ),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_page_handles_every_screen_stream_event() {
        let js = include_str!("assets/app.js");
        for name in ["screen", "ended", "stopped", "unavailable"] {
            let listener = format!("screenSource.addEventListener(\"{name}\"");
            assert!(js.contains(&listener), "no listener for {name}");
        }
        assert!(
            js.contains("screenSource.onerror"),
            "a refused open is shown"
        );
    }

    #[test]
    fn a_reopened_live_screen_closes_the_old_source() {
        let js = include_str!("assets/app.js");
        let open = js
            .split("function showScreen()")
            .nth(1)
            .and_then(|body| body.split("new EventSource(").next())
            .unwrap_or_default();
        assert!(open.contains("screenSource.close()"), "{open}");
        let keep = "if (screenSource && screenSource.short === short && screenSource.readyState !== EventSource.CLOSED) { return; }";
        let kept = open.find(keep);
        assert!(
            kept.is_some() && kept < open.find("screenSource.close()"),
            "a stream already open for this session is not reopened: {open}"
        );
        assert!(
            js.contains("src.short = short;"),
            "the source names its session"
        );
        let guards = js.matches("src !== screenSource").count();
        assert_eq!(guards, 5, "every handler of an old source stays quiet");
    }

    #[test]
    fn assets_use_no_inner_html_or_inline_script() {
        let js = include_str!("assets/app.js");
        for banned in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "eval(",
            "new Function",
            "setAttribute(\"on",
            "setAttribute(\"style",
            "document.cookie",
            "localStorage",
        ] {
            assert!(!js.contains(banned), "app.js uses {banned}");
        }
        let html = include_str!("assets/index.html");
        for script in html.split("<script").skip(1) {
            let tag = script.split('>').next().unwrap_or_default();
            assert!(
                tag.contains("src=\"/app.js\""),
                "inline script: <script{tag}>"
            );
        }
        let lower = html.to_ascii_lowercase();
        assert!(
            !lower.contains(" style="),
            "inline style attribute in index.html"
        );
        for handler in [
            " onclick",
            " onload",
            " onerror",
            " onsubmit",
            "javascript:",
        ] {
            assert!(!lower.contains(handler), "index.html has {handler}");
        }
        let css = include_str!("assets/app.css");
        assert!(
            !css.contains("@import") && !css.contains("url("),
            "app.css loads nothing external"
        );
        assert!(
            js.contains("sessionStorage") && js.contains("Authorization"),
            "the key is kept in sessionStorage and sent as a header"
        );
        assert!(
            !js.contains("history.") && !js.contains("location.hash = "),
            "the key never enters the URL bar"
        );
    }
}
