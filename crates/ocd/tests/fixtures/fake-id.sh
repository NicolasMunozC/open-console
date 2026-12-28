#!/bin/sh
# Checked-in fake `id` for tests. Reads user/uid/gid from id-values sibling
# of the symlink used to invoke it. Optional id-count logs each call and
# id-sleep delays each call.
set -u
self_dir=$(cd "$(dirname "$0")" && pwd)
vals="$self_dir/id-values"
if [ -f "$self_dir/id-count" ]; then printf '%s\n' "${1:-}" >> "$self_dir/id-count"; fi
if [ -f "$self_dir/id-sleep" ]; then sleep "$(cat "$self_dir/id-sleep")"; fi
case "${1:-}" in
  -un) sed -n '1p' "$vals" ;;
  -u) sed -n '2p' "$vals" ;;
  -g) sed -n '3p' "$vals" ;;
  *) exit 2 ;;
esac
