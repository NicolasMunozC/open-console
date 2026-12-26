#!/bin/bash
# Profile launch script. Runs as uid 1000 (no_new_privs, empty bounding set,
# clean env) after oc-profile has nsenter'ed into the profile mount+PID
# namespaces with setpriv. Every profile-owned file operation happens here as
# the profile user; root never writes into the profile HOME or runtime dir.
set -u

name=${OC_PROFILE:-}
source=${1:-}
game=${2:-}
prepare_mode=0
if [ "${1:-}" = "--prepare" ]; then
    prepare_mode=1
    source=${2:-}
    game=""
fi
HOME="${HOME:-/home/player}"
RUNTIME="${XDG_RUNTIME_DIR:-/tmp/xdg-player}"
LOGDIR="$HOME/.local/state/open-console"
STEAMDIR="$HOME/.local/share/Steam"
PIDFILE="$RUNTIME/steam.pid"
PENDING_FILE="$RUNTIME/steam.pending"
BOOT_FILE="$RUNTIME/steam.boot"
STEAM_PIPE="$HOME/.steam/steam.pipe"
CONSOLE_LOG="$STEAMDIR/logs/console_log.txt"
REQUEST_TIMEOUT=5
WARM_CONFIRM_TIMEOUT=3
WARM_RESEND_TIMEOUT=4
WATCH_TIMEOUT=180
UP_RESEND_GRACE=10
SELF=$(readlink -f -- "${BASH_SOURCE[0]}" 2>/dev/null || printf '%s' "${BASH_SOURCE[0]}")

die() { printf '[profile-launch] %s\n' "$*" >&2; exit 1; }

