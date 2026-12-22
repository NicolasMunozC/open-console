#!/bin/bash
# Keep one per-console service running. Restarts use exponential backoff up
# to --max-delay, and the command output plus restart notices stay in one log
# file capped at --max-bytes. The caller owns the log path (same privilege
# domain); a symlink or non-regular file there is refused.
set -u
log=""
max=1048576
initial=1
maxdelay=30
while [ $# -gt 0 ]; do
    case "$1" in
        --log) [ $# -ge 2 ] || exit 2; log=$2; shift 2 ;;
        --max-bytes) [ $# -ge 2 ] || exit 2; max=$2; shift 2 ;;
        --initial-delay) [ $# -ge 2 ] || exit 2; initial=$2; shift 2 ;;
        --max-delay) [ $# -ge 2 ] || exit 2; maxdelay=$2; shift 2 ;;
        --) shift; break ;;
        *) break ;;
    esac
done
if [ $# -lt 1 ]; then
    echo "usage: oc-supervise.sh [--log FILE] [--max-bytes N] [--initial-delay S] [--max-delay S] -- command [args...]" >&2
    exit 2
fi
case "$max" in ''|*[!0-9]*) echo "oc-supervise: invalid max-bytes '$max'" >&2; exit 2 ;; esac
[ "$max" -ge 64 ] || max=64
case "$initial" in ''|*[!0-9.]*|*.*.*) echo "oc-supervise: invalid initial delay '$initial'" >&2; exit 2 ;; esac
case "$maxdelay" in ''|*[!0-9.]*|*.*.*) echo "oc-supervise: invalid max delay '$maxdelay'" >&2; exit 2 ;; esac

if [ -z "$log" ]; then
    log=/dev/null
fi
if [ "$log" != /dev/null ]; then
    case "$log" in */*) mkdir -p -- "${log%/*}" || exit 1 ;; esac
    if [ -L "$log" ] || { [ -e "$log" ] && [ ! -f "$log" ]; }; then
        echo "oc-supervise: refusing non-regular log $log" >&2
        exit 1
    fi
    : >> "$log" || exit 1
    chmod 0600 "$log" 2>/dev/null || true
fi

trim_log() {
    [ "$log" != /dev/null ] || return 0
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

append_notice() {
    [ "$log" != /dev/null ] || return 0
    printf '%s\n' "$*" >> "$log" 2>/dev/null || true
    trim_log
}

child=""
sleeper=""
stop=0
terminate() {
    stop=1
    [ -n "$child" ] && kill -TERM "$child" 2>/dev/null || true
    [ -n "$sleeper" ] && kill -TERM "$sleeper" 2>/dev/null || true
}
trap terminate TERM INT

delay=$initial
while [ "$stop" = 0 ]; do
    started=$(date +%s)
    if [ "$log" = /dev/null ]; then
        "$@" &
    else
        "$@" >> "$log" 2>&1 &
    fi
    child=$!
    wait "$child"
    rc=$?
    child=""
    if [ "$stop" = 1 ]; then
        trim_log
        exit 0
    fi
    elapsed=$(( $(date +%s) - started ))
    trim_log
    append_notice "[supervise] command exited (rc $rc) after ${elapsed}s; restarting in ${delay}s"
    if [ "$elapsed" -ge 30 ]; then
        delay=$initial
    else
        delay=$(awk -v d="$delay" -v m="$maxdelay" 'BEGIN {
            r = d * 2
            if (r > m) r = m
            if (r < 0.01) r = 0.01
            printf "%.3g", r
        }')
    fi
    sleep "$delay" &
    sleeper=$!
    wait "$sleeper" 2>/dev/null || true
    sleeper=""
    if [ "$stop" = 1 ]; then
        exit 0
    fi
done
exit 0
