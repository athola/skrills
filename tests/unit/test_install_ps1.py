"""scripts/install.ps1, run end to end against a local release.

The script shipped with parse errors for months because nothing ran it.
`curl.exe` is a shim that answers the releases API from a fixture, so these
tests need no network and no Windows. scripts/test-install.ps1 covers what only
Windows does: upgrading a binary that is running.
"""

from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import zipfile
from pathlib import Path

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
INSTALLER = REPO_ROOT / "scripts" / "install.ps1"
TARGET = "x86_64-pc-windows-msvc"
PWSH = shutil.which("pwsh")

# GitHub's runners ship pwsh. A missing one there must fail, not skip.
pytestmark = pytest.mark.skipif(
    PWSH is None and "GITHUB_ACTIONS" not in os.environ, reason="pwsh not installed"
)

STUB = """#!/bin/sh
echo "$*" >>"$SETUP_LOG"
echo "note from setup"
echo "warning from setup" >&2
exit "${SETUP_RC:-0}"
"""


# The CPU architecture codes Win32_Processor reports, and the target for each.
CPU_TARGETS = {9: "x86_64-pc-windows-msvc", 12: "aarch64-pc-windows-msvc"}


def _pwsh(
    command: str, env: dict[str, str], cwd: Path | None = None
) -> subprocess.CompletedProcess:
    return subprocess.run(
        [PWSH or "pwsh", "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", command],
        env=env,
        cwd=cwd,
        capture_output=True,
        text=True,
    )


class Release:
    """A release directory plus the environment to install it from."""

    def __init__(self, tmp_path: Path) -> None:
        self.root = tmp_path / "release"
        self.home = tmp_path / "home"
        self.bin = tmp_path / "bin dir"
        self.log = tmp_path / "setup.log"
        self.urls = tmp_path / "curl-urls.log"
        self.home.mkdir()
        self.root.mkdir()
        self.log.touch()

        self.zip, self.sidecar = self.add_target(TARGET, STUB)
        # GitHub lists the sidecar first: asset names sort alphabetically.
        self.set_assets(self.sidecar, self.zip)

        shims = tmp_path / "shims"
        shims.mkdir()
        curl = shims / "curl.exe"
        curl.write_text(
            "#!/bin/sh\n"
            f'for arg in "$@"; do case "$arg" in *://*) echo "$arg" >>"{self.urls}" ;; esac; done\n'
            f'case "$*" in *api.github.com*) exec cat "{self.root}/latest.json" ;; esac\n'
            f'exec "{shutil.which("curl")}" "$@"\n'
        )
        curl.chmod(0o755)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("SKRILLS_")}
        self.env |= {
            "PATH": f"{shims}{os.pathsep}{self.env['PATH']}",
            "HOME": str(self.home),
            "SKRILLS_TARGET": TARGET,
            "SKRILLS_BIN_DIR": str(self.bin),
            "SETUP_LOG": str(self.log),
        }

    def add_target(self, target: str, binary: str) -> tuple[Path, Path]:
        """Writes the zip and the checksum sidecar for one target."""
        package = self.root / f"skrills-{target}.zip"
        with zipfile.ZipFile(package, "w") as archive:
            entry = zipfile.ZipInfo("skrills.exe")
            entry.external_attr = 0o755 << 16
            archive.writestr(entry, binary)
        sidecar = self.root / f"skrills-{target}.sha256"
        digest = hashlib.sha256(package.read_bytes()).hexdigest()
        sidecar.write_text(f"{digest} *{package.name}\n")
        return package, sidecar

    def set_assets(self, *files: Path) -> None:
        assets = [{"name": f.name, "browser_download_url": f.as_uri()} for f in files]
        (self.root / "latest.json").write_text(json.dumps({"assets": assets}, indent=2))

    def install(self, prelude: str = "", **env: str) -> subprocess.CompletedProcess:
        """Runs the installer after `prelude`, which can define functions that
        shadow the cmdlets it calls."""
        # Through Invoke-Expression, as the documented `iwr ... | iex` does.
        return _pwsh(f"{prelude}\nGet-Content -Raw '{INSTALLER}' | iex", self.env | env)

    @property
    def installed(self) -> bool:
        return (self.bin / "skrills.exe").exists()

    @property
    def requested_urls(self) -> list[str]:
        return self.urls.read_text().splitlines()

    @property
    def setup_calls(self) -> list[str]:
        return self.log.read_text().splitlines()


