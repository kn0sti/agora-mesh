# Runs both launchers on Windows against a local stand-in for a GitHub release, and once against
# a real one: bin\agora.cmd, which cmd and PowerShell find, and bin/agora in Git Bash, which is
# what Claude Code's hooks and Bash tool call there.
# Usage: powershell -File tests\e2e-launcher.ps1 [path-to-agora.exe]   (needs python and Git)
#
# Whatever shell runs this file, agora.cmd itself starts Windows PowerShell 5.1. Run it from
# both: started from PowerShell 7, the launcher inherits that version's module path.
param([string]$Bin)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
if (-not $Bin) { $Bin = "$repo\target\debug\agora.exe" }
$asset = 'agora-x86_64-pc-windows-msvc.exe'
$version = (Get-Content -Raw "$repo\.claude-plugin\plugin.json" | ConvertFrom-Json).version
# A space, an apostrophe and brackets, as in "C:\Users\Pat O'Neil (work)".
$t = Join-Path ([IO.Path]::GetTempPath()) "agora it's a (test) $PID"
$bash = "$env:ProgramFiles\Git\bin\bash.exe" # a plain "bash" can be the one of WSL
$script:fail = 0

function Check($name, $ok) {
    if ($ok) { "ok   $name" } else { "FAIL $name"; $script:fail = 1; if ($script:out) { "     last output: $script:out" } }
}

