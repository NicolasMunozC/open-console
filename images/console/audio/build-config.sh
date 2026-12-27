#!/bin/sh
# Generate the session's root-owned pipewire-pulse.conf from the template and
# the exact process-binary list. The binary list is data: adding a source is
# one line in silenced-binaries, never a change to the rule shape.
set -eu

if [ "$#" -ne 3 ]; then
    echo "usage: build-config.sh <silenced-binaries> <template> <output>" >&2
    exit 2
fi
list=$1
template=$2
output=$3

tmp="${output}.tmp.$$"
trap 'rm -f -- "$tmp"' EXIT HUP INT TERM
mkdir -p -- "${output%/*}"

awk '
NR == FNR {
    line = $0
    sub(/#.*/, "", line)
    gsub(/^[ \t\r]+|[ \t\r]+$/, "", line)
    if (line == "") next
    if (line !~ /^[A-Za-z0-9._+-]+$/) {
        printf "invalid binary name in %s: %s\n", FILENAME, line > "/dev/stderr"
        exit 1
    }
    count++
    matches = matches sprintf("            { application.process.binary = \"%s\" }\n", line)
    next
}
$0 == "@OC_SILENCED_MATCHES@" {
    if (matches == "") {
        print "silenced-binaries list is empty" > "/dev/stderr"
        exit 1
    }
    printf "%s", matches
    found = 1
    next
}
{ print }
END {
    if (count == 0 || found != 1) exit 1
}
' "$list" "$template" > "$tmp"

mv -f -- "$tmp" "$output"
trap - EXIT HUP INT TERM
chmod 0444 -- "$output"
