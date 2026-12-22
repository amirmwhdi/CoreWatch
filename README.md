<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/logo/tuxvitals-logo-dark.svg">
    <img src="data/logo/tuxvitals-logo-light.svg" alt="TuxVitals" width="452" height="128">
  </picture>
  <br>
  TuxVitals: Linux System and GPU Monitor for GNOME
</h1>

<p align="center">
  <strong>Everything your Linux computer is doing, in one place.</strong><br>
  A fast, native system monitor and task manager for the GNOME desktop,<br>
  written in Rust with GTK 4 and libadwaita.
</p>

<p align="center">
  <a href="https://github.com/amirmwhdi/TuxVitals/actions/workflows/ci.yml"><img src="https://github.com/amirmwhdi/TuxVitals/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/amirmwhdi/TuxVitals/releases"><img src="https://img.shields.io/github/v/release/amirmwhdi/TuxVitals?include_prereleases&label=release" alt="Latest release"></a>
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
  <img src="data/screenshots/light/overview.png" alt="TuxVitals, a Linux system monitor: the Overview page in the light style" width="49%">
  <img src="data/screenshots/dark/overview.png" alt="TuxVitals, a Linux system monitor: the Overview page in the dark style" width="49%">
</p>

TuxVitals shows what your computer is doing right now: how busy the processor
and the graphics card are, what fills the memory, which drives and networks
are working, how warm everything is, and which apps are behind it.

- **See who is responsible.** Processor, memory, graphics, disk and network
  use of every process, one by one or grouped by app.
- **Know your graphics card.** AMD, NVIDIA and Intel: load per engine, video
  memory, clocks, every temperature with its limit, power and fans.
- **Catch trouble early.** Drive health, and a notification when something
  runs hot or full.
- **Light and private.** It reads the Linux kernel's own numbers, needs no
  password, and never connects to the internet.

It follows your light or dark style and your accent color, and fits a
phone-sized window as well as a large monitor.

