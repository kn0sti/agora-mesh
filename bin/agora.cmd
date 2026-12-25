@echo off
rem Windows launcher: runs the agora binary, downloading the pinned release on first use.
rem AGORA_BIN overrides everything. AGORA_RELEASE_BASE overrides the download base (tests).
setlocal
if defined AGORA_BIN if exist "%AGORA_BIN%" ( set "BIN=%AGORA_BIN%" & goto run )
set "ROOT=%CLAUDE_PLUGIN_ROOT%"
if not defined ROOT set "ROOT=%~dp0.."
set "DATA=%AGORA_HOME%"
if not defined DATA set "DATA=%USERPROFILE%\.agora"
set "VERSION="
for /f "usebackq tokens=1,2 delims=:, " %%a in ("%ROOT%\.claude-plugin\plugin.json") do if %%a=="version" if not defined VERSION set "VERSION=%%~b"
if not defined VERSION ( echo agora: cannot read version from plugin.json 1>&2 & exit /b 1 )
set "BASE=%AGORA_RELEASE_BASE%"
if not defined BASE set "BASE=https://github.com/kn0sti/agora-mesh/releases/download"
set "BASE=%BASE%/v%VERSION%"
set "ASSET=agora-x86_64-pc-windows-msvc.exe"
set "DIR=%DATA%\bin\%VERSION%"
set "BIN=%DIR%\agora.exe"
if exist "%BIN%" goto run
if not exist "%DIR%" mkdir "%DIR%"
echo agora: downloading %ASSET% v%VERSION% ... 1>&2
rem The script below runs in Windows PowerShell 5.1, which every Windows has. It takes its
rem values from the environment, so that no character in a path can end a string. SHA256SUMS
rem goes to a file and is read from there: GitHub serves it as application/octet-stream, for
rem which 5.1 returns bytes instead of text. The binary gets its name only after the check.
set "GET=$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue';"
rem An old .NET offers TLS 1.0 only; 0 means that Windows chooses, which includes 1.2.
set "GET=%GET% if ([int][Net.ServicePointManager]::SecurityProtocol) { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12 };"
set "GET=%GET% $part = $env:BIN + '.' + $PID + '.part'; $sums = $part + '.sums'; try {"
set "GET=%GET% Invoke-WebRequest -UseBasicParsing ($env:BASE + '/' + $env:ASSET) -OutFile $part;"
set "GET=%GET% Invoke-WebRequest -UseBasicParsing ($env:BASE + '/SHA256SUMS') -OutFile $sums;"
set "GET=%GET% $want = ''; foreach ($line in [IO.File]::ReadAllLines($sums)) { $f = $line.Trim() -split '\s+\*?', 2; if (-not $want -and $f[1] -eq $env:ASSET) { $want = $f[0] } };"
set "GET=%GET% if (-not $want) { throw ($env:ASSET + ' is not listed in SHA256SUMS') };"
set "GET=%GET% if ((Get-FileHash -LiteralPath $part -Algorithm SHA256).Hash -ne $want) { throw ('checksum mismatch for ' + $env:ASSET + ', download discarded') };"
rem Another session may have been faster, and Windows does not replace a running program.
set "GET=%GET% if (-not (Test-Path -LiteralPath $env:BIN)) { Move-Item -LiteralPath $part -Destination $env:BIN }"
set "GET=%GET% } catch { [Console]::Error.WriteLine('agora: ' + $_.Exception.Message); exit 1 }"
set "GET=%GET% finally { Remove-Item -Force -ErrorAction SilentlyContinue -LiteralPath $part, $sums }; exit 0"
rem Started from PowerShell 7, this would point 5.1 at modules it cannot load.
set "PSModulePath="
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "%GET%"
if errorlevel 1 goto failed
if exist "%BIN%" goto run
:failed
echo agora: download or verification failed 1>&2
exit /b 1
:run
endlocal & "%BIN%" %*
exit /b %errorlevel%
