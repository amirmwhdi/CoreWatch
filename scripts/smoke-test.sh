#!/bin/bash
# Start the real program and use it: open every page and every dialog, on this
# machine and on the fake ones of the tests, then quit. Anything GTK or the
# program itself complains about on the way is a failure, and so is a program
# that does not start, does not answer or does not quit.
#
# Usage: scripts/run-with-display.sh scripts/smoke-test.sh <tuxvitals>
#
# Each run has a home and a session bus of its own: your settings, and a
# TuxVitals that runs already, are left alone.
set -euo pipefail

app_id=io.github.amirmwhdi.TuxVitals
object=/io/github/amirmwhdi/TuxVitals
pages=(overview processes cpu memory gpu disk network battery sensors)

if [[ ${1:-} != --inside ]]; then
    binary=$(realpath "$1")
    fixtures=$(dirname "$(realpath "$0")")/../crates/core/tests/fixtures
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    # What a build machine lacks, and says so: settings and accessibility
    # services, desktop portals, a graphics card to draw with.
    export GSETTINGS_BACKEND=memory GTK_A11Y=none GDK_DEBUG=no-portals
    export ADW_DISABLE_PORTAL=1 GSK_RENDERER=cairo NO_COLOR=1
    export GIO_USE_VFS=local GVFS_DISABLE_FUSE=1 EGL_LOG_LEVEL=fatal
    pids=()
    for machine in '' "$fixtures"/*/; do
        [[ -z $machine || -d $machine/proc ]] || continue
        home=$work/$(basename "${machine:-this-machine}")
        mkdir -p "$home"
        HOME=$home XDG_CONFIG_HOME=$home/config XDG_STATE_HOME=$home/state \
            XDG_CACHE_HOME=$home/cache XDG_DATA_HOME=$home/data \
            dbus-run-session -- "$0" --inside "$binary" "$machine" &
        pids+=($!)
    done
    failed=0
    for pid in "${pids[@]}"; do
        wait "$pid" || failed=1
    done
    exit "$failed"
fi

binary=$2
machine=$3
name=$(basename "${machine:-this machine}")
out=$HOME/output

call() {
    gdbus call --session --timeout 10 --dest "$app_id" --object-path "$object" "$@" >/dev/null
}

activate() { # <action> [<parameter>]
    call --method org.gtk.Actions.Activate "$1" "[${2:-}]" "{}" ||
        fail "no answer to $1 ${2:-}"
}

fail() {
    echo "FAILED on $name: $1"
    sed 's/^/    /' "$out"
    kill -KILL "$pid" 2>/dev/null || true
    exit 1
}

if [[ -n $machine ]]; then
    export TUXVITALS_SYSROOT=$machine
fi
"$binary" >"$out" 2>&1 &
pid=$!

for i in $(seq 100); do
    if call --method org.gtk.Actions.List 2>/dev/null; then break; fi
    kill -0 "$pid" 2>/dev/null || fail "it ended by itself"
    [[ $i -lt 100 ]] || fail "it does not start"
    sleep 0.2
done
sleep 2 # the first readings
for page in "${pages[@]}"; do
    activate show-page "<'$page'>"
    sleep 0.5
done
for action in find preferences shortcuts about; do
    activate "$action"
    sleep 0.5
done
activate quit

for i in $(seq 50); do
    kill -0 "$pid" 2>/dev/null || break
    [[ $i -lt 50 ]] || fail "it does not quit"
    sleep 0.2
done
status=0
wait "$pid" || status=$?
[[ $status -eq 0 ]] || fail "exit status $status"

# A machine without a part has no page for it, and the fake ones hold only
# the files their test needs. GTK's own frame clock grumbles now and then, and
# Mesa without a graphics card.
# Nothing else may be said.
expected='module disabled|gdk_frame_timings_|EGL warning: |EGL: warning: '
if [[ -n $machine ]]; then
    expected+='|error\.kind="io\.not_found"'
fi
complaints=$(grep -vE "$expected|^[[:space:]]*$" "$out" || true)
[[ -z $complaints ]] || fail "it complained"
echo "ok on $name"
