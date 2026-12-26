#!/bin/bash
# Steam tool overlay state (W4): a tool's manifest and its files always come
# from the same side.
#
# Steam tools with a writable overlay are exactly the directories selected by
# tool-dirs.sh's rule (Proton, Steam Linux Runtime, Steamworks Shared). A
# profile keeps a tool's writable copy in lib-upper/common/<tool> together with
# the profile's own appmanifest_<appid>.acf only while both hold:
#   - the PC's installed tool version (buildid, InstalledDepots manifests and
#     installdir; never timestamps, StateFlags or TargetBuildID) is the version
#     recorded when the overlay was first used, and
#   - the profile's manifest says it is fully installed with no update half
#     done (StateFlags exactly the fully-installed bit, TargetBuildID absent,
#     zero or equal to buildid).
# Otherwise both sides are dropped for that tool: its lib-upper/common/<tool>
# content, its profile manifest, its overlay work dir and downloading/<appid>
# leftovers. Only re-downloadable tool files are moved aside; game files,
# compatdata, shadercache and saves are never touched. Anything not covered by
# a trusted record or the PC's current tool list is never deleted, except
# orphan entries the image itself identifies as a Steam tool directory copy.
#
# Pick speed: every PC manifest is parsed once per script step in one awk
# process (X2), and dropped entries are renamed into <profile>/.tool-trash/
# <bundle> (same filesystem) after first unlinking the record, then purged in
# the background; leftovers are freed before a new bundle when the filesystem
# is full (X4). The PC library is read only.
set -u
PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export PATH
export LC_ALL=C

die() { printf '[oc-profile] %s\n' "$*" >&2; exit "${2:-4}"; }

path_has_symlink() {
    [ -L "$1" ] && return 0
    local cur="" rest=${1#/} part
    case "$1" in /*) ;; *) return 0 ;; esac
    while [ -n "$rest" ]; do
        part=${rest%%/*}
        if [ "$part" = "$rest" ]; then rest=""; else rest=${rest#*/}; fi
        cur="$cur/$part"
        [ -L "$cur" ] && return 0
    done
    return 1
}

check_no_symlink_path() { # path
    case "$1" in /run/oc-profiles/*) ;; *) die "internal path outside profile store: $1" 4 ;; esac
    if path_has_symlink "$1"; then
        die "refusing symlink component in profile layer: $1" 4
    fi
}

safe_dir_name() {
    case "$1" in ''|.|..|*/*|*\\*|*[[:cntrl:]]*) return 1 ;; esac
    return 0
}

