#!/usr/bin/env bash
# due.sh <task> <hours>: succeeds, and remembers the time, when the task last ran
# at least that many hours ago. The time is kept in the cached state database.
# Any doubt (no database, unreadable value) counts as due.
set -euo pipefail

task="${1:?usage: due.sh <task> <hours>}"
hours="${2:?usage: due.sh <task> <hours>}"
db="${STATE_DB:-data/upstream_state.db}"
now=$(date +%s)
last=$(sqlite3 "$db" "select value from meta where key='workflow:$task'" 2>/dev/null || true)
if [[ "$last" =~ ^[0-9]+$ ]] && (( now - last < hours * 3600 )); then
  exit 1
fi
sqlite3 "$db" "insert or replace into meta(key, value) values('workflow:$task', '$now')" 2>/dev/null || true
