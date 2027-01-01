#!/bin/sh
set -eu
[ -L "$0" ] || exit 2
cd "${0%/*}"
item=item
item_path() {
    case "$1" in
        cli\|????????????????) case "${1#*|}" in *[!0123456789abcdef]*) exit 2;; esac;;
        *) exit 2;;
    esac
    item="items/$1"
}
case "$1" in
-i) [ "$#" = 1 ] || exit 2
    # The interactive command escapes each non-word byte with a backslash.
    LC_ALL=C IFS=' ' read verb flag s service a account w value
    [ "$verb" = add-generic-password ] && [ "$flag" = -U ] && [ "$s" = -s ] && [ "$service" = 'Codex Auth' ] && [ "$a" = -a ] && [ "$w" = -w ] || exit 2
    set -- "$verb" "$flag" "$s" "$service" "$a" "$account" "$w" "$value"
    printf 'put %s\n' "$6" >> calls
    [ ! -e deny-write ] || exit 51
    if [ -d items ]; then item_path "$6"; fi
    printf '%s' "$8" > "$item"
    if [ -e replace-item-on-recheck ] || [ -e replace-bookmark-on-recheck ] || [ -e remove-bookmark-on-recheck ]; then : > wrote-item; fi
    if [ -e concurrent-item-account ]; then
        item_path "$(/bin/cat concurrent-item-account)"
        /bin/mv concurrent-item "$item"
        /bin/rm concurrent-item-account
        item_path "$6"
    fi
    if [ -e replace-fallback-on-put ]; then /bin/mv replace-fallback-on-put .codex/auth.json; fi
    if [ -e concurrent-bookmark ]; then /bin/mv concurrent-bookmark logins.json; fi
    if [ -e concurrent-login ]; then /bin/mv concurrent-login "$item"; fi
    ;;
find-generic-password|delete-generic-password)
    [ "$2" = -s ] && [ "$3" = 'Codex Auth' ] && [ "$4" = -a ] || exit 2
    if [ -d items ]; then item_path "$5"; fi
    if [ "$1" = delete-generic-password ]; then
        printf 'delete %s\n' "$5" >> calls
        if [ -e deny-delete ]; then
            if [ -e concurrent-fallback ]; then /bin/mv concurrent-fallback .codex/auth.json; fi
            exit 51
        fi
        /bin/rm -f "$item"
        if [ -e concurrent-fallback ]; then /bin/mv concurrent-fallback .codex/auth.json; fi
        exit 0
    fi
    if [ "${6-}" = -w ]; then
        printf 'get %s\n' "$5" >> calls
        [ ! -e deny-read ] || exit 51
        if [ -e recapture-once ] || [ -e recapture-always ]; then
            if [ -e captured ]; then
                /bin/rm -f recapture-once
                exit 51
            fi
            : > captured
        fi
        if [ -e empty-read ]; then exit 0; fi
        if [ -e short-read ]; then printf '{'; exit 0; fi
        if [ -e deny-read-after-bookmark ] && [ -e logins.json ]; then exit 51; fi
        [ ! -e wait ] || /bin/sleep 1
        [ -e "$item" ] || exit 44
        if [ -e wrote-item ]; then
            if [ -e observed-item ]; then
                if [ -e replace-item-on-recheck ]; then /bin/mv replace-item-on-recheck "$item"; fi
                if [ -e replace-bookmark-on-recheck ]; then /bin/mv replace-bookmark-on-recheck logins.json; fi
                if [ -e remove-bookmark-on-recheck ]; then
                    /bin/mv logins.json removed-bookmark
                    /bin/rm remove-bookmark-on-recheck
                fi
            else
                : > observed-item
            fi
        fi
        /bin/cat "$item"
    else
        printf 'stat %s\n' "$5" >> calls
        [ ! -e deny-stat ] || exit 51
        if [ -d concurrent-home ]; then /bin/mv concurrent-home .codex-added; fi
        [ -e "$item" ] || exit 44
        printf '%s\n' '    "mdat"<timedate>=0x1234 "20261015183257Z"'
    fi;;
*) exit 2;;
esac
