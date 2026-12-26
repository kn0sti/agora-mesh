#!/usr/bin/env bash
# Looks whether the files that the launcher of this checkout downloads are published: SHA256SUMS of
# the version in plugin.json, and the seven files it lists. CI runs it on main, because that is where
# new installations get their launcher; see "Releases" in CONTRIBUTING.md.
# Ends with 1 if a file is missing and with 2 if that is not known.
# Usage: tests/check-release.sh   (AGORA_RELEASE_BASE: another place than GitHub, for tests)
set -u
REPO="$(cd "$(dirname "$0")/.." && pwd)"
V="$(sed -n 's/.*"version" *: *"\([^"]*\)".*/\1/p' "$REPO/.claude-plugin/plugin.json" | head -n1)"
BASE="${AGORA_RELEASE_BASE:-https://github.com/kn0sti/agora-mesh/releases/download}/v$V"
missing() {
  echo "Version $V, which plugin.json names, is not published in full: $1."
  echo "On main this means that new installations fail. Publish it, or put main back to the last published version (CONTRIBUTING.md, \"Releases\")."
  exit 1
}
get() { # file, options of curl; prints what it gets
  local answer code nl=$'\n'
  # With -f the text of an error that curl tries again after does not get into the answer.
  answer="$(curl -fsL --retry 3 --max-time 60 -w '\n%{http_code}' "${@:2}" "$BASE/$1")"
  code="${answer##*"$nl"}"
  case "$code" in
    200) printf '%s\n' "${answer%"$nl"*}" ;;
    404) return 1 ;;
    *) echo "Not known whether $BASE/$1 is there: the answer was ${code:-none}." >&2; return 2 ;;
  esac
}
sums="$(get SHA256SUMS)"; rc=$?
[ "$rc" = 2 ] && exit 2
[ "$rc" = 1 ] && missing "it has no SHA256SUMS"
files="$(printf '%s\n' "$sums" | awk 'NF == 2 { sub(/^\*/, "", $2); print $2 }')"
n="$(printf '%s\n' "$files" | grep -c .)"
[ "$n" = 7 ] || missing "SHA256SUMS lists $n files instead of 7"
for file in $files; do
  get "$file" -I >/dev/null; rc=$?
  [ "$rc" = 2 ] && exit 2
  [ "$rc" = 1 ] && missing "$file is listed and not there"
done
echo "Version $V is published with all $n files."
