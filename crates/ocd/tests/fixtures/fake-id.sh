#!/bin/sh
# Checked-in fake `id` for tests. Reads user/uid/gid from id-values sibling
# of the symlink used to invoke it.
set -u
self_dir=$(cd "$(dirname "$0")" && pwd)
vals="$self_dir/id-values"
case "${1:-}" in
  -un) sed -n '1p' "$vals" ;;
  -u) sed -n '2p' "$vals" ;;
  -g) sed -n '3p' "$vals" ;;
  *) exit 2 ;;
esac
