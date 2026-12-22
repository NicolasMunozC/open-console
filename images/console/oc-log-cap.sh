#!/bin/bash
# Copy stdin to LOGFILE while keeping the file at most MAX bytes (the oldest
# half is dropped when it grows past MAX). The stream is always drained so a
# long-running service cannot block on a full log. The caller owns the log
# path (same privilege domain).
set -u
log=${1:?log path required}
max=${2:?max bytes required}
case "$max" in ''|*[!0-9]*) echo "oc-log-cap: invalid max '$max'" >&2; exit 2 ;; esac
[ "$max" -ge 64 ] || max=64
case "$log" in */*) mkdir -p -- "${log%/*}" || exit 1 ;; esac
if [ -L "$log" ] || { [ -e "$log" ] && [ ! -f "$log" ]; }; then
    echo "oc-log-cap: refusing non-regular log $log" >&2
    exec cat >/dev/null
fi
: >> "$log" || exit 1

trim_log() {
    local size limit tmp
    size=$(stat -c %s -- "$log" 2>/dev/null) || return 0
    [ "$size" -gt "$max" ] || return 0
    limit=$(( max / 2 ))
    [ "$limit" -gt 0 ] || limit=0
    tmp="$log.tmp.$$"
    if tail -c "$limit" -- "$log" > "$tmp" 2>/dev/null; then
        mv -f -- "$tmp" "$log" 2>/dev/null || rm -f -- "$tmp"
    else
        rm -f -- "$tmp"
    fi
}

while IFS= read -r line || [ -n "$line" ]; do
    printf '%s\n' "$line" >> "$log" || break
    trim_log
done
