#!/bin/bash
# Focused host-side test for launch.sh's prepared-source boot watcher (T6f
# F7/F8): it follows the source across a pid change, records the boot file
# once the new process logs it, ends when the source is gone, and stays cheap.
# Runs entirely in a fresh mktemp directory with fake processes; never runs
# Steam or touches a real profile.
set -u
export LC_ALL=C

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
LAUNCH=${1:-$HERE/../launch.sh}
# Run in a fresh PID namespace so the host's own Steam (-gamepadui) or other
# games on the PC are never mistaken for the watch_boot source. The real watcher
# runs inside a profile's PID namespace, which only contains the profile.
if [ "${OC_WATCH_BOOT_ISOLATED:-}" != 1 ]; then
    if command -v unshare >/dev/null 2>&1 \
        && unshare --user --map-root-user --mount --pid --fork --mount-proc true 2>/dev/null; then
        exec env OC_WATCH_BOOT_ISOLATED=1 unshare --user --map-root-user --mount --pid --fork --mount-proc \
            bash "$0" "$@"
    fi
fi

[ -x "$LAUNCH" ] || [ -f "$LAUNCH" ] || { echo "missing launch.sh: $LAUNCH" >&2; exit 2; }

TMP=$(mktemp -d) || exit 2
PIDS=()
cleanup() {
    local p
    for p in "${PIDS[@]}"; do kill -KILL "$p" 2>/dev/null || true; done
    rm -rf -- "$TMP"
}
trap cleanup EXIT

HOME="$TMP/home"
XDG_RUNTIME_DIR="$TMP/run"
mkdir -p "$HOME/.local/share/Steam/logs" "$XDG_RUNTIME_DIR"
export HOME XDG_RUNTIME_DIR
LOG="$HOME/.local/share/Steam/logs/console_log.txt"
BOOT="$XDG_RUNTIME_DIR/steam.boot"
: > "$LOG"

starttime() { # pid
    local line
    { read -r line < "/proc/$1/stat"; } 2>/dev/null || return 1
    line=${line##*) }
    set -- $line
    printf '%s\n' "${20}"
}

start_fake_source() { # echoes pid
    python3 -c 'import time; time.sleep(300)' -gamepadui >/dev/null 2>&1 &
    local p=$!
    PIDS+=("$p")
    printf '%s\n' "$p"
}

wait_gone() { # pid ticks
    local p=$1 ticks=${2:-100} i
    for i in $(seq 1 "$ticks"); do
        [ -e "/proc/$p" ] || [ "$(awk '/^State:/{print $2; exit}' "/proc/$p/status" 2>/dev/null)" = Z ] || return 0
        sleep 0.05
    done
}

boot_seen() {
    local lid off seen rest
    [ -f "$BOOT" ] || { printf 'missing\n'; return; }
    read -r lid off seen rest < "$BOOT" || true
    printf '%s\n' "${seen:-?}"
}

FAILURES=0
fail() { printf 'FAIL: %s\n' "$*" >&2; FAILURES=$((FAILURES + 1)); }

# --- F7: source restarts with a new pid before its boot is recorded ---
pid1=$(start_fake_source)
st1=$(starttime "$pid1") || fail "no starttime for first source"
printf -- '- 0 0\n' > "$BOOT"
"$LAUNCH" --watch-boot "$pid1" "$st1" >"$TMP/watch1.log" 2>&1 &
watch1=$!
PIDS+=("$watch1")
sleep 0.3
kill -TERM "$pid1" 2>/dev/null || true
wait_gone "$pid1" 100
pid2=$(start_fake_source)
[ "$pid2" != "$pid1" ] || fail "second source reused the first pid"
printf 'Console Log Start\nExecCommandLine: "steam" "-gamepadui"\n' >> "$LOG"
for _ in $(seq 1 16); do
    [ "$(boot_seen)" = 1 ] && break
    sleep 0.25
done
if [ "$(boot_seen)" != 1 ]; then
    fail "boot of restarted source (pid $pid1 -> $pid2) was not recorded: $(cat "$BOOT" 2>/dev/null)"
else
    sleep 0.3
    if kill -0 "$watch1" 2>/dev/null; then
        fail "boot watcher did not end after recording the boot"
    else
        printf 'PASS: F7 boot watcher followed the source across a pid change and recorded its boot\n'
    fi
fi
kill -TERM "$watch1" 2>/dev/null || true
kill -TERM "$pid2" 2>/dev/null || true
wait_gone "$pid2" 100

# --- source gone without a replacement: watcher ends, boot stays unrecorded ---
: > "$LOG"
printf -- '- 0 0\n' > "$BOOT"
pid3=$(start_fake_source)
st3=$(starttime "$pid3") || fail "no starttime for third source"
"$LAUNCH" --watch-boot "$pid3" "$st3" >"$TMP/watch3.log" 2>&1 &
watch3=$!
PIDS+=("$watch3")
sleep 0.3
kill -TERM "$pid3" 2>/dev/null || true
wait_gone "$pid3" 100
for _ in $(seq 1 24); do
    kill -0 "$watch3" 2>/dev/null || break
    sleep 0.25
done
if kill -0 "$watch3" 2>/dev/null; then
    fail "boot watcher kept running after the source was gone"
fi
[ "$(boot_seen)" = 0 ] || fail "boot was recorded without the source logging it"
kill -TERM "$watch3" 2>/dev/null || true

# --- F8: CPU while waiting for a slow boot ---
: > "$LOG"
printf -- '- 0 0\n' > "$BOOT"
pid4=$(start_fake_source)
st4=$(starttime "$pid4") || fail "no starttime for fourth source"
"$LAUNCH" --watch-boot "$pid4" "$st4" >"$TMP/watch4.log" 2>&1 &
watch4=$!
PIDS+=("$watch4")
sleep 0.4
cpu_ticks() { # pid: self + reaped children ticks
    local line
    { read -r line < "/proc/$1/stat"; } 2>/dev/null || { printf '0\n'; return; }
    line=${line##*) }
    set -- $line
    printf '%s\n' $(( ${12} + ${13} + ${14} + ${15} ))
}
HZ=$(getconf CLK_TCK)
t0=$(cpu_ticks "$watch4")
s0=$(date +%s%N)
sleep 3
t1=$(cpu_ticks "$watch4")
s1=$(date +%s%N)
elapsed_ns=$((s1 - s0))
pct=$(awk -v dt=$((t1 - t0)) -v hz="$HZ" -v ns="$elapsed_ns" \
    'BEGIN { printf "%.2f", 100.0 * dt / (hz * ns / 1000000000.0) }')
kill -TERM "$watch4" 2>/dev/null || true
kill -TERM "$pid4" 2>/dev/null || true
wait_gone "$pid4" 100
elapsed_s=$(awk -v ns="$elapsed_ns" 'BEGIN { printf "%.2f", ns / 1000000000.0 }')
printf 'watch_boot cpu: %s%% of one core (ticks %s -> %s over %ss)\n' \
    "$pct" "$t0" "$t1" "$elapsed_s"
if awk -v pct="$pct" 'BEGIN { exit !(pct < 8.0) }'; then
    printf 'PASS: F8 boot watcher stays cheap (%s%% of a core)\n' "$pct"
else
    fail "boot watcher used ${pct}% of a core (limit 8%)"
fi
[ "$FAILURES" = 0 ] || exit 1
