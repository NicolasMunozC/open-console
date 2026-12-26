#!/bin/bash
# List the Steam tool directories under steamapps/common that a profile's
# read-only Play view must keep writable (pressure-vessel locks .ref and copies
# its mutable runtime, Proton locks dist.lock). The rule lives in tool-state.sh
# (shared with the W4 tool manifest/files coherence cleanup).
#
# Usage: tool-dirs.sh <shared-library-root> [<extra-upper-root>]
# Prints installdir names NUL-separated (safe for any file name), sorted and
# unique.
set -eu
SELF=$(readlink -f -- "${BASH_SOURCE[0]}" 2>/dev/null || printf '%s' "${BASH_SOURCE[0]}")
exec "$(dirname -- "$SELF")/tool-state.sh" dirs "$@"
