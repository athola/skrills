//! Reads an index and a skill's files from GitHub.

use std::collections::BTreeMap;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use super::content::{check_listing, is_hidden, SkillContent, SkillFile, MAX_FILE_BYTES};
use super::index::{is_valid_repo, INDEX_FILE};
use crate::github::{
    apply_github_auth, build_client, github_api_base, raw_content_base, read_body_capped,
    read_bytes_capped, HTTP_TIMEOUT, MAX_BODY_BYTES,
};

/// GitHub cuts a tree listing off near 7 MB and says so.
const MAX_TREE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Tree {
    tree: Vec<TreeEntry>,
    truncated: bool,
}

#[derive(Deserialize)]
struct TreeEntry {
    path: String,
    mode: String,
    #[serde(default)]
    size: usize,
}

/// The index file of the marketplace in GitHub repository `repo`
/// (`owner/name`), from its default branch.
///
/// # Errors
/// The repository has no index, or GitHub cannot be reached.
pub async fn fetch_index_text(repo: &str) -> Result<String> {
    check_repo(repo)?;
    let client = build_client(HTTP_TIMEOUT)?;
    let response = get(&client, raw_url(repo, "HEAD", INDEX_FILE)?)
        .await
        .with_context(|| format!("could not read {INDEX_FILE} of the marketplace {repo}"))?;
    read_body_capped(response, MAX_BODY_BYTES).await
}

/// The full SHA of the newest commit on `repo`'s default branch.
///
/// # Errors
/// The repository does not exist or is empty, or GitHub cannot be reached.
pub async fn fetch_commit(repo: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Commit {
        sha: String,
    }
    check_repo(repo)?;
    let client = build_client(HTTP_TIMEOUT)?;
    // One commit from the list: a commit asked for by name comes with its
    // whole diff.
    let url = format!("{}/repos/{repo}/commits?per_page=1", github_api_base());
    let response = get(&client, reqwest::Url::parse(&url)?)
        .await
        .with_context(|| format!("could not read the newest commit of {repo}"))?;
    let commits: Vec<Commit> =
        serde_json::from_str(&read_body_capped(response, MAX_BODY_BYTES).await?)
            .context("GitHub sent a commit list that could not be read")?;
    let commit = commits.into_iter().next();
    Ok(commit.with_context(|| format!("{repo} has no commit"))?.sha)
}

/// Whether the full SHA `commit` is on `repo`'s default branch. GitHub also
/// serves the commits of a fork, which anyone can make, under this name.
///
/// # Errors
/// The repository or commit does not exist, or GitHub cannot be reached.
pub async fn is_on_default_branch(repo: &str, commit: &str) -> Result<bool> {
    #[derive(Deserialize)]
    struct Comparison {
        status: String,
    }
    check_repo(repo)?;
    check_commit(commit)?;
    let client = build_client(HTTP_TIMEOUT)?;
    let url = format!(
        "{}/repos/{repo}/compare/HEAD...{commit}?per_page=1",
        github_api_base()
    );
    let context = || format!("could not check that {commit} is on the default branch of {repo}");
    let response = get(&client, reqwest::Url::parse(&url)?)
        .await
        .with_context(context)?;
    let comparison: Comparison =
        serde_json::from_str(&read_body_capped(response, MAX_BODY_BYTES).await?)
            .with_context(context)?;
    Ok(matches!(comparison.status.as_str(), "identical" | "behind"))
}

/// Downloads the skill in folder `path` of `repo` at the full SHA `commit`.
///
/// Compare its [`digest`](SkillContent::digest) with the index before using
/// it.
///
/// # Errors
/// The commit or folder does not exist, a file is a link or submodule, the
/// files break a [`ContentError`](super::ContentError) rule, or GitHub cannot
/// be reached.
pub async fn fetch_skill(repo: &str, commit: &str, path: &str) -> Result<SkillContent> {
    check_repo(repo)?;
    check_commit(commit)?;
    let client = build_client(HTTP_TIMEOUT)?;
    let tree_url = format!(
        "{}/repos/{repo}/git/trees/{commit}?recursive=1",
        github_api_base()
    );
    let response = get(&client, reqwest::Url::parse(&tree_url)?)
        .await
        .with_context(|| format!("could not list {repo} at {commit}"))?;
    let tree: Tree = serde_json::from_str(&read_body_capped(response, MAX_TREE_BYTES).await?)
        .context("GitHub sent a file listing that could not be read")?;
    if tree.truncated {
        bail!("{repo} has too many files for GitHub to list in full");
    }

    let listed = files_under(&tree, path)?;
    // Before the first download, so an oversized skill costs one request.
    check_listing(listed.iter().map(|(name, entry)| (*name, entry.size)))?;

    let mut files = BTreeMap::new();
    for (name, entry) in listed {
        let response = get(&client, raw_url(repo, commit, &entry.path)?)
            .await
            .with_context(|| format!("could not download {name}"))?;
        let bytes = read_bytes_capped(response, MAX_FILE_BYTES)
            .await
            .with_context(|| format!("could not download {name}"))?;
        let executable = entry.mode == "100755";
        files.insert(name.to_string(), SkillFile { bytes, executable });
    }
    Ok(SkillContent::new(files)?)
}

