#!/bin/bash
# Take the README's and the software centers' screenshots again: the real
# program, on the made-up computer of demo-machine.py, in the light and the
# dark style. Do this before a release that changes how something looks.
#
# Usage: scripts/screenshots/take.sh [<page>...]      (default: all of them)
#
# Needs GNOME Shell, dbus, and Python with PyGObject. It runs a GNOME Shell of
# its own, without a screen and with a home, a session and a system bus of its
# own: your desktop, your settings and your computer's numbers stay out.
set -euo pipefail

here=$(dirname "$(realpath "$0")")
repo=$(realpath "$here/../..")
app_id=io.github.amirmwhdi.TuxVitals
object=/io/github/amirmwhdi/TuxVitals
# Seconds before the first picture: the graphs show a minute.
fill=${FILL:-66}

page_id() { # the name of a picture to the page it shows
    case $1 in
    processor) echo cpu ;;
    graphics) echo gpu ;;
    disks) echo disk ;;
    *) echo "$1" ;;
    esac
}

wait_for() {
    for _ in $(seq 100); do
        if "$@" >/dev/null 2>&1; then return 0; fi
        sleep 0.3
    done
    echo "gave up waiting for: $*" >&2
    return 1
}

# shellcheck disable=SC2329 # called through wait_for
shell_answers() {
    gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
        --method org.freedesktop.DBus.Properties.Get org.gnome.Shell ShellVersion
}

app() {
    gdbus call --session --timeout 10 --dest "$app_id" --object-path "$object" \
        --method "org.gtk.Actions.$1" "${@:2}"
}

shoot() { # <file>
    gdbus call --session --dest org.gnome.Shell.Screenshot \
        --object-path /org/gnome/Shell/Screenshot \
        --method org.gnome.Shell.Screenshot.ScreenshotWindow true false false "$1" >/dev/null
}

inside() { # <style> <page>...: on the private session bus
    local style=$1
    shift
    gnome-shell --headless --unsafe-mode --no-x11 --wayland-display tuxvitals-shot \
        --virtual-monitor 2400x2000 >"$work/shell.log" 2>&1 &
    wait_for shell_answers
    # Twice the size, for sharp pictures on every screen.
    gdctl set --logical-monitor --primary --scale 2 --monitor Meta-0 >/dev/null
    python3 "$here/demo-machine.py" "$work/machine" >"$work/machine.log" 2>&1 &
    wait_for grep -q ready "$work/machine.log"

    # Installed, as far as the process list is concerned: its icon shows.
    install -Dm644 -t "$XDG_DATA_HOME/applications" "$repo/data/$app_id.desktop"
    install -Dm644 -t "$XDG_DATA_HOME/icons/hicolor/scalable/apps" "$repo/data/icons/$app_id.svg"
    mkdir -p "$XDG_CONFIG_HOME/tuxvitals"
    printf '[General]\ntheme=%s\n[Window]\nwidth=1000\nheight=720\nmaximized=false\n' "$style" \
        >"$XDG_CONFIG_HOME/tuxvitals/settings.ini"
    WAYLAND_DISPLAY=tuxvitals-shot GDK_BACKEND=wayland TUXVITALS_SYSROOT=$work/machine \
        "$binary" >"$work/app.log" 2>&1 &
    wait_for app List
    sleep "$fill"
    mkdir -p "$repo/data/screenshots/$style"
    for name in "$@"; do
        app Activate show-page "[<'$(page_id "$name")'>]" "{}" >/dev/null
        sleep 2.5
        shoot "$repo/data/screenshots/$style/$name.png"
        echo "$style/$name.png"
    done
    app Activate quit "[]" "{}" >/dev/null || true
}

one_style() { # <style> <page>...
    work=$(mktemp -d /tmp/tvshot.XXXXXX)
    trap 'kill $(jobs -p) 2>/dev/null; rm -rf "${work:?}"' EXIT
    mkdir -p "$work/run" "$work/home"
    chmod 700 "$work/run"
    export work binary fill HOME=$work/home XDG_RUNTIME_DIR=$work/run
    export XDG_CONFIG_HOME=$HOME/config XDG_DATA_HOME=$HOME/data
    export XDG_STATE_HOME=$HOME/state XDG_CACHE_HOME=$HOME/cache
    export DBUS_SYSTEM_BUS_ADDRESS=unix:path=$work/system-bus
    export GTK_A11Y=none NO_AT_BRIDGE=1 GVFS_DISABLE_FUSE=1
    unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS XDG_SESSION_ID
    dbus-daemon --session --address="$DBUS_SYSTEM_BUS_ADDRESS" --nofork --nopidfile \
        2>"$work/bus.log" &
    if ! dbus-run-session -- "$0" --inside "$@" 2>"$work/session.log"; then
        echo "FAILED for the $1 style" >&2
        tail -n 5 "$work"/*.log >&2
        return 1
    fi
}

if [[ ${1:-} == --inside ]]; then
    trap 'kill $(jobs -p) 2>/dev/null' EXIT
    inside "${@:2}"
    exit
fi

(cd "$repo" && cargo build --locked --quiet --release -p tuxvitals)
binary=$repo/target/release/tuxvitals
pages=("$@")
[[ ${#pages[@]} -gt 0 ]] || pages=(overview processes processor graphics disks network)
status=0
for style in light dark; do
    (one_style "$style" "${pages[@]}") &
done
for job in $(jobs -p); do
    wait "$job" || status=1
done
exit "$status"
