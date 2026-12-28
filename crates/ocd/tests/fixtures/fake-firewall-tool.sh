#!/bin/sh
# Checked-in fake pkexec / oc-firewall helper used by tests. Tests never write
# this file; each test env creates a symlink in its own temp dir pointing here,
# and the per-env state lives in siblings of the symlink (argv.log, control/).
# It only records argv and exits with the configured code/output.
set -u
original_parent=${PPID:-0}
self_dir=$(cd "$(dirname "$0")" && pwd)
log="$self_dir/argv.log"
control="$self_dir/control"
lock_tries=0
got_lock=0
while ! mkdir "$log.lock" 2>/dev/null; do
  lock_tries=$((lock_tries+1))
  kill -0 "$original_parent" 2>/dev/null || exit 1
  [ -d "$control" ] || exit 1
  [ "$lock_tries" -ge 300 ] && break
  sleep 0.01
done
if [ -d "$log.lock" ] && [ "$lock_tries" -lt 300 ]; then got_lock=1; fi
{
  printf 'BEGIN\n'
  for a in "$@"; do printf '%s\n' "$a"; done
  printf 'END\n'
} >> "$log"
[ "$got_lock" = 1 ] && rmdir "$log.lock" 2>/dev/null || true
if [ -f "$control/require-lc-all-c" ] && [ "${LC_ALL:-}" != "C" ]; then
  printf 'LC_ALL=%s\n' "${LC_ALL:-}" >&2
  exit 99
fi
if [ -f "$control/sleep" ]; then sleep "$(cat "$control/sleep")"; fi
if [ -f "$control/stdout" ]; then cat "$control/stdout"; fi
if [ -f "$control/stderr" ]; then cat "$control/stderr" >&2; fi
if [ -f "$control/exit" ]; then exit "$(cat "$control/exit")"; fi
exit 0