fn check_commit(commit: &str) -> Result<()> {
    if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("'{}' is not a full commit SHA", commit.escape_debug());
    }
    Ok(())
}

/// The files below `folder` that are not hidden, with paths relative to it.
fn files_under<'a>(tree: &'a Tree, folder: &str) -> Result<Vec<(&'a str, &'a TreeEntry)>> {
    let prefix = if folder.is_empty() {
        String::new()
    } else {
        format!("{folder}/")
    };
    let mut files = Vec::new();
    for entry in &tree.tree {
        let Some(name) = entry.path.strip_prefix(&prefix) else {
            continue;
        };
        if is_hidden(name) {
            continue;
        }
        match entry.mode.as_str() {
            "040000" => {}
            "100644" | "100755" => files.push((name, entry)),
            "120000" => bail!(
                "'{}' is a link, which a registry skill may not have",
                name.escape_debug()
            ),
            "160000" => bail!(
                "'{}' is a submodule, which a registry skill may not have",
                name.escape_debug()
            ),
            other => bail!(
                "'{}' has the unknown mode {}",
                name.escape_debug(),
                other.escape_debug()
            ),
        }
    }
    Ok(files)
}

fn check_repo(repo: &str) -> Result<()> {
    if !is_valid_repo(repo) {
        bail!("'{}' is not a GitHub owner/name", repo.escape_debug());
    }
    Ok(())
}

/// The raw URL of a file. Each part is escaped, so a `#` or `%` in a name
/// stays part of the name.
fn raw_url(repo: &str, revision: &str, path: &str) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(&raw_content_base())?;
    url.path_segments_mut()
        .map_err(|()| anyhow::anyhow!("the raw content host cannot hold a path"))?
        .pop_if_empty()
        .extend(repo.split('/'))
        .push(revision)
        .extend(path.split('/'));
    Ok(url)
}

