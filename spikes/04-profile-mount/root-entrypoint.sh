#!/bin/sh
# Spike phase-1 T1: slot root entrypoint. Runs as root of the slot's user
# namespace (CAP_SYS_ADMIN there only) in the container's first mount
# namespace, called R below. podman runs it under --init (catatonit is PID 1
# in R), so `podman exec` always lands in R: that is where the root tool
# `oc-profile` runs (the stand-in for what ocd will call).
#
# R holds the privileged views that no player or profile process may see:
#   /run/oc-host-dev   host /dev (read-only), for the input broker only
#   /run/oc-profiles   every profile's HOME and library upper dir
#   /run/oc-library    the shared library (read-only lower layer)
#   /run/oc-ctl        root-only control state (0700, plain dir on the rootfs)
#
# The slot session (labwc, PipeWire, Sunshine) runs in a child mount namespace
# P (slave of R) where those views are detached, with HOME=/var/lib/oc-slot
# (slot state: Sunshine config, pairing, logs). /home/player, the mount point
# for profile HOMEs, is an empty tmpfs: no profile is mounted at start.
set -eu
log() { echo "[slot-root] $*"; }
die() { echo "[slot-root] $*" >&2; exit 1; }

ldconfig 2>/dev/null || true
install -d -m 0700 /run/oc-ctl
rm -f /run/oc-ctl/*

GROUPS_ARG=--init-groups
[ -n "${OC_SLOT_GID:-}" ] && GROUPS_ARG="--groups=$(id -G player | tr " " ","),$OC_SLOT_GID"
printf '%s\n' "$GROUPS_ARG" > /run/oc-ctl/groups

# Neutral player HOME: empty, owned by the player, nothing written to it.
mount -t tmpfs -o mode=0755,uid=1000,gid=1000,size=1m oc-neutral-home /home/player

for m in /run/oc-host-dev /run/oc-profiles /run/oc-library /var/lib/oc-slot; do
    mountpoint -q "$m" || die "$m is not mounted (run.sh mounts it)"
done
[ -d /run/oc-host-dev/input ] || die "/run/oc-host-dev has no input/ (needs -v /dev:/run/oc-host-dev:ro)"

# Broker (from T3, unchanged): binds this slot's tagged nodes into /dev.
# /dev is shared, so the binds propagate to every slave namespace (P and the
# per-profile namespaces of mechanism a).
mount --make-shared /dev
/usr/local/bin/oc-input-broker &
log "broker pid $!"

export GROUPS_ARG
# Session namespace P. Fail closed: if any privileged view is still visible,
# exit before the session (and so before any profile) can start.
# While the session shell is still root, R pins its mount namespace at
# /run/oc-ctl/session.mnt (bind of the nsfs file) for mechanism b: once the
# session drops to the player, root of the slot cannot open
# /proc/<pid>/ns/mnt any more (no CAP_SYS_PTRACE in the container).
unshare --mount --propagation slave -- /bin/sh -euc '
    for m in /run/oc-host-dev /run/oc-profiles /run/oc-library; do
        umount -l "$m" || { echo "[slot-root] cannot detach $m from the session; refusing to start" >&2; exit 1; }
    done
    if grep -qE " /run/oc-(host-dev|profiles|library) " /proc/self/mountinfo; then
        echo "[slot-root] privileged view still mounted in the session; refusing to start" >&2; exit 1
    fi
    echo $$ > /run/oc-ctl/session.pid
    for _ in $(seq 100); do [ -e /run/oc-ctl/session.pinned ] && break; sleep 0.05; done
    [ -e /run/oc-ctl/session.pinned ] || { echo "[slot-root] session ns not pinned; refusing to start" >&2; exit 1; }
    exec setpriv --reuid=1000 --regid=1000 $GROUPS_ARG --inh-caps=-all \
        --bounding-set=-all --no-new-privs \
        env HOME=/var/lib/oc-slot USER=player LOGNAME=player \
        /usr/local/bin/oc-slot-session "$@"' sh "$@" &
session=$!
trap 'kill -TERM "$session" 2>/dev/null' TERM INT
for _ in $(seq 100); do [ -s /run/oc-ctl/session.pid ] && break; sleep 0.05; done
spid=$(cat /run/oc-ctl/session.pid 2>/dev/null || true)
[ -n "$spid" ] || { kill "$session"; die "session did not start"; }
: > /run/oc-ctl/session.mnt
mount --bind "/proc/$spid/ns/mnt" /run/oc-ctl/session.mnt || { kill "$session"; die "cannot pin the session mount ns"; }
touch /run/oc-ctl/session.pinned
log "session pid $spid, mount ns pinned at /run/oc-ctl/session.mnt"
# The slot lives as long as its session (Sunshine is the session's last exec).
wait "$session"
