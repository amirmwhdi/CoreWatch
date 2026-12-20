<p align="center">
  <img src="data/icons/io.github.amirmwhdi.Corewatch.svg" alt="Corewatch logo" width="128" height="128">
</p>

<h1 align="center">Corewatch: Linux System and GPU Monitor for GNOME</h1>

<p align="center">
  <strong>Everything your Linux system is doing, in one place.</strong><br>
  A fast, native system monitor and task manager for the GNOME desktop, written in Rust with GTK4 and libadwaita.
</p>

<p align="center">
  <a href="https://github.com/amirmwhdi/CoreWatch/actions/workflows/ci.yml"><img src="https://github.com/amirmwhdi/CoreWatch/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/amirmwhdi/CoreWatch/releases"><img src="https://img.shields.io/github/v/release/amirmwhdi/CoreWatch?include_prereleases&label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue" alt="License: GPL-3.0-or-later"></a>
  <img src="https://img.shields.io/badge/platform-Linux-informational" alt="Platform: Linux">
  <img src="https://img.shields.io/badge/GTK-4.14%2B-4a86cf" alt="GTK 4.14 or newer">
</p>

<p align="center">
  <a href="#a-quick-tour">Tour</a> •
  <a href="#features">Features</a> •
  <a href="#install">Install</a> •
  <a href="#build-from-source">Build</a> •
  <a href="#privacy-and-permissions">Privacy</a> •
  <a href="#contributing">Contributing</a>
</p>

<p align="center">
  <img src="data/screenshots/light/overview.png" alt="Corewatch, a Linux system monitor: Overview page in the light style" width="49%">
  <img src="data/screenshots/dark/overview.png" alt="Corewatch, a Linux system monitor: Overview page in the dark style" width="49%">
</p>

---

Corewatch is a system monitor and task manager for Linux. It shows what your
computer is doing right now: how busy the processor (CPU) and graphics card
(GPU: NVIDIA, AMD or Intel) are, how much memory is in use, which drives and
network connections are working, how warm everything is, and which apps are
responsible. It reads everything straight from the Linux kernel, so it
starts in an instant and stays light while it runs.

