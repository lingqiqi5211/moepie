#!/bin/sh
set -eu
[ -L "$0" ] || exit 2
cd "${0%/*}"
case "$1" in
add-generic-password) [ "$2" = -U ] && [ "$3" = -s ] && [ "$4" = 'Codex Auth' ] && [ "$5" = -a ] && [ "$7" = -w ] || exit 2
    printf 'put %s\n' "$6" >> calls
    [ ! -e deny-write ] || exit 51
    printf '%s' "$8" > item
    if [ -e replace-item-on-recheck ]; then : > wrote-item; fi
    if [ -e replace-fallback-on-put ]; then /bin/mv replace-fallback-on-put .codex/auth.json; fi
    if [ -e concurrent-bookmark ]; then /bin/mv concurrent-bookmark logins.json; fi
    if [ -e concurrent-login ]; then /bin/mv concurrent-login item; fi
    ;;
find-generic-password|delete-generic-password)
    [ "$2" = -s ] && [ "$3" = 'Codex Auth' ] && [ "$4" = -a ] || exit 2
    if [ "$1" = delete-generic-password ]; then
        printf 'delete %s\n' "$5" >> calls
        if [ -e deny-delete ]; then
            if [ -e concurrent-fallback ]; then /bin/mv concurrent-fallback .codex/auth.json; fi
            exit 51
        fi
        /bin/rm -f item
        if [ -e concurrent-fallback ]; then /bin/mv concurrent-fallback .codex/auth.json; fi
        exit 0
    fi
    if [ "${6-}" = -w ]; then
        printf 'get %s\n' "$5" >> calls
        [ ! -e deny-read ] || exit 51
        if [ -e deny-read-after-bookmark ] && [ -e logins.json ]; then exit 51; fi
        [ ! -e wait ] || /bin/sleep 1
        [ -e item ] || exit 44
        if [ -e replace-item-on-recheck ]; then
            if [ -e wrote-item ] && [ -e observed-item ]; then
                /bin/mv replace-item-on-recheck item
            elif [ -e wrote-item ]; then
                : > observed-item
            fi
        fi
        /bin/cat item
    else
        printf 'stat %s\n' "$5" >> calls
        [ -e item ] || exit 44
        printf '%s\n' '    "mdat"<timedate>=0x1234 "20261015183257Z"'
    fi;;
*) exit 2;;
esac
