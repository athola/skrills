//! Publishing: adding a release to an index.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Serialize;
use skrills_intelligence::registry::{
    fetch_commit, is_on_default_branch, is_valid_repo, IndexDocument, IndexError, RegistryIndex,
    Release, SkillContent,
};
use skrills_validate::{validate_skill, Severity, ValidationTarget};

use super::local::{check_identity, read_source};
use super::Source;

/// A checked release.
#[derive(Debug, Serialize)]
pub struct PublishReport {
    pub name: String,
    pub version: String,
    pub repo: String,
    pub path: String,
    pub commit: String,
    pub sha256: String,
    /// The marketplace the index is for.
    pub marketplace: String,
    /// GitHub `owner/name`, or the path of the index.
    pub index: String,
    /// Whether the index file was changed.
    pub written: bool,
}

/// Where a folder is in its git repository.
#[derive(Debug, PartialEq, Eq)]
struct GitPlace {
    /// `owner/name` on GitHub, when `origin` is there.
    repo: Option<String>,
    commit: String,
    path: String,
}

/// What to publish, and where.
#[derive(Debug, Clone)]
pub struct PublishRequest {
    /// The skill's folder, inside a git checkout.
    pub skill_dir: PathBuf,
    /// The index. One on GitHub is only checked against.
    pub index: Source,
    /// The skill's GitHub `owner/name`; the `origin` remote when absent.
    pub repo: Option<String>,
    /// The version; from the frontmatter, else the short commit, when absent.
    pub version: Option<String>,
    /// Check without changing the index.
    pub dry_run: bool,
    /// Write only a skill the index lists already, or one from its default
    /// repository, at a commit on the repository's default branch. For a
    /// caller that may not choose whose skills to trust.
    pub known_sources_only: bool,
}

/// Checks a skill and adds its release to an index file.
///
/// # Errors
/// The skill is not valid, not on GitHub as it is here, or clashes with the
/// index.
pub async fn publish(request: PublishRequest) -> Result<PublishReport> {
    let mut file = IndexFile::open(request.index).await?;
    let place = locate(&request.skill_dir)?;
    let repo = match request.repo.or(place.repo) {
        Some(repo) if is_valid_repo(&repo) => repo,
        Some(repo) => bail!("'{repo}' is not a GitHub owner/name"),
        None => bail!("the folder's git remote 'origin' is not on GitHub; pass --repo owner/name"),
    };
    let dir = std::path::absolute(&request.skill_dir)?;
    let writes = !request.dry_run && matches!(file.source, Source::File(_));
    if request.known_sources_only && writes {
        check_known_source(file.document.index(), &dir, &repo)?;
        super::refuse_offline(&format!("read {repo}"))?;
        if !is_on_default_branch(&repo, &place.commit).await? {
            bail!(
                "{} is not on the default branch of {repo}, so it may be from a fork. Merge it \
                 first, or the user can run `skrills publish`",
                place.commit
            );
        }
    }
    let (name, release) = add(
        &mut file.document,
        &dir,
        &repo,
        &place.path,
        &place.commit,
        request.version,
        super::download,
    )
    .await?;

    file.finish(name, repo, place.path, release, request.dry_run)
}

/// Refuses a skill whose source the index's keeper has not chosen. That a
/// listed skill keeps its source is checked when the release is added.
fn check_known_source(index: &RegistryIndex, dir: &Path, repo: &str) -> Result<()> {
    let name = folder_name(dir)?;
    let is_default = index
        .default_repo()
        .is_some_and(|default| default.eq_ignore_ascii_case(repo));
    if index.get(name).is_none() && !is_default {
        bail!(
            "'{}' does not list '{}', and {repo} is not its default repository. The user can \
             list the skill in the index, or run `skrills publish`",
            index.name(),
            name.escape_debug()
        );
    }
    Ok(())
}

fn folder_name(dir: &Path) -> Result<&str> {
    dir.file_name()
        .and_then(|n| n.to_str())
        .context("the skill's folder has no usable name")
}

