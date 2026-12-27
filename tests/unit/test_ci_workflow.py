"""Gates the pre-commit hook enforces must also run in CI, or a PR from a
contributor without the hook merges failures that then block everyone."""

from __future__ import annotations

import re
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = REPO_ROOT / ".github" / "workflows"
CI_WORKFLOW = WORKFLOWS / "ci.yml"
INTEGRATION = WORKFLOWS / "integration-tests.yml"


def _job(name: str) -> str:
    text = CI_WORKFLOW.read_text()
    match = re.search(rf"^  {name}:\n(.*?)(?=^  [\w-]+:\n|\Z)", text, re.MULTILINE | re.DOTALL)
    assert match, f"job {name} not found in ci.yml"
    return match.group(1)


def test_hygiene_job_runs_markdown_lint() -> None:
    assert "run: make lint-md" in _job("hygiene-and-scripts")


def test_hygiene_job_installs_shellcheck_for_lint_shell() -> None:
    assert "shellcheck" in _job("hygiene-and-scripts")


def test_script_tests_run_when_the_validate_action_changes() -> None:
    """test_validate_skills_action.py covers the action, so editing only the
    action must run it."""
    filters = re.search(r"^ {12}scripts:\n((?: {14}- .*\n)+)", _job("changes"), re.MULTILINE)
    assert filters, "scripts paths filter not found in ci.yml"
    assert "'.github/actions/validate-skills/**'" in filters.group(1)


def test_windows_powershell_parses_the_installer() -> None:
    """install.ps1 shipped with parse errors because nothing ever read it.
    The documented command runs `powershell` (5.1), which only Windows has."""
    job = _job("release-build-check")
    assert "scripts/install.ps1" in job
    assert "shell: powershell" in job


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
