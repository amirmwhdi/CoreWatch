Name:           tuxvitals
Version:        0.8.0
Release:        1%{?dist}
Summary:        A modern system monitor for Linux
# TuxVitals itself, and the crates linked in (THIRD-PARTY-LICENSES).
License:        GPL-3.0-or-later AND MIT AND Unicode-3.0
URL:            https://github.com/amirmwhdi/TuxVitals
# The tag tarball from GitHub. Cargo downloads the crates in %prep, so on
# COPR enable "Internet access during builds" for this package.
Source0:        %{url}/archive/v%{version}/TuxVitals-%{version}.tar.gz

# No debuginfo package. rpm takes the debug information out of the program and
# leaves the function names, for the log's backtraces.
%global debug_package %{nil}

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  meson
BuildRequires:  python3
BuildRequires:  blueprint-compiler
BuildRequires:  pkgconfig(gtk4) >= 4.14
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
BuildRequires:  desktop-file-utils
# The same spec builds on Fedora and openSUSE: files and pkgconfig names,
# not package names, where the two differ (appstream / AppStream).
BuildRequires:  /usr/bin/appstreamcli
BuildRequires:  systemd-rpm-macros

# GTK and libadwaita come in through rpm's automatic library
# dependencies, under each distribution's own package names.
# pkexec, to turn the system service on from Preferences.
Recommends:     polkit
# Its name up to 0.7.
Obsoletes:      corewatch < 0.8

%description
TuxVitals is a native system monitor for Linux. It shows live graphs for the
processor, memory, graphics, disks and battery, and follows the system light
and dark style.

%prep
%autosetup -n TuxVitals-%{version}
cargo fetch --locked

%build
export CARGO_NET_OFFLINE=true
%meson
%meson_build

%check
%meson_test

%install
%meson_install

# tuxvitals-daemon.service stays off (no preset): the user turns it on from
# TuxVitals's Preferences.
%post
%systemd_post tuxvitals-daemon.service

%preun
%systemd_preun tuxvitals-daemon.service

%postun
%systemd_postun_with_restart tuxvitals-daemon.service

%files
%license LICENSE
%doc README.md
%{_docdir}/tuxvitals/THIRD-PARTY-LICENSES
%{_bindir}/tuxvitals
%{_libexecdir}/tuxvitals-daemon
%{_unitdir}/tuxvitals-daemon.service
# rpm creates the service's user from it on install.
%{_sysusersdir}/tuxvitals.conf
%{_datadir}/applications/io.github.amirmwhdi.TuxVitals.desktop
%{_datadir}/metainfo/io.github.amirmwhdi.TuxVitals.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/io.github.amirmwhdi.TuxVitals.svg
%{_datadir}/icons/hicolor/symbolic/apps/io.github.amirmwhdi.TuxVitals-symbolic.svg

%changelog
* Wed Dec 23 2026 Amirmahdi <amirmwhdi@users.noreply.github.com> - 0.8.0-1
- A new name and logo: Corewatch is now TuxVitals. The packages replace the old ones and your settings move along; turn administrator access on again in Preferences
- About half the processor time on the pages with graphs and in the process list, and a third of the memory on the first start
- Graphs stop scrolling while the processor is busy, so TuxVitals stays light when the computer is not
- The process list keeps its place while processes change order, and the selection stays on its process
- Search processes by user, sort order that is remembered, and a menu for the columns in the toolbar
- TuxVitals and the processes your desktop depends on are guarded against being ended by accident, and one that does not end can be stopped by force
- Battery history over 6 hours, 24 hours or 7 days, with each charge and each time on battery
- Sensors for voltages, currents, power, humidity and more, each named for what it measures
- A drive or driver that does not answer leaves only its own page without data
- The processor's real clock on Linux 6.14 and newer, and the power of Intel integrated graphics below one watt
- ZFS pools, bridges, VPNs, virtual machines and several batteries or graphics cards are counted right
- Graphs drawn over time: sleep and missed readings no longer distort them, and short spikes stay visible
- One alert per app and per graphics card, and fewer false ones
- Start at Login, Quit in the menu, and a window that opens at the size it was left
- A laptop's sleeping graphics card is no longer woken by the sensors
- Hardware copies for bug reports no longer hold serial numbers, addresses or your name
- tuxvitals --check-readings compares every value with the system's own tools
- Release files can be checked: gh attestation verify says which workflow built them, from which commit

