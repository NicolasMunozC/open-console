#!/bin/bash
# Keep one per-console service running. Restarts use exponential backoff up
# to --max-delay. While the command runs its output goes through
# oc-log-cap.sh so the log stays capped in real time; if the logger dies the
# supervisor switches to a drain so the service never blocks or gets SIGPIPE,
# and the child's exit status is still captured. The caller owns the log path
# (same privilege domain); a symlink or non-regular file there is refused.
set -u
LOG_CAP=/usr/local/lib/oc-log-cap.sh
log=""
max=1048576
initial=1
maxdelay=30
fifo_dir=""
while [ $# -gt 0 ]; do
    case "$1" in
        --log) [ $# -ge 2 ] || exit 2; log=$2; shift 2 ;;
        --max-bytes) [ $# -ge 2 ] || exit 2; max=$2; shift 2 ;;
        --initial-delay) [ $# -ge 2 ] || exit 2; initial=$2; shift 2 ;;
        --max-delay) [ $# -ge 2 ] || exit 2; maxdelay=$2; shift 2 ;;
        --fifo-dir) [ $# -ge 2 ] || exit 2; fifo_dir=$2; shift 2 ;;
        --) shift; break ;;
        *) break ;;
    esac
done
if [ $# -lt 1 ]; then
    echo "usage: oc-supervise.sh [--log FILE] [--max-bytes N] [--initial-delay S] [--max-delay S] [--fifo-dir DIR] -- command [args...]" >&2
    exit 2
fi
case "$max" in ''|*[!0-9]*) echo "oc-supervise: invalid max-bytes '$max'" >&2; exit 2 ;; esac
[ "$max" -ge 64 ] || max=64
case "$initial" in ''|*[!0-9.]*|*.*.*) echo "oc-supervise: invalid initial delay '$initial'" >&2; exit 2 ;; esac
case "$maxdelay" in ''|*[!0-9.]*|*.*.*) echo "oc-supervise: invalid max delay '$maxdelay'" >&2; exit 2 ;; esac

