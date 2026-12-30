# Run skrills on Windows over a transcript and a skill that name files on other
# machines, and check that Windows never connects to those machines.
#
#   ./scripts/test-network-paths.ps1 path\to\skrills.exe
#
# Looking at \\server\share signs in to that server, so a planted path could
# collect a password hash. Only Windows does this. The "server" here is this
# machine, named in each way a path can be written.
#
# It also checks the size of the main thread's stack, which only Windows makes
# too small for a debug build. For CI: it needs an administrator, to share a
# directory while it runs. Exit 0 on success, 1 on the first failure.
param([Parameter(Mandatory = $true)][string]$Skrills)
$ErrorActionPreference = "Stop"

function Assert($condition, $message) {
    if (-not $condition) { throw "FAIL: $message" }
    Write-Output "PASS: $message"
}

# The servers Windows has an open connection to. It keeps one for a while after
# the last use.
function Get-Contacted {
    Get-SmbConnection | ForEach-Object ServerName | Sort-Object -Unique
}

$skrills = (Resolve-Path $Skrills).Path
$work = Join-Path ([IO.Path]::GetTempPath()) ("skrills-test-paths-" + [IO.Path]::GetRandomFileName())
$env:CLAUDE_CONFIG_DIR = Join-Path $work "claude"
$env:CODEX_HOME = Join-Path $work "codex"
$shareName = "skrills-test-$PID"
$utf8 = New-Object Text.UTF8Encoding $false

try {
    # SizeOfStackReserve in the header of a 64-bit program.
    $bytes = [IO.File]::ReadAllBytes($skrills)
    $stack = [BitConverter]::ToUInt64($bytes, [BitConverter]::ToInt32($bytes, 0x3c) + 24 + 72)
    Assert ($stack -eq 8MB) "the stack is 8 MB ($stack)"

    # A real skill with the marker sync leaves, so a lookup would succeed.
    # The usage import counts only skills under a client's directory, and no
    # path with a `$`, which rules out the shares Windows makes by itself.
    $planted = Join-Path $work "planted\.claude\skills\x"
    $skills = Join-Path $work "skills"
    $project = Join-Path $env:CLAUDE_CONFIG_DIR "projects\p"
    New-Item -ItemType Directory -Path $planted, "$skills\mine", $project, $env:CODEX_HOME | Out-Null
    [IO.File]::WriteAllText("$planted\SKILL.md", "---`nname: x`ndescription: x`n---`n# x`n", $utf8)
    [IO.File]::WriteAllText("$planted\.skrills-synced", "plugin=planted`n", $utf8)

    New-SmbShare -Name $shareName -Path (Join-Path $work "planted") -ReadAccess $env:USERNAME | Out-Null

    $share = "$shareName\.claude\skills\x\SKILL.md"
    $paths = @(
        "\\localhost\$share",
        ("//localhost/" + $share.Replace("\", "/")),
        "\\?\UNC\localhost\$share",
        "\??\UNC\localhost\$share",
        "\\.\UNC\localhost\$share"
    )
    Assert (-not (Get-Contacted)) "no server is connected at the start"

    $at = [DateTime]::UtcNow.ToString("yyyy-MM-ddTHH:mm:ssZ")
    $lines = @()
    foreach ($path in @("$skills\mine\SKILL.md") + $paths) {
        $id = "t$($lines.Count)"
        $call = @{ type = "tool_use"; id = $id; name = "Read"; input = @{ file_path = $path } }
        $done = @{ type = "tool_result"; tool_use_id = $id }
        $lines += @{ type = "assistant"; timestamp = $at; message = @{ role = "assistant"; content = @($call) } } |
            ConvertTo-Json -Compress -Depth 9
        $lines += @{ type = "user"; timestamp = $at; message = @{ role = "user"; content = @($done) } } |
            ConvertTo-Json -Compress -Depth 9
    }
    [IO.File]::WriteAllText("$project\s.jsonl", ($lines -join "`n") + "`n", $utf8)

    $links = ($paths | ForEach-Object { "- [see]($_)" }) -join "`n"
    [IO.File]::WriteAllText("$skills\mine\SKILL.md", "---`nname: mine`ndescription: mine`n---`n# mine`n$links`n", $utf8)

    $runs = @(
        @("prune", "--suggest", "--skill-dir", $skills, "--format", "json"),
        @("recommend-skills-smart", "--skill-dir", $skills, "--include-context", "false", "--format", "json"),
        @("resolve-dependencies", "skill://skrills/extra0/mine/SKILL.md", "--skill-dir", $skills),
        @("analyze", "--skill-dir", $skills),
        @("validate", "--skill-dir", $skills)
    )
    foreach ($run in $runs) {
        # Windows PowerShell turns stderr into errors under "Stop".
        $ErrorActionPreference = "Continue"
        $output = & $skrills @run 2>&1 | Out-String
        $code = $LASTEXITCODE
        $ErrorActionPreference = "Stop"
        Write-Output "--- skrills $($run[0]) (exit $code)"
        Write-Output $output
        if ($run[0] -in "prune", "recommend-skills-smart", "resolve-dependencies") { Assert ($code -eq 0) "$($run[0]) runs" }
        $contacted = @(Get-Contacted)
        Assert ($contacted.Count -eq 0) "$($run[0]) contacts no server $contacted"
    }

    # Without these, "no connection" could mean that the paths lead nowhere or
    # that the check cannot see one.
    foreach ($path in $paths) { Assert ([IO.File]::Exists($path)) "$path leads to the skill" }
    Assert ((Get-Contacted) -contains "localhost") "a lookup is noticed"
}
catch {
    Write-Output "$_"
    exit 1
}
finally {
    Remove-SmbShare -Name $shareName -Force -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
