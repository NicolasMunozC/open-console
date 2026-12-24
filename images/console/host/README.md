# Host setup for console input isolation

This one-time setup keeps each console's Sunshine virtual input devices off
the desktop and away from other consoles. It has to be run by the human once
with root; the agents never install anything on the host.

It creates one system group per fixed console slot (consoles 1..8) and installs
one udev rule file. The rule file is additive: it does **not** replace or
remove the already installed spike rule
`/etc/udev/rules.d/72-open-console-slot-input.rules`, and both coexist. The
rule file name **must sort before the spike's rule**: keep
`72-open-console-console-input.rules` (do not rename it to a later `9x` name),
otherwise the spike rule's catch-all can take these devices first. It repeats
the spike tag assignments so neither rule's catch-all can steal the other's
devices.

## Prerequisites

Rootless Podman's `keep-id` maps container gid 2011..2018 (console 1..8) to
host gids 102010..102017 with the usual `/etc/subgid` entry:

```sh
grep "^$USER:" /etc/subgid    # expect: <user>:100000:65536
getent group oc-slot-a        # spike groups may already occupy 102000..102003
```

The mapping is `host gid = 100000 + (container gid - 1)`, so console `n`
(container gid `2010 + n`) maps to host gid `102009 + n`. 102010..102017 are
free even when the spike groups 102000..102003 are installed. If your
`/etc/subgid` offset differs, adjust the gids below accordingly.

## Commands (run once from the repository root)

```sh
sudo groupadd -r -g 102010 oc-console-1
sudo groupadd -r -g 102011 oc-console-2
sudo groupadd -r -g 102012 oc-console-3
sudo groupadd -r -g 102013 oc-console-4
sudo groupadd -r -g 102014 oc-console-5
sudo groupadd -r -g 102015 oc-console-6
sudo groupadd -r -g 102016 oc-console-7
sudo groupadd -r -g 102017 oc-console-8

sudo install -m 644 images/console/host/72-open-console-console-input.rules /etc/udev/rules.d/
sudo udevadm control --reload
```

Check the result:

```sh
getent group oc-console-1 oc-console-2 oc-console-3 oc-console-4 \
    oc-console-5 oc-console-6 oc-console-7 oc-console-8
cmp images/console/host/72-open-console-console-input.rules \
    /etc/udev/rules.d/72-open-console-console-input.rules
test -f /etc/udev/rules.d/72-open-console-slot-input.rules && echo "spike rule kept"
for ev in /dev/input/event*; do
    udevadm info --query=property --name="$ev" \
        | grep -E '^(DEVNAME|ID_SEAT|ID_INPUT|LIBINPUT_IGNORE_DEVICE|OC_SLOT)='
    stat -c '%U:%G %a %n' "$ev"
done
```

The rule gives each console's devices `root:oc-console-<n> 0660`,
`LIBINPUT_IGNORE_DEVICE=1`, `ID_SEAT=seat_opencon`, removes `uaccess`, and
keeps a root-only catch-all for any unknown or malformed `@oc-*` tag.
The rule's `hidraw` lines and the assignments they make are still installed
unchanged, but the console broker no longer binds `hidraw` nodes into any
container (L86): only the tagged `event` nodes are exposed, so the `hidraw`
entries in this file and the group assignment on host hidraw nodes are unused
by Open Console. Keep the file and groups as installed; the event-node entries
and groups are still required.

Optional undo (also keeps the spike rule file untouched):

```sh
sudo rm /etc/udev/rules.d/72-open-console-console-input.rules
sudo udevadm control --reload
sudo groupdel oc-console-1
sudo groupdel oc-console-2
sudo groupdel oc-console-3
sudo groupdel oc-console-4
sudo groupdel oc-console-5
sudo groupdel oc-console-6
sudo groupdel oc-console-7
sudo groupdel oc-console-8
```