fifo=""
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
    if [ -z "$fifo_dir" ]; then
        case "$log" in
            */*) fifo_dir=${log%/*} ;;
            *) fifo_dir=. ;;
        esac
    fi
    [ -d "$fifo_dir" ] || { echo "oc-supervise: FIFO directory $fifo_dir is missing" >&2; exit 1; }
    fifo="$fifo_dir/.oc-supervise.$$.fifo"
    if [ -e "$fifo" ] || [ -L "$fifo" ]; then
        rm -f -- "$fifo" || { echo "oc-supervise: cannot clear stale FIFO $fifo" >&2; exit 1; }
    fi
    mkfifo -m 0600 -- "$fifo" || { echo "oc-supervise: cannot create FIFO $fifo" >&2; exit 1; }
fi

pid_state() {
    awk '/^State:/{print $2; exit}' "/proc/$1/status" 2>/dev/null || true
}
pid_gone_or_zombie() {
    local st
    st=$(pid_state "$1")
    [ -z "$st" ] || [ "$st" = Z ]
}

stop_pid() { # pid: TERM, bounded wait, KILL, bounded wait, wait only after gone
    local p=$1 i st
    [ -n "$p" ] || return 0
    st=$(pid_state "$p")
    if [ -n "$st" ] && [ "$st" != Z ]; then
        kill -TERM "$p" 2>/dev/null || true
        for i in $(seq 1 20); do
            st=$(pid_state "$p")
            [ -z "$st" ] || [ "$st" = Z ] && break
            sleep 0.05
        done
    fi
    if [ -n "$st" ] && [ "$st" != Z ]; then
        kill -KILL "$p" 2>/dev/null || true
        for i in $(seq 1 20); do
            st=$(pid_state "$p")
            [ -z "$st" ] || [ "$st" = Z ] && break
            sleep 0.05
        done
    fi
    st=$(pid_state "$p")
    if [ -z "$st" ] || [ "$st" = Z ]; then
        wait "$p" 2>/dev/null || true
    fi
    return 0
}

stop_child_tree() { # pid started with setsid: stop its process group too
    local p=$1 i st
    [ -n "$p" ] || return 0
    kill -TERM -- "-$p" 2>/dev/null || true
    kill -TERM "$p" 2>/dev/null || true
    for i in $(seq 1 20); do
        st=$(pid_state "$p")
        if [ -z "$st" ] || [ "$st" = Z ]; then
            wait "$p" 2>/dev/null || true
            if ! kill -0 -- "-$p" 2>/dev/null; then return 0; fi
        fi
        sleep 0.05
    done
    kill -KILL -- "-$p" 2>/dev/null || true
    kill -KILL "$p" 2>/dev/null || true
    for i in $(seq 1 20); do
        st=$(pid_state "$p")
        if [ -z "$st" ] || [ "$st" = Z ]; then
            wait "$p" 2>/dev/null || true
            if ! kill -0 -- "-$p" 2>/dev/null; then return 0; fi
        fi
        sleep 0.05
    done
    st=$(pid_state "$p")
    if [ -z "$st" ] || [ "$st" = Z ]; then
        wait "$p" 2>/dev/null || true
    fi
    return 0
}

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
sink_pid=""
sink_kind=""
sleeper=""
stop=0
terminate() {
    stop=1
    if [ -n "$child" ]; then
        kill -TERM -- "-$child" 2>/dev/null || true
        kill -TERM "$child" 2>/dev/null || true
    fi
    [ -n "$sink_pid" ] && kill -TERM "$sink_pid" 2>/dev/null || true
    [ -n "$sleeper" ] && kill -TERM "$sleeper" 2>/dev/null || true
}
cleanup_fifo() {
    [ -n "$fifo" ] && rm -f -- "$fifo" 2>/dev/null || true
}
trap terminate TERM INT
trap cleanup_fifo EXIT

start_sink() { # logger | drain
    sink_kind=$1
    if [ "$1" = logger ]; then
        "$LOG_CAP" "$log" "$max" < "$fifo" 7>&- &
    else
        cat < "$fifo" >/dev/null 2>&1 7>&- &
    fi
    sink_pid=$!
}

wait_sink_done() { # pid after the FIFO writer side closed
    local p=$1 i st
    [ -n "$p" ] || return 0
    for i in $(seq 1 40); do
        st=$(pid_state "$p")
        [ -z "$st" ] || [ "$st" = Z ] && break
        sleep 0.025
    done
    st=$(pid_state "$p")
    if [ -n "$st" ] && [ "$st" != Z ]; then
        stop_pid "$p"
    else
        wait "$p" 2>/dev/null || true
    fi
}

run_logged() {
    local child_rc=0 child_done=0 wrc done_pid done_child
    exec 7<>"$fifo" || return 1
    start_sink logger
    setsid "$@" >&7 2>&1 7>&- &
    child=$!
    while [ "$stop" = 0 ] && [ "$child_done" = 0 ]; do
        wrc=0
        done_pid=""
        if [ -n "$sink_pid" ]; then
            wait -n -p done_pid "$child" "$sink_pid" || wrc=$?
        else
            wait -n -p done_pid "$child" || wrc=$?
        fi
        if [ "$stop" = 1 ]; then break; fi
        if [ "$done_pid" = "$child" ]; then
            child_rc=$wrc
            child_done=1
            done_child=$child
            child=""
            stop_child_tree "$done_child"
        elif [ -n "$sink_pid" ] && [ "$done_pid" = "$sink_pid" ]; then
            sink_pid=""
            sink_kind=""
            if [ "$child_done" = 0 ] && ! pid_gone_or_zombie "$child"; then
                start_sink drain
            fi
        elif [ "$stop" = 0 ] && ! pid_gone_or_zombie "$child" \
            && { [ -z "$sink_pid" ] || ! pid_gone_or_zombie "$sink_pid"; }; then
            sleep 0.05
        fi
    done
    exec 7>&- 2>/dev/null || true
    if [ "$stop" = 1 ]; then
        stop_child_tree "$child"
        child=""
        stop_pid "$sink_pid"
        sink_pid=""
        return 143
    fi
    wait_sink_done "$sink_pid"
    sink_pid=""
    return "$child_rc"
}

delay=$initial
while [ "$stop" = 0 ]; do
    started=$(date +%s)
    rc=0
    if [ "$log" = /dev/null ]; then
        setsid "$@" >/dev/null 2>&1 &
        cpid=$!
        wait "$cpid" || rc=$?
        stop_child_tree "$cpid"
    else
        run_logged "$@" || rc=$?
    fi
    [ "$stop" = 1 ] && break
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
done
exit 0
