#!/bin/bash
# Spike phase-1 T3: the profile's session, standing in for Steam plus the game.
# Runs as the player (uid 1000, no caps, no_new_privs) inside the profile view.
# It records what it sees, reads the installed game (what a launch does), then
# tries the writes a game or Steam would make and records the exact errno of
# each. The report is $HOME/.oc-game/report.txt (host: profiles/<name>/home/).
#
#   OC_ACTION=launch  act as the game: read it, then write in/next to it
#   OC_ACTION=update  act as Steam applying an update: download chunk, then
#                     overwrite the game file and bump the appmanifest
set -u
out=$HOME/.oc-game
mkdir -p "$out"
report=$out/report.txt
: > "$report"
say() { echo "$*" >> "$report"; }
LIB=/library/steamapps
GAME=$LIB/common/FakeGame/game.bin

say "profile=$OC_PROFILE mode=$OC_LIB_MODE action=$OC_ACTION started=$(date -u +%T) pid=$$"
say "id: $(id)"
say "mnt ns: $(readlink /proc/self/ns/mnt) pid ns: $(readlink /proc/self/ns/pid)"
say "ls $LIB: $(ls -A "$LIB" | tr '\n' ' ')"
say "--- library mounts (profile view)"
for t in /library/steamapps /library/steamapps/common; do
    findmnt -n -o TARGET,SOURCE,FSTYPE,OPTIONS "$t" >> "$report" 2>&1
done
say "--- mountinfo lines for the library"
awk '$5 ~ "^/library" {print}' /proc/self/mountinfo >> "$report"
say "--- appmanifest_100.acf (as read)"
cat "$LIB/appmanifest_100.acf" >> "$report" 2>&1

# A launch means: the game files are there and readable.
say "--- read the installed game (a launch)"
if [ -r "$GAME" ]; then
    say "game.bin: size=$(stat -c %s "$GAME") sha256=$(sha256sum "$GAME" | cut -d' ' -f1)"
else
    say "game.bin: NOT READABLE"
fi

say "--- write tests (uid $(id -u); what the game/Steam would do)"
python3 - "$LIB" "$OC_ACTION" "$OC_PROFILE" >> "$report" 2>&1 <<'PY'
import errno, os, sys

lib, action, profile = sys.argv[1], sys.argv[2], os.environ.get("OC_PROFILE", "?")
BUILD2 = b"FAKE-GAME-BUILD-2\n"
SIZE = 1048576


def attempt(label, fn):
    try:
        fn()
        print(f"{label} -> OK")
    except OSError as e:
        code = errno.errorcode.get(e.errno, str(e.errno))
        print(f"{label} -> {code} ({e.strerror})")


def modify_game():  # a game writing into its own install file -> copy-up
    with open(os.path.join(lib, "common/FakeGame/game.bin"), "r+b") as f:
        f.write(b"LAUNCHED-BY-" + profile.encode()[:8])


def create_in_common():  # a game saving next to itself
    with open(os.path.join(lib, "common/FakeGame/console.log"), "w") as f:
        f.write("written by the game\n")


def mkdir_in_common():  # a name of its own per library mode, so an existing
    os.mkdir(os.path.join(lib, "common/FakeGame/savedgames-" + os.environ.get("OC_LIB_MODE", "?")))


def delete_in_common():  # Steam removing an obsolete file of the install
    os.unlink(os.path.join(lib, "common/FakeGame/obsolete.txt"))


def write_downloading():  # Steam downloads an update into downloading/<appid>
    d = os.path.join(lib, "downloading/100")
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "chunk"), "wb") as f:
        f.write(b"downloaded chunk\n" * 64)


def write_compatdata():  # Proton prefix: per profile, expected to grow
    d = os.path.join(lib, "compatdata/100/pfx/drive_c/users/steamuser/Saved Games/fake")
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "save.dat"), "w") as f:
        f.write("proton prefix save\n")


def write_shadercache():
    d = os.path.join(lib, "shadercache/100")
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "pipe_cache.db"), "wb") as f:
        f.write(b"cache\n" * 64)


def write_appmanifest():  # Steam metadata next to the games
    p = os.path.join(lib, "appmanifest_100.acf")
    with open(p) as f:
        data = f.read()
    with open(p, "w") as f:
        f.write(data.replace('"buildid"\t"1"', '"buildid"\t"2"'))


def apply_update():  # the step that must only ever happen in the owner profile
    p = os.path.join(lib, "common/FakeGame/game.bin")
    with open(p, "r+b") as f:
        f.seek(0)
        f.write((BUILD2 * (SIZE // len(BUILD2) + 1))[:SIZE])


if action == "update":
    # What Steam does when it applies an update: download, then move the new
    # files into common/ and update the appmanifest.
    attempt("downloading/100/chunk create  (Steam downloads an update)", write_downloading)
    attempt("appmanifest_100.acf buildid 1->2 (Steam metadata)", write_appmanifest)
    attempt("APPLY UPDATE: common/FakeGame/game.bin <- build 2", apply_update)
else:
    # What a game launched from the shared library does.
    attempt("common/FakeGame/game.bin modify  (game writes its install file)", modify_game)
    attempt("common/FakeGame/console.log create (game saves next to itself)", create_in_common)
    attempt("common/FakeGame/savedgames-<mode>/ mkdir", mkdir_in_common)
    attempt("common/FakeGame/obsolete.txt delete", delete_in_common)
    attempt("compatdata/100/pfx/.../save.dat create (Proton prefix)", write_compatdata)
    attempt("shadercache/100/pipe_cache.db create (shader cache)", write_shadercache)
    attempt("appmanifest_100.acf buildid 1->2 (Steam metadata)", write_appmanifest)
PY

say "--- game.bin after the writes"
if [ -r "$GAME" ]; then
    say "game.bin: size=$(stat -c %s "$GAME") sha256=$(sha256sum "$GAME" | cut -d' ' -f1)"
fi
say "report done $(date -u +%T)"

# Keep the profile alive so the caller can inspect the live view; `oc-profile
# stop` kills the namespace.
while true; do sleep 5; done
