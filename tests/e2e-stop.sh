#!/usr/bin/env bash
# End-to-end test of what is left when a machine stops: `agora panic`, `agora stop`
# and a daemon that is killed, with local daemons and the scripted stand-in for
# Claude, so it uses no tokens.
# Usage: tests/e2e-stop.sh [path-to-agora-binary]
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="${1:-$HERE/../target/debug/agora}"
T="$(mktemp -d)"
export AGORA_CLAUDE="$HERE/fake-claude.sh"
a() { AGORA_HOME="$T/a" "$BIN" "$@"; }
b() { AGORA_HOME="$T/b" "$BIN" "$@"; }
fail=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi; }
wait_for() { for _ in $(seq 1 "$1"); do eval "$2" && return 0; sleep 1; done; return 1; }
cleanup() { for m in a b c b.called b.daemon; do AGORA_HOME="$T/$m" "$BIN" stop >/dev/null 2>&1; done; rm -rf "$T"; }
trap cleanup EXIT
both_online() { wait_for 90 'a status | grep -q "Heimserver *online" && b status | grep -q "Mac *online"'; sleep 2; }
newest() { ls -t "$T/$1/rooms" | head -1; }
pid() { sed -n 's/.*"pid" *: *\([0-9]*\).*/\1/p' "$T/$1/daemon.json" 2>/dev/null; }
# The command that a session runs writes a line every 0.2 seconds.
runs() { local n; n="$(wc -c < "$T/$1/command.log")"; sleep 1; [ "$(wc -c < "$T/$1/command.log")" -gt "$n" ]; }

a setup --name Mac >/dev/null; b setup --name Heimserver >/dev/null
TICKET="$(a open | grep -o 'agora1[a-z0-9]*')"
b join "$TICKET" >/dev/null
wait_for 30 'a status | grep -q "join request"'; a approve Heimserver >/dev/null
wait_for 30 'b status | grep -q "Mac *online"'
b trust Mac --level 2 >/dev/null
git init -q --bare "$T/origin.git"
for r in repoA repoB; do
  git clone -q "$T/origin.git" "$T/$r" 2>/dev/null
  git -C "$T/$r" -c user.name=t -c user.email=t@example.org commit -q --allow-empty -m start
  git -C "$T/$r" push -q origin HEAD 2>/dev/null
done
b project add "$T/repoB" >/dev/null
a stop >/dev/null; b stop >/dev/null
export FAKE_SPLIT=1; a status >/dev/null
command_on_b() { FAKE_COMMAND="${1:-1}" AGORA_HOME="$T/b" "$BIN" status >/dev/null; both_online; rm -f "$T/b/command.log"; }
command_on_b

# 1. `agora panic` ends a command that a session is running, whatever process group it has.
(cd "$T/repoA" && a discuss "Build it, and panic" --with Heimserver --turns 3 --remember none > "$T/out1" 2>&1) &
check "a session runs a command" 'wait_for 30 "[ -s \"$T/b/command.log\" ]" && runs b'
b panic >/dev/null
# The answer to `agora panic` comes first, the end of the sessions right after it. On a busy Mac that took over a second.
check "agora panic ends the command too" 'wait_for 5 "! runs b"'
wait
check "the room is told, and closes with that package open" 'grep -A2 "Heimserver · BLOCKED" "$T/a/rooms/$(newest a)/log.md" | grep -q "stopped by .agora panic." && grep -q "closed: work finished with open packages" "$T/out1"'

