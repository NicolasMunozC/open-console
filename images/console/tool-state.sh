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
#     done (StateFlags exactly the fully-installed bit, TargetBuildID absent or
#     equal to buildid).
# Otherwise both sides are dropped for that tool: its lib-upper/common/<tool>
# content, its profile manifest, its overlay work dir and downloading/<appid>
# leftovers. Only re-downloadable tool files are moved aside; game files,
# compatdata, shadercache and saves are never touched. Anything not covered by
# a trusted record or the PC's current tool list is never deleted.
#
# Pick speed: dropped entries are renamed into <profile>/.tool-trash/<bundle>
# (same filesystem) after first unlinking the record, then purged in the
# background; leftovers are purged on the next pick. The PC library is read
# only.
set -u
PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export PATH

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

# Parse an appmanifest into M_* globals. The awk tokenizer follows quoted and
# unquoted VDF strings, braces and nested InstalledDepots blocks.
parse_manifest() { # manifest path
    local file=$1 out line rest depid depman
    M_VALID=0
    M_APPID=""; M_NAME=""; M_INSTALLDIR=""; M_BUILDID=""; M_FLAGS=""; M_TARGET=""
    M_DEPOT_LINES=()
    [ -f "$file" ] && [ ! -L "$file" ] || return 1
    out=$(timeout 2 awk '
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
        END {
            print "appid=" appid
            print "name=" name
            print "installdir=" installdir
            print "buildid=" buildid
            print "flags=" flags
            print "target=" target
            for (d in dep) print "depot=" d " " dep[d]
        }
    ' "$file" 2>/dev/null) || return 1
    local -a deps=()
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
    done <<< "$out"
    [[ "$M_APPID" =~ ^[0-9]{1,20}$ ]] || return 1
    [[ "$M_BUILDID" =~ ^[0-9]{1,20}$ ]] || return 1
    [[ "$M_FLAGS" =~ ^[0-9]{1,10}$ ]] || return 1
    if [ -n "$M_TARGET" ] && ! [[ "$M_TARGET" =~ ^[0-9]{1,20}$ ]]; then return 1; fi
    safe_dir_name "$M_INSTALLDIR" || return 1
    if [ "${#deps[@]}" -gt 0 ]; then
        while IFS= read -r line; do
            [ -n "$line" ] && M_DEPOT_LINES+=("$line")
        done < <(printf '%s\n' "${deps[@]}" | LC_ALL=C sort -u)
    fi
    M_VALID=1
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

manifest_family() {
    if [[ "$M_NAME" =~ ^Proton( [0-9]| Experimental$| - Experimental$) ]]; then
        FAMILY=proton
    elif [[ "$M_NAME" =~ ^Steam\ Linux\ Runtime( [0-9]|$) ]]; then
        FAMILY=runtime
    elif [ "$M_APPID" = "228980" ] && [ "$M_NAME" = "Steamworks Common Redistributables" ]; then
        FAMILY=steamworks
    else
        FAMILY=none
        return 1
    fi
    return 0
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
    while IFS= read -r -d '' f; do
        parse_manifest "$f" || continue
        manifest_tool_allowed "$shared" "$owner" || continue
        [ -n "${seen_dir[${M_INSTALLDIR}]:-}" ] && continue
        seen_dir[${M_INSTALLDIR}]=1
        build_canonical
        PC_APPID+=("$M_APPID")
        PC_DIR+=("$M_INSTALLDIR")
        PC_BUILDID+=("$M_BUILDID")
        PC_FLAGS+=("$M_FLAGS")
        PC_CANON+=("$CANONICAL")
        PC_MANIFEST+=("$f")
    done < <(find "$shared" -maxdepth 1 -type f -name 'appmanifest_*.acf' -print0 2>/dev/null | LC_ALL=C sort -z)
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

profile_manifest_valid() { # P appid dir
    local P=$1 appid=$2 dir=$3 mf
    mf="$P/lib-upper/appmanifest_$appid.acf"
    [ -f "$mf" ] && [ ! -L "$mf" ] || return 1
    parse_manifest "$mf" || return 1
    [ "$M_APPID" = "$appid" ] || return 1
    [ "$M_INSTALLDIR" = "$dir" ] || return 1
    manifest_flags_clean "$M_FLAGS" 0 || return 1
    if [ -n "$M_TARGET" ] && [ "$M_TARGET" != "$M_BUILDID" ]; then return 1; fi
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

bundle_init() { # P
    [ -n "$TRASH_BUNDLE" ] && return 0
    ensure_trash_root "$1"
    local name n=0
    name="bundle-$(date +%s)-$$-$RANDOM"
    while [ -e "$TRASH_ROOT/$name" ]; do
        n=$((n + 1))
        name="bundle-$(date +%s)-$$-$RANDOM-$n"
    done
    mkdir "$TRASH_ROOT/$name" || die "cannot create trash bundle in $TRASH_ROOT" 4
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
    mv -f -- "$src" "$dest" 2>/dev/null || die "cannot move aside $src" 4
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
    local -A keep_app=() keep_dir=() keep_manifest=() drop_app=() drop_dir=() drop_record=()
    local appid dir idx rec rdir base i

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
                    && [ "$(cat -- "$rec" 2>/dev/null || true)" = "${PC_CANON[$idx]}" ] \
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

ensure_record() { # P shared dir
    local P=$1 shared=$2 dir=$3
    check_no_symlink_path "$P"
    check_no_symlink_path "$P/lib-upper"
    [ -d "$P/lib-upper" ] || die "profile lib-upper is missing" 4
    safe_dir_name "$dir" || die "invalid tool directory name: $dir" 4
    ensure_state_root "$P"
    load_pc_tools "$shared"
    local idx
    if ! idx=$(pc_index_by_dir "$dir"); then
        die "PC tool directory '$dir' is not in the current tool list" 4
    fi
    local appid=${PC_APPID[$idx]} canon=${PC_CANON[$idx]} rec="$STATE_ROOT/${PC_APPID[$idx]}.rec"
    if [ -L "$rec" ] || { [ -e "$rec" ] && [ ! -f "$rec" ]; }; then
        die "refusing non-regular tool state record $rec" 4
    fi
    if [ -f "$rec" ]; then
        if [ "$(cat -- "$rec" 2>/dev/null || true)" = "$canon" ]; then
            return 0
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
    return 0
}

purge_mode() { # P entry...
    local P=$1; shift
    check_no_symlink_path "$P"
    local trash="$P/.tool-trash"
    [ -d "$trash" ] && [ ! -L "$trash" ] || exit 0
    local lock="$trash/.purge.lock"
    [ -L "$lock" ] && exit 0
    exec 8>>"$lock" || exit 0
    flock -n 8 || exit 0
    local e base
    for e in "$@"; do
        case "$e" in
            "$trash"/*) ;;
            *) e="$trash/$e" ;;
        esac
        base=${e##*/}
        [ -n "$base" ] && [ "$base" != "." ] && [ "$base" != ".." ] && [ "$base" != ".purge.lock" ] || continue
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
    purge)
        P=${2:?profile dir}
        shift 2
        purge_mode "$P" "$@"
        ;;
    *)
        die "usage: tool-state.sh dirs <shared> [<owner>] | clean <profile> <shared> | ensure-record <profile> <shared> <tool> | purge <profile> <entry>..." 2
        ;;
esac
