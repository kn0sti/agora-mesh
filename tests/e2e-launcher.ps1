# Runs bin\agora.cmd against a local stand-in for a GitHub release, and once against a real one.
# Usage: powershell -File tests\e2e-launcher.ps1 [path-to-agora.exe]   (needs python)
#
# Whatever shell runs this file, the launcher itself starts Windows PowerShell 5.1. Run it from
# both: started from PowerShell 7, the launcher inherits that version's module path.
param([string]$Bin)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
if (-not $Bin) { $Bin = "$repo\target\debug\agora.exe" }
$asset = 'agora-x86_64-pc-windows-msvc.exe'
$version = (Get-Content -Raw "$repo\.claude-plugin\plugin.json" | ConvertFrom-Json).version
# A space, an apostrophe and brackets, as in "C:\Users\Pat O'Neil (work)".
$t = Join-Path ([IO.Path]::GetTempPath()) "agora it's a (test) $PID"
$script:fail = 0

function Check($name, $ok) {
    if ($ok) { "ok   $name" } else { "FAIL $name"; $script:fail = 1; if ($script:out) { "     last output: $script:out" } }
}

# Calls a launcher; leaves its output in $out and its exit code in $rc.
function Launch($launcher, $data, $base, [string[]]$with) {
    $ErrorActionPreference = 'Continue'
    $policy = $env:PSExecutionPolicyPreference
    $env:AGORA_HOME = $data
    $env:AGORA_RELEASE_BASE = $base
    $env:PSExecutionPolicyPreference = 'Restricted' # what Windows sets on a client, unlike a CI runner
    $script:out = (& $launcher @with 2>&1 | ForEach-Object { "$_" }) -join "`n"
    $script:rc = $LASTEXITCODE
    $env:PSExecutionPolicyPreference = $policy
}

# A release directory with the binary and a SHA256SUMS of the given lines.
function New-Release($name, [string[]]$lines) {
    $dir = New-Item -ItemType Directory -Force "$t\releases\$name\v$version"
    Copy-Item $Bin "$dir\$asset"
    if ($null -ne $lines) { [IO.File]::WriteAllText("$dir\SHA256SUMS", (($lines -join "`n") + "`n")) }
}

# The launcher must fail, say why, and leave nothing behind that a later call would run.
function Check-Refused($what, $base, $why) {
    $data = "$t\data refused"
    Launch $plugin $data $base '--version'
    Check "$what`: exit code 1" ($rc -eq 1)
    Check "$what`: says why" ($out -match $why -and $out -match 'download or verification failed')
    Check "$what`: agora is not run" ($out -notmatch 'agora \d+\.\d+\.\d+')
    Check "$what`: nothing is installed or left over" (-not (Get-ChildItem -Recurse -File $data))
    Remove-Item -Recurse $data
}

