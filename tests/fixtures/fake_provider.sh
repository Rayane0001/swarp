#!/bin/sh
# Fake worker CLI for tests: prompt on stdin, role in RELAY_ROLE; prints agy-shaped JSON.
prompt=$(cat)
printf '%s\n%s\n%s\n%s\n' "$RELAY_ROLE" "$RELAY_WORKTREE" "$RELAY_PROTECTED" "$prompt" > seen.txt
[ -n "$FAKE_SLEEP" ] && sleep "$FAKE_SLEEP"
if [ -n "$FAKE_GARBAGE" ]; then echo "garbage output"; exit 1; fi
if [ -n "$FAKE_LIMIT" ]; then
  echo '{"conversation_id":"fake-1","status":"ERROR","response":"RESOURCE_EXHAUSTED: quota"}'; exit 1
fi
case "$RELAY_ROLE" in
  reviewer) out='{"verdict":"approve","issues":[],"summary":"ok"}' ;;
  arbiter) out='{"action":"retry","guidance":"g"}' ;;
  *) out='{"status":"done","summary":"ok","files_changed":[]}' ;;
esac
[ -n "$FAKE_BAD" ] && out='{"status":"nope"}'
printf '{"conversation_id":"fake-1","status":"SUCCESS","structured_output":%s,"usage":{"input_tokens":%s,"output_tokens":5,"cache_read_tokens":2}}\n' "$out" "${FAKE_IN:-10}"
