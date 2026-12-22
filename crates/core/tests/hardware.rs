//! More fake machines: hardware that is easy to read wrong, and what a
//! hardware dump must not hold.

mod common;

use common::Tree;
use corewatch_core::{Collector, Snapshot, SysRoot};

/// Every value a dump must not hold, planted where real machines have it.
/// The words are made up, so finding one means it came from here.
#[test]
fn a_hardware_dump_holds_nothing_that_identifies_the_machine() {
    const SECRETS: &[&str] = &[
        "a4:5e:60:12:34:56",
        "a45e60123456",
        "7c:10:c9:aa:bb:cc",
        "7c10c9aabbcc",
        "NVMESERIAL77",
        "BATSERIAL55",
        "BOARDSERIAL1",
        "ASSETTAG9",
        "100000003d1d1ab2",
        "6f9619ff-8b86-d011-b42d-00c04fc964ff",
        "zaraidname",
        "zarahost",
        "Family Photos",
        "Family\\040Photos",
        "acme",
        "10.9.8.7",
        "nasuser",
        "holiday-partition",
    ];
    let t = Tree::new("dump-canaries");
    t.write("proc/sys/kernel/hostname", "zarahost\n");
    t.write(
        "proc/stat",
        "cpu  1 0 1 10 0 0 0 0\ncpu0 1 0 1 10 0 0 0 0\n",
    );
    t.write(
        "proc/cpuinfo",
        "processor\t: 0\nmodel name\t: Test CPU\n\nSerial\t\t: 100000003d1d1ab2\n",
    );
    t.write(
        "proc/self/mountinfo",
        "22 1 259:2 / / rw,relatime - ext4 /dev/nvme0n1p2 rw\n\
         23 22 0:31 /@home /home rw - btrfs /dev/mapper/luks-6f9619ff-8b86-d011-b42d-00c04fc964ff rw\n\
         24 22 8:1 / /run/media/zaraidname/Family\\040Photos ro - ext4 /dev/sda1 ro\n\
         25 22 0:44 / /mnt/nas rw - cifs //10.9.8.7/acme rw,username=nasuser,addr=10.9.8.7\n\
         26 22 0:45 / /tank rw - zfs tank/zaraidname rw\n",
    );
    t.write(
        "proc/swaps",
        "Filename Type Size Used Priority\n/home/zaraidname/swapfile file 100 0 -2\n",
    );
    t.write(
        "proc/net/dev",
        "Inter-| Receive\n face |bytes\n\
         enxa45e60123456: 1 0 0 0 0 0 0 0 2 0 0 0 0 0 0 0\n\
         wg-acme: 1 0 0 0 0 0 0 0 2 0 0 0 0 0 0 0\n",
    );
    // A Wi-Fi card, whose address is in three places, and a USB adapter
    // named after its own.
    let wifi = "sys/devices/pci0000:00/0000:00:14.3";
    t.write(
        &format!("{wifi}/net/wlp0s20f3/address"),
        "a4:5e:60:12:34:56\n",
    );
    t.write(&format!("{wifi}/net/wlp0s20f3/type"), "1\n");
    t.write(
        &format!("{wifi}/ieee80211/phy0/macaddress"),
        "a4:5e:60:12:34:56\n",
    );
    t.write(
        &format!("{wifi}/ieee80211/phy0/addresses"),
        "a4:5e:60:12:34:56\n",
    );
    t.write(&format!("{wifi}/new_attribute"), "mac=a4:5e:60:12:34:56\n");
    t.link(&format!("{wifi}/net/wlp0s20f3/device"), wifi);
    t.link("sys/class/net/wlp0s20f3", &format!("{wifi}/net/wlp0s20f3"));
    let usb = "sys/devices/pci0000:00/usb2/net/enxa45e60123456";
    t.write(&format!("{usb}/type"), "1\n");
    t.write(&format!("{usb}/uevent"), "INTERFACE=enxa45e60123456\n");
    t.link("sys/class/net/enxa45e60123456", usb);
    let wg = "sys/devices/virtual/net/wg-acme";
    t.write(&format!("{wg}/uevent"), "INTERFACE=wg-acme\nIFINDEX=9\n");
    t.write(&format!("{wg}/ifalias"), "acme office\n");
    t.link("sys/class/net/wg-acme", wg);
    let bridge = "sys/devices/virtual/net/br0";
    t.write(&format!("{bridge}/bridge/bridge_id"), "8000.7c10c9aabbcc\n");
    t.write(
        &format!("{bridge}/bridge/group_addr"),
        "7c:10:c9:aa:bb:cc\n",
    );
    t.link("sys/class/net/br0", bridge);
    // A drive: its serial number again inside its subsystem's name.
    let nvme = "sys/devices/pci0000:00/0000:01:00.0/nvme/nvme0";
    t.write(&format!("{nvme}/serial"), "NVMESERIAL77        \n");
    t.write(
        &format!("{nvme}/subsysnqn"),
        "nqn.2014.08:SK_NVMESERIAL77\n",
    );
    t.write(&format!("{nvme}/firmware_note"), "SK_NVMESERIAL77_A\n");
    t.write(
        &format!("{nvme}/nvme0n1/nvme0n1p1/uevent"),
        "DEVNAME=nvme0n1p1\nPARTUUID=6f9619ff-8b86-d011-b42d-00c04fc964ff\nPARTNAME=holiday-partition\n",
    );
    t.link("sys/class/nvme/nvme0", nvme);
    t.link("sys/block/nvme0n1", &format!("{nvme}/nvme0n1"));
    t.link(&format!("{nvme}/nvme0n1/device"), nvme);
    let dm = "sys/devices/virtual/block/dm-0";
    t.write(&format!("{dm}/dm/name"), "zarahost-root\n");
    t.write(&format!("{dm}/size"), "100\n");
    t.link("sys/block/dm-0", dm);
    // A battery, and a mouse's, named after its Bluetooth address.
    let battery = "sys/devices/platform/battery/power_supply/BAT0";
    t.write(&format!("{battery}/serial_number"), "BATSERIAL55\n");
    t.write(
        &format!("{battery}/uevent"),
        "POWER_SUPPLY_NAME=BAT0\nPOWER_SUPPLY_SERIAL_NUMBER=BATSERIAL55\nPOWER_SUPPLY_CAPACITY=80\n",
    );
    t.write(&format!("{battery}/type"), "Battery\n");
    t.link("sys/class/power_supply/BAT0", battery);
    let mouse = "sys/devices/virtual/power_supply/hid-7c:10:c9:aa:bb:cc-battery";
    t.write(&format!("{mouse}/type"), "Battery\n");
    t.link(
        "sys/class/power_supply/hid-7c:10:c9:aa:bb:cc-battery",
        mouse,
    );
    t.write("sys/class/dmi/id/board_serial", "BOARDSERIAL1\n");
    t.write("sys/class/dmi/id/board_asset_tag", "ASSETTAG9\n");
    t.write("sys/class/dmi/id/board_name", "Test Board\n");
    t.write(
        "run/udev/data/+dmi:id",
        "E:MEMORY_DEVICE_0_SIZE=1024\nE:MEMORY_DEVICE_0_SERIAL_NUMBER=BOARDSERIAL1\nE:ID_NOTE=BOARDSERIAL1\n",
    );

    let out = Tree::new("dump-canaries-out");
    let copy = out.root().sys_path("").parent().unwrap().join("copy");
    corewatch_core::dump::dump(&t.root(), &copy).unwrap();

    let mut left = Vec::new();
    let mut seen = Vec::new();
    look_for(&copy, SECRETS, &mut left, &mut seen);
    assert!(left.is_empty(), "still in the dump: {left:#?}");

    // What tells machines apart by their hardware is still there, and the
    // dump still reads as the machine did.
    let has = |end: &str| seen.iter().any(|p: &String| p.ends_with(end));
    assert!(has("dmi/id/board_name"));
    assert!(has("BAT0/uevent"));
    assert!(has("new_attribute"));
    let root = SysRoot::at(&copy);
    let entries = corewatch_core::disk::parse_mountinfo(
        std::fs::read_to_string(root.proc_path("self/mountinfo")).unwrap(),
    )
    .unwrap();
    let points: Vec<_> = entries
        .iter()
        .map(|e| e.mount_point.display().to_string())
        .collect();
    assert_eq!(points[..2], ["/", "/home"]);
    assert!(points[2].starts_with("/run/media/name"), "{points:?}");
    assert!(entries[2].read_only);
    let mut net = corewatch_core::network::NetworkCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    net.collect(&root, &mut snap).unwrap();
    // The USB adapter and the tunnel, under names made for the dump.
    assert_eq!(snap.network.unwrap().interfaces.len(), 2);
}

