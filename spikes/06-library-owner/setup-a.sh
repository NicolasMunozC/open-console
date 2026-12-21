#!/bin/sh
# Spike phase-1 T3: mechanism a of T1 (`spikes/04-profile-mount/profile-setup-a.sh`)
# plus the library modes. Runs as root of the slot user namespace, as PID 1 of
# a NEW pid namespace and a NEW mount namespace created by `oc-profile` as a
# slave child of R. It builds the profile view, proves it, writes
# /run/oc-ctl/ready, then drops to the player. Any failure exits non-zero
# BEFORE the drop: no profile process starts.
#
# Library modes (see oc-profile):
#   open      /library/steamapps = overlay(shared library) + this upper
#   owner     same; the caller guarantees that no other holder exists
#   nonowner  /library/steamapps = overlay(owner's committed layer : shared
#             library) + this upper, and /library/steamapps/common = a
#             read-only overlay(owner:shared) of the game files
set -eu
name=$1; mode=$2; action=$3
P=/run/oc-profiles/$name
OWNER=${OC_LIBRARY_OWNER:-a}
OL=/run/oc-profiles/$OWNER/lib-upper
case "$action" in
    steam) SESSION=/usr/local/bin/oc-profile-steam ;;   # real Steam (human step)
    *) SESSION=/usr/local/bin/oc-profile-session ;;     # game/update stand-in
esac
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
case "$mode" in
    open|owner)
        mount -t overlay "oc-lib-$name" \
            -o "lowerdir=/run/oc-library,upperdir=$P/lib-upper,workdir=$P/lib-work,userxattr" \
            /library/steamapps || fail "library overlay failed"
        ;;
    nonowner)
        mount -t overlay "oc-lib-$name" \
            -o "lowerdir=$OL:/run/oc-library,upperdir=$P/lib-upper,workdir=$P/lib-work,userxattr" \
            /library/steamapps || fail "library overlay (owner layer : shared library) failed"
        # Game files: never writable in a non-owner profile. A read-only
        # overlay (no upperdir) of the owner's committed layer over the shared
        # library: reads see the owner's updated game, writes are EROFS.
        mount -t overlay oc-lib-common-ro \
            -o "lowerdir=$OL/common:/run/oc-library/common,userxattr" \
            /library/steamapps/common || fail "read-only overlay on steamapps/common failed"
        # Steam's tool directories (Steam Linux Runtime/Proton, and Steamworks
        # Shared) are the smallest writable exception inside common: the
        # read-only common overlay covers everything else, and pressure-vessel
        # needs to lock .ref in the runtime and Proton opens dist.lock. Writes
        # copy up only into this profile's upper, never into the real library.
        tool_list=$(/usr/local/lib/oc-profile/tool-dirs.sh /run/oc-library "$OL" 2>/dev/null || true)
        while IFS= read -r tool; do
            [ -n "$tool" ] || continue
            lower=
            for base in "$OL/common/$tool" "/run/oc-library/common/$tool"; do
                [ -d "$base" ] && lower="${lower:+$lower:}$base"
            done
            [ -n "$lower" ] || continue
            mkdir -p "$P/lib-upper/common/$tool" "$P/lib-tool-work/$tool"
            mount -t overlay "oc-tool-$name" \
                -o "lowerdir=$lower,upperdir=$P/lib-upper/common/$tool,workdir=$P/lib-tool-work/$tool,userxattr" \
                "/library/steamapps/common/$tool" \
                || fail "writable tool overlay for '$tool' failed"
        done <<EOF
$tool_list
EOF
        ;;
    *) fail "unknown library mode '$mode'" ;;
esac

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
for m in /run/oc-profiles /run/oc-library /run/oc-host-dev /run/oc-library-holders /var/lib/oc-slot; do
    umount -l "$m" || fail "cannot detach $m"
done
# Proof, from inside the view that the profile processes will inherit.
grep -qE " /run/oc-(profiles|library|host-dev|library-holders) | /var/lib/oc-slot " /proc/self/mountinfo \
    && fail "a privileged view is still mounted"
for d in /run/oc-profiles /run/oc-library /run/oc-host-dev /run/oc-library-holders /var/lib/oc-slot; do
    [ -z "$(ls -A "$d")" ] || fail "$d still has content"
done
grep -q "/profiles/$name/home /home/player " /proc/self/mountinfo || fail "profile HOME not mounted"
grep -q " /library/steamapps " /proc/self/mountinfo || fail "library not mounted"

# Library-mode self-checks: refuse to start if the mode's promise does not hold.
if [ "$mode" = nonowner ]; then
    grep -q " /library/steamapps/common " /proc/self/mountinfo || fail "read-only common not mounted"
    grep -q " oc-lib-common-ro " /proc/self/mountinfo || fail "read-only common is not its own overlay"
    # A write attempt that must fail (creates nothing when the mount is read-only).
    # In a subshell: a redirection error on a special built-in would exit the shell.
    if ( : > /library/steamapps/common/.oc-ro-probe ) 2>/dev/null; then
        fail "steamapps/common is writable in non-owner mode"
    fi
else
    [ -w /library/steamapps/common ] || fail "the owner cannot write steamapps/common"
fi

# Optional udev database entries for libudev consumers that require
# ID_INPUT_JOYSTICK (WebKitGTK's libmanette Gamepad API, spike 05). Steam
# detected a broker-bound hot-plugged pad without udev in spike 03, so this
# is not required for Steam; it covers the evdev nodes present at profile
# start (hot-plugged later: `./run.sh udevdb <slot>` from the host).
mkdir -p /run/udev/data 2>/dev/null || true
for n in /sys/class/input/event*; do
    [ -e "/dev/input/${n##*/}" ] || continue
    mm=$(cat "$n/dev" 2>/dev/null) || continue
    printf 'E:ID_INPUT=1\nE:ID_INPUT_JOYSTICK=1\n' > "/run/udev/data/c$mm" 2>/dev/null || true
done

step drop
echo ok > /run/oc-ctl/ready
exec setpriv --reuid=1000 --regid=1000 $(cat /run/oc-ctl/groups) --inh-caps=-all \
    --bounding-set=-all --no-new-privs \
    env -i HOME=/home/player USER=player LOGNAME=player PATH=/usr/local/bin:/usr/bin:/bin \
    LANG=C.UTF-8 DISPLAY=:0 WAYLAND_DISPLAY=wayland-0 XDG_RUNTIME_DIR=/tmp/xdg-player \
    OC_PROFILE="$name" OC_LIB_MODE="$mode" OC_ACTION="$action" OC_LIBRARY_OWNER="$OWNER" \
    "$SESSION"
