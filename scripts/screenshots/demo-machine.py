#!/usr/bin/env python3
"""A made-up desktop computer, for screenshots that show nobody's own.

Writes the /proc and /sys files TuxVitals reads into a folder, and keeps them
moving: a processor that works, a graphics card that plays a game, files
that are copied. TuxVitals shows it with TUXVITALS_SYSROOT=<folder>.

It also answers as UDisks on the bus named by DBUS_SYSTEM_BUS_ADDRESS (the
private one take.sh makes), for the health of the made-up drives, and sends
bytes to itself, so that the made-up programs have real connections.

Usage: demo-machine.py <folder>
"""

import math
import os
import pathlib
import random
import shutil
import socket
import sys
import threading
import time

import gi

gi.require_version("Gio", "2.0")
from gi.repository import Gio, GLib  # noqa: E402

ROOT = pathlib.Path(sys.argv[1])
CORES = 16
HZ = os.sysconf("SC_CLK_TCK")
PAGE = os.sysconf("SC_PAGE_SIZE")
UID = os.getuid()
STEP = 0.1
GIB = 1 << 30
MIB = 1 << 20
CARD = "0000:03:00.0"
GPU = f"sys/devices/pci0000:00/{CARD}"
APPS = "user.slice/user-1000.slice/user@1000.service/app.slice"
SESSION = "user.slice/user-1000.slice/user@1000.service/session.slice"

random.seed(7)


def write(path, text):
    """Replace the file whole: TuxVitals reads while this writes."""
    target = ROOT / path
    target.parent.mkdir(parents=True, exist_ok=True)
    new = target.with_name(target.name + ".new")
    new.write_text(text)
    new.rename(target)


def link(path, to):
    target = ROOT / path
    target.parent.mkdir(parents=True, exist_ok=True)
    if target.is_symlink():
        target.unlink()
    target.symlink_to(to)


def wave(t, seed, slow=17.0):
    """A load that comes and goes, 0 to 1."""
    a = math.sin(t / slow * 2 * math.pi + seed)
    b = math.sin(t / (slow * 0.37) * 2 * math.pi + seed * 2.3)
    c = math.sin(t / (slow * 0.13) * 2 * math.pi + seed * 5.1)
    return max(0.0, min(1.0, 0.5 + 0.27 * a + 0.16 * b + 0.08 * c))


