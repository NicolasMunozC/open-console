#!/bin/bash
# Per-console input device broker: runs as root INSIDE the rootless
# container's user namespace (CAP_SYS_ADMIN there only).
#
# Sunshine creates its virtual devices on the HOST kernel (/dev/uhid,
# /dev/uinput), so the nodes appear only in the host /dev, never in the
# container's private /dev. The host /dev is bind-mounted read-only at
# $HOST_DEV, a view that only this broker keeps: the player session runs in a
# child mount namespace where $HOST_DEV is unmounted (root-entrypoint.sh).
#
# The broker exposes to the console ONLY this console's event nodes: evdev
# "event" nodes whose phys (input) or HID_PHYS (hid parent) ends in
# "@$OC_SLOT_TAG" (set by the oc-devtag.so preload in Sunshine). Each one is
# first bind-mounted and verified under a hidden /dev/.oc-input/eventN mount
# (and staged in root-only /run/oc-ctl first), then published in /dev/input as
# an atomic symlink to it. Consumers watching /dev/input with inotify (Wine's
# winebus in pressure-vessel, SDL with no udev) get one IN_CREATE whose path
# already opens as the verified character device; creating a regular
# placeholder and binding over it produced an IN_CREATE with an empty file and
# no later event (L24). Mounts and the /dev tmpfs entries propagate into the
# session, every profile and nested pressure-vessel/bwrap namespaces (/dev is
# shared; children are slaves or bind copies). Hidraw nodes are never bound:
# the Xbox One virtual pad needs only evdev (rumble goes through the event
# node) and the launcher's EVIOCGRAB on the event node is enough and
# reversible (L86).
#
# Stale binds: on devtmpfs (enforced at start) the kernel revokes a removed
# node's inode (uid/gid/mode reset to 0000 root:root) before reusing its
# minor, so a stale bind cannot open the next device that gets that number.
# The tag re-check and unbind below are cleanup: every pass unbinds a bound
# path that is no longer this slot's device and removes the stale name; a
# file already opened before the unbind stays open (bind removal does not
# revoke open fds). A new bind is re-verified after mounting (major:minor and
# tag) and unbound at once if the node changed. Old hidraw binds left in
# shared /dev by earlier image versions are cleaned the same way.
set -u
HOST_DEV="${HOST_DEV:-/run/oc-host-dev}"
TAG="@${OC_SLOT_TAG:?OC_SLOT_TAG not set}"
fstype=$(findmnt -no FSTYPE --target "$HOST_DEV" 2>/dev/null) || fstype=""
if [ "$fstype" != devtmpfs ]; then
    printf '[broker] %s is on %s, not devtmpfs; refusing to run\n' \
        "$HOST_DEV" "${fstype:-an unknown filesystem}" >&2
    exit 1
fi
HIDDEN_DIR=/dev/.oc-input
STAGE_DIR=/run/oc-ctl/broker-stage
declare -A bound=()   # /dev path -> "major:minor"

log() { printf '[broker] %s\n' "$*"; }

ensure_dir() { # path mode; root-owned, not writable by the player
    local d=$1 mode=$2
    if [ -L "$d" ]; then
        printf '[broker] %s is a symlink; refusing\n' "$d" >&2
        exit 1
    fi
    if [ ! -e "$d" ]; then
        mkdir -m "$mode" "$d" || exit 1
    fi
    if [ ! -d "$d" ]; then
        printf '[broker] %s is not a directory; refusing\n' "$d" >&2
        exit 1
    fi
    chown 0:0 "$d" || exit 1
    chmod "$mode" "$d" || exit 1
}