It is made to feel at home on a modern Linux desktop. It follows your light
or dark style and your accent color, fits a phone-sized window as well as a
large monitor, and runs as a normal user, without a password. Only a few extra
readings, such as the processor's power, need the optional
[administrator access](#administrator-access).

> **Status: 0.7, preview.** Corewatch is young and changing quickly. Bug
> reports and ideas are very welcome in
> [Issues](https://github.com/amirmwhdi/CoreWatch/issues).

## A quick tour

### Overview

Every resource on one page, each with a live graph. Click a card to open its
page. The sidebar keeps the most important number of each page in view, so
you can watch the processor while you look at your disks.

### Processes

<p align="center">
  <img src="data/screenshots/light/processes.png" alt="Corewatch Processes page: Linux processes with CPU, memory and network use" width="80%">
</p>

Every running process with its app icon, CPU and memory use, and how fast it
is downloading and uploading. Sort by any column, search by name or process ID,
show only your own processes, and end a process (or force-stop one that does not
listen) right from the list.

### Processor

<p align="center">
  <img src="data/screenshots/dark/processor.png" alt="Corewatch Processor page: total and per-core CPU usage, frequency and sensors" width="80%">
</p>

Total usage over the last minute, a small graph for each logical core, the
processor's model, core and thread count and current frequency, its power
(from its energy counters, with [administrator access](#administrator-access)),
and its temperature sensors and fan.

### Graphics

<p align="center">
  <img src="data/screenshots/light/graphics.png" alt="Corewatch Graphics page: GPU load, clocks, video memory, temperature and power on Linux" width="80%">
</p>

A page for each graphics card, named the way you know it ("AMD Radeon
RX 580", "GeForce RTX 3060"), whether it is discrete or integrated: its
load and each engine (3D, compute, video), video and shared memory, core
and memory clock, every temperature sensor with its limit, power and its
limit, fans, voltage, PCIe link, why it is slowing down, the processes on
it, and its driver, VBIOS and board. See
[which cards report what](#graphics-cards).

### Disks

<p align="center">
  <img src="data/screenshots/dark/disks.png" alt="Corewatch Disks page: activity, speed and temperature of each drive" width="80%">
</p>

How busy each drive is, its read and write speed, its temperature, and how
full each mounted filesystem is.

### Network

<p align="center">
  <img src="data/screenshots/light/network.png" alt="Corewatch Network page: download and upload speed of each network interface" width="80%">
</p>

Download and upload speed of every connection, with its addresses, link speed
and Wi-Fi signal strength.

## Features

- **Overview** of every resource at a glance, with live graphs.
- **Processes:** a sortable table with app icons, CPU, memory, graphics
  card usage, download and upload speed, user and process ID; search by name or ID, "only my
  processes", End Process and Force Stop.
  **Group by App** puts every process of an app (its helpers and web
  content too) under the app's name and icon, with their total use, and
  ends them all at once.
  **Details** (Enter, or a double click) show a process's command line,
  program file, parent, start time, threads, disk reads and writes, and
  the network connections it has open; there it can be suspended and
  resumed, given a lower priority, or ended.
- **Processor:** total usage graph, one graph per logical core, model, cores
  and threads, current frequency; on hybrid processors (Intel 12th
  generation and later, ARM big.LITTLE) which cores are performance and
  which efficient.
- **Memory:** used, available, cache and buffers, swap, and a usage graph.
- **Pressure:** how much of the time tasks waited for the processor,
  memory or disks (the kernel's pressure stall information), on the
  Overview and on each of those pages: a better answer to "why is it slow"
  than the load average.
- **Graphics:** a page per card, discrete cards first: load graph and
  engines, memory, clocks, every temperature sensor with its limit, power,
  fans, voltage, PCIe link, slowdowns, the processes on the card, and its
  specifications. Warnings when a card nears its temperature limit, fills
  its video memory or stays slowed down. Cards plugged in later (an eGPU)
  show up on their own.
- **Disks:** activity graph, read and write speed, temperature and SMART
  health of each drive (hard disks, SATA SSDs and NVMe): a health
  percentage, and, opened, life left, bad sectors, power-on time, power
  cycles, unsafe shutdowns, data written and the last self-test; and the
  space left on each mounted filesystem.
- **Network:** download and upload graph per interface, addresses, link
  speed, Wi-Fi signal.
- **Sensors:** temperatures and fan speeds appear on the page they belong to
  (the CPU temperature, on Intel the average of its cores, and the CPU fan on
  the Processor page, drive temperatures on
  Disks, and so on); everything else, like motherboard sensors and case
  fans, is on the Sensors page.
- **Battery:** charge level graph and the charge over the last day (from
  UPower), charging status, time remaining, health,
  power draw and charge cycles, on laptops.
- **Alerts:** a notification when the processor or graphics card runs
  hot, memory or a drive is almost full, or a process keeps a core busy
  for five minutes; the limits are set in Preferences. Corewatch can keep
  watching in the background after its window closes.
- **Smooth graphs** that scroll continuously, like GNOME System Monitor. You
  can turn this off to save power, and it pauses by itself while the
  system's Power Saver mode is on. Corewatch itself takes about 2% of one
  core with the Processor page open (measured on a debug build drawing in
  software, the slowest case); a collector that takes longer than 250 ms
  is named in the log, since it would hold up every page.
- **Keyboard shortcuts:** Ctrl+1 to Ctrl+9 open the pages, Ctrl+F searches
  the processes, Delete ends the selected one; Ctrl+? lists them all.
- **Fits any screen:** the layout adapts down to 360 pixels wide.
- **Tells you when something goes wrong:** if a data source stops answering,
  a banner says so instead of showing stale numbers.

### Preferences

| Setting | Choices |
| --- | --- |
| Style | Follow the system, light, or dark |
| Update speed | Every 0.5, 1 or 2 seconds |
| Open on | A page of your choice, or the page you had open last |
| Graph history | 1, 5 or 15 minutes, or an hour |
| Smooth graphs | On or off |
| Temperature | °C or °F |
| Sizes | Binary (KiB, MiB) or decimal (kB, MB) |
| Network speed | Bytes or bits per second |
| Administrator access | Turn the system service on or off (see [below](#administrator-access)) |

### Graphics cards

| Card | What Corewatch shows |
| --- | --- |
| AMD (amdgpu) | Load, memory controller, video and shared memory, clocks, edge, junction and memory temperatures with limits, power and its limit range, fan speed and duty, voltage, PCIe link, VBIOS |
| NVIDIA, proprietary driver | Load, video encoder and decoder, video memory, clocks, temperature with limits, power, energy, every fan, PCIe link and traffic, why it slows down, performance state, VBIOS, MIG instances, every user's processes; read through NVML (`libnvidia-ml.so.1`, which comes with the driver) |
| NVIDIA, nouveau | Temperature, fan, power and voltage |
| Intel (i915, xe) | Load (from the time the GPU spends idle), clock, and on Arc cards every temperature, power, fans, voltage and why it slows down |
| ARM (Mali, VideoCore, Adreno, …) | Name from the device tree, clock, temperature, and load from your processes |

A laptop's graphics card that is asleep to save power is shown as asleep and
is not woken up just to be measured. A discrete card that has been idle for
a few seconds is left alone for a while, as reading its values keeps it
awake, so it can fall asleep; an NVIDIA card's NVML is closed for the same
reason. Virtual machines' graphics and display-only chips (a server's
management controller) are listed on the overview, without a page.

### Good to know

- Corewatch is in English, whatever the language of the system.
- Graphics card usage per process comes from the driver: amdgpu, Intel
  (i915, xe) and other drivers that report it in `/proc/<pid>/fdinfo`, and
  the proprietary NVIDIA driver through NVML. Like the network speeds, it
  is shown for your own processes unless
  [administrator access](#administrator-access) is on, each on the card it
  runs on, with its graphics memory; inside Flatpak only NVIDIA cards
  report it.
- Download and upload speeds per process count TCP traffic, not UDP or QUIC
  (video calls, games, and HTTP/3 in browsers go uncounted). A container
  with a network of its own (Docker, Podman) is counted whole, UDP
  included, on its first process. For other users' processes and
  containers they are only shown with administrator access.
- Installed memory modules (type, speed, slots, maker) come from the
  firmware, through udev or administrator access. Virtual machines and
  most ARM boards do not describe them.
- SATA drives show a temperature through UDisks when the kernel's
  `drivetemp` module is not loaded. Drive health comes from UDisks too, so
  it needs UDisks running. UDisks refreshes both about every ten minutes.
- NVMe drives and most SSDs report their own life left. Hard disks do not,
  so their percentage (shown as "~92%") is an estimate: it drops by one
  point per bad sector, and to the lowest margin of the drive's
  reliability attributes (reallocated, pending and uncorrectable sectors,
  spin-up retries) above their thresholds.

## Corewatch and other Linux system monitors

If you are looking for an alternative to GNOME System Monitor, Mission Center
or Resources, here is what each is good at. They overlap a lot, so try more
than one:

- **Corewatch** shows download and upload speed per process without extra
  setup (TCP only, see [Good to know](#good-to-know)), the SMART health of
  your drives, pressure stall information, and alerts when something runs
  hot or full. It is young, still a preview, and in English only.
- **[Mission Center](https://missioncenter.io/)** can also view and control
  system services (systemd and OpenRC), and is on Flathub and Snap.
- **[Resources](https://apps.gnome.org/app/net.nokyan.Resources/)** aims for a
  balance between detail and simplicity, also shows NPUs, and is on Flathub.

## Install

Every [release](https://github.com/amirmwhdi/CoreWatch/releases) has packages
for x86_64 and aarch64 (the Arch package is x86_64 only). Each file is
named `corewatch-<version>-<architecture>.<format>`, so the release lists
each architecture's packages together: `x86_64` for ordinary PCs and
laptops, `aarch64` for ARM machines. In 0.7.0 and older releases all but the
Flatpak have `linux-` before the architecture, and the `.deb` files say
`amd64` and `arm64` instead.

| Package | For |
| --- | --- |
| `.flatpak` | Any distribution with Flatpak |
| `.deb` | Ubuntu 24.04 LTS and newer and the distributions built on it (Linux Mint 22, Pop!_OS 24.04), Debian 13 and newer |
| `.rpm` | Fedora (the spec in `packaging/rpm` builds on openSUSE too) |
| `.pkg.tar.zst`, `.pacman` | Arch Linux and its derivatives (Manjaro, EndeavourOS, CachyOS); the same package under two names |
| `.AppImage` | Any distribution with GTK 4.14 and libadwaita 1.5 or newer installed |

Download the one file for your system, then run its line in the folder you
saved it to:

```sh
flatpak install --user ./corewatch-*.flatpak
sudo apt install ./corewatch-*.deb
sudo dnf install ./corewatch-*.rpm
sudo pacman -U ./corewatch-*.pkg.tar.zst   # or the .pacman file
```

Releases contain only installable packages: the program, its desktop entry,
icon and metainfo. Recipes for distribution repositories are in
`packaging/`: the AUR PKGBUILD and the Fedora COPR spec build from the tag
tarball GitHub serves, and the Debian package builds offline from a tarball
with vendored crates (`scripts/vendored-tarball.sh`).

## Build from source

Corewatch needs GTK 4.14 or newer, libadwaita 1.5 or newer, and Rust 1.92
or newer (the GTK bindings need it; Debian 13's and Ubuntu 24.04's own
`rustc` are older, so Rust comes from rustup). On libadwaita 1.5 the graphs
use the theme's accent color; 1.6 and newer follow the accent the user
picks.

| Distribution | Install build dependencies |
| --- | --- |
| Arch | `sudo pacman -S --needed gtk4 libadwaita blueprint-compiler pkgconf base-devel rustup && rustup default stable` |
| Debian 13 | `sudo apt install libgtk-4-dev libadwaita-1-dev blueprint-compiler pkg-config build-essential`, then Rust from [rustup.rs](https://rustup.rs) |
| Fedora 42+ | `sudo dnf install gtk4-devel libadwaita-devel blueprint-compiler gcc`, then Rust from [rustup.rs](https://rustup.rs) |
| Ubuntu 24.04+ | same as Debian |

Run it straight from the source tree:

```sh
cargo run -p corewatch --release
```

To install it with its desktop entry, icon and AppStream metadata, use Meson
(1.3 or newer):

```sh
meson setup build --prefix=/usr/local
meson compile -C build
sudo meson install -C build
```

`meson test -C build` validates the desktop entry and the metainfo when
`desktop-file-validate` and `appstreamcli` are installed.

Useful while developing:

```sh
cargo run -p corewatch -- --verbose                   # detailed logs in the terminal
COREWATCH_LOG=corewatch_core=debug cargo run -p corewatch   # custom log filter
cargo run -p corewatch-core --example print           # CPU and memory in the terminal, no GUI
COREWATCH_SYSROOT=crates/core/tests/fixtures/basic \
    cargo run -p corewatch                            # read a fake /proc and /sys
cargo test --workspace                                # the tests (see tests/README.md)
```

## Privacy and permissions

Corewatch reads `/proc` and `/sys` and nothing leaves your computer. It never
connects to the internet, and it needs no root password.

### Administrator access

Linux shows a user only their own processes' open files, and since 5.10 only
root may read the processor's energy counters (RAPL). Without root, then,
Corewatch cannot show:

- the graphics card use and graphics memory of other users' processes
  (the proprietary NVIDIA driver is the exception: NVML reports everyone's);
- their download and upload speeds, and in their details window their disk
  reads and writes, program file and network connections;
- the processor's power, and the power of Intel integrated graphics.

The `.deb`, `.rpm` and Arch packages come with a small system service,
`corewatch-daemon`, that reads these for Corewatch, the way LACT's service
does for it. It is installed turned off. **Preferences > Administrator
Access > Turn On** runs `pkexec systemctl enable --now
corewatch-daemon.service`: polkit asks for an administrator's password once,
and from then on the service starts with the computer and Corewatch uses it
without asking again. **Turn Off** disables it the same way.

The service does not run as root: it runs as its own `corewatch` user
(created by the package through `sysusers.d`) with only the two
capabilities it reads with (`CAP_SYS_PTRACE` to read other users'
`/proc/<pid>`, `CAP_DAC_READ_SEARCH` for root-only files such as the energy
counters), limited by systemd to local sockets and the system calls of an
ordinary service. It cannot write to any system file. It only reads, and only what a
fixed set of requests names; no request takes a path, and of a process's
open files it reads only the graphics cards' (`/dev/dri/*`). It answers only
root and members of the `wheel`, `sudo` or `admin` group, checked from the
connection's credentials, which the kernel provides, and checked again every
minute while a connection stays open. It logs who connected to the journal
(`journalctl -u corewatch-daemon`). Packages restart it when they upgrade
it; if a different version still runs, Preferences offers to restart it. The protocol is
described in `crates/core/src/helper/mod.rs`.

The Flatpak and the AppImage cannot install a system service, so there the
option is shown turned off with the reason. Running Corewatch itself as root
also shows everything, but is not recommended for a desktop app.

The Flatpak asks for a few extra permissions, each one explained in
[`packaging/flatpak/README.md`](packaging/flatpak/README.md): it reads the
host's processes, app icons and graphics card names, asks UDisks for drive
temperatures and health, and runs the host's `kill` when you end a process. Two of them
are broader than a monitor would like, and are worth knowing about:

- **Network access** (`--share=network`) is only there so the sandbox sees
  your computer's network interfaces instead of an empty one of its own.
  Corewatch opens no internet connection.
- **Running commands outside the sandbox** (`--talk-name=org.freedesktop.Flatpak`)
  lets the Processes page see every process and act on the one you choose.
  What it runs on the host is fixed in the code: small shell scripts that
  read `/proc` (`crates/core/src/process/source.rs` and `details.rs`), and
  `kill` or `renice` for the process you picked; nothing else.

If you would rather not grant either, install the `.deb`, `.rpm` or Arch
package instead, which need no extra permissions, or take them away from
the Flatpak:

```sh
flatpak override --user --unshare=network --no-talk-name=org.freedesktop.Flatpak \
    io.github.amirmwhdi.Corewatch
```

The Network page then shows only the sandbox's own loopback, and the
Processes page says its data is unavailable; every other page works as
before. `flatpak override --user --reset io.github.amirmwhdi.Corewatch`
gives the permissions back.

## Logs and bug reports

Corewatch writes a log file to `~/.local/state/corewatch/logs/` (one file per
day, the last 7 kept). Inside Flatpak the folder is under
`~/.var/app/io.github.amirmwhdi.Corewatch/`. The terminal only shows warnings
unless you pass `--verbose`.

When reporting a bug, attach today's log file. Its first lines say which
versions of Corewatch, GTK, libadwaita, the kernel and the distribution were
running, and which modules were enabled or disabled and why. Logs never leave
your computer unless you attach them yourself.

To see whether Corewatch reads your machine right, compare every value it
shows with what the system's own tools report (`lscpu`, `free`, `df`,
`lsblk`, `sensors`, `ip`, `iw`, `ethtool`, `upower`, `nvidia-smi`,
`smartctl`, `dmidecode`, `ps`):

```sh
corewatch --check-readings
sudo corewatch --check-readings   # power, installed memory, SATA drive temperatures
```

Each value is marked `ok`, `~` (a value that moves, read a moment apart),
`DIFF` (wrong), `MISS` (a tool reports it and Corewatch does not) or `-`
(no tool to compare with, and why). Install `lm-sensors` for the sensors.

When a value is wrong or missing on your hardware, also attach a copy of the
system files Corewatch reads:

```sh
corewatch --dump-hardware
```

It saves `~/corewatch-hardware-<date>.tar.gz`, without processes, serial
numbers or network addresses, which lets the bug be reproduced and turned
into a test ([tests/HARDWARE.md](tests/HARDWARE.md)).

## Contributing

### Project layout

```
crates/core       corewatch-core: reads /proc and /sys, no GTK
crates/app        corewatch: the GTK app
crates/daemon     corewatch-daemon: the optional system service (administrator access)
data/ui/stable    Blueprint files for the UI, compiled into the binary
data              desktop entry, metainfo, icon (installed by Meson)
packaging         Flatpak manifest, Arch PKGBUILD, Debian and RPM packaging
tests             the checks and tests CI used to run, on your machine
release           build the release packages and publish them on GitHub
```

The UI layout is written in
[Blueprint](https://gnome.pages.gitlab.gnome.org/blueprint-compiler/).
`crates/app/build.rs` compiles it with `blueprint-compiler` and embeds it in
the binary together with `data/style.css`, so `cargo build` alone produces a
complete program.

Every resource is a **module**: one `Collector` in `corewatch-core` that
fills one field of `Snapshot`, and one `ResourcePage` in the app that shows
it. Modules are registered in one place, `crates/app/src/modules/mod.rs`.

### Testing

Every push and pull request runs the CI workflow on GitHub
(`.github/workflows/ci.yml`): formatting, Clippy, the tests, the desktop
entry and metainfo and a release build on Ubuntu 24.04 (the oldest GTK and
libadwaita), Debian 13, Fedora and Arch; the system service under a real
systemd; and the Flatpak. On your own machine:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

[`tests/README.md`](tests/README.md) has the details: what each CI job
checks, and where the tests and the fake `/proc` and `/sys` trees are.

### Adding a module

1. `crates/core/src/<name>/`: parser with unit tests, `<Name>Sample`, `<Name>Collector`
2. `crates/core/src/lib.rs` and `snapshot.rs`: `pub mod <name>;` and one `Snapshot` field
3. `crates/app/src/modules/<name>.rs`: the page and `pub const MODULE`
4. `crates/app/src/modules/mod.rs`: `pub mod <name>;` and `<name>::MODULE` in `all()`

The window and the sampler never change when a module is added.

### Releasing

The version is written in Cargo, Meson, the metainfo and every packaging
recipe. `scripts/version.sh` moves them all at once, and CI fails when
they disagree:

```sh
scripts/version.sh                          # the current version
scripts/version.sh check                    # do all files agree?
scripts/version.sh bump 0.4.0 notes.txt     # new version, one note per line
```

The notes become the metainfo release and the Debian and RPM changelog
entries. Then commit `release: <version>`, tag `v<version>` and push the
tag:

```sh
git commit -am "release: 0.7.0"
git tag v0.7.0
git push && git push origin v0.7.0
```

The Release workflow (`.github/workflows/release.yml`) then builds every
package on GitHub, for x86_64 and ARM: `.deb` and AppImage on Ubuntu
24.04, `.rpm` on Fedora, the Arch package and the Flatpak. It publishes
them as a GitHub release with a `SHA256SUMS` (a pre-release when the
version has a `-`), and fills in the tag's commit in the Flathub manifest
on `main`; then update the Flathub repository
(`packaging/flathub/README.md`). Run the workflow by hand (Actions →
Release → Run workflow) to build the packages without publishing them.

## License

Corewatch is free software, released under the GNU General Public License,
version 3 or any later version. See [LICENSE](LICENSE).

Copyright © 2026 Amirmahdi ([@amirmwhdi](https://github.com/amirmwhdi))