/// Which listed skill to pin, and where.
#[derive(Debug, Clone)]
pub struct PinRequest {
    /// The skill's name in the index.
    pub skill: String,
    /// The index. One on GitHub is only checked against.
    pub index: Source,
    /// The full commit SHA; the newest on the default branch when absent.
    pub commit: Option<String>,
    /// The version; from the frontmatter, else the short commit, when absent.
    pub version: Option<String>,
    /// Check without changing the index.
    pub dry_run: bool,
}

/// Adds a release to a skill the index lists, from what GitHub has. For
/// skills whose keeper has no checkout of them.
///
/// # Errors
/// The skill is not listed, is not valid, or is already pinned as it is.
pub async fn pin(request: PinRequest) -> Result<PublishReport> {
    let mut file = IndexFile::open(request.index).await?;
    let name = request.skill;
    let entry = file
        .document
        .index()
        .get(&name)
        .ok_or_else(|| IndexError::UnknownSkill(name.escape_debug().to_string()))?
        .clone();
    super::refuse_offline(&format!("read {}", entry.repo))?;
    let commit = match request.commit {
        Some(commit) => commit,
        None => fetch_commit(&entry.repo).await?,
    };
    let content = super::download(entry.repo.clone(), commit.clone(), entry.path.clone()).await?;
    let (_, release) = check_release(&name, &content, &commit, request.version)?;
    if let Some(same) = entry.latest().filter(|r| r.sha256 == release.sha256) {
        bail!(
            "'{name}' is already pinned to these files, as {}",
            same.version
        );
    }
    file.document.add_release(
        &name,
        &entry.description,
        &entry.repo,
        &entry.path,
        release.clone(),
    )?;
    file.finish(name, entry.repo, entry.path, release, request.dry_run)
}

/// An index that a release is being added to.
struct IndexFile {
    source: Source,
    /// The file as it was read; `None` for one on GitHub.
    before: Option<String>,
    document: IndexDocument,
}

impl IndexFile {
    async fn open(source: Source) -> Result<Self> {
        let before = match &source {
            Source::GitHub(_) => None,
            Source::File(path) if !path.exists() => bail!(
                "there is no {}. An index starts with one line: name = \"my-skills\"",
                path.display()
            ),
            Source::File(_) => Some(source.text().await?),
        };
        let text = match &before {
            Some(text) => text.clone(),
            None => source.text().await?,
        };
        let document = IndexDocument::parse(&text).with_context(|| source.spec())?;
        Ok(Self {
            source,
            before,
            document,
        })
    }

    /// Writes the index when it is a file here, and reports.
    fn finish(
        self,
        name: String,
        repo: String,
        path: String,
        release: Release,
        dry_run: bool,
    ) -> Result<PublishReport> {
        let mut written = false;
        if let (Source::File(file), false) = (&self.source, dry_run) {
            // The checks took a download or two, and this file is edited by
            // hand.
            if std::fs::read_to_string(file).ok() != self.before {
                bail!("{} changed in the meantime; try again", file.display());
            }
            skrills_validate::autofix::write_atomically(file, &self.document.to_string())
                .with_context(|| format!("could not write {}", file.display()))?;
            written = true;
        }
        Ok(PublishReport {
            name,
            version: release.version,
            repo,
            path,
            commit: release.commit,
            sha256: release.sha256,
            marketplace: self.document.index().name().to_string(),
            index: self.source.spec(),
            written,
        })
    }
}

/// Checks a skill's files and names their release. Returns the description
/// too.
fn check_release(
    name: &str,
    content: &SkillContent,
    commit: &str,
    version: Option<String>,
) -> Result<(Option<String>, Release)> {
    let (description, own_version) = check_identity(name, content)?;
    let text = content.skill_md().context("SKILL.md is not UTF-8")?;
    let result = validate_skill(
        &Path::new(name).join("SKILL.md"),
        text,
        ValidationTarget::All,
    );
    if result.has_errors() {
        let errors = result
            .issues
            .iter()
            .filter(|i| i.severity == Severity::Error);
        let errors: Vec<String> = errors
            .map(|i| i.message.escape_debug().to_string())
            .collect();
        bail!("the skill does not validate: {}", errors.join("; "));
    }
    let release = Release {
        version: version
            .or(own_version)
            .unwrap_or_else(|| commit.chars().take(12).collect()),
        commit: commit.to_string(),
        sha256: content.digest(),
        yanked: None,
    };
    Ok((description, release))
}

