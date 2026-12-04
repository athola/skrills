//! Skill writes and the frontmatter Cursor needs.

use super::*;

/// The manifest is written under the sanitized plugin name while the skill
/// body used the raw one, so any plugin name the sanitizer rewrites put the
/// two in different directories and Cursor found a plugin with no skills.
#[test]
fn write_skills_puts_manifest_and_skill_in_the_same_plugin_dir() {
    let tmp = TempDir::new().unwrap();
    let mut skill = make_skill_with_frontmatter("deep-work");
    skill.plugin_origin = Some(crate::common::PluginOrigin {
        plugin_name: "my.plugin".to_string(),
        publisher: "market".to_string(),
        version: "1.0.0".to_string(),
    });

    super::skills::write_skills(tmp.path(), &[skill]).unwrap();

    let local = tmp.path().join("plugins/local");
    let manifest_dirs: Vec<_> = std::fs::read_dir(&local)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect();
    assert_eq!(
        manifest_dirs.len(),
        1,
        "manifest and skill body should share one plugin directory, got {manifest_dirs:?}"
    );
    let plugin_dir = local.join(&manifest_dirs[0]);
    assert!(
        plugin_dir.join(".cursor-plugin/plugin.json").exists(),
        "manifest missing from {}",
        plugin_dir.display()
    );
    assert!(
        plugin_dir.join("skills/deep-work/SKILL.md").exists(),
        "skill body missing from {}",
        plugin_dir.display()
    );
}

/// A plugin name is upstream metadata, so it must not be able to steer a write
/// out of `plugins/local/`.
#[test]
fn write_skills_refuses_traversal_in_plugin_name() {
    let tmp = TempDir::new().unwrap();
    let mut skill = make_skill_with_frontmatter("deep-work");
    skill.plugin_origin = Some(crate::common::PluginOrigin {
        plugin_name: "../../escaped".to_string(),
        publisher: "market".to_string(),
        version: "1.0.0".to_string(),
    });

    super::skills::write_skills(tmp.path(), &[skill]).unwrap();

    // `plugins/local/../../escaped` resolves to `<root>/escaped`: inside the
    // temp dir, but outside the directory the adapter is allowed to write.
    assert!(
        !tmp.path().join("escaped").exists(),
        "plugin name must not escape plugins/local"
    );
    // A sanitizer that returned an empty string, or one that dropped the skill,
    // would also leave `<root>/escaped` absent, so name the destination.
    let plugin_dir = tmp.path().join("plugins/local/escaped");
    assert!(
        plugin_dir.join("skills/deep-work/SKILL.md").exists(),
        "the skill body belongs in {}",
        plugin_dir.display()
    );
    assert!(
        plugin_dir.join(".cursor-plugin/plugin.json").exists(),
        "the manifest belongs beside it in {}",
        plugin_dir.display()
    );
}

fn make_skill_with_modules(name: &str) -> Command {
    let mut cmd = make_skill_with_frontmatter(name);
    cmd.modules = vec![ModuleFile {
        relative_path: std::path::PathBuf::from("modules/helper.md"),
        content: b"# Helper\n\nHelper content.\n".to_vec(),
        hash: "module-hash".to_string(),
    }];
    cmd
}

fn yaml_str<'a>(fields: &'a serde_norway::Mapping, key: &str) -> Option<&'a str> {
    fields.get(key).and_then(|v| v.as_str())
}

/// Cursor loads a skill only when SKILL.md has `name` and `description`
/// frontmatter (cursor.com/docs/context/skills); 0.9.0 stripped it, so every
/// flat-synced skill was written in a form Cursor does not load.
#[test]
fn write_skills_keeps_name_and_description_frontmatter() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let skills = vec![make_skill_with_frontmatter("test-skill")];
    let report = adapter.write_skills(&skills).unwrap();
    assert_eq!(report.written, 1);

    let read_back = as_written(adapter.read_skills().unwrap());
    assert_eq!(read_back.len(), 1);
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (fields, body) = cursor_skill_frontmatter(&content);
    assert_eq!(yaml_str(&fields, "name"), Some("test-skill"), "{content}");
    assert_eq!(
        yaml_str(&fields, "description"),
        Some("A test skill"),
        "{content}"
    );
    assert!(body.contains("# test-skill Skill"), "{content}");
    assert_eq!(content.matches("A test skill").count(), 1, "{content}");
}

