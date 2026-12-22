#!/bin/bash
# List the Steam tool directories under steamapps/common that a profile's
# read-only Play view must keep writable (pressure-vessel locks .ref and copies
# its mutable runtime, Proton locks dist.lock).
#
# Usage: tool-dirs.sh <shared-library-root> [<extra-upper-root>]
# Prints installdir names NUL-separated (safe for any file name), sorted and
# unique.
#
# Rule: read every appmanifest_*.acf (shared library, then the owner's upper),
# take its "installdir", and accept it when the appmanifest "name" is a Steam
# tool family ("Steam Linux Runtime ...", "Proton ...", or the exact
# Steamworks Common Redistributables appid 228980). For the Proton/Runtime
# families the directory must also contain toolmanifest.vdf, so a game whose
# name merely starts with "Proton" is not made writable. No directory-name
# glob is used: a future Proton or Steam Linux Runtime with a matching
# appmanifest is covered without editing this list; a tool with a new name
# (or a game named like a tool AND carrying toolmanifest.vdf) is the limit.
set -eu
shared=${1:?shared library root}
owner=${2:-}
for f in "$shared"/appmanifest_*.acf ${owner:+"$owner"/appmanifest_*.acf}; do
    [ -f "$f" ] || continue
    awk -F'"' '
        $2 == "appid" { appid = $4 }
        $2 == "name" { name = $4 }
        $2 == "installdir" { installdir = $4 }
        END {
            if (installdir == "") exit
            tool = 0
            if (name ~ /^Steam Linux Runtime( [0-9]|$)/) tool = 1
            if (name ~ /^Proton( [0-9]| Experimental$| - Experimental$)/) tool = 1
            if (appid == "228980" && name == "Steamworks Common Redistributables") tool = 1
            if (tool) printf "%s%c", installdir, 0
        }
    ' "$f"
done | sort -z -u | while IFS= read -r -d '' dir; do
    case "$dir" in ''|.|..|*/*) continue ;; esac
    if [ "$dir" = "Steamworks Shared" ]; then
        printf '%s\0' "$dir"
        continue
    fi
    for root in "$shared" ${owner:+"$owner"}; do
        if [ -f "$root/common/$dir/toolmanifest.vdf" ]; then
            printf '%s\0' "$dir"
            break
        fi
    done
done