async fn get(client: &reqwest::Client, url: reqwest::Url) -> Result<reqwest::Response> {
    let response = apply_github_auth(client.get(url)).send().await?;
    if !response.status().is_success() {
        return Err(crate::IntelligenceError::FetchFailed {
            status: response.status().as_u16(),
        }
        .into());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use serial_test::serial;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    async fn github() -> (MockServer, [skrills_test_utils::EnvVarGuard; 3]) {
        let server = MockServer::start().await;
        let guards = [
            skrills_test_utils::set_env_var("GITHUB_API_BASE_URL", Some(&server.uri())),
            skrills_test_utils::set_env_var("GITHUB_RAW_BASE_URL", Some(&server.uri())),
            skrills_test_utils::set_env_var("GITHUB_TOKEN", None),
        ];
        (server, guards)
    }

    async fn serve(server: &MockServer, at: &str, body: impl Into<Vec<u8>>) {
        Mock::given(method("GET"))
            .and(path(at))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
            .mount(server)
            .await;
    }

    async fn serve_tree(server: &MockServer, entries: serde_json::Value, truncated: bool) {
        let body = json!({"sha": SHA, "tree": entries, "truncated": truncated});
        serve(
            server,
            &format!("/repos/o/r/git/trees/{SHA}"),
            body.to_string(),
        )
        .await;
    }

    fn blob(path: &str, mode: &str, size: usize) -> serde_json::Value {
        json!({"path": path, "mode": mode, "type": "blob", "size": size})
    }

    #[tokio::test]
    #[serial]
    async fn a_skill_is_its_folder_and_nothing_beside_it() {
        let (server, _guards) = github().await;
        serve_tree(
            &server,
            json!([
                {"path": "skills", "mode": "040000", "type": "tree"},
                blob("README.md", "100644", 1),
                blob("skills/a/SKILL.md", "100644", 5),
                blob("skills/a/bin/50% #1.sh", "100755", 3),
                blob("skills/ab/SKILL.md", "100644", 1),
                blob("skills/link", "120000", 1),
            ]),
            false,
        )
        .await;
        serve(&server, &format!("/o/r/{SHA}/skills/a/SKILL.md"), "hello").await;
        serve(
            &server,
            &format!("/o/r/{SHA}/skills/a/bin/50%25%20%231.sh"),
            vec![0xff, 0, 1],
        )
        .await;

        let skill = fetch_skill("o/r", SHA, "skills/a").await.unwrap();

        assert_eq!(
            skill.files().keys().collect::<Vec<_>>(),
            ["SKILL.md", "bin/50% #1.sh"]
        );
        let script = &skill.files()["bin/50% #1.sh"];
        assert_eq!(script.bytes, [0xff, 0, 1], "bytes are kept as they are");
        assert!(script.executable);
        assert_eq!(skill.skill_md(), Some("hello"));
    }

    #[tokio::test]
    #[serial]
    async fn a_listing_that_cannot_be_trusted_downloads_nothing() {
        let too_large = 2 * MAX_FILE_BYTES;
        for (entries, truncated, reason) in [
            (
                json!([blob("a/SKILL.md", "100644", 1)]),
                true,
                "too many files",
            ),
            (
                json!([blob("a/SKILL.md", "100644", 1), blob("a/x", "120000", 1)]),
                false,
                "is a link",
            ),
            (
                json!([blob("a/SKILL.md", "100644", 1), blob("a/m", "160000", 0)]),
                false,
                "is a submodule",
            ),
            (
                json!([blob("a/SKILL.md", "100644", 1), blob("a/../x", "100644", 1)]),
                false,
                "unusable path",
            ),
            (
                json!([blob("a/SKILL.md", "100644", too_large)]),
                false,
                "larger than",
            ),
            (
                json!([blob("b/SKILL.md", "100644", 1)]),
                false,
                "no SKILL.md",
            ),
        ] {
            let (server, _guards) = github().await;
            serve_tree(&server, entries, truncated).await;
            let error = fetch_skill("o/r", SHA, "a").await.unwrap_err();
            assert!(format!("{error:#}").contains(reason), "{reason}: {error:#}");
            assert_eq!(
                server.received_requests().await.unwrap().len(),
                1,
                "{reason}"
            );
        }
    }

    /// A repository that is one skill has `.gitignore` and the like.
    #[tokio::test]
    #[serial]
    async fn a_skill_can_be_a_whole_repository() {
        let (server, _guards) = github().await;
        serve_tree(
            &server,
            json!([
                blob(".gitignore", "100644", 1),
                blob(".github/workflows/ci.yml", "100644", 1),
                blob("SKILL.md", "100644", 5),
            ]),
            false,
        )
        .await;
        serve(&server, &format!("/o/r/{SHA}/SKILL.md"), "hello").await;
        let skill = fetch_skill("o/r", SHA, "").await.unwrap();
        assert_eq!(skill.files().keys().collect::<Vec<_>>(), ["SKILL.md"]);
    }

    /// A listing can say 1 byte and the download send more.
    #[tokio::test]
    #[serial]
    async fn a_file_larger_than_its_listing_says_is_still_capped() {
        let (server, _guards) = github().await;
        serve_tree(&server, json!([blob("SKILL.md", "100644", 1)]), false).await;
        serve(
            &server,
            &format!("/o/r/{SHA}/SKILL.md"),
            vec![b'a'; MAX_FILE_BYTES + 1],
        )
        .await;
        let error = fetch_skill("o/r", SHA, "").await.unwrap_err();
        assert!(format!("{error:#}").contains("limit"), "{error:#}");
    }

    #[tokio::test]
    #[serial]
    async fn a_branch_or_an_odd_repository_makes_no_request() {
        let (server, _guards) = github().await;
        assert!(fetch_skill("o/r", "main", "a").await.is_err());
        assert!(fetch_skill("o/../r", SHA, "a").await.is_err());
        assert!(fetch_index_text("https://example.com").await.is_err());
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    #[serial]
    async fn the_index_comes_from_the_default_branch() {
        let (server, _guards) = github().await;
        let text = "name = \"team\"\n";
        serve(&server, "/o/index/HEAD/skills.toml", text).await;

        assert_eq!(fetch_index_text("o/index").await.unwrap(), text);
        let missing = fetch_index_text("o/other").await.unwrap_err();
        assert!(format!("{missing:#}").contains("o/other"), "{missing:#}");
    }

    #[tokio::test]
    #[serial]
    async fn only_a_commit_the_default_branch_contains_is_on_it() {
        for (status, expected) in [
            ("identical", true),
            ("behind", true),
            ("ahead", false),
            ("diverged", false),
        ] {
            let (server, _guards) = github().await;
            let at = format!("/repos/o/r/compare/HEAD...{SHA}");
            serve(&server, &at, json!({"status": status}).to_string()).await;
            let on_it = is_on_default_branch("o/r", SHA).await.unwrap();
            assert_eq!(on_it, expected, "{status}");
            assert!(is_on_default_branch("o/unknown", SHA).await.is_err());
        }
    }

    #[tokio::test]
    #[serial]
    async fn the_newest_commit_is_the_first_listed() {
        let (server, _guards) = github().await;
        serve(
            &server,
            "/repos/o/r/commits",
            json!([{"sha": SHA, "commit": {}}]).to_string(),
        )
        .await;
        serve(&server, "/repos/o/empty/commits", "[]").await;
        assert_eq!(fetch_commit("o/r").await.unwrap(), SHA);
        assert!(fetch_commit("o/empty").await.is_err());
    }
}
