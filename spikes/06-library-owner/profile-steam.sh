#!/bin/bash
# Spike phase-1 T3: real Steam inside the profile view (human step, needs
# Nicolas at the PC). Same mount layout as the stand-in: HOME is the profile's,
# /library/steamapps is the profile's library view. Steam's library folder is
# seeded to /library once, as in the phase-0 spike, and Steam owns the file
# afterwards.
set -u
STEAMDIR=$HOME/.local/share/Steam
mkdir -p "$STEAMDIR/steamapps" "$STEAMDIR/config" "$HOME/.local/state/open-console"
if [ ! -f "$STEAMDIR/steamapps/libraryfolders.vdf" ]; then
    cat > "$STEAMDIR/steamapps/libraryfolders.vdf" <<'EOF'
"libraryfolders"
{
	"0"
	{
		"path"		"/home/player/.local/share/Steam"
		"label"		""
		"contentid"	"0"
		"totalsize"	"0"
		"apps"
		{
		}
	}
	"1"
	{
		"path"		"/library"
		"label"		"shared-overlay"
		"contentid"	"0"
		"totalsize"	"0"
		"apps"
		{
		}
	}
}
EOF
    cp "$STEAMDIR/steamapps/libraryfolders.vdf" "$STEAMDIR/config/libraryfolders.vdf"
    echo "profile-steam: seeded libraryfolders.vdf with /library"
fi
echo "profile-steam: starting steam -gamepadui ($OC_LIB_MODE library, DISPLAY=$DISPLAY)"
# In non-owner mode the tool dirs are writable overlays so pressure-vessel can
# lock .ref; send its ~620 MB mutable runtime copy to the profile HOME instead
# of copying it up into lib-upper/common. The product runner must set the same
# variable when it invokes a game directly.
if [ "$OC_LIB_MODE" = nonowner ]; then
    PRESSURE_VESSEL_VARIABLE_DIR=$HOME/.local/share/open-console/pressure-vessel
    mkdir -p "$PRESSURE_VESSEL_VARIABLE_DIR"
    export PRESSURE_VESSEL_VARIABLE_DIR
fi
# Private session bus per profile (replaces the slot session bus inherited in
# phase 0, which a profile namespace never sees; profiles must not share one).
# dbus-run-session sets DBUS_SESSION_BUS_ADDRESS for Steam and its runtime.
# Steam writes its own logs under Steam/logs; keep stdout in the profile log.
# shellcheck disable=SC2086
exec dbus-run-session -- steam ${STEAM_ARGS:--gamepadui}