# name, app's unit, share of a core, MiB, threads, share of the card,
# MiB on the card, bytes per second down and up, and to and from the disk
PROGRAMS = [
    ("supertuxkart", "app-gnome-supertuxkart-4120.scope", 2.1, 1240, 34, 0.62, 2310, 0, 0, 3 * MIB, 0),
    ("firefox", "app-gnome-firefox-2210.scope", 0.62, 742, 118, 0.06, 410, 4.2 * MIB, 210e3, 0, 1.2 * MIB),
    ("Isolated Web Co", "app-gnome-firefox-2210.scope", 0.48, 512, 31, 0, 0, 0, 0, 0, 0),
    ("Isolated Web Co", "app-gnome-firefox-2210.scope", 0.21, 388, 29, 0, 0, 0, 0, 0, 0),
    ("WebExtensions", "app-gnome-firefox-2210.scope", 0.05, 214, 27, 0, 0, 0, 0, 0, 0),
    ("vlc", "app-gnome-vlc-3307.scope", 0.22, 168, 24, 0.09, 180, 0, 0, 1.4 * MIB, 0),
    ("gnome-shell", "org.gnome.Shell@wayland.service", 0.31, 402, 32, 0.07, 356, 0, 0, 0, 0),
    ("nautilus", "app-gnome-org.gnome.Nautilus-2871.scope", 0.18, 131, 14, 0, 0, 0, 0, 38 * MIB, 36 * MIB),
    ("obsidian", "app-gnome-obsidian-3012.scope", 0.09, 356, 41, 0.01, 96, 0, 0, 0, 40e3),
    ("Telegram", "app-gnome-org.telegram.desktop-2954.scope", 0.06, 241, 38, 0.01, 88, 96e3, 22e3, 0, 0),
    ("kgx", "app-gnome-org.gnome.Console-3120.scope", 0.04, 74, 9, 0, 0, 0, 0, 0, 0),
    ("cargo", "app-gnome-org.gnome.Console-3120.scope", 0.9, 187, 17, 0, 0, 0, 0, 2 * MIB, 6 * MIB),
    ("rustc", "app-gnome-org.gnome.Console-3120.scope", 1.0, 611, 12, 0, 0, 0, 0, 0, 3 * MIB),
    ("fish", "app-gnome-org.gnome.Console-3120.scope", 0.0, 12, 3, 0, 0, 0, 0, 0, 0),
    ("pipewire", "pipewire.service", 0.05, 14, 3, 0, 0, 0, 0, 0, 0),
    ("wireplumber", "wireplumber.service", 0.02, 11, 6, 0, 0, 0, 0, 0, 0),
    ("xdg-desktop-portal", "xdg-desktop-portal.service", 0.0, 9, 5, 0, 0, 0, 0, 0, 0),
    ("gsd-media-keys", "org.gnome.SettingsDaemon.MediaKeys.service", 0.0, 10, 5, 0, 0, 0, 0, 0, 0),
    ("dbus-broker", "dbus-broker.service", 0.01, 4, 1, 0, 0, 0, 0, 0, 0),
    ("tuxvitals", "app-gnome-io.github.amirmwhdi.TuxVitals-4388.scope", 0.05, 62, 12, 0.01, 44, 0, 0, 0, 0),
]


