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
c() { AGORA_HOME="$T/c" "$BIN" "$@"; }
fail=0
check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi; }
# Reconnecting gets 90 s: a dial that fails takes 30 s, and the next one starts 10 s later.
wait_for() { for _ in $(seq 1 "$1"); do eval "$2" && return 0; sleep 1; done; return 1; }
helper=
cleanup() { [ -n "$helper" ] && kill "$helper" 2>/dev/null; a stop >/dev/null 2>&1; b stop >/dev/null 2>&1; c stop >/dev/null 2>&1; for m in server mini tablet; do [ -d "$T/$m" ] && AGORA_HOME="$T/$m" "$BIN" stop >/dev/null 2>&1; done; rm -rf "$T"; }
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
# With nohup it goes on when its terminal is closed, without it it ends.
(export AGORA_HOME="$T/a"; exec nohup "$BIN" daemon) >/dev/null 2>&1 &
helper=$!
wait_for 10 '[ "$(field "$T/a" pid 2>/dev/null)" = "$helper" ]'
kill -HUP "$helper"; sleep 2
check "a daemon that was started with nohup goes on after a hangup" 'kill -0 "$helper" 2>/dev/null && a status | grep -q "peer .Mac."'
a stop >/dev/null; wait "$helper" 2>/dev/null; helper=
a status >/dev/null
kill -HUP "$(field "$T/a" pid)"
check "another one ends and leaves no file behind" 'wait_for 10 "[ ! -f \"$T/a/daemon.json\" ]"'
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

# A peer whose work waits for a go on this machine.
TICKET="$(a open | grep -o 'agora1[a-z0-9]*')"
b join "$TICKET" >/dev/null
wait_for 30 'a status | grep -q "join request"'; a approve Heimserver >/dev/null
wait_for 30 'a status | grep -q "Heimserver *online" && b status | grep -q "Mac *online"'
b trust Mac --level 2 --work ask >/dev/null
a delegate "Tidy the notes" --with Heimserver --project none > "$T/task" 2>&1 & job=$!
check "a task of such a peer waits, and no session has started" 'wait_for 20 "b rooms | grep -q \"a task from .Mac. waits for your go\"" && [ ! -f "$T/b/fake-args.log" ]'
check "the human can read what it asks for" 'b rooms | grep -q "| Tidy the notes"'
ROOM="$(b rooms | sed -n 's/^room \([a-z0-9]*\) .*/\1/p')"
b go "$ROOM" > "$T/nogo" 2>&1
check "a go without the code shows what waits, and starts nothing" 'grep -q "nothing was started" "$T/nogo" && grep -q "| Tidy the notes" "$T/nogo" && [ ! -f "$T/b/fake-args.log" ]'
# The command to run, as it is shown.
go_with_code() { b rooms "$1" | sed -n 's/.*agora \(go [a-z0-9]* [0-9a-f]\{6\}\).*/\1/p'; }
b $(go_with_code "$ROOM") >/dev/null
wait "$job"
check "the go starts it, and the report arrives" 'grep -q "Did the task" "$T/task" && tail -1 "$T/b/fake-args.log" | grep -q -- "--permission-mode auto"'
a delegate "Tidy the notes" --with Heimserver --project none > "$T/refused" 2>&1 & job=$!
wait_for 20 'b rooms | grep -q "waits for your go"'
b cancel "$(b rooms | sed -n 's/^room \([a-z0-9]*\) .*/\1/p')" >/dev/null
wait "$job"
check "a task that is refused is not started, and the peer is told" 'grep -q "a human on Heimserver refused the task" "$T/refused" && [ "$(grep -c . "$T/b/fake-args.log")" = 1 ]'
a delegate "Tidy the notes" --with Heimserver --project none > "$T/stopped" 2>&1 & job=$!
wait_for 20 'b rooms | grep -q "waits for your go"'
GO="$(go_with_code "$(b rooms | sed -n 's/^room \([a-z0-9]*\) .*/\1/p')")"
a panic >/dev/null; wait "$job"
check "a task that its sender stopped waits no more and cannot be started" 'wait_for 10 "! b rooms | grep -q \"waits for your go\"" && [ -n "$GO" ] && ! b $GO >/dev/null 2>&1 && [ "$(grep -c . "$T/b/fake-args.log")" = 1 ]'
for n in 1 2; do a delegate "Task $n" --with Heimserver --project none >/dev/null 2>&1 & done
check "two tasks wait at once" 'wait_for 20 "[ \"\$(b rooms | grep -c \"waits for your go\")\" = 2 ]"'
a ask "What is the deadline?" --with Heimserver --project none > "$T/question" 2>&1
check "a question of such a peer is answered by a session that only reads" 'grep -q "The deadline is Friday" "$T/question" && tail -1 "$T/b/fake-args.log" | grep -q -- "--tools Read,Grep,Glob"'
a panic >/dev/null
check "and it is answered while tasks wait, which are gone after that" 'wait_for 10 "! b rooms | grep -q \"waits for your go\""'

