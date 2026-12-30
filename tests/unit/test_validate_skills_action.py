"""The validate-skills action must install the skrills it was asked for.

Copied out of this repository (a Marketplace listing, say), the action has no
local scripts/install.sh and downloads one. Fetching it from HEAD meant a
workflow pinned to `version: 0.9.1` ran whatever installer master had that
day, so the download follows the requested release tag instead.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
ACTION = REPO_ROOT / ".github" / "actions" / "validate-skills" / "action.yml"


def _install_script() -> str:
    text = ACTION.read_text()
    match = re.search(
        r"- name: Install skrills\n.*?run: \|\n(.*?)(?=\n    - name:|\Z)",
        text,
        re.DOTALL,
    )
    assert match, "Install skrills step not found in action.yml"
    lines = match.group(1).splitlines()
    return "\n".join(line[8:] for line in lines)


def _fetched_url(tmp_path: Path, version: str) -> str:
    """Run the install step from a copy with no local installer."""
    action_path = tmp_path / "standalone" / "action"
    action_path.mkdir(parents=True)
    fake_bin = tmp_path / "bin"
    fake_bin.mkdir()
    curl_log = tmp_path / "curl-args"
    curl = fake_bin / "curl"
    curl.write_text(f'#!/bin/sh\nprintf "%s\\n" "$@" > "{curl_log}"\nprintf "exit 0\\n"\n')
    curl.chmod(0o755)

    script = _install_script().replace("${{ github.action_path }}", str(action_path))
    env = {
        "PATH": f"{fake_bin}:{os.environ['PATH']}",
        "SKRILLS_VERSION": version,
        "RUNNER_TEMP": str(tmp_path),
        "GITHUB_PATH": str(tmp_path / "github-path"),
    }
    subprocess.run(["bash", "-c", script], env=env, check=True)
    return next(arg for arg in curl_log.read_text().split() if arg.startswith("https://"))


def test_pinned_version_downloads_installer_from_its_release_tag(tmp_path: Path) -> None:
    url = _fetched_url(tmp_path, "0.9.1")
    assert url == "https://raw.githubusercontent.com/athola/skrills/v0.9.1/scripts/install.sh"


def test_latest_version_downloads_installer_from_default_branch(tmp_path: Path) -> None:
    url = _fetched_url(tmp_path, "latest")
    assert url == "https://raw.githubusercontent.com/athola/skrills/HEAD/scripts/install.sh"


ENTRYPOINT = ACTION.parent / "entrypoint.sh"


def _run_entrypoint(
    tmp_path: Path,
    stdout: str,
    extra_tools: tuple[Path, ...] = (),
    targets: str | None = None,
    strict: str = "true",
    stderr: str = "",
    exit_code: int = 0,
) -> tuple[subprocess.CompletedProcess, str]:
    """Run entrypoint.sh against a `skrills` that prints `stdout`, with
    TARGET replaced by the target it was asked for, and `stderr`, then exits with `exit_code`. The targets
    are logged to `tmp_path/targets`. `extra_tools` are put first on PATH."""
    fake_bin = tmp_path / "bin"
    fake_bin.mkdir()
    (tmp_path / "stdout").write_text(stdout, newline="")
    (tmp_path / "stderr").write_text(stderr, newline="")
    skrills = fake_bin / "skrills"
    skrills.write_text(
        "#!/bin/sh\n"
        'while [ "$1" != --target ]; do shift; done\n'
        f'echo "$2" >> "{tmp_path}/targets"\n'
        f'sed "s/TARGET/$2/g" "{tmp_path}/stdout"\n'
        f'cat "{tmp_path}/stderr" >&2\n'
        f"exit {exit_code}\n"
    )
    skrills.chmod(0o755)
    for tool in extra_tools:
        tool.rename(fake_bin / tool.name)
    (tmp_path / "skills").mkdir()
    output = tmp_path / "github-output"
    output.touch()
    env = {
        "PATH": f"{fake_bin}:{os.environ['PATH']}",
        "INPUT_PATH": str(tmp_path / "skills"),
        "RUNNER_TEMP": str(tmp_path),
        "GITHUB_OUTPUT": str(output),
        "INPUT_STRICT": strict,
    }
    if targets is not None:
        env["INPUT_TARGETS"] = targets
    completed = subprocess.run(["bash", str(ENTRYPOINT)], env=env, capture_output=True, text=True)
    return completed, output.read_text()


@pytest.mark.parametrize("stdout", ["", "no JSON here\n", '{"error": "x"}\n'])
def test_output_without_a_json_array_fails_the_action(tmp_path: Path, stdout: str) -> None:
    """`jq empty` accepts an empty file, so a run that validated nothing
    reported success with a blank total."""
    completed, _ = _run_entrypoint(tmp_path, stdout)
    assert completed.returncode == 1, completed.stdout
    assert "did not produce" in completed.stdout


def test_an_empty_array_validates_zero_skills(tmp_path: Path) -> None:
    completed, output = _run_entrypoint(tmp_path, "Skrills is not configured.\n[]\n")
    assert completed.returncode == 0, completed.stdout + completed.stderr
    assert "total=0" in output


def test_a_clean_skill_gets_no_annotation_with_bsd_seq(tmp_path: Path) -> None:
    """On macOS `seq 0 -1` counts down and prints two lines, so a skill with no
    issues was reported twice."""
    seq = tmp_path / "seq"
    seq.write_text(
        "#!/bin/sh\n"
        "i=$1\n"
        'while [ "$i" -ne "$2" ]; do echo "$i"; [ "$1" -gt "$2" ] && i=$((i-1)) || i=$((i+1)); done\n'
        'echo "$i"\n'
    )
    seq.chmod(0o755)
    issue = {"severity": "Error", "message": "bad", "target": "codex"}
    report = [
        {"path": "a/SKILL.md", "name": "a", "issues": []},
        {"path": "b/SKILL.md", "name": "b", "issues": [issue, issue]},
    ]
    completed, output = _run_entrypoint(tmp_path, json.dumps(report), extra_tools=(seq,))
    annotations = [line for line in completed.stdout.splitlines() if " file=" in line]
    assert annotations == [
        "::error file=b/SKILL.md,title=skrills validate (b)::[codex] bad"
    ] * 2
    assert "errors=2" in output


def _annotations(stdout: str) -> list[str]:
    return [line for line in stdout.splitlines() if " file=" in line]


def test_skill_text_cannot_add_a_workflow_command(tmp_path: Path) -> None:
    """A pull request writes the skill, so its text must stay inside the
    annotation: a raw newline would start a command of its own, and a comma or
    colon in a path would end the property."""
    report = [
        {
            "path": "a,line=9:b/SKILL.md",
            "name": "a::b\nc",
            "issues": [
                {
                    "severity": "Warning",
                    "message": "100% bad\r\n::add-mask::x",
                    "target": "Codex",
                    "line": 3,
                    "suggestion": "use a: b, c",
                }
            ],
        }
    ]
    completed, output = _run_entrypoint(tmp_path, json.dumps(report))
    assert completed.returncode == 0, completed.stdout + completed.stderr
    assert _annotations(completed.stdout) == [
        "::warning file=a%2Cline=9%3Ab/SKILL.md,line=3,"
        "title=skrills validate (a%3A%3Ab%0Ac)::"
        "[Codex] 100%25 bad%0D%0A::add-mask::x (suggestion: use a: b, c)"
    ]
    assert not any(line.startswith("::add-mask") for line in completed.stdout.splitlines())
    assert "warnings=1" in output


@pytest.mark.parametrize("raw", ["::add-mask::x\n", "x\r::add-mask::y\n", "x ##[add-mask]y\n"])
def test_raw_output_cannot_add_a_workflow_command(tmp_path: Path, raw: str) -> None:
    """The runner also ends a line at a carriage return, and finds the older
    `##[command]` form anywhere in one."""
    completed, _ = _run_entrypoint(tmp_path, raw)
    assert completed.returncode == 1
    assert "add-mask" in completed.stderr
    assert "##[" not in completed.stderr
    # `splitlines` ends a line at a carriage return as the runner does.
    printed = (completed.stdout + completed.stderr).splitlines()
    assert not any(line.lstrip().startswith("::add-mask") for line in printed)


@pytest.mark.parametrize(("strict", "code"), [("true", 1), ("false", 0)])
def test_a_skill_that_cannot_be_read_is_not_a_pass(
    tmp_path: Path, strict: str, code: int
) -> None:
    """`skrills validate` leaves it out of the JSON and exits 1, so a skill
    that is not UTF-8 went through the strict check."""
    report = [{"path": "a/SKILL.md", "name": "a", "issues": []}]
    completed, _ = _run_entrypoint(
        tmp_path,
        json.dumps(report),
        strict=strict,
        stderr="b/SKILL.md: could not be read\n",
        exit_code=1,
    )
    assert completed.returncode == code, completed.stdout
    assert "::error::skrills validate failed (exit 1)" in completed.stdout
    assert "b/SKILL.md: could not be read" in completed.stderr


def test_a_failure_the_annotations_explain_is_reported_once(tmp_path: Path) -> None:
    completed, _ = _run_entrypoint(
        tmp_path, ONE_ISSUE_PER_TARGET, targets="codex", exit_code=1
    )
    assert completed.returncode == 1
    assert "for a reason other than" not in completed.stdout


ONE_ISSUE_PER_TARGET = json.dumps(
    [
        {
            "path": "a/SKILL.md",
            "name": "a",
            "issues": [{"severity": "Error", "message": "bad", "target": "TARGET"}],
        }
    ]
)


@pytest.mark.parametrize(
    ("targets", "asked"),
    [
        ("codex", ["codex"]),
        ("codex, copilot", ["codex", "copilot"]),
        ("codex,codex,", ["codex"]),
        ("codex\ncopilot\n", ["codex", "copilot"]),
        ("both,codex", ["claude", "codex"]),
        ("claude,codex,copilot", ["all"]),
        ("all,codex", ["all"]),
        ("", ["all"]),
    ],
)
def test_a_list_of_targets_checks_each_once(
    tmp_path: Path, targets: str, asked: list[str]
) -> None:
    completed, output = _run_entrypoint(tmp_path, ONE_ISSUE_PER_TARGET, targets=targets)
    assert (tmp_path / "targets").read_text().split() == asked
    assert len(_annotations(completed.stdout)) == len(asked)
    assert "total=1\n" in output, "a skill checked for two targets is one skill"
    assert f"errors={len(asked)}\n" in output


@pytest.mark.parametrize("targets", ["codex,gemini", ","])
def test_a_target_that_does_not_exist_fails_the_action(tmp_path: Path, targets: str) -> None:
    completed, _ = _run_entrypoint(tmp_path, "[]", targets=targets)
    assert completed.returncode == 1
    assert "claude, codex, copilot, all, both" in completed.stdout
    assert not (tmp_path / "targets").exists()
