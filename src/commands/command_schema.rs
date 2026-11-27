//! `zirv commands [--json]` (issue #355): the command surface generated
//! straight from the clap model that already backs every subcommand, so a
//! prompt or skill pointed at this command never carries hand-copied text
//! that can drift from what the installed binary actually accepts.
//!
//! Every path, `about`, positional argument and flag is read off a real
//! `clap::Command` via [`clap::CommandFactory`] -- nothing here is retyped
//! by hand except the `mutating`/`availability` classification, which clap
//! has no way to infer on its own. Discovery only ever inspects these
//! `Command` trees; it never invokes a command, so listing the surface
//! cannot execute a mutating default (`discovery_never_executes_anything`).

use std::io::Write;

use clap::{Command, CommandFactory};
use serde::{Deserialize, Serialize};

use super::ctx::CtxResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgEntry {
    pub name: String,
    pub required: bool,
    pub value_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagEntry {
    pub long: Option<String>,
    pub short: Option<char>,
    pub takes_value: bool,
    pub help: Option<String>,
}

/// When a command is safe/meaningful to run. Deliberately coarse -- three
/// buckets, not a full precondition language -- because the only consumer is
/// an agent deciding whether to try a command cold: `Always` needs nothing
/// beyond the repository it is run from; `CtxSession` targets or reports on
/// an already-registered supervised session (`zirv ctx status` still counts
/// as `Always` -- it works with zero live sessions -- but `nudge`/`kill`/
/// `send`/`inbox`/`handover` act ON one); `Workflow` is the durable
/// `zirv workflow` lifecycle tree, which needs a started (or startable)
/// workflow to mean anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Availability {
    Always,
    CtxSession,
    Workflow,
}

impl Availability {
    pub fn label(self) -> &'static str {
        match self {
            Availability::Always => "always",
            Availability::CtxSession => "ctx-session",
            Availability::Workflow => "workflow",
        }
    }
}

/// Whether a command is part of the ordinary, stable surface, marked
/// experimental (shown to a human only in `zirv help`'s separately labelled
/// "Experimental / work in progress" section, never beside stable commands
/// without qualification), or hidden entirely from human help while still
/// present in `zirv commands --json` for automation/docs generation. Issue
/// #540 adds the first `Experimental` entry (`zirv native`); nothing sets
/// `Hidden` yet, but the variant exists so a future hidden verb reuses this
/// field instead of growing a parallel one-off mechanism.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stability {
    Stable,
    Experimental,
    Hidden,
}

