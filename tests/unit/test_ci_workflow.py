"""Gates the pre-commit hook enforces must also run in CI, or a PR from a
contributor without the hook merges failures that then block everyone."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = REPO_ROOT / ".github" / "workflows"
CI_WORKFLOW = WORKFLOWS / "ci.yml"
AUDIT = WORKFLOWS / "audit.yml"
INTEGRATION = WORKFLOWS / "integration-tests.yml"


def _job(name: str, workflow: Path = CI_WORKFLOW) -> str:
    text = workflow.read_text()
    match = re.search(rf"^  {name}:\n(.*?)(?=^  [\w-]+:\n|\Z)", text, re.MULTILINE | re.DOTALL)
    assert match, f"job {name} not found in {workflow.name}"
    return match.group(1)


def _path_filter(name: str, workflow: Path = CI_WORKFLOW) -> list[str]:
    match = re.search(
        rf"^ {{12}}{name}:\n((?: {{14}}- .*\n)+)", _job("changes", workflow), re.MULTILINE
    )
    assert match, f"{name} paths filter not found in {workflow.name}"
    return re.findall(r"- '([^']+)'", match.group(1))


def test_hygiene_job_runs_markdown_lint() -> None:
    assert "run: make lint-md" in _job("hygiene-and-scripts")


def test_hygiene_job_installs_shellcheck_for_lint_shell() -> None:
    assert "shellcheck" in _job("hygiene-and-scripts")


def test_script_tests_run_when_the_validate_action_changes() -> None:
    """test_validate_skills_action.py covers the action, so editing only the
    action must run it."""
    assert ".github/actions/validate-skills/**" in _path_filter("scripts")


def test_script_tests_run_when_a_file_this_module_reads_changes() -> None:
    assert {"Cargo.toml", ".github/workflows/audit.yml"} <= set(_path_filter("scripts"))


def test_every_section_of_deny_toml_is_checked() -> None:
    """`[advisories]` denied yanked crates for months without a step that read
    it, and editing deny.toml ran nothing."""
    sections = re.findall(r"^\[(advisories|licenses|bans|sources)\]$",
                          (REPO_ROOT / "deny.toml").read_text(), re.MULTILINE)
    assert sorted(sections) == ["advisories", "bans", "licenses", "sources"]
    checked = re.findall(r"run: cargo deny check (\w+)", _job("cargo-deny", AUDIT))
    assert sorted(checked) == sorted(sections)
    assert "deny.toml" in _path_filter("rust", AUDIT)


def test_the_declared_rust_version_is_built() -> None:
    """The other jobs use the newest stable Rust, so code that needs it would
    pass them while Cargo.toml promises an older one."""
    job = _job("rust-version")
    assert 'select(.name == "skrills") | .rust_version' in job
    assert "toolchain: ${{ steps.declared.outputs.version }}" in job
    assert "cargo check --workspace --all-features --locked" in job


def test_windows_powershell_runs_the_installer() -> None:
    """install.ps1 shipped with parse errors because nothing ever ran it.
    The documented command runs `powershell` (5.1), which only Windows has."""
    job = _job("windows-installer")
    assert "runs-on: windows-latest" in job
    assert "shell: powershell" in job
    assert "run: ./scripts/test-install.ps1" in job
    assert "needs.changes.outputs.scripts == 'true'" in job
    assert "scripts/**" in _path_filter("scripts")


def test_windows_checks_that_planted_network_paths_are_not_followed() -> None:
    r"""Only Windows signs in to a server when it looks at `\\server\share`."""
    job = _job("release-build-check")
    assert "if: matrix.os == 'windows-latest'" in job
    assert "run: ./scripts/test-network-paths.ps1 target/" in job
    assert "scripts/**" in _path_filter("rust")


@pytest.mark.parametrize("suite", ["server", "subagents", "sync"])
@pytest.mark.parametrize("chosen", ["all", "server", "subagents", "sync"])
def test_dispatch_runs_only_the_chosen_suite(suite: str, chosen: str) -> None:
    """The path filter reports every file as changed on a manual run, so its
    outputs must not override the test_type choice."""
    text = INTEGRATION.read_text()
    match = re.search(rf"^  {suite}-integration-tests:\n.*?^    if: ([^\n]*)$", text, re.M | re.S)
    assert match
    condition = match.group(1)
    values = {
        "github.event_name": "workflow_dispatch",
        "github.event.inputs.test_type": chosen,
        "needs.prepare-integration-test-environment.result": "success",
        **{f"needs.integration-test-filter.outputs.{k}": "true"
           for k in ("all", "server", "subagents", "sync")},
    }
    for name in sorted(values, key=len, reverse=True):
        condition = condition.replace(name, repr(values[name]))
    condition = condition.replace("&&", " and ").replace("||", " or ")
    assert eval(condition) is (chosen in ("all", suite)), condition
