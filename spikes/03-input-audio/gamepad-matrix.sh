#!/usr/bin/env bash
# Spike T3 (machine-only): for each Sunshine gamepad type, start the probe
# slot p, stream to the probe Moonlight client (which owns one virtual pad),
# record what the HOST sees, then tear everything down at once.
#
# Safety: the probe slot is stopped right after the snapshot, so any device
# the desktop picks up lives only for a few seconds. No key/pointer events are
# sent (the client pad does not even press buttons).
#
# usage: ./gamepad-matrix.sh <client-pad-event-node> <type>...   (e.g. /dev/input/event20 x360 switch)
set -uo pipefail
cd "$(dirname "$0")"
pad=$1; shift
out=../.state/input-probe/matrix.txt
for t in "$@"; do
    {
        echo "######## gamepad = $t (INPUT=${INPUT:-uhid})"
        SLOT_GAMEPAD=$t ./run.sh up p >/dev/null
        sleep 8
        CLIENT_PAD=$pad ./run.sh client-up p
        ./run.sh client-stream p
        for _ in $(seq 60); do
            podman logs oc-probe-p 2>&1 | grep -q -E 'Gamepad 0 will be|Unable to create gamepad|Failed to create' && break
            sleep 1
        done
        sleep 2
        podman logs oc-probe-p 2>&1 | grep -i -E 'gamepad|controller|virtualhid|uinput|uhid|xtest|devtag|client connected|session' | grep -v 'config:' || true
        ./run.sh audit | grep -v -E '^(mice|keyboards) \| (logitech|kingston|power)|ydotoold'
        echo "-- HID parents of new virtual devices"
        for h in /sys/devices/virtual/misc/uhid/*:*; do
            [ -e "$h/uevent" ] && grep -E 'HID_(NAME|PHYS|UNIQ)|DRIVER' "$h/uevent" | tr '\n' ' ' && echo
            ls "$h"/hidraw 2>/dev/null | sed 's/^/   hidraw: /'
            for r in "$h"/hidraw/hidraw*; do [ -e "$r" ] && stat -c '   /dev/%n %U:%G %a' "/dev/$(basename "$r")" | sed 's|/dev/.*/|/dev/|'; done
        done
        true
    } 2>&1 | tee -a "$out"
    # Teardown first, look later.
    ./run.sh client-down >/dev/null 2>&1 || true
    ./run.sh down p >/dev/null 2>&1 || true
    sleep 2
    left=$(grep -l -E 'Wireless Controller|libvirtualhid|Sunshine \(' /sys/class/input/input*/name 2>/dev/null | wc -l)
    echo "after teardown: $left Sunshine-created input devices left; hyprctl: $(hyprctl devices -j | grep -c -i -E 'wireless-controller|libvirtualhid|sunshine|x-box|xbox|pro-controller|nintendo' || true) matching entries" | tee -a "$out"
done