/// Every file, name and link under `dir` that holds one of `words`.
fn look_for(
    dir: &std::path::Path,
    words: &[&str],
    found: &mut Vec<String>,
    seen: &mut Vec<String>,
) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let shown = path.display().to_string();
        let mut text = entry.file_name().to_string_lossy().into_owned();
        let meta = std::fs::symlink_metadata(&path).unwrap();
        if meta.is_symlink() {
            text.push_str(&std::fs::read_link(&path).unwrap().to_string_lossy());
        } else if meta.is_file() {
            text.push_str(&std::fs::read_to_string(&path).unwrap());
        }
        let text = text.to_lowercase();
        for word in words.iter().filter(|w| text.contains(&w.to_lowercase())) {
            found.push(format!("{word} in {shown}"));
        }
        seen.push(shown);
        if meta.is_dir() {
            look_for(&path, words, found, seen);
        }
    }
}

#[test]
fn a_dump_is_put_together_where_nobody_else_can_look() {
    use std::os::unix::fs::PermissionsExt;
    let t = Tree::new("dump-private");
    let parent = t.root().sys_path("");
    let a = corewatch_core::dump::private_dir(&parent).unwrap();
    let b = corewatch_core::dump::private_dir(&parent).unwrap();
    assert_ne!(a, b);
    let mode = std::fs::metadata(&a).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
    // A folder that cannot be made is an error, not a fallback.
    assert!(corewatch_core::dump::private_dir(&parent.join("nowhere")).is_err());
}

