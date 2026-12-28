"""Behaviour of scripts/install.sh that the helper-function suite cannot see."""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import tarfile
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
INSTALL_SCRIPT = REPO_ROOT / "scripts" / "install.sh"


def test_truncated_install_script_runs_nothing(tmp_path: Path) -> None:
    """Under `curl | sh` a dropped connection hands sh a partial script. Every
    command must sit inside main(), so a copy missing its final line (the
    `main` call) defines functions and does nothing else."""
    lines = INSTALL_SCRIPT.read_text().rstrip("\n").splitlines()
    truncated = tmp_path / "install.sh"
    truncated.write_text("\n".join(lines[:-1]) + "\n")

    shim_dir = tmp_path / "bin"
    shim_dir.mkdir()
    marker = tmp_path / "curl-called"
    curl = shim_dir / "curl"
    curl.write_text(f"#!/bin/sh\ntouch '{marker}'\nexit 1\n")
    curl.chmod(0o755)

    env = {
        **os.environ,
        "PATH": f"{shim_dir}{os.pathsep}{os.environ['PATH']}",
        "HOME": str(tmp_path),
        "SKRILLS_TARGET": "x86_64-unknown-linux-gnu",
        "SKRILLS_NO_HOOK": "1",
    }
    completed = subprocess.run(
        ["sh", str(truncated)], env=env, capture_output=True, text=True
    )
    assert not marker.exists(), completed.stderr
    assert completed.returncode == 0, completed.stderr


def test_install_script_ends_by_calling_main() -> None:
    last = INSTALL_SCRIPT.read_text().rstrip("\n").splitlines()[-1]
    assert last == 'main "$@"'


def test_interrupt_during_download_stops_the_install(tmp_path: Path) -> None:
    """The INT/TERM trap used to clean up and return, so the script carried
    on against a deleted tmpdir and failed later with a misleading error."""
    functions = INSTALL_SCRIPT.read_text().split("# --- main", 1)[0]
    harness = tmp_path / "harness.sh"
    harness.write_text(
        functions
        + '\nDOWNLOAD_AND_EXTRACT "https://example.invalid/skrills-x.tar.gz" '
        + f'"{tmp_path}/bin" skrills\necho CONTINUED\n'
    )
    shim_dir = tmp_path / "shims"
    shim_dir.mkdir()
    curl = shim_dir / "curl"
    curl.write_text("#!/bin/sh\nkill -INT $PPID\nexit 0\n")
    curl.chmod(0o755)
    env = {**os.environ, "PATH": f"{shim_dir}{os.pathsep}{os.environ['PATH']}"}
    completed = subprocess.run(["sh", str(harness)], env=env, capture_output=True, text=True)
    assert "CONTINUED" not in completed.stdout
    assert completed.returncode == 130, completed.stderr


