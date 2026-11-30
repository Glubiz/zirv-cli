//! Reads and writes the surfaces a proposal may target. Every path is re-derived here from
//! the target's kind and validated ids; a stored `path_or_key` is never joined on trust.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::ImproveCtx;
use super::store::{Target, TargetKind};
use crate::commands::ctx::memory::{self, Entry, MemoryScope};
use crate::commands::ctx::state::{repo_slug, write_shared};
use crate::commands::workflow::capability::valid_id as valid_skill_id;
use crate::commands::workflow::skill::{self, RegisteredSkill, SkillRegistry};

pub const CONTEXT_NAMES: [&str; 3] = ["common", "claude", "codex"];
pub const INSTRUCTION_FILES: [&str; 2] = ["CLAUDE.md", "AGENTS.md"];
/// Written into a built-in override's bundle so rollback can prove zirv created it.
pub const PROVENANCE_FILE: &str = ".zirv-improve.json";
const MAX_TARGET_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub proposal_id: String,
    pub base_builtin_hash: String,
}

/// The built-in skill `id`, ignoring every operator and repository layer.
pub fn builtin_skill(repo: &Path, id: &str) -> Result<Option<RegisteredSkill>, String> {
    let registry = SkillRegistry::load(repo, None, false, false).map_err(|e| e.to_string())?;
    Ok(registry.list().find(|s| s.manifest.id == id).cloned())
}

/// `~/.zirv/skills`, the operator layer `SkillRegistry::load` reads.
pub fn operator_skills_dir(home: &Path) -> PathBuf {
    home.join(crate::utils::SCRIPT_DIR_NAME).join("skills")
}

fn skill_id(target: &Target) -> Result<&str, String> {
    target
        .skill_id
        .as_deref()
        .filter(|id| valid_skill_id(id))
        .ok_or_else(|| "the proposal names no valid skill id".to_string())
}

fn home<'a>(ctx: &ImproveCtx<'a>) -> Result<&'a Path, String> {
    ctx.home
        .ok_or_else(|| "the home directory could not be determined".to_string())
}

pub(super) fn refuse_symlinked_components(root: &Path, relative: &str) -> Result<(), String> {
    let mut path = root.to_path_buf();
    for component in relative.split('/') {
        path.push(component);
        if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(format!("refusing symlinked path '{}'", path.display()));
        }
    }
    Ok(())
}

/// The file a non-memory target lives in. Repository paths are untrusted, so no component
/// below the repository root may be a symlink.
pub fn file_path(ctx: &ImproveCtx, target: &Target) -> Result<PathBuf, String> {
    let relative = match target.kind {
        TargetKind::RepoSkill => format!(".zirv/skills/{}/SKILL.md", skill_id(target)?),
        TargetKind::OperatorSkill | TargetKind::BuiltinSkill => {
            return Ok(operator_skills_dir(home(ctx)?)
                .join(skill_id(target)?)
                .join("SKILL.md"));
        }
        TargetKind::Instructions if INSTRUCTION_FILES.contains(&target.path_or_key.as_str()) => {
            target.path_or_key.clone()
        }
        TargetKind::Context => CONTEXT_NAMES
            .iter()
            .map(|name| format!(".zirv/context/{name}.md"))
            .find(|path| *path == target.path_or_key)
            .ok_or_else(|| format!("'{}' is not a context file", target.path_or_key))?,
        _ => return Err(format!("'{}' is not a file target", target.path_or_key)),
    };
    refuse_symlinked_components(ctx.repo, &relative)?;
    Ok(ctx.repo.join(relative))
}

fn memory_scope(target: &Target) -> Option<MemoryScope> {
    match target.kind {
        TargetKind::SharedMemory => Some(MemoryScope::Shared),
        TargetKind::PrivateMemory => Some(MemoryScope::Private),
        _ => None,
    }
}

fn memory_entry(ctx: &ImproveCtx, scope: MemoryScope, key: &str) -> Result<Option<Entry>, String> {
    if !scope.enabled(ctx.cfg) {
        return Err(format!(
            "{} memory is disabled ({})",
            scope.label(),
            scope.disabled_reason(ctx.cfg)
        ));
    }
    memory::get_scoped(
        scope,
        ctx.repo,
        ctx.state,
        &repo_slug(ctx.repo),
        ctx.cfg,
        key,
    )
    .map_err(|e| e.to_string())
}

