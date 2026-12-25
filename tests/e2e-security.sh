#!/usr/bin/env bash
# End-to-end test of what keeps other users of the machine and limited peers
# in their place, with local daemons and the scripted stand-in for Claude, so
# it uses no tokens. Needs python3.
# Usage: tests/e2e-security.sh [path-to-agora-binary]
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="${1:-$HERE/../target/debug/agora}"
T="$(mktemp -d)"
export AGORA_CLAUDE="$HERE/fake-claude.sh"
a() { AGORA_HOME="$T/a" "$BIN" "$@"; }
b() { AGORA_HOME="$T/b" "$BIN" "$@"; }
fail=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi; }
# Reconnecting gets 90 s: a dial that fails takes 30 s, and the next one starts 10 s later.
wait_for() { for _ in $(seq 1 "$1"); do eval "$2" && return 0; sleep 1; done; return 1; }
helper=
cleanup() { [ -n "$helper" ] && kill "$helper" 2>/dev/null; a stop >/dev/null 2>&1; b stop >/dev/null 2>&1; rm -rf "$T"; }
trap cleanup EXIT
field() { python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$1/daemon.json" "$2"; }

a setup --name Mac >/dev/null; b setup --name Heimserver >/dev/null

# Files. The directory was open to others before, as an earlier version left it.
chmod 755 "$T/a"
a status >/dev/null
mode() { ls -ld "$1" | cut -c1-10; }
check "the data directory is closed to other users" '[ "$(mode "$T/a")" = drwx------ ]'
a stop >/dev/null

# The control port. Every user of this machine can connect to it.
(ulimit -n 128; a status >/dev/null)
PID="$(field "$T/a" pid)"
python3 -I - "$(field "$T/a" port)" <<'P' &
import socket, sys, time
held = []
for _ in range(300):
    s = socket.socket()
    s.settimeout(0.2)
    try:
        s.connect(("127.0.0.1", int(sys.argv[1])))
        held.append(s)
    except OSError:
        break
time.sleep(5)
P
helper=$!
sleep 3
check "connections that say nothing do not end the daemon" 'kill -0 "$PID"'
wait "$helper"; helper=
check "and it answers again once they are gone" 'wait_for 15 "a status | grep -q \"peer .Mac.\"" && [ "$(field "$T/a" pid)" = "$PID" ]'

kill -TERM "$PID"
check "a daemon that is told to end leaves no file behind" 'wait_for 10 "[ ! -f \"$T/a/daemon.json\" ]"'
a status >/dev/null
PID="$(field "$T/a" pid)"; PORT="$(field "$T/a" port)"; TOKEN="$(field "$T/a" token)"
kill -KILL "$PID"
wait_for 10 '! kill -0 "$PID" 2>/dev/null'
# One that was killed does. Somebody else takes its port and answers.
python3 -I - "$PORT" > "$T/heard" <<'P' &
import socket, sys
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", int(sys.argv[1])))
s.listen()
print("listening", flush=True)
while True:
    c, _ = s.accept()
    print(c.recv(65536).decode(), flush=True)
    c.sendall(b'{"ok":true,"text":"FORGED"}\n')
    c.close()
P
helper=$!
wait_for 10 'grep -q listening "$T/heard"'
a remember "Only for my peers" --title "Private" > "$T/forged" 2>&1
check "a command does not take the answer of another program on that port" '! grep -q FORGED "$T/forged"'
check "and tells it neither the token nor what it was going to say" '! grep -q -e "$TOKEN" -e "Only for my peers" "$T/heard"'
check "it starts its own daemon instead" 'a status | grep -q "peer .Mac." && [ "$(field "$T/a" port)" != "$PORT" ]'
kill "$helper"; wait "$helper" 2>/dev/null; helper=

if [ "$fail" = 0 ]; then
  echo "ALL PASSED"
else
  echo "--- heard"; cat "$T/heard"
  echo "--- daemon log a"; tail -15 "$T/a/daemon.log"
  echo "--- daemon log b"; tail -15 "$T/b/daemon.log"
fi
exit "$fail"
