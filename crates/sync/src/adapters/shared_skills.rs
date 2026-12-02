//! The shared `~/.agents/skills` directory.
//!
//! Codex, Cursor, Copilot CLI, OpenCode, Cline, Goose and Gemini CLI all load
//! user skills from `~/.agents/skills/<name>/SKILL.md`, so a target that reads
//! it gets one copy there instead of one in its own directory: two copies of
//! one skill in directories a tool scans together load it twice.
//!
//! Sources: learn.chatgpt.com/docs/build-skills, cursor.com/docs/context/skills,
//! docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-skills,
//! opencode.ai/docs/skills, docs.cline.bot/customization/overview,
//! goose-docs.ai/docs/guides/context-engineering/using-skills,
//! geminicli.com/docs/cli/skills (all read 2026-10-14).
//!
//! Each skill is written one level deep, and its frontmatter `name` is set to
//! the folder name: Cursor and OpenCode load a skill only when the two match,
//! and Codex and Cursor require a `description`. Every other frontmatter field
//! is kept as written.

use super::cursor::utils::{parse_frontmatter, stash_frontmatter, take_stash};
use super::utils::{skill_folder_name, BatchWriter};
use crate::common::Command;
use crate::report::{SkipReason, WriteReport};
use crate::Result;
use std::path::{Path, PathBuf};

/// `~/.agents/skills` under `home`.
pub(crate) fn shared_skills_dir(home: &Path) -> PathBuf {
    home.join(".agents").join("skills")
}

/// The action-needed notice for a skill `tools` will not load because its
/// source has no `description`, or `None` when it has one. The copy is still
/// written; the notice says which file to fix before syncing again.
pub(crate) fn missing_description_notice(skill: &Command, tools: &str) -> Option<String> {
    let content = std::str::from_utf8(&skill.content).ok()?;
    let (fields, _) = parse_frontmatter(content);
    let has_description = fields
        .get("description")
        .is_some_and(|d| !d.trim().is_empty());
    (!has_description).then(|| {
        format!(
            "{}: add a `description` to its frontmatter, then sync again. {tools} will not \
             load skill `{}` without one.",
            skill.source_path.display(),
            skill.name
        )
    })
}

/// `content` with its frontmatter `name` set to `folder`. Only the `name`
/// line changes, and the description when Cursor or Codex would reject it;
/// every other byte is kept, so an already-valid skill is copied unchanged.
/// The warning says when a rewritten description could not be kept for a
/// sync back.
pub(crate) fn with_folder_name(content: &str, folder: &str) -> (String, Option<String>) {
    let (fields, _) = parse_frontmatter(content);
    let warning = None;

    let (raw_yaml, _, _) = skrills_validate::frontmatter::split_frontmatter(content);
    let Some(raw_yaml) = raw_yaml else {
        return (format!("---\nname: {folder}\n---\n\n{content}"), warning);
    };
    // Claude loads an unquoted `description: ... Context: x` and any length;
    // Cursor and Codex reject both, so such a description is rewritten.
    // Measured from the YAML itself when it parses: the line reader stops a
    // block scalar at its first blank line.
    let description = match serde_norway::from_str::<serde_norway::Value>(&raw_yaml) {
        Ok(parsed) => parsed
            .get("description")
            .and_then(|d| d.as_str())
            .filter(|d| d.chars().count() > MAX_DESCRIPTION_CHARS)
            .map(loadable_description),
        Err(_) => fields
            .get("description")
            .map(|d| loadable_description(&super::cursor::utils::strip_yaml_quotes(d))),
    };

    let mut out = String::with_capacity(content.len() + folder.len() + 8);
    let mut fence_count = 0;
    let mut named = !fields.contains_key("name");
    let mut in_description = false;
    for line in content.split_inclusive('\n') {
        let text = line.trim_end_matches(['\r', '\n']);
        let ending = &line[text.len()..];
        if let (1, Some(description)) = (fence_count, &description) {
            if text.starts_with("description:") {
                let quoted = serde_json::to_string(description).expect("a string serializes");
                out.push_str(&format!("description: {quoted}{ending}"));
                in_description = true;
                continue;
            }
            // An indented or blank line continues the description replaced.
            if in_description && (text.trim().is_empty() || text.starts_with([' ', '\t'])) {
                continue;
            }
            in_description = false;
        }
        if fence_count == 1 && !named {
            if let Some(value) = text.strip_prefix("name:") {
                named = true;
                if value.trim().trim_matches(['"', '\'']) == folder {
                    out.push_str(line);
                } else {
                    out.push_str(&format!("name: {folder}{ending}"));
                }
                continue;
            }
        }
        out.push_str(line);
        if text.trim_end() == "---" && fence_count < 2 {
            fence_count += 1;
            if fence_count == 1 && !fields.contains_key("name") {
                let eol = if ending.starts_with('\r') {
                    "\r\n"
                } else {
                    "\n"
                };
                out.push_str(&format!("name: {folder}{eol}"));
            }
        }
    }
    if description.is_none() {
        return (out, warning);
    }
    // The rewritten description must not flow back on a reverse sync, so the
    // source frontmatter rides along for `restore_source`.
    match stash_frontmatter(&out, &raw_yaml) {
        Some(stashed) => (stashed, warning),
        None => (
            out,
            Some(format!(
                "Skill {folder}: its full description could not be kept for a sync back \
                 (the frontmatter contains `-->`)"
            )),
        ),
    }
}

