//! `zirv skill lint`: pass/fail checks over a skill bundle.
//!
//! The rules ([`lint_bundle`] and everything it calls) are pure: they read
//! only the in-memory [`LintInput`], never the filesystem, clock or
//! environment, so a caller can lint candidate SKILL.md text before it is
//! written. The registry adapter ([`lint_input_for`]) and the CLI ([`run`])
//! own the I/O.
//!
//! Fail-level rules are objective and hold on every built-in skill (a test
//! enforces it); warn-level rules are heuristics and never change the exit
//! code.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use clap::Args;
use regex::Regex;
use serde::{Deserialize, Serialize};

use super::skill::{
    MAX_BUNDLE_DESCRIPTION_CHARS, MAX_INSTRUCTION_BUDGET, RESOURCE_DIRS, RegisteredSkill,
    SkillRegistry, render_skill_md, split_frontmatter,
};
use crate::commands::ctx::CtxResult;
use crate::commands::ctx::context_lint::{DUPLICATE_JACCARD_THRESHOLD, jaccard, normalize};

/// SKL002's line cap on a SKILL.md body.
pub const MAX_BODY_LINES: usize = 500;
/// Stop listing a bundle directory after this many files; a skill bundle is small by contract.
const MAX_LISTED_BUNDLE_FILES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LintSeverity {
    Fail,
    Warn,
}

impl LintSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fail => "fail",
            Self::Warn => "warn",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LintFinding {
    /// Stable rule id, `SKL000`..`SKL009` (`SKL005b` included).
    pub rule: &'static str,
    pub severity: LintSeverity,
    pub message: String,
}

/// Another skill's identity and description, for SKL008's near-duplicate check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintPeer {
    pub id: String,
    pub description: String,
}

/// One bundle's content, held in memory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LintInput {
    /// The full SKILL.md text: YAML frontmatter plus markdown body.
    pub skill_md: String,
    /// Bundle-relative paths (forward slashes) of every file in this bundle.
    pub files: Vec<String>,
    /// Bundle-relative resource paths of the skills this one depends on;
    /// `skill_load` returns those alongside its own, so the body may cite them.
    pub inherited_files: Vec<String>,
    /// Every other skill visible in the same registry.
    pub peers: Vec<LintPeer>,
}

/// The frontmatter fields the rules read. Lenient on purpose: a candidate that
/// `parse_skill_md` would refuse (an over-long description, say) must still
/// reach the rule that names the problem.
#[derive(Debug, Default, Deserialize)]
struct LintFrontmatter {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    metadata: BTreeMap<String, String>,
}

fn finding(rule: &'static str, severity: LintSeverity, message: String) -> LintFinding {
    LintFinding {
        rule,
        severity,
        message,
    }
}

/// Lint one bundle. Findings come back in rule order; an unparsable document
/// yields a single `SKL000` and nothing else.
pub fn lint_bundle(input: &LintInput) -> Vec<LintFinding> {
    let (frontmatter_text, body) = match split_frontmatter(&input.skill_md, "SKILL.md") {
        Ok(parts) => parts,
        Err(error) => return vec![finding("SKL000", LintSeverity::Fail, error.to_string())],
    };
    let frontmatter: LintFrontmatter = match serde_yaml_ng::from_str(&frontmatter_text) {
        Ok(frontmatter) => frontmatter,
        Err(error) => {
            return vec![finding(
                "SKL000",
                LintSeverity::Fail,
                format!("SKILL.md frontmatter does not parse: {error}"),
            )];
        }
    };
    let id = frontmatter
        .metadata
        .get("x-zirv-id")
        .or(frontmatter.name.as_ref())
        .cloned()
        .unwrap_or_default();
    let description = frontmatter.description.unwrap_or_default();
    let declared_budget = frontmatter
        .metadata
        .get("x-zirv-context-budget-bytes")
        .and_then(|value| value.parse::<usize>().ok());

    let mut findings = Vec::new();
    findings.extend(description_length(&description));
    findings.extend(body_size(&body, declared_budget));
    findings.extend(ordered_steps(&body));
    findings.extend(concrete_check(&body));
    findings.extend(recovery_guidance(&body));
    findings.extend(retry_only_recovery(&body));
    findings.extend(bundled_mcp_config(&input.files));
    findings.extend(missing_bundle_files(&id, &body, input));
    findings.extend(near_duplicate_descriptions(&id, &description, &input.peers));
    findings.extend(not_for_boundary(&description));
    findings
}