class Program:
    def __init__(self, index, row):
        (self.name, self.unit, self.cpu, self.memory, self.threads, self.gpu,
         self.vram, self.down, self.up, self.read, self.written) = row
        self.pid = 2100 + index * 113
        self.seed = index * 1.7
        self.ticks = 4000.0 * (self.cpu + 0.05)
        self.gpu_ns = self.gpu * 9e10
        self.io = [self.memory * MIB, self.memory * MIB // 2]
        folder = f"proc/{self.pid}"
        write(f"{folder}/cmdline", f"/usr/bin/{self.name}\0")
        group = SESSION if self.name == "gnome-shell" else APPS
        write(f"{folder}/cgroup", f"0::/{group}/{self.unit}\n")
        (ROOT / folder / "fd").mkdir(exist_ok=True)
        if self.gpu or self.vram:
            link(f"{folder}/fd/9", "/dev/dri/renderD128")
        self.connection = None
        if self.down or self.up:
            self.connection = connect(self.down, self.up)
            inode = os.fstat(self.connection[0].fileno()).st_ino
            link(f"{folder}/fd/21", f"socket:[{inode}]")

    def step(self, t, dt):
        load = 0.55 + 0.9 * wave(t, self.seed, 9)
        self.ticks += self.cpu * load * HZ * dt
        self.gpu_ns += self.gpu * min(1.0, load) * 1e9 * dt
        self.io[0] += int(self.read * load * dt)
        self.io[1] += int(self.written * load * dt)
        folder = f"proc/{self.pid}"
        ticks = int(self.ticks)
        write(
            f"{folder}/stat",
            f"{self.pid} ({self.name}) S 1 {self.pid} {self.pid} 0 -1 4194560 0 0 0 0 "
            f"{ticks * 3 // 4} {ticks - ticks * 3 // 4} 0 0 20 0 {self.threads} 0 "
            f"{8000 + self.pid} 0 0" + " 0" * 28 + "\n",
        )
        pages = self.memory * MIB // PAGE
        write(f"{folder}/statm", f"{pages * 4} {pages + 4000} 4000 10 0 {pages} 0\n")
        write(f"{folder}/io", f"rchar: 0\nwchar: 0\nread_bytes: {self.io[0]}\nwrite_bytes: {self.io[1]}\n")
        if self.gpu or self.vram:
            write(
                f"{folder}/fdinfo/9",
                f"drm-driver:\tamdgpu\ndrm-client-id:\t{self.pid}\ndrm-pdev:\t{CARD}\n"
                f"drm-resident-vram:\t{self.vram * 1024} KiB\n"
                f"drm-engine-gfx:\t{int(self.gpu_ns)} ns\n"
                f"drm-engine-dec:\t{int(self.gpu_ns * 0.4) if self.name == 'vlc' else 0} ns\n",
            )


def connect(down, up):
    """Two ends of a connection to this computer itself, with traffic."""
    with socket.create_server(("127.0.0.1", 0)) as server:
        ours = socket.create_connection(server.getsockname())
        theirs, _ = server.accept()

    def send(end, rate):
        while True:
            try:
                end.sendall(b"\0" * max(1, int(rate * 0.1 * random.uniform(0.6, 1.4))))
            except OSError:
                return
            time.sleep(0.1)

    def receive(end):
        while True:
            try:
                if not end.recv(1 << 20):
                    return
            except OSError:
                return

    for target, args in ((send, (theirs, down)), (send, (ours, up)), (receive, (ours,)), (receive, (theirs,))):
        threading.Thread(target=target, args=args, daemon=True).start()
    return ours, theirs


def still():
    """Everything that does not move."""
    info = ""
    for cpu in range(CORES):
        core = cpu % 8
        info += (
            f"processor\t: {cpu}\nvendor_id\t: AuthenticAMD\n"
            "model name\t: AMD Ryzen 7 7700X 8-Core Processor\n"
            f"physical id\t: 0\ncore id\t\t: {core}\n\n"
        )
        base = f"sys/devices/system/cpu/cpu{cpu}"
        write(f"{base}/topology/core_cpus_list", f"{core},{core + 8}\n")
        write(f"{base}/topology/core_id", f"{core}\n")
        write(f"{base}/topology/physical_package_id", "0\n")
        write(f"{base}/cpufreq/cpuinfo_max_freq", "5573000\n")
    write("proc/cpuinfo", info)
    write("proc/sys/kernel/osrelease", "6.18.4\n")
    write(
        "proc/self/mountinfo",
        # How full it is comes from this computer: that is asked of the kernel.
        "22 1 259:2 / / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw\n",
    )
    write("proc/swaps", "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0 partition 8388604 262144 100\n")
    write("sys/block/zram0/mm_stat", f"{256 * MIB} {70 * MIB} {76 * MIB} 0 {80 * MIB} 0 0 0 0\n")

    write("sys/block/nvme0n1/size", "3907029168\n")
    write("sys/block/nvme0n1/queue/rotational", "0\n")
    write("sys/block/nvme0n1/removable", "0\n")
    write("sys/devices/nvme/nvme0/model", "Samsung SSD 990 PRO 2TB\n")
    link("sys/block/nvme0n1/device", "../../devices/nvme/nvme0")
    write("sys/block/sda/size", "7814037168\n")
    write("sys/block/sda/queue/rotational", "1\n")
    write("sys/block/sda/removable", "0\n")
    write("sys/devices/ata1/sda/model", "WDC WD40EFPX-68C6CN0\n")
    link("sys/block/sda/device", "../../devices/ata1/sda")

    write("sys/class/powercap/intel-rapl:0/name", "package-0\n")
    write("sys/class/powercap/intel-rapl:0/max_energy_range_uj", "65532610987\n")
    write("sys/class/hwmon/hwmon0/name", "k10temp\n")
    write("sys/class/hwmon/hwmon0/temp1_label", "Tctl\n")
    write("sys/class/hwmon/hwmon0/temp3_label", "Tccd1\n")
    write("sys/class/hwmon/hwmon1/name", "nvme\n")
    write("sys/class/hwmon/hwmon1/temp1_label", "Composite\n")
    write("sys/class/hwmon/hwmon1/temp1_crit", "84850\n")
    link("sys/class/hwmon/hwmon1/device", "../../../devices/nvme/nvme0")
    write("sys/class/hwmon/hwmon2/name", "drivetemp\n")
    link("sys/class/hwmon/hwmon2/device", "../../../devices/ata1/sda")
    write("sys/class/hwmon/hwmon3/name", "nct6799\n")
    for n, name in ((1, "SYSTIN"), (2, "CPUTIN")):
        write(f"sys/class/hwmon/hwmon3/temp{n}_label", f"{name}\n")

    write("sys/class/net/enp5s0/type", "1\n")
    write("sys/class/net/enp5s0/address", "02:00:5e:10:00:01\n")
    write("sys/class/net/enp5s0/operstate", "up\n")
    write("sys/class/net/enp5s0/speed", "2500\n")
    write("sys/class/net/enp5s0/ifindex", "2\n")
    (ROOT / "sys/class/net/enp5s0/device").mkdir(parents=True, exist_ok=True)
    write("sys/class/net/lo/type", "772\n")

    for name, value in (
        ("class", "0x030000"), ("vendor", "0x1002"), ("device", "0x73a5"),
        ("subsystem_vendor", "0x1002"), ("subsystem_device", "0x0e3a"),
        ("mem_info_vram_total", 16 * GIB), ("mem_info_gtt_total", 16 * GIB),
        ("mem_info_gtt_used", 180 * MIB), ("vbios_version", "113-4E441XT-O1Z"),
        ("current_link_speed", "16.0 GT/s PCIe"), ("max_link_speed", "16.0 GT/s PCIe"),
        ("current_link_width", 16), ("max_link_width", 16), ("boot_vga", 1),
        ("power/runtime_status", "active"), ("power/control", "on"),
    ):
        write(f"{GPU}/{name}", f"{value}\n")
    link(f"{GPU}/driver", "../../../bus/pci/drivers/amdgpu")
    link(f"sys/bus/pci/devices/{CARD}", f"../../../devices/pci0000:00/{CARD}")
    (ROOT / GPU / "drm/card1").mkdir(parents=True, exist_ok=True)
    (ROOT / GPU / "drm/renderD128").mkdir(parents=True, exist_ok=True)
    for node in ("card1", "renderD128"):
        link(f"{GPU}/drm/{node}/device", f"../../../{CARD}")
        link(f"sys/class/drm/{node}", f"../../devices/pci0000:00/{CARD}/drm/{node}")
    chip = f"{GPU}/hwmon/hwmon4"
    for name, value in (
        ("name", "amdgpu"), ("temp1_label", "edge"), ("temp2_label", "junction"), ("temp3_label", "mem"),
        ("temp1_crit", 100000), ("temp2_crit", 110000), ("temp3_crit", 108000),
        ("power1_cap", 284000000), ("power1_cap_min", 0), ("power1_cap_max", 327000000),
        ("pwm1_max", 255), ("in0_input", 1043),
    ):
        write(f"{chip}/{name}", f"{value}\n")
    link("sys/class/hwmon/hwmon4", f"../../devices/pci0000:00/{CARD}/hwmon/hwmon4")
    for ids in ("/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"):
        if os.path.exists(ids):
            link("usr/share/hwdata/pci.ids", ids)
            break

    modules = "E:MEMORY_ARRAY_MAX_CAPACITY=137438953472\nE:MEMORY_ARRAY_NUM_DEVICES=4\n"
    for n in range(4):
        used = n in (1, 3)
        modules += f"E:MEMORY_DEVICE_{n}_PRESENT={int(used)}\nE:MEMORY_DEVICE_{n}_LOCATOR=DIMM {n + 1}\n"
        if used:
            modules += (
                f"E:MEMORY_DEVICE_{n}_SIZE=17179869184\nE:MEMORY_DEVICE_{n}_FORM_FACTOR=DIMM\n"
                f"E:MEMORY_DEVICE_{n}_TYPE=DDR5\nE:MEMORY_DEVICE_{n}_SPEED_MTS=6000\n"
                f"E:MEMORY_DEVICE_{n}_CONFIGURED_SPEED_MTS=6000\nE:MEMORY_DEVICE_{n}_MANUFACTURER=G Skill Intl\n"
            )
    write("run/udev/data/+dmi:id", modules)


class Machine:
    def __init__(self):
        self.cpu = [[0.0, 0.0] for _ in range(CORES)]
        self.disk = {"nvme0n1": [41 * GIB, 28 * GIB, 0.0], "sda": [9 * GIB, 6 * GIB, 0.0]}
        self.net = [6.4 * GIB, 0.8 * GIB]
        self.energy = 9e9
        self.started = time.monotonic()
        self.last = self.started

    def step(self, programs):
        now = time.monotonic()
        t, dt = now - self.started, now - self.last
        self.last = now

        game = 0.45 + 0.5 * wave(t, 1.0, 26)
        lines, total = [], [0, 0]
        for cpu in range(CORES):
            busy = 0.06 + 0.72 * wave(t, cpu * 1.3, 11 + cpu % 5) * (0.9 if cpu < 8 else 0.45)
            self.cpu[cpu][0] += busy * HZ * dt
            self.cpu[cpu][1] += (1 - busy) * HZ * dt
            work, idle = (int(v) for v in self.cpu[cpu])
            total[0] += work
            total[1] += idle
            lines.append(f"cpu{cpu} {work} 0 0 {idle} 0 0 0 0 0 0")
            write(f"sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_cur_freq", f"{int(3.1e6 + 2.3e6 * busy)}\n")
        write("proc/stat", f"cpu {total[0]} 0 0 {total[1]} 0 0 0 0 0 0\n" + "\n".join(lines) + "\nbtime 1700000000\n")
        self.energy += (24 + 74 * wave(t, 1.3, 11)) * 1e6 * dt
        write("sys/class/powercap/intel-rapl:0/energy_uj", f"{int(self.energy)}\n")
        write("proc/uptime", f"{11520 + t:.2f} 90000.00\n")
        write("proc/loadavg", f"{4.1 + 2 * game:.2f} 3.84 3.10 4/1412 9000\n")

        used = 13.1 + 0.5 * wave(t, 3.0, 40)
        write(
            "proc/meminfo",
            f"MemTotal: {32 * GIB // 1024 - 700000} kB\nMemFree: 5200000 kB\n"
            f"MemAvailable: {int((31.3 - used) * GIB / 1024)} kB\nBuffers: 410000 kB\nCached: 12100000 kB\n"
            "SwapCached: 0 kB\nSReclaimable: 620000 kB\nSwapTotal: 8388604 kB\nSwapFree: 8126460 kB\n",
        )
        for what, level in (("cpu", 3.1), ("memory", 0.0), ("io", 6.4)):
            level *= 0.5 + wave(t, 2.0, 21)
            write(
                f"proc/pressure/{what}",
                f"some avg10={level:.2f} avg60={level * .8:.2f} avg300={level * .5:.2f} total=9000\n"
                f"full avg10={level * .4:.2f} avg60=0.00 avg300=0.00 total=100\n",
            )

        copy = wave(t, 0.4, 19)
        rates = {"nvme0n1": (210 * MIB * copy + 4e6, 90 * MIB * wave(t, 2.2, 14), 0.42 * copy + 0.03),
                 "sda": (3 * MIB * wave(t, 5, 13), 118 * MIB * copy, 0.86 * copy)}
        text = ""
        for major, (name, state) in zip((259, 8), self.disk.items()):
            read, written, busy = rates[name]
            state[0] += read * dt
            state[1] += written * dt
            state[2] += busy * 1000 * dt
            text += (f"{major} 0 {name} 9000 0 {int(state[0] // 512)} 500 9000 0 {int(state[1] // 512)} 800 0 "
                     f"{int(state[2])} 1300 0 0 0 0 0 0\n")
        write("proc/diskstats", text)

        self.net[0] += (4.3 * MIB + 17 * MIB * wave(t, 4.0, 15) ** 2) * dt
        self.net[1] += (0.3 * MIB + 2.4 * MIB * wave(t, 6.0, 10) ** 2) * dt
        write(
            "proc/net/dev",
            "Inter-|   Receive  |  Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes\n"
            "    lo: 5000 50 0 0 0 0 0 0 5000 50 0 0 0 0 0 0\n"
            f"enp5s0: {int(self.net[0])} 900 0 0 0 0 0 0 {int(self.net[1])} 700 0 0 0 0 0 0\n",
        )

        heat = 46 + 24 * (total[0] and wave(t, 1.6, 33))
        write("sys/class/hwmon/hwmon0/temp1_input", f"{int(heat * 1000)}\n")
        write("sys/class/hwmon/hwmon0/temp3_input", f"{int(heat * 1000) - 4250}\n")
        write("sys/class/hwmon/hwmon1/temp1_input", f"{int(41850 + 6000 * copy)}\n")
        write("sys/class/hwmon/hwmon2/temp1_input", "36000\n")
        write("sys/class/hwmon/hwmon3/temp1_input", "34000\n")
        write("sys/class/hwmon/hwmon3/temp2_input", f"{int(heat * 1000) - 9000}\n")
        for n, rpm in ((1, 820 + 9 * heat), (2, 640 + 4 * heat), (3, 712)):
            write(f"sys/class/hwmon/hwmon3/fan{n}_input", f"{int(rpm)}\n")
        write("sys/class/hwmon/hwmon3/fan2_label", "CPU_FAN\n")

        chip = f"{GPU}/hwmon/hwmon4"
        for name, value in (
            (f"{GPU}/gpu_busy_percent", int(100 * game)),
            (f"{GPU}/mem_busy_percent", int(46 * game)),
            (f"{GPU}/mem_info_vram_used", int((3.9 + 0.5 * game) * GIB)),
            (f"{GPU}/pp_dpm_sclk", f"0: 500Mhz\n1: {int(1200 + 1230 * game)}Mhz *\n2: 2430Mhz"),
            (f"{GPU}/pp_dpm_mclk", "0: 96Mhz\n1: 1218Mhz\n2: 2438Mhz *"),
            (f"{chip}/freq1_input", int((1200 + 1230 * game) * 1e6)),
            (f"{chip}/freq2_input", int(2438e6)),
            (f"{chip}/power1_average", int((46 + 214 * game) * 1e6)),
            (f"{chip}/temp1_input", int((44 + 20 * game) * 1000)),
            (f"{chip}/temp2_input", int((51 + 31 * game) * 1000)),
            (f"{chip}/temp3_input", int((54 + 22 * game) * 1000)),
            (f"{chip}/fan1_input", int(700 + 820 * game)),
            (f"{chip}/pwm1", int(50 + 70 * game)),
        ):
            write(name, f"{value}\n")

        for program in programs:
            program.step(t, dt)


UDISKS = """<node>
<interface name="org.freedesktop.DBus.ObjectManager">
<method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method></interface>
<interface name="org.freedesktop.UDisks2.NVMe.Controller">
<method name="SmartGetAttributes"><arg type="a{sv}" direction="in"/><arg type="a{sv}" direction="out"/></method></interface>
<interface name="org.freedesktop.UDisks2.Drive.Ata">
<method name="SmartGetAttributes"><arg type="a{sv}" direction="in"/><arg type="a(ysqiiixia{sv})" direction="out"/></method></interface>
</node>"""


def drives():
    """What UDisks says of the two drives."""
    base = "/org/freedesktop/UDisks2"
    now = int(time.time())
    v = GLib.Variant

    def block(device, drive):
        return {"org.freedesktop.UDisks2.Block": {
            "Device": v("ay", device.encode() + b"\0"), "Drive": v("o", f"{base}/drives/{drive}")}}

    return {
        f"{base}/drives/nvme": {
            "org.freedesktop.UDisks2.NVMe.Controller": {
                "SmartUpdated": v("t", now), "SmartPowerOnHours": v("t", 2841),
                "SmartCriticalWarning": v("as", []), "SmartSelftestStatus": v("s", "success")},
            "org.freedesktop.UDisks2.Drive": {"RotationRate": v("i", 0)}},
        f"{base}/drives/disk": {
            "org.freedesktop.UDisks2.Drive.Ata": {
                "SmartSupported": v("b", True), "SmartEnabled": v("b", True), "SmartUpdated": v("t", now),
                "SmartFailing": v("b", False), "SmartTemperature": v("d", 309.15),
                "SmartPowerOnSeconds": v("t", 3600 * 11260), "SmartNumAttributesFailing": v("i", 0),
                "SmartNumAttributesFailedInThePast": v("i", 0), "SmartNumBadSectors": v("x", 0),
                "SmartSelftestStatus": v("s", "success")},
            "org.freedesktop.UDisks2.Drive": {"RotationRate": v("i", 5400)}},
        f"{base}/block_devices/nvme0n1": block("/dev/nvme0n1", "nvme"),
        f"{base}/block_devices/sda": block("/dev/sda", "disk"),
    }


def answer(_bus, _sender, _path, interface, method, _args, call):
    v = GLib.Variant
    if method == "GetManagedObjects":
        call.return_value(v("(a{oa{sa{sv}}})", (drives(),)))
    elif interface.endswith("NVMe.Controller"):
        call.return_value(v("(a{sv})", ({
            "percent_used": v("y", 3), "avail_spare": v("y", 100), "spare_thresh": v("y", 10),
            "total_data_read": v("t", 31 * 10**12), "total_data_written": v("t", 19 * 10**12),
            "power_cycles": v("t", 612), "unsafe_shutdowns": v("t", 9), "media_errors": v("t", 0),
            "num_err_log_entries": v("t", 0)},)))
    else:
        rows = [(5, "reallocated-sector-count", 0, 200, 200, 140, 0, 3, {}),
                (10, "spin-retry-count", 0, 100, 100, 0, 0, 1, {}),
                (12, "power-cycle-count", 0, 100, 100, 0, 431, 1, {}),
                (197, "current-pending-sector", 0, 200, 200, 0, 0, 3, {}),
                (198, "offline-uncorrectable", 0, 200, 200, 0, 0, 3, {})]
        call.return_value(v("(a(ysqiiixia{sv}))", (rows,)))


def serve_udisks():
    address = os.environ.get("DBUS_SYSTEM_BUS_ADDRESS", "")
    if "tvshot" not in address:
        print("no private system bus: the drives' health is left out", file=sys.stderr)
        return
    bus = Gio.bus_get_sync(Gio.BusType.SYSTEM)
    objects, nvme, ata = Gio.DBusNodeInfo.new_for_xml(UDISKS).interfaces
    base = "/org/freedesktop/UDisks2"
    for path, interface in ((base, objects), (f"{base}/drives/nvme", nvme), (f"{base}/drives/disk", ata)):
        bus.register_object(path, interface, answer, None, None)
    Gio.bus_own_name_on_connection(bus, "org.freedesktop.UDisks2", Gio.BusNameOwnerFlags.NONE, None, None)


def main():
    shutil.rmtree(ROOT / "proc", ignore_errors=True)
    still()
    programs = [Program(i, row) for i, row in enumerate(PROGRAMS)]
    machine = Machine()
    machine.step(programs)
    serve_udisks()
    print("ready", flush=True)

    def tick():
        machine.step(programs)
        return GLib.SOURCE_CONTINUE

    GLib.timeout_add(int(STEP * 1000), tick)
    GLib.MainLoop().run()


if __name__ == "__main__":
    main()
