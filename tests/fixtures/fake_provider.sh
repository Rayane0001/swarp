#!/bin/sh
# Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
# Fake worker CLI for tests: prompt on stdin, model in SWARP_MODEL; prints agy-shaped JSON.
prompt=$(cat)
printf '%s\n%s\n' "$SWARP_MODEL" "$prompt" > seen.txt
[ -n "$FAKE_SLEEP" ] && sleep "$FAKE_SLEEP"
if [ -n "$FAKE_GARBAGE" ]; then echo "garbage output"; exit 1; fi
if [ -n "$FAKE_LIMIT" ]; then
  echo '{"conversation_id":"fake-1","status":"ERROR","response":"RESOURCE_EXHAUSTED: quota"}'; exit 1
fi
printf '{"conversation_id":"fake-1","status":"SUCCESS","response":"done: %s","usage":{"input_tokens":%s,"output_tokens":5,"cache_read_tokens":2}}\n' "$prompt" "${FAKE_IN:-10}"
