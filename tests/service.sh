#!/bin/sh
# The system service under a real systemd, in the Debian test container:
# its user is created, it starts as that user with its two capabilities,
# answers root, reads PID 1 (another user's process to it), and refuses a
# user outside the administrator groups. The checks themselves are in
# tests/service-inside.sh, run inside the container.
#
#   tests/service.sh            (Podman or Docker; COREWATCH_ENGINE to choose)
set -eu
cd "$(dirname "$0")/.."
engine=${COREWATCH_ENGINE:-$(command -v podman || command -v docker)}
image=localhost/corewatch-test-debian
if ! "$engine" image inspect "$image" >/dev/null 2>&1; then
    tests/container.sh debian -- versions >/dev/null
fi
c=$("$engine" run -d --privileged --cgroupns=host \
    -v /sys/fs/cgroup:/sys/fs/cgroup:rw -v "$PWD:/src" \
    --tmpfs /run --tmpfs /run/lock "$image" /lib/systemd/systemd)
trap '"$engine" rm -f "$c" >/dev/null' EXIT
sleep 5
"$engine" exec \
    -e CARGO_TARGET_DIR=/src/target/containers/debian/target \
    -e CARGO_HOME=/src/target/containers/debian/cargo-home \
    "$c" sh /src/tests/service-inside.sh
