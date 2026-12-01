#!/bin/sh
# Run by tests/service.sh inside a container booted with systemd.
set -eu
cd /src
cargo build -q -p corewatch-daemon
cp "$CARGO_TARGET_DIR/debug/corewatch-daemon" /usr/libexec/corewatch-daemon
sed "s|@libexecdir@|/usr/libexec|" crates/daemon/corewatch-daemon.service.in \
    >/etc/systemd/system/corewatch-daemon.service
cp crates/daemon/corewatch.sysusers /usr/lib/sysusers.d/corewatch.conf
systemd-sysusers corewatch.conf
systemctl daemon-reload
systemctl enable --now corewatch-daemon.service
sleep 1

pid=$(systemctl show -p MainPID --value corewatch-daemon)
grep -q "^Uid:[[:space:]]*$(id -u corewatch)[[:space:]]" "/proc/$pid/status"
# CAP_SYS_PTRACE (19) and CAP_DAC_READ_SEARCH (2), and nothing else.
grep -q "^CapAmb:[[:space:]]*0000000000080004" "/proc/$pid/status"
grep -q "^CapEff:[[:space:]]*0000000000080004" "/proc/$pid/status"

cat >/tmp/ask.py <<'EOF'
import socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect("/run/corewatch/daemon.sock")
f = s.makefile("rw")
greeting = f.readline().strip()
if len(sys.argv) > 1:
    print(greeting)
    sys.exit(0)
assert greeting == "V 1", greeting
f.write("p 1\n")
f.flush()
lines = []
while (line := f.readline().rstrip("\n")) != "E":
    lines.append(line)
assert any(l.startswith("X /") for l in lines), lines
assert any(l.startswith("I ") for l in lines), lines
# Memory modules and containers' traffic: answered (empty without tables
# or containers), never refused as unknown.
for request in ("d", "n"):
    f.write(request + "\n")
    f.flush()
    lines = []
    while (line := f.readline().rstrip("\n")) != "E":
        lines.append(line)
    assert not any(l.startswith("X ") for l in lines), (request, lines)
EOF
python3 /tmp/ask.py
test "$(su nobody -s /bin/sh -c 'python3 /tmp/ask.py greeting')" = "X denied"
echo "service: runs as corewatch, reads PID 1, refuses nobody"
