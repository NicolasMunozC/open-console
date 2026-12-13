#!/usr/bin/env bash
# Stand-in for a profile's processes (Steam later). Runs as the player
# (uid 1000, no caps, no_new_privs) inside the profile view. It records what
# it can see, then keeps three clients of the slot session alive:
#   - oc-xkeylog: an X11 window on the slot's Xwayland (DISPLAY=:0)
#   - pw-cat: a silent playback stream into the slot's private PipeWire
#   - a gamepad watcher: opens every /dev/input/event* and /dev/hidraw* node
#     it sees, once per second (catches hot-plugged broker binds)
set -u
out=$HOME/.oc-profile
mkdir -p "$out"
{
    echo "profile=$OC_PROFILE mech=$OC_MECH started=$(date -u +%T) pid=$$"
    echo "id: $(id)"
    grep -E '^(Uid|Gid|Groups|CapInh|CapPrm|CapEff|CapBnd|CapAmb|NoNewPrivs)' /proc/self/status
    echo "mnt ns: $(readlink /proc/self/ns/mnt) pid ns: $(readlink /proc/self/ns/pid)"
    echo "HOME listing: $(ls -A "$HOME" | tr '\n' ' ')"
    for d in /run/oc-profiles /run/oc-library /run/oc-host-dev /var/lib/oc-slot /run/oc-ctl; do
        echo "ls $d: $(ls -A "$d" 2>&1 | tr '\n' ' ')"
    done
    echo "library: $(ls -A /library/steamapps 2>&1 | tr '\n' ' ')"
    echo "/tmp: $(ls -A /tmp | tr '\n' ' ')  /dev/shm: $(ls -A /dev/shm | tr '\n' ' ')"
    echo "sockets: $(ls "$XDG_RUNTIME_DIR" 2>&1 | tr '\n' ' ') x11: $(ls /tmp/.X11-unix 2>&1 | tr '\n' ' ')"
    echo "visible pids: $(ls /proc | grep -c '^[0-9]')  /proc/kcore: $(stat -c %F /proc/kcore)  /proc/sys: $(findmnt -n -o OPTIONS /proc/sys | cut -d, -f1)"
    echo "dev nodes: $(ls /dev/input /dev/hidraw* 2>&1 | tr '\n' ' ')"
    echo "--- mountinfo"
    cat /proc/self/mountinfo
} > "$out/view.txt" 2>&1

echo "written by profile $OC_PROFILE at $(date -u +%T)" >> "$HOME/profile-$OC_PROFILE.txt"
echo "$OC_PROFILE" > "/tmp/left-by-$OC_PROFILE"; echo "$OC_PROFILE" > "/dev/shm/left-by-$OC_PROFILE"
echo "library write by $OC_PROFILE" > "/library/steamapps/written-by-$OC_PROFILE.txt" 2>>"$out/view.txt"

oc-xkeylog >"$out/xkeylog.log" 2>&1 &

python3 - "$out/silence.wav" <<'EOF'
import sys, wave
w = wave.open(sys.argv[1], "wb"); w.setnchannels(2); w.setsampwidth(2); w.setframerate(48000)
w.writeframes(b"\0" * 4 * 48000 * 5); w.close()
EOF
( while true; do pw-cat -p --volume 0 --media-role Game "$out/silence.wav" >>"$out/pw-cat.log" 2>&1 || sleep 1; done ) &

while true; do
    {
        echo "t=$(date -u +%T)"
        for n in /dev/input/event* /dev/hidraw*; do
            [ -e "$n" ] || continue
            if exec 3<"$n"; then echo "open $n ok"; exec 3<&-; else echo "open $n FAILED"; fi
        done
    } > "$out/pads.tmp" 2>&1
    mv "$out/pads.tmp" "$out/pads.txt"
    sleep 1
done
