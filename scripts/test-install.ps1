# Run install.ps1 on Windows: a fresh install, then upgrades while the old
# binary is running. Exit 0 on success, 1 on the first failure.
#
# Windows locks the file of a running program, so this cannot be tested on
# another system. tests/unit/test_install_ps1.py covers the rest under pwsh.
# Needs no network: the release is built here, around a stand-in skrills.exe.
$ErrorActionPreference = "Stop"

function Assert($condition, $message) {
    if (-not $condition) { throw "FAIL: $message" }
    Write-Output "PASS: $message"
}

$installer = Join-Path $PSScriptRoot "install.ps1"
$work = Join-Path ([IO.Path]::GetTempPath()) ("skrills-test-install-" + [IO.Path]::GetRandomFileName())
$release = Join-Path $work "release"
$target = "x86_64-pc-windows-msvc"
$bin = Join-Path $work "bin dir"
$exe = Join-Path $bin "skrills.exe"
$running = @()

# `serve` stays up until stdin closes, as the MCP server does. Any other call
# is logged, so no client on this machine is configured.
function New-StandIn($version) {
    $path = Join-Path $work "$version\skrills.exe"
    New-Item -ItemType Directory -Path (Split-Path $path) | Out-Null
    Add-Type -OutputType ConsoleApplication -OutputAssembly $path -TypeDefinition @"
public static class StandIn$version {
    public static void Main(string[] args) {
        if (args[0] == "serve") { System.Console.In.ReadToEnd(); return; }
        System.IO.File.AppendAllText(System.Environment.GetEnvironmentVariable("SETUP_LOG"), string.Join("|", args) + "\n");
        // Setup warns here; the installer must not take that for a failure.
        System.Console.Error.WriteLine("warning from setup");
    }
}
"@
    return $path
}

function Publish-Release($path) {
    $zip = Join-Path $release "skrills-$target.zip"
    Compress-Archive -LiteralPath $path -DestinationPath $zip -Force
    $digest = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLower()
    Set-Content -LiteralPath (Join-Path $release "skrills-$target.sha256") -Value "$digest *skrills-$target.zip"
}

function Get-Digest($path) { (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash }

function Start-Server {
    $info = New-Object Diagnostics.ProcessStartInfo $exe, "serve"
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    $process = [Diagnostics.Process]::Start($info)
    $script:running += $process
    Start-Sleep -Milliseconds 500
    Assert (-not $process.HasExited) "skrills runs from the install directory"
}

# A function wins over an application of the same name, so the installer calls
# this one. It answers the releases API and copies assets from $release.
function curl.exe {
    $global:LASTEXITCODE = 0
    if ($args[1] -like "https://api.github.com/*") {
        $assets = "skrills-$target.sha256", "skrills-$target.zip" |
            ForEach-Object { @{ name = $_; browser_download_url = "https://release.invalid/$_" } }
        return @{ assets = $assets } | ConvertTo-Json -Depth 3
    }
    Copy-Item -LiteralPath (Join-Path $release (Split-Path $args[1] -Leaf)) -Destination $args[3]
}

New-Item -ItemType Directory -Path $release | Out-Null
$saved = @{}
$settings = @{
    # Unset, so that the installer asks Windows; the release is x86_64 only.
    SKRILLS_TARGET = $null
    SKRILLS_VERSION = $null
    SKRILLS_BIN_NAME = $null
    SKRILLS_UNIVERSAL = $null
    SKRILLS_NO_HOOK = $null
    SKRILLS_SKIP_CHECKSUM = $null
    # Relative, to check that setup is given an absolute path.
    SKRILLS_BIN_DIR = ".\bin dir"
    SKRILLS_CLIENT = "claude"
    SETUP_LOG = Join-Path $work "setup.log"
}
Push-Location $work
try {
    foreach ($name in $settings.Keys) {
        $saved[$name] = [Environment]::GetEnvironmentVariable($name)
        [Environment]::SetEnvironmentVariable($name, $settings[$name])
    }
    $first = New-StandIn "One"
    $second = New-StandIn "Two"

    Publish-Release $first
    Get-Content -Raw $installer | Invoke-Expression
    Assert ((Get-Digest $exe) -eq (Get-Digest $first)) "a fresh install puts the binary in place"
    # Compared by what the path leads to: TEMP can be a short 8.3 name.
    $call = @(Get-Content -LiteralPath $settings.SETUP_LOG)[-1] -split "\|"
    Assert (($call[0..4] -join " ") -eq "setup --yes --client claude --bin-dir") "setup is run for the client"
    $given = $call[5]
    Assert ([IO.Path]::IsPathRooted($given) -and (Test-Path -LiteralPath (Join-Path $given "skrills.exe"))) "setup is given the absolute install directory"

    Start-Server
    Publish-Release $second
    $failure = $null
    & {
        # A disk that fills up while the new binary is written.
        function Copy-Item($LiteralPath, $Destination) {
            if (-not $Destination.EndsWith("skrills.exe")) {
                Microsoft.PowerShell.Management\Copy-Item -LiteralPath $LiteralPath -Destination $Destination
                return
            }
            Set-Content -LiteralPath $Destination -Value "partial"
            throw "disk full"
        }
        try { Get-Content -Raw $installer | Invoke-Expression } catch { $script:failure = "$_" }
    }
    Assert ($failure -eq "disk full") "a failed copy fails the upgrade"
    Assert ((Get-Digest $exe) -eq (Get-Digest $first)) "a failed upgrade restores the old binary"

    Get-Content -Raw $installer | Invoke-Expression
    Assert ((Get-Digest $exe) -eq (Get-Digest $second)) "an upgrade replaces a running binary"
    Assert (-not $running[0].HasExited) "the running process survives the upgrade"

    # The first one still runs, so its file cannot be deleted yet.
    Start-Server
    Publish-Release $first
    Get-Content -Raw $installer | Invoke-Expression
    Assert ((Get-Digest $exe) -eq (Get-Digest $first)) "a second upgrade works beside a leftover that is in use"

    $running | ForEach-Object { $_.StandardInput.Close(); $_.WaitForExit() }
    Get-Content -Raw $installer | Invoke-Expression
    $names = @(Get-ChildItem -LiteralPath $bin | ForEach-Object { $_.Name })
    Assert (($names -join ",") -eq "skrills.exe") "leftovers are removed once nothing uses them"
}
finally {
    $running | Where-Object { -not $_.HasExited } | ForEach-Object { $_.Kill(); $_.WaitForExit() }
    foreach ($name in $saved.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) }
    Pop-Location
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
