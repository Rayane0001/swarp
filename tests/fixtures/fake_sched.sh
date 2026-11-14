#!/bin/sh
# Fake worker for scheduler tests: files are named after the task id found in the prompt.
prompt=$(cat)
task=$(printf '%s\n' "$prompt" | sed -n 's/^Task \([A-Za-z0-9_-]*\):.*/\1/p' | head -1)
out() { printf '{"conversation_id":"c","status":"SUCCESS","structured_output":%s,"usage":{"input_tokens":1,"output_tokens":1,"cache_read_tokens":0}}\n' "$1"; exit 0; }
done_='{"status":"done","summary":"s","files_changed":[]}'
case "$RELAY_ROLE" in
test_author) mkdir -p tests; echo "test -f done-$task.txt" > "tests/$task.sh"; out "$done_" ;;
implementer) [ -z "$FAKE_NEVER" ] && echo ok > "done-$task.txt"; out "$done_" ;;
reviewer) out '{"verdict":"approve","issues":[],"summary":"s"}' ;;
arbiter) out '{"action":"block","guidance":"owner must decide"}' ;;
esac