mod filesystems {
    use super::*;
    use corewatch_core::disk::{DiskCollector, Space, SpaceProbe};
    use std::path::Path;
    use std::time::{Duration, Instant};

    const GB: u64 = 1_000_000_000;

    /// `statvfs` on ZFS: what the dataset holds itself, and the pool's free
    /// space.
    struct Zfs;
    impl SpaceProbe for Zfs {
        fn space(&self, mount_point: &Path) -> Option<Space> {
            let used = match mount_point.to_str()? {
                "/" => 20 * GB,
                "/home" => 700 * GB,
                _ => return None,
            };
            Some(Space {
                total: used + 280 * GB,
                used,
                available: 280 * GB,
            })
        }
    }

    fn drives(name: &str, mountinfo: &str) -> Tree {
        let t = Tree::new(name);
        t.write("proc/diskstats", "");
        t.write("proc/self/mountinfo", mountinfo);
        t
    }

    #[test]
    fn a_zfs_pool_holds_what_all_its_datasets_hold() {
        let t = drives(
            "zfs-pool",
            "40 1 0:40 / / rw - zfs rpool/ROOT/ubuntu rw\n\
             41 40 0:41 / /home rw - zfs rpool/USERDATA/home rw\n",
        );
        let root = t.root();
        let mut c = DiskCollector::with_probe(&root, Box::new(Zfs), Instant::now()).unwrap();
        let mut snap = Snapshot::new();
        c.collect(&root, &mut snap).unwrap();
        let fs = snap.disk.unwrap().filesystems;
        assert_eq!(fs.len(), 1);
        assert_eq!(fs[0].mount_point, Path::new("/"));
        assert_eq!(fs[0].source, "rpool");
        assert_eq!(fs[0].space.used, 720 * GB);
        assert_eq!(fs[0].space.total, 1000 * GB);
        assert!((fs[0].space.used_fraction() - 0.72).abs() < 1e-6);
    }

    /// `/bad` hangs until the test ends; the others count up.
    struct OneDead(std::sync::atomic::AtomicU64);
    impl SpaceProbe for OneDead {
        fn space(&self, mount_point: &Path) -> Option<Space> {
            if mount_point == Path::new("/bad") {
                std::thread::sleep(Duration::from_secs(30));
            }
            let n = self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Some(Space {
                total: 100,
                used: n + 1,
                available: 99 - n,
            })
        }
    }