/// Cursor requires `name` to equal the skill's folder name.
#[test]
fn write_skills_sets_name_to_the_folder_name() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "---\nname: Deep Work Helper\ndescription: Focus\n---\n\n# Body\n";
    adapter
        .write_skills(&[make_command("Deep_Work", content)])
        .unwrap();

    let on_disk = std::fs::read_to_string(tmp.path().join("skills/deep-work/SKILL.md")).unwrap();
    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    assert_eq!(yaml_str(&fields, "name"), Some("deep-work"), "{on_disk}");
}

#[test]
fn write_skills_keeps_disable_model_invocation() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content =
        "---\nname: manual\ndescription: Run by hand\ndisable-model-invocation: true\n---\n\n# Body\n";
    adapter
        .write_skills(&[make_command("manual", content)])
        .unwrap();

    let on_disk = std::fs::read_to_string(tmp.path().join("skills/manual/SKILL.md")).unwrap();
    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    assert_eq!(
        fields
            .get("disable-model-invocation")
            .and_then(|v| v.as_bool()),
        Some(true),
        "{on_disk}"
    );
}

/// A description YAML would read as a flow sequence, alias or mapping must
/// still come back as the same string.
#[test]
fn write_skills_quotes_a_description_yaml_would_misread() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let description = "[draft] *Use when*: the \"plan\" is #1";
    let content = format!(
        "---\nname: tricky\ndescription: '{}'\n---\n\n# Body\n",
        description.replace('\'', "''")
    );
    adapter
        .write_skills(&[make_command("tricky", &content)])
        .unwrap();

    let on_disk = std::fs::read_to_string(tmp.path().join("skills/tricky/SKILL.md")).unwrap();
    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    assert_eq!(
        yaml_str(&fields, "description"),
        Some(description),
        "{on_disk}"
    );
}

/// A dry run must show the same notice, so it can be fixed before writing.
#[test]
fn preview_skills_asks_for_a_missing_description_too() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let report = adapter
        .preview_skills(&[make_command("bare", "# Report\n")])
        .unwrap();

    assert_eq!(report.action_needed.len(), 1, "{report:?}");
    assert!(!tmp.path().join("skills/bare").exists());
}

/// Cursor reports a description over 1,024 characters and skips the skill.
#[test]
fn write_skills_caps_a_description_cursor_would_reject_as_too_long() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let content = format!(
        "---\nname: long\ndescription: {}\n---\n\n# Body\n",
        "a".repeat(2_269)
    );

    adapter
        .write_skills(&[make_command("long", &content)])
        .unwrap();

    let on_disk = std::fs::read_to_string(tmp.path().join("skills/long/SKILL.md")).unwrap();
    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    let written = yaml_str(&fields, "description").unwrap();
    assert_eq!(written.chars().count(), 1_024, "{on_disk}");
}

#[test]
fn write_skills_without_a_description_asks_for_one_at_its_source() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "---\nname: bare\n---\n\n# Body\n";
    let bare = make_command("bare", content);
    let source = bare.source_path.display().to_string();
    let report = adapter.write_skills(&[bare]).unwrap();

    assert_eq!(report.written, 1);
    assert_eq!(report.action_needed.len(), 1, "{report:?}");
    let notice = &report.action_needed[0];
    assert!(
        notice.contains(&source) && notice.contains("`description`"),
        "{notice}"
    );
    assert!(notice.contains("sync again"), "{notice}");
    let on_disk = std::fs::read_to_string(tmp.path().join("skills/bare/SKILL.md")).unwrap();
    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    assert_eq!(yaml_str(&fields, "name"), Some("bare"), "{on_disk}");
}

/// Cursor loads a skill only when `name` matches its folder and it has a
/// description, so a source with no frontmatter used to be written as a skill
/// Cursor silently ignores.
#[test]
fn write_skills_gives_a_skill_without_frontmatter_a_name_and_asks_for_a_description() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let report = adapter
        .write_skills(&[make_command("plain", "# Plain\nbody\n")])
        .unwrap();

    assert_eq!(report.written, 1);
    assert!(
        report
            .action_needed
            .iter()
            .any(|w| w.contains("plain") && w.contains("description")),
        "{report:?}"
    );
    let on_disk = std::fs::read_to_string(tmp.path().join("skills/plain/SKILL.md")).unwrap();
    let (fields, body) = cursor_skill_frontmatter(&on_disk);
    assert_eq!(yaml_str(&fields, "name"), Some("plain"), "{on_disk}");
    assert!(body.contains("# Plain"), "{on_disk}");
}

