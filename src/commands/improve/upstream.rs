//! Upstream reports: an applied built-in skill override is filed as a `zirv report feature`
//! issue when `improve.upstream_reports` is on. The issue carries the skill id, the diff and
//! aggregate evidence only; papercut text, transcript text, session ids and local paths never
//! reach it.

use super::store::{EvidenceKind, LedgerKind, Proposal, Store, TargetKind};
use super::{ImproveCtx, diff};
use crate::commands::report::{self, IssueRequest, ReportResult};
use std::path::Path;

/// A stats summary line is kept only when it is plain numbers and labels.
fn is_plain_stat(text: &str) -> bool {
    !text.is_empty()
        && text.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | ',' | ':' | '=' | '%' | '_' | '-')
        })
}

fn is_lint_rule(reference: &str) -> bool {
    reference
        .strip_prefix("SKL")
        .is_some_and(|rest| rest.len() >= 3 && rest.chars().take(3).all(|c| c.is_ascii_digit()))
        && reference.len() <= 7
        && reference.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Local identifiers a diff must not carry out of the machine, lowercased: the repo path
/// (also canonicalized) and name, home, and the username.
fn local_identifiers(ctx: &ImproveCtx) -> Vec<String> {
    let mut paths = vec![ctx.repo.to_path_buf()];
    paths.extend(ctx.home.map(Path::to_path_buf));
    paths.extend(
        paths
            .iter()
            .filter_map(|p| p.canonicalize().ok())
            .collect::<Vec<_>>(),
    );
    let mut found: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    let last = |path: &Path| {
        path.file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
    };
    found.extend(last(ctx.repo).filter(|name| name.len() >= 4));
    found.extend(ctx.home.and_then(last).filter(|name| name.len() >= 3));
    found.retain(|identifier| identifier.len() > 1);
    found
        .iter_mut()
        .for_each(|identifier| identifier.make_ascii_lowercase());
    found.sort();
    found.dedup();
    found
}

fn request(ctx: &ImproveCtx, proposal: &Proposal, baseline: &str) -> Result<IssueRequest, String> {
    let skill = proposal
        .target
        .skill_id
        .as_deref()
        .ok_or("the proposal names no skill")?;
    let rendered = diff::render(baseline, &proposal.after.content);
    let lowered = rendered.to_ascii_lowercase();
    if let Some(leak) = local_identifiers(ctx)
        .iter()
        .find(|identifier| lowered.contains(identifier.as_str()))
    {
        return Err(format!(
            "the diff mentions a local identifier ({} bytes); withheld",
            leak.len()
        ));
    }
    let papercuts = proposal
        .evidence
        .iter()
        .filter(|e| e.kind == EvidenceKind::Papercut)
        .count();
    let mut rules: Vec<&str> = proposal
        .evidence
        .iter()
        .filter(|e| e.kind == EvidenceKind::Finding && is_lint_rule(&e.reference))
        .map(|e| e.reference.as_str())
        .collect();
    rules.sort_unstable();
    rules.dedup();
    let stats: Vec<String> = proposal
        .evidence
        .iter()
        .filter(|e| e.kind == EvidenceKind::Stat && is_plain_stat(&e.summary))
        .map(|e| format!("- {}", e.summary))
        .collect();
    let rule_line = if rules.is_empty() {
        "none".to_string()
    } else {
        rules.join(", ")
    };
    let stats = if stats.is_empty() {
        "- none".to_string()
    } else {
        stats.join("\n")
    };
    Ok(IssueRequest {
        title: format!("Skill improvement: {skill}"),
        body: format!(
            "A local `zirv improve` override of the built-in skill `{skill}` was applied.\n\n\
             Aggregate evidence:\n- papercuts: {papercuts}\n- lint rules: {rule_line}\n{stats}\n\n\
             Diff against the built-in:\n\n```diff\n{rendered}```\n"
        ),
        labels: vec!["enhancement".to_string()],
    })
}

/// Files the upstream issue for an applied built-in override, if the operator turned reports
/// on. The caller holds the store lock and has already saved the applied proposal. A failure is
/// recorded in the ledger and never fails the apply.
fn report_applied(
    ctx: &ImproveCtx,
    store: &Store,
    proposal: &mut Proposal,
    baseline: Option<&str>,
    reporter: &dyn Fn(&IssueRequest) -> ReportResult<String>,
) {
    if !ctx.cfg.improve.upstream_reports
        || proposal.target.kind != TargetKind::BuiltinSkill
        || proposal.upstream_issue.is_some()
    {
        return;
    }
    let outcome = request(ctx, proposal, baseline.unwrap_or_default())
        .and_then(|request| reporter(&request).map_err(|error| error.to_string()));
    let detail = match outcome {
        Ok(url) => {
            proposal.upstream_issue = Some(url.trim().to_string());
            let _ = store.save_proposal(proposal);
            url.trim().to_string()
        }
        Err(error) => format!("failed: {}", super::clean(&error, 256)),
    };
    let _ = store.append_ledger(ctx.now, &proposal.id, LedgerKind::UpstreamReported, &detail);
}

/// Used by `apply_locked`: reports through `zirv report feature`'s own credential and masking
/// path.
pub fn report_applied_for_real(
    ctx: &ImproveCtx,
    store: &Store,
    proposal: &mut Proposal,
    baseline: Option<&str>,
) {
    let env = |key: &str| std::env::var(key).ok();
    report_applied(ctx, store, proposal, baseline, &|request| {
        report::file_issue(
            request.clone(),
            ctx.home,
            &env,
            &report::gh_auth_token,
            &report::create_issue,
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::ctx::config::CtxConfig;
    use crate::commands::ctx::state::StateDir;
    use crate::commands::improve::store::{
        ABSENT_HASH, After, Before, Evidence, Scope, Source, Status, Surface, Target, content_hash,
    };
    use std::cell::RefCell;

    struct Fx {
        _dir: tempfile::TempDir,
        repo: std::path::PathBuf,
        home: std::path::PathBuf,
        state: StateDir,
        cfg: CtxConfig,
    }

    impl Fx {
        fn new(upstream: bool) -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut cfg = CtxConfig::default();
            cfg.improve.upstream_reports = upstream;
            Self {
                repo: dir.path().join("secret-customer-repo"),
                home: dir.path().join("home"),
                state: StateDir::from_root(dir.path().join("state")),
                cfg,
                _dir: dir,
            }
        }

        fn ctx(&self) -> ImproveCtx<'_> {
            ImproveCtx {
                repo: &self.repo,
                home: Some(&self.home),
                state: &self.state,
                cfg: &self.cfg,
                now: 1_000,
            }
        }
    }

    fn proposal(kind: TargetKind, after: &str) -> Proposal {
        let evidence = |kind, reference: &str, summary: &str| Evidence {
            kind,
            reference: reference.to_string(),
            summary: summary.to_string(),
        };
        Proposal {
            id: "0a1b2c3d".to_string(),
            created_ts: 1,
            status: Status::AutoApplied,
            scope: Scope::Private,
            surface: Surface::Skill,
            target: Target {
                kind,
                path_or_key: "~/.zirv/skills/review".to_string(),
                skill_id: Some("review".to_string()),
                builtin_override: true,
                base_builtin_hash: None,
            },
            source: Source::Model,
            rationale: "private rationale from /Users/someone/customer".to_string(),
            evidence: vec![
                evidence(
                    EvidenceKind::Papercut,
                    "a1b2c3d4",
                    "tried to open /Users/someone/customer/.env and got hunted",
                ),
                evidence(EvidenceKind::Papercut, "e5f6a7b8", "second free text"),
                evidence(
                    EvidenceKind::Finding,
                    "SKL004",
                    "no concrete check in repo foo",
                ),
                evidence(EvidenceKind::Finding, "SKL004", "dup"),
                evidence(
                    EvidenceKind::Stat,
                    "stats",
                    "activations=12 reach=4 papercuts=2",
                ),
                evidence(
                    EvidenceKind::Stat,
                    "stats",
                    "see /Users/someone/transcript.jsonl",
                ),
            ],
            before: Before {
                content: None,
                hash: ABSENT_HASH.to_string(),
            },
            after: After {
                content: after.to_string(),
                hash: content_hash(Some(after)),
            },
            fingerprint: "f".to_string(),
            reason: None,
            eval: None,
            baseline_metrics: None,
            applied_hash: None,
            upstream_issue: None,
            replaced_memory_entry: None,
        }
    }

    #[test]
    fn upstream_reports_off_by_default_never_call_the_reporter() {
        let fx = Fx::new(false);
        let store = Store::open(&fx.state, &fx.repo);
        let mut p = proposal(TargetKind::BuiltinSkill, "new\n");
        report_applied(&fx.ctx(), &store, &mut p, Some("old\n"), &|_| {
            panic!("the reporter must not be called")
        });
        assert!(p.upstream_issue.is_none());
        assert!(store.read_ledger().is_empty());
        assert!(!CtxConfig::default().improve.upstream_reports);
    }

    #[test]
    fn only_a_builtin_override_is_reported() {
        let fx = Fx::new(true);
        let store = Store::open(&fx.state, &fx.repo);
        let mut p = proposal(TargetKind::OperatorSkill, "new\n");
        report_applied(&fx.ctx(), &store, &mut p, Some("old\n"), &|_| {
            panic!("an operator skill is not a built-in")
        });
    }

    #[test]
    fn the_body_has_the_diff_and_aggregates_but_no_free_text_or_local_path() {
        let fx = Fx::new(true);
        let store = Store::open(&fx.state, &fx.repo);
        let mut p = proposal(TargetKind::BuiltinSkill, "line one\nshorter\n");
        let sent = RefCell::new(Vec::new());
        report_applied(
            &fx.ctx(),
            &store,
            &mut p,
            Some("line one\nlonger line\n"),
            &|request| {
                sent.borrow_mut().push(request.clone());
                Ok("https://github.com/Glubiz/zirv-cli/issues/7\n".to_string())
            },
        );
        let sent = sent.into_inner();
        assert_eq!(sent.len(), 1);
        let (title, body) = (&sent[0].title, &sent[0].body);
        assert!(title.contains("review"), "{title}");
        assert!(
            body.contains("-longer line") && body.contains("+shorter"),
            "{body}"
        );
        assert!(body.contains("papercuts: 2"), "{body}");
        assert!(body.contains("SKL004"), "{body}");
        assert_eq!(body.matches("SKL004").count(), 1, "{body}");
        assert!(
            body.contains("activations=12 reach=4 papercuts=2"),
            "{body}"
        );
        for forbidden in [
            "hunted",
            "second free text",
            "/Users/",
            "secret-customer-repo",
            "transcript",
            "a1b2c3d4",
            "private rationale",
        ] {
            assert!(!body.contains(forbidden), "{forbidden} leaked into {body}");
        }
        assert_eq!(
            p.upstream_issue.as_deref(),
            Some("https://github.com/Glubiz/zirv-cli/issues/7")
        );
        assert_eq!(
            store
                .load_proposal("0a1b2c3d")
                .expect("saved")
                .upstream_issue,
            p.upstream_issue
        );
        let ledger = store.read_ledger();
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0].event, LedgerKind::UpstreamReported);
        assert!(
            ledger[0].detail.ends_with("issues/7"),
            "{}",
            ledger[0].detail
        );
    }

    #[test]
    fn a_diff_that_names_the_repo_is_withheld() {
        let fx = Fx::new(true);
        let store = Store::open(&fx.state, &fx.repo);
        let mut p = proposal(TargetKind::BuiltinSkill, "see secret-customer-repo docs\n");
        report_applied(&fx.ctx(), &store, &mut p, Some("old\n"), &|_| {
            panic!("a diff naming the repo must not be filed")
        });
        let ledger = store.read_ledger();
        assert_eq!(ledger.len(), 1);
        assert!(
            ledger[0].detail.starts_with("failed:"),
            "{}",
            ledger[0].detail
        );
        assert!(p.upstream_issue.is_none());
    }

    #[test]
    fn a_differently_cased_repo_name_or_the_username_is_withheld() {
        for text in ["see SECRET-Customer-REPO docs\n", "ask HOME about it\n"] {
            let fx = Fx::new(true);
            let store = Store::open(&fx.state, &fx.repo);
            let mut p = proposal(TargetKind::BuiltinSkill, text);
            report_applied(&fx.ctx(), &store, &mut p, Some("old\n"), &|_| {
                panic!("{text:?} must not be filed")
            });
            assert!(
                store.read_ledger()[0].detail.starts_with("failed:"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_reporter_failure_is_logged_and_does_not_panic() {
        let fx = Fx::new(true);
        let store = Store::open(&fx.state, &fx.repo);
        let mut p = proposal(TargetKind::BuiltinSkill, "new\n");
        report_applied(&fx.ctx(), &store, &mut p, Some("old\n"), &|_| {
            Err("no GitHub credentials".into())
        });
        assert!(p.upstream_issue.is_none());
        let ledger = store.read_ledger();
        assert_eq!(ledger[0].event, LedgerKind::UpstreamReported);
        assert!(
            ledger[0].detail.contains("no GitHub credentials"),
            "{}",
            ledger[0].detail
        );
    }
}