    #[test]
    fn a_dead_mount_leaves_the_others_alone() {
        let t = drives(
            "dead-mount",
            "40 1 8:1 / /bad rw - ext4 /dev/sda1 rw\n\
             41 1 8:2 / /good rw - ext4 /dev/sda2 rw\n",
        );
        let root = t.root();
        let probe = Box::new(OneDead(Default::default()));
        let mut c = DiskCollector::with_probe(&root, probe, Instant::now()).unwrap();
        let mut used = Vec::new();
        let started = Instant::now();
        for _ in 0..12 {
            let mut snap = Snapshot::new();
            c.collect(&root, &mut snap).unwrap();
            let fs = snap.disk.unwrap().filesystems;
            used.push(
                fs.iter()
                    .find(|f| f.mount_point == Path::new("/good"))
                    .map(|f| f.space.used),
            );
        }
        // Held up once, on the first tick; there from the second on, and
        // still refreshed after that.
        assert!(started.elapsed() < Duration::from_millis(600));
        assert_eq!(used[1], Some(1));
        assert!(used[11] > used[1], "{used:?}");
    }

    #[test]
    fn a_path_to_an_nvme_drive_is_not_a_drive() {
        let t = drives("nvme-paths", "");
        for name in ["nvme0n1", "nvme0c1n1"] {
            t.write(&format!("sys/block/{name}/device/model"), "Drive\n");
            t.write(&format!("sys/block/{name}/size"), "1000\n");
        }
        t.write(
            "proc/diskstats",
            "259 0 nvme0n1 1 0 2 0 1 0 2 0 0 0 0\n259 1 nvme0c1n1 1 0 2 0 1 0 2 0 0 0 0\n",
        );
        let root = t.root();
        let mut c = DiskCollector::new(&root).unwrap();
        let mut snap = Snapshot::new();
        c.collect(&root, &mut snap).unwrap();
        let disks = snap.disk.unwrap().disks;
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].name, "nvme0n1");
    }
}

mod sensors {
    use super::*;
    use corewatch_core::sensors::{MeasureKind, SensorCollector, SensorSample};

    fn read(c: &mut SensorCollector, root: &SysRoot) -> SensorSample {
        let mut snap = Snapshot::new();
        c.collect(root, &mut snap).unwrap();
        snap.sensors.unwrap()
    }

    fn chip(t: &Tree, n: u32, device: &str, driver: &str, files: &[(&str, &str)]) {
        let dir = format!("{device}/hwmon/hwmon{n}");
        t.write(&format!("{dir}/name"), &format!("{driver}\n"));
        for (file, text) in files {
            t.write(&format!("{dir}/{file}"), &format!("{text}\n"));
        }
        t.link(&format!("{dir}/device"), device);
        t.link(&format!("sys/class/hwmon/hwmon{n}"), &dir);
    }

    /// The graphics collector decides when a card is read; this one must
    /// not read a card behind its back.
    #[test]
    fn a_graphics_card_that_may_sleep_is_left_alone() {
        let t = Tree::new("sensors-gpu");
        let files = [
            ("temp1_input", "50000"),
            ("fan1_input", "900"),
            ("power1_average", "20000000"),
            ("curr1_input", "1500"),
        ];
        let laptop = "sys/devices/pci0000:00/0000:03:00.0";
        chip(&t, 0, laptop, "amdgpu", &files);
        t.write(&format!("{laptop}/power/control"), "auto\n");
        let desktop = "sys/devices/pci0000:00/0000:04:00.0";
        chip(&t, 1, desktop, "amdgpu", &files);
        t.write(&format!("{desktop}/power/control"), "on\n");
        chip(
            &t,
            2,
            "sys/devices/platform/cpu",
            "k10temp",
            &[("temp1_input", "40000")],
        );
        let root = t.root();
        let s = read(&mut SensorCollector::new(&root).unwrap(), &root);
        // Of the desktop's card only what the Graphics page does not show.
        let cards: Vec<_> = s.chips.iter().filter(|c| c.driver == "amdgpu").collect();
        assert_eq!(cards.len(), 1);
        assert!(cards[0].temperatures.is_empty() && cards[0].fans.is_empty());
        let kinds: Vec<_> = cards[0].measures.iter().map(|m| m.kind).collect();
        assert_eq!(kinds, [MeasureKind::Current]);
    }

