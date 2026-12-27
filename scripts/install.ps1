# Install skrills on Windows from GitHub releases and run `skrills setup`.
# Usage:
#   powershell -ExecutionPolicy Bypass -NoProfile -Command "iwr https://raw.githubusercontent.com/athola/skrills/HEAD/scripts/install.ps1 -UseBasicParsing | iex"
# Env overrides (same meaning as in install.sh):
#   SKRILLS_GH_REPO   owner/repo (default: athola/skrills)
#   SKRILLS_VERSION   release tag without leading v (default: latest)
#   SKRILLS_BIN_DIR   install directory (default: $HOME\.skrills\bin)
#   SKRILLS_BIN_NAME  binary name (default: skrills.exe)
#   SKRILLS_TARGET    target triple override (default: x86_64-pc-windows-msvc or aarch64-pc-windows-msvc)
#   SKRILLS_SKIP_PATH_MESSAGE  set to 1 to silence the PATH reminder
#   SKRILLS_NO_HOOK   set to 1 to skip `skrills setup`
#   SKRILLS_UNIVERSAL set to 1 to also sync ~/.agents/skills
#   SKRILLS_CLIENT    client to set up: claude, codex, copilot, cursor, both or
#                     all (default: each client whose ~/.<client> directory
#                     exists, else claude)
#   SKRILLS_SKIP_CHECKSUM  set to 1 to install without verifying the checksum

# param() must stay the first statement, or PowerShell rejects the script.
param(
    [string]$InstallPath = ""
)