@pytest.fixture
def release(tmp_path: Path) -> Release:
    return Release(tmp_path)


def test_installer_parses() -> None:
    result = _pwsh(
        "$errors = $null; "
        f"[void][Management.Automation.Language.Parser]::ParseFile('{INSTALLER}', [ref]$null, [ref]$errors); "
        "$errors | ForEach-Object { \"$($_.Extent.StartLineNumber): $($_.Message)\" }",
        dict(os.environ),
    )
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == ""


def test_installer_is_ascii() -> None:
    """Windows PowerShell 5.1 reads a file without a BOM in the ANSI code page."""
    INSTALLER.read_bytes().decode("ascii")


def test_installs_the_verified_zip(release: Release) -> None:
    result = release.install(SKRILLS_NO_HOOK="1")
    assert result.returncode == 0, result.stderr
    assert (release.bin / "skrills.exe").read_text() == STUB
    assert "Checksum verified" in result.stdout
    assert release.setup_calls == []


@pytest.mark.parametrize(
    ("sidecar", "message"),
    [("0" * 64 + " *x.zip\n", "checksum mismatch"), ("<html>404</html>\n", "not a sha256 digest"),
     (None, "no checksum sidecar")],
)
def test_unverified_zip_is_not_installed(
    release: Release, sidecar: str | None, message: str
) -> None:
    if sidecar is None:
        release.sidecar.unlink()
    else:
        release.sidecar.write_text(sidecar)
    result = release.install()
    assert result.returncode == 1
    assert message in result.stderr
    assert not release.installed


def test_skip_checksum_installs_without_a_sidecar(release: Release) -> None:
    release.sidecar.unlink()
    result = release.install(SKRILLS_NO_HOOK="1", SKRILLS_SKIP_CHECKSUM="1")
    assert result.returncode == 0, result.stderr
    assert release.installed


def test_failed_download_stops_the_install(release: Release) -> None:
    release.zip.unlink()
    result = release.install()
    assert result.returncode == 1
    assert "download failed" in result.stderr
    assert not release.installed


def test_release_without_a_zip_for_the_target_fails(release: Release) -> None:
    release.set_assets(release.sidecar)
    result = release.install()
    assert result.returncode == 1
    assert "no release asset found" in result.stderr


@pytest.mark.parametrize(
    ("dirs", "env", "clients"),
    [
        ([], {}, ["claude"]),
        ([".codex", ".cursor"], {}, ["codex", "cursor"]),
        ([".codex"], {"SKRILLS_CLIENT": "all"}, ["all"]),
    ],
)
def test_setup_owns_the_client_config(
    release: Release, dirs: list[str], env: dict[str, str], clients: list[str]
) -> None:
    for name in dirs:
        (release.home / name).mkdir()
    config = release.home / ".codex" / "config.toml"
    if config.parent.is_dir():
        config.write_text("[mcp_servers.skrills]\n")
    result = release.install(**env)
    assert result.returncode == 0, result.stderr
    assert release.setup_calls == [
        f"setup --yes --client {client} --bin-dir {release.bin}" for client in clients
    ]
    # The installer itself writes no client file.
    if config.parent.is_dir():
        assert config.read_text() == "[mcp_servers.skrills]\n"
        assert [p.name for p in config.parent.iterdir()] == ["config.toml"]


def test_universal_is_passed_to_setup(release: Release) -> None:
    result = release.install(SKRILLS_UNIVERSAL="1")
    assert result.returncode == 0, result.stderr
    assert release.setup_calls == [
        f"setup --yes --client claude --bin-dir {release.bin} --universal"
    ]


