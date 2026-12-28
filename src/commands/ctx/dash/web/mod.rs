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

/// The recorded host `(pid, port)`, only while that pid is alive. Display-only, never authority.
pub(super) fn live_endpoint(state: &StateDir) -> Option<(u32, u16)> {
    let text = std::fs::read_to_string(endpoint_path(state)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let pid = u32::try_from(value.get("pid")?.as_u64()?).ok()?;
    let port = u16::try_from(value.get("port")?.as_u64()?).ok()?;
    super::super::sessions::is_alive(pid).then_some((pid, port))
}

/// The `web:` line of `zirv ctx status`: where the UI listens and which dashboard hosts it. Never
/// the key: that exists only in the hosting dashboard's memory and header.
pub fn status_line(state: &StateDir) -> Option<String> {
    let (pid, port) = live_endpoint(state)?;
    Some(format!(
        "http://127.0.0.1:{port} (hosted by dashboard pid {pid}; the access key is shown in that dashboard's header)"
    ))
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