# A child scope, because `iex` runs in the caller's: preferences and functions
# set here do not leak into an interactive session.
& {
    $ErrorActionPreference = "Stop"
    $ProgressPreference = "SilentlyContinue"

    # throw, not exit: under `iex` exit closes the user's terminal.
    function Fail($msg) { throw "install error: $msg" }

    function Get-Target {
        if ($env:SKRILLS_TARGET) { return $env:SKRILLS_TARGET }
        $cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1).Architecture
        switch ($cpu) {
            9 { return "x86_64-pc-windows-msvc" }
            12 { return "aarch64-pc-windows-msvc" }
            default { Fail "unsupported CPU architecture: $cpu" }
        }
    }

    function Get-ApiUrl {
        $repo = if ($env:SKRILLS_GH_REPO) { $env:SKRILLS_GH_REPO } else { "athola/skrills" }
        if ($env:SKRILLS_VERSION) {
            return "https://api.github.com/repos/$repo/releases/tags/v$($env:SKRILLS_VERSION)"
        }
        return "https://api.github.com/repos/$repo/releases/latest"
    }

    # curl.exe by its full name: in Windows PowerShell plain "curl" is an alias
    # for Invoke-WebRequest. ErrorActionPreference ignores a native command's
    # exit code, so each call checks it.
    function Select-AssetUrl {
        $apiUrl = Get-ApiUrl
        $json = curl.exe -fsSL $apiUrl
        if ($LASTEXITCODE -ne 0) { Fail "failed to fetch release metadata from $apiUrl" }
        $target = Get-Target
        # The .sha256 sidecar carries the target too and is listed first.
        foreach ($asset in (($json -join "`n") | ConvertFrom-Json).assets) {
            if ($asset.name.EndsWith("$target.zip")) { return $asset.browser_download_url }
        }
        Fail "no release asset found matching target $target; check releases or specify SKRILLS_TARGET/SKRILLS_GH_REPO"
    }

    # The sidecar holds one sha256sum line: "<64 hex> *skrills-<target>.zip".
    function Confirm-Checksum($archive, $checksumUrl) {
        if ($env:SKRILLS_SKIP_CHECKSUM -eq "1") {
            Write-Output "Skipping checksum verification (SKRILLS_SKIP_CHECKSUM=1)"
            return
        }
        $optOut = "set SKRILLS_SKIP_CHECKSUM=1 to install without verification"
        $sidecar = "$archive.sha256"
        curl.exe -fsSL $checksumUrl -o $sidecar
        if ($LASTEXITCODE -ne 0) { Fail "no checksum sidecar at $checksumUrl; $optOut" }
        $expected = ((Get-Content -LiteralPath $sidecar -Raw) -split '\s+')[0]
        if ($expected -notmatch '^[0-9a-fA-F]{64}$') { Fail "$checksumUrl is not a sha256 digest line; $optOut" }
        $actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
        if ($actual -ne $expected) {
            Fail "checksum mismatch for ${archive}: sidecar says $expected, download hashes to $actual"
        }
        Write-Output "Checksum verified ($expected)"
    }

    # Windows refuses to overwrite a running .exe but lets it be renamed, so the
    # old binary steps aside and comes back if the new one cannot be written.
    function Set-Binary($source, $dir, $name) {
        $dest = Join-Path $dir $name
        # A copy left by an earlier upgrade. Deleting one that still runs fails,
        # so it waits for the next upgrade.
        $removeOld = {
            Get-ChildItem -LiteralPath $dir | Where-Object { $_.Name.StartsWith("$name.old-") } |
                Remove-Item -Force -ErrorAction SilentlyContinue
        }
        & $removeOld
        $old = $null
        if (Test-Path -LiteralPath $dest) {
            $old = "$dest.old-" + [IO.Path]::GetRandomFileName()
            Move-Item -LiteralPath $dest -Destination $old
        }
        $written = $false
        # finally, not catch, so that Ctrl-C restores the old binary too.
        try {
            Copy-Item -LiteralPath $source -Destination $dest
            $written = $true
        }
        finally {
            if ($old -and -not $written) { Move-Item -LiteralPath $old -Destination $dest -Force }
        }
        & $removeOld
    }

    function Install-Binary($url, $binDir, $binName) {
        $tmp = Join-Path ([IO.Path]::GetTempPath()) ("skrills-install-" + [IO.Path]::GetRandomFileName())
        New-Item -ItemType Directory -Path $tmp | Out-Null
        try {
            $archive = Join-Path $tmp "pkg.zip"
            curl.exe -fsSL $url -o $archive
            if ($LASTEXITCODE -ne 0) { Fail "download failed: $url" }
            Confirm-Checksum $archive ($url -replace '\.zip$', '.sha256')
            $out = Join-Path $tmp "out"
            Expand-Archive -LiteralPath $archive -DestinationPath $out
            $found = Get-ChildItem -LiteralPath $out -Recurse -Filter $binName | Select-Object -First 1
            if (-not $found) { Fail "binary $binName not found in archive" }
            New-Item -ItemType Directory -Path $binDir -Force | Out-Null
            Set-Binary $found.FullName $binDir $binName
            Write-Output "Installed $binName to $binDir"
        }
        finally { Remove-Item -LiteralPath $tmp -Recurse -Force -ErrorAction SilentlyContinue }
    }

    # Setup owns every client config file. Editing them here duplicated its TOML
    # table and wrote unescaped Windows paths.
    function Invoke-Setup($binDir, $binName) {
        if ($env:SKRILLS_NO_HOOK -eq "1") {
            Write-Output "Skipping hook/MCP registration (SKRILLS_NO_HOOK=1)"
            return
        }
        $clients = if ($env:SKRILLS_CLIENT) {
            @($env:SKRILLS_CLIENT)
        } else {
            @("claude", "codex", "copilot", "cursor" | Where-Object { Test-Path -LiteralPath (Join-Path $HOME ".$_") })
        }
        if (-not $clients) { $clients = @("claude") }
        $extra = @("--bin-dir", $binDir)
        if ($env:SKRILLS_UNIVERSAL -and $env:SKRILLS_UNIVERSAL -ne "0") { $extra += "--universal" }
        # One client's failure must not leave the others unregistered.
        $failed = @()
        foreach ($client in $clients) {
            Write-Output "Running skrills setup for $client..."
            & (Join-Path $binDir $binName) setup --yes --client $client @extra
            if ($LASTEXITCODE -ne 0) { $failed += "$client (exit $LASTEXITCODE)" }
        }
        if ($failed) { Fail "skrills is installed, but setup failed for: $($failed -join ', ')" }
    }

    $binName = if ($env:SKRILLS_BIN_NAME) { $env:SKRILLS_BIN_NAME } else { "skrills.exe" }
    $binDir = if ($InstallPath) {
        $InstallPath
    } elseif ($env:SKRILLS_BIN_DIR) {
        $env:SKRILLS_BIN_DIR
    } else {
        Join-Path (Join-Path $HOME ".skrills") "bin"
    }
    # Clients start the registered command from any directory. Not GetFullPath:
    # it resolves against the process directory, which Set-Location leaves alone.
    $binDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($binDir)

    if (-not (Get-Command curl.exe -ErrorAction SilentlyContinue)) { Fail "missing required command: curl.exe" }
    Install-Binary (Select-AssetUrl) $binDir $binName
    if ($env:SKRILLS_SKIP_PATH_MESSAGE -ne "1" -and ($env:PATH -split [IO.Path]::PathSeparator) -notcontains $binDir) {
        # Not setx: it truncates PATH at 1024 characters.
        Write-Output "Add $binDir to your PATH, for example:"
        Write-Output "  [Environment]::SetEnvironmentVariable('Path', '$binDir;' + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')"
    }
    Invoke-Setup $binDir $binName
}
