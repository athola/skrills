"""The PR dry-run must run the packaging check the release runs.

publish-crates.yml packages the whole workspace before uploading. The dry-run
used to package only leaf crates, so a green dry-run said nothing about the
release preflight (PR 254 review, S1). Both now run one command, and it skips
exactly the crates marked `publish = false` (S4). The called workflow gets only
the registry token, not every repository secret (S5).
"""

from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = REPO_ROOT / ".github" / "workflows"
PUBLISH = WORKFLOWS / "publish-crates.yml"
DRY_RUN = WORKFLOWS / "publish-dry-run.yml"
RELEASE = WORKFLOWS / "release.yml"

PACKAGE_RE = re.compile(r"^\s*(cargo package --workspace\b[^\n]*)$", re.MULTILINE)
FILTER_RE = re.compile(r"unpublished=\"\$\(cargo metadata [^|]*\|\s*jq -r '([^']+)'\)\"")


def _package_commands(path: Path) -> list[str]:
    return [cmd.strip() for cmd in PACKAGE_RE.findall(path.read_text())]


def _exclude_filter(path: Path) -> str:
    match = FILTER_RE.search(path.read_text())
    assert match, f"no unpublished-crate filter in {path.name}"
    return match.group(1)


def _run_filter(jq_filter: str, packages: list[dict]) -> list[str]:
    metadata = json.dumps({"packages": packages})
    out = subprocess.run(
        ["jq", "-r", jq_filter], input=metadata, capture_output=True, text=True, check=True
    ).stdout
    return out.split()


def test_release_preflight_packages_whole_workspace_once():
    assert len(_package_commands(PUBLISH)) == 1


def test_release_preflight_passes_the_unpublished_exclusions():
    assert _package_commands(PUBLISH) == ["cargo package --workspace ${unpublished}"]


def test_exclude_filter_selects_only_publish_false_crates():
    # cargo metadata reports `publish = false` as [], a registry list as a
    # non-empty list, and an unset or `publish = true` field as null.
    flags = _run_filter(
        _exclude_filter(PUBLISH),
        [
            {"name": "skrills-test-utils", "publish": []},
            {"name": "skrills", "publish": None},
            {"name": "skrills-snapshot", "publish": ["crates-io"]},
        ],
    )
    assert flags == ["--exclude=skrills-test-utils"]


def test_dry_run_uses_the_release_exclude_filter():
    assert _exclude_filter(DRY_RUN) == _exclude_filter(PUBLISH)


def test_dry_run_runs_the_release_packaging_command():
    (release_command,) = _package_commands(PUBLISH)
    dry_run_commands = _package_commands(DRY_RUN)
    assert dry_run_commands == [f"{release_command} --allow-dirty"]


def test_dry_run_no_longer_packages_leaf_crates_one_by_one():
    assert "leaf_crates" not in DRY_RUN.read_text()


def test_release_passes_only_the_registry_token():
    release = RELEASE.read_text()
    assert "secrets: inherit" not in release
    assert re.search(
        r"secrets:\n\s+CARGO_REGISTRY_TOKEN: \$\{\{ secrets\.CARGO_REGISTRY_TOKEN \}\}",
        release,
    )


def test_called_workflow_declares_the_registry_token_secret():
    publish = PUBLISH.read_text()
    call = re.search(r"workflow_call:\n(.*?)\n  workflow_dispatch:", publish, re.DOTALL)
    assert call, "workflow_call trigger not found"
    assert re.search(
        r"secrets:\n\s+CARGO_REGISTRY_TOKEN:\n\s+required: true", call.group(1)
    )


def test_publish_uses_the_same_toolchain_pin_as_release():
    pin_re = re.compile(r"dtolnay/rust-toolchain@([0-9a-f]{40})")
    assert set(pin_re.findall(PUBLISH.read_text())) == set(
        pin_re.findall(RELEASE.read_text())
    )


def test_publish_runs_queue_instead_of_replacing_each_other():
    # Without `queue: max` a group holds one pending run, and a newer run
    # cancels it: back-to-back backfill dispatches would drop the middle tag.
    block = re.search(r"^concurrency:\n((?:  .*\n)+)", PUBLISH.read_text(), re.MULTILINE)
    assert block, "no workflow-level concurrency block"
    assert re.search(r"^  queue: max$", block.group(1), re.MULTILINE)
    assert re.search(r"^  cancel-in-progress: false$", block.group(1), re.MULTILINE)


def test_script_tests_run_when_publish_workflows_change():
    ci = (WORKFLOWS / "ci.yml").read_text()
    scripts_filter = re.search(r"^ {12}scripts:\n((?: {14}- .*\n)+)", ci, re.MULTILINE)
    assert scripts_filter, "scripts paths filter not found in ci.yml"
    for workflow in (PUBLISH, DRY_RUN, RELEASE):
        assert f"'.github/workflows/{workflow.name}'" in scripts_filter.group(1)


def _release_step(name: str) -> str:
    match = re.search(
        rf"- name: {name}\n(?:.*\n)*?        run: \|\n((?: {{10}}.*\n|\n)+)", RELEASE.read_text()
    )
    assert match, f"{name} step not found in release.yml"
    return "\n".join(line[10:] for line in match.group(1).splitlines())


@pytest.mark.parametrize(("tag", "code"), [("v1.2.3", 0), ("v1.2.4", 1)])
def test_release_refuses_a_tag_that_does_not_match_the_crate(tmp_path: Path, tag, code):
    # Only publish-crates checked this, after the GitHub release was public
    # with binaries of the wrong version.
    cargo = tmp_path / "cargo"
    cargo.write_text(
        '#!/bin/sh\necho \'{"packages":[{"name":"other","version":"9.9.9"},'
        '{"name":"skrills","version":"1.2.3"}]}\'\n'
    )
    cargo.chmod(0o755)
    env = {"PATH": f"{tmp_path}:{os.environ['PATH']}", "TAG": tag}
    result = subprocess.run(
        ["bash", "-c", _release_step("Check tag matches crate version")],
        env=env, capture_output=True, text=True,
    )
    assert result.returncode == code, result.stderr


def test_release_checks_the_version_before_creating_the_release():
    release = RELEASE.read_text()
    assert release.index("Check tag matches crate version") < release.index("gh release create")