/// SKL001: the description is what a host lists and an agent selects on.
fn description_length(description: &str) -> Option<LintFinding> {
    if description.trim().is_empty() {
        return Some(finding(
            "SKL001",
            LintSeverity::Fail,
            "description is empty".to_string(),
        ));
    }
    let chars = description.chars().count();
    (chars > MAX_BUNDLE_DESCRIPTION_CHARS).then(|| {
        finding(
            "SKL001",
            LintSeverity::Fail,
            format!(
                "description is {chars} chars, over the {MAX_BUNDLE_DESCRIPTION_CHARS} char limit"
            ),
        )
    })
}

/// SKL002: the body must fit the line cap and its own declared context budget.
fn body_size(body: &str, declared_budget: Option<usize>) -> Vec<LintFinding> {
    let mut findings = Vec::new();
    let lines = body.lines().count();
    if lines > MAX_BODY_LINES {
        findings.push(finding(
            "SKL002",
            LintSeverity::Fail,
            format!("body is {lines} lines, over the {MAX_BODY_LINES} line limit"),
        ));
    }
    let budget = declared_budget
        .unwrap_or(MAX_INSTRUCTION_BUDGET)
        .min(MAX_INSTRUCTION_BUDGET);
    if body.len() > budget {
        findings.push(finding(
            "SKL002",
            LintSeverity::Fail,
            format!(
                "body is {} bytes, over its {budget} byte context budget",
                body.len()
            ),
        ));
    }
    findings
}

static ORDERED_STEP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*\d+[.)]\s+\S").expect("ordered step pattern"));

/// SKL003: a procedure reads as numbered steps.
fn ordered_steps(body: &str) -> Option<LintFinding> {
    (!ORDERED_STEP_RE.is_match(body)).then(|| {
        finding(
            "SKL003",
            LintSeverity::Warn,
            "no numbered or ordered steps".to_string(),
        )
    })
}

static CODE_SPAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`[^`\n]+`").expect("code span pattern"));

/// SKL004: a concrete check is a command or identifier the agent can run or look for.
fn concrete_check(body: &str) -> Option<LintFinding> {
    (!body.contains("```") && !CODE_SPAN_RE.is_match(body)).then(|| {
        finding(
            "SKL004",
            LintSeverity::Warn,
            "no concrete check (no code span or fenced command)".to_string(),
        )
    })
}

const RECOVERY_MARKERS: &[&str] = &[
    "fail",
    "error",
    "cannot",
    "can't",
    "missing",
    "unavailable",
    "fallback",
    "fall back",
    "recover",
    "otherwise",
    "if not",
    "instead",
    "refuse",
    "blocked",
    "stop",
    "wrong",
    "unknown",
];

/// SKL005: the body says nothing about what to do when a step does not work.
fn recovery_guidance(body: &str) -> Option<LintFinding> {
    let lowered = body.to_lowercase();
    (!RECOVERY_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker)))
    .then(|| {
        finding(
            "SKL005",
            LintSeverity::Warn,
            "no failure or recovery guidance".to_string(),
        )
    })
}

static RETRY_ONLY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:if|when|on|upon|after)\b[^.;:!?]{0,80}?",
        r"\b(?:fail\w*|error\w*|time[sd]? out|timeout\w*|crash\w*)\b[^.;!?]{0,40}?",
        r"\b(?:try(?: it)? again|retry(?: it)?|re-?run(?: it)?)\s*(?:[.;!]|$)",
    ))
    .expect("retry-only pattern")
});

const NEGATIONS: &[&str] = &[" not ", " never ", "n't ", " no ", " without "];