# The same on the machine that opened the room: nobody follows it any more, so the package of the other machine ends too.
rm -f "$T/b/command.log"
(cd "$T/repoA" && a discuss "Build it, and panic here" --with Heimserver --turns 3 --remember none > "$T/out1b" 2>&1) &
wait_for 30 '[ -s "$T/b/command.log" ]'
ROOM1B="$(newest b)"
BRANCH="agora/$ROOM1B/heimserver"
git -C "$T/repoB" checkout -q -b "$BRANCH"
git -C "$T/repoB" -c user.name=t -c user.email=t@example.org commit -q --allow-empty -m "Half of it"
echo "not finished" > "$T/repoB/wip.txt"
check "another machine builds a package for a room opened here" 'runs b'
HEAD1B="$(git -C "$T/repoB" rev-parse --short "$BRANCH")"
a panic >/dev/null
check "agora panic here ends its session there, with the command" 'wait_for 5 "! runs b" && wait_for 5 "b rooms | grep -q \"no rooms\""'
wait
for f in log.md result.md; do
  check "$f there says why, and what git knows about the branch" 'grep -A1 "Package #2 \"frontend\": .*stopped by .agora panic. on the machine that opened the room" "$T/b/rooms/$ROOM1B/$f" | grep -q "Checked on Heimserver: .$BRANCH. is at $HEAD1B \"Half of it\" and not pushed: it exists on that machine only; 1 changed file in that clone is not committed"'
done
check "its clone is as it was" '[ "$(git -C "$T/repoB" rev-parse --short HEAD)" = "$HEAD1B" ] && [ "$(git -C "$T/repoB" symbolic-ref --short HEAD)" = "$BRANCH" ] && [ "$(cat "$T/repoB/wip.txt")" = "not finished" ]'
check "the command that opened the room says that it was stopped" 'grep -q "room stopped by .agora panic." "$T/out1b"'

# 2. `agora stop` does the same, and the others hear of it at once, not when the machine is back.
rm -f "$T/b/command.log"
(cd "$T/repoA" && a discuss "Build it, and stop" --with Heimserver --turns 3 --remember none > "$T/out2" 2>&1) &
wait_for 30 '[ -s "$T/b/command.log" ]'
ROOM2="$(newest b)"
LOG2="$T/a/rooms/$ROOM2/log.md"
b watch "$ROOM2" > "$T/watch2" 2>&1 & watching=$!
sleep 1
b stop >/dev/null
check "agora stop ends the command too" '! runs b'
check "the room is told at once that the machine is gone" 'wait_for 5 "grep -A1 \"Heimserver · LEFT\" \"$LOG2\" | grep -q \"its daemon was stopped\""'
check "its package goes to a peer that is there, and the room finishes" 'wait_for 20 "grep -q \"closed: work finished;\" \"$T/out2\"" && grep -A1 "Mac · HANDOVER" "$LOG2" | grep -q "frontend goes from Heimserver to Mac: Heimserver left the room" && [ "$(grep -c "Mac · DONE" "$LOG2")" = 2 ]'
check "agora watch on the machine that stopped comes to an end" 'wait_for 5 "! kill -0 $watching 2>/dev/null" && grep -q "^Closed: its daemon was stopped" "$T/watch2"'
kill "$watching" 2>/dev/null
command_on_b; wait
check "it still knows the room afterwards" 'b stats | grep -q "^$ROOM2 *joined.*its daemon was stopped" && b wait "$ROOM2" | grep -q "its daemon was stopped"'

# 3. The machine that opened the room stops. Its command gets an answer, and the peer lets go of the room.
a stop >/dev/null; b stop >/dev/null
export FAKE_STUBBORN=1 FAKE_DELAY=0.4; a status >/dev/null; b status >/dev/null; unset FAKE_STUBBORN FAKE_DELAY; both_online
(cd "$T" && a discuss "Argue, and stop" --with Heimserver --turns 30 --project none --remember none > "$T/out3" 2>&1) &
wait_for 20 'b rooms | grep -q "^room "'; sleep 2
ROOM3="$(newest b)"
a stop >/dev/null
check "the command that opened the room says why it ended" 'wait_for 5 "grep -q \"the daemon of the machine that opened the room was stopped\" \"$T/out3\""'
check "the peer closes the room while the opener is away" 'wait_for 5 "b rooms | grep -q \"no rooms\"" && grep -q "was stopped" "$T/b/rooms/$ROOM3/result.md"'

