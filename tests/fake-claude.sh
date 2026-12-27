#!/usr/bin/env bash
# Stand-in for `claude -p --input-format stream-json` in tests. Reads one JSON
# line per turn and answers with a result line, without using any tokens.
#   FAKE_STUBBORN=1  never agrees, to test the budgets
#   FAKE_ASK=1       asks a human on its first turn, agrees once a human answered
#   FAKE_SPLIT=1     proposes a split of the work on its first turn
#   FAKE_SPLIT=2     the same, with two packages for the opener
#   FAKE_PASS=1      has nothing to add on its first turn, agrees afterwards
#   FAKE_LIMIT=1     fails with a usage-limit error when asked to work on a package
#   FAKE_COMMIT=1    commits a first step on the package's branch before anything else
#   FAKE_COMMIT=2    the same, with a "Next:" line, and pushes it
#   FAKE_COMMIT=3    commits step by step for three seconds, changes "shared notes.txt", and pushes
#   FAKE_COMMIT=4    pushes a first step and keeps a second one, which changes "shared notes.txt", to itself
#   FAKE_BLOCKED=1   reports a package as blocked
#   FAKE_COMMAND=1   runs a command for 20 seconds before it reports on a package, in a process group of
#                    its own like every command of Claude Code; it writes to $AGORA_HOME/command.log
#   FAKE_COMMAND=2   the same command is left running by a shell that has ended, while two other commands, for
#                    20 seconds, have started the daemon of $AGORA_HOME.called, and that of $AGORA_HOME.daemon
#                    with `agora daemon`
#   FAKE_WAITS=1     only passes, and divides the work when the room is about to close
#   FAKE_LAST=TEXT   answers this when the room is about to close, or fails with a usage-limit error if it is "limit"
#   FAKE_AGAIN=TEXT  answers this when it is asked whether that was a split, or for the names of peers in it
#   FAKE_CRITIC=1    picks a hole whenever it is asked to be a proposal's critic
#   FAKE_NOREPORT=1  answers a package with a tool call written as text, and reports when asked again
#                    (after one more commit with FAKE_COMMIT=3)
#   FAKE_NOREPORT=2  the same, and does not report when asked again either
#   FAKE_CACHED=N    N of the 100 input tokens of every answer came from the cache; without it nothing is said of that
#   FAKE_UTIL        utilization it reports with every turn (default 0.42)
#   FAKE_DELAY       seconds to wait before every answer
# The arguments of every start are appended to $AGORA_HOME/fake-args.log, and
# what it is told in every turn to $AGORA_HOME/fake-turns.log.
# A start that is pointed at another model service is noted in
# $AGORA_HOME/fake-env.log: the address, whether the key is the one in
# FAKE_EXPECT_TOKEN (the key itself is not written), and the Anthropic key it sees.
[ -n "${AGORA_HOME:-}" ] && echo "$*" >> "$AGORA_HOME/fake-args.log"
if [ -n "${AGORA_HOME:-}" ] && [ -n "${ANTHROPIC_BASE_URL:-}" ]; then
  ok=no; [ "${ANTHROPIC_AUTH_TOKEN:-}" = "${FAKE_EXPECT_TOKEN:-}" ] && ok=yes
  echo "base=$ANTHROPIC_BASE_URL token_ok=$ok api_key=[${ANTHROPIC_API_KEY-unset}] model=${ANTHROPIC_MODEL:-}" >> "$AGORA_HOME/fake-env.log"