#[test]
fn skills_model_hint_follows_the_frontmatter() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "---\nname: paradigms\ndescription: Compare architecture patterns\nmodel_hint: standard\n---\n\n# Paradigms\n\nContent.\n";
    let skills = vec![make_command("paradigms", content)];

    let report = adapter.write_skills(&skills).unwrap();
    assert_eq!(report.written, 1);

    let read_back = as_written(adapter.read_skills().unwrap());
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (fields, body) = cursor_skill_frontmatter(&content);
    assert_eq!(
        yaml_str(&fields, "description"),
        Some("Compare architecture patterns")
    );
    assert!(
        body.trim_start()
            .starts_with("<!-- model_hint: standard -->\n"),
        "Model hint should open the body, got: {content}"
    );
}

#[test]
fn skills_description_strips_yaml_quotes() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content =
        "---\nname: quoted\ndescription: \"A quoted description\"\n---\n\n# Body\n\nContent.\n";
    let skills = vec![make_command("quoted", content)];

    adapter.write_skills(&skills).unwrap();
    let read_back = as_written(adapter.read_skills().unwrap());
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (fields, _) = cursor_skill_frontmatter(&content);
    assert_eq!(
        yaml_str(&fields, "description"),
        Some("A quoted description"),
        "{content}"
    );
}

#[test]
fn skills_block_scalar_description() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "---\nname: research\ndescription: >-\n  Search GitHub for implementations.\n  Use when the user wants code.\nversion: 1.0\n---\n\n# Body\n";
    let skills = vec![make_command("research", content)];

    adapter.write_skills(&skills).unwrap();
    let read_back = as_written(adapter.read_skills().unwrap());
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (fields, _) = cursor_skill_frontmatter(&content);
    assert_eq!(
        yaml_str(&fields, "description"),
        Some("Search GitHub for implementations. Use when the user wants code."),
        "{content}"
    );
}

#[test]
fn skills_single_quoted_description() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content =
        "---\nname: single-q\ndescription: 'A single-quoted desc'\n---\n\n# Body\n\nContent.\n";
    let skills = vec![make_command("single-q", content)];

    adapter.write_skills(&skills).unwrap();
    let read_back = as_written(adapter.read_skills().unwrap());
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (fields, _) = cursor_skill_frontmatter(&content);
    assert_eq!(
        yaml_str(&fields, "description"),
        Some("A single-quoted desc"),
        "{content}"
    );
}

#[test]
fn skills_description_only_no_model_hint() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content =
        "---\nname: plain\ndescription: Just a description\n---\n\n# Content\n\nBody here.\n";
    let skills = vec![make_command("plain", content)];

    adapter.write_skills(&skills).unwrap();
    let read_back = as_written(adapter.read_skills().unwrap());
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (_, body) = cursor_skill_frontmatter(&content);
    assert!(
        !content.contains("model_hint"),
        "No model_hint comment when field is absent"
    );
    assert!(
        body.trim_start().starts_with("# Content"),
        "Body should follow the frontmatter, got: {content}"
    );
}

#[test]
fn skills_model_hint_only_no_description() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "---\nname: hinted\nmodel_hint: fast\n---\n\n# Content\n\nBody here.\n";
    let skills = vec![make_command("hinted", content)];

    adapter.write_skills(&skills).unwrap();
    let read_back = as_written(adapter.read_skills().unwrap());
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (_, body) = cursor_skill_frontmatter(&content);
    assert!(
        body.trim_start().starts_with("<!-- model_hint: fast -->\n"),
        "Model hint should open the body when no description, got: {content}"
    );
}

#[test]
fn skills_multiline_quoted_description() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "---\nname: modular-monolith\ndescription: 'Single deployable with enforced module\n  boundaries for team autonomy.'\n---\n\n# Content\n";
    let skills = vec![make_command("modular-monolith", content)];

    adapter.write_skills(&skills).unwrap();
    let read_back = as_written(adapter.read_skills().unwrap());
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (fields, _) = cursor_skill_frontmatter(&content);
    assert_eq!(
        yaml_str(&fields, "description"),
        Some("Single deployable with enforced module boundaries for team autonomy."),
        "{content}"
    );
}

