#!/bin/sh
# Run by `meson install`: make the system service usable right after an
# install from source. Packages (which install into a staging folder) do this
# themselves, each distribution in its own way.
set -eu

sysusers=$1

[ -z "${DESTDIR:-}" ] || exit 0
[ "$(id -u)" -eq 0 ] || exit 0

# The user the service runs as.
if command -v systemd-sysusers >/dev/null 2>&1; then
    systemd-sysusers "$sysusers"
fi
# The unit just installed.
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
fi