    #[test]
    fn a_batterys_voltage_is_left_to_the_battery_page() {
        let t = Tree::new("sensors-battery");
        chip(
            &t,
            0,
            "sys/devices/battery/BAT0",
            "BAT0",
            &[("in0_input", "12000"), ("curr1_input", "900")],
        );
        chip(
            &t,
            1,
            "sys/devices/platform/cpu",
            "coretemp",
            &[("temp1_input", "40000")],
        );
        let root = t.root();
        let s = read(&mut SensorCollector::new(&root).unwrap(), &root);
        assert_eq!(s.chips.len(), 1);
        assert_eq!(s.chips[0].driver, "coretemp");
    }

    #[test]
    fn a_drive_is_not_asked_on_every_tick() {
        let t = Tree::new("sensors-nvme");
        let device = "sys/devices/pci0000:00/0000:01:00.0/nvme/nvme0";
        chip(&t, 0, device, "nvme", &[("temp1_input", "41000")]);
        chip(
            &t,
            1,
            "sys/devices/platform/cpu",
            "coretemp",
            &[("temp1_input", "40000")],
        );
        let root = t.root();
        let mut c = SensorCollector::new(&root).unwrap();
        read(&mut c, &root);
        for (n, dir) in [(0, device), (1, "sys/devices/platform/cpu")] {
            t.write(&format!("{dir}/hwmon/hwmon{n}/temp1_input"), "55000\n");
        }
        let s = read(&mut c, &root);
        let celsius = |driver: &str| {
            let chip = s.chips.iter().find(|c| c.driver == driver).unwrap();
            chip.temperatures[0].celsius
        };
        assert_eq!(celsius("nvme"), 41.0);
        assert_eq!(celsius("coretemp"), 55.0);
    }

    /// A driver loaded again can take another chip's number.
    #[test]
    fn a_chip_that_takes_anothers_number_is_not_taken_for_it() {
        let t = Tree::new("sensors-renumber");
        chip(
            &t,
            0,
            "sys/devices/platform/cpu",
            "coretemp",
            &[("temp1_input", "40000")],
        );
        chip(
            &t,
            1,
            "sys/devices/platform/board",
            "nct6798",
            &[("temp1_input", "30000")],
        );
        let root = t.root();
        let mut c = SensorCollector::new(&root).unwrap();
        read(&mut c, &root);
        for path in ["sys/class/hwmon/hwmon0", "sys/class/hwmon/hwmon1"] {
            std::fs::remove_file(t.0.join(path)).unwrap();
        }
        std::fs::remove_dir_all(t.0.join("sys/devices/platform/cpu")).unwrap();
        t.link(
            "sys/class/hwmon/hwmon0",
            "sys/devices/platform/board/hwmon/hwmon1",
        );
        let s = read(&mut c, &root);
        let shown: Vec<_> = s
            .chips
            .iter()
            .map(|c| (c.driver.as_str(), c.temperatures[0].celsius))
            .collect();
        assert_eq!(shown, [("nct6798", 30.0)]);
    }
}

mod graphics {
    use super::*;
    use corewatch_core::gpu::nvml::{NvmlLibrary, NvmlProcess, NvmlSession, NvmlUnavailable};
    use corewatch_core::gpu::{GpuCollector, GpuDevice, Missing, Reading};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    struct NoNvml;
    impl NvmlLibrary for NoNvml {
        fn open(&self) -> Result<Box<dyn NvmlSession>, NvmlUnavailable> {
            Err(NvmlUnavailable::Missing)
        }
    }