/// SKL005b: "if it fails, try again" is a recovery instruction with no
/// content. Only a clause that ENDS at the retry verb counts: "retry once with
/// `--verbose`" or "never retry an unchanged failure" says something more.
fn retry_only_recovery(body: &str) -> Option<LintFinding> {
    prose_units(body).into_iter().find_map(|unit| {
        let lowered = unit.to_lowercase();
        let matched = RETRY_ONLY_RE.find(&lowered)?;
        let clause = format!(" {} ", matched.as_str());
        if NEGATIONS.iter().any(|negation| clause.contains(negation)) {
            return None;
        }
        Some(finding(
            "SKL005b",
            LintSeverity::Fail,
            format!(
                "error recovery is only a retry: \"{}\"",
                matched.as_str().trim()
            ),
        ))
    })
}

/// The body as whitespace-collapsed units: one per paragraph, list item or
/// heading, so a wrapped sentence is whole and a list item ends where it ends.
fn prose_units(body: &str) -> Vec<String> {
    let mut units: Vec<String> = Vec::new();
    let mut open = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            open = false;
            continue;
        }
        let starts_item = trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with('#')
            || ORDERED_STEP_RE.is_match(trimmed);
        match units.last_mut() {
            Some(unit) if open && !starts_item => {
                unit.push(' ');
                unit.push_str(trimmed);
            }
            _ => units.push(trimmed.to_string()),
        }
        open = true;
    }
    units
}

/// SKL006: a bundle must not ship MCP server configuration; a skill is prose
/// and read-only resources, never a way to register tools.
fn bundled_mcp_config(files: &[String]) -> Option<LintFinding> {
    let path = files
        .iter()
        .find(|path| path.rsplit('/').next() == Some(".mcp.json"))?;
    Some(finding(
        "SKL006",
        LintSeverity::Fail,
        format!("bundle contains '{path}'"),
    ))
}

static BUNDLE_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    let dirs: Vec<&str> = RESOURCE_DIRS.iter().map(|(dir, _)| *dir).collect();
    Regex::new(&format!(r"(?:{})/[A-Za-z0-9._/-]+", dirs.join("|"))).expect("bundle path pattern")
});

static SKILL_READ_OWNER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"skill read ([a-z0-9][a-z0-9._-]*) $").expect("skill read owner pattern")
});

/// SKL007: the body cites a bundle file (`references/x.md`, `scripts/y.sh`,
/// `assets/z.png`) that is not in the bundle or its dependencies.
///
/// Deliberately narrow, because it fails the lint: only a path that starts at
/// a resource directory and names a file with an extension counts. A longer
/// path that merely contains the directory name (`<repo>/motion/assets/audio/`),
/// a placeholder (`references/<file>`) and a path read from ANOTHER skill
/// (`zirv skill read frontend-craft references/typography.md`) are skipped.
fn missing_bundle_files(id: &str, body: &str, input: &LintInput) -> Vec<LintFinding> {
    let text = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut missing = BTreeSet::new();
    for found in BUNDLE_PATH_RE.find_iter(&text) {
        let before = &text[..found.start()];
        let inside_longer_path = before
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || "/_-.<>{}$~".contains(c));
        if inside_longer_path {
            continue;
        }
        if text[found.end()..].starts_with(['<', '{', '*']) {
            continue;
        }
        let path = found.as_str().trim_end_matches('.');
        let names_a_file = path
            .rsplit('/')
            .next()
            .is_some_and(|name| name.contains('.'));
        if !names_a_file {
            continue;
        }
        let other_skill = SKILL_READ_OWNER_RE
            .captures(before)
            .is_some_and(|captures| &captures[1] != id);
        if other_skill {
            continue;
        }
        let known = input
            .files
            .iter()
            .chain(&input.inherited_files)
            .any(|file| file == path);
        if !known {
            missing.insert(path.to_string());
        }
    }
    missing
        .into_iter()
        .map(|path| {
            finding(
                "SKL007",
                LintSeverity::Fail,
                format!("body cites '{path}', which is not in the bundle"),
            )
        })
        .collect()
}

