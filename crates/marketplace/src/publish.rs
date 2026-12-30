//! Publishing: adding a release to an index.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Serialize;
use skrills_intelligence::registry::{is_valid_repo, RegistryIndex, Release, SkillContent};
use skrills_validate::{validate_skill, ValidationTarget};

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
    pub registry: String,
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
    pub registry: Source,
    /// The skill's GitHub `owner/name`; the `origin` remote when absent.
    pub repo: Option<String>,
    /// The version; from the frontmatter, else the short commit, when absent.
    pub version: Option<String>,
    /// Check without changing the index.
    pub dry_run: bool,
}

/// Checks a skill and adds its release to an index file.
///
/// # Errors
/// The skill is not valid, not on GitHub as it is here, or clashes with the
/// index.
pub async fn publish(request: PublishRequest) -> Result<PublishReport> {
    let source = request.registry;
    let mut index = match &source {
        // The first release starts the index.
        Source::File(path) if !path.exists() => RegistryIndex::default(),
        source => source.load().await?,
    };
    let place = locate(&request.skill_dir)?;
    let repo = match request.repo.or(place.repo) {
        Some(repo) if is_valid_repo(&repo) => repo,
        Some(repo) => bail!("'{repo}' is not a GitHub owner/name"),
        None => bail!("the folder's git remote 'origin' is not on GitHub; pass --repo owner/name"),
    };
    let dir = std::path::absolute(&request.skill_dir)?;
    let (name, release) = add(
        &mut index,
        &dir,
        &repo,
        &place.path,
        &place.commit,
        request.version,
        super::download,
    )
    .await?;

    let written = match &source {
        Source::File(path) if !request.dry_run => {
            skrills_validate::autofix::write_atomically(path, &index.to_json())
                .with_context(|| format!("could not write {}", path.display()))?;
            true
        }
        _ => false,
    };
    Ok(PublishReport {
        name,
        version: release.version,
        repo,
        path: place.path,
        commit: release.commit,
        sha256: release.sha256,
        registry: source.spec(),
        written,
    })
}

/// Checks the skill in `dir` and adds it to `index`.
///
/// The files are downloaded from the commit and compared with `dir`, so an
/// edit that was not committed or not pushed cannot be published.
async fn add<D, F>(
    index: &mut RegistryIndex,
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
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .context("the skill's folder has no usable name")?;
    let (description, own_version) = check_identity(name, &local)?;
    let text = local.skill_md().context("SKILL.md is not UTF-8")?;
    let result = validate_skill(&dir.join("SKILL.md"), text, ValidationTarget::All);
    if result.has_errors() {
        bail!("the skill does not validate; run `skrills validate --skill-dir` on it for details");
    }
    let release = Release {
        version: version
            .or(own_version)
            .unwrap_or_else(|| commit.chars().take(12).collect()),
        commit: commit.to_string(),
        sha256: local.digest(),
        yanked: None,
    };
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

    fn publish(index: &mut RegistryIndex, dir: &Path, version: Option<&str>) -> Result<Release> {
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
        let mut index = RegistryIndex::default();
        assert_eq!(publish(&mut index, &dir, None).unwrap().version, "1.2.0");
        assert_eq!(publish(&mut index, &dir, Some("2")).unwrap().version, "2");
        assert!(publish(&mut index, &dir, None).is_err(), "1.2.0 exists");
        let (_, release) = index.resolve("alpha", None).unwrap();
        assert_eq!(release.sha256, read_source(&dir).unwrap().digest());

        let (_tmp, dir) = skill("description: Reviews code\n");
        let mut index = RegistryIndex::default();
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
        let mut index = RegistryIndex::default();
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
        assert!(publish(&mut RegistryIndex::default(), &dir, None).is_err());
    }
}
