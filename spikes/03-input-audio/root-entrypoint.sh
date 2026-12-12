#!/bin/sh
# Spike T3: runs as root inside the user namespace to refresh the loader
# cache (run.sh bind-mounts the host 32-bit NVIDIA libs into /usr/lib32 at
# start), optionally starts the per-slot input broker, then drops to the
# player user (uid 1000 = host user via keep-id).
set -eu
ldconfig || echo "[slot] ldconfig failed; 32-bit NVIDIA libs may not resolve" >&2

# OC_SLOT_GID: per-slot supplementary group (container gid, e.g. 2001). With
# keep-id it maps to a host subgid (2001 -> 102000) that only this slot holds,
# so a host udev rule can give this slot's devices to that group alone
# (host/72-open-console-slot-input.rules); the desktop user does not have it.
GROUPS_ARG=--init-groups
[ -n "${OC_SLOT_GID:-}" ] && GROUPS_ARG="--groups=$(id -G player | tr " " ","),$OC_SLOT_GID"
export GROUPS_ARG

drop() {
    exec setpriv --reuid=1000 --regid=1000 $GROUPS_ARG --inh-caps=-all \
        env HOME=/home/player USER=player LOGNAME=player \
        /usr/local/bin/steam-slot-entrypoint "$@"
}

if [ "${OC_BROKER:-0}" = 1 ]; then
    # The broker (root here, CAP_SYS_ADMIN of this user namespace only) sees
    # the host /dev at /run/oc-host-dev and bind-mounts this slot's own
    # devices into /dev. The player session gets a child mount namespace
    # (slave of a shared /dev) in which the host /dev view is detached.
    [ -d /run/oc-host-dev/input ] || { echo "[slot] OC_BROKER=1 needs -v /dev:/run/oc-host-dev:ro" >&2; exit 1; }
    mount --make-shared /dev
    /usr/local/bin/oc-input-broker &
    export OC_IN_CHILD_NS=1
    exec unshare --mount --propagation slave -- /bin/sh -c '
        umount -l /run/oc-host-dev
        exec setpriv --reuid=1000 --regid=1000 $GROUPS_ARG --inh-caps=-all \
            env HOME=/home/player USER=player LOGNAME=player \
            /usr/local/bin/steam-slot-entrypoint "$@"' sh "$@"
fi
drop "$@"
