#!/usr/bin/env bash
# Runs bin/agora against a local stand-in for a GitHub release. Its counterpart for Windows is
# e2e-launcher.ps1.
# Usage: tests/e2e-launcher.sh [path-to-agora-binary]   (needs python3)
set -u
REPO="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${1:-$REPO/target/debug/agora}"
# A space, an apostrophe and a backslash, for which sha256sum changes its output.
T="$(mktemp -d)/it's a \\ test"
mkdir -p "$T/plugin" "$T/releases"
fail=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; echo "     last output: $out"; fail=1; fi; }
cleanup() { kill "$server" $busy 2>/dev/null; rm -rf "$(dirname "$T")"; }
server=; busy=; out=
trap cleanup EXIT
unset AGORA_BIN CLAUDE_PLUGIN_ROOT

cp -R "$REPO/bin" "$REPO/.claude-plugin" "$T/plugin/"
V="$(sed -n 's/.*"version" *: *"\([^"]*\)".*/\1/p' "$REPO/.claude-plugin/plugin.json" | head -n1)"
launch() { # data directory, release, arguments
  local data="$1" base="$2"; shift 2
  out="$(AGORA_HOME="$data" AGORA_RELEASE_BASE="$base" "$T/plugin/bin/agora" "$@" 2>&1)"; rc=$?
}

DEAD=http://127.0.0.1:9
launch "$T/data" "$DEAD" --version
ASSET="$(echo "$out" | sed -n 's/^agora: downloading \(agora-[^ ]*\) .*/\1/p')"
check "names the file for this platform ($ASSET)" '[ -n "$ASSET" ]'
HASH="$( (sha256sum <"$BIN" 2>/dev/null || shasum -a 256 <"$BIN") | cut -d" " -f1)"
WRONG="$(printf '0%.0s' $(seq 64))"
release() { mkdir -p "$T/releases/$1/v$V"; cp "$BIN" "$T/releases/$1/v$V/$ASSET"; [ -z "${2+x}" ] || printf "$2\n" >"$T/releases/$1/v$V/SHA256SUMS"; }
release good "$WRONG  agora-other\n$HASH  $ASSET"
release wrong-sum "$HASH  agora-other\n$WRONG  $ASSET"
release not-listed "$HASH  $ASSET.old"
release empty-sums ""
release no-sums
release no-binary "$HASH  $ASSET"; rm "$T/releases/no-binary/v$V/$ASSET"

PORT="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
(cd "$T/releases" && exec python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1) & server=$!
URL="http://127.0.0.1:$PORT"
for _ in $(seq 60); do curl -fs "$URL/" >/dev/null && break; sleep 0.5; done

refused() { # name, release, reason
  why="$3"
  launch "$T/data" "$2" --version
  check "$1: refused with the reason, nothing installed or left over" \
    '[ "$rc" = 1 ] && echo "$out" | grep -q "^agora: .*$why" && ! echo "$out" | grep -q "^agora [0-9]" && [ -z "$(find "$T/data" -type f)" ]'
}
refused "wrong checksum" "$URL/wrong-sum" "checksum mismatch"
refused "binary not listed" "$URL/not-listed" "not listed in SHA256SUMS"
refused "empty SHA256SUMS" "$URL/empty-sums" "not listed in SHA256SUMS"
refused "SHA256SUMS missing" "$URL/no-sums" "download failed: .*/SHA256SUMS"
refused "binary missing" "$URL/no-binary" "download failed: .*/$ASSET"
refused "no connection" "$DEAD" "download failed"

launch "$T/data" "$URL/good" --version
check "a good release installs and runs" '[ "$rc" = 0 ] && echo "$out" | grep -q "downloading" && echo "$out" | grep -qx "agora $V"'
check "and leaves only the released file" '[ "$(find "$T/data" -type f)" = "$T/data/bin/$V/agora" ] && cmp -s "$BIN" "$T/data/bin/$V/agora" && [ "$(find "$T/data" -type d | wc -l)" -eq 3 ]'
launch "$T/data" "$DEAD" --version
check "an installed binary runs without a connection" '[ "$rc" = 0 ] && [ "$out" = "agora $V" ]'
launch "$T/data" "$DEAD" --no-such-option
check "agora's exit code comes through" '[ "$rc" = 2 ]'

# Hook, monitor and session may all make the first call.
pids=()
for i in 1 2 3 4; do (launch "$T/data at once" "$URL/good" --version; [ "$rc" = 0 ] && echo "$out" | grep -qx "agora $V") & pids+=($!); done
at_once=0
for p in "${pids[@]}"; do wait "$p" || at_once=1; done
check "four first calls at once all run" '[ "$at_once" = 0 ] && [ "$(find "$T/data at once" -type f)" = "$T/data at once/bin/$V/agora" ]'

# What CI asks on main: whether the version there has files to download.
published() { # release, exit code, what it says
  out="$(AGORA_RELEASE_BASE="$2" "$BASH" "$REPO/tests/check-release.sh" 2>&1)"; rc=$?
  want="$3" says="$4"
  check "the check of a release: $1" '[ "$rc" = "$want" ] && echo "$out" | grep -q "$says"'
}
all="$T/releases/all/v$V"; mkdir -p "$all"
for n in 1 2 3 4 5 6 7; do echo "$n" >"$all/agora-$n"; echo "$HASH  agora-$n"; done >"$all/SHA256SUMS"
published "all files are there" "$URL/all" 0 "Version $V is published with all 7 files"
rm "$all/agora-5"
published "a file is missing" "$URL/all" 1 "agora-5 is listed and not there"
published "the list is too short" "$URL/good" 1 "lists 2 files instead of 7"
published "there is no release" "$URL/nothing" 1 "it has no SHA256SUMS"
# A server that fails once, with a page that says so, and then answers.
cat >"$T/busy.py" <<'END'
import http.server
seen = set()
class Busy(http.server.SimpleHTTPRequestHandler):
    def do_GET(self):
        if self.path in seen:
            return super().do_GET()
        seen.add(self.path)
        page = b"<html>\nTry again later\n</html>\n"
        self.send_response(503)
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)
    def log_message(self, *args):
        pass
server = http.server.HTTPServer(("127.0.0.1", 0), Busy)
print(server.server_port, flush=True)
server.serve_forever()
END
echo 5 >"$all/agora-5"
(cd "$T/releases" && exec python3 "$T/busy.py" >"$T/busy.port") & busy=$!
for _ in $(seq 60); do [ -s "$T/busy.port" ] && break; sleep 0.5; done
published "the server fails once" "http://127.0.0.1:$(cat "$T/busy.port")/all" 0 "Version $V is published with all 7 files"
published "nobody answers, which is not the same" "$DEAD" 2 "Not known whether"

if [ "$fail" = 0 ]; then echo "ALL PASSED"; else echo "SOME FAILED"; fi
exit "$fail"
