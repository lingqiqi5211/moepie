# Fixed arguments only. File contents and saved tokens never become commands.
set -eu
if [ "$M_ACTION" = space ]; then
    LC_ALL=C df -Pk "$M_ROOT" | awk 'NR == 2 {printf "%.0f\n", $4 * 1024}'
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
# Rename only these known entries. Never recreate a file from arbitrary
# snapshot bytes. The saved bits also make retries after a rename idempotent.
for entry in "$desktop" "$unit"; do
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
            case "$enabled" in enabled) service=2;; disabled) :;; *) exit 4;; esac
        fi
    fi
    printf '%s%s\n' "$tray" "$service"
    exit 0
fi
case "$M_SAVED" in [01][012]) :;; *) exit 5;; esac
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
    if [ "$os" = Linux ]; then readlink "/proc/$1/exe"; else ps -p "$1" -o comm=; fi
}
ps -x -o pid= -o comm= | while read -r pid name; do
    case "${name##*/}" in moepie|magpie|Moepie|Magpie) :;; *) continue;; esac
    [ "$pid" != "$M_SELF" ] || continue
    exe=$(owned_executable "$pid") || continue
    case "$exe" in
        "$M_BASE/magpie"|"$M_BASE/moepie"|"$M_BASE/Magpie.app/Contents/MacOS/Magpie"|"$M_BASE/Moepie.app/Contents/MacOS/Moepie")
            kill -TERM "$pid" || exit 10
            while [ "$(owned_executable "$pid" 2>/dev/null || true)" = "$exe" ]; do sleep 0.1; done;;
    esac
done