#[test]
fn skills_preserve_modules() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let skills = vec![make_skill_with_modules("modular-skill")];
    let report = adapter.write_skills(&skills).unwrap();
    assert_eq!(report.written, 1);

    // Verify module file was written
    let module_path = tmp.path().join("skills/modular-skill/modules/helper.md");
    assert!(module_path.exists());
}

#[test]
fn skills_empty_directory() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let skills = adapter.read_skills().unwrap();
    assert!(skills.is_empty());
}

#[test]
fn skills_frontmatter_only_content_preserves_description() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    // Skill with frontmatter but no body content
    let content = "---\nname: empty-body\ndescription: Has no body\n---\n";
    let skills = vec![make_command("empty-body", content)];

    let report = adapter.write_skills(&skills).unwrap();
    assert_eq!(report.written, 1);

    let read_back = as_written(adapter.read_skills().unwrap());
    assert_eq!(read_back.len(), 1);
    let content = String::from_utf8_lossy(&read_back[0].content);
    let (fields, _) = cursor_skill_frontmatter(&content);
    assert_eq!(
        yaml_str(&fields, "description"),
        Some("Has no body"),
        "{content}"
    );
}

/// A skill without frontmatter is not in Cursor format (Cursor needs `name`),
/// so it gains a `name` line; its body is kept exactly.
#[test]
fn skills_no_frontmatter_keeps_the_body_verbatim() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "# My Skill\n\nDo the thing.\n";
    let skills = vec![make_command("plain-skill", content)];

    let report = adapter.write_skills(&skills).unwrap();
    assert_eq!(report.written, 1);

    let read_back = adapter.read_skills().unwrap();
    assert_eq!(read_back.len(), 1);
    let text = String::from_utf8_lossy(&read_back[0].content);
    let (fields, body) = cursor_skill_frontmatter(&text);
    assert_eq!(yaml_str(&fields, "name"), Some("plain-skill"), "{text}");
    assert_eq!(
        body.trim_start_matches('\n'),
        content,
        "the body without frontmatter should be preserved exactly"
    );
}

#[test]
fn skills_module_path_traversal_blocked() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let mut skill = make_skill_with_frontmatter("safe-skill");
    // Use ../malicious.md, the parent (.../skills/) exists after skill dir is created,
    // so is_path_contained can canonicalize the parent and detect the escape.
    skill.modules = vec![ModuleFile {
        relative_path: std::path::PathBuf::from("../malicious.md"),
        content: b"should not be written".to_vec(),
        hash: "bad-hash".to_string(),
    }];

    let skills = vec![skill];
    let report = adapter.write_skills(&skills).unwrap();
    assert_eq!(report.written, 1);

    // The malicious module should NOT be written outside the skill directory
    let malicious_path = tmp.path().join("skills/malicious.md");
    assert!(!malicious_path.exists(), "Path traversal should be blocked");
}

#[test]
fn skills_hidden_directories_skipped_on_read() {
    let tmp = TempDir::new().unwrap();
    let skills_dir = tmp.path().join("skills");

    // Create a hidden skill directory
    std::fs::create_dir_all(skills_dir.join(".hidden-skill")).unwrap();
    std::fs::write(
        skills_dir.join(".hidden-skill/SKILL.md"),
        "# Hidden\n\nShould be skipped.\n",
    )
    .unwrap();

    // Create a visible skill directory
    std::fs::create_dir_all(skills_dir.join("visible-skill")).unwrap();
    std::fs::write(
        skills_dir.join("visible-skill/SKILL.md"),
        "# Visible\n\nShould be found.\n",
    )
    .unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let skills = adapter.read_skills().unwrap();
    assert_eq!(skills.len(), 1, "Hidden directories should be skipped");
    assert_eq!(skills[0].name, "visible-skill");
}

#[test]
fn skills_empty_list_writes_nothing() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let report = adapter.write_skills(&[]).unwrap();
    assert_eq!(report.written, 0);
    assert!(!tmp.path().join("skills").exists());
}