$server = $null
$saved = @{}
foreach ($v in 'AGORA_HOME', 'AGORA_RELEASE_BASE', 'AGORA_BIN', 'CLAUDE_PLUGIN_ROOT') {
    $saved[$v] = [Environment]::GetEnvironmentVariable($v)
    [Environment]::SetEnvironmentVariable($v, $null)
}
try {
    $five = & "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'
    Check "the launcher's PowerShell is 5.1 ($five), this script runs in $($PSVersionTable.PSVersion)" ($five -like '5.1*')

    # The plugin as Claude Code installs it, in a directory with an awkward name.
    $plugin = "$t\plugin\bin\agora.cmd"
    New-Item -ItemType Directory -Force "$t\plugin", "$t\releases" | Out-Null
    Copy-Item -Recurse "$repo\bin", "$repo\.claude-plugin" "$t\plugin"

    $hash = (Get-FileHash $Bin -Algorithm SHA256).Hash.ToLower()
    $wrong = '0' * 64
    $other = "$wrong  agora-x86_64-apple-darwin"
    New-Release 'good' $other, "$hash  $asset"
    New-Release 'wrong-sum' $other, "$wrong  $asset"
    New-Release 'not-listed' $other, "$hash  $asset.old"
    New-Release 'empty-sums' ''
    New-Release 'no-sums' $null
    New-Release 'no-binary' $other, "$hash  $asset"
    Remove-Item "$t\releases\no-binary\v$version\$asset"

    $probe = New-Object Net.Sockets.TcpListener ([Net.IPAddress]::Loopback, 0)
    $probe.Start(); $port = $probe.LocalEndpoint.Port; $probe.Stop()
    $server = Start-Process python -ArgumentList '-m', 'http.server', $port, '--bind', '127.0.0.1' -WorkingDirectory "$t\releases" -PassThru -WindowStyle Hidden
    $url = "http://127.0.0.1:$port"
    $type = $null
    foreach ($i in 1..60) {
        try { $type = (Invoke-WebRequest -UseBasicParsing "$url/good/v$version/SHA256SUMS").Headers['Content-Type']; break } catch { Start-Sleep -Milliseconds 500 }
    }
    Check "the stand-in serves SHA256SUMS as GitHub does ($type)" ("$type" -eq 'application/octet-stream')

    Check-Refused 'wrong checksum' "$url/wrong-sum" 'checksum mismatch'
    Check-Refused 'binary not listed' "$url/not-listed" 'not listed in SHA256SUMS'
    Check-Refused 'empty SHA256SUMS' "$url/empty-sums" 'not listed in SHA256SUMS'
    Check-Refused 'SHA256SUMS missing' "$url/no-sums" '404'
    Check-Refused 'binary missing' "$url/no-binary" '404'
    Check-Refused 'no connection' 'http://127.0.0.1:9' 'agora: .+\nagora: download or'

    $data = "$t\data"
    $exe = "$data\bin\$version\agora.exe"
    Launch $plugin $data "$url/wrong-sum" '--version'
    Launch $plugin $data "$url/good" '--version'
    Check 'a good release installs and runs, also after a refused one' ($rc -eq 0 -and $out -match 'downloading' -and $out -match "agora $([regex]::Escape($version))")
    Check 'the installed file is the released one, and the only one' ((Get-FileHash -LiteralPath $exe).Hash -eq $hash -and @(Get-ChildItem -Recurse -File $data).Count -eq 1)
    Launch $plugin $data 'http://127.0.0.1:9' '--version'
    Check 'an installed binary runs without a connection' ($rc -eq 0 -and $out -eq "agora $version")
    Launch $plugin $data 'http://127.0.0.1:9' '--no-such-option'
    Check "agora's exit code comes through ($rc)" ($rc -eq 2)

    $env:AGORA_BIN = $exe
    Launch $plugin "$t\unused" 'http://127.0.0.1:9' '--version'
    Check 'AGORA_BIN is used instead of a download' ($rc -eq 0 -and $out -eq "agora $version")
    Launch $plugin "$t\unused" 'http://127.0.0.1:9' '--no-such-option'
    Check "and its exit code comes through ($rc)" ($rc -eq 2)
    $env:AGORA_BIN = $null

    # The real thing once: GitHub's redirect, TLS and content type. 0.6.0 is a published release.
    Copy-Item -Recurse "$t\plugin" "$t\plugin 0.6.0"
    $manifest = "$t\plugin 0.6.0\.claude-plugin\plugin.json"
    [IO.File]::WriteAllText($manifest, [IO.File]::ReadAllText($manifest).Replace("`"$version`"", '"0.6.0"'))
    Launch "$t\plugin 0.6.0\bin\agora.cmd" "$t\data github" $null '--version'
    Check 'a published release installs from GitHub' ($rc -eq 0 -and $out -match 'agora 0\.6\.0')
} finally {
    if ($server) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
    foreach ($v in $saved.Keys) { [Environment]::SetEnvironmentVariable($v, $saved[$v]) }
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $t
}
if ($script:fail) { 'SOME FAILED'; exit 1 }
'ALL PASSED'
