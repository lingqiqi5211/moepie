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
        [ "$owner" = 0 ] || [ "$owner" = "$uid" ] || return 1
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
    owned_chain "$1" && owned_chain "$resolved" || return 1
    printf '%s\n' "$resolved"
)

elf() (
    file=$1
    machine=$2
    set -- $(/usr/bin/od -An -N20 -tu1 -- "$file")
    [ "$#" = 20 ] || return 1
    [ "$1 $2 $3 $4 $5 $6 ${19} ${20}" = "127 69 76 70 2 1 $machine 0" ]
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
    for win do
        [ -n "$win" ] || continue
        companion=$(/usr/bin/wslpath -au "$win" 2>/dev/null) || continue
        file=$(trusted "$companion") || continue
        if has_supervisor "$file"; then
            printf '%s\n' "$file"
            return 0
        fi
    done
    for candidate in "$home/.local/bin/moepie" "$home/.local/bin/magpie" /usr/local/bin/moepie /usr/local/bin/magpie; do
        file=$(trusted "$candidate") || continue
        if has_supervisor "$file"; then
            printf '%s\n' "$file"
            return 0
        fi
    done
    return 1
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
    shift 2
    program=$(find_claude) || exit 42
    helper=$(find_helper "$@") || exit 43
    exec "$helper" --claude-wsl-supervisor "$nonce" "$program"
}

main "$@"