def test_failed_setup_fails_the_install(release: Release) -> None:
    (release.home / ".codex").mkdir()
    (release.home / ".cursor").mkdir()
    result = release.install(SETUP_RC="3")
    assert result.returncode == 1
    assert "setup failed for: codex (exit 3), cursor (exit 3)" in result.stderr


def test_setup_messages_reach_the_user(release: Release) -> None:
    """Setup says there when a client still runs another copy of skrills."""
    result = release.install()
    assert result.returncode == 0, result.stderr
    assert "note from setup" in result.stdout
    assert "warning from setup" in result.stderr


@pytest.mark.parametrize("cpu", CPU_TARGETS)
def test_the_cpu_selects_the_target(release: Release, cpu: int) -> None:
    files: list[Path] = []
    for target in CPU_TARGETS.values():
        package, sidecar = release.add_target(target, f"#!/bin/sh\n# {target}\n")
        files += [sidecar, package]
    release.set_assets(*files)
    del release.env["SKRILLS_TARGET"]
    result = release.install(
        f"function Get-CimInstance {{ @{{ Architecture = {cpu} }} }}", SKRILLS_NO_HOOK="1"
    )
    assert result.returncode == 0, result.stderr
    assert CPU_TARGETS[cpu] in (release.bin / "skrills.exe").read_text()


def test_an_unsupported_cpu_installs_nothing(release: Release) -> None:
    del release.env["SKRILLS_TARGET"]
    result = release.install("function Get-CimInstance { @{ Architecture = 5 } }")
    assert result.returncode == 1
    assert "unsupported CPU architecture: 5" in result.stderr
    assert not release.installed


@pytest.mark.parametrize(
    ("env", "path"),
    [
        ({}, "athola/skrills/releases/latest"),
        ({"SKRILLS_VERSION": "0.9.1"}, "athola/skrills/releases/tags/v0.9.1"),
        ({"SKRILLS_GH_REPO": "me/fork"}, "me/fork/releases/latest"),
    ],
)
def test_the_requested_release_is_fetched(release: Release, env: dict[str, str], path: str) -> None:
    result = release.install(SKRILLS_NO_HOOK="1", **env)
    assert result.returncode == 0, result.stderr
    assert release.requested_urls[0] == f"https://api.github.com/repos/{path}"


def test_install_path_wins_and_reaches_setup_as_an_absolute_path(
    release: Release, tmp_path: Path
) -> None:
    """Clients start the registered command from any directory."""
    result = _pwsh(f"& '{INSTALLER}' -InstallPath './rel bin'", release.env, cwd=tmp_path)
    assert result.returncode == 0, result.stderr
    assert (tmp_path / "rel bin" / "skrills.exe").read_text() == STUB
    assert not release.installed
    assert release.setup_calls == [
        f"setup --yes --client claude --bin-dir {tmp_path / 'rel bin'}"
    ]


def test_upgrade_replaces_the_binary_and_clears_leftovers(release: Release) -> None:
    release.bin.mkdir()
    (release.bin / "skrills.exe").write_text("old")
    (release.bin / "skrills.exe.old-abc").write_text("older")
    (release.bin / "keep.txt").write_text("not ours")
    result = release.install(SKRILLS_NO_HOOK="1")
    assert result.returncode == 0, result.stderr
    assert (release.bin / "skrills.exe").read_text() == STUB
    assert sorted(p.name for p in release.bin.iterdir()) == ["keep.txt", "skrills.exe"]


def test_failed_upgrade_restores_the_old_binary(release: Release) -> None:
    release.bin.mkdir()
    (release.bin / "skrills.exe").write_text("old")
    result = release.install(
        "function Copy-Item($LiteralPath, $Destination) {\n"
        f"  if ($Destination -ne '{release.bin}/skrills.exe') {{ throw 'wrong destination' }}\n"
        "  Set-Content -LiteralPath $Destination -Value partial; throw 'disk full' }"
    )
    assert result.returncode == 1
    assert "disk full" in result.stderr
    assert (release.bin / "skrills.exe").read_text() == "old"
    assert [p.name for p in release.bin.iterdir()] == ["skrills.exe"]
    assert release.setup_calls == []
