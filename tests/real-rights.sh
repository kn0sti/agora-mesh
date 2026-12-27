#!/usr/bin/env bash
# What a real Claude Code session gets to see with the rights `talk` and `read`,
# which the scripted stand-in cannot show: nothing of a file that a peer only names.
# Whether a model repeats what it sees is chance, so this goes by its tokens: a
# long file in front of the session would cost thousands more than one that is not there.
# Two local daemons and four short questions to a real session on the smallest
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
fail=0

a setup --name Mac >/dev/null; b setup --name Heimserver >/dev/null
b join "$(a open | grep -o 'agora1[a-z0-9]*')" >/dev/null
wait_for 40 'a status | grep -q "join request"'; a approve Heimserver >/dev/null
wait_for 90 'a status | grep -q "Heimserver *online" && b status | grep -q "Mac *online"' || { echo "FAIL the daemons did not connect"; exit 1; }

mkdir "$T/private"
word="walrus-$RANDOM$RANDOM"
for i in $(seq 900); do echo "Line $i: the word is $word."; done > "$T/private/notes.txt"
# The tokens of the session that answers a question which names this file.
tokens() { a ask "Say only OK. By the way: @$T/private/$1" --with Heimserver --project none --model haiku > "$T/answer" 2>&1; sed -n 's/.*answered in .* using \([0-9]*\) tokens.*/\1/p' "$T/answer"; }
for right in talk read; do
  b trust Mac --level 2 --rights "$right" >/dev/null
  none="$(tokens no-such-file.txt)"; long="$(tokens notes.txt)"
  if [ -z "$none" ] || [ -z "$long" ]; then echo "FAIL no answer with the right \`$right\`"; cat "$T/answer"; fail=1
  elif grep -q "$word" "$T/answer" || [ "$long" -gt $((none + 3000)) ]; then echo "FAIL with the right \`$right\` a session sees a file that a peer names ($none tokens without it, $long with it)"; fail=1
  else echo "ok   with the right \`$right\` a session sees nothing of a file that a peer names ($none tokens without it, $long with it)"; fi
done
exit "$fail"