@pytest.mark.parametrize("no_jq", ["0", "1"])
@pytest.mark.parametrize("shell", ["sh", "bash"])
@pytest.mark.parametrize(
    ("os_name", "arch"), [("MINGW64_NT-10.0", "x86_64"), ("Linux", "armv7l")]
)
def test_unsupported_platform_installs_nothing(
    tmp_path: Path, os_name: str, arch: str, shell: str, no_jq: str
) -> None:
    """fail() inside a nested command substitution ended only the subshell, so
    the target came back empty, matched every asset, and a binary for another
    platform was installed."""
    if shutil.which(shell) is None:
        pytest.skip(f"{shell} not installed")
    release = tmp_path / "release"
    release.mkdir()
    binary = release / "skrills"
    binary.write_text("#!/bin/sh\nexit 0\n")
    binary.chmod(0o755)
    assets = []
    for target in ("aarch64-apple-darwin", "x86_64-unknown-linux-gnu"):
        tarball = release / f"skrills-{target}.tar.gz"
        with tarfile.open(tarball, "w:gz") as tar:
            tar.add(binary, arcname="skrills")
        digest = hashlib.sha256(tarball.read_bytes()).hexdigest()
        (release / f"skrills-{target}.sha256").write_text(f"{digest}  {tarball.name}\n")
        assets.append({"name": tarball.name, "browser_download_url": tarball.as_uri()})
    (release / "latest.json").write_text(json.dumps({"assets": assets}, indent=2))

    shims = tmp_path / "shims"
    shims.mkdir()
    curl = shims / "curl"
    curl.write_text(
        "#!/bin/sh\n"
        f'case "$*" in *api.github.com*) exec cat "{release}/latest.json" ;; esac\n'
        f'exec "{shutil.which("curl")}" "$@"\n'
    )
    uname = shims / "uname"
    uname.write_text(f'#!/bin/sh\n[ "$1" = -s ] && echo "{os_name}" || echo "{arch}"\n')
    for shim in (curl, uname):
        shim.chmod(0o755)

    env = {k: v for k, v in os.environ.items() if not k.startswith("SKRILLS_")}
    env |= {
        "PATH": f"{shims}{os.pathsep}{env['PATH']}",
        "HOME": str(tmp_path / "home"),
        "SKRILLS_BIN_DIR": str(tmp_path / "bin"),
        "SKRILLS_NO_HOOK": "1",
        "SKRILLS_FORCE_NO_JQ": no_jq,
    }
    completed = subprocess.run(
        [shell, str(INSTALL_SCRIPT)], env=env, capture_output=True, text=True
    )
    assert not (tmp_path / "bin" / "skrills").exists(), completed.stderr
    assert completed.returncode == 1, completed.stderr
    assert "unsupported" in completed.stderr


@pytest.mark.parametrize("bin_dir", ["./rel bin", "rel bin", "{tmp}/rel bin"])
def test_setup_gets_an_absolute_install_directory(tmp_path: Path, bin_dir: str) -> None:
    """Clients start the registered command from any directory."""
    target = "x86_64-unknown-linux-gnu"
    binary = tmp_path / "skrills"
    binary.write_text('#!/bin/sh\necho "$*" >>"$SETUP_LOG"\necho "note from setup"\necho "warning from setup" >&2\n')
    binary.chmod(0o755)
    tarball = tmp_path / f"skrills-{target}.tar.gz"
    with tarfile.open(tarball, "w:gz") as tar:
        tar.add(binary, arcname="skrills")
    digest = hashlib.sha256(tarball.read_bytes()).hexdigest()
    (tmp_path / f"skrills-{target}.sha256").write_text(f"{digest}  {tarball.name}\n")
    assets = [{"name": tarball.name, "browser_download_url": tarball.as_uri()}]
    (tmp_path / "latest.json").write_text(json.dumps({"assets": assets}))

    shims = tmp_path / "shims"
    shims.mkdir()
    curl = shims / "curl"
    curl.write_text(
        "#!/bin/sh\n"
        f'case "$*" in *api.github.com*) exec cat "{tmp_path}/latest.json" ;; esac\n'
        f'exec "{shutil.which("curl")}" "$@"\n'
    )
    curl.chmod(0o755)
    home = tmp_path / "home"
    home.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("SKRILLS_")}
    env |= {
        "PATH": f"{shims}{os.pathsep}{env['PATH']}",
        "HOME": str(home),
        "SKRILLS_TARGET": target,
        "SKRILLS_BIN_DIR": bin_dir.format(tmp=tmp_path),
        "SETUP_LOG": str(tmp_path / "setup.log"),
    }
    completed = subprocess.run(
        ["sh", str(INSTALL_SCRIPT)], env=env, cwd=tmp_path, capture_output=True, text=True
    )
    assert completed.returncode == 0, completed.stderr
    assert (tmp_path / "setup.log").read_text().splitlines() == [
        f"setup --yes --client claude --bin-dir {tmp_path}/rel bin"
    ]
    # Setup says there when a client still runs another copy of skrills.
    assert "note from setup" in completed.stdout
    assert "warning from setup" in completed.stderr