fn read_file(path: &Path) -> Result<Option<String>, String> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err(format!("'{}' is not a regular file", path.display()));
    }
    if meta.len() > MAX_TARGET_BYTES {
        return Err(format!("'{}' is too large to improve", path.display()));
    }
    std::fs::read_to_string(path)
        .map(Some)
        .map_err(|e| format!("cannot read '{}': {e}", path.display()))
}

/// The target's content right now: a file's text, a memory entry's body, or `None` when absent.
pub fn read_current(ctx: &ImproveCtx, target: &Target) -> Result<Option<String>, String> {
    if let Some(scope) = memory_scope(target) {
        return Ok(memory_entry(ctx, scope, &target.path_or_key)?.map(|entry| entry.body));
    }
    read_file(&file_path(ctx, target)?)
}

/// What the candidate is compared against: the current content, or for a built-in with no
/// override yet, the built-in rendered as the `SKILL.md` an override would start from.
pub fn baseline(
    ctx: &ImproveCtx,
    target: &Target,
    current: Option<&str>,
) -> Result<Option<String>, String> {
    if current.is_some() || target.kind != TargetKind::BuiltinSkill {
        return Ok(current.map(str::to_string));
    }
    let Some(builtin) = builtin_skill(ctx.repo, skill_id(target)?)? else {
        return Ok(None);
    };
    skill::render_skill_md(&builtin.manifest)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// The full stored entry behind a memory target, so rollback can restore its header as well.
pub fn memory_entry_markdown(ctx: &ImproveCtx, target: &Target) -> Result<Option<String>, String> {
    let Some(scope) = memory_scope(target) else {
        return Ok(None);
    };
    Ok(memory_entry(ctx, scope, &target.path_or_key)?.map(|entry| entry.to_markdown()))
}

fn upsert_memory(ctx: &ImproveCtx, scope: MemoryScope, entry: &Entry) -> Result<(), String> {
    memory::upsert_scoped(
        scope,
        ctx.repo,
        ctx.state,
        &repo_slug(ctx.repo),
        ctx.cfg,
        entry,
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Puts back the entry captured by [`memory_entry_markdown`].
pub fn restore_memory_entry(
    ctx: &ImproveCtx,
    target: &Target,
    markdown: &str,
) -> Result<(), String> {
    let scope = memory_scope(target).ok_or("not a memory target")?;
    let entry = memory::parse_markdown(markdown);
    if entry.key != target.path_or_key {
        return Err(format!(
            "the saved entry is for '{}', not '{}'",
            entry.key, target.path_or_key
        ));
    }
    upsert_memory(ctx, scope, &entry)
}

/// A full copy of the built-in bundle in the operator layer, plus the provenance file.
fn materialize_builtin_override(
    ctx: &ImproveCtx,
    target: &Target,
    proposal_id: &str,
) -> Result<(), String> {
    let id = skill_id(target)?;
    let builtin = builtin_skill(ctx.repo, id)?
        .ok_or_else(|| format!("'{id}' is no longer a built-in skill"))?;
    let skills_dir = operator_skills_dir(home(ctx)?);
    let bundle = skill::export_bundle(&builtin, &skills_dir).map_err(|e| e.to_string())?;
    let provenance = Provenance {
        proposal_id: proposal_id.to_string(),
        base_builtin_hash: builtin.content_hash,
    };
    let body = serde_json::to_string_pretty(&provenance).map_err(|e| e.to_string())?;
    write_shared(&bundle.join(PROVENANCE_FILE), &body).map_err(|e| e.to_string())
}

/// Writes `content` to the target. Files are replaced atomically; memory goes through the
/// memory API; a built-in with no override yet is first materialized as a full bundle copy.
pub fn write(
    ctx: &ImproveCtx,
    target: &Target,
    content: &str,
    proposal_id: &str,
) -> Result<(), String> {
    if let Some(scope) = memory_scope(target) {
        let entry = match memory_entry(ctx, scope, &target.path_or_key)? {
            Some(existing) => Entry {
                body: content.to_string(),
                verified: ctx.now,
                ..existing
            },
            None => Entry {
                key: target.path_or_key.clone(),
                written_by: "zirv-improve".to_string(),
                written: ctx.now,
                verified: ctx.now,
                source: "improve".to_string(),
                body: content.to_string(),
                importance: None,
                confidence: None,
                tags: Vec::new(),
                paths: Vec::new(),
            },
        };
        return upsert_memory(ctx, scope, &entry);
    }
    let path = file_path(ctx, target)?;
    if target.kind == TargetKind::BuiltinSkill && !path.exists() {
        materialize_builtin_override(ctx, target, proposal_id)?;
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_shared(&path, content).map_err(|e| format!("cannot write '{}': {e}", path.display()))
}

/// Removes a target that did not exist before its proposal was applied. A built-in override's
/// whole directory goes, but only when its provenance file proves zirv created it.
pub fn remove(ctx: &ImproveCtx, target: &Target, proposal_id: &str) -> Result<(), String> {
    if let Some(scope) = memory_scope(target) {
        return memory::forget_scoped(
            scope,
            ctx.repo,
            ctx.state,
            &repo_slug(ctx.repo),
            &target.path_or_key,
        )
        .map(|_| ())
        .map_err(|e| e.to_string());
    }
    let path = file_path(ctx, target)?;
    if target.kind != TargetKind::BuiltinSkill {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("cannot remove '{}': {e}", path.display()))
            }
            _ => Ok(()),
        };
    }
    let Some(dir) = path.parent().filter(|dir| dir.exists()) else {
        return Ok(());
    };
    let provenance: Option<Provenance> = std::fs::read_to_string(dir.join(PROVENANCE_FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    if provenance.is_none_or(|p| p.proposal_id != proposal_id) {
        return Err(format!(
            "'{}' was not created by this proposal ({PROVENANCE_FILE} is missing or names \
             another); remove it by hand",
            dir.display()
        ));
    }
    std::fs::remove_dir_all(dir).map_err(|e| format!("cannot remove '{}': {e}", dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::improve::tests::Fixture;

    fn target(kind: TargetKind, path_or_key: &str, skill_id: Option<&str>) -> Target {
        Target {
            kind,
            path_or_key: path_or_key.to_string(),
            skill_id: skill_id.map(str::to_string),
            builtin_override: false,
            base_builtin_hash: None,
        }
    }

    #[test]
    fn a_file_path_comes_from_the_kind_and_ids_never_from_the_stored_path() {
        let fx = Fixture::new();
        let ctx = fx.ctx();
        let hostile = target(TargetKind::RepoSkill, "../../etc/passwd", Some("demo"));
        assert_eq!(
            file_path(&ctx, &hostile).expect("path"),
            fx.repo().join(".zirv/skills/demo/SKILL.md")
        );
        for refused in [
            target(
                TargetKind::RepoSkill,
                ".zirv/skills/x/SKILL.md",
                Some("../x"),
            ),
            target(TargetKind::RepoSkill, ".zirv/skills/x/SKILL.md", None),
            target(TargetKind::Instructions, ".zirv/ctx.toml", None),
            target(TargetKind::Instructions, "../CLAUDE.md", None),
            target(TargetKind::Context, ".zirv/context/../ctx.toml", None),
            target(TargetKind::Context, ".zirv/context/other.md", None),
            target(TargetKind::PrivateMemory, "build-cmd", None),
            target(TargetKind::Unresolved, "CLAUDE.md", None),
        ] {
            assert!(file_path(&ctx, &refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn an_operator_target_needs_a_home_directory() {
        let fx = Fixture::new();
        let homeless = ImproveCtx {
            home: None,
            ..fx.ctx()
        };
        let operator = target(
            TargetKind::OperatorSkill,
            "~/.zirv/skills/mine/SKILL.md",
            Some("mine"),
        );
        assert!(file_path(&homeless, &operator).is_err());
        assert!(file_path(&fx.ctx(), &operator).is_ok());
    }

    #[test]
    fn an_absent_target_reads_as_none_and_a_directory_or_huge_file_is_an_error() {
        let fx = Fixture::new();
        let ctx = fx.ctx();
        let claude = target(TargetKind::Instructions, "CLAUDE.md", None);
        assert_eq!(read_current(&ctx, &claude), Ok(None));

        std::fs::create_dir_all(fx.repo().join("CLAUDE.md")).expect("mkdir");
        let reason = read_current(&ctx, &claude).expect_err("a directory");
        assert!(reason.contains("not a regular file"), "{reason}");

        let agents = target(TargetKind::Instructions, "AGENTS.md", None);
        fx.write_repo("AGENTS.md", &"x".repeat(MAX_TARGET_BYTES as usize + 1));
        let reason = read_current(&ctx, &agents).expect_err("too large");
        assert!(reason.contains("too large"), "{reason}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_repository_file_is_never_read_or_written_through() {
        let fx = Fixture::new();
        let outside = fx.repo().parent().expect("temp root").join("outside.md");
        std::fs::write(&outside, "operator notes\n").expect("write");
        std::os::unix::fs::symlink(&outside, fx.repo().join("CLAUDE.md")).expect("symlink");
        let ctx = fx.ctx();
        let claude = target(TargetKind::Instructions, "CLAUDE.md", None);
        for result in [
            read_current(&ctx, &claude).map(|_| ()),
            write(&ctx, &claude, "# rules\n", "0a1b2c3d"),
            remove(&ctx, &claude, "0a1b2c3d"),
        ] {
            let reason = result.expect_err("symlink");
            assert!(reason.contains("symlink"), "{reason}");
        }
        assert_eq!(
            std::fs::read_to_string(&outside).expect("read"),
            "operator notes\n"
        );
    }

    #[test]
    fn writing_creates_missing_directories_and_removing_twice_is_harmless() {
        let fx = Fixture::new();
        let ctx = fx.ctx();
        let codex = target(TargetKind::Context, ".zirv/context/codex.md", None);
        write(&ctx, &codex, "- a rule\n", "0a1b2c3d").expect("write");
        assert_eq!(
            read_current(&ctx, &codex),
            Ok(Some("- a rule\n".to_string()))
        );
        remove(&ctx, &codex, "0a1b2c3d").expect("remove");
        assert_eq!(read_current(&ctx, &codex), Ok(None));
        remove(&ctx, &codex, "0a1b2c3d").expect("an absent file is already removed");
    }

    #[test]
    fn a_built_in_baseline_is_its_rendered_skill_md_until_an_override_exists() {
        let fx = Fixture::new();
        let ctx = fx.ctx();
        let builtin = builtin_skill(fx.repo(), "review")
            .expect("registry")
            .expect("review is built in");
        let review = target(
            TargetKind::BuiltinSkill,
            "~/.zirv/skills/review/SKILL.md",
            Some("review"),
        );
        let rendered = baseline(&ctx, &review, None)
            .expect("baseline")
            .expect("rendered");
        let parsed = skill::parse_skill_md(&rendered, "review").expect("parses");
        assert_eq!(parsed.id, builtin.manifest.id);
        assert_eq!(parsed.triggers, builtin.manifest.triggers);
        assert_eq!(parsed.instructions, builtin.manifest.instructions.trim());

        assert_eq!(
            baseline(&ctx, &review, Some("override text")),
            Ok(Some("override text".to_string())),
            "once an override exists, it is the baseline"
        );
        assert_eq!(builtin_skill(fx.repo(), "no-such-skill"), Ok(None));
    }

    #[test]
    fn removing_a_built_in_override_requires_this_proposals_provenance() {
        let fx = Fixture::new();
        let ctx = fx.ctx();
        let review = target(
            TargetKind::BuiltinSkill,
            "~/.zirv/skills/review/SKILL.md",
            Some("review"),
        );
        let rendered = baseline(&ctx, &review, None)
            .expect("baseline")
            .expect("rendered");
        write(&ctx, &review, &rendered, "0a1b2c3d").expect("materialize");
        let dir = operator_skills_dir(ctx.home.expect("home")).join("review");
        assert!(dir.join(PROVENANCE_FILE).is_file());

        let reason = remove(&ctx, &review, "ffffffff").expect_err("another proposal");
        assert!(reason.contains("not created by this proposal"), "{reason}");
        assert!(dir.join("SKILL.md").is_file());

        remove(&ctx, &review, "0a1b2c3d").expect("remove");
        assert!(!dir.exists());
        remove(&ctx, &review, "0a1b2c3d").expect("already gone");
    }
}
