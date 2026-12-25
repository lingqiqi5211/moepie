# Fixed arguments only. File contents and saved tokens never become commands.
set -eu
if [ "$M_ACTION" = space ]; then
    # The name of the volume comes first and can contain spaces.
    LC_ALL=C df -Pk "$M_ROOT" | awk 'NR == 2 {
        free = 4
        for (i = 2; i <= NF; i++) if ($i ~ /^[0-9]+%$/) {free = i - 1; break}
        printf "%.0f\n", $free * 1024
    }'
    exit
fi
if [ "$M_CONTAINER" = yes ]; then
    if [ "$M_ACTION" = read ]; then echo 00; fi
    exit 0
fi
os=$(uname -s)
if [ "$os" = Darwin ]; then
    dir="$HOME/Library/LaunchAgents"
    desktop="$dir/com.yetone.$M_NAME.plist"
    unit="$dir/com.yetone.$M_NAME.serve.plist"
    domain="gui/$(id -u)"
else
    desktop="$XDG_CONFIG_HOME/autostart/$M_NAME.desktop"
    unit="$XDG_CONFIG_HOME/systemd/user/$M_NAME.service"
fi
# A unit the user masked never runs. Leave the mask alone.
masked=no
if [ "$os" != Darwin ] && [ -L "$unit" ] && [ "$(readlink "$unit")" = /dev/null ]; then masked=yes; fi
# Rename only these known entries. Never recreate a file from arbitrary
# snapshot bytes. The saved bits also make retries after a rename idempotent.
for entry in "$desktop" "$unit"; do
    if [ "$entry" = "$unit" ] && [ "$masked" = yes ]; then continue; fi
    [ ! -L "$entry" ] && [ ! -L "$entry.moepie-disabled" ] || exit 2
done
if [ "$M_ACTION" = read ]; then
    [ ! -e "$desktop.moepie-disabled" ] && [ ! -e "$unit.moepie-disabled" ] || exit 3
    tray=0; service=0
    if [ -f "$desktop" ]; then tray=1; fi
    if [ -f "$unit" ]; then
        service=1
        if [ "$os" != Darwin ]; then
            enabled=$(systemctl --user is-enabled "$M_NAME.service" || true)
            case "$enabled" in enabled) service=2;; disabled) :;; masked|masked-runtime) service=0;; *) exit 4;; esac
        fi
    fi
    printf '%s%s\n' "$tray" "$service"
    exit 0
fi
case "$M_SAVED" in [01][012]) :;; *) exit 5;; esac
# Only what this move set aside. A systemd unit was never renamed.
if [ "$M_ACTION" = discard ]; then
    if [ "${M_SAVED%?}" = 1 ]; then rm -f "$desktop.moepie-disabled"; fi
    if [ "$os" = Darwin ] && [ "${M_SAVED#?}" != 0 ]; then rm -f "$unit.moepie-disabled"; fi
    exit 0
fi
switch_entry() {
    path=$1
    saved="$path.moepie-disabled"
    if [ "$M_ACTION" = restore ]; then
        if [ -f "$saved" ]; then [ ! -e "$path" ] && mv "$saved" "$path" || exit 6; fi
        [ -f "$path" ] || exit 7
    elif [ -f "$path" ]; then
        if [ "$os" = Darwin ]; then
            label=$(basename "$path" .plist)
            if launchctl print "$domain/$label" >/dev/null 2>&1; then launchctl bootout "$domain/$label"; fi
        fi
        [ ! -e "$saved" ] && mv "$path" "$saved" || exit 8
    else
        [ -f "$saved" ] || exit 9
    fi
}
if [ "${M_SAVED%?}" = 1 ]; then switch_entry "$desktop"; fi
case "$M_SAVED" in
    ?1|?2)
        if [ "$os" = Darwin ]; then switch_entry "$unit"
        elif [ "$M_ACTION" = restore ]; then
            if [ "${M_SAVED#?}" = 2 ]; then systemctl --user enable "$M_NAME.service"; fi
        else systemctl --user disable --now "$M_NAME.service"; fi;;
esac
if [ "$M_ACTION" = restore ]; then exit 0; fi
# Match the absolute executable of this installation. Never signal by name
# alone, by an imported PID, or across users. Leases catch other writers.
owned_executable() {
    if [ "$os" = Linux ]; then readlink "/proc/$1/exe"; else ps -ww -p "$1" -o comm=; fi
}
# An AppImage runs from a mount of its own. Every program it starts inherits
# both variables, so the executable must be inside that mount as well.
from_image() {
    [ "$os" = Linux ] || return 1
    vars=$(tr '\000' '\n' <"/proc/$1/environ") || return 1
    image=$(printf '%s\n' "$vars" | sed -n 's/^APPIMAGE=//p' | head -n 1)
    mount=$(printf '%s\n' "$vars" | sed -n 's/^APPDIR=//p' | head -n 1)
    [ "${mount#/}" != "$mount" ] && [ "${image%/*}" = "$M_BASE" ] || return 1
    case "$2" in "$mount"/*) return 0;; esac
    return 1
}
# Without -ww macOS cuts the path at 80 columns when there is no terminal.
ps -x -ww -o pid= -o comm= | while read -r pid name; do
    case "${name##*/}" in [Mm]agpie|[Mm]oepie) :;; *) continue;; esac
    [ "$pid" != "$M_SELF" ] || continue
    exe=$(owned_executable "$pid") || continue
    case "$exe" in
        "$M_BASE"/[Mm]agpie|"$M_BASE"/[Mm]oepie) :;;
        "$M_BASE"/[Mm]agpie.app/Contents/MacOS/[Mm]agpie|"$M_BASE"/[Mm]agpie.app/Contents/MacOS/[Mm]oepie) :;;
        "$M_BASE"/[Mm]oepie.app/Contents/MacOS/[Mm]agpie|"$M_BASE"/[Mm]oepie.app/Contents/MacOS/[Mm]oepie) :;;
        *) from_image "$pid" "$exe" || continue;;
    esac
    # It can end by itself first, for example with its parent.
    kill -TERM "$pid" || [ "$(owned_executable "$pid" || true)" != "$exe" ] || exit 10
    while [ "$(owned_executable "$pid" || true)" = "$exe" ]; do sleep 0.1; done
done