/// SKL008: two skills an agent cannot tell apart from their descriptions.
fn near_duplicate_descriptions(
    id: &str,
    description: &str,
    peers: &[LintPeer],
) -> Vec<LintFinding> {
    let own = normalize(description);
    let own_tokens: BTreeSet<&str> = own.split_whitespace().collect();
    peers
        .iter()
        .filter(|peer| peer.id != id)
        .filter_map(|peer| {
            let other = normalize(&peer.description);
            let similarity = jaccard(&own_tokens, &other.split_whitespace().collect());
            (similarity >= DUPLICATE_JACCARD_THRESHOLD).then(|| {
                finding(
                    "SKL008",
                    LintSeverity::Warn,
                    format!(
                        "description is a near-duplicate of '{}' (token overlap {similarity:.2})",
                        peer.id
                    ),
                )
            })
        })
        .collect()
}

/// SKL009: the description names what the skill is NOT for, so a neighbour wins the close call.
fn not_for_boundary(description: &str) -> Option<LintFinding> {
    (!description.to_lowercase().contains("not for")).then(|| {
        finding(
            "SKL009",
            LintSeverity::Warn,
            "description has no \"Not for\" boundary".to_string(),
        )
    })
}

/// Every file under `root`, bundle-relative with forward slashes. Symlinks are
/// never followed: a repository bundle is untrusted and may link anywhere.
pub fn list_bundle_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&relative)) else {
            continue;
        };
        for entry in entries.flatten() {
            if files.len() >= MAX_LISTED_BUNDLE_FILES {
                return files;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let child = relative.join(entry.file_name());
            if file_type.is_dir() {
                pending.push(child);
            } else if file_type.is_file() {
                files.push(child.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    files.sort();
    files
}

/// The lint input for a registered skill: its manifest rendered as SKILL.md,
/// its bundle's files, its dependencies' resources and every other skill's
/// description. Replace `skill_md` to lint a candidate edit of the same skill.
pub fn lint_input_for(registry: &SkillRegistry, skill: &RegisteredSkill) -> CtxResult<LintInput> {
    let id = &skill.manifest.id;
    let files = match &skill.bundle_root {
        Some(root) => list_bundle_files(root),
        None => skill
            .resources
            .iter()
            .map(|resource| resource.path.clone())
            .collect(),
    };
    let inherited_files = registry
        .resolve_stack(id)?
        .into_iter()
        .filter(|dependency| &dependency.manifest.id != id)
        .flat_map(|dependency| dependency.resources.iter())
        .map(|resource| resource.path.clone())
        .collect();
    let peers = registry
        .list()
        .filter(|peer| &peer.manifest.id != id)
        .map(|peer| LintPeer {
            id: peer.manifest.id.clone(),
            description: peer.manifest.description.clone(),
        })
        .collect();
    Ok(LintInput {
        skill_md: render_skill_md(&skill.manifest)?,
        files,
        inherited_files,
        peers,
    })
}

#[derive(Debug, Args)]
pub struct SkillLintArgs {
    /// Lint only this skill; every skill in the resolved registry otherwise.
    pub id: Option<String>,
    /// Emit machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    /// Ignore operator-global and repository-provided skills.
    #[arg(long)]
    pub built_in_only: bool,
    /// Repository root; defaults to the current directory.
    #[arg(long)]
    pub repo: Option<PathBuf>,
}

#[derive(Serialize)]
struct SkillLintRow {
    id: String,
    source: String,
    findings: Vec<LintFinding>,
}

#[derive(Serialize)]
struct SkillLintReport {
    skills: Vec<SkillLintRow>,
    fail: usize,
    warn: usize,
}

/// `zirv skill lint [<id>] [--json]`: exits 1 only when a fail-level finding exists.
pub fn run(args: &SkillLintArgs, writer: &mut impl Write) -> CtxResult<i32> {
    let registry = super::skill::registry(args.repo.as_deref(), args.built_in_only)?;
    super::skill::report_warnings(&registry);
    let targets: Vec<&RegisteredSkill> = match &args.id {
        Some(id) => vec![registry.get(super::skill_tools::strip_host_prefix(id))?],
        None => registry.list().collect(),
    };
    let mut skills = Vec::new();
    for skill in targets {
        skills.push(SkillLintRow {
            id: skill.manifest.id.clone(),
            source: skill.source.to_string(),
            findings: lint_bundle(&lint_input_for(&registry, skill)?),
        });
    }
    let count = |severity: LintSeverity| {
        skills
            .iter()
            .flat_map(|row| &row.findings)
            .filter(|finding| finding.severity == severity)
            .count()
    };
    let report = SkillLintReport {
        fail: count(LintSeverity::Fail),
        warn: count(LintSeverity::Warn),
        skills,
    };
    let exit = i32::from(report.fail > 0);
    if args.json {
        serde_json::to_writer_pretty(&mut *writer, &report)?;
        writeln!(writer)?;
        return Ok(exit);
    }
    writeln!(writer, "ID\tSEVERITY\tRULE\tMESSAGE")?;
    for row in &report.skills {
        for finding in &row.findings {
            writeln!(
                writer,
                "{}\t{}\t{}\t{}",
                row.id,
                finding.severity.as_str(),
                finding.rule,
                finding.message
            )?;
        }
    }
    writeln!(
        writer,
        "{} skills linted: {} fail, {} warn",
        report.skills.len(),
        report.fail,
        report.warn
    )?;
    Ok(exit)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_DESCRIPTION: &str = "Diagnose a failing deploy from its logs. Use when a release \
        is stuck. Not for a failing unit test -- that is `systematic-debugging`.";

    const GOOD_BODY: &str = "## Method\n\n1. Run `deployctl status` and read the last event.\n\
        2. If the rollout failed, roll back with `deployctl undo` and report the event id.\n";

    fn document(description: &str, body: &str) -> String {
        format!(
            "---\nname: fixture\ndescription: {}\nmetadata:\n  x-zirv-schema-version: \"1\"\n  \
             x-zirv-id: fixture\n  x-zirv-context-budget-bytes: \"4000\"\n---\n\n{body}",
            serde_json::to_string(description).expect("yaml-safe description")
        )
    }

    fn input(description: &str, body: &str) -> LintInput {
        LintInput {
            skill_md: document(description, body),
            ..LintInput::default()
        }
    }

    fn rules(findings: &[LintFinding]) -> Vec<&'static str> {
        findings.iter().map(|finding| finding.rule).collect()
    }

    fn severity_of(findings: &[LintFinding], rule: &str) -> Option<LintSeverity> {
        findings
            .iter()
            .find(|finding| finding.rule == rule)
            .map(|finding| finding.severity)
    }

    #[test]
    fn a_well_formed_bundle_has_no_findings() {
        assert_eq!(lint_bundle(&input(GOOD_DESCRIPTION, GOOD_BODY)), Vec::new());
    }

    #[test]
    fn skl000_fails_a_document_without_parsable_frontmatter() {
        for text in ["no frontmatter at all", "---\nname: [unclosed\n---\nbody"] {
            let findings = lint_bundle(&LintInput {
                skill_md: text.to_string(),
                ..LintInput::default()
            });
            assert_eq!(rules(&findings), ["SKL000"], "{text}");
            assert_eq!(findings[0].severity, LintSeverity::Fail);
        }
    }

    #[test]
    fn skl001_fails_an_empty_or_over_long_description() {
        let empty = lint_bundle(&input("", GOOD_BODY));
        assert_eq!(severity_of(&empty, "SKL001"), Some(LintSeverity::Fail));

        let long = format!("{} Not for anything else.", "word ".repeat(300));
        let over = lint_bundle(&input(&long, GOOD_BODY));
        assert_eq!(severity_of(&over, "SKL001"), Some(LintSeverity::Fail));

        let at_limit = format!("Not for x. {}", "a".repeat(1013));
        assert_eq!(at_limit.chars().count(), MAX_BUNDLE_DESCRIPTION_CHARS);
        let passing = lint_bundle(&input(&at_limit, GOOD_BODY));
        assert_eq!(severity_of(&passing, "SKL001"), None);
    }

    #[test]
    fn skl002_fails_a_body_over_the_line_cap_or_its_budget() {
        let many_lines = format!("{GOOD_BODY}{}", "x\n".repeat(MAX_BODY_LINES));
        let findings = lint_bundle(&input(GOOD_DESCRIPTION, &many_lines));
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule == "SKL002" && finding.message.contains("lines")),
            "{findings:?}"
        );

        let over_budget = format!("{GOOD_BODY}{}", "x".repeat(4000));
        let findings = lint_bundle(&input(GOOD_DESCRIPTION, &over_budget));
        assert!(
            findings
                .iter()
                .any(|finding| finding.rule == "SKL002" && finding.message.contains("bytes")),
            "{findings:?}"
        );

        let passing = lint_bundle(&input(GOOD_DESCRIPTION, GOOD_BODY));
        assert_eq!(severity_of(&passing, "SKL002"), None);
    }

    #[test]
    fn skl003_warns_when_there_are_no_ordered_steps() {
        let prose = "Run `deployctl status`. If it failed, roll back with `deployctl undo`.";
        let findings = lint_bundle(&input(GOOD_DESCRIPTION, prose));
        assert_eq!(severity_of(&findings, "SKL003"), Some(LintSeverity::Warn));
        let passing = lint_bundle(&input(GOOD_DESCRIPTION, GOOD_BODY));
        assert_eq!(severity_of(&passing, "SKL003"), None);
    }

    #[test]
    fn skl004_warns_when_there_is_no_code_span_or_fenced_command() {
        let vague = "1. Look at the deploy.\n2. If it failed, roll it back.\n";
        let findings = lint_bundle(&input(GOOD_DESCRIPTION, vague));
        assert_eq!(severity_of(&findings, "SKL004"), Some(LintSeverity::Warn));

        let fenced = "1. Look at the deploy.\n2. If it failed:\n\n```\ndeployctl undo\n```\n";
        let passing = lint_bundle(&input(GOOD_DESCRIPTION, fenced));
        assert_eq!(severity_of(&passing, "SKL004"), None);
    }

    #[test]
    fn skl005_warns_when_nothing_covers_failure_or_recovery() {
        let happy_path = "1. Run `deployctl status`.\n2. Report the last event id.\n";
        let findings = lint_bundle(&input(GOOD_DESCRIPTION, happy_path));
        assert_eq!(severity_of(&findings, "SKL005"), Some(LintSeverity::Warn));
        let passing = lint_bundle(&input(GOOD_DESCRIPTION, GOOD_BODY));
        assert_eq!(severity_of(&passing, "SKL005"), None);
    }

    #[test]
    fn skl005b_fails_recovery_that_is_only_a_retry() {
        for body in [
            "1. Run `deployctl push`.\n2. If the push fails, try again.\n",
            "1. Run `deployctl push`.\n2. On error, just\n   retry\n3. Report.\n",
            "- When it times out, re-run it.\n- Use `deployctl status`.\n",
        ] {
            let findings = lint_bundle(&input(GOOD_DESCRIPTION, body));
            assert_eq!(
                severity_of(&findings, "SKL005b"),
                Some(LintSeverity::Fail),
                "{body}"
            );
        }
        for body in [
            "1. If the push fails, retry once with `--verbose` and read the error.\n",
            "1. If the render fails, fix the floor; never retry with other flags.\n",
            "1. If it fails, do not retry.\n",
            "1. Treat a re-run as evidence collection, not a fix for a failing `test`.\n",
        ] {
            let findings = lint_bundle(&input(GOOD_DESCRIPTION, body));
            assert_eq!(severity_of(&findings, "SKL005b"), None, "{body}");
        }
    }

    #[test]
    fn skl006_fails_a_bundle_that_ships_mcp_config() {
        for path in [".mcp.json", "assets/.mcp.json"] {
            let mut bundle = input(GOOD_DESCRIPTION, GOOD_BODY);
            bundle.files = vec!["SKILL.md".to_string(), path.to_string()];
            let findings = lint_bundle(&bundle);
            assert_eq!(
                severity_of(&findings, "SKL006"),
                Some(LintSeverity::Fail),
                "{path}"
            );
        }
        let mut passing = input(GOOD_DESCRIPTION, GOOD_BODY);
        passing.files = vec!["SKILL.md".to_string(), "assets/mcp.json".to_string()];
        assert_eq!(severity_of(&lint_bundle(&passing), "SKL006"), None);
    }

    #[test]
    fn skl007_fails_a_cited_bundle_file_that_does_not_exist() {
        let body = format!(
            "{GOOD_BODY}3. Read `references/checklist.md`, then\n   `zirv skill read fixture \
             references/gone.md`.\n"
        );
        let mut bundle = input(GOOD_DESCRIPTION, &body);
        bundle.files = vec!["references/checklist.md".to_string()];
        let findings = lint_bundle(&bundle);
        let missing: Vec<&str> = findings
            .iter()
            .filter(|finding| finding.rule == "SKL007")
            .map(|finding| finding.message.as_str())
            .collect();
        assert_eq!(missing.len(), 1, "{findings:?}");
        assert!(missing[0].contains("references/gone.md"));
        assert_eq!(severity_of(&findings, "SKL007"), Some(LintSeverity::Fail));

        bundle.files.push("references/gone.md".to_string());
        assert_eq!(severity_of(&lint_bundle(&bundle), "SKL007"), None);
    }

    #[test]
    fn skl007_skips_other_skills_placeholders_dependencies_and_longer_paths() {
        let body = format!(
            "{GOOD_BODY}3. Fonts: `zirv skill read frontend-craft references/typography.md`.\n\
             4. Read with `zirv skill read fixture references/<file>`.\n\
             5. Audio only from `<repo>/motion/assets/audio/track.mp3`.\n\
             6. Judge with references/critique.md.\n"
        );
        let mut bundle = input(GOOD_DESCRIPTION, &body);
        bundle.inherited_files = vec!["references/critique.md".to_string()];
        assert_eq!(severity_of(&lint_bundle(&bundle), "SKL007"), None);
    }

    #[test]
    fn skl008_warns_on_a_near_duplicate_description() {
        let mut bundle = input(GOOD_DESCRIPTION, GOOD_BODY);
        bundle.peers = vec![
            LintPeer {
                id: "fixture".to_string(),
                description: GOOD_DESCRIPTION.to_string(),
            },
            LintPeer {
                id: "twin".to_string(),
                description: GOOD_DESCRIPTION.replace("stuck", "blocked"),
            },
            LintPeer {
                id: "unrelated".to_string(),
                description: "Write a postmortem after an incident is over.".to_string(),
            },
        ];
        let findings = lint_bundle(&bundle);
        let duplicates: Vec<&LintFinding> = findings
            .iter()
            .filter(|finding| finding.rule == "SKL008")
            .collect();
        assert_eq!(duplicates.len(), 1, "{findings:?}");
        assert!(duplicates[0].message.contains("'twin'"));
        assert_eq!(duplicates[0].severity, LintSeverity::Warn);

        bundle.peers.remove(1);
        assert_eq!(severity_of(&lint_bundle(&bundle), "SKL008"), None);
    }

    #[test]
    fn skl009_warns_when_the_description_has_no_not_for_boundary() {
        let findings = lint_bundle(&input("Diagnose a failing deploy.", GOOD_BODY));
        assert_eq!(severity_of(&findings, "SKL009"), Some(LintSeverity::Warn));
        let passing = lint_bundle(&input(GOOD_DESCRIPTION, GOOD_BODY));
        assert_eq!(severity_of(&passing, "SKL009"), None);
    }

    #[test]
    fn every_built_in_skill_passes_the_fail_level_rules() {
        let repo = tempfile::tempdir().expect("tempdir");
        let registry = SkillRegistry::load(repo.path(), None, false, false).expect("registry");
        let mut failures = Vec::new();
        let mut linted = 0;
        for skill in registry.list() {
            linted += 1;
            let bundle = lint_input_for(&registry, skill).expect("lint input");
            for finding in lint_bundle(&bundle) {
                if finding.severity == LintSeverity::Fail {
                    failures.push(format!(
                        "{} {}: {}",
                        skill.manifest.id, finding.rule, finding.message
                    ));
                }
            }
        }
        assert!(linted > 30, "only {linted} built-ins linted");
        assert_eq!(failures, Vec::<String>::new());
    }

    #[test]
    fn lint_input_for_lists_a_repository_bundles_own_files() {
        let repo = tempfile::tempdir().expect("tempdir");
        let bundle = repo.path().join(".zirv/skills/fixture");
        std::fs::create_dir_all(bundle.join("references")).expect("mkdir");
        std::fs::write(
            bundle.join("SKILL.md"),
            document(GOOD_DESCRIPTION, GOOD_BODY),
        )
        .expect("skill");
        std::fs::write(bundle.join("references/checklist.md"), "check").expect("resource");
        std::fs::write(bundle.join(".mcp.json"), "{}").expect("mcp config");
        let registry = SkillRegistry::load(repo.path(), None, true, true).expect("registry");
        let skill = registry.get("fixture").expect("fixture skill");

        let input = lint_input_for(&registry, skill).expect("lint input");
        assert_eq!(
            input.files,
            [".mcp.json", "SKILL.md", "references/checklist.md"]
        );
        assert!(input.peers.iter().all(|peer| peer.id != "fixture"));
        assert_eq!(
            severity_of(&lint_bundle(&input), "SKL006"),
            Some(LintSeverity::Fail)
        );
    }

    #[test]
    fn run_exits_one_only_on_a_fail_level_finding() {
        let repo = tempfile::tempdir().expect("tempdir");
        let args = |id: Option<&str>| SkillLintArgs {
            id: id.map(str::to_string),
            json: true,
            built_in_only: true,
            repo: Some(repo.path().to_path_buf()),
        };
        let mut out = Vec::new();
        assert_eq!(run(&args(None), &mut out).expect("lint all"), 0);
        let report: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(report["fail"], 0);
        assert!(report["skills"].as_array().expect("skills").len() > 30);

        let mut out = Vec::new();
        assert_eq!(
            run(&args(Some("zirv:incident-investigation")), &mut out).expect("lint one"),
            0
        );
        let report: serde_json::Value = serde_json::from_slice(&out).expect("json");
        assert_eq!(report["skills"].as_array().expect("skills").len(), 1);
    }

    #[test]
    fn run_exits_one_when_a_repository_skill_fails() {
        let home = tempfile::tempdir().expect("home");
        let _home = crate::commands::ctx::testenv::HomeGuard::set(home.path());
        let repo = tempfile::tempdir().expect("repo");
        let bundle = repo.path().join(".zirv/skills/fixture");
        std::fs::create_dir_all(&bundle).expect("mkdir");
        let body = format!("{GOOD_BODY}3. If `deployctl undo` fails, try again.\n");
        std::fs::write(bundle.join("SKILL.md"), document(GOOD_DESCRIPTION, &body)).expect("skill");

        let mut out = Vec::new();
        let exit = run(
            &SkillLintArgs {
                id: Some("fixture".to_string()),
                json: false,
                built_in_only: false,
                repo: Some(repo.path().to_path_buf()),
            },
            &mut out,
        )
        .expect("lint");
        let text = String::from_utf8(out).expect("utf8");
        assert_eq!(exit, 1, "{text}");
        assert!(text.contains("fixture\tfail\tSKL005b\t"), "{text}");
        assert!(text.contains("1 skills linted: 1 fail, 0 warn"), "{text}");
    }
}