/// Checks the skill in `dir` and adds it to `index`.
///
/// The files are downloaded from the commit and compared with `dir`, so an
/// edit that was not committed or not pushed cannot be published.
async fn add<D, F>(
    index: &mut IndexDocument,
    dir: &Path,
    repo: &str,
    path: &str,
    commit: &str,
    version: Option<String>,
    download: D,
) -> Result<(String, Release)>
where
    D: FnOnce(String, String, String) -> F,
    F: std::future::Future<Output = Result<SkillContent>>,
{
    let local = read_source(dir)?;
    let name = folder_name(dir)?;
    let (description, release) = check_release(name, &local, commit, version)?;
    // Before the download, which is the slow part.
    index.add_release(
        name,
        &description.context("SKILL.md has no description")?,
        repo,
        path,
        release.clone(),
    )?;
    let public = download(repo.to_string(), commit.to_string(), path.to_string())
        .await
        .with_context(|| {
            format!("the skill is not on GitHub at {repo} {commit}; push it to a public repository")
        })?;
    if public.digest() != release.sha256 {
        bail!("the folder differs from {repo} at {commit}; commit and push your changes first");
    }
    Ok((name.to_string(), release))
}

fn locate(dir: &Path) -> Result<GitPlace> {
    let git = |args: &[&str]| -> Result<String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .context("could not run git")?;
        if !output.status.success() {
            bail!(
                "git {} failed in {}: {}",
                args.join(" "),
                dir.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8(output.stdout)?
            .trim_end_matches(['\r', '\n'])
            .to_string())
    };
    let commit = git(&["rev-parse", "HEAD"])?;
    let prefix = git(&["rev-parse", "--show-prefix"])?;
    // No `origin` is fine with --repo.
    let origin = git(&["remote", "get-url", "origin"]).ok();
    Ok(GitPlace {
        repo: origin.as_deref().and_then(github_repo),
        commit,
        path: prefix.trim_end_matches('/').to_string(),
    })
}

/// `owner/name` from the URL of a GitHub remote. Whatever comes before the
/// host, which may be a token, is dropped.
fn github_repo(url: &str) -> Option<String> {
    let rest = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/').and_then(|(host, path)| {
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            is_github(host).then_some(path)
        }),
        None => url.split_once(':').and_then(|(host, path)| {
            let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
            is_github(host).then_some(path)
        }),
    }?;
    let repo = rest.trim_end_matches('/');
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    is_valid_repo(repo).then(|| repo.to_string())
}