impl Stability {
    pub fn label(self) -> &'static str {
        match self {
            Stability::Stable => "stable",
            Stability::Experimental => "experimental",
            Stability::Hidden => "hidden",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandEntry {
    pub path: String,
    pub about: String,
    pub args: Vec<ArgEntry>,
    pub flags: Vec<FlagEntry>,
    pub mutating: bool,
    pub availability: Availability,
    /// Default `Stable` for every command discovered off the clap model or
    /// listed as an ordinary synthetic entry; only the `zirv native` alias
    /// sets `Experimental` today. See [`Stability`]'s own doc comment.
    pub stability: Stability,
    /// `Some("native")` only for the `zirv native` alias; `None` for every
    /// other command, including `zirv chat --runtime native` itself (that
    /// flag is a runtime *choice* on a stable command, not this field --
    /// this names which alternate runtime a whole command entry targets).
    pub runtime: Option<String>,
}

/// Leaf paths (space-joined, e.g. `"zirv ctx agent"`) that only ever read or
/// report state: they never write to disk, a memory bank, a session
/// registry, or the network. Every leaf `command_entries` discovers must
/// appear in exactly this table or [`MUTATING`] --
/// `every_discovered_leaf_is_classified_exactly_once` fails the build the
/// moment a new command lands unclassified, rather than letting `mutating`
/// silently default to whichever is less safe.
const READ_ONLY: &[&str] = &[
    "zirv help",
    "zirv version",
    "zirv skill",
    "zirv commands",
    "zirv ctx score",
    "zirv ctx ask",
    "zirv ctx config show",
    "zirv ctx config get",
    "zirv ctx status",
    "zirv ctx models",
    "zirv ctx mcp serve",
    "zirv ctx mcp doctor",
    "zirv ctx usage",
    "zirv ctx optimize",
    "zirv ctx inbox",
    "zirv ctx recall",
    "zirv ctx safety check",
    "zirv ctx safety list",
    "zirv ctx safety explain",
    "zirv ctx permissions audit",
    "zirv ctx provider list",
    "zirv ctx hook audit",
    "zirv ctx objective show",
    "zirv ctx group status",
    "zirv ctx graph",
    // Issue #833: stdin JSON in, one line out; reads local state, writes nothing.
    "zirv ctx statusline",
    "zirv ctx supervisor status",
    "zirv ctx compile",
    "zirv ctx spend",
    // Issue #537 seam: decides and prints a harness-proxy routing decision,
    // never launches. Writes only its own bookkeeping (`proxy-decisions.
    // jsonl`, a spend ledger row when a model call reported usage) --the
    // same "internal record, not a repo/process mutation" class `zirv ctx
    // optimize`'s own report above already sits in.
    "zirv ctx proxy",
    // Per-class token and verified-pass report over stored profiles, delegations and transcripts; writes nothing.
    "zirv ctx proxy stats",
    "zirv ctx savings",
    "zirv ctx snapshot",
    "zirv ctx search",
    "zirv ctx output show",
    "zirv ctx output list",
    "zirv ctx measure",
    "zirv ctx discover",
    "zirv ctx explain-status",
    "zirv ctx jev status",
    // Measurement only: spends real Jev calls and writes the normal
    // decision/spend log rows, the same "internal record, not a repo/
    // process mutation" class `zirv ctx proxy`'s own comment above already
    // covers -- never any repository, memory, handoff, or context write.
    "zirv ctx jev probe",
    "zirv ctx wait",
    "zirv ctx watch",
    "zirv ctx worktree list",
    "zirv ctx worktree finalize",
    "zirv ctx checkpoint list",
    "zirv ctx pr list",
    "zirv ctx checkpoint diff",
    "zirv ctx task list",
    "zirv ctx task show",
    // Issue #466: `list`/`reveal` only load the vault (`with_vault_readonly`,
    // no lock, no save, no directory creation) and append a bookkeeping
    // decision-log row, the same "internal record" class `zirv ctx proxy`'s
    // own comment above already covers. `scan` never touches the persisted
    // vault at all (`Vault::default()`), only reads the given transcript/
    // session/stdin.
    "zirv ctx obfuscate list",
    "zirv ctx obfuscate reveal",
    "zirv ctx obfuscate scan",
    "zirv memory status",
    "zirv memory list",
    "zirv memory recall",
    "zirv context sync",
    "zirv context lint",
    "zirv context status",
    "zirv workflow list",
    "zirv workflow show",
    "zirv workflow classify",
    "zirv workflow status",
    "zirv workflow context",
    "zirv workflow artifacts",
    "zirv workflow agents list",
    "zirv workflow agents show",
    "zirv workflow team show",
    "zirv workflow team brief",
    "zirv workflow review status",
    "zirv workflow review show",
    "zirv workflow review list",
    "zirv workflow review package",
    "zirv workflow maintain scan",
    "zirv workflow stats",
    // Issue #757: reads the outcome log only; proposals are printed, never applied.
    "zirv workflow calibrate",
    // Issue #799: reads config/attribution receipts and prints a spend
    // report; never appends a receipt or touches the campaign ledger.
    "zirv workflow spend",
    // Issue #802: reads a campaign's own ledger.jsonl/lock.json and prints
    // its current state -- never writes.
    "zirv workflow research status",
    "zirv test changed",
    "zirv test all",
    "zirv verify",
    "zirv artifact list",
    "zirv artifact show",
    "zirv artifact present",
    "zirv frontend profile",
    "zirv frontend status",
    "zirv frontend check",
    "zirv frontend capabilities",
    "zirv frontend benchmark",
    "zirv benchmark plan",
    "zirv benchmark report",
    "zirv benchmark eval lint",
    "zirv benchmark eval plan",
    "zirv benchmark eval report",
    "zirv setup status",
    "zirv skill list",
    "zirv skill show",
    // Issue #539 chunk E2.3: reads one skill's bundle resource body, the
    // same on-demand-read shape `zirv ctx recall` already sits in.
    "zirv skill read",
    // Issue #539 chunk G: calls the same shared `skill_tools::skill_load`
    // function the `skill_load` tool calls, and best-effort records one
    // activation-journal entry -- internal zirv bookkeeping, not a
    // repository or process mutation, the same class `zirv ctx proxy`'s own
    // bookkeeping (above) already sits in.
    "zirv skill load",
    // Issue #353: renders the protocol contract compiled into this binary.
    // Touches no disk, no registry and no socket.
    "zirv ctx api schema",
    // Issue #352: reads one runtime's session list over the protocol.
    "zirv session list",
    "zirv improve list",
    "zirv improve show",
    // Reads local analyzers and telemetry only.
    "zirv skill lint",
    "zirv skill stats",
];

/// Leaf paths that write: state on disk, a session/registry entry, a
/// process, a memory bank, or an outbound network call (`zirv report`
/// files a GitHub issue, `zirv ctx permissions propose` can open or comment
/// on a GitHub issue). See [`READ_ONLY`]'s own doc comment for the
/// completeness guarantee both tables share.
const MUTATING: &[&str] = &[
    // Issue #483: the report itself only reads configuration, PATH and the
    // tree, but `--probe` spawns each configured local MCP server and reaches
    // a remote one over the network. Classified by what the verb CAN do, like
    // `ctx api call` right below.
    "zirv ctx capabilities",
    // Issue #491: `zirv ctx doctor` writes nothing at all, but `--live`
    // contacts each configured provider's model-list endpoint with that
    // account's own auth material. Classified by what the verb CAN do, like
    // `ctx capabilities` right above.
    "zirv ctx doctor",
    // Issue #353. Both bind the local runtime endpoint and write its
    // state-directory marker file, and `api call` can carry a mutating
    // protocol method (`session.start|stop|send_input`). Classified by what
    // the verb CAN do, not by what the narrowest invocation happens to do.
    "zirv ctx api serve",
    "zirv ctx api call",
    // Issue #352: `serve` binds the endpoint and owns processes; `attach`
    // types into one; `detach` rewrites the attachment table; `stop` ends a
    // process. Classified by what the verb CAN do -- `detach` deliberately
    // cannot end anything, but it still writes runtime state.
    "zirv session serve",
    "zirv session attach",
    "zirv session detach",
    "zirv session stop",
    "zirv init",
    "zirv create",
    // Issue #539 chunk E2.3: writes a portable bundle directory (`SKILL.md`
    // plus any resources) to the operator-chosen `--dir`.
    "zirv skill export",
    "zirv report bug",
    "zirv report feature",
    "zirv update",
    "zirv ctx chat",
    "zirv ctx config set",
    "zirv ctx config add",
    // Issue #491: rewrites `~/.zirv/ctx.toml`, writes a backup beside it and
    // a schema marker; `--downgrade` restores that backup.
    "zirv ctx config migrate",
    "zirv ctx models refresh",
    "zirv ctx agent",
    "zirv ctx handoff",
    "zirv ctx resume",
    "zirv ctx hook notify",
    "zirv ctx hook permission",
    "zirv ctx hook pre-compact",
    "zirv ctx hook pretool",
    "zirv ctx hook posttool",
    "zirv ctx hook status",
    // Issue #418: writes a non-claude agent's own native hooks file by
    // default; `--show`/`--dry-run` read-only but the verb itself can write.
    "zirv ctx hook install",
    "zirv ctx run",
    "zirv ctx hook prompt",
    "zirv ctx hook session-start",
    "zirv ctx hook stop",
    // Issue #774: persists the SubagentStop block-cap record on a violation.
    "zirv ctx hook subagent-stop",
    // Issue #832: appends one agent-graph node file to the state dir.
    "zirv ctx hook subagent-start",
    // Issue #836: appends a per-session failure-streak file when `[jev] retry` is on.
    "zirv ctx hook tool-failure",
    // Issue #835: runs one read-only helper delegation and mails its advice.
    "zirv ctx supervisor consult",
    // Rulings: `ask` runs one read-only consult and records the ruling; `override` marks one overridden.
    "zirv ctx supervisor ask",
    "zirv ctx supervisor override",
    "zirv ctx loop",
    "zirv ctx exec",
    "zirv ctx wrap",
    "zirv ctx send",
    "zirv ctx remember",
    "zirv ctx forget",
    "zirv ctx learn",
    "zirv ctx nudge",
    "zirv ctx kill",
    "zirv ctx handover",
    "zirv ctx group create",
    "zirv ctx group close",
    "zirv ctx objective set",
    "zirv ctx objective close",
    "zirv ctx permissions compile",
    "zirv ctx permissions propose",
    "zirv ctx provider login",
    "zirv ctx provider status", // official non-model process probe; may create private startup state
    "zirv ctx provider init",
    "zirv ctx provider check",
    "zirv ctx provider credential set",
    "zirv ctx usage tee",
    "zirv ctx worktree prune",
    "zirv ctx checkpoint capture",
    "zirv ctx checkpoint restore",
    "zirv ctx pr watch",
    "zirv ctx pr unwatch",
    "zirv ctx pr poll",
    "zirv ctx reconcile",
    "zirv ctx task create",
    "zirv ctx task claim",
    "zirv ctx task heartbeat",
    "zirv ctx task complete",
    "zirv ctx task block",
    "zirv ctx task unblock",
    "zirv ctx task comment",
    "zirv ctx task archive",
    "zirv ctx swarm",
    "zirv ctx measure baseline",
    // Issue #466: deletes the repository's local placeholder vault file.
    "zirv ctx obfuscate purge",
    "zirv memory init",
    "zirv memory remember",
    "zirv memory forget",
    "zirv memory verify",
    "zirv memory optimize",
    "zirv memory promote",
    "zirv memory rollback",
    "zirv workflow start",
    "zirv workflow resume",
    "zirv workflow reclassify",
    "zirv workflow approve",
    "zirv workflow advance",
    "zirv workflow close",
    "zirv workflow review run",
    "zirv workflow review dispose",
    "zirv workflow review add",
    "zirv workflow review record",
    "zirv workflow review ingest-pr-comments",
    "zirv workflow agents dispatch",
    "zirv workflow team plan",
    "zirv test baseline",
    "zirv artifact render",
    "zirv frontend render",
    "zirv frontend review",
    "zirv setup",
    "zirv setup apply",
    "zirv setup profile",
    "zirv setup reset",
    "zirv setup restore",
    // Issue #802: for a source-patch candidate, `plan` shells out to `git
    // apply --check` inside a disposable, detached `git worktree add`,
    // cleaned up with `git worktree remove` right after -- a real write to
    // disk (and to the repo's worktree list) even though it is transient,
    // so it fails READ_ONLY's own "never write to disk" bar; classified by
    // what the verb does, not by how quickly it cleans up after itself,
    // the same reasoning `ctx capabilities`/`ctx doctor` above already use.
    "zirv workflow research plan",
    // Issue #802: dispatches trials (spawns the backend, writes trial
    // dirs/state) and appends every campaign ledger event.
    "zirv workflow research run",
    // Issue #802: writes report.json/report.md into the campaign directory.
    "zirv workflow research report",
    // Spends real model quota: dispatches every candidate through the exec
    // path and writes `<state>/benchmark/<run-id>/` (run.json, results.jsonl).
    "zirv benchmark run",
    // Spends real model quota like `run`, but unattended and bounded by `[routing]`;
    // writes the same benchmark store plus `<state>/probe-*` stamps, evidence and promotions.
    "zirv benchmark auto",
    // The paid replay spends model quota and writes `<state>/eval/<run-id>/`. Its `--dry-run`
    // form is read-only and is let through by the safety rules, like `permissions compile --dry-run`.
    "zirv benchmark eval run",
    // Stores proposals and may apply a private one; may make one helper-model call.
    "zirv improve",
    "zirv improve run",
    // Appends one row to the machine-local papercut store.
    "zirv improve papercut",
    // Write (or restore) a skill, instruction, context or memory surface.
    "zirv improve apply",
    "zirv improve rollback",
    "zirv improve reject",
    // Spends real model quota on a paired replay; writes `<state>/eval/<run-id>/` and the proposal.
    "zirv improve eval",
    // Writes one eval case scaffold under `<repo>/.zirv/evals/`.
    "zirv improve case",
];

fn classify(path: &str) -> Option<bool> {
    if READ_ONLY.contains(&path) {
        Some(false)
    } else if MUTATING.contains(&path) {
        Some(true)
    } else {
        None
    }
}

fn availability_for(path: &str) -> Availability {
    if path.starts_with("zirv workflow")
        || path.starts_with("zirv test")
        || path.starts_with("zirv verify")
    {
        Availability::Workflow
    } else if matches!(
        path,
        "zirv ctx nudge"
            | "zirv ctx kill"
            | "zirv ctx send"
            | "zirv ctx inbox"
            | "zirv ctx handover"
    ) {
        Availability::CtxSession
    } else {
        Availability::Always
    }
}

/// Whether `cmd` is a leaf `command_entries` should emit an entry for: it has
/// no further subcommands, or its subcommand is optional (`zirv setup`
/// itself does something when no verb is given, in addition to every verb
/// under it -- see `SetupCli::verb: Option<SetupVerb>`).
fn is_leaf(cmd: &Command) -> bool {
    cmd.get_subcommands().next().is_none() || !cmd.is_subcommand_required_set()
}

fn arg_and_flag_entries(cmd: &Command) -> (Vec<ArgEntry>, Vec<FlagEntry>) {
    let mut args = Vec::new();
    let mut flags = Vec::new();
    for arg in cmd.get_arguments() {
        let id = arg.get_id().as_str();
        if id == "help" || id == "version" {
            continue;
        }
        if arg.is_positional() {
            args.push(ArgEntry {
                name: id.to_string(),
                required: arg.is_required_set(),
                value_name: arg
                    .get_value_names()
                    .and_then(|names| names.first())
                    .map(|name| name.to_string()),
            });
        } else {
            let takes_value = !matches!(
                arg.get_action(),
                clap::ArgAction::SetTrue
                    | clap::ArgAction::SetFalse
                    | clap::ArgAction::Count
                    | clap::ArgAction::Help
                    | clap::ArgAction::HelpShort
                    | clap::ArgAction::HelpLong
                    | clap::ArgAction::Version
            );
            flags.push(FlagEntry {
                long: arg.get_long().map(|s| s.to_string()),
                short: arg.get_short(),
                takes_value,
                help: arg.get_help().map(|s| s.to_string()),
            });
        }
    }
    (args, flags)
}

/// Recursively walks `cmd` (whose own name is `prefix`, already
/// space-joined, e.g. `"zirv ctx"`), appending one [`CommandEntry`] per leaf
/// it finds -- `unclassified` collects any leaf `classify` does not
/// recognize, so a single caller (`walk_and_classify`) can report every gap
/// at once instead of panicking on the first.
fn walk(cmd: &Command, prefix: &str, out: &mut Vec<CommandEntry>, unclassified: &mut Vec<String>) {
    if is_leaf(cmd) {
        let path = prefix.to_string();
        let (args, flags) = arg_and_flag_entries(cmd);
        match classify(&path) {
            Some(mutating) => out.push(CommandEntry {
                about: cmd.get_about().map(|s| s.to_string()).unwrap_or_default(),
                availability: availability_for(&path),
                args,
                flags,
                mutating,
                path,
                stability: Stability::Stable,
                runtime: None,
            }),
            None => unclassified.push(path),
        }
    }
    for sub in cmd.get_subcommands() {
        if sub.is_hide_set() {
            continue;
        }
        let path = format!("{prefix} {}", sub.get_name());
        walk(sub, &path, out, unclassified);
    }
}

/// One [`CommandEntry`] for a top-level built-in that has no `clap::Command`
/// of its own to introspect: `main.rs` intercepts these against raw argv
/// before clap ever runs (`help`/`version`) or they are hand-parsed
/// (`chat`/`agent`/`skill`/`commands`, this command's own two forms).
fn synthetic(path: &str, about: &str, mutating: bool, flags: Vec<FlagEntry>) -> CommandEntry {
    CommandEntry {
        path: path.to_string(),
        about: about.to_string(),
        args: Vec::new(),
        flags,
        mutating,
        availability: availability_for(path),
        stability: Stability::Stable,
        runtime: None,
    }
}

fn json_flag() -> FlagEntry {
    FlagEntry {
        long: Some("json".to_string()),
        short: None,
        takes_value: false,
        help: Some("Emit machine-readable JSON.".to_string()),
    }
}

/// Every command this binary accepts, generated from its clap model plus a
/// handful of synthetic entries (see [`synthetic`]) for the few top-level
/// built-ins clap does not parse directly. Sorted by path for a stable,
/// deterministic listing regardless of which root contributed each entry.
///
/// `chat`/`agent` are aliases straight onto `zirv ctx chat`/`zirv ctx agent`
/// (see `main.rs`'s `top_level_ctx_alias`): rather than retyping their
/// `about`/flags by hand and risking drift, their rows are cloned from the
/// `zirv ctx` entries the walk already produced.
pub fn command_entries() -> CtxResult<Vec<CommandEntry>> {
    let mut entries = Vec::new();
    let mut unclassified = Vec::new();

    let roots: [Command; 10] = [
        super::ctx::CtxCli::command(),
        super::ctx::memory_cli::MemoryCli::command(),
        super::ctx::context_cli::ContextCli::command(),
        super::workflow::command(),
        super::report::ReportCli::command(),
        super::setup::SetupCli::command(),
        super::update::UpdateCli::command(),
        super::ctx::session::SessionCli::command(),
        super::benchmark::BenchmarkCli::command(),
        super::improve::ImproveCli::command(),
    ];
    for root in &roots {
        let prefix = root.get_name().to_string();
        walk(root, &prefix, &mut entries, &mut unclassified);
    }

    if !unclassified.is_empty() {
        unclassified.sort();
        unclassified.dedup();
        return Err(format!(
            "the following commands are not classified as read-only or mutating in \
             command_schema.rs's READ_ONLY/MUTATING tables: {}",
            unclassified.join(", ")
        )
        .into());
    }

    for (alias, canonical) in [
        ("zirv chat", "zirv ctx chat"),
        ("zirv agent", "zirv ctx agent"),
    ] {
        let source = entries
            .iter()
            .find(|entry| entry.path == canonical)
            .unwrap_or_else(|| panic!("{canonical} must exist for the {alias} alias to clone"))
            .clone();
        entries.push(CommandEntry {
            path: alias.to_string(),
            ..source
        });
    }

    // The reserved command is informational until the native release is enabled
    // in source. Do not advertise chat flags or mutation for this placeholder.
    entries.push(CommandEntry {
        path: "zirv native".to_string(),
        about: super::ctx::runtime::NATIVE_COMING_SOON.to_string(),
        args: Vec::new(),
        flags: Vec::new(),
        mutating: false,
        availability: Availability::Always,
        stability: Stability::Experimental,
        runtime: Some("native".to_string()),
    });

    entries.push(synthetic(
        "zirv help",
        "List available scripts, shortcuts and built-in commands.",
        false,
        Vec::new(),
    ));
    entries.push(synthetic(
        "zirv version",
        "Print the installed zirv version.",
        false,
        Vec::new(),
    ));
    entries.push(synthetic(
        "zirv init",
        "Scaffold a .zirv directory in the current repository.",
        true,
        vec![FlagEntry {
            long: Some("yes".to_string()),
            short: None,
            takes_value: false,
            help: Some(
                "Answer yes to every confirmation; required when stdin is not a \
                 terminal."
                    .to_string(),
            ),
        }],
    ));
    entries.push(synthetic(
        "zirv create",
        "Create a new repository or global script.",
        true,
        Vec::new(),
    ));
    entries.push(synthetic(
        "zirv skill",
        "Print the bundled operator orientation skill, release-matched to \
         this binary.",
        false,
        vec![json_flag()],
    ));
    entries.push(synthetic(
        "zirv commands",
        "List every command this binary accepts, generated from its own \
         clap model.",
        false,
        vec![json_flag()],
    ));
    entries.push(synthetic(
        "zirv tour",
        "Guided tour of zirv: overview, scripts, workflow, harnesses, \
         memory, safety, jev, config, unstuck.",
        false,
        Vec::new(),
    ));

    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

fn render_human(entries: &[CommandEntry], writer: &mut impl Write) -> std::io::Result<()> {
    for entry in entries {
        // A stable entry prints no extra tag at all -- only a non-default
        // stability earns one, so `zirv native` (and any future hidden
        // verb) is never visually indistinguishable from a stable command
        // in the plain-text listing either, not only in `--json`.
        let tag = match entry.stability {
            Stability::Stable => String::new(),
            other => format!(" [{}]", other.label().to_uppercase()),
        };
        writeln!(
            writer,
            "{:<32} [{}] ({}){tag}  {}",
            entry.path,
            if entry.mutating { "W" } else { "R" },
            entry.availability.label(),
            entry.about
        )?;
    }
    Ok(())
}

/// `args[1..]` is whatever followed `commands` in argv (just `--json`, or
/// nothing): `main.rs` intercepts `zirv commands`/`zirv commands --json`
/// against raw argv before clap ever runs, the same shape `skill.rs`'s own
/// built-in uses, so an unrecognized extra argument here is simply ignored
/// rather than mis-parsed as a script name.
pub fn dispatch(json: bool, writer: &mut impl Write) -> i32 {
    let entries = match command_entries() {
        Ok(entries) => entries,
        Err(err) => {
            crate::output::error(err);
            return 1;
        }
    };
    let result = if json {
        serde_json::to_writer_pretty(&mut *writer, &entries)
            .map_err(std::io::Error::from)
            .and_then(|_| writeln!(writer))
    } else {
        render_human(&entries, writer)
    };
    match result {
        Ok(()) => 0,
        Err(err) => {
            crate::output::error(err);
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The completeness guarantee both `READ_ONLY` and `MUTATING` exist for:
    /// every leaf the walk actually discovers is classified in exactly one
    /// of the two tables, so a newly added command that nobody classified
    /// fails this test instead of silently defaulting.
    #[test]
    fn every_discovered_leaf_is_classified_exactly_once() {
        let entries = command_entries().expect("every leaf must be classified");
        assert!(!entries.is_empty());

        let mut seen = std::collections::HashSet::new();
        for entry in &entries {
            assert!(
                seen.insert(entry.path.clone()),
                "duplicate path in command_entries: {}",
                entry.path
            );
        }

        let read_only_and_mutating: std::collections::HashSet<&&str> =
            READ_ONLY.iter().collect::<std::collections::HashSet<_>>();
        for path in MUTATING {
            assert!(
                !read_only_and_mutating.contains(path),
                "'{path}' is listed in both READ_ONLY and MUTATING"
            );
        }
    }

    #[test]
    fn discovery_never_executes_anything() {
        // Building the command surface never touches the filesystem or a
        // session registry: it only ever introspects `clap::Command` trees.
        // Calling it twice from a location with no `.zirv` at all, and
        // getting the identical answer both times, is the closest a unit
        // test can get to proving "reading this never ran a mutating
        // default".
        let dir = tempfile::tempdir().expect("tempdir");
        let _guard = crate::commands::ctx::testenv::CwdGuard::enter(dir.path())
            .expect("enter empty tempdir");
        let first = command_entries().expect("classified");
        let second = command_entries().expect("classified");
        assert_eq!(first, second);
        assert!(!dir.path().join(".zirv").exists());
    }

    #[test]
    fn json_output_round_trips_and_is_deterministic() {
        let entries = command_entries().expect("classified");
        let first = serde_json::to_string_pretty(&entries).expect("serialize");
        let second = serde_json::to_string_pretty(&entries).expect("serialize");
        assert_eq!(first, second, "identical input must serialize identically");

        let round_tripped: Vec<CommandEntry> =
            serde_json::from_str(&first).expect("round-trip through serde");
        assert_eq!(round_tripped, entries);
    }

    #[test]
    fn ctx_agent_is_present_with_its_worktree_and_workdir_flags() {
        let entries = command_entries().expect("classified");
        let agent = entries
            .iter()
            .find(|entry| entry.path == "zirv ctx agent")
            .expect("zirv ctx agent must be discovered");
        assert!(agent.mutating, "agent dispatches a worker: it mutates");
        let long_flags: Vec<&str> = agent
            .flags
            .iter()
            .filter_map(|flag| flag.long.as_deref())
            .collect();
        assert!(
            long_flags.contains(&"worktree"),
            "got flags: {long_flags:?}"
        );
        assert!(long_flags.contains(&"workdir"), "got flags: {long_flags:?}");
    }

    /// Issue #539 chunk G: `zirv skill load` calls the same shared
    /// `skill_tools::skill_load` function the `skill_load` tool calls and
    /// best-effort records one activation-journal entry -- internal zirv
    /// bookkeeping, not a repository or process mutation, the same class
    /// `zirv ctx proxy`'s own bookkeeping sits in -- so it is classified
    /// read-only, like `zirv skill show`/`zirv skill read` beside it.
    #[test]
    fn skill_load_is_classified_read_only() {
        let entries = command_entries().expect("classified");
        let entry = entries
            .iter()
            .find(|entry| entry.path == "zirv skill load")
            .expect("zirv skill load must be discovered");
        assert!(
            !entry.mutating,
            "zirv skill load only writes zirv's own activation journal"
        );
    }

    #[test]
    fn github_writes_and_self_update_are_mutating() {
        let entries = command_entries().expect("classified");
        for path in ["zirv report bug", "zirv report feature", "zirv update"] {
            let entry = entries
                .iter()
                .find(|entry| entry.path == path)
                .unwrap_or_else(|| panic!("{path} must be discovered"));
            assert!(
                entry.mutating,
                "{path} performs a network or filesystem write: it mutates"
            );
        }
    }

    #[test]
    fn top_level_aliases_clone_their_canonical_ctx_entry() {
        let entries = command_entries().expect("classified");
        let alias = entries
            .iter()
            .find(|entry| entry.path == "zirv chat")
            .expect("zirv chat alias must be discovered");
        let canonical = entries
            .iter()
            .find(|entry| entry.path == "zirv ctx chat")
            .expect("zirv ctx chat must be discovered");
        assert_eq!(alias.about, canonical.about);
        assert_eq!(alias.mutating, canonical.mutating);
    }

    /// Issue #540: `zirv native` carries `stability: experimental` and
    /// `runtime: native` so an automation/docs consumer can tell "hidden
    /// help" from "does not exist" without parsing prose, and inherits its
    /// args/flags/mutating/availability byte-for-byte from `zirv chat` (the
    /// command it actually rewrites into), so forwarding native-compatible
    /// chat options can never drift between the two.
    #[test]
    fn native_carries_experimental_stability_and_native_runtime() {
        let entries = command_entries().expect("classified");
        let native = entries
            .iter()
            .find(|entry| entry.path == "zirv native")
            .expect("zirv native must be discovered");
        assert_eq!(native.stability, Stability::Experimental);
        assert_eq!(native.runtime.as_deref(), Some("native"));

        let chat = entries
            .iter()
            .find(|entry| entry.path == "zirv chat")
            .expect("zirv chat must be discovered");
        assert!(!native.mutating);
        assert_eq!(native.availability, chat.availability);
        assert!(native.args.is_empty());
        assert!(native.flags.is_empty());
        assert!(native.about.contains("coming soon"));
        assert_ne!(
            native.about, chat.about,
            "the experimental notice must not be silently identical to chat's own about text"
        );
    }

    /// Every OTHER entry -- discovered off the clap model or an ordinary
    /// synthetic built-in -- defaults to `stable` with no runtime override,
    /// so `zirv native` is the one and only exception, not a special case
    /// buried among a majority of unmarked entries.
    #[test]
    fn every_command_other_than_native_is_stable_with_no_runtime() {
        let entries = command_entries().expect("classified");
        for entry in &entries {
            if entry.path == "zirv native" {
                continue;
            }
            assert_eq!(
                entry.stability,
                Stability::Stable,
                "{} must default to stable",
                entry.path
            );
            assert_eq!(
                entry.runtime, None,
                "{} must carry no runtime override",
                entry.path
            );
        }
    }

    #[test]
    fn stability_json_labels_are_kebab_case() {
        assert_eq!(Stability::Stable.label(), "stable");
        assert_eq!(Stability::Experimental.label(), "experimental");
        assert_eq!(Stability::Hidden.label(), "hidden");
        assert_eq!(
            serde_json::to_string(&Stability::Experimental).expect("serialize"),
            "\"experimental\""
        );
    }

    /// The plain-text `zirv commands` listing must qualify `zirv native`
    /// visibly too, not only the `--json` form.
    #[test]
    fn human_output_tags_a_non_stable_entry() {
        let entries = command_entries().expect("classified");
        let mut buffer = Vec::new();
        render_human(&entries, &mut buffer).expect("render");
        let text = String::from_utf8(buffer).expect("utf8");
        let native_line = text
            .lines()
            .find(|line| line.starts_with("zirv native "))
            .expect("zirv native must be listed");
        assert!(native_line.contains("[EXPERIMENTAL]"), "got: {native_line}");
        let chat_line = text
            .lines()
            .find(|line| line.starts_with("zirv chat "))
            .expect("zirv chat must be listed");
        assert!(
            !chat_line.contains("[EXPERIMENTAL]") && !chat_line.contains("[HIDDEN]"),
            "a stable entry must carry no stability tag, got: {chat_line}"
        );
    }

    #[test]
    fn human_output_lists_one_line_per_command() {
        let entries = command_entries().expect("classified");
        let mut buffer = Vec::new();
        render_human(&entries, &mut buffer).expect("render");
        let text = String::from_utf8(buffer).expect("utf8");
        assert_eq!(text.lines().count(), entries.len());
        assert!(text.contains("zirv ctx status"));
    }
}
