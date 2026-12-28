# This literal is invoked with env -i and an absolute /bin/sh. It does not
# source a profile, use an inherited PATH, or evaluate data as shell code.
set -efu
PATH=/usr/bin:/bin
export PATH

owned_chain() (
    item=$1
    while :; do
        props=$(/usr/bin/stat -Lc '%u %a' -- "$item") || return 1
        owner=${props%% *}
        mode=${props##* }
        case "$mode" in ''|*[!0-7]*) return 1 ;; esac
        [ "$owner" = 0 ] || [ "$owner" = "${2:-$uid}" ] || return 1
        [ "$((0$mode & 0022))" = 0 ] || return 1
        [ "$item" != / ] || return 0
        item=${item%/*}
        [ -n "$item" ] || item=/
    done
)

trusted() (
    case "$1" in /*) ;; *) return 1 ;; esac
    [ -f "$1" ] && [ -x "$1" ] && [ ! -u "$1" ] && [ ! -g "$1" ] || return 1
    resolved=$(/usr/bin/realpath -e -- "$1") || return 1
    owned_chain "$1" "${2:-$uid}" && owned_chain "$resolved" "${2:-$uid}" || return 1
    printf '%s\n' "$resolved"
)

elf() (
    file=$1
    machine=$2
    set -- $(/usr/bin/od -An -N20 -tu1 -- "$file")
    [ "$#" = 20 ] || return 1
    [ "$1 $2 $3 $4 $5 $6 $7 ${18} ${19} ${20}" = "127 69 76 70 2 1 1 0 $machine 0" ] &&
        { [ "${17}" = 2 ] || [ "${17}" = 3 ]; }
)

find_claude() {
    for candidate in "$home/.local/bin/claude" /usr/local/bin/claude /usr/bin/claude; do
        trusted "$candidate" && return 0
    done
    return 1
}

has_supervisor() {
    elf "$1" "$machine" || return 1
    size=$(/usr/bin/stat -Lc %s -- "$1") || return 1
    [ "$size" -le 268435456 ] || return 1
    /usr/bin/grep -aFq -- "$version" "$1"
}

find_helper() {
    for candidate in "$home/.local/bin/moepie" "$home/.local/bin/magpie" /usr/local/bin/moepie /usr/local/bin/magpie; do
        file=$(trusted "$candidate") || continue
        if has_supervisor "$file"; then
            printf '%s\n' "$file"
            return 0
        fi
    done
    return 1
}

snapshot_available() {
    [ -d /tmp ] && [ ! -L /tmp ] || return 1
    [ "$(/usr/bin/stat -c '%u %a' -- /tmp)" = '0 1777' ] || return 1
    case "$(/usr/bin/stat -f -c %T -- /tmp)" in
        ext2/ext3|btrfs|tmpfs|xfs|overlayfs) ;;
        *) return 1 ;;
    esac
    for utility in stat head sha256sum od grep mkdir chmod rm rmdir; do
        trusted "/usr/bin/$utility" 0 >/dev/null || return 1
    done
}

remove_unclaimed() {
    if [ ! -e "$snapshot/claimed" ]; then
        /usr/bin/rm -f -- "$snapshot/moepie"
        /usr/bin/rmdir -- "$snapshot" 2>/dev/null || :
    fi
}

stage_companion() {
    size=$1
    digest=$2
    case "$size" in ''|*[!0-9]*) exit 44 ;; esac
    [ "${#size}" -le 9 ] && [ "$size" -ge 20 ] && [ "$size" -le 268435456 ] || exit 44
    case "$digest" in *[!0-9a-f]*) exit 44 ;; esac
    [ "${#digest}" = 64 ] || exit 44
    case "$nonce" in *[!A-Za-z0-9_-]*) exit 44 ;; esac
    [ "${#nonce}" = 43 ] || exit 44
    snapshot=/tmp/moepie-claude-$nonce
    umask 077
    /usr/bin/mkdir -m 700 -- "$snapshot" || exit 44
    trap remove_unclaimed 0
    trap 'exit 44' HUP INT TERM
    # Zero record length is reserved for the architecture-tagged copy request.
    case "$machine" in
        62) printf '\000\000\000\000\076' >&2 ;;
        183) printf '\000\000\000\000\267' >&2 ;;
        *) exit 44 ;;
    esac
    payload=$snapshot/moepie
    /usr/bin/head -c "$size" > "$payload" || exit 44
    [ "$(/usr/bin/stat -c %s -- "$payload")" = "$size" ] || exit 44
    stamp=$(/usr/bin/sha256sum -- "$payload") || exit 44
    [ "${stamp%% *}" = "$digest" ] || exit 44
    has_supervisor "$payload" || exit 44
    /usr/bin/chmod 500 -- "$payload" || exit 44
    # The supervisor claims cleanup before it sends Ready. The wrapper only
    # removes an unclaimed snapshot, including failures to load the ELF.
    "$payload" --claude-wsl-supervisor "$nonce" "$program" --private-snapshot
}

main() {
    uid=$(/usr/bin/id -u) || exit 43
    [ "$uid" != 0 ] || exit 43
    case "$(/usr/bin/uname -m)" in
        x86_64) machine=62 ;;
        aarch64) machine=183 ;;
        *) exit 43 ;;
    esac
    home=$(/usr/bin/awk -F: -v "uid=$uid" '$3 == uid { home=$6; n++ } END { if (n != 1) exit 1; print home }' /etc/passwd) || exit 43
    case "$home" in /*) ;; *) exit 43 ;; esac
    nonce=$1
    version=$2
    case "$machine" in
        62) size=$3; digest=$4 ;;
        183) size=$5; digest=$6 ;;
    esac
    program=$(find_claude) || exit 42
    if [ "$size" != 0 ] && snapshot_available; then
        stage_companion "$size" "$digest"
        exit 0
    fi
    helper=$(find_helper) || exit 43
    exec "$helper" --claude-wsl-supervisor "$nonce" "$program"
}

main "$@"