    /// Counts the sessions that are open.
    struct CountedNvml(Arc<AtomicUsize>);
    struct CountedSession(Arc<AtomicUsize>);
    impl NvmlLibrary for CountedNvml {
        fn open(&self) -> Result<Box<dyn NvmlSession>, NvmlUnavailable> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Box::new(CountedSession(Arc::clone(&self.0))))
        }
    }
    impl NvmlSession for CountedSession {
        fn device(&mut self, _: &str) -> Option<usize> {
            Some(0)
        }
        fn name(&self, _: usize) -> Option<String> {
            None
        }
        fn read(&self, _: usize) -> Reading {
            Reading::default()
        }
        fn processes(&self, _: usize, since: u64) -> (Vec<NvmlProcess>, u64) {
            (Vec::new(), since)
        }
    }
    impl Drop for CountedSession {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn collector(root: &SysRoot) -> GpuCollector {
        GpuCollector::with_nvml(root, Box::new(NoNvml))
            .unwrap()
            .rediscover_every(Duration::ZERO)
    }

    fn read(c: &mut GpuCollector, root: &SysRoot) -> Vec<GpuDevice> {
        let mut snap = Snapshot::new();
        c.collect(root, &mut snap).unwrap();
        snap.gpu.unwrap().devices
    }

    #[test]
    fn a_card_allowed_to_sleep_later_on_is_seen_to() {
        let t = Tree::new("gpu-power-control");
        let card = t.pci("0000:03:00.0", "1002", "030000", "amdgpu");
        t.write(&format!("{card}/gpu_busy_percent"), "0\n");
        // On the charger, a power tool keeps the card on.
        t.write(&format!("{card}/power/control"), "on\n");
        let root = t.root();
        let mut c = collector(&root);
        assert!(!read(&mut c, &root)[0].info.sleeps_when_idle);
        t.write(&format!("{card}/power/control"), "auto\n");
        assert!(read(&mut c, &root)[0].info.sleeps_when_idle);
    }

    #[test]
    fn sensors_that_show_up_after_the_card_are_found() {
        let t = Tree::new("gpu-late-hwmon");
        let card = t.pci("0000:03:00.0", "1002", "030000", "amdgpu");
        t.write(&format!("{card}/gpu_busy_percent"), "10\n");
        let root = t.root();
        let mut c = collector(&root);
        assert_eq!(read(&mut c, &root)[0].temp_c, None);
        t.write(&format!("{card}/hwmon/hwmon4/temp1_input"), "61000\n");
        let device = read(&mut c, &root).remove(0);
        assert_eq!(device.temp_c, Some(61));
        assert_eq!(device.load, Ok(0.1));
    }

    /// Meteor Lake and later have the video engines on a GT of their own.
    #[test]
    fn a_video_keeps_the_media_engines_busy() {
        let t = Tree::new("gpu-media-gt");
        let card = t.pci("0000:00:02.0", "8086", "030000", "xe");
        let idle = |gt: u32, ms: u64| {
            t.write(
                &format!("{card}/tile0/gt{gt}/gtidle/idle_residency_ms"),
                &format!("{ms}\n"),
            );
        };
        idle(0, 1_000_000);
        idle(1, 0);
        let root = t.root();
        let mut c = collector(&root);
        assert_eq!(read(&mut c, &root)[0].load, Err(Missing::Measuring));
        // The 3D engine idles all the time. The media GT's counter stands
        // at zero: it may not be kept at all, and is not believed.
        std::thread::sleep(Duration::from_millis(100));
        idle(0, 1_001_000);
        assert_eq!(read(&mut c, &root)[0].load, Ok(0.0));
        // It moved, by far less than the time that passed: busy.
        std::thread::sleep(Duration::from_millis(200));
        idle(0, 1_002_000);
        idle(1, 1);
        let load = read(&mut c, &root)[0].load.unwrap();
        assert!(load > 0.9, "{load}");
    }

    #[test]
    fn nvml_is_closed_when_the_last_nvidia_card_is_gone() {
        let t = Tree::new("gpu-nvml-gone");
        t.pci("0000:07:00.0", "10de", "030000", "nvidia");
        let intel = t.pci("0000:00:02.0", "8086", "030000", "i915");
        t.node("card0", &intel);
        let root = t.root();
        let open = Arc::new(AtomicUsize::new(0));
        let mut c = GpuCollector::with_nvml(&root, Box::new(CountedNvml(Arc::clone(&open))))
            .unwrap()
            .rediscover_every(Duration::ZERO);
        assert_eq!(read(&mut c, &root).len(), 2);
        assert_eq!(open.load(Ordering::Relaxed), 1);
        std::fs::remove_file(t.0.join("sys/bus/pci/devices/0000:07:00.0")).unwrap();
        assert_eq!(read(&mut c, &root).len(), 1);
        assert_eq!(open.load(Ordering::Relaxed), 0);
    }
}
