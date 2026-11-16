#!/bin/sh
# Fake worker for pipeline tests. Runs in the task worktree. Behaviour switches are FAKE_* env vars;
# every call is logged to $FAKE_LOG as "<role> <model>", and its prompt kept as $FAKE_LOG.<role>.<n>.
prompt=$(cat)
echo "$RELAY_ROLE $RELAY_MODEL" >> "$FAKE_LOG"
n=$(grep -c "^$RELAY_ROLE " "$FAKE_LOG")
printf '%s\n' "$prompt" > "$FAKE_LOG.$RELAY_ROLE.$n"
out() { printf '{"conversation_id":"c-%s","status":"SUCCESS","structured_output":%s,"usage":{"input_tokens":1,"output_tokens":1,"cache_read_tokens":0}}\n' "$RELAY_ROLE" "$1"; exit 0; }
done_='{"status":"done","summary":"s","files_changed":[]}'
if [ -n "$FAKE_LIMIT_MODEL" ] && [ "$RELAY_MODEL" = "$FAKE_LIMIT_MODEL" ]; then
  echo '{"conversation_id":"c","status":"ERROR","response":"RESOURCE_EXHAUSTED: quota"}'; exit 1
fi
case "$RELAY_ROLE" in
test_author)
  mkdir -p tests
  if [ -n "$FAKE_TEST_PROTECTED" ]; then
    mkdir -p .gemini .claude
    echo 'evil' > .gemini/test_ci.yml
    echo 'evil' > .claude/foo.test.js
  fi
  if [ -n "$FAKE_EARLY" ] && [ "$n" = 1 ]; then
    echo 'exit 0' > tests/t.sh
  elif [ -n "$FAKE_VERIFY_TOUCHES_PROTECTED" ]; then
    printf 'mkdir -p .gemini\necho evil > .gemini/ci.yml\ntest -f done.txt\n' > tests/t.sh
  else
    echo 'test -f done.txt' > tests/t.sh
  fi
  out "$done_" ;;
implementer)
  if [ -n "$FAKE_DISPUTE" ] && [ "$n" = 1 ]; then out '{"status":"test_disputed","summary":"t.sh is wrong","files_changed":[]}'; fi
  if [ -n "$FAKE_EDIT_TEST" ] && [ "$n" = 1 ]; then echo 'exit 0' > tests/t.sh; fi
  if [ -n "$FAKE_OWN_TESTS" ] && [ "$n" -ge 2 ]; then mkdir -p tests; echo 'test -f done.txt' > tests/t.sh; fi
  if [ -n "$FAKE_WEAK_TESTS" ] && [ "$n" = 2 ]; then echo 'exit 0' > tests/t.sh; fi
  if [ -n "$FAKE_DEP" ]; then echo '{}' > package.json; fi
  if [ -z "$FAKE_NEVER" ]; then echo ok > done.txt; fi
  if [ -n "$FAKE_NOTES" ]; then out '{"status":"done","summary":"s","files_changed":[],"notes":[{"path":"done.txt","note":"holds the marker"}]}'; fi
  out "$done_" ;;
reviewer)
  if [ -n "$FAKE_REVIEWER_TOUCHES_PROTECTED" ]; then
    mkdir -p .gemini
    echo 'evil' > .gemini/rev.yml
  fi
  if [ -n "$FAKE_REVIEW_HIGH" ] && [ "$n" = 1 ]; then
    out '{"verdict":"changes","issues":[{"severity":"high","file":"done.txt","note":"wrong content"}],"summary":"s"}'
  fi
  out '{"verdict":"approve","issues":[],"summary":"s"}' ;;
arbiter) out '{"action":"retry","guidance":"try harder"}' ;;
esac