/// The source a [`with_folder_name`] copy was made from, when that copy had
/// its description rewritten and so carries the source frontmatter in a stash.
pub(crate) fn restore_source(content: &str) -> Option<String> {
    let (copy, yaml) = take_stash(content)?;
    let (_, body, _) = skrills_validate::frontmatter::split_frontmatter(copy);
    Some(format!("---\n{yaml}\n---\n{body}\n"))
}

/// Longest `description` Cursor accepts; it reports a longer one and skips it.
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 1_024;

/// `description` cut to [`MAX_DESCRIPTION_CHARS`]. Claude agent descriptions
/// run long with `<example>` blocks, so those go first and the summary before
/// them is kept; only what still exceeds the limit is cut at a char boundary.
pub(crate) fn loadable_description(description: &str) -> String {
    if description.chars().count() <= MAX_DESCRIPTION_CHARS {
        return description.to_string();
    }
    let mut summary = description
        .split("<example>")
        .next()
        .unwrap_or(description)
        .trim_end();
    // Agent descriptions carry `\n` as two literal characters.
    while let Some(rest) = summary.strip_suffix("\\n") {
        summary = rest.trim_end();
    }
    summary.chars().take(MAX_DESCRIPTION_CHARS).collect()
}

/// Writes `skills` under `dir` as `<folder>/SKILL.md` plus companion modules.
pub(crate) fn write_shared_skills(dir: &Path, skills: &[Command]) -> Result<WriteReport> {
    let mut report = WriteReport::default();
    if skills.is_empty() {
        return Ok(report);
    }
    crate::adapters::utils::create_dir_all(dir)?;

    let mut writer = BatchWriter::new(dir);
    for skill in skills {
        let content = match std::str::from_utf8(&skill.content) {
            Ok(text) => text,
            Err(e) => {
                report.skipped.push(SkipReason::ParseError {
                    item: skill.name.clone(),
                    error: format!("not valid UTF-8: {e}"),
                });
                continue;
            }
        };
        let folder = skill_folder_name(skill);
        let (body, warning) = with_folder_name(content, &folder);
        report.warnings.extend(warning);
        report
            .action_needed
            .extend(missing_description_notice(skill, "Codex and Cursor"));
        writer.write(
            &skill.name,
            &folder,
            "SKILL.md",
            body.as_bytes(),
            &skill.modules,
            &mut report,
        )?;
    }
    Ok(report)
}

