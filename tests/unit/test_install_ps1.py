"""scripts/install.ps1, run end to end against a local release.

The script shipped with parse errors for months because nothing ran it.
`curl.exe` is a shim that answers the releases API from a fixture, so these
tests need no network and no Windows.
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
exit "${SETUP_RC:-0}"
"""


def _pwsh(command: str, env: dict[str, str]) -> subprocess.CompletedProcess:
    return subprocess.run(
        [PWSH or "pwsh", "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", command],
        env=env,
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
        self.home.mkdir()
        self.root.mkdir()
        self.log.touch()

        self.zip = self.root / f"skrills-{TARGET}.zip"
        with zipfile.ZipFile(self.zip, "w") as archive:
            entry = zipfile.ZipInfo("skrills.exe")
            entry.external_attr = 0o755 << 16
            archive.writestr(entry, STUB)
        self.sidecar = self.root / f"skrills-{TARGET}.sha256"
        digest = hashlib.sha256(self.zip.read_bytes()).hexdigest()
        self.sidecar.write_text(f"{digest} *{self.zip.name}\n")
        # GitHub lists the sidecar first: asset names sort alphabetically.
        self.set_assets(self.sidecar, self.zip)

        shims = tmp_path / "shims"
        shims.mkdir()
        curl = shims / "curl.exe"
        curl.write_text(
            "#!/bin/sh\n"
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

    def set_assets(self, *files: Path) -> None:
        assets = [{"name": f.name, "browser_download_url": f.as_uri()} for f in files]
        (self.root / "latest.json").write_text(json.dumps({"assets": assets}, indent=2))

    def install(self, **env: str) -> subprocess.CompletedProcess:
        # Through Invoke-Expression, as the documented `iwr ... | iex` does.
        return _pwsh(f"Get-Content -Raw '{INSTALLER}' | iex", self.env | env)

    @property
    def installed(self) -> bool:
        return (self.bin / "skrills.exe").exists()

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
    result = release.install(SETUP_RC="3")
    assert result.returncode == 1
    assert "setup --client claude failed" in result.stderr