> **Status: 0.7, preview.** TuxVitals is young and changing quickly. Bug
> reports and ideas are very welcome in
> [Issues](https://github.com/amirmwhdi/TuxVitals/issues).

## A quick tour

### Overview

Every resource on one page, each with a live graph. Click a card to open its
page. The sidebar keeps the most important number of each page in view, so
you can watch the processor while you look at your disks.

### Processes

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/dark/processes.png">
    <img src="data/screenshots/light/processes.png" alt="TuxVitals Processes page: Linux processes with CPU, memory, GPU, download and upload use" width="85%">
  </picture>
</p>

Every process with its app's icon, its processor, memory and graphics use,
and how fast it is downloading and uploading. Sort by any column, search by
name, user or process ID, show whole apps instead of single processes, and
end what is stuck.

### Processor

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/dark/processor.png">
    <img src="data/screenshots/light/processor.png" alt="TuxVitals Processor page: total and per-core CPU usage, frequency, power and pressure" width="85%">
  </picture>
</p>

Total usage, a small graph for each logical core, the clock it really runs
at, and its temperatures and fan. Its power needs the optional
[administrator access](#administrator-access).

### Graphics

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/dark/graphics.png">
    <img src="data/screenshots/light/graphics.png" alt="TuxVitals Graphics page: GPU load, engines, video memory, temperature and power on Linux" width="85%">
  </picture>
</p>

A page for each graphics card, named the way you know it: its load and
engines, video memory, clocks, every temperature with its limit, power, fans,
PCIe link, why it is slowing down, and the processes on it. See
[which cards report what](#graphics-cards).

### Disks

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/dark/disks.png">
    <img src="data/screenshots/light/disks.png" alt="TuxVitals Disks page: activity, speed, temperature and SMART health of each drive" width="85%">
  </picture>
</p>

How busy each drive is, how fast it reads and writes, its temperature and its
SMART health, and how full each filesystem is.

### Network

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="data/screenshots/dark/network.png">
    <img src="data/screenshots/light/network.png" alt="TuxVitals Network page: download and upload speed of each network interface" width="85%">
  </picture>
</p>

Download and upload speed of every connection, with its addresses, link speed
and Wi-Fi signal.

There are pages for **memory**, down to the installed modules, for the other
**sensors** of your computer, and for the **battery** of a laptop, with its
charge over the last day.

<sub>The pictures show a made-up computer
([`scripts/screenshots`](scripts/screenshots)).</sub>

## Features

- **Overview** of every resource at a glance, with live graphs.
- **Processes:** a sortable table with app icons, CPU, memory, graphics
  card usage, download and upload speed, user and process ID; search by
  name, user or ID, "only my processes", End Process and Force Stop.
  TuxVitals warns before it ends something your desktop depends on, and
  offers Force Stop when a process does not end.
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
- **Memory:** used, available, cache and buffers, swap, compressed memory
  (zram and zswap), the installed modules (type, speed, slots, maker), and a
  usage graph.
- **Pressure:** how much of the time tasks waited for the processor,
  memory or disks (the kernel's pressure stall information), on the
  Overview and on each of those pages: a better answer to "why is it slow"
  than the load average.
- **Graphics:** a page per card, discrete cards first: load graph and
  engines, memory, clocks, every temperature sensor with its limit, power,
  fans, voltage, PCIe link, slowdowns, the processes on the card, and its
  specifications. Warnings when a card nears its temperature limit, fills
  its video memory or stays slowed down. Cards plugged in later (an eGPU)
  show up on their own, and go when they are unplugged.
- **Disks:** activity graph, read and write speed, temperature and SMART
  health of each drive (hard disks, SATA SSDs and NVMe): a health
  percentage, and, opened, life left, bad sectors, power-on time, power
  cycles, unsafe shutdowns, data written and the last self-test; and the
  space left on each mounted filesystem.
- **Network:** download and upload graph per interface, addresses, link
  speed, Wi-Fi signal. Bridges, bonds and VLANs show when they have an
  address, and are not counted twice.
- **Sensors:** temperatures and fan speeds appear on the page they belong to
  (the CPU temperature and the CPU fan on the Processor page, drive
  temperatures on Disks, and so on); everything else, like motherboard
  sensors and case fans, is on the Sensors page.
- **Battery:** charge level graph and the charge over the last day (from
  UPower), charging status, time remaining, health,
  power draw and charge cycles, on laptops.
- **Alerts:** a notification when the processor or graphics card runs
  hot, memory or a drive is almost full, or an app keeps a core busy
  for five minutes; the limits are set in Preferences. TuxVitals can keep
  watching in the background after its window closes, and from the login
  on. It then reads every 5 seconds only.
- **Smooth graphs** that scroll continuously, like GNOME System Monitor. You
  can turn this off to save power, and it pauses by itself while the
  system's Power Saver mode or its reduced motion setting is on. Where
  nothing was measured, as while the computer slept, the line breaks.
- **One slow part does not stop the rest:** every resource is read on a
  thread of its own, so a drive or driver that does not answer leaves only
  its own page without data.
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
| Alerts | On or off, and the limits for temperature, memory and disks |
| Keep watching in the background | On or off |
| Start at login | On or off, without a window (not in the Flatpak) |
| Administrator access | Turn the system service on or off (see [below](#administrator-access)) |

### Graphics cards

| Card | What TuxVitals shows |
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

- TuxVitals is in English, whatever the language of the system.
- Graphics card usage per process comes from the driver: amdgpu, Intel
  (i915, xe) and other drivers that report it in `/proc/<pid>/fdinfo`, and
  the proprietary NVIDIA driver through NVML. Like the network speeds, it
  is shown for your own processes unless
  [administrator access](#administrator-access) is on, each on the card it
  runs on, with its graphics memory; inside Flatpak only NVIDIA cards
  report it.
- Download and upload speeds per process count TCP traffic, not UDP or QUIC
  (video calls, games, and HTTP/3 in browsers go uncounted), nor a
  connection that opens and closes between two updates. A container
  with a network of its own (Docker, Podman) is counted whole, UDP
  included, on its first process. For other users' processes and
  containers they are only shown with administrator access.
- Installed memory modules (type, speed, slots, maker) come from the
  firmware, through udev or administrator access. Virtual machines and
  most ARM boards do not describe them.
- SATA drives show a temperature through UDisks when the kernel's
  `drivetemp` module is not loaded. Drive health comes from UDisks too, so
  it needs UDisks running. UDisks refreshes both about every ten minutes.
- ZFS shows one line per pool, adding up its mounted datasets; snapshots and
  datasets that are not mounted are not in it.
- Inside Flatpak only the drives the sandbox sees are listed on the Disks
  page, by their device.
- NVMe drives and most SSDs report their own life left. Hard disks do not,
  so their percentage (shown as "~92%") is an estimate: it drops by one
  point per bad sector, and to the lowest margin of the drive's
  reliability attributes (reallocated, pending and uncorrectable sectors,
  spin-up retries) above their thresholds.

## TuxVitals and other Linux system monitors

If you are looking for an alternative to GNOME System Monitor, Mission Center
or Resources, here is what each is good at. They overlap a lot, so try more
than one:

- **TuxVitals** shows download and upload speed per process without extra
  setup (TCP only, see [Good to know](#good-to-know)), the SMART health of
  your drives, pressure stall information, and alerts when something runs
  hot or full. It is young, still a preview, and in English only.
- **[Mission Center](https://missioncenter.io/)** can also view and control
  system services (systemd and OpenRC), and is on Flathub and Snap.
- **[Resources](https://apps.gnome.org/app/net.nokyan.Resources/)** aims for a
  balance between detail and simplicity, also shows NPUs, and is on Flathub.

## Install

Every [release](https://github.com/amirmwhdi/TuxVitals/releases) has packages
for x86_64 and aarch64 (the Arch package is x86_64 only). Each file is
named `tuxvitals-<version>-<architecture>.<format>`, so the release lists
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
flatpak install --user ./tuxvitals-*.flatpak
sudo apt install ./tuxvitals-*.deb
sudo dnf install ./tuxvitals-*.rpm
sudo pacman -U ./tuxvitals-*.pkg.tar.zst   # or the .pacman file
```

Releases contain only installable packages: the program, its desktop entry,
icon and metainfo. Recipes for distribution repositories are in
`packaging/`: the AUR PKGBUILD and the Fedora COPR spec build from the tag
tarball GitHub serves, and the Debian package builds offline from a tarball
with vendored crates (`scripts/vendored-tarball.sh`).

### Coming from Corewatch

TuxVitals was called Corewatch up to version 0.7. The `.deb`, `.rpm` and Arch
packages replace the old one, and your settings are taken over at the first
start. Until the first release under the new name is out, the downloads of 0.7
still say `corewatch`. If you had Administrator Access on, turn it on again in Preferences:
the system service has a new name too. The Flatpak and the AppImage are
separate programs under the new name; remove the old one yourself.

## Build from source

TuxVitals needs GTK 4.14 or newer, libadwaita 1.5 or newer, and Rust 1.92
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
cargo run -p tuxvitals --release
```

To install it with its desktop entry, icon and AppStream metadata, use Meson
(1.3 or newer):

```sh
meson setup build --prefix=/usr/local
meson compile -C build
sudo meson install -C build
```

As root this also creates the user the [system service](#administrator-access)
runs as.

`meson test -C build` validates the desktop entry and the metainfo when
`desktop-file-validate` and `appstreamcli` are installed.

Useful while developing:

```sh
cargo run -p tuxvitals -- --verbose                   # detailed logs in the terminal
cargo run -p tuxvitals -- --background                # start without a window, to watch only
TUXVITALS_LOG=tuxvitals_core=debug cargo run -p tuxvitals   # custom log filter
cargo run -p tuxvitals-core --example print           # CPU and memory in the terminal, no GUI
TUXVITALS_SYSROOT=crates/core/tests/fixtures/basic \
    cargo run -p tuxvitals                            # read a fake /proc and /sys
cargo test --workspace                                # the tests (see tests/README.md)
```

## Privacy and permissions

TuxVitals reads `/proc` and `/sys` and nothing leaves your computer. It never
connects to the internet, and it needs no root password.

### Administrator access

Linux shows a user only their own processes' open files, and since 5.10 only
root may read the processor's energy counters (RAPL). Without root, then,
TuxVitals cannot show:

- the graphics card use and graphics memory of other users' processes
  (the proprietary NVIDIA driver is the exception: NVML reports everyone's);
- their download and upload speeds, and in their details window their disk
  reads and writes, program file and network connections;
- the processor's power, and the power of Intel integrated graphics.

The `.deb`, `.rpm` and Arch packages come with a small system service,
`tuxvitals-daemon`, that reads these for TuxVitals, the way LACT's service
does for it. It is installed turned off. **Preferences > Administrator
Access > Turn On** runs `pkexec systemctl enable --now
tuxvitals-daemon.service`: polkit asks for an administrator's password once,
and from then on the service starts with the computer and TuxVitals uses it
without asking again. **Turn Off** disables it the same way.

The service does not run as root: it runs as its own `tuxvitals` user
(created by the package through `sysusers.d`) with only the two
capabilities it reads with (`CAP_SYS_PTRACE` to read other users'
`/proc/<pid>`, `CAP_DAC_READ_SEARCH` for root-only files such as the energy
counters), limited by systemd to local sockets and the system calls of an
ordinary service. These are strong capabilities all the same, so the service
is kept small: it only reads, and only what a fixed set of requests names.
No request takes a path. Of a process's open files it tells which are
sockets, by number, and what the graphics cards' (`/dev/dri/*`) say about
their use; never the name of any other file. The energy counters are read at
most five times a second, whoever asks: read much faster, they would give
away what other programs compute. It answers only
root and members of the `wheel`, `sudo` or `admin` group, checked from the
connection's credentials, which the kernel provides, and checked again every
minute while a connection stays open. Any program running as such a user can
ask it too. It logs who connected to the journal
(`journalctl -u tuxvitals-daemon`). Packages restart it when they upgrade
it; if a different version still runs, Preferences offers to restart it. The protocol is
described in `crates/core/src/helper/mod.rs`.

The Flatpak and the AppImage cannot install a system service, so there the
option is shown turned off with the reason. Running TuxVitals itself as root
also shows everything, but is not recommended for a desktop app.

The Flatpak asks for a few extra permissions, each one explained in
[`packaging/flatpak/README.md`](packaging/flatpak/README.md): it reads the
host's processes, app icons and graphics card names, asks UDisks for drive
temperatures and health, and runs the host's `kill` when you end a process. Two of them
are broader than a monitor would like, and are worth knowing about:

- **Network access** (`--share=network`) is only there so the sandbox sees
  your computer's network interfaces instead of an empty one of its own.
  TuxVitals opens no internet connection.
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
    io.github.amirmwhdi.TuxVitals
```

The Network page then shows only the sandbox's own loopback, and the
Processes page says its data is unavailable; every other page works as
before. `flatpak override --user --reset io.github.amirmwhdi.TuxVitals`
gives the permissions back.

## Logs and bug reports

TuxVitals writes a log file to `~/.local/state/tuxvitals/logs/` (one file per
day, up to 50 MB, the last 7 kept). Inside Flatpak the folder is under
`~/.var/app/io.github.amirmwhdi.TuxVitals/`. The terminal only shows warnings
unless you pass `--verbose`.

When reporting a bug, attach today's log file. Its first lines say which
versions of TuxVitals, GTK, libadwaita, the kernel and the distribution were
running, and which modules were enabled or disabled and why. Logs never leave
your computer unless you attach them yourself.

To see whether TuxVitals reads your machine right, compare every value it
shows with what the system's own tools report (`lscpu`, `getconf`, `free`, `df`,
`lsblk`, `sensors`, `ip`, `iw`, `ethtool`, `upower`, `nvidia-smi`,
`smartctl`, `dmidecode`, `ps`):

```sh
tuxvitals --check-readings
sudo tuxvitals --check-readings   # power, installed memory, SATA drive temperatures
```

Each value is marked `ok`, `~` (a value that moves, read a moment apart),
`DIFF` (wrong), `MISS` (a tool reports it and TuxVitals does not) or `-`
(no tool to compare with, and why). Install `lm-sensors` for the sensors.

When a value is wrong or missing on your hardware, also attach a copy of the
system files TuxVitals reads:

```sh
tuxvitals --dump-hardware
```

It saves `~/tuxvitals-hardware-<date>.tar.gz`, which lets the bug be
reproduced and turned into a test ([tests/HARDWARE.md](tests/HARDWARE.md)).
Processes are left out, and serial numbers, network addresses, UUIDs and the
names of people, computers and folders are replaced. Issues are public, so
look through it before you attach it.

> [!WARNING]
> Do not share a copy made by version 0.7.0 or older (Corewatch): it holds serial
> numbers, your Wi-Fi card's address and your user name.

## Contributing

Bug reports, readings from unusual hardware, ideas and patches are all
welcome. [CONTRIBUTING.md](CONTRIBUTING.md) says how to report a problem, set
up the code, test a change and send it, and how the project is laid out.
Report a security problem privately, as [SECURITY.md](SECURITY.md) says.

## Releasing

The version is written in Cargo, Meson, the metainfo and every packaging
recipe. `scripts/version.sh` moves them all at once, and CI fails when
they disagree:

```sh
scripts/version.sh                          # the current version
scripts/version.sh check                    # do all files agree?
scripts/version.sh bump 0.4.0 notes.txt     # new version, one note per line
```

The notes become the metainfo release and the Debian and RPM changelog
entries. When the program looks different than before, take the screenshots again:
`scripts/screenshots/take.sh` runs it on a made-up computer, away from your
desktop, and replaces the pictures in `data/screenshots`.

Then commit `release: <version>`, tag `v<version>` and push the
tag:

```sh
git commit -am "release: 0.7.0"
git tag v0.7.0
git push && git push origin v0.7.0
```

The Release workflow (`.github/workflows/release.yml`) then runs the CI
workflow, which checks everything and builds and installs every package on
GitHub, for x86_64 and ARM: `.deb` and AppImage on Ubuntu 24.04, `.rpm` on
Fedora, the Arch package and the Flatpak. When all of it passed, it publishes
them as a GitHub release with a `SHA256SUMS` and an attestation of where they
were built, and pushes a branch with the tag's commit in the Flathub manifest
and its checksum in the PKGBUILD. Two steps are left for you, and the run's
summary links to them: open and merge the pull request of that branch, and
update the Flathub repository (`packaging/flathub/README.md`). The packages of any other CI run are kept
with it for three days, to try them.

## License

TuxVitals is free software, released under the GNU General Public License,
version 3 or any later version. See [LICENSE](LICENSE).

Copyright © 2026 Amirmahdi ([@amirmwhdi](https://github.com/amirmwhdi))
