#!/bin/bash
# Copy stdin to LOGFILE while keeping the file at most MAX bytes at every
# instant (the oldest data is dropped as new output arrives). Chunks are read
# continuously so the writer never blocks and the cap applies live, not only
# at EOF. The caller owns the log path (same privilege domain).
set -u
LC_ALL=C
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

tmp="$log.tmp.$$"
cleanup() { rm -f -- "$tmp" 2>/dev/null || true; }
trap cleanup EXIT

while :; do
    chunk=""
    if ! IFS= read -r -N 4096 chunk; then
        [ -n "$chunk" ] || break
    fi
    [ -n "$chunk" ] || continue
    len=${#chunk}
    if [ "$len" -ge "$max" ]; then
        off=$(( len - max ))
        printf '%s' "${chunk:off}" > "$log" || break
        continue
    fi
    size=$(stat -c %s -- "$log" 2>/dev/null) || size=0
    room=$(( max - len ))
    if [ "$size" -gt "$room" ]; then
        if [ "$room" -gt 0 ]; then
            if tail -c "$room" -- "$log" > "$tmp" 2>/dev/null; then
                mv -f -- "$tmp" "$log" || break
            else
                break
            fi
        else
            : > "$log" || break
        fi
    fi
    printf '%s' "$chunk" >> "$log" || break
done