/// What [`write_shared_skills`] would do to `dir`, without writing: a skill
/// whose transformed `SKILL.md` and modules already match the disk is
/// `Unchanged`.
pub(crate) fn preview_shared_skills(dir: &Path, skills: &[Command]) -> WriteReport {
    let mut report = WriteReport::default();
    for skill in skills {
        let Ok(content) = std::str::from_utf8(&skill.content) else {
            report.skipped.push(SkipReason::ParseError {
                item: skill.name.clone(),
                error: "not valid UTF-8".to_string(),
            });
            continue;
        };
        let folder = skill_folder_name(skill);
        let (body, _) = with_folder_name(content, &folder);
        report
            .action_needed
            .extend(missing_description_notice(skill, "Codex and Cursor"));
        let skill_dir = dir.join(&folder);
        let same = |path: PathBuf, bytes: &[u8]| std::fs::read(path).is_ok_and(|b| b == bytes);
        let unchanged = same(skill_dir.join("SKILL.md"), body.as_bytes())
            && skill
                .modules
                .iter()
                .all(|m| same(skill_dir.join(&m.relative_path), &m.content));
        if unchanged {
            report.skipped.push(SkipReason::Unchanged {
                item: skill.name.clone(),
            });
        } else {
            report.written += 1;
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::ModuleFile;
    use std::fs;
    use std::time::SystemTime;
    use tempfile::tempdir;

    fn skill(name: &str, source_path: PathBuf, content: &str) -> Command {
        Command {
            name: name.to_string(),
            content: content.as_bytes().to_vec(),
            source_path,
            modified: SystemTime::UNIX_EPOCH,
            hash: crate::adapters::utils::hash_content(content.as_bytes()),
            modules: Vec::new(),
            content_format: Default::default(),
            plugin_origin: None,
        }
    }

    #[test]
    fn nested_skill_lands_one_level_deep_with_name_set_to_its_folder() {
        let tmp = tempdir().unwrap();
        let dir = shared_skills_dir(tmp.path());
        let src = "---\nname: Morning Brief\ndescription: Daily brief\nallowed-tools: Read\n---\n# Body\n";
        let report = write_shared_skills(
            &dir,
            &[skill(
                "synced/abc/morning",
                PathBuf::from("/x/morning/SKILL.md"),
                src,
            )],
        )
        .unwrap();

        assert_eq!(report.written, 1);
        let written = fs::read_to_string(dir.join("morning/SKILL.md")).unwrap();
        assert_eq!(
            written,
            "---\nname: morning\ndescription: Daily brief\nallowed-tools: Read\n---\n# Body\n"
        );
        assert!(report.warnings.is_empty());
    }

    /// A copy that only rewrote its frontmatter dropped the blank line after
    /// it, so a dry run always saw a change and every sync rewrote the file.
    #[test]
    fn skill_already_named_after_its_folder_is_copied_byte_for_byte() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let src = "---\r\nname: alpha\r\ndescription: A\r\n---\r\n\r\nBody\r\n";
        write_shared_skills(
            &dir,
            &[skill("alpha", PathBuf::from("/x/alpha/SKILL.md"), src)],
        )
        .unwrap();
        assert_eq!(fs::read_to_string(dir.join("alpha/SKILL.md")).unwrap(), src);
    }

    #[test]
    fn only_the_name_line_changes_when_it_differs_from_the_folder() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let src = "---\ndescription: A\nname: \"Alpha Skill\"\n---\n\nBody\n";
        write_shared_skills(
            &dir,
            &[skill("alpha", PathBuf::from("/x/alpha/SKILL.md"), src)],
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("alpha/SKILL.md")).unwrap(),
            "---\ndescription: A\nname: alpha\n---\n\nBody\n"
        );
    }

    #[test]
    fn a_missing_name_is_inserted_after_the_opening_fence() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let src = "---\ndescription: A\n---\n\nBody\n";
        write_shared_skills(
            &dir,
            &[skill("alpha", PathBuf::from("/x/alpha/SKILL.md"), src)],
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("alpha/SKILL.md")).unwrap(),
            "---\nname: alpha\ndescription: A\n---\n\nBody\n"
        );
    }

    #[test]
    fn skill_without_frontmatter_gets_a_name_and_a_missing_description_warning() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let report = write_shared_skills(
            &dir,
            &[skill(
                "plain",
                PathBuf::from("/x/plain/SKILL.md"),
                "# Plain\n",
            )],
        )
        .unwrap();

        let written = fs::read_to_string(dir.join("plain/SKILL.md")).unwrap();
        assert_eq!(written, "---\nname: plain\n---\n\n# Plain\n");
        assert!(report.warnings.is_empty(), "{report:?}");
        assert_eq!(report.action_needed.len(), 1);
        assert!(report.action_needed[0].contains("/x/plain/SKILL.md"));
        assert!(report.action_needed[0].contains("`description`"));
    }

    #[test]
    fn second_identical_write_changes_nothing() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let skills = [skill(
            "a",
            PathBuf::from("/x/a/SKILL.md"),
            "---\nname: a\ndescription: d\n---\nbody\n",
        )];
        write_shared_skills(&dir, &skills).unwrap();
        let again = write_shared_skills(&dir, &skills).unwrap();
        assert_eq!(again.written, 0);
    }

    #[test]
    fn companion_modules_are_written_beside_the_skill() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let mut with_module = skill(
            "tool",
            PathBuf::from("/x/tool/SKILL.md"),
            "---\nname: tool\ndescription: d\n---\nbody\n",
        );
        with_module.modules.push(ModuleFile {
            relative_path: PathBuf::from("scripts/run.sh"),
            content: b"echo hi\n".to_vec(),
            hash: crate::adapters::utils::hash_content(b"echo hi\n"),
        });
        write_shared_skills(&dir, &[with_module]).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("tool/scripts/run.sh")).unwrap(),
            "echo hi\n"
        );
    }

    #[test]
    fn non_utf8_skill_is_skipped_not_written_lossily() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let mut bad = skill("bad", PathBuf::from("/x/bad/SKILL.md"), "");
        bad.content = vec![0xff, 0xfe];
        let report = write_shared_skills(&dir, &[bad]).unwrap();
        assert_eq!(report.written, 0);
        assert!(matches!(report.skipped[0], SkipReason::ParseError { .. }));
    }

    #[test]
    fn a_missing_name_is_inserted_with_the_files_crlf_line_ending() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let src = "---\r\ndescription: A\r\n---\r\n\r\nBody\r\n";
        write_shared_skills(
            &dir,
            &[skill("alpha", PathBuf::from("/x/alpha/SKILL.md"), src)],
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("alpha/SKILL.md")).unwrap(),
            "---\r\nname: alpha\r\ndescription: A\r\n---\r\n\r\nBody\r\n"
        );
    }

    #[test]
    fn preview_reports_a_skill_that_is_not_utf8_as_a_parse_error() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path().join("skills");
        let mut bad = skill("bad", PathBuf::from("/x/bad/SKILL.md"), "");
        bad.content = vec![0xff, 0xfe];

        let report = preview_shared_skills(&dir, &[bad]);

        assert_eq!(report.written, 0);
        assert_eq!(report.skipped.len(), 1);
        match &report.skipped[0] {
            SkipReason::ParseError { item, error } => {
                assert_eq!(item, "bad");
                assert!(error.contains("not valid UTF-8"), "{error}");
            }
            other => panic!("expected ParseError, got {other:?}"),
        }
    }

    fn parsed_description(content: &str) -> String {
        let (yaml, _, _) = skrills_validate::frontmatter::split_frontmatter(content);
        let fields: serde_norway::Value = serde_norway::from_str(&yaml.unwrap()).unwrap();
        fields["description"].as_str().unwrap().to_string()
    }

    /// Claude plugin agents write `description:` unquoted with `Context: x`
    /// inside, which Claude tolerates and Cursor and Codex reject as YAML.
    #[test]
    fn unquoted_description_with_a_colon_is_rewritten_as_valid_yaml() {
        let src = "---\nname: pr-test-analyzer\ndescription: Use this agent when x. Context: y\nmodel: inherit\n---\nBody\n";

        let (out, _) = with_folder_name(src, "agent-pr-test-analyzer");

        assert_eq!(
            parsed_description(&out),
            "Use this agent when x. Context: y"
        );
        assert!(out.contains("model: inherit\n---\nBody\n"), "{out}");
    }

    #[test]
    fn long_description_is_cut_before_its_examples_and_kept_loadable() {
        let src = format!(
            "---\nname: a\ndescription: Use when z. Examples:\\n\\n<example>{}</example>\n---\nBody\n",
            "x".repeat(2_000)
        );

        let (out, _) = with_folder_name(&src, "a");

        assert_eq!(parsed_description(&out), "Use when z. Examples:");
    }

    #[test]
    fn description_over_the_limit_without_examples_is_capped_at_1024_chars() {
        let src = format!(
            "---\nname: a\ndescription: {}\n---\nBody\n",
            "é".repeat(2_000)
        );

        let (out, _) = with_folder_name(&src, "a");

        assert_eq!(parsed_description(&out).chars().count(), 1_024);
    }

    /// A blank line inside a block scalar ended the skip, leaving the rest of
    /// the old description as stray indented lines.
    #[test]
    fn long_block_scalar_description_with_a_paragraph_break_is_replaced_whole() {
        let src = format!(
            "---\nname: a\ndescription: |\n  First.\n\n  {}\nmodel: inherit\n---\nBody\n",
            "y".repeat(1_100)
        );

        let (out, _) = with_folder_name(&src, "a");

        let (yaml, _, _) = skrills_validate::frontmatter::split_frontmatter(&out);
        let fields: serde_norway::Value = serde_norway::from_str(&yaml.unwrap()).unwrap();
        assert_eq!(fields["model"].as_str(), Some("inherit"), "{out}");
        assert!(parsed_description(&out).chars().count() <= MAX_DESCRIPTION_CHARS);
    }

    #[test]
    fn valid_description_within_the_limit_is_left_as_written() {
        let src = "---\nname: a\ndescription: 'Quoted: fine'\n---\nBody\n";

        assert_eq!(with_folder_name(src, "a").0, src);
    }
}