fn is_github(host: &str) -> bool {
    host.split(':')
        .next()
        .is_some_and(|h| h.eq_ignore_ascii_case("github.com"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn block_on<T>(work: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(work)
    }

    #[test]
    fn the_repository_comes_from_any_form_of_github_remote() {
        for url in [
            "https://github.com/o/r",
            "https://github.com/o/r.git",
            "https://user:token@github.com/o/r.git",
            "git@github.com:o/r.git",
            "ssh://git@github.com:22/o/r.git/",
        ] {
            assert_eq!(github_repo(url).as_deref(), Some("o/r"), "{url}");
        }
        for url in [
            "https://gitlab.com/o/r",
            "https://github.com.evil.example/o/r",
            "https://evil.example/github.com/o/r",
            "/srv/git/r.git",
            "git@example.com:o/r.git",
        ] {
            assert_eq!(github_repo(url), None, "{url}");
        }
    }

    fn empty() -> IndexDocument {
        IndexDocument::parse("name = \"team\"").unwrap()
    }

    #[test]
    fn a_file_edited_during_the_checks_is_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("skills.toml");
        std::fs::write(&path, "name = \"team\"\n").unwrap();
        let open = || block_on(IndexFile::open(Source::File(path.clone()))).unwrap();
        let release = || Release {
            version: "1".into(),
            commit: COMMIT.into(),
            sha256: "b".repeat(64),
            yanked: None,
        };
        let add = |mut file: IndexFile| {
            file.document
                .add_release("alpha", "x", "o/r", "a", release())
                .unwrap();
            file.finish("alpha".into(), "o/r".into(), "a".into(), release(), false)
        };
        let stale = open();
        assert!(add(open()).unwrap().written);
        let error = add(stale).unwrap_err();
        assert!(
            error.to_string().contains("changed in the meantime"),
            "{error}"
        );
    }

    #[test]
    fn a_known_source_is_a_listed_skill_or_the_default_repository() {
        let index = IndexDocument::parse(
            "name = \"team\"\n[defaults]\nrepo = \"o/r\"\n\
             [skills.alpha]\ndescription = \"d\"\nrepo = \"else/where\"\npath = \"a\"\n",
        )
        .unwrap();
        let known = |name: &str, repo| {
            check_known_source(index.index(), &Path::new("/x").join(name), repo).is_ok()
        };
        assert!(known("alpha", "else/where"));
        assert!(known("new", "O/r"));
        assert!(!known("new", "else/where"));
        let bare = empty();
        assert!(check_known_source(bare.index(), Path::new("/x/new"), "o/r").is_err());
    }

    #[test]
    fn a_missing_index_says_how_to_start_one() {
        let source = Source::File("/nowhere/skills.toml".into());
        let error = block_on(IndexFile::open(source)).err().unwrap();
        assert!(error.to_string().contains("name = "), "{error}");
    }

    fn skill(frontmatter: &str) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("alpha");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: alpha\n{frontmatter}---\n# Alpha\n"),
        )
        .unwrap();
        (tmp, dir)
    }

    fn publish(index: &mut IndexDocument, dir: &Path, version: Option<&str>) -> Result<Release> {
        let served = read_source(dir)?;
        block_on(add(
            index,
            dir,
            "o/r",
            "alpha",
            COMMIT,
            version.map(String::from),
            |_, _, _| async { Ok(served) },
        ))
        .map(|(_, release)| release)
    }

    #[test]
    fn a_release_is_named_by_the_flag_then_the_skill_then_the_commit() {
        let (_tmp, dir) = skill("description: Reviews code\nversion: 1.2.0\n");
        let mut index = empty();
        assert_eq!(publish(&mut index, &dir, None).unwrap().version, "1.2.0");
        assert_eq!(publish(&mut index, &dir, Some("2")).unwrap().version, "2");
        assert!(publish(&mut index, &dir, None).is_err(), "1.2.0 exists");
        let (_, release) = index.index().resolve("alpha", None).unwrap();
        assert_eq!(release.sha256, read_source(&dir).unwrap().digest());

        let (_tmp, dir) = skill("description: Reviews code\n");
        let mut index = empty();
        assert_eq!(
            publish(&mut index, &dir, None).unwrap().version,
            "0123456789ab"
        );
    }

    #[test]
    fn a_skill_that_is_not_what_github_serves_is_refused() {
        let (_tmp, dir) = skill("description: Reviews code\n");
        let served = read_source(&dir).unwrap();
        std::fs::write(dir.join("extra.md"), "not pushed").unwrap();
        let mut index = empty();
        let error = block_on(add(
            &mut index,
            &dir,
            "o/r",
            "alpha",
            COMMIT,
            None,
            |_, _, _| async { Ok(served) },
        ))
        .unwrap_err();
        assert!(error.to_string().contains("commit and push"), "{error}");
    }

    #[test]
    fn a_skill_without_a_description_is_refused() {
        let (_tmp, dir) = skill("");
        assert!(publish(&mut empty(), &dir, None).is_err());
    }
}
