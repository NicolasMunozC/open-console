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
# Steam writes its own logs under Steam/logs; keep stdout in the profile log.
# shellcheck disable=SC2086
exec steam ${STEAM_ARGS:--gamepadui}