# 4. A daemon that is killed can say nothing. The next one closes what it left.
export FAKE_STUBBORN=1 FAKE_DELAY=0.4; a status >/dev/null; unset FAKE_STUBBORN FAKE_DELAY; wait; both_online
(cd "$T" && a discuss "Argue, and be killed" --with Heimserver --turns 30 --project none --remember none > "$T/out4" 2>&1) &
wait_for 20 'b rooms | grep -q "^room "'; sleep 2
ROOM4="$(newest b)"
kill -KILL "$(pid b)"
sleep 1; b status >/dev/null
b watch "$ROOM4" > "$T/watch4" 2>&1 & watching=$!
check "a room that a killed daemon left is closed by the next one" 'wait_for 5 "! kill -0 $watching 2>/dev/null" && grep -q "^Closed: the daemon of Heimserver ended before the room did" "$T/watch4"'
kill "$watching" 2>/dev/null
check "a room that was closed is not closed again" '[ "$(grep -c "^Closed: " "$T/b/rooms/$ROOM2/log.md")" = 1 ] && [ "$(grep -c "^Closed: " "$T/b/rooms/$ROOM4/log.md")" = 1 ]'
wait

# 5. Commands that are called at the same time start one daemon, so that `agora stop` reaches the one there is.
started() { grep -c "agora daemon running" "$T/c/daemon.log"; }
c() { AGORA_HOME="$T/c" "$BIN" "$@"; }
c setup --name Third >/dev/null
for i in $(seq 1 8); do c status > "$T/c$i" 2>&1 & done; wait
check "eight commands at once start one daemon, and each has its answer" '[ "$(started)" = 1 ] && [ "$(grep -l "Third" "$T"/c[1-8] | wc -l)" -eq 8 ]'
c stop >/dev/null; c status >/dev/null
check "a command right after agora stop starts the next one" '[ "$(started)" = 2 ] && c status | grep -q Third'
PID="$(pid c)"
c stop >/dev/null
check "after agora stop none is left" 'wait_for 10 "! kill -0 $PID 2>/dev/null" && sleep 2 && [ "$(started)" = 2 ] && [ ! -e "$T/c/daemon.json" ]'

# 6. What a command of a session left running ends with the session too, but not a daemon that the session started.
# On a Mac the first is not found.
if [ "$(uname)" = Linux ]; then
  for m in b.called b.daemon; do AGORA_HOME="$T/$m" "$BIN" setup --name Other >/dev/null; done
  a stop >/dev/null; b stop >/dev/null; a status >/dev/null; command_on_b 2
  (cd "$T/repoA" && a discuss "Build it, and leave something" --with Heimserver --turns 3 --remember none > "$T/out6" 2>&1) &
  check "a command goes on without its shell, and two daemons were started" 'wait_for 30 "[ -s \"$T/b/command.log\" ] && [ -n \"\$(pid b.called)\" ] && [ -n \"\$(pid b.daemon)\" ]" && runs b'
  CALLED="$(pid b.called)"; DAEMON="$(pid b.daemon)"
  check "neither daemon has the ID of the session" '! grep -qz "^AGORA_SESSION_ID=" "/proc/$CALLED/environ" "/proc/$DAEMON/environ"'
  b panic >/dev/null
  check "agora panic ends what the command left" 'wait_for 5 "! runs b"'
  check "the daemons go on" 'kill -0 "$CALLED" && kill -0 "$DAEMON"'
  wait
fi

if [ "$fail" = 0 ]; then
  echo "ALL PASSED"
else
  for f in out1 out1b out2 watch2 out3 out4 watch4 c1 c8 c/daemon.log out6 b.called/daemon.log b.daemon/daemon.log; do echo "--- $f"; cat "$T/$f" 2>/dev/null; done
  echo "--- room log 1b on b"; cat "$T/b/rooms/$ROOM1B/log.md"
  echo "--- room log 2"; cat "$LOG2"
  echo "--- daemon log a"; tail -15 "$T/a/daemon.log"
  echo "--- daemon log b"; tail -15 "$T/b/daemon.log"
fi
exit "$fail"
