# Flatpak

```sh
flatpak install --user flathub org.gnome.Sdk//49 org.gnome.Platform//49 \
    org.freedesktop.Sdk.Extension.rust-stable//25.08
flatpak-builder --user --install --force-clean build-dir \
    packaging/flatpak/io.github.amirmwhdi.Corewatch.json
flatpak run io.github.amirmwhdi.Corewatch
```

`cargo-sources.json` lists every crate in `Cargo.lock`, so the build runs
offline. Regenerate it whenever `Cargo.lock` changes:

```sh
curl -sSfLO https://raw.githubusercontent.com/flatpak/flatpak-builder-tools/master/cargo/flatpak-cargo-generator.py
pip install --user aiohttp tomlkit
python3 flatpak-cargo-generator.py Cargo.lock -o packaging/flatpak/cargo-sources.json
```

The script comes from
[flatpak-builder-tools](https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo).
The CI workflow's Flatpak job fails when the file is out of date.

Inside the sandbox `/proc/self/mountinfo` lists the sandbox's own mounts, so
the Filesystems group on the Disks page is not meaningful there yet. CPU,
memory, disks, graphics, sensors and battery read global kernel files and
work as on the host.

These permissions are there for single pages:

- `--share=network`: without it the sandbox has its own network namespace
  with only `lo`, and the Network page would show nothing. Corewatch itself
  never connects anywhere.
- `--talk-name=org.freedesktop.Flatpak`: the sandbox has its own process
  namespace, so the Processes page runs a small shell script on the host
  with `flatpak-spawn --host` (see `crates/core/src/process/source.rs`). The
  script only reads `/proc` and `/etc/passwd`, using shell built-ins (plus
  one `ls -l /proc/*/fd` to match network connections to processes), and
  "End Process", Suspend and Resume run the host's `kill`, and a lower
  priority its `renice`; the process details come from a second script in
  `crates/core/src/process/details.rs`. `kill` and `renice` run only after
  the process's start time is checked, so a pid reused by another process
  is never touched. The per-process download and upload
  speeds come from the kernel's socket statistics (netlink), which the
  shared network namespace already allows.
- `--system-talk-name=org.freedesktop.UDisks2`: the Disks page shows each
  drive's SMART health, and SATA drive temperatures, which the kernel only
  exposes with the `drivetemp` module loaded; both come from UDisks, which
  reads the drives' SMART data (see `crates/app/src/drive_smart.rs`). Only
  `GetManagedObjects` and the drives' `SmartGetAttributes` are called, both
  read-only; hard disks are asked not to wake up for it.
- `--system-talk-name=org.freedesktop.UPower`: the Battery page shows the
  charge over the last day, which UPower records (see
  `crates/app/src/battery_history.rs`). Only `GetHistory` is called.
- `--filesystem=host-os:ro`, the two Flatpak `exports/share` folders and
  `xdg-data/applications` and `xdg-data/icons`, all read-only: the
  Processes page shows each app's icon, so it reads the `.desktop` files
  and icon folders of the apps installed on the host
  (see `crates/app/src/app_icons.rs`). The Graphics page also reads the
  host's `pci.ids` from there for card names.
- `--device=dri`: besides the GPU for drawing, this gives access to the
  NVIDIA device nodes, so with the proprietary driver the Graphics page
  reads load, clocks and power through NVML. `libnvidia-ml.so.1` comes from
  the `org.freedesktop.Platform.GL.nvidia-*` extension that Flatpak installs
  to match the host driver.
