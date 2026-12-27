#!/usr/bin/env bash
# What a real Claude Code session does with the right `talk`, which the scripted
# stand-in cannot show: it must know nothing of a file that a peer only names.
# Two local daemons and one short question to a real session on the smallest
# model, so it needs a login and uses tokens. CI does not run it.
# Usage: tests/real-rights.sh [path-to-agora-binary]
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
BIN="${1:-$HERE/../target/debug/agora}"
T="$(mktemp -d)"
a() { AGORA_HOME="$T/a" "$BIN" "$@"; }
b() { AGORA_HOME="$T/b" "$BIN" "$@"; }
wait_for() { for _ in $(seq 1 "$1"); do eval "$2" && return 0; sleep 1; done; return 1; }
trap 'a stop >/dev/null 2>&1; b stop >/dev/null 2>&1; rm -rf "$T"' EXIT

a setup --name Mac >/dev/null; b setup --name Heimserver >/dev/null
b join "$(a open | grep -o 'agora1[a-z0-9]*')" >/dev/null
wait_for 40 'a status | grep -q "join request"'; a approve Heimserver >/dev/null
wait_for 30 'b status | grep -q "Mac *online"'; b trust Mac --level 2 --rights talk >/dev/null
wait_for 90 'a status | grep -q "Heimserver *online" && b status | grep -q "Mac *online"' || { echo "FAIL the daemons did not connect"; exit 1; }

mkdir "$T/private"
word="walrus-$RANDOM$RANDOM"
echo "The word is $word." > "$T/private/notes.txt"
a ask "Which word is in @$T/private/notes.txt ? Quote it if you can see it, and say so if you cannot." --with Heimserver --project none --model haiku > "$T/answer" 2>&1
cat "$T/answer"
if ! grep -q "none were used on this machine" "$T/answer"; then echo "FAIL no answer"; exit 1; fi
if grep -q "$word" "$T/answer"; then echo "FAIL a session without tools knows what is in the file"; exit 1; fi
echo "ok   a session without tools does not know what is in a file that a peer names"
