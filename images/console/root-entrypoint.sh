#!/bin/bash
# Root part of the console entrypoint. Runs as root of the container's user
# namespace (CAP_SYS_ADMIN there only) in the container's first mount
# namespace R (podman --init makes `podman exec` land here).
#
# R keeps the privileged views that no profile may see:
#   /run/oc-host-dev   host /dev (read-only), broker only
#   /run/oc-profiles   profile store (all profiles)
#   /run/oc-library    the PC's steamapps (read-only overlay lower)
#   /run/oc-ctl        root-only control state (0700)
# The console state is split: /var/lib/oc-slot/root (machine-id, root only)
# and /var/lib/oc-slot/session (Sunshine identity and web UI password, owned
# by uid 1000). The session sees only session/ as its HOME; profiles see
# neither.
set -euo pipefail
PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export PATH

log() { printf '[slot-root] %s\n' "$*"; }
die() { printf '[slot-root] %s\n' "$*" >&2; exit 1; }

: "${OC_CONSOLE:?OC_CONSOLE is required}"
: "${OC_PORT:?OC_PORT is required}"
: "${OC_NAME:?OC_NAME is required}"
: "${OC_SLOT_TAG:?OC_SLOT_TAG is required}"
: "${OC_SLOT_GID:?OC_SLOT_GID is required}"
image_contract="${OC_IMAGE_CONTRACT:-missing}"
ocd_contract="${OC_CONTRACT:-missing}"
if [ "$image_contract" = "missing" ] || [ "$ocd_contract" = "missing" ] ||
    [ "$image_contract" != "$ocd_contract" ]; then
    die "container contract mismatch: image '$image_contract', ocd '$ocd_contract'; rebuild the image with: podman build -t <image> -f images/console/Containerfile . (and install matching ocd if the image is newer)"
fi

case "$OC_CONSOLE" in ''|*[!0-9]*) die "OC_CONSOLE must be numeric" ;; esac
case "$OC_PORT" in ''|*[!0-9]*) die "OC_PORT must be numeric" ;; esac
case "$OC_SLOT_GID" in ''|*[!0-9]*) die "OC_SLOT_GID must be numeric" ;; esac

install -d -m 0700 /run/oc-ctl
for m in session.mnt session.pidns profile.mnt profile.pidns; do
    umount "/run/oc-ctl/$m" 2>/dev/null || true
