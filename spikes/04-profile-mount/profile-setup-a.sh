#!/bin/sh
# Mechanism a: runs as root (slot user namespace) as PID 1 of a NEW pid
# namespace and a NEW mount namespace that `oc-profile` created as a slave
# child of R (unshare --mount --propagation slave --pid --fork); it mounts its own /proc.
# It builds the profile view, detaches everything else, proves it, writes
# /run/oc-ctl/ready, then drops to the player and execs the profile session.
# Any failure exits non-zero BEFORE the drop: no profile process starts.
set -eu
name=$1
P=/run/oc-profiles/$name
fail() { echo "[profile-a] $*" >&2; exit 1; }
# OC_FAULT=<step> injects a failure at that step (spike test of fail-closed).
step() { [ "${OC_FAULT:-}" != "$1" ] || fail "injected failure at step '$1'"; }

# Own /proc for the new pid namespace, keeping podman's masks: mount a fresh
# proc aside, MOVE every mask mounted under the old /proc into it (kcore,
# keys, sysrq-trigger -> /dev/null, read-only sys/irq/bus..., the CDI nvidia
# params tmpfs), then move it over /proc. (`unshare --mount-proc` would leave
# the masks under the old proc, i.e. an unmasked /proc in the profile.)
step proc
masks=$(awk '$5 ~ "^/proc/" {print $5}' /proc/self/mountinfo)
mount -t proc -o nosuid,nodev,noexec proc /mnt || fail "mount proc failed"
for m in $masks; do
    mount --move "$m" "/mnt${m#/proc}" || fail "cannot move proc mask $m"
done
mount --move /mnt /proc || fail "cannot move the new proc over /proc"
[ "$(awk '$5 ~ "^/proc/"' /proc/self/mountinfo | wc -l)" = "$(echo "$masks" | wc -w)" ] \
    || fail "proc masks not all present on the new /proc"

step home
mount --bind "$P/home" /home/player || fail "bind $P/home -> /home/player failed"
step library
mount -t overlay oc-lib-"$name" \
    -o "lowerdir=/run/oc-library,upperdir=$P/lib-upper,workdir=$P/lib-work,userxattr" \
    /library/steamapps || fail "library overlay failed"
# Private /tmp and /dev/shm per profile (nothing a previous profile left
# there is visible), keeping only the session's sockets: the X11 socket dir
# and the runtime dir (wayland-0, pipewire-0, pulse/). SysV IPC stays shared
# with the session (Xwayland MIT-SHM needs it).
step tmp
mount -t tmpfs -o mode=1777,nosuid,nodev,size=512m oc-profile-tmp /mnt || fail "tmpfs /tmp failed"
mkdir -p /mnt/.X11-unix /mnt/xdg-player
mount --bind /tmp/.X11-unix /mnt/.X11-unix && mount --bind /tmp/xdg-player /mnt/xdg-player \
    || fail "cannot carry the session sockets into the private /tmp"
mount --move /mnt /tmp || fail "cannot move the private /tmp into place"
mount -t tmpfs -o mode=1777,nosuid,nodev,size=1g oc-profile-shm /dev/shm || fail "tmpfs /dev/shm failed"

step detach
for m in /run/oc-profiles /run/oc-library /run/oc-host-dev /var/lib/oc-slot; do
    umount -l "$m" || fail "cannot detach $m"
done
# Proof, from inside the view that the profile processes will inherit.
grep -qE " /run/oc-(profiles|library|host-dev) | /var/lib/oc-slot " /proc/self/mountinfo \
    && fail "a privileged view is still mounted"
for d in /run/oc-profiles /run/oc-library /run/oc-host-dev /var/lib/oc-slot; do
    [ -z "$(ls -A "$d")" ] || fail "$d still has content"
done
grep -q "/profiles/$name/home /home/player " /proc/self/mountinfo || fail "profile HOME not mounted"
step drop
echo ok > /run/oc-ctl/ready
exec setpriv --reuid=1000 --regid=1000 $(cat /run/oc-ctl/groups) --inh-caps=-all \
    --bounding-set=-all --no-new-privs \
    env -i HOME=/home/player USER=player LOGNAME=player PATH=/usr/local/bin:/usr/bin:/bin \
    LANG=C.UTF-8 DISPLAY=:0 WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/tmp/xdg-player \
    OC_PROFILE="$name" OC_MECH=a \
    /usr/local/bin/oc-profile-session