# Parse appmanifests into M_* globals. The awk tokenizer follows quoted and
# unquoted VDF strings, braces and nested InstalledDepots blocks. One awk
# process parses a whole batch of files (one @F-prefixed block each); a
# single-file parse stays available as the bounded fallback.
IFS= read -r -d '' MANIFEST_AWK <<'AWK' || true
function pair(k, v) {
    if (in_depots && depth == depots_depth + 1) {
        if (k == "manifest" && current_depot != "") dep[current_depot] = v
    } else if (depth == 1 && !in_depots) {
        if (k == "appid") appid = v
        else if (k == "name") name = v
        else if (k == "installdir") installdir = v
        else if (k == "buildid") buildid = v
        else if (k == "StateFlags") flags = v
        else if (k == "TargetBuildID") target = v
    }
}
function reset_file() {
    depth = 0; in_depots = 0; depots_depth = 0
    current_depot = ""; pending = ""; have_pending = 0
    appid = ""; name = ""; installdir = ""; buildid = ""; flags = ""; target = ""
    delete dep
}
BEGINFILE { reset_file() }
{
    line = $0
    sub(/^[ \t\r]+/, "", line)
    if (line ~ /^\/\//) next
    n = length(line); i = 1; nt = 0
    delete tok; delete typ
    while (i <= n) {
        c = substr(line, i, 1)
        if (c == " " || c == "\t" || c == "\r") { i++; continue }
        if (c == "{") { tok[nt] = "{"; typ[nt] = "b"; nt++; i++; continue }
        if (c == "}") { tok[nt] = "}"; typ[nt] = "b"; nt++; i++; continue }
        if (c == "\"") {
            j = i + 1; s = ""
            while (j <= n) {
                c2 = substr(line, j, 1)
                if (c2 == "\\" && j < n) { s = s substr(line, j + 1, 1); j += 2; continue }
                if (c2 == "\"") { j++; break }
                s = s c2; j++
            }
            tok[nt] = s; typ[nt] = "s"; nt++; i = j; continue
        }
        j = i; s = ""
        while (j <= n) {
            c2 = substr(line, j, 1)
            if (c2 == " " || c2 == "\t" || c2 == "\r" || c2 == "{" || c2 == "}" || c2 == "\"") break
            s = s c2; j++
        }
        if (j == i) { i++; continue }
        tok[nt] = s; typ[nt] = "s"; nt++; i = j
    }
    for (t = 0; t < nt; t++) {
        if (typ[t] == "s") {
            if (have_pending) { pair(pending, tok[t]); have_pending = 0; pending = "" }
            else { pending = tok[t]; have_pending = 1 }
        } else if (tok[t] == "{") {
            opening_depots = 0
            if (have_pending) {
                if (pending == "InstalledDepots" && !in_depots) opening_depots = 1
                else if (in_depots && depth == depots_depth && pending != "") current_depot = pending
                have_pending = 0; pending = ""
            }
            depth++
            if (opening_depots) { in_depots = 1; depots_depth = depth; opening_depots = 0 }
        } else {
            if (in_depots && depth == depots_depth + 1) current_depot = ""
            else if (in_depots && depth == depots_depth) { in_depots = 0; current_depot = "" }
            if (depth > 0) depth--
            have_pending = 0; pending = ""
        }
    }
}
ENDFILE {
    print "@F"
    print "appid=" appid
    print "name=" name
    print "installdir=" installdir
    print "buildid=" buildid
    print "flags=" flags
    print "target=" target
    nd = asorti(dep, sorted)
    for (k = 1; k <= nd; k++) print "depot=" sorted[k] " " dep[sorted[k]]
}
AWK

split_manifest_records() { # out want; sets RECS
    local out=$1 want=$2 line cur="" have=0
    local -a recs=()
    RECS=()
    while IFS= read -r line; do
        if [ "$line" = "@F" ]; then
            if [ "$have" = 1 ]; then recs+=("$cur"); fi
            cur=""; have=1
        elif [ "$have" = 1 ]; then
            cur+="$line"$'\n'
        else
            return 1
        fi
    done <<< "$out"
    if [ "$have" = 1 ]; then recs+=("$cur"); fi
    [ "${#recs[@]}" = "$want" ] || return 1
    RECS=("${recs[@]}")
    return 0
}

parse_manifest_record() { # block; fills and validates M_*
    local block=$1 line rest depid depman
    local -a deps=()
    M_VALID=0
    M_APPID=""; M_NAME=""; M_INSTALLDIR=""; M_BUILDID=""; M_FLAGS=""; M_TARGET=""
    M_DEPOT_LINES=()
    while IFS= read -r line; do
        case "$line" in
            appid=*) M_APPID=${line#appid=} ;;
            name=*) M_NAME=${line#name=} ;;
            installdir=*) M_INSTALLDIR=${line#installdir=} ;;
            buildid=*) M_BUILDID=${line#buildid=} ;;
            flags=*) M_FLAGS=${line#flags=} ;;
            target=*) M_TARGET=${line#target=} ;;
            depot=*)
                rest=${line#depot=}
                depid=${rest%% *}
                depman=${rest#* }
                [ "$depid" != "$rest" ] || return 1
                [[ "$depid" =~ ^[0-9]{1,20}$ && "$depman" =~ ^[0-9]{1,30}$ ]] || return 1
                deps+=("$depid $depman")
                ;;
        esac
    done <<< "$block"
    [[ "$M_APPID" =~ ^[0-9]{1,20}$ ]] || return 1
    [[ "$M_BUILDID" =~ ^[0-9]{1,20}$ ]] || return 1
    [[ "$M_FLAGS" =~ ^[0-9]{1,10}$ ]] || return 1
    if [ -n "$M_TARGET" ] && ! [[ "$M_TARGET" =~ ^[0-9]{1,20}$ ]]; then return 1; fi
    safe_dir_name "$M_INSTALLDIR" || return 1
    if [ "${#deps[@]}" -gt 0 ]; then M_DEPOT_LINES=("${deps[@]}"); fi
    M_VALID=1
    return 0
}

parse_manifest() { # manifest path (one process; bounded fallback)
    local file=$1 out
    M_VALID=0
    [ -f "$file" ] && [ ! -L "$file" ] || return 1
    out=$(timeout 2 awk "$MANIFEST_AWK" "$file" 2>/dev/null) || return 1
    split_manifest_records "$out" 1 || return 1
    parse_manifest_record "${RECS[0]}" || return 1
    return 0
}

parse_manifests_batch() { # files...; sets BATCH_RECORDS (one awk process)
    local -a files=("$@")
    BATCH_RECORDS=()
    [ "${#files[@]}" -gt 0 ] || return 0
    local out rc=0
    out=$(timeout 30 awk "$MANIFEST_AWK" "${files[@]}" 2>/dev/null) || rc=$?
    [ "$rc" = 0 ] || return 1
    split_manifest_records "$out" "${#files[@]}" || return 1
    BATCH_RECORDS=("${RECS[@]}")
    return 0
}

build_canonical() { # uses M_*; sets CANONICAL
    local line
    CANONICAL=$(printf 'version 1\nappid %s\ninstalldir %s\nbuildid %s' \
        "$M_APPID" "$M_INSTALLDIR" "$M_BUILDID")
    local i
    for ((i = 0; i < ${#M_DEPOT_LINES[@]}; i++)); do
        line=${M_DEPOT_LINES[$i]}
        CANONICAL+=$'\n'"depot $line"
    done
}

manifest_family_of() { # name appid; sets FAMILY
    local name=$1 appid=$2
    if [[ "$name" =~ ^Proton( [0-9]| Experimental$| - Experimental$) ]]; then
        FAMILY=proton
    elif [[ "$name" =~ ^Steam\ Linux\ Runtime( [0-9]|$) ]]; then
        FAMILY=runtime
    elif [ "$appid" = "228980" ] && [ "$name" = "Steamworks Common Redistributables" ]; then
        FAMILY=steamworks
    else
        FAMILY=none
        return 1
    fi
    return 0
}

manifest_family() {
    manifest_family_of "$M_NAME" "$M_APPID"
}

# The image's own rule for a Steam tool directory name (tool-dirs.sh's rule,
# also used to collect orphan tool copies whose record or PC manifest is gone,
# X5). Game directories never match it (for example "Proton Game").
tool_dir_name_matches() { # installdir name
    local d=$1
    [[ "$d" =~ ^Proton(\ [0-9]|\ -\ Experimental$|\ Experimental$) ]] && return 0
    [[ "$d" =~ ^Steam\ Linux\ Runtime(\ [0-9]|$) ]] && return 0
    [[ "$d" =~ ^SteamLinuxRuntime(_[A-Za-z0-9._-]+)?$ ]] && return 0
    [ "$d" = "Steamworks Shared" ] && return 0
    return 1
}

manifest_tool_allowed() { # shared owner
    local shared=$1 owner=${2:-}
    manifest_family || return 1
    if [ "$FAMILY" = "steamworks" ] && [ "$M_INSTALLDIR" = "Steamworks Shared" ]; then
        return 0
    fi
    [ -f "$shared/common/$M_INSTALLDIR/toolmanifest.vdf" ] && return 0
    if [ -n "$owner" ] && [ -f "$owner/common/$M_INSTALLDIR/toolmanifest.vdf" ]; then
        return 0
    fi
    return 1
}

# PC tools selected by tool-dirs.sh's rule.
PC_APPID=(); PC_DIR=(); PC_BUILDID=(); PC_FLAGS=(); PC_CANON=(); PC_MANIFEST=()
load_pc_tools() { # shared [owner]
    local shared=$1 owner=${2:-}
    local -A seen_dir=()
    PC_APPID=(); PC_DIR=(); PC_BUILDID=(); PC_FLAGS=(); PC_CANON=(); PC_MANIFEST=()
    [ -d "$shared" ] || return 0
    local f
    local -a files=()
    while IFS= read -r -d '' f; do
        [ -f "$f" ] && [ ! -L "$f" ] || continue
        files+=("$f")
    done < <(find "$shared" -maxdepth 1 -type f -name 'appmanifest_*.acf' -print0 2>/dev/null | LC_ALL=C sort -z)
    local n=${#files[@]} batch_ok=0 i
    if [ "$n" -gt 0 ] && parse_manifests_batch "${files[@]}"; then batch_ok=1; fi
    for ((i = 0; i < n; i++)); do
        if [ "$batch_ok" = 1 ]; then
            parse_manifest_record "${BATCH_RECORDS[$i]}" || continue
        else
            parse_manifest "${files[$i]}" || continue
        fi
        manifest_tool_allowed "$shared" "$owner" || continue
        [ -n "${seen_dir[${M_INSTALLDIR}]:-}" ] && continue
        seen_dir[${M_INSTALLDIR}]=1
        build_canonical
        PC_APPID+=("$M_APPID")
        PC_DIR+=("$M_INSTALLDIR")
        PC_BUILDID+=("$M_BUILDID")
        PC_FLAGS+=("$M_FLAGS")
        PC_CANON+=("$CANONICAL")
        PC_MANIFEST+=("${files[$i]}")
    done
    return 0
}

pc_index_by_appid() { # appid; echoes index or empty
    local appid=$1 i
    for ((i = 0; i < ${#PC_APPID[@]}; i++)); do
        if [ "${PC_APPID[$i]}" = "$appid" ]; then printf '%s\n' "$i"; return 0; fi
    done
    return 1
}

pc_index_by_dir() { # dir
    local dir=$1 i
    for ((i = 0; i < ${#PC_DIR[@]}; i++)); do
        if [ "${PC_DIR[$i]}" = "$dir" ]; then printf '%s\n' "$i"; return 0; fi
    done
    return 1
}

manifest_flags_clean() { # flags allow-pending-update-required(0/1)
    local flags=$1 allow_pending=$2 n
    [[ "$flags" =~ ^[0-9]{1,10}$ ]] || return 1
    n=$((10#$flags))
    [ $((n & 4)) -ne 0 ] || return 1
    if [ "$allow_pending" = 1 ]; then
        [ $((n & ~6)) -eq 0 ] || return 1
    else
        [ $((n & ~4)) -eq 0 ] || return 1
    fi
    return 0
}

declare -A PM_OK=()
declare -A PM_APPID=()
declare -A PM_NAME=()
declare -A PM_DIR=()
declare -A PM_FLAGS=()
declare -A PM_BUILD=()
declare -A PM_TARGET=()
load_profile_manifests() { # ul; one batch parse of the profile's own manifests
    local ul=$1 f
    PM_OK=(); PM_APPID=(); PM_NAME=(); PM_DIR=(); PM_FLAGS=(); PM_BUILD=(); PM_TARGET=()
    [ -d "$ul" ] || return 0
    local -a files=()
    while IFS= read -r -d '' f; do
        [ -f "$f" ] && [ ! -L "$f" ] || continue
        files+=("$f")
    done < <(find "$ul" -mindepth 1 -maxdepth 1 -type f -name 'appmanifest_*.acf' -print0 2>/dev/null | LC_ALL=C sort -z)
    local n=${#files[@]} batch_ok=0 i
    if [ "$n" -gt 0 ] && parse_manifests_batch "${files[@]}"; then batch_ok=1; fi
    for ((i = 0; i < n; i++)); do
        if [ "$batch_ok" = 1 ]; then
            parse_manifest_record "${BATCH_RECORDS[$i]}" || continue
        else
            parse_manifest "${files[$i]}" || continue
        fi
        PM_OK[${files[$i]}]=1
        PM_APPID[${files[$i]}]=$M_APPID
        PM_NAME[${files[$i]}]=$M_NAME
        PM_DIR[${files[$i]}]=$M_INSTALLDIR
        PM_FLAGS[${files[$i]}]=$M_FLAGS
        PM_BUILD[${files[$i]}]=$M_BUILDID
        PM_TARGET[${files[$i]}]=$M_TARGET
    done
    return 0
}

profile_manifest_valid() { # P appid dir (uses the parsed profile manifests)
    local P=$1 appid=$2 dir=$3 mf
    mf="$P/lib-upper/appmanifest_$appid.acf"
    [ -f "$mf" ] && [ ! -L "$mf" ] || return 1
    [ -n "${PM_OK[$mf]:-}" ] || return 1
    [ "${PM_APPID[$mf]:-}" = "$appid" ] || return 1
    [ "${PM_DIR[$mf]:-}" = "$dir" ] || return 1
    manifest_flags_clean "${PM_FLAGS[$mf]:-}" 0 || return 1
    case "${PM_TARGET[$mf]:-}" in
        ""|0) ;;
        *) [ "${PM_TARGET[$mf]:-}" = "${PM_BUILD[$mf]:-}" ] || return 1 ;;
    esac
    return 0
}

effective_manifest_ok() { # P appid dir pcflags
    local P=$1 appid=$2 dir=$3 pcflags=$4 mf
    mf="$P/lib-upper/appmanifest_$appid.acf"
    if [ -e "$mf" ] || [ -L "$mf" ] || [ -c "$mf" ]; then
        profile_manifest_valid "$P" "$appid" "$dir"
    else
        manifest_flags_clean "$pcflags" 1
    fi
}

read_record_info() { # rec file; sets REC_APPID REC_DIR
    local rec=$1 line val size
    REC_APPID=""; REC_DIR=""
    [ -f "$rec" ] && [ ! -L "$rec" ] || return 1
    size=$(stat -c %s -- "$rec" 2>/dev/null) || return 1
    case "$size" in ''|*[!0-9]*) return 1 ;; esac
    [ "$size" -le 1048576 ] || return 1
    while IFS= read -r line || [ -n "$line" ]; do
        case "$line" in
            "appid "*)
                val=${line#appid }
                if [[ "$val" =~ ^[0-9]{1,20}$ ]]; then REC_APPID=$val; fi
                ;;
            "installdir "*)
                val=${line#installdir }
                if safe_dir_name "$val"; then REC_DIR=$val; fi
                ;;
        esac
    done < "$rec"
    [ -n "$REC_DIR" ] || return 1
    return 0
}

STATE_ROOT=""
TRASH_ROOT=""
TRASH_BUNDLE=""
TRASH_COUNT=0

ensure_state_root() { # P
    STATE_ROOT="$1/.tool-state"
    check_no_symlink_path "$STATE_ROOT"
    if [ -L "$STATE_ROOT" ] || { [ -e "$STATE_ROOT" ] && [ ! -d "$STATE_ROOT" ]; }; then
        die "refusing non-directory or symlink tool state path: $STATE_ROOT" 4
    fi
    if [ ! -d "$STATE_ROOT" ]; then
        mkdir -m 0700 "$STATE_ROOT" || die "cannot create tool state directory $STATE_ROOT" 4
        chmod 0700 "$STATE_ROOT" || die "cannot chmod tool state directory $STATE_ROOT" 4
    fi
    chown 1000:1000 "$STATE_ROOT" 2>/dev/null || true
}

ensure_trash_root() { # P
    TRASH_ROOT="$1/.tool-trash"
    check_no_symlink_path "$TRASH_ROOT"
    if [ -L "$TRASH_ROOT" ] || { [ -e "$TRASH_ROOT" ] && [ ! -d "$TRASH_ROOT" ]; }; then
        die "refusing non-directory or symlink trash path: $TRASH_ROOT" 4
    fi
    if [ ! -d "$TRASH_ROOT" ]; then
        mkdir -m 0700 "$TRASH_ROOT" || die "cannot create tool trash directory $TRASH_ROOT" 4
        chmod 0700 "$TRASH_ROOT" || die "cannot chmod tool trash directory $TRASH_ROOT" 4
    fi
    chown 1000:1000 "$TRASH_ROOT" 2>/dev/null || true
}

trash_has_entries() { # trash dir; true when any entry exists
    local dir=$1 e
    for e in "$dir"/* "$dir"/.[!.]* "$dir"/..?*; do
        [ -e "$e" ] || [ -L "$e" ] || [ -c "$e" ] || continue
        return 0
    done
    return 1
}

# Delete leftover trash bundles in this process, safely: only entries inside
# the trash directory, never following symlinks. The lock is the directory
# itself (flock works on a read-only directory fd), so a full filesystem with
# no free inode can still be cleaned. `skip` protects the bundle this pick is
# still filling. Returns non-zero when the lock could not be taken in `wait`
# seconds.
purge_trash_entries() { # P wait skip
    local P=$1 wait=${2:-0} skip=${3:-}
    check_no_symlink_path "$P"
    local trash="$P/.tool-trash"
    [ -d "$trash" ] && [ ! -L "$trash" ] || return 0
    exec 8<"$trash" || return 0
    if ! flock -w "$wait" 8; then exec 8<&-; return 1; fi
    local e base
    while IFS= read -r -d '' e; do
        [ -n "$skip" ] && [ "$e" = "$skip" ] && continue
        base=${e##*/}
        [ -n "$base" ] && [ "$base" != "." ] && [ "$base" != ".." ] || continue
        rm -rf -- "$e" 2>/dev/null || true
    done < <(find "$trash" -mindepth 1 -maxdepth 1 -print0 2>/dev/null)
    exec 8<&-
    return 0
}

bundle_init() { # P
    [ -n "$TRASH_BUNDLE" ] && return 0
    ensure_trash_root "$1"
    # Leftovers from an interrupted pick are freed before creating a new
    # bundle, so a filesystem full of them (blocks or inodes) still allows
    # this pick to drop stale tool entries (X4). The normal case has no
    # leftovers and only pays a cheap directory check.
    if [ -d "$TRASH_ROOT" ] && trash_has_entries "$TRASH_ROOT"; then
        purge_trash_entries "$1" 10 || true
    fi
    local name n=0
    name="bundle-$(date +%s)-$$-$RANDOM"
    while [ -e "$TRASH_ROOT/$name" ] || [ -L "$TRASH_ROOT/$name" ]; do
        n=$((n + 1))
        name="bundle-$(date +%s)-$$-$RANDOM-$n"
    done
    if ! mkdir "$TRASH_ROOT/$name" 2>/dev/null; then
        purge_trash_entries "$1" 10 || true
        while [ -e "$TRASH_ROOT/$name" ] || [ -L "$TRASH_ROOT/$name" ]; do
            n=$((n + 1))
            name="bundle-$(date +%s)-$$-$RANDOM-$n"
        done
        mkdir "$TRASH_ROOT/$name" || die "cannot create trash bundle in $TRASH_ROOT" 4
    fi
    chmod 0700 "$TRASH_ROOT/$name" || die "cannot chmod trash bundle" 4
    chown 1000:1000 "$TRASH_ROOT/$name" 2>/dev/null || true
    TRASH_BUNDLE="$TRASH_ROOT/$name"
    TRASH_COUNT=0
}

move_to_trash() { # P src label
    local P=$1 src=$2 label=$3 dest
    bundle_init "$P"
    TRASH_COUNT=$((TRASH_COUNT + 1))
    dest="$TRASH_BUNDLE/${label}.${TRASH_COUNT}"
    if ! mv -f -- "$src" "$dest" 2>/dev/null; then
        purge_trash_entries "$P" 10 "$TRASH_BUNDLE" || true
        mv -f -- "$src" "$dest" 2>/dev/null || die "cannot move aside $src" 4
    fi
}

clean_profile() { # P shared
    local P=$1 shared=$2
    check_no_symlink_path "$P"
    check_no_symlink_path "$P/lib-upper"
    check_no_symlink_path "$P/lib-work"
    [ -d "$P/lib-upper" ] && [ -d "$P/lib-work" ] || die "profile layer directories are missing" 4
    local ul="$P/lib-upper" lw="$P/lib-work"
    local state="$P/.tool-state" trash="$P/.tool-trash"
    local p
    for p in "$state" "$trash"; do
        if [ -L "$p" ] || { [ -e "$p" ] && [ ! -d "$p" ]; }; then
            die "refusing non-directory or symlink tool state path: $p" 4
        fi
    done
    for p in "$lw/tools" "$ul/downloading"; do
        if [ -L "$p" ] || { [ -e "$p" ] && [ ! -d "$p" ]; }; then
            die "refusing symlink or non-directory in profile layer: $p" 4
        fi
    done
    local f e
    if [ -d "$ul" ]; then
        while IFS= read -r -d '' f; do
            case "${f##*/}" in
                appmanifest_*.acf)
                    if [ -d "$f" ] && [ ! -L "$f" ]; then
                        die "unexpected directory named appmanifest_*.acf: $f" 4
                    fi
                    ;;
            esac
        done < <(find "$ul" -mindepth 1 -maxdepth 1 -print0 2>/dev/null)
    fi
    if [ -d "$ul/common" ]; then
        while IFS= read -r -d '' e; do
            check_no_symlink_path "$e"
            if [ -L "$e" ]; then
                die "refusing symlink component in profile layer: $e" 4
            fi
        done < <(find "$ul/common" -mindepth 1 -maxdepth 1 -print0 2>/dev/null)
    fi

    load_pc_tools "$shared"
    load_profile_manifests "$ul"
    local -A keep_app=() keep_dir=() keep_manifest=() drop_app=() drop_dir=() drop_record=()
    local appid dir idx rec rdir base i mf mname mdir

    if [ -d "$state" ]; then
        while IFS= read -r -d '' rec; do
            base=${rec##*/}
            case "$base" in
                *.rec) appid=${base%.rec} ;;
                *) appid="" ;;
            esac
            if ! [[ "${appid:-}" =~ ^[0-9]{1,20}$ ]]; then
                move_to_trash "$P" "$rec" state-unknown
                continue
            fi
            rdir=""
            if read_record_info "$rec"; then rdir=$REC_DIR; fi
            local keep=0
            if idx=$(pc_index_by_appid "$appid"); then
                local pcdir=${PC_DIR[$idx]} pcflags=${PC_FLAGS[$idx]}
                if [ -f "$rec" ] && [ ! -L "$rec" ] \
                    && [ "$(<"$rec")" = "${PC_CANON[$idx]}" ] \
                    && [ -n "$rdir" ] && [ "$rdir" = "$pcdir" ] \
                    && effective_manifest_ok "$P" "$appid" "$pcdir" "$pcflags"; then
                    keep=1
                fi
            fi
            if [ "$keep" = 1 ]; then
                keep_app[$appid]=1
                keep_dir[$pcdir]=1
                keep_manifest[$appid]=1
            else
                drop_record[$appid]=1
                drop_app[$appid]=1
                if [ -n "$rdir" ]; then drop_dir[$rdir]=1; fi
            fi
        done < <(find "$state" -mindepth 1 -maxdepth 1 -print0 2>/dev/null | LC_ALL=C sort -z)
    fi

    for ((i = 0; i < ${#PC_APPID[@]}; i++)); do
        appid=${PC_APPID[$i]}
        dir=${PC_DIR[$i]}
        if [ -n "${keep_app[$appid]:-}" ]; then continue; fi
        drop_app[$appid]=1
        drop_dir[$dir]=1
    done

    # X5: an interrupted clean can unlink a tool's record before moving its
    # copy, and a tool can leave the PC: the copy under common/ then has no
    # record or PC manifest. Collect directories the image itself identifies
    # as Steam tool copies by name (tool-dirs.sh's rule); game copies never
    # match this rule and are never touched.
    if [ -d "$ul/common" ]; then
        while IFS= read -r -d '' e; do
            [ -d "$e" ] && [ ! -L "$e" ] || continue
            dir=${e##*/}
            tool_dir_name_matches "$dir" || continue
            [ -n "${keep_dir[$dir]:-}" ] && continue
            drop_dir[$dir]=1
        done < <(find "$ul/common" -mindepth 1 -maxdepth 1 -print0 2>/dev/null)
    fi
    # A profile manifest that identifies itself as a Steam tool but is not
    # kept also owns its downloading/<appid> leftovers from an interrupted
    # drop.
    if [ "${#PM_OK[@]}" -gt 0 ]; then
        for mf in "${!PM_OK[@]}"; do
            appid=${PM_APPID[$mf]:-}
            [[ "$appid" =~ ^[0-9]{1,20}$ ]] || continue
            [ -n "${keep_manifest[$appid]:-}" ] && continue
            mname=${PM_NAME[$mf]:-}
            mdir=${PM_DIR[$mf]:-}
            if manifest_family_of "$mname" "$appid" || tool_dir_name_matches "$mdir"; then
                drop_app[$appid]=1
                if safe_dir_name "$mdir"; then drop_dir[$mdir]=1; fi
            fi
        done
    fi

    # Unlink drop records first: a crash after this point leaves no valid
    # record, so the next pick drops whatever remains instead of keeping a
    # manifest without its files (or files without their manifest).
    local rec
    for appid in "${!drop_record[@]}"; do
        rec="$state/$appid.rec"
        if [ -e "$rec" ] || [ -L "$rec" ] || [ -c "$rec" ]; then
            rm -f -- "$rec" || die "cannot remove tool state record $rec" 4
        fi
    done

    for dir in "${!drop_dir[@]}"; do
        [ -n "${keep_dir[$dir]:-}" ] && continue
        safe_dir_name "$dir" || continue
        local src="$ul/common/$dir"
        if [ -e "$src" ] || [ -L "$src" ] || [ -c "$src" ]; then
            move_to_trash "$P" "$src" tool
        fi
        local work="$lw/tools/$dir"
        if [ -e "$work" ] || [ -L "$work" ] || [ -c "$work" ]; then
            move_to_trash "$P" "$work" work
        fi
    done
    for appid in "${!drop_app[@]}"; do
        [ -n "${keep_app[$appid]:-}" ] && continue
        [[ "$appid" =~ ^[0-9]{1,20}$ ]] || continue
        local dl="$ul/downloading/$appid"
        if [ -e "$dl" ] || [ -L "$dl" ] || [ -c "$dl" ]; then
            move_to_trash "$P" "$dl" download
        fi
    done

    # Profile manifests: only a kept tool's validated regular manifest stays.
    if [ -d "$ul" ]; then
        while IFS= read -r -d '' f; do
            base=${f##*/}
            case "$base" in appmanifest_*.acf) ;; *) continue ;; esac
            appid=${base#appmanifest_}
            appid=${appid%.acf}
            if [[ "$appid" =~ ^[0-9]{1,20}$ ]] && [ -n "${keep_manifest[$appid]:-}" ]; then
                continue
            fi
            move_to_trash "$P" "$f" manifest
        done < <(find "$ul" -mindepth 1 -maxdepth 1 -print0 2>/dev/null | LC_ALL=C sort -z)
    fi
}

ensure_records() { # P shared dir...
    local P=$1 shared=$2
    shift 2
    check_no_symlink_path "$P"
    check_no_symlink_path "$P/lib-upper"
    [ -d "$P/lib-upper" ] || die "profile lib-upper is missing" 4
    [ "$#" -gt 0 ] || return 0
    local dir
    for dir in "$@"; do
        safe_dir_name "$dir" || die "invalid tool directory name: $dir" 4
    done
    ensure_state_root "$P"
    load_pc_tools "$shared"
    for dir in "$@"; do
        local idx
        if ! idx=$(pc_index_by_dir "$dir"); then
            die "PC tool directory '$dir' is not in the current tool list" 4
        fi
        local appid=${PC_APPID[$idx]} canon=${PC_CANON[$idx]} rec="$STATE_ROOT/${PC_APPID[$idx]}.rec"
        if [ -L "$rec" ] || { [ -e "$rec" ] && [ ! -f "$rec" ]; }; then
            die "refusing non-regular tool state record $rec" 4
        fi
        if [ -f "$rec" ]; then
            if [ "$(<"$rec")" = "$canon" ]; then
                continue
            fi
            die "PC tool '$dir' changed during the pick; retry" 4
        fi
        local tmp="$STATE_ROOT/.rec.$$.$RANDOM.tmp"
        if [ -e "$tmp" ] || [ -L "$tmp" ]; then
            rm -f -- "$tmp" 2>/dev/null || true
        fi
        if ! printf '%s\n' "$canon" > "$tmp"; then
            rm -f -- "$tmp" 2>/dev/null || true
            die "cannot write tool state record for $dir (disk full?)" 4
        fi
        chmod 0600 "$tmp" || { rm -f -- "$tmp" 2>/dev/null || true; die "cannot chmod tool state record" 4; }
        sync -f "$tmp" 2>/dev/null || sync 2>/dev/null || true
        if ! mv -f -- "$tmp" "$rec"; then
            rm -f -- "$tmp" 2>/dev/null || true
            die "cannot install tool state record for $dir" 4
        fi
        chown 1000:1000 "$rec" 2>/dev/null || true
    done
    return 0
}

ensure_record() { # P shared dir (kept for one-tool callers)
    ensure_records "$1" "$2" "$3"
}

purge_mode() { # P entry...
    local P=$1; shift
    check_no_symlink_path "$P"
    local trash="$P/.tool-trash"
    [ -d "$trash" ] && [ ! -L "$trash" ] || exit 0
    exec 8<"$trash" || exit 0
    flock -n 8 || exit 0
    local e base
    for e in "$@"; do
        case "$e" in
            "$trash"/*) ;;
            *) e="$trash/$e" ;;
        esac
        base=${e##*/}
        [ -n "$base" ] && [ "$base" != "." ] && [ "$base" != ".." ] || continue
        case "$e" in "$trash"/*) ;; *) continue ;; esac
        rm -rf -- "$e" 2>/dev/null || true
    done
    exit 0
}

cmd=${1:-}
case "$cmd" in
    dirs)
        shared=${2:?shared library root}
        owner=${3:-}
        load_pc_tools "$shared" "$owner"
        if [ "${#PC_DIR[@]}" -gt 0 ]; then
            printf '%s\0' "${PC_DIR[@]}" | LC_ALL=C sort -zu
        fi
        ;;
    clean)
        clean_profile "${2:?profile dir}" "${3:?shared library root}"
        ;;
    ensure-record)
        ensure_record "${2:?profile dir}" "${3:?shared library root}" "${4:?tool dir}"
        ;;
    ensure-records)
        [ $# -ge 4 ] || die "usage: tool-state.sh ensure-records <profile> <shared> <tool>..." 2
        ensure_records "$2" "$3" "${@:4}"
        ;;
    purge)
        P=${2:?profile dir}
        shift 2
        purge_mode "$P" "$@"
        ;;
    *)
        die "usage: tool-state.sh dirs <shared> [<owner>] | clean <profile> <shared> | ensure-record <profile> <shared> <tool> | ensure-records <profile> <shared> <tool>... | purge <profile> <entry>..." 2
        ;;
esac