# A previous broker run may have left binds in shared /dev (killed or crashed),
# including hidraw binds from earlier image versions and published symlinks or
# hidden mounts from this version. The restart starts with an empty map, so
# detach every broker-shaped bind and remove placeholders/symlinks before
# publishing this run's devices.
cleanup_stale_binds() {
    local dst
    while IFS= read -r dst; do
        [ -n "$dst" ] || continue
        if umount -l "$dst" 2>/dev/null; then
            log "- stale $dst"
        fi
    done < <(awk '$5 ~ "^/dev/(input/event[0-9]+|hidraw[0-9]+|[.]oc-input/event[0-9]+)$" {print $5}' \
        /proc/self/mountinfo 2>/dev/null | sort -u)
    # Unlink published symlinks first so no path points at a hidden mount.
    for dst in /dev/input/event* "$HIDDEN_DIR"/event*; do
        [ -L "$dst" ] || continue
        rm -f -- "$dst" 2>/dev/null || true
    done
    # Remove legacy placeholder files and unmounted hidden targets/staged files.
    for dst in /dev/input/event* "$HIDDEN_DIR"/event* /dev/hidraw* "$STAGE_DIR"/*; do
        [ -e "$dst" ] || [ -L "$dst" ] || continue
        if [ -f "$dst" ] && [ ! -L "$dst" ]; then
            rm -f -- "$dst" 2>/dev/null || true
        fi
    done
}
ensure_dir /dev/input 0755
ensure_dir "$HIDDEN_DIR" 0711
ensure_dir /run/oc-ctl 0700
ensure_dir "$STAGE_DIR" 0700
cleanup_stale_binds

hid_phys() { # $1 = sysfs device dir; prints HID_PHYS of the nearest hid ancestor
    local d; d=$(readlink -f "$1")
    while [ "$d" != / ] && [ -n "$d" ]; do
        if [ -f "$d/uevent" ] && grep -q '^HID_PHYS=' "$d/uevent" 2>/dev/null; then
            sed -n 's/^HID_PHYS=//p' "$d/uevent"; return
        fi
        d=${d%/*}
    done
}

ours() { # $1 = sysfs input class entry (…/eventN)
    local phys=""
    [ -f "$1/device/phys" ] && phys=$(cat "$1/device/phys" 2>/dev/null)
    case "$phys" in *"$TAG") return 0 ;; esac
    phys=$(hid_phys "$1/device")
    case "$phys" in *"$TAG") return 0 ;; esac
    return 1
}

verify_node() { # $1 = mounted path, $2 = expected major:minor, $3 = sysfs input class
    local path=$1 dev=$2 cls=$3 now mode
    [ -c "$path" ] || return 1
    now=$(cat "$cls/dev" 2>/dev/null) || return 1
    [ -n "$now" ] && [ "$now" = "$dev" ] || return 1
    mode=$(stat -c '%a' "$path" 2>/dev/null) || return 1
    case "$mode" in ''|0|000) return 1 ;; esac   # devtmpfs-revoked inode
    [ "$(stat -c '%t:%T' "$path" 2>/dev/null)" = "$(printf '%x:%x' "${dev%:*}" "${dev#*:}")" ] || return 1
    ours "$cls" || return 1
    return 0
}

bind_node() { # $1 = node name relative to /dev (input/event21), $2 = major:minor
    local dst=/dev/$1 src=$HOST_DEV/$1 name=${1#input/}
    local cls=/sys/class/input/$name stage=$STAGE_DIR/$name target=$HIDDEN_DIR/$name
    [ -c "$src" ] || return
    if [ -e "$target" ] || [ -L "$target" ]; then return; fi
    : > "$stage" 2>/dev/null || return
    if ! mount --bind "$src" "$stage"; then
        rm -f -- "$stage"
        return
    fi
    if ! verify_node "$stage" "$2" "$cls"; then
        umount -l "$stage" 2>/dev/null || true
        rm -f -- "$stage"
        return
    fi
    : > "$target" 2>/dev/null || {
        umount -l "$stage" 2>/dev/null || true
        rm -f -- "$stage"
        return
    }
    if ! mount --move "$stage" "$target"; then
        umount -l "$stage" 2>/dev/null || true
        rm -f -- "$stage" "$target"
        return
    fi
    rm -f -- "$stage" 2>/dev/null || true
    if ! verify_node "$target" "$2" "$cls"; then
        umount -l "$target" 2>/dev/null || true
        rm -f -- "$target"
        return
    fi
    if ln -s "$target" "$dst" 2>/dev/null; then
        bound[$dst]=$2
        log "+ $dst ($2) $(cat "$cls/device/name" 2>/dev/null || true)"
    else
        umount -l "$target" 2>/dev/null || true
        rm -f -- "$target"
    fi
}

unbind_node() {
    local dst=$1 target=$HIDDEN_DIR/${1##*/}
    rm -f -- "$dst" 2>/dev/null || true   # IN_DELETE before detaching the mount
    umount -l "$target" 2>/dev/null || true
    rm -f -- "$target" 2>/dev/null || true
    log "- $dst (${bound[$dst]:-})"
    unset 'bound[$dst]'
}

log "watching $HOST_DEV for devices tagged '$TAG'"
while true; do
    declare -A want=()
    for c in /sys/class/input/event*; do
        [ -e "$c" ] || continue
        ours "$c" || continue
        name=${c##*/}
        rel=input/$name
        dev=$(cat "$c/dev" 2>/dev/null) || dev=""
        # Device vanished between the tag check and this read: skip it.
        [ -n "$dev" ] || continue
        want[/dev/$rel]=$dev
    done
    # Unbind every path that is no longer a device of this slot (gone, or its
    # number reused by another slot's device: the tag check above no longer
    # selects it). Comparing major:minor alone would not catch a reuse.
    for dst in "${!bound[@]}"; do
        if [ "${want[$dst]:-}" != "${bound[$dst]}" ] || [ ! -L "$dst" ]; then
            unbind_node "$dst"
        fi
    done
    for dst in "${!want[@]}"; do
        [ -n "${bound[$dst]:-}" ] || bind_node "${dst#/dev/}" "${want[$dst]}"
    done
    unset want
    sleep 0.25
done