* Tue Dec 01 2026 Amirmahdi <amirmwhdi@users.noreply.github.com> - 0.7.0-1
- A page for every graphics card, with load per engine, memory, clocks, temperatures, fans and power, for AMD, Intel, NVIDIA, nouveau and ARM GPUs
- Graphics card usage and memory per process, and a warning for each card
- Administrator access: an optional system service, turned on from Preferences, shows other users' processes, Intel power and more
- Runs on Ubuntu 24.04 LTS and the systems built on it (GTK 4.14, libadwaita 1.5)
- The Memory page shows the installed modules: type, speed, slots and maker
- Disk read and write speeds per process, and a choice of columns in the process list
- Containers' network traffic is counted for their processes
- Better hardware coverage: ARM boards, virtual machines, ZFS, USB drives and eMMC, Wi-Fi signal, AMD throttling
- Sensors get names people understand, and false readings no longer raise alerts
- Ryzen shows its real die temperature; APUs, ZFS caches and laptops with two batteries are counted correctly
- When a value is missing, the page says why
- tuxvitals --dump-hardware copies a machine's hardware files (without serial numbers) for bug reports

* Sat Nov 28 2026 Amirmahdi <amirmwhdi@users.noreply.github.com> - 0.6.1-1
- Opening TuxVitals while it already runs says so in the terminal and the log, naming the running process, instead of exiting without a word

* Sat Nov 28 2026 Amirmahdi <amirmwhdi@users.noreply.github.com> - 0.6.0-1
- Disk health: the SMART health of hard disks, SSDs and NVMe drives on the Disks page, with a health percentage, and life left, bad sectors, power-on time, data written and the last self-test on request
- The process list stays at the top when it sorts again, and a new sort column, search or filter starts at the top
- A new app icon: a dial of processor, graphics and memory around a chip
- Processes that belong to no app show GNOME System Monitor's icon
- NVIDIA: nothing is left running when the driver lacks a function TuxVitals uses

* Wed Nov 04 2026 Amirmahdi <amirmwhdi@users.noreply.github.com> - 0.5.0-1
- Group by App: one row per app, with the total CPU, memory, graphics and network use of its processes
- Graphics card use of each process, for amdgpu, Intel, NVIDIA and other drivers
- Process details: command line, program file, start time, disk reads and writes, and network connections, with Suspend, Resume and Lower Priority
- Pressure: how long tasks waited for the processor, memory and disks, on the Overview and on each page
- Performance and efficient cores are shown apart on hybrid processors
- Alerts for high temperatures, full memory or disks, and a process that keeps a core busy, with an option to keep watching in the background
- Graph history of 1, 5 or 15 minutes, or an hour, and the battery's charge over the last day
- A faster process scan
- TuxVitals is now in English only

* Tue Nov 03 2026 Amirmahdi <amirmwhdi@users.noreply.github.com> - 0.4.0-1
- Persian translation, with a right-to-left layout and Persian digits
- Keyboard shortcuts: Ctrl+1 to Ctrl+9 open the pages, Ctrl+F searches the processes, Delete ends the selected one, and Ctrl+? lists them all
- Search processes by name or process ID
- Users from systemd-homed, LDAP and other user databases are shown by name
- A laptop's NVIDIA graphics card can go back to sleep while TuxVitals runs
- Ending a process never reaches another process that took over its ID
- A failing drive or a slow user database no longer holds up the other pages
- Smooth graphs pause while the system's Power Saver mode is on
- Drive temperatures from UDisks come back when UDisks starts late or restarts

* Sun Oct 25 2026 Amirmahdi <amirmwhdi@users.noreply.github.com> - 0.3.0-1
- Overview, Processes, Network and Sensors pages

* Sat Oct 24 2026 Amirmahdi <amirmwhdi@users.noreply.github.com> - 0.2.0-1
- Graphics, Disks and Battery pages, preferences, Meson install, Flatpak
