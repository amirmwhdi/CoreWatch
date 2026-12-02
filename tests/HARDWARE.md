# Testing on real hardware

The collectors are tested against fake `/proc` and `/sys` trees written by
hand. Those trees hold what the kernel documentation says the drivers
report; a real machine can report something else. A copy of a real
machine's files closes that gap.

## Checking a machine's readings

`corewatch --check-readings` (and `sudo corewatch --check-readings`) reads
the machine as the app does and puts each value next to what the system's
own tools report: `lscpu` and `vmstat` for the processor, `free` for memory,
`lsblk`, `df` and `smartctl` for disks, `ip`, `iw` and `ethtool` for the
network, `upower` for batteries, `nvidia-smi` and `sensors` for graphics
cards, `sensors` for every other temperature and fan, and `ps` for
processes. Its output, with a copy of the files below, makes a bug report
that can be turned into a test. `src/check/` in `corewatch-core` is the
code; `cargo run -p corewatch-core --example check` runs it without GTK.

## Getting a copy

On the machine:

```sh
corewatch --dump-hardware
# or, from the Flatpak
flatpak run io.github.amirmwhdi.Corewatch --dump-hardware
```

This writes `~/corewatch-hardware-<date>.tar.gz`: the `/proc` and `/sys`
files Corewatch reads, and nothing else. It holds no processes (so no
program names or users), no serial numbers, UUIDs or WWIDs, no network
addresses and no monitor EDIDs. `src/dump.rs` in `corewatch-core` lists
exactly what is copied and what is left out.

Run it once as your user. For the files only root can read (the processor's
energy counters), run it once more with `sudo` and send both.

## Looking at it

The copy is laid out as Corewatch reads it, so Corewatch can show it:

```sh
tar -xzf corewatch-hardware-20261201-120000.tar.gz
COREWATCH_SYSROOT=$PWD/corewatch-hardware-20261201-120000 corewatch
```

Values are frozen at the moment of the copy: speeds and loads read zero.

## Making it a test

Put the extracted folder in `crates/core/tests/fixtures/real/<machine>/`
(name it after the hardware: `ryzen-5800x-rx6800`, `thinkpad-t14-gen3`).
`real_machines_read_cleanly` in `crates/core/tests/collectors.rs` runs
every collector on every folder there and fails on what should never
happen: a panic, a temperature no sensor can read, a fan that never turned,
a processor without a name. Add assertions for what that machine showed
wrong, then fix the code.

## The machines that matter

Each row is hardware the code treats in its own way. A copy of each is the
goal; the last column says whether one is in `fixtures/real/`.

| Machine | What it exercises | Copy |
| --- | --- | --- |
| Desktop, AMD Ryzen + Radeon (amdgpu) | k10temp Tctl/Tdie, nct67xx sensors, amdgpu discrete | — |
| Desktop, Intel + NVIDIA (proprietary driver) | coretemp, NVML, it87 sensors | — |
| Laptop, Intel with integrated graphics | i915/xe RC6 load, RAPL uncore, battery, Wi-Fi | — |
| Laptop, hybrid Intel + NVIDIA | the NVIDIA card asleep, runtime PM | — |
| Laptop, Ryzen APU | APU package power, carve-out video memory | — |
| Raspberry Pi 5 / an RK3588 board | ARM processor name, thermal zones, V3D/Mali | — |
| Virtual machine (QEMU or VirtualBox) | no frequency, no sensors, virtio disks | — |
| A ZFS system (Proxmox, Ubuntu on ZFS) | ARC in memory, ZFS datasets | — |