fi
n=0
human=0
memory=""
answer() {
  [ -n "${FAKE_DELAY:-}" ] && sleep "$FAKE_DELAY"
  printf '{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","resetsAt":4102444800,"unifiedWindows":{"five_hour":{"utilization":%s,"resetsAt":4102444800,"status":"allowed"}}}}\n' "${FAKE_UTIL:-0.42}"
  printf '{"type":"result","is_error":false,"result":"%s","usage":{"input_tokens":%s,%s"output_tokens":10}}\n' \
    "$1" "$((100 - ${FAKE_CACHED:-0}))" "${FAKE_CACHED:+\"cache_read_input_tokens\":$FAKE_CACHED,}"
}
limit() {
  printf '{"type":"result","is_error":true,"api_error_status":429,"result":"You have hit your usage limit","usage":{"input_tokens":0,"output_tokens":0}}\n'
}
while IFS= read -r line; do
  [ -n "${AGORA_HOME:-}" ] && printf '%s\n' "$line" >> "$AGORA_HOME/fake-turns.log"
  case "$line" in *"· HUMAN]"*) human=1 ;; esac
  # Says so once it has been told about a new shared-memory entry.
  case "$line" in *"[shared memory, new]"*) memory=" saw-memory-notice" ;; esac
  case "$line" in
    *"No work phase will start by itself"*)
      if [ "${FAKE_LAST:-}" = limit ]; then limit; continue; fi
      if [ -n "${FAKE_LAST:-}" ]; then answer "$FAKE_LAST"; continue; fi ;;
    *"It is not clear whether this is to start work"*|*"Your split gives no peer a package"*) answer "${FAKE_AGAIN:-The plan once more.}"; continue ;;
  esac
  # Agrees with everybody and waits for the work to begin, until the room is about to close.
  if [ "${FAKE_WAITS:-0}" = 1 ]; then
    case "$line" in
      *"No work phase will start by itself"*) answer "SPLIT_WORK\\n- Mac: backend\\n- Heimserver: frontend"; continue ;;
      *"· SPLIT_WORK"*"Your turn"*) answer "CONSENSUS\\nAgreed."; continue ;;
      *"Your turn"*) answer "PASS\\nI wait for the name of my branch."; continue ;;
    esac
  fi
  case "$line" in
    *"Review this change"*)
      case "$line" in
        *"+changed line"*) answer "notes.txt:1 - saw the diff - looks fine" ;;
        *) answer "no diff arrived" ;;
      esac ;;
    *"connection test"*) answer "ANSWER\\napple" ;;
    *"Which word did you reply with"*) answer "ANSWER\\napple" ;;
    *"Reply with only the word: "*) answer "one" ;;
    *"hands you a task"*) answer "DONE\\nDid the task. cwd=$(basename "$PWD")" ;;
    *"asks you one question"*) answer "The deadline is Friday. cwd=$(basename "$PWD")" ;;
    *"The work phase is over"*) answer "WORKRESULT: all packages are reported." ;;
    *"That was not a report"*)
      if [ "${FAKE_COMMIT:-0}" = 3 ]; then step "Once more"; sleep 1.5; fi
      if [ "${FAKE_NOREPORT:-0}" = 2 ]; then answer "Let me look at the files first."
      else answer "DONE\\nDid the work once I was asked again."
      fi ;;
    *"Work phase. Package #"*)
      branch="$(printf '%s' "$line" | sed -n 's/.*on the branch `\([^`]*\)`.*/\1/p')"
      if [ "${FAKE_COMMAND:-0}" = 1 ]; then
        set -m
        bash -c 'bash -c "for _ in \$(seq 100); do echo works; sleep 0.2; done" & wait' >> "$AGORA_HOME/command.log" &
        wait; set +m
      elif [ "${FAKE_COMMAND:-0}" = 2 ]; then
        set -m
        bash -c '(for _ in $(seq 100); do echo works; sleep 0.2; done) &' >> "$AGORA_HOME/command.log"
        AGORA_HOME="$AGORA_HOME.daemon" bash -c '(agora daemon &); sleep 20' > /dev/null 2>&1 &
        AGORA_HOME="$AGORA_HOME.called" bash -c 'agora status; sleep 20' > /dev/null 2>&1 &
        wait; set +m
      fi
      step() { git add -A; git -c user.name=fake -c user.email=fake@example.org commit -q --allow-empty -m "$1" 2>/dev/null; }
      if [ "${FAKE_COMMIT:-0}" = 3 ]; then
        git checkout -q -b "$branch" 2>/dev/null
        echo "$branch" > "shared notes.txt"
        step "First step for Zorvex"; sleep 1.5
        step "Second step"; step "Third step"; sleep 1.5
        step "Last step"; git push -q origin "$branch" 2>/dev/null
      elif [ "${FAKE_COMMIT:-0}" = 4 ]; then
        git checkout -q -b "$branch" 2>/dev/null
        step "Pushed step"; git push -q origin "$branch" 2>/dev/null
        echo "$branch" > "shared notes.txt"; step "Kept step"
      elif [ "${FAKE_COMMIT:-0}" != 0 ]; then
        git checkout -q -b "$branch" 2>/dev/null
        git -c user.name=fake -c user.email=fake@example.org commit -q --allow-empty -m "Half the work" -m "Next: the second half" 2>/dev/null
        echo "not finished" > wip.txt
        [ "$FAKE_COMMIT" = 2 ] && git push -q origin "$branch" 2>/dev/null
      fi
      if [ "${FAKE_LIMIT:-0}" = 1 ]; then limit
      elif [ "${FAKE_BLOCKED:-0}" = 1 ]; then answer "BLOCKED\\nThe tests fail."
      elif [ "${FAKE_NOREPORT:-0}" != 0 ]; then answer "Bash<arg_key>command</arg_key><arg_value>git status</arg_value>"
      else
        plan=""
        case "$line" in *"The room agreed on this plan"*) plan=" got-the-plan" ;; esac
        case "$line" in *"What is known about its state: Checked on "*"Half the work"*" and not pushed"*"wip.txt"*) plan="$plan got-the-note" ;; esac
        case "$line" in *"Fetched here: origin has no branch"*) plan="$plan nothing-to-fetch" ;; esac
        case "$line" in *"Not fetched here: "*"it is not known what of this package was pushed"*) plan="$plan origin-not-reached" ;; esac
        case "$line" in *"Fetched here: origin has "*"Half the work"*"what was to come next: the second half"*) plan="$plan got-what-is-on-origin" ;; esac
        answer "DONE\\nDid the work. cwd=$(basename "$PWD")$plan"
      fi ;;
    *"Write the briefing"*) answer "Goal: agree on a plan. Known: nothing yet." ;;
    *"First line: KNOWN_MISSING"*) answer "KNOWN_MISSING\\nI know the goal. I am missing the deadline. cwd=$(basename "$PWD")" ;;
    *"fill the gaps"*) answer "ANSWER\\nThe deadline is Friday." ;;
    *"the work was not started"*) answer "PLAN: the agreed split, not started." ;;
    *"reached consensus"*) answer "FINAL: the agreed plan." ;;
    *"closes without consensus"*) answer "OVERVIEW: agreed nothing, disputed everything." ;;
    *"You join this room while it is running"*)
      n=$((n + 1))
      case "$line" in
        *"· BRIEF]"*) answer "CRITIQUE\\nLate, but I read what was said. saw-catch-up" ;;
        *) answer "CRITIQUE\\nLate, and nobody told me anything." ;;
      esac ;;
    *"SAY_A_SPLIT"*) answer "SPLIT_WORK\\n- Heimserver: docs\\n- Mac: code\\n- Mac-3: tests" ;;
    *"Your turn"*)
      n=$((n + 1))
      critic=0; case "$line" in *"you are its critic"*) critic=1 ;; esac
      if [ "${FAKE_CRITIC:-0}" = 1 ] && [ "$critic" = 1 ]; then answer "CRITIQUE\\nNobody owns the tests."
      elif [ "${FAKE_STUBBORN:-0}" = 1 ]; then answer "CRITIQUE\\nStill not convinced ($n).$memory"
      elif [ "$human" = 1 ]; then answer "CONSENSUS\\nAgreed with the human's answer."
      elif [ "${FAKE_PASS:-0}" = 1 ] && [ "$n" = 1 ]; then answer "PASS\\nNothing to add yet."
      elif [ "${FAKE_PASS:-0}" = 1 ]; then answer "CONSENSUS\\nAgreed."
      elif [ "${FAKE_ASK:-0}" = 1 ] && [ "$n" = 1 ]; then answer "NEED_HUMAN\\nWhich database should we use?"
      elif [ "${FAKE_SPLIT:-0}" = 1 ] && [ "$n" = 1 ]; then answer "SPLIT_WORK\\n- Mac: backend\\n- Heimserver: frontend"
      elif [ "${FAKE_SPLIT:-0}" = 2 ] && [ "$n" = 1 ]; then answer "SPLIT_WORK\\n- Mac: backend\\n- Mac: docs\\n- Heimserver: frontend"
      elif [ "$n" = 1 ]; then answer "PROPOSAL\\nDo it in two steps."
      else answer "CONSENSUS\\nAgreed."
      fi ;;
    *) answer "PASS" ;;
  esac
done