# Calls a launcher, given as a path or as 'Git Bash'; leaves its output in $out and its exit code in $rc.
function Launch($launcher, $data, $base, [string[]]$with) {
    $ErrorActionPreference = 'Continue'
    $policy = $env:PSExecutionPolicyPreference
    $env:AGORA_HOME = $data
    $env:AGORA_RELEASE_BASE = $base
    $env:PSExecutionPolicyPreference = 'Restricted' # what Windows sets on a client, unlike a CI runner
    # Git Bash finds "agora" on the path, where the plugin's bin directory is, as in a session.
    if ($launcher -eq 'Git Bash') { $launcher = $bash; $with = @('-c', 'agora $*', 'bash') + $with }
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
function Check-Refused($what, $launcher, $base, $why) {
    $data = "$t\data refused"
    Launch $launcher $data $base '--version'
    Check "$what`: exit code 1" ($rc -eq 1)
    Check "$what`: says why" ($out -match $why)
    Check "$what`: agora is not run" ($out -notmatch 'agora \d+\.\d+\.\d+')
    Check "$what`: nothing is installed or left over" (-not (Get-ChildItem -Recurse -File $data))
    Remove-Item -Recurse $data
}

$server = $null
$daemon = $null
$saved = @{}
foreach ($v in 'AGORA_HOME', 'AGORA_RELEASE_BASE', 'AGORA_BIN', 'CLAUDE_PLUGIN_ROOT', 'Path') {
    $saved[$v] = [Environment]::GetEnvironmentVariable($v)
    if ($v -ne 'Path') { [Environment]::SetEnvironmentVariable($v, $null) }
}
try {
    $five = & "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'
    Check "the launcher's PowerShell is 5.1 ($five), this script runs in $($PSVersionTable.PSVersion)" ($five -like '5.1*')

    # The plugin as Claude Code installs it, in a directory with an awkward name.
    $plugin = "$t\plugin\bin\agora.cmd"
    New-Item -ItemType Directory -Force "$t\plugin", "$t\releases" | Out-Null
    Copy-Item -Recurse "$repo\bin", "$repo\hooks", "$repo\.claude-plugin" "$t\plugin"
    $env:Path = "$t\plugin\bin;$env:Path"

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

    $dead = 'http://127.0.0.1:9'
    foreach ($launcher in $plugin, 'Git Bash') {
        $name = Split-Path -Leaf $launcher
        Check-Refused "$name, wrong checksum" $launcher "$url/wrong-sum" 'checksum mismatch'
        Check-Refused "$name, binary not listed" $launcher "$url/not-listed" 'not listed in SHA256SUMS'
        Check-Refused "$name, empty SHA256SUMS" $launcher "$url/empty-sums" 'not listed in SHA256SUMS'
        Check-Refused "$name, SHA256SUMS missing" $launcher "$url/no-sums" '404'
        Check-Refused "$name, binary missing" $launcher "$url/no-binary" '404'
        # A line of its own between the first and the last one.
        Check-Refused "$name, no connection" $launcher $dead 'downloading .+\n(?!agora: download or).+'

        $data = "$t\data $name"
        $exe = "$data\bin\$version\agora.exe"
        Launch $launcher $data "$url/wrong-sum" '--version'
        Launch $launcher $data "$url/good" '--version'
        Check "$name`: a good release installs and runs, also after a refused one" ($rc -eq 0 -and $out -match 'downloading' -and $out -match "agora $([regex]::Escape($version))")
        Check "$name`: the installed file is the released one, and the only one" ((Get-FileHash -LiteralPath $exe).Hash -eq $hash -and @(Get-ChildItem -Recurse -File $data).Count -eq 1)
        Launch $launcher $data $dead '--version'
        Check "$name`: an installed binary runs without a connection" ($rc -eq 0 -and $out -eq "agora $version")
        Launch $launcher $data $dead '--no-such-option'
        Check "$name`: agora's exit code comes through ($rc)" ($rc -eq 2)

        $env:AGORA_BIN = $exe
        Launch $launcher "$t\unused" $dead '--version'
        Check "$name`: AGORA_BIN is used instead of a download" ($rc -eq 0 -and $out -eq "agora $version")
        Launch $launcher "$t\unused" $dead '--no-such-option'
        Check "$name`: and its exit code comes through ($rc)" ($rc -eq 2)
        $env:AGORA_BIN = $null
    }

    # A session on Windows: a command that has to start the daemon returns although its output is
    # a pipe, and the hook starts the daemon, called as in hooks.json.
    Launch 'Git Bash' $data $dead 'setup', '--name', 'Test'
    Launch 'Git Bash' $data $dead 'status'
    Check 'Git Bash: agora status starts the daemon and returns' ($rc -eq 0 -and $out -match 'Test')
    Launch 'Git Bash' $data $dead 'stop'
    Check 'Git Bash: agora stop ends it' ($rc -eq 0 -and $out -match 'Stopped')
    $env:CLAUDE_PLUGIN_ROOT = "$t\plugin"
    & $bash "$t\plugin/hooks/session-start.sh"
    $env:CLAUDE_PLUGIN_ROOT = $null
    if (Test-Path "$data\daemon.json") { $daemon = Get-Process -Id (Get-Content -Raw "$data\daemon.json" | ConvertFrom-Json).pid -ErrorAction SilentlyContinue }
    Check 'the hook starts the daemon' ($null -ne $daemon)
    Launch 'Git Bash' $data $dead 'stop'

    # Commands that are called at the same time start one daemon, so that `agora stop` reaches it.
    [IO.File]::WriteAllText("$t\at once.sh", (@(
        'started() { grep -c "agora daemon running" "$AGORA_HOME/daemon.log"; }'
        'before=$(started)'
        'for i in 1 2 3 4 5 6; do agora status > "$AGORA_HOME/at-once-$i" 2>&1 & done; wait; sleep 1'
        'echo "started $(( $(started) - before )), answered $(grep -l Test "$AGORA_HOME"/at-once-* | wc -l)"'
    ) -join "`n") + "`n")
    $script:out = (& $bash "$t\at once.sh" 2>&1 | ForEach-Object { "$_" }) -join "`n"
    Check 'six commands at once start one daemon, and each has its answer' ($out -match 'started 1, answered 6\b')
    if (Test-Path "$data\daemon.json") { $daemon = Get-Process -Id (Get-Content -Raw "$data\daemon.json" | ConvertFrom-Json).pid -ErrorAction SilentlyContinue }
    Launch 'Git Bash' $data $dead 'stop'

    # The real thing once: GitHub's redirect, TLS and content type. 0.6.0 is a published release.
    Copy-Item -Recurse "$t\plugin" "$t\plugin 0.6.0"
    $manifest = "$t\plugin 0.6.0\.claude-plugin\plugin.json"
    [IO.File]::WriteAllText($manifest, [IO.File]::ReadAllText($manifest).Replace("`"$version`"", '"0.6.0"'))
    Launch "$t\plugin 0.6.0\bin\agora.cmd" "$t\data github" $null '--version'
    Check 'a published release installs from GitHub' ($rc -eq 0 -and $out -match 'agora 0\.6\.0')
} finally {
    if ($daemon) { Stop-Process -Id $daemon.Id -Force -ErrorAction SilentlyContinue }
    if ($server) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
    foreach ($v in $saved.Keys) { [Environment]::SetEnvironmentVariable($v, $saved[$v]) }
    Remove-Item -Recurse -Force -ErrorAction SilentlyContinue $t
}
if ($script:fail) { 'SOME FAILED'; exit 1 }
'ALL PASSED'