starttime() { # pid (shell builtins: no per-poll process forks)
    local line
    { read -r line < "/proc/$1/stat"; } 2>/dev/null || return 1
    line=${line##*) }
    set -- $line
    printf '%s\n' "${20}"
}

alive_identity() { # pid starttime
    local p=$1 want=$2 line st
    { read -r line < "/proc/$p/stat"; } 2>/dev/null || return 1
    line=${line##*) }
    set -- $line
    st=$1
    [ -n "$st" ] && [ "$st" != Z ] || return 1
    [ "${20}" = "$want" ]
}

find_steam_process() { # prints "pid starttime" of a live -gamepadui process
    local p pid st has arg
    for p in /proc/[0-9]*; do
        pid=${p#/proc/}
        [ "$pid" = "$$" ] && continue
        has=0
        while IFS= read -r -d '' arg; do
            if [ "$arg" = "-gamepadui" ]; then has=1; break; fi
        done < "$p/cmdline" 2>/dev/null || true
        [ "$has" = 1 ] || continue
        st=$(starttime "$pid")
        [ -n "$st" ] || continue
        alive_identity "$pid" "$st" || continue
        printf '%s %s\n' "$pid" "$st"
        return 0
    done
    return 1
}

load_steam_pid() { # sets steam_pid/steam_start, refreshing through an update restart
    steam_pid=""
    steam_start=""
    local line
    if [ -f "$PIDFILE" ] && [ ! -L "$PIDFILE" ]; then
        IFS=' ' read -r steam_pid steam_start < <(timeout 1 cat -- "$PIDFILE" 2>/dev/null) || true
        if ! [[ "${steam_pid:-}" =~ ^[0-9]+$ && "${steam_start:-}" =~ ^[0-9]+$ ]] \
            || ! alive_identity "$steam_pid" "$steam_start"; then
            steam_pid=""
            steam_start=""
        fi
    fi
    if [ -z "$steam_pid" ]; then
        if line=$(find_steam_process); then
            read -r steam_pid steam_start <<< "$line"
            printf '%s %s\n' "$steam_pid" "$steam_start" > "$PIDFILE" 2>/dev/null || true
        fi
    fi
    [ -n "$steam_pid" ]
}

read_boot_state() { # sets BOOT_ID, BOOT_OFF and BOOT_SEEN
    BOOT_ID="-"
    BOOT_OFF=0
    BOOT_SEEN=0
    local lid off seen
    [ -f "$BOOT_FILE" ] && [ ! -L "$BOOT_FILE" ] || return 1
    IFS=' ' read -r lid off seen < <(timeout 1 cat -- "$BOOT_FILE" 2>/dev/null) || return 1
    [[ "${off:-}" =~ ^[0-9]+$ ]] || return 1
    if [ "${lid:-}" != "-" ] && ! [[ "${lid:-}" =~ ^[0-9]+:[0-9]+$ ]]; then
        return 1
    fi
    case "${seen:-0}" in 1) BOOT_SEEN=1 ;; *) BOOT_SEEN=0 ;; esac
    BOOT_ID=${lid:--}
    BOOT_OFF=$off
    return 0
}

write_boot_file() { # id offset seen: replace the boot state atomically
    local id=$1 off=$2 seen=$3 dir tmp
    dir=${BOOT_FILE%/*}
    [ "$dir" != "$BOOT_FILE" ] || dir=.
    safe_log "$BOOT_FILE" || return 1
    tmp=$(mktemp "$dir/.steam.boot.XXXXXX" 2>/dev/null) || return 1
    if ! printf '%s %s %s\n' "$id" "$off" "$seen" > "$tmp"; then
        rm -f -- "$tmp" 2>/dev/null || true
        return 1
    fi
    chmod 0644 "$tmp" 2>/dev/null || true
    if ! mv -f -- "$tmp" "$BOOT_FILE"; then
        rm -f -- "$tmp" 2>/dev/null || true
        return 1
    fi
    return 0
}

mark_boot_seen() { # persist that ExecCommandLine was seen for this Steam process
    read_boot_state || return 1
    [ "$BOOT_SEEN" = 1 ] && return 0
    write_boot_file "$BOOT_ID" "$BOOT_OFF" 1
}

scan_boot_up() { # true once ExecCommandLine -gamepadui appeared since the boot state
    read_boot_state || return 1
    # Once seen, the fact must not depend on the log any more (rotation or
    # truncation) for the life of this Steam process.
    [ "$BOOT_SEEN" = 1 ] && return 0
    local id size off=$BOOT_OFF
    log_meta "$CONSOLE_LOG" || return 1
    id=$LOG_META_ID
    size=$LOG_META_SIZE
    if [ "$BOOT_ID" != "-" ] && [ "$id" != "$BOOT_ID" ]; then off=0; fi
    if [ "$size" -lt "$off" ]; then off=0; fi
    [ "$size" -gt "$off" ] || return 1
    if region_match "$CONSOLE_LOG" "$off" 'ExecCommandLine:.*-gamepadui'; then
        mark_boot_seen || true
        return 0
    fi
    return 1
}

safe_log() { # path: replace symlink/FIFO/non-regular log so redirection cannot block
    local f=$1
    if [ -L "$f" ] || { [ -e "$f" ] && [ ! -f "$f" ]; }; then
        rm -f -- "$f" 2>/dev/null || die "cannot replace non-regular log $f"
    fi
}

seed_libraryfolders() {
    mkdir -p "$STEAMDIR/steamapps" "$STEAMDIR/config" || return 1
    local f
    for f in "$STEAMDIR/steamapps/libraryfolders.vdf" "$STEAMDIR/config/libraryfolders.vdf"; do
        if [ -L "$f" ] || { [ -e "$f" ] && [ ! -f "$f" ]; }; then
            die "refusing non-regular or symlink libraryfolders file: $f"
        fi
    done
    if [ ! -f "$STEAMDIR/steamapps/libraryfolders.vdf" ]; then
        if ! cat > "$STEAMDIR/steamapps/libraryfolders.vdf" <<'EOL'
"libraryfolders"
{
	"0"
	{
		"path"		"/home/player/.local/share/Steam"
		"label"		""
		"contentid"		"0"
		"totalsize"		"0"
		"apps"
		{
		}
	}
	"1"
	{
		"path"		"/library"
		"label"		"shared-overlay"
		"contentid"		"0"
		"totalsize"		"0"
		"apps"
		{
		}
	}
}
EOL
        then
            return 1
        fi
        cp "$STEAMDIR/steamapps/libraryfolders.vdf" "$STEAMDIR/config/libraryfolders.vdf" || return 1
    fi
}

# Request helper: bound waits after TERM/KILL and stop the request's process
# group so a hung child cannot keep the request or a helper alive.
req_kill() { # signal pid
    local sig=$1 p=$2
    kill -"$sig" -- "-$p" 2>/dev/null || true
    kill -"$sig" "$p" 2>/dev/null || true
}
req_reap() { # pid: wait only after gone/zombie, bounded by KILL
    local p=$1 i st
    [ -n "$p" ] || return 0
    for i in $(seq 1 20); do
        st=$(awk '/^State:/{print $2; exit}' "/proc/$p/status" 2>/dev/null || true)
        [ -z "$st" ] || [ "$st" = Z ] && break
        sleep 0.05
    done
    st=$(awk '/^State:/{print $2; exit}' "/proc/$p/status" 2>/dev/null || true)
    if [ -z "$st" ] || [ "$st" = Z ]; then
        wait "$p" 2>/dev/null || true
    fi
    return 0
}

# Bounded read of the profile-owned Steam console log. Never follows a symlink
# or reads a non-regular file; at most 1 MiB per scan and a 2 s timeout.
log_meta() { # file; sets LOG_META_ID / LOG_META_SIZE
    LOG_META_ID=""
    LOG_META_SIZE=0
    [ -L "$1" ] && return 1
    [ -f "$1" ] || return 1
    local meta
    meta=$(stat -c '%d:%i %s' -- "$1" 2>/dev/null) || return 1
    LOG_META_ID=${meta%% *}
    LOG_META_SIZE=${meta#* }
    case "$LOG_META_SIZE" in ''|*[!0-9]*) LOG_META_ID=""; LOG_META_SIZE=0; return 1 ;; esac
    return 0
}

record_log_state() {
    SCAN_ID=""
    SCAN_OFF=0
    if log_meta "$CONSOLE_LOG"; then
        SCAN_ID=$LOG_META_ID
        SCAN_OFF=$LOG_META_SIZE
    fi
    SCAN_BASE=$SCAN_OFF
}

region_match() { # file start regex
    local f=$1 start=$2 re=$3
    timeout 2 tail -c +$((start + 1)) -- "$f" 2>/dev/null \
        | head -c 1048576 \
        | grep -aqE -- "$re"
}

scan_log() { # appid; returns 0 delivered, 2 Steam up, 1 nothing new
    local f=$CONSOLE_LOG appid=$1 id size start next marker_re up_re
    if ! log_meta "$f"; then return 1; fi
    id=$LOG_META_ID
    size=$LOG_META_SIZE
    if [ "$id" != "$SCAN_ID" ] || [ "$size" -lt "$SCAN_OFF" ]; then
        SCAN_OFF=0
        SCAN_BASE=0
        SCAN_ID=$id
    fi
    start=$SCAN_OFF
    if [ $((size - start)) -gt 1048576 ]; then
        start=$((size - 1048576))
        [ "$start" -lt "$SCAN_BASE" ] && start=$SCAN_BASE
    fi
    if [ "$size" -gt "$start" ]; then
        marker_re="ExecuteSteamURL:.*steam://rungameid/$appid([^0-9]|$)|GameAction \\[AppID $appid(,|\\])"
        if region_match "$f" "$start" "$marker_re"; then
            return 0
        fi
        up_re='ExecCommandLine:.*-gamepadui'
        if region_match "$f" "$start" "$up_re"; then
            return 2
        fi
        next=$((size - 4096))
        [ "$next" -lt "$SCAN_BASE" ] && next=$SCAN_BASE
        [ "$next" -lt 0 ] && next=0
        SCAN_OFF=$next
    fi
    return 1
}

wait_confirm() { # seconds appid
    local ticks=$(( $1 * 10 )) i rc
    for i in $(seq 1 "$ticks"); do
        scan_log "$2"
        rc=$?
        if [ "$rc" = 0 ]; then return 0; fi
        sleep 0.1
    done
    return 1
}

run_request_process() { # appid
    local appid=$1 rc=0 req_pid state deadline
    safe_log "$LOGDIR/steam.log"
    setsid steam "steam://rungameid/$appid" >>"$LOGDIR/steam.log" 2>&1 </dev/null &
    req_pid=$!
    deadline=$(( $(date +%s) + REQUEST_TIMEOUT ))
    while :; do
        state=$(awk '/^State:/{print $2; exit}' "/proc/$req_pid/status" 2>/dev/null || true)
        if [ -z "$state" ] || [ "$state" = Z ]; then
            wait "$req_pid" || rc=$?
            break
        fi
        if ! alive_identity "$steam_pid" "$steam_start"; then
            req_kill TERM "$req_pid"
            for _ in $(seq 1 20); do
                state=$(awk '/^State:/{print $2; exit}' "/proc/$req_pid/status" 2>/dev/null || true)
                [ -z "$state" ] || [ "$state" = Z ] && break
                sleep 0.05
            done
            req_kill KILL "$req_pid"
            req_reap "$req_pid"
            die "Steam exited while handling the launch request for $appid"
        fi
        if [ "$(date +%s)" -ge "$deadline" ]; then
            req_kill KILL "$req_pid"
            req_reap "$req_pid"
            die "Steam launch request for $appid timed out"
        fi
        sleep 0.05
    done
    if [ "$rc" != 0 ]; then
        die "Steam launch request for $appid failed (rc $rc)"
    fi
    if ! alive_identity "$steam_pid" "$steam_start"; then
        die "Steam exited after the launch request for $appid"
    fi
    return 0
}

watch_boot() { # pid start: record the prepared source's boot across pid changes
    local pid=${1:-} pstart=${2:-} line miss_since="" now
    [ -n "$pid" ] && [ -n "$pstart" ] || exit 2
    while :; do
        if scan_boot_up; then exit 0; fi
        if alive_identity "$pid" "$pstart"; then
            miss_since=""
        else
            # An update restart replaces Steam with a new -gamepadui pid; follow
            # it (reusing the launch scan) and only stop after it is really gone.
            if line=$(find_steam_process); then
                read -r pid pstart <<< "$line"
                miss_since=""
                printf '%s %s\n' "$pid" "$pstart" > "$PIDFILE" 2>/dev/null || true
            else
                now=$(date +%s)
                if [ -z "$miss_since" ]; then
                    miss_since=$now
                elif [ $((now - miss_since)) -ge 2 ]; then
                    exit 0
                fi
            fi
        fi
        sleep 0.5
    done
}

pending_matches() { # appid: the pending record still exists for this game
    [ -f "$PENDING_FILE" ] && [ ! -L "$PENDING_FILE" ] || return 1
    local pg rest
    IFS=' ' read -r pg rest < <(timeout 1 cat -- "$PENDING_FILE" 2>/dev/null) || return 1
    [ "$pg" = "$1" ]
}

watch_mode() { # appid pid start logfile offset identity [cold|prepared]
    local appid=${1:-} pid=${2:-} pstart=${3:-} logf=${4:-} off=${5:-0} id=${6:-} mode=${7:-cold}
    [ -n "$appid" ] && [ -n "$pid" ] && [ -n "$pstart" ] || exit 2
    CONSOLE_LOG=$logf
    SCAN_OFF=$off
    SCAN_ID=$id
    case "$SCAN_OFF" in ''|*[!0-9]*) SCAN_OFF=0 ;; esac
    SCAN_BASE=$SCAN_OFF
    trap 'rm -f -- "$PENDING_FILE" 2>/dev/null || true' EXIT
    trap 'exit 0' TERM INT
    local deadline=$(( $(date +%s) + WATCH_TIMEOUT )) resent=0 sent=0 up_seen=0 rc now line
    while [ "$(date +%s)" -le "$deadline" ]; do
        if ! alive_identity "$pid" "$pstart"; then
            if [ "$mode" = "prepared" ]; then
                if line=$(find_steam_process); then
                    read -r pid pstart <<< "$line"
                    printf '%s %s\n' "$pid" "$pstart" > "$PIDFILE" 2>/dev/null || true
                else
                    exit 0
                fi
            else
                exit 0
            fi
        fi
        scan_log "$appid"
        rc=$?
        if [ "$rc" = 0 ]; then exit 0; fi
        if [ "$rc" = 2 ]; then
            [ -f "$BOOT_FILE" ] && mark_boot_seen >/dev/null 2>&1 || true
            now=$(date +%s)
            [ "$up_seen" = 0 ] && up_seen=$now
            if [ "$mode" = "prepared" ] && [ "$sent" = 0 ]; then
                # Prepared Steam had no URL on its command line: send it as
                # soon as the source is up, only while this launch is pending.
                if pending_matches "$appid"; then
                    sent=1
                    safe_log "$LOGDIR/steam.log"
                    timeout --kill-after=1 5 steam "steam://rungameid/$appid" \
                        >>"$LOGDIR/steam.log" 2>&1 </dev/null || true
                fi
            elif [ "$resent" = 0 ] && [ $((now - up_seen)) -ge "$UP_RESEND_GRACE" ]; then
                # Like the cold path, resend once after the grace if no
                # confirmation arrived; never after a cancel removed pending.
                if ! pending_matches "$appid"; then exit 0; fi
                resent=1
                safe_log "$LOGDIR/steam.log"
                timeout --kill-after=1 5 steam "steam://rungameid/$appid" \
                    >>"$LOGDIR/steam.log" 2>&1 </dev/null || true
                continue
            fi
        fi
        sleep 0.5
    done
    exit 1
}

prepare_steam() {
    if load_steam_pid; then
        printf 'Steam is already preparing\n'
        return 0
    fi
    rm -f -- "$PIDFILE" "$PENDING_FILE" "$STEAM_PIPE" 2>/dev/null || true
    command -v steam >/dev/null 2>&1 || die "steam binary not found"
    seed_libraryfolders || die "cannot seed libraryfolders.vdf"
    safe_log "$LOGDIR/steam.log"
    record_log_state
    write_boot_file "${SCAN_ID:--}" "$SCAN_OFF" 0 \
        || die "cannot record Steam boot state"
    setsid steam -gamepadui >>"$LOGDIR/steam.log" 2>&1 </dev/null &
    local launched=$! pid="" start="" found=""
    for _ in $(seq 1 50); do
        start=$(starttime "$launched")
        if [ -n "$start" ] && alive_identity "$launched" "$start"; then
            found="$launched $start"
            break
        fi
        if found=$(find_steam_process); then break; fi
        sleep 0.05
    done
    [ -n "$found" ] || die "Steam did not start"
    read -r pid start <<< "$found"
    printf '%s %s\n' "$pid" "$start" > "$PIDFILE" \
        || die "cannot write Steam pidfile"
    local ok=0
    for _ in $(seq 1 5); do
        if alive_identity "$pid" "$start"; then
            ok=1
            sleep 0.1
            continue
        fi
        if found=$(find_steam_process); then
            read -r pid start <<< "$found"
            printf '%s %s\n' "$pid" "$start" > "$PIDFILE" 2>/dev/null || true
            ok=1
            sleep 0.1
            continue
        fi
        ok=0
        break
    done
    [ "$ok" = 1 ] || die "Steam exited before it could prepare"
    # Record the prepared source's boot as it happens, not only at launch,
    # so log rotation or truncation before the first launch is harmless.
    safe_log "$LOGDIR/steam-watch.log"
    setsid "$SELF" --watch-boot "$pid" "$start" \
        >>"$LOGDIR/steam-watch.log" 2>&1 </dev/null &
    printf 'Steam is preparing\n'
}

adapter=""
case "$source" in
    steam)
        if [ "$prepare_mode" != 1 ]; then
            [[ "$game" =~ ^[0-9]+$ ]] || die "invalid Steam appid '$game'"
        fi
        ;;
    --watch-boot)
        shift
        watch_boot "$@"
        exit $?
        ;;
    --watch)
        shift
        watch_mode "$@"
        exit $?
        ;;
    *)
        if [[ "$source" =~ ^[a-z][a-z0-9_-]{0,15}$ ]]; then
            adapter="/usr/local/lib/oc-profile/sources/$source"
        fi
        if [ -z "$adapter" ] || [ ! -x "$adapter" ]; then
            die "unknown launch source '$source' (supported: steam)"
        fi
        if [ "$prepare_mode" != 1 ]; then
            [[ "$game" =~ ^[A-Za-z0-9._-]{1,64}$ ]] || die "invalid game id '$game'"
        fi
        ;;
esac

mkdir -p "$LOGDIR" "$HOME/.local/share/open-console/pressure-vessel" \
    || die "cannot create profile directories"
export PRESSURE_VESSEL_VARIABLE_DIR="$HOME/.local/share/open-console/pressure-vessel"
[ -S "$RUNTIME/bus" ] || die "profile D-Bus socket is missing"

# Test-only marker: the image suite uses it to hold the launch before the
# source process exists (slow launch without real CPU throttling).
if [ -f "$HOME/.oc-test-launch-delay" ] && [ ! -L "$HOME/.oc-test-launch-delay" ]; then
    launch_delay=$(timeout 1 cat -- "$HOME/.oc-test-launch-delay" 2>/dev/null || true)
    case "$launch_delay" in ''|*[!0-9.]*|*.*.*) launch_delay=0 ;; esac
    [ "$launch_delay" = 0 ] || sleep "$launch_delay"
fi

if [ "$prepare_mode" = 1 ]; then
    if [ "$source" != "steam" ]; then
        printf 'source %s has no prepare step\n' "$source"
        exit 0
    fi
    prepare_steam
    exit 0
fi

# Non-Steam source: its adapter lives next to the launch code and starts the
# game command through the source-neutral default (launch process tree) rule.
if [ "$source" != "steam" ]; then
    setsid "$adapter" "$game" </dev/null
    rc=$?
    [ "$rc" = 0 ] || die "launch source '$source' failed (rc $rc)"
    printf 'launch started by source %s\n' "$source"
    exit 0
fi

# Read the daemon pidfile (or find the live -gamepadui process after an
# update restart), with a timeout so a planted FIFO can never hang launch.
steam_pid=""
steam_start=""
if ! load_steam_pid; then
    # A prepared Steam may be in the brief gap of an update restart: give a
    # refresh loop a moment before deciding it died and starting it again.
    if [ -f "$BOOT_FILE" ] && [ ! -L "$BOOT_FILE" ]; then
        for _ in $(seq 1 20); do
            load_steam_pid && break
            sleep 0.1
        done
    fi
fi

if [ -z "$steam_pid" ]; then
    rm -f -- "$PIDFILE" "$BOOT_FILE" 2>/dev/null || true
    rm -f -- "$STEAM_PIPE" 2>/dev/null || true
    command -v steam >/dev/null 2>&1 || die "steam binary not found"
    seed_libraryfolders || die "cannot seed libraryfolders.vdf"
    safe_log "$LOGDIR/steam.log"
    # Record the log position before the request; the URL is on Steam's own
    # command line so the cold bootstrap honors it once Steam is up.
    record_log_state
    setsid steam -gamepadui "steam://rungameid/$game" >>"$LOGDIR/steam.log" 2>&1 </dev/null &
    steam_pid=$!
    steam_start=""
    for _ in $(seq 1 50); do
        steam_start=$(starttime "$steam_pid")
        [ -n "$steam_start" ] && break
        sleep 0.05
    done
    [ -n "$steam_start" ] || die "Steam did not start"
    printf '%s %s\n' "$steam_pid" "$steam_start" > "$PIDFILE" \
        || die "cannot write Steam pidfile"
    for _ in $(seq 1 5); do
        if ! alive_identity "$steam_pid" "$steam_start"; then
            die "Steam exited before launch could be queued"
        fi
        sleep 0.1
    done
    if ! alive_identity "$steam_pid" "$steam_start"; then
        die "Steam exited before launch could be queued"
    fi
    safe_log "$LOGDIR/steam-watch.log"
    setsid "$SELF" --watch "$game" "$steam_pid" "$steam_start" \
        "$CONSOLE_LOG" "$SCAN_OFF" "$SCAN_ID" cold \
        </dev/null >>"$LOGDIR/steam-watch.log" 2>&1 &
    watcher_pid=$!
    watcher_start=""
    for _ in $(seq 1 50); do
        watcher_start=$(starttime "$watcher_pid")
        [ -n "$watcher_start" ] && break
        sleep 0.05
    done
    if [ -n "$watcher_start" ]; then
        safe_log "$PENDING_FILE"
        printf '%s %s %s %s %s %s %s %s\n' "$game" "$steam_pid" "$steam_start" \
            "$watcher_pid" "$watcher_start" "${SCAN_ID:--}" "$SCAN_OFF" cold > "$PENDING_FILE" \
            || die "cannot record pending launch state"
    fi
    printf 'Steam is starting, launch queued\n'
    exit 0
fi

# A cold launch still booting has a pending record with the watcher identity
# and the log position before the request. If it was already delivered (the
# watcher may not have noticed yet), drop the record and continue as warm;
# while it is still undelivered, answer honestly instead of resending or
# failing on a Steam that has not logged anything yet.
pending_game=""
if [ -f "$PENDING_FILE" ] && [ ! -L "$PENDING_FILE" ]; then
    p_game="" p_pid="" p_start="" p_wpid="" p_wstart="" p_lid="" p_off="" p_mode=""
    IFS=' ' read -r p_game p_pid p_start p_wpid p_wstart p_lid p_off p_mode \
        < <(timeout 1 cat -- "$PENDING_FILE" 2>/dev/null) || true
    if [[ "${p_game:-}" =~ ^[0-9]+$ && "${p_pid:-}" =~ ^[0-9]+$ \
        && "${p_start:-}" =~ ^[0-9]+$ && "${p_wpid:-}" =~ ^[0-9]+$ \
        && "${p_wstart:-}" =~ ^[0-9]+$ && "${p_off:-}" =~ ^[0-9]+$ ]] \
        && { [ "${p_lid:-}" = "-" ] || [[ "${p_lid:-}" =~ ^[0-9]+:[0-9]+$ ]]; }; then
        if alive_identity "$p_wpid" "$p_wstart"; then
            SCAN_ID=$p_lid
            [ "$SCAN_ID" = "-" ] && SCAN_ID=""
            SCAN_OFF=$p_off
            SCAN_BASE=$SCAN_OFF
            scan_log "$p_game"
            if [ $? = 0 ]; then
                rm -f -- "$PENDING_FILE" 2>/dev/null || true
            else
                pending_game=$p_game
            fi
        fi
    fi
fi
if [ -n "$pending_game" ]; then
    if [ "$pending_game" = "$game" ]; then
        printf 'Steam is starting, launch already queued\n'
        exit 0
    fi
    die "Steam is still starting for a pending launch (appid $pending_game); launch of $game not queued yet"
fi

# Alive Steam from prepare: if it has not logged ExecCommandLine since its
# boot yet, the game is queued for the source to be ready and delivered once.
if [ -f "$BOOT_FILE" ] && [ ! -L "$BOOT_FILE" ] && ! scan_boot_up; then
    read_boot_state || { BOOT_ID="-"; BOOT_OFF=0; }
    safe_log "$LOGDIR/steam-watch.log"
    setsid "$SELF" --watch "$game" "$steam_pid" "$steam_start" \
        "$CONSOLE_LOG" "$BOOT_OFF" "$BOOT_ID" prepared \
        </dev/null >>"$LOGDIR/steam-watch.log" 2>&1 &
    watcher_pid=$!
    watcher_start=""
    for _ in $(seq 1 50); do
        watcher_start=$(starttime "$watcher_pid")
        [ -n "$watcher_start" ] && break
        sleep 0.05
    done
    if [ -n "$watcher_start" ]; then
        safe_log "$PENDING_FILE"
        printf '%s %s %s %s %s %s %s %s\n' "$game" "$steam_pid" "$steam_start" \
            "$watcher_pid" "$watcher_start" "${BOOT_ID:--}" "$BOOT_OFF" prepared > "$PENDING_FILE" \
            || die "cannot record pending launch state"
    fi
    printf 'Steam is starting, launch queued\n'
    exit 0
fi

# Warm Steam: send the URL, confirm a new ExecuteSteamURL/GameAction line,
# and resend once if nothing appears within a few seconds.
record_log_state
run_request_process "$game"
if wait_confirm "$WARM_CONFIRM_TIMEOUT" "$game"; then
    exit 0
fi
if ! alive_identity "$steam_pid" "$steam_start"; then
    die "Steam exited after the launch request for $game"
fi
run_request_process "$game"
if wait_confirm "$WARM_RESEND_TIMEOUT" "$game"; then
    exit 0
fi
if ! alive_identity "$steam_pid" "$steam_start"; then
    die "Steam exited after the launch request for $game"
fi
die "Steam did not confirm the launch request for $game"