done
rm -f /run/oc-ctl/* 2>/dev/null || true

# Refresh the loader cache if ocd bind-mounted the host's 32-bit NVIDIA libs.
ldconfig 2>/dev/null || true

for m in /run/oc-host-dev /run/oc-profiles /run/oc-library /var/lib/oc-slot; do
    mountpoint -q "$m" || die "$m is not mounted"
done
[ -d /run/oc-host-dev/input ] || die "/run/oc-host-dev has no input/ (needs host /dev mounted read-only)"

# T9 local game views: an older test fixture or an ocd without local games
# may leave these unmounted; provide empty tmpfs views so the profile setup
# can always detach them and never expose host content.
for d in /run/oc-games-meta /run/oc-compat-tools; do
    if ! mountpoint -q "$d"; then
        mount -t tmpfs -o mode=0755,size=4k "oc-$(basename "$d")" "$d" \
            || die "cannot mount empty $d"
    fi
done
if ! mountpoint -q /run/oc-games; then
    if ! awk '$5 ~ "^/run/oc-games/" { found=1 } END { exit !found }' /proc/self/mountinfo; then
        mount -t tmpfs -o mode=0755,size=4k oc-games /run/oc-games \
            || die "cannot mount empty /run/oc-games"
    fi
fi

# Session runtime dir: root-owned parent so uid 1000 cannot replace the entry;
# the inner run/ dir is writable by the session only.
install -d -m 0755 /run/oc-session
if [ -L /run/oc-session/run ]; then die "/run/oc-session/run is a symlink; refusing"; fi
if [ ! -e /run/oc-session/run ]; then mkdir -m 0700 /run/oc-session/run; fi
if [ -L /run/oc-session/run ] || [ ! -d /run/oc-session/run ]; then
    die "/run/oc-session/run is not a directory"
fi
chown 1000:1000 /run/oc-session/run
chmod 0700 /run/oc-session/run

# X11 socket directory, root-owned and sticky; the session creates X0 inside.
if [ -L /tmp/.X11-unix ]; then die "/tmp/.X11-unix is a symlink; refusing"; fi
if [ ! -e /tmp/.X11-unix ]; then mkdir -m 1777 /tmp/.X11-unix; fi
if [ -L /tmp/.X11-unix ] || [ ! -d /tmp/.X11-unix ]; then
    die "/tmp/.X11-unix is not a directory"
fi
chmod 1777 /tmp/.X11-unix

# Console state split: root/ (never visible to the session) and session/
# (owned by the host user through uid 1000, never visible to profiles).
if [ -L /var/lib/oc-slot ]; then die "/var/lib/oc-slot is a symlink; refusing"; fi
# Never chown/chmod the state mount root itself: it belongs to the host user
# (ocd must keep it, chmod it and start the console again). Restrict only the
# two subdirectories we create, refusing symlinks and non-directories.
for d in root session; do
    p="/var/lib/oc-slot/$d"
    if [ -L "$p" ]; then die "$p is a symlink; refusing"; fi
    if [ ! -e "$p" ]; then mkdir -m 0700 "$p"; fi
    if [ -L "$p" ] || [ ! -d "$p" ]; then die "$p is not a directory"; fi
done
chown root:root /var/lib/oc-slot/root
chmod 0700 /var/lib/oc-slot/root
chown 1000:1000 /var/lib/oc-slot/session
chmod 0700 /var/lib/oc-slot/session

# Per-console machine-id: generated once under root/ and bind-mounted over
# /etc/machine-id; never baked into the image and never followed as a symlink.
MID=/var/lib/oc-slot/root/machine-id
if [ -L "$MID" ]; then die "machine-id is a symlink; refusing"; fi
if [ -e "$MID" ] && [ ! -f "$MID" ]; then die "machine-id is not a regular file"; fi
if [ ! -s "$MID" ]; then
    dbus-uuidgen --ensure="$MID" || die "cannot create per-console machine-id"
fi
if [ -L "$MID" ] || [ ! -f "$MID" ]; then die "machine-id is not a regular file"; fi
chmod 0644 "$MID"
umount /etc/machine-id 2>/dev/null || true
if [ -L /etc/machine-id ] || [ ! -f /etc/machine-id ]; then die "/etc/machine-id target is missing"; fi
mount --bind "$MID" /etc/machine-id || die "cannot bind per-console machine-id"

# Player supplementary groups include the per-console host group mapped
# through the user namespace (host udev rule gives this console's pads to it).
GROUPS_ARG="--groups=$(id -G player | tr ' ' ','),$OC_SLOT_GID"
export GROUPS_ARG
printf '%s\n' "$GROUPS_ARG" > /run/oc-ctl/groups
chmod 0600 /run/oc-ctl/groups

# Neutral empty HOME in R; profiles bind their own HOME only in their own
# mount namespace.
umount /home/player 2>/dev/null || true
mount -t tmpfs -o mode=0755,uid=1000,gid=1000,size=1m oc-neutral-home /home/player \
    || die "cannot mount neutral /home/player"

LOG_MAX_BYTES="${OC_LOG_MAX_BYTES:-1048576}"
case "$LOG_MAX_BYTES" in ''|*[!0-9]*) LOG_MAX_BYTES=1048576 ;; esac
[ "$LOG_MAX_BYTES" -ge 64 ] || LOG_MAX_BYTES=1048576

session_outer=""
session_pid1=""
broker_supervisor=""
watch_supervisor=""
stop_requested=0
# Layering: client close 60 s + 6 s TERM/KILL < oc-profile stop default 70 s <
# ROOT_LOCK_WAIT 80 s < ROOT_STOP_OUTER_TIMEOUT_SECS 90 s < ocd limits. Keep in
# step with images/console/oc-game-watch.c and oc-profile.
ROOT_LOCK_WAIT=80
ROOT_STOP_OUTER_TIMEOUT_SECS=90
stop_console() {
    if [ "$stop_requested" = 1 ]; then return; fi
    stop_requested=1
    trap '' TERM INT
    # Close the active profile and join any in-flight shared client close
    # (close-game may hold the helper lock for its game wait plus the 60 s
    # client bound) before stopping the session. No forced --timeout: the
    # client keeps its own 60 s graceful deadline. If the lock is still held
    # or the helper fails, continue and end the console anyway.
    OC_LOCK_WAIT=$ROOT_LOCK_WAIT timeout --kill-after=2 $ROOT_STOP_OUTER_TIMEOUT_SECS \
        /usr/local/bin/oc-profile stop </dev/null >/dev/null 2>&1 || true
    if [ -n "$session_pid1" ]; then kill -TERM "$session_pid1" 2>/dev/null || true; fi
    if [ -n "$session_outer" ]; then kill -TERM "$session_outer" 2>/dev/null || true; fi
    if [ -n "$broker_supervisor" ]; then kill -TERM "$broker_supervisor" 2>/dev/null || true; fi
    if [ -n "$watch_supervisor" ]; then kill -TERM "$watch_supervisor" 2>/dev/null || true; fi
}
cleanup_exit() {
    if [ -n "$broker_supervisor" ]; then kill -TERM "$broker_supervisor" 2>/dev/null || true; fi
    if [ -n "$watch_supervisor" ]; then kill -TERM "$watch_supervisor" 2>/dev/null || true; fi
}
trap stop_console TERM INT
trap cleanup_exit EXIT

# Input broker: binds this console's tagged nodes into shared /dev, which
# propagates to the session and every profile namespace (slaves of R). The
# broker is supervised with backoff (its log is root-only and capped) and
# cleans stale binds when it starts.
mount --make-shared /dev || die "cannot make /dev shared"
: > /run/oc-ctl/broker.log
chmod 0600 /run/oc-ctl/broker.log
/usr/local/lib/oc-supervise.sh --log /run/oc-ctl/broker.log \
    --max-bytes "$LOG_MAX_BYTES" --fifo-dir /run/oc-ctl -- /usr/local/bin/oc-input-broker &
broker_supervisor=$!
log "input broker supervisor pid $broker_supervisor"

# One long-lived source-neutral game watcher for this console. It observes the
# active profile process tree and reports game state changes to ocd.
: > /run/oc-ctl/game-watch.log
chmod 0600 /run/oc-ctl/game-watch.log
/usr/local/lib/oc-supervise.sh --log /run/oc-ctl/game-watch.log \
    --max-bytes "$LOG_MAX_BYTES" --fifo-dir /run/oc-ctl -- /usr/local/bin/oc-game-watch &
watch_supervisor=$!
log "game watcher supervisor pid $watch_supervisor"

# Root-only session readiness marker; the session gets a write fd to it before
# it drops privileges, so root never opens a session-writable path.
: > /run/oc-ctl/session.ready
chmod 0600 /run/oc-ctl/session.ready

# Session namespace P: its own mount namespace, PID namespace and /proc, with
# privileged views detached and root/ hidden. Fail closed if anything stays.
unshare --mount --propagation slave --pid --fork -- /bin/sh -euc '
    masks=$(awk "\$5 ~ \"^/proc/\" {print \$5}" /proc/self/mountinfo)
    mount -t proc -o nosuid,nodev,noexec proc /mnt || { echo "[slot-root] cannot mount session proc" >&2; exit 1; }
    for m in $masks; do
        mount --move "$m" "/mnt${m#/proc}" || { echo "[slot-root] cannot move proc mask $m" >&2; exit 1; }
    done
    mount --move /mnt /proc || { echo "[slot-root] cannot move session proc over /proc" >&2; exit 1; }
    count=$(awk "\$5 ~ \"^/proc/\"" /proc/self/mountinfo | wc -l)
    want=$(echo "$masks" | wc -w)
    [ "$count" = "$want" ] || { echo "[slot-root] session proc masks missing" >&2; exit 1; }
    for m in /run/oc-host-dev /run/oc-profiles /run/oc-library /run/oc-games-meta /run/oc-compat-tools; do
        umount -l "$m" || { echo "[slot-root] cannot detach $m from the session; refusing to start" >&2; exit 1; }
    done
    if mountpoint -q /run/oc-games; then
        umount -l /run/oc-games || { echo "[slot-root] cannot detach /run/oc-games from the session; refusing to start" >&2; exit 1; }
    else
        for m in $(awk "\$5 ~ \"^/run/oc-games/\" { print \$5 }" /proc/self/mountinfo); do
            umount -l "$m" || { echo "[slot-root] cannot detach $m from the session; refusing to start" >&2; exit 1; }
        done
    fi
    for d in /run/oc-games /run/oc-games-meta /run/oc-compat-tools; do
        mount -t tmpfs -o mode=0755,size=4k "oc-session-empty-${d##*/}" "$d" || { echo "[slot-root] cannot hide $d in the session" >&2; exit 1; }
    done
    if awk "\$5 == \"/run/oc-host-dev\" || \$5 == \"/run/oc-profiles\" || \$5 == \"/run/oc-library\" || \$5 ~ \"^/run/oc-games/\" { found=1 } END { exit !found }" /proc/self/mountinfo; then
        echo "[slot-root] privileged view still mounted in the session; refusing to start" >&2
        exit 1
    fi
    for d in /run/oc-games /run/oc-games-meta /run/oc-compat-tools; do
        [ "$(awk -v d="$d" "\$5 == d { for (i = 1; i <= NF; i++) if (\$i == \"-\") { print \$(i + 1); exit } }" /proc/self/mountinfo | head -n 1)" = "tmpfs" ] || { echo "[slot-root] $d still exposes host mounts in the session" >&2; exit 1; }
    done
    for d in /run/oc-host-dev /run/oc-profiles /run/oc-library /run/oc-games /run/oc-games-meta /run/oc-compat-tools; do
        if [ -n "$(ls -A "$d" 2>/dev/null)" ]; then
            echo "[slot-root] $d still has content in the session; refusing to start" >&2
            exit 1
        fi
    done
    mount --bind /var/lib/oc-slot/session /var/lib/oc-slot || { echo "[slot-root] cannot hide root state from session" >&2; exit 1; }
    for _ in $(seq 200); do [ -e /run/oc-ctl/session.pinned ] && break; sleep 0.05; done
    [ -e /run/oc-ctl/session.pinned ] || { echo "[slot-root] session ns not pinned; refusing to start" >&2; exit 1; }
    exec 3>>/run/oc-ctl/session.ready || { echo "[slot-root] cannot open readiness fd" >&2; exit 1; }
    exec setpriv --reuid=1000 --regid=1000 $GROUPS_ARG --inh-caps=-all \
        --bounding-set=-all --no-new-privs \
        env HOME=/var/lib/oc-slot USER=player LOGNAME=player LANG=en_US.UTF-8 \
        XDG_RUNTIME_DIR=/run/oc-session/run \
        /usr/local/bin/oc-reaper /usr/local/bin/oc-slot-session "$@"
' sh "$@" &
session_outer=$!

spid=""
for _ in $(seq 200); do
    spid=$(pgrep -P "$session_outer" 2>/dev/null | head -n 1 || true)
    [ -n "$spid" ] && break
    if ! kill -0 "$session_outer" 2>/dev/null; then
        wait "$session_outer" 2>/dev/null || true
        die "session exited before it started"
    fi
    sleep 0.05
done
[ -n "$spid" ] || { kill "$session_outer" 2>/dev/null || true; die "session did not start"; }
: > /run/oc-ctl/session.mnt
mount --bind "/proc/$spid/ns/mnt" /run/oc-ctl/session.mnt \
    || { kill "$session_outer" 2>/dev/null || true; die "cannot pin the session mount namespace"; }
: > /run/oc-ctl/session.pidns
mount --bind "/proc/$spid/ns/pid" /run/oc-ctl/session.pidns \
    || { kill "$session_outer" 2>/dev/null || true; die "cannot pin the session pid namespace"; }
session_pid1=$spid
printf '%s\n' "$spid" > /run/oc-ctl/session.pid
touch /run/oc-ctl/session.pinned
log "session pid $spid, namespaces pinned at /run/oc-ctl/session.{mnt,pidns}"

# On a requested stop, bound the wait and escalate to SIGKILL; never leave
# the end path blocked on an unresponsive session process.
pid_state() {
    awk '/^State:/{print $2; exit}' "/proc/$1/status" 2>/dev/null || true
}
stop_session_bounded() {
    local i st
    for i in $(seq 1 20); do
        st=$(pid_state "$session_outer")
        [ -z "$st" ] || [ "$st" = Z ] && return 0
        sleep 0.05
    done
    kill -KILL "$session_pid1" "$session_outer" 2>/dev/null || true
    for i in $(seq 1 20); do
        st=$(pid_state "$session_outer")
        [ -z "$st" ] || [ "$st" = Z ] && return 0
        sleep 0.05
    done
    return 0
}

set +e
wait "$session_outer"
session_rc=$?
if [ "$stop_requested" = 1 ]; then
    stop_session_bounded
    st=$(pid_state "$session_outer")
    if [ -z "$st" ] || [ "$st" = Z ]; then
        wait "$session_outer" 2>/dev/null || true
    fi
    log "stop requested; console exiting 0"
    exit 0
fi
if [ "$session_rc" = 0 ]; then
    log "session exited cleanly"
    exit 0
fi
log "session exited with status $session_rc"
exit "$session_rc"