#[test]
fn skills_directories_without_skill_md_skipped() {
    let tmp = TempDir::new().unwrap();
    let skills_dir = tmp.path().join("skills");

    // Directory with SKILL.md
    std::fs::create_dir_all(skills_dir.join("valid-skill")).unwrap();
    std::fs::write(skills_dir.join("valid-skill/SKILL.md"), "# Valid Skill\n").unwrap();

    // Directory without SKILL.md (just loose files)
    std::fs::create_dir_all(skills_dir.join("no-skill-md")).unwrap();
    std::fs::write(skills_dir.join("no-skill-md/README.md"), "# Not a skill\n").unwrap();

    // Regular file at skills root (not a directory)
    std::fs::write(skills_dir.join("stray-file.md"), "# Stray\n").unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let skills = adapter.read_skills().unwrap();
    assert_eq!(
        skills.len(),
        1,
        "only directories with SKILL.md should be read"
    );
    assert_eq!(skills[0].name, "valid-skill");
}

#[test]
fn skills_model_hint_injected_as_comment() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content =
        "---\nname: smart-skill\nmodel_hint: opus\n---\n\n# Smart Skill\n\nDo things smartly.\n";
    let skills = vec![make_command("smart-skill", content)];
    adapter.write_skills(&skills).unwrap();

    let read_back = as_written(adapter.read_skills().unwrap());
    let body = String::from_utf8_lossy(&read_back[0].content);
    assert!(
        body.contains("<!-- model_hint: opus -->"),
        "model_hint should be injected as HTML comment, got: {}",
        body
    );
}

/// A plugin skill in a Claude cache under `root`, with its manifest.
fn cached_plugin_skill(claude_root: &std::path::Path, version: &str) -> Command {
    let version_dir = claude_root.join(format!("plugins/cache/market/my-plugin/{version}"));
    std::fs::create_dir_all(version_dir.join(".claude-plugin")).unwrap();
    std::fs::write(
        version_dir.join(".claude-plugin/plugin.json"),
        format!("{{\"name\": \"my-plugin\", \"version\": \"{version}\"}}"),
    )
    .unwrap();
    let mut skill = make_skill_with_frontmatter("deep-work");
    skill.source_path = version_dir.join("skills/deep-work/SKILL.md");
    skill.plugin_origin = Some(crate::common::PluginOrigin {
        plugin_name: "my-plugin".to_string(),
        publisher: "market".to_string(),
        version: version.to_string(),
    });
    skill
}

/// The manifest was looked up in the real `~/.claude`, whatever the source
/// root was, and written once and never updated after a version bump.
#[test]
fn write_skills_takes_the_plugin_manifest_from_the_skills_own_cache_and_refreshes_it() {
    let tmp = TempDir::new().unwrap();
    let claude = tmp.path().join("claude");
    let cursor = tmp.path().join("cursor");
    let manifest = cursor.join("plugins/local/my-plugin/.cursor-plugin/plugin.json");

    super::skills::write_skills(&cursor, &[cached_plugin_skill(&claude, "1.0.0")]).unwrap();
    assert!(std::fs::read_to_string(&manifest)
        .unwrap()
        .contains("1.0.0"));

    super::skills::write_skills(&cursor, &[cached_plugin_skill(&claude, "2.0.0")]).unwrap();
    assert!(
        std::fs::read_to_string(&manifest)
            .unwrap()
            .contains("2.0.0"),
        "{}",
        std::fs::read_to_string(&manifest).unwrap()
    );
}

/// A symlinked plugin directory (a dev checkout) got the manifest written into
/// its target before the skill writer refused the link.
#[cfg(unix)]
#[test]
fn write_skills_writes_no_manifest_through_a_symlinked_plugin_dir() {
    let tmp = TempDir::new().unwrap();
    let cursor = tmp.path().join("cursor");
    let checkout = tmp.path().join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::create_dir_all(cursor.join("plugins/local")).unwrap();
    std::os::unix::fs::symlink(&checkout, cursor.join("plugins/local/my-plugin")).unwrap();

    super::skills::write_skills(
        &cursor,
        &[cached_plugin_skill(&tmp.path().join("claude"), "1.0.0")],
    )
    .unwrap();

    assert!(!checkout.join(".cursor-plugin").exists());
}
