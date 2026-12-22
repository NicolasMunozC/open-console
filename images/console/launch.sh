#!/bin/bash
# Profile launch script. Runs as uid 1000 (no_new_privs, empty bounding set,
# clean env) after oc-profile has nsenter'ed into the profile mount+PID
# namespaces with setpriv. Every profile-owned file operation happens here as
# the profile user; root never writes into the profile HOME or runtime dir.
set -u

name=${OC_PROFILE:-}
source=${1:-}
game=${2:-}
HOME="${HOME:-/home/player}"
RUNTIME="${XDG_RUNTIME_DIR:-/tmp/xdg-player}"
LOGDIR="$HOME/.local/state/open-console"
STEAMDIR="$HOME/.local/share/Steam"
PIDFILE="$RUNTIME/steam.pid"
STEAM_PIPE="$HOME/.steam/steam.pipe"
READY_TIMEOUT=10
REQUEST_TIMEOUT=5

die() { printf '[profile-launch] %s\n' "$*" >&2; exit 1; }

case "$source" in
    steam)
        [[ "$game" =~ ^[0-9]+$ ]] || die "invalid Steam appid '$game'"
        ;;
    *)
        die "unknown launch source '$source' (supported: steam)"
        ;;
esac

mkdir -p "$LOGDIR" "$HOME/.local/share/open-console/pressure-vessel" \
    || die "cannot create profile directories"
export PRESSURE_VESSEL_VARIABLE_DIR="$HOME/.local/share/open-console/pressure-vessel"
[ -S "$RUNTIME/bus" ] || die "profile D-Bus socket is missing"

starttime() { # pid
    sed 's/^.*) //' "/proc/$1/stat" 2>/dev/null | awk '{print $20}'
}

alive_identity() { # pid starttime
    local st
    st=$(awk '/^State:/{print $2; exit}' "/proc/$1/status" 2>/dev/null) || return 1
    [ -n "$st" ] && [ "$st" != Z ] || return 1
    [ "$(starttime "$1")" = "$2" ]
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
        if ! cat > "$STEAMDIR/steamapps/libraryfolders.vdf" <<'EOF'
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
EOF
        then
            return 1
        fi
        cp "$STEAMDIR/steamapps/libraryfolders.vdf" "$STEAMDIR/config/libraryfolders.vdf" || return 1
    fi
}

# Read the daemon pidfile only if it is a regular non-symlink file, with a
# timeout so a planted FIFO can never hang launch.
steam_pid=""
steam_start=""
if [ -f "$PIDFILE" ] && [ ! -L "$PIDFILE" ]; then
    IFS=' ' read -r steam_pid steam_start < <(timeout 1 cat -- "$PIDFILE" 2>/dev/null) || true
    if ! [[ "${steam_pid:-}" =~ ^[0-9]+$ && "${steam_start:-}" =~ ^[0-9]+$ ]] \
        || ! alive_identity "$steam_pid" "$steam_start"; then
        steam_pid=""
        steam_start=""
    fi
fi

if [ -z "$steam_pid" ]; then
    rm -f -- "$PIDFILE" 2>/dev/null || true
    rm -f -- "$STEAM_PIPE" 2>/dev/null || true
    command -v steam >/dev/null 2>&1 || die "steam binary not found"
    seed_libraryfolders || die "cannot seed libraryfolders.vdf"
    safe_log "$LOGDIR/steam.log"
    setsid steam -gamepadui >>"$LOGDIR/steam.log" 2>&1 </dev/null &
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
fi

# Wait (bounded) for the running Steam instance to accept Steam URLs. Steam
# creates ~/.steam/steam.pipe once its IPC is ready; do not hand the URL to a
# half-started daemon. Fail if Steam exits meanwhile.
deadline=$(( $(date +%s) + READY_TIMEOUT ))
while ! { [ -p "$STEAM_PIPE" ] && [ ! -L "$STEAM_PIPE" ]; }; do
    if ! alive_identity "$steam_pid" "$steam_start"; then
        die "Steam exited before accepting URLs"
    fi
    if [ "$(date +%s)" -ge "$deadline" ]; then
        die "Steam did not accept URLs within ${READY_TIMEOUT}s"
    fi
    sleep 0.1
done
if ! alive_identity "$steam_pid" "$steam_start"; then
    die "Steam exited before handling the launch request"
fi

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

# Launch path for source "steam". A new source (non-Steam launcher, L13) adds
# a validation branch here and in oc-profile launch. Success means the request
# was handed to Steam, not that the game started: the request process must
# exit 0 and Steam must still be alive throughout.
safe_log "$LOGDIR/steam.log"
setsid steam "steam://rungameid/$game" >>"$LOGDIR/steam.log" 2>&1 </dev/null &
req_pid=$!
req_rc=0
req_deadline=$(( $(date +%s) + REQUEST_TIMEOUT ))
while :; do
    state=$(awk '/^State:/{print $2; exit}' "/proc/$req_pid/status" 2>/dev/null || true)
    if [ -z "$state" ] || [ "$state" = Z ]; then
        wait "$req_pid" || req_rc=$?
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
        die "Steam exited while handling the launch request for $game"
    fi
    if [ "$(date +%s)" -ge "$req_deadline" ]; then
        req_kill KILL "$req_pid"
        req_reap "$req_pid"
        die "Steam launch request for $game timed out"
    fi
    sleep 0.05
done
if [ "$req_rc" != 0 ]; then
    die "Steam launch request for $game failed (rc $req_rc)"
fi
if ! alive_identity "$steam_pid" "$steam_start"; then
    die "Steam exited after the launch request for $game"
fi
exit 0