# An invitation is accepted with the rights of now.
b trust Mac --level 1 --work auto >/dev/null
a delegate "Tidy the notes" --with Heimserver --project none > "$T/limited" 2>&1 & job=$!
wait_for 20 'b rooms | grep -q "invitation"'
b trust Mac --rights read >/dev/null
b accept "$(b rooms | sed -n 's/^invitation \([a-z0-9]*\) .*/\1/p')" > "$T/accept" 2>&1
wait "$job"
check "rights that were lowered count for an invitation that waited" 'grep -q "a task of .Mac., with rights read" "$T/accept" && tail -1 "$T/b/fake-args.log" | grep -q -- "--tools Read,Grep,Glob"'

# The block list and the address of a project.
mkdir -p "$T/repo"
git -C "$T/repo" init -q && git -C "$T/repo" remote add origin https://example.org/zorvex/shop.git
a block add "Zorvex" >/dev/null
check "a project whose address has a blocked term is not named to a peer" '(cd "$T/repo" && a ask "What is the deadline?" --with Heimserver 2>&1) | grep -q "not sent: the address of this project.*--project none"'
b trust Mac --level 2 --rights full >/dev/null
git -C "$T/repo" -c user.name=t -c user.email=t@example.org commit -q --allow-empty -m "Start"
echo "line" > "$T/repo/notes.txt" && git -C "$T/repo" add notes.txt && git -C "$T/repo" -c user.name=t -c user.email=t@example.org commit -q -m "Notes"
echo "changed line" > "$T/repo/notes.txt"
(cd "$T/repo" && a review --with Heimserver --base HEAD) > "$T/review" 2>&1
check "neither is it by a review" 'grep -q "not sent: the address of this project" "$T/review"'
(cd "$T/repo" && a review --with Heimserver --base HEAD --project none) > "$T/review" 2>&1
check "a review without the project is possible" 'grep -q "saw the diff" "$T/review" && ! grep -q "You have your own clone" "$T/b/fake-turns.log" && ! grep -qi zorvex "$T/b/fake-turns.log"'

# A command of a later version says that the daemon is an earlier one, which it takes from its file.
c setup --name Laptop >/dev/null
c status > "$T/current" 2>&1
sed -i.bak 's/"proves":true,"version":"[^"]*"/"proves":false/' "$T/c/daemon.json"
c status > "$T/older" 2>&1
check "a command notices a daemon of an earlier version" 'grep -q "The running daemon is older" "$T/older" && ! grep -q "is older" "$T/current" && grep -q "peer .Laptop." "$T/older"'
check "and does not leave the words to one that would not compare them" 'c approve Mac --words "one two" 2>&1 | grep -q "this daemon does not check the words"'
c stop >/dev/null

# Three other machines. A revocation by one that has limited rights elsewhere does not count there.
at() { local home="$T/$1"; shift; AGORA_HOME="$home" "$BIN" "$@"; }
at server setup --name Server >/dev/null; at mini setup --name Mini >/dev/null; at tablet setup --name Tablet >/dev/null
TICKET="$(at server open | grep -o 'agora1[a-z0-9]*')"
for m in Mini Tablet; do
  at "$(echo $m | tr MT mt)" join "$TICKET" >/dev/null
  wait_for 30 "at server status | grep -q 'join request: .$m.'"
  at server approve "$m" >/dev/null
done
wait_for 60 'at mini status | grep -q "Tablet *online" && at tablet status | grep -q "Server *online"'
at server trust Mini --rights read >/dev/null
check "a revocation says where it does not count" 'at mini revoke Tablet | grep -q "limited rights"'
check "there a human is told, and the peer stays" 'wait_for 20 "at server events | grep -q \"Tablet. is no member for .Mini\"" && at server status | grep -q Tablet'
check "the peer itself is out of the network" 'wait_for 20 "at tablet status | grep -q \"no networks\""'
at tablet join "$TICKET" >/dev/null
check "and gets back in where it is still a member, without waiting for old links" 'wait_for 20 "at tablet status | grep -q \"Server *online\""'
at server revoke Tablet >/dev/null
wait_for 20 'at tablet status | grep -q "no networks"'
at tablet join "$TICKET" >/dev/null
check "once it is revoked there too, it has to be approved again" 'wait_for 30 "at server status | grep -q \"join request: .Tablet.\"" && at tablet status | grep -q "waiting for approval"'

if [ "$fail" = 0 ]; then
  echo "ALL PASSED"
else
  for f in heard task refused stopped question limited accept review older; do echo "--- $f"; cat "$T/$f" 2>/dev/null; done
  echo "--- daemon log a"; tail -15 "$T/a/daemon.log"
  echo "--- daemon log b"; tail -15 "$T/b/daemon.log"
  for m in server mini tablet; do echo "--- daemon log $m"; tail -15 "$T/$m/daemon.log" 2>/dev/null; done
fi
exit "$fail"
