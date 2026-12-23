//! Real collectors against fake `/proc` and `/sys` trees.

mod common;

use common::{fixture, Tree};
use std::time::Duration;
use tuxvitals_core::cpu::CpuCollector;
use tuxvitals_core::memory::MemoryCollector;
use tuxvitals_core::{Collector, Sampler, Snapshot, SysRoot};

#[test]
fn hybrid_processors_have_performance_and_efficient_cores() {
    use tuxvitals_core::cpu::CoreKind::{Efficient, Performance};
    for (name, kinds, p, e) in [
        (
            "hybrid",
            vec![
                Performance,
                Performance,
                Performance,
                Performance,
                Efficient,
                Efficient,
            ],
            2,
            2,
        ),
        (
            "arm",
            vec![Efficient, Efficient, Performance, Performance],
            2,
            2,
        ),
    ] {
        let root = fixture(name);
        let mut collector = CpuCollector::new(&root).unwrap();
        let mut snap = Snapshot::new();
        collector.collect(&root, &mut snap).unwrap();
        let cpu = snap.cpu.unwrap();
        let found: Vec<_> = cpu.cores.iter().map(|c| c.kind.unwrap()).collect();
        assert_eq!(found, kinds, "{name}");
        assert_eq!(cpu.topology.performance_cores, p, "{name}");
        assert_eq!(cpu.topology.efficient_cores, e, "{name}");
    }
    // AMD Zen 5 + Zen 5c: the compact cores top out far lower.
    let t = Tree::new("cpu-zen5c");
    let mut stat = String::from("cpu  4 0 4 40 0 0 0 0\n");
    let mut info = String::new();
    for (cpu, khz) in [5_100_000, 5_050_000, 3_300_000, 3_300_000]
        .iter()
        .enumerate()
    {
        stat.push_str(&format!("cpu{cpu} 1 0 1 10 0 0 0 0\n"));
        info.push_str(&format!(
            "processor\t: {cpu}\nmodel name\t: AMD Ryzen AI 9 HX 370\n\n"
        ));
        t.write(
            &format!("sys/devices/system/cpu/cpu{cpu}/cpufreq/cpuinfo_max_freq"),
            &format!("{khz}\n"),
        );
    }
    t.write("proc/stat", &stat);
    t.write("proc/cpuinfo", &info);
    let root = t.root();
    let mut snap = Snapshot::new();
    CpuCollector::new(&root)
        .unwrap()
        .collect(&root, &mut snap)
        .unwrap();
    let cpu = snap.cpu.unwrap();
    let found: Vec<_> = cpu.cores.iter().map(|c| c.kind.unwrap()).collect();
    assert_eq!(found, [Performance, Performance, Efficient, Efficient]);
    assert_eq!(cpu.info.max_mhz, Some(5100));

    // All cores alike: no kinds at all.
    let root = fixture("basic");
    let mut snap = Snapshot::new();
    CpuCollector::new(&root)
        .unwrap()
        .collect(&root, &mut snap)
        .unwrap();
    assert!(snap.cpu.unwrap().cores.iter().all(|c| c.kind.is_none()));
}

#[test]
fn memory_collector_fills_its_field_only() {
    let mut snap = Snapshot::new();
    MemoryCollector::default()
        .collect(&fixture("basic"), &mut snap)
        .unwrap();
    let m = snap.memory.unwrap();
    assert_eq!(m.total, 8_000_000 * 1024);
    assert_eq!(m.used, 2_000_000 * 1024);
    assert_eq!(m.swap_used, 0);
    assert!(snap.cpu.is_none());
    let pressure = m.pressure.unwrap();
    assert!((pressure.some - 0.125).abs() < 1e-6);
    assert!((pressure.full.unwrap() - 0.02).abs() < 1e-6);
}

#[test]
fn no_pressure_without_psi() {
    // This fixture has no /proc/pressure, like a kernel without PSI.
    let root = fixture("no-cpufreq");
    let mut snap = Snapshot::new();
    MemoryCollector::default()
        .collect(&root, &mut snap)
        .unwrap();
    assert_eq!(snap.memory.unwrap().pressure, None);
}

#[test]
fn cpu_collector_reads_info_cores_and_frequency() {
    let root = fixture("basic");
    let mut collector = CpuCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();

    let cpu = snap.cpu.unwrap();
    assert_eq!(cpu.info.model, "Fixture CPU @ 3.00GHz");
    assert_eq!(cpu.info.logical, 2);
    assert_eq!(cpu.info.physical, Some(2));
    assert_eq!(cpu.cores.len(), 2);
    assert!((cpu.pressure.unwrap().some - 0.04).abs() < 1e-6);
    // Same file read twice: no time passed, so usage is zero.
    assert_eq!(cpu.usage, 0.0);
    assert_eq!(cpu.cores[0].freq_mhz, Some(2400));
    assert_eq!(cpu.max_freq_mhz(), Some(3100));
    assert!(snap.memory.is_none());
}

#[test]
fn cpu_without_cpufreq_reports_unknown_frequency() {
    let root = fixture("no-cpufreq");
    let mut collector = CpuCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let cpu = snap.cpu.unwrap();
    assert!(cpu.cores.iter().all(|c| c.freq_mhz.is_none()));
    assert_eq!(cpu.max_freq_mhz(), None);
}

#[test]
fn missing_root_disables_module_instead_of_panicking() {
    let root = SysRoot::at("/nonexistent/tuxvitals-test");
    assert!(CpuCollector::new(&root).is_err());

    let mut snap = Snapshot::new();
    assert!(MemoryCollector::default()
        .collect(&root, &mut snap)
        .is_err());
    assert!(snap.memory.is_none());
}

#[test]
fn one_failing_collector_does_not_stop_the_others() {
    // Memory reads a missing root and fails; CPU reads a valid one.
    struct Broken;
    impl Collector for Broken {
        fn name(&self) -> &'static str {
            "broken"
        }
        fn collect(
            &mut self,
            _: &SysRoot,
            _: &mut Snapshot,
        ) -> Result<(), tuxvitals_core::CollectError> {
            Err(tuxvitals_core::CollectError::Parse {
                what: "test",
                detail: "always fails".into(),
            })
        }
    }

    let root = fixture("basic");
    let mut sampler = Sampler::new(root.clone(), Duration::from_secs(1));
    sampler.add(Box::new(Broken));
    sampler.add(Box::new(CpuCollector::new(&root).unwrap()));
    sampler.add(Box::new(MemoryCollector::default()));

    let snap = sampler.sample_once();
    assert!(snap.cpu.is_some());
    assert!(snap.memory.is_some());
}

#[test]
fn a_panicking_collector_is_disabled_and_the_others_go_on() {
    struct Panics(u32);
    impl Collector for Panics {
        fn name(&self) -> &'static str {
            "panics"
        }
        fn collect(
            &mut self,
            _: &SysRoot,
            _: &mut Snapshot,
        ) -> Result<(), tuxvitals_core::CollectError> {
            self.0 += 1;
            assert!(self.0 < 2, "runs only once");
            panic!("a bug in a collector");
        }
    }

    let root = fixture("basic");
    let mut sampler = Sampler::new(root, Duration::from_secs(1));
    sampler.add(Box::new(Panics(0)));
    sampler.add(Box::new(MemoryCollector::default()));
    for _ in 0..3 {
        assert!(sampler.sample_once().memory.is_some());
    }
}

#[test]
fn sampler_thread_delivers_and_stops_on_drop() {
    let root = fixture("basic");
    let mut sampler = Sampler::new(root, Duration::from_millis(20));
    sampler.add(Box::new(MemoryCollector::default()));

    let (tx, rx) = async_channel::bounded(1);
    let handle = sampler.spawn(tx).unwrap();

    let snap = rx.recv_blocking().unwrap();
    assert!(snap.memory.is_some());

    // Dropping the handle must return quickly and close the channel.
    drop(handle);
    // Drain at most one buffered snapshot; after that the channel must be closed.
    let _ = rx.try_recv();
    assert!(rx.recv_blocking().is_err());
}

#[test]
fn sampler_set_interval_adjusts_speed() {
    let root = fixture("basic");
    let mut sampler = Sampler::new(root, Duration::from_secs(10));
    sampler.add(Box::new(MemoryCollector::default()));

    let (tx, rx) = async_channel::bounded(1);
    let handle = sampler.spawn(tx).unwrap();

    let _ = rx.recv_blocking().unwrap();

    // With a 10s interval, the next snapshot would take 10s.
    // Changing interval to 10ms should wake and deliver very quickly.
    let start = std::time::Instant::now();
    handle.set_interval(Duration::from_millis(10));
    let next = rx.recv_blocking().unwrap();
    assert!(next.memory.is_some());
    assert!(start.elapsed() < Duration::from_secs(2));

    drop(handle);
}

// ---- Disk ------------------------------------------------------------------

mod disk {
    use super::fixture;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tuxvitals_core::disk::{DiskCollector, DiskKind, Space, SpaceProbe};
    use tuxvitals_core::{Collector, Snapshot, SysRoot};

    /// Space numbers for a fixed set of mount points; counts how often it is asked.
    struct FakeProbe {
        known: Vec<(PathBuf, Space)>,
        calls: Arc<AtomicUsize>,
    }

    impl SpaceProbe for FakeProbe {
        fn space(&self, mount_point: &Path) -> Option<Space> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.known
                .iter()
                .find(|(p, _)| p == mount_point)
                .map(|(_, s)| *s)
        }
    }

    fn probe(points: &[&str]) -> (Box<dyn SpaceProbe>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let known = points
            .iter()
            .map(|p| (PathBuf::from(p), Space::from_blocks(1000, 250, 200, 4096)))
            .collect();
        let probe = FakeProbe {
            known,
            calls: Arc::clone(&calls),
        };
        (Box::new(probe), calls)
    }

    /// `/proc` from the "disk-later" fixture, `/sys` from "basic".
    fn later() -> SysRoot {
        let base = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
        SysRoot::new(
            format!("{base}/disk-later/proc"),
            format!("{base}/basic/sys"),
        )
    }

    #[test]
    fn lists_physical_disks_only() {
        let root = fixture("basic");
        let t0 = Instant::now();
        let (p, _) = probe(&["/"]);
        let mut collector = DiskCollector::with_probe(&root, p, t0).unwrap();
        let mut snap = Snapshot::new();
        collector
            .collect_at(&root, &mut snap, t0 + Duration::from_secs(1))
            .unwrap();

        let disk = snap.disk.unwrap();
        let names: Vec<_> = disk.disks.iter().map(|d| d.name.as_str()).collect();
        // No partitions, no loop or dm devices, no empty card reader (sdc),
        // and sdb is not in this diskstats.
        assert_eq!(names, ["nvme0n1", "sda"]);

        let nvme = &disk.disks[0];
        assert_eq!(nvme.model, "Fixture NVMe SSD 512GB");
        assert_eq!(nvme.kind, DiskKind::Nvme);
        assert_eq!(nvme.size, 1_000_215_216 * 512);
        assert_eq!(nvme.read_total, 200_000 * 512);
        assert_eq!(nvme.written_total, 400_000 * 512);
        // Same counters as at start: idle, but known.
        assert_eq!(nvme.read_bps, Some(0));
        assert_eq!(nvme.busy, Some(0.0));
        assert_eq!(nvme.temp_c, Some(41.85));
        assert_eq!(disk.disks[1].kind, DiskKind::Hdd);
        assert_eq!(disk.disks[1].temp_c, Some(33.0));
        assert!(snap.cpu.is_none() && snap.memory.is_none());
    }

    #[test]
    fn speeds_and_activity_between_two_samples() {
        let t0 = Instant::now();
        let (p, _) = probe(&[]);
        let mut collector = DiskCollector::with_probe(&fixture("basic"), p, t0).unwrap();
        let mut snap = Snapshot::new();
        collector
            .collect_at(&later(), &mut snap, t0 + Duration::from_secs(2))
            .unwrap();
        let disk = snap.disk.unwrap();

        let nvme = disk.disks.iter().find(|d| d.name == "nvme0n1").unwrap();
        assert_eq!(nvme.read_bps, Some(20_000 * 512 / 2));
        assert_eq!(nvme.write_bps, Some(40_000 * 512 / 2));
        assert_eq!(nvme.busy, Some(0.25));

        // Counters went down: treated as idle, not as a huge jump.
        let sda = disk.disks.iter().find(|d| d.name == "sda").unwrap();
        assert_eq!(sda.read_bps, Some(0));
        assert_eq!(sda.busy, Some(0.0));

        // Plugged in since the last sample: no speed yet.
        let sdb = disk.disks.iter().find(|d| d.name == "sdb").unwrap();
        assert_eq!(sdb.kind, DiskKind::Removable);
        assert_eq!(sdb.model, "Fixture USB");
        assert_eq!(sdb.read_bps, None);
        assert_eq!(sdb.busy, None);

        assert_eq!(disk.total_bps(), (20_000 + 40_000) * 512 / 2);
    }

    #[test]
    fn filesystems_are_local_and_skip_unanswered_mounts() {
        let root = fixture("basic");
        // "/boot/efi" gets no answer from the probe and must be left out.
        let (p, _) = probe(&["/", "/mnt/My Data"]);
        let mut collector = DiskCollector::with_probe(&root, p, Instant::now()).unwrap();
        let mut snap = Snapshot::new();
        collector.collect(&root, &mut snap).unwrap();

        let disk = snap.disk.unwrap();
        assert!((disk.pressure.unwrap().full.unwrap() - 0.2).abs() < 1e-6);
        let fs = disk.filesystems;
        let points: Vec<_> = fs.iter().map(|f| f.mount_point.clone()).collect();
        assert_eq!(points, [PathBuf::from("/"), PathBuf::from("/mnt/My Data")]);
        assert_eq!(fs[0].fs_type, "ext4");
        assert_eq!(fs[0].source, "/dev/nvme0n1p2");
        assert_eq!(fs[0].space.total, 4_096_000);
    }

    #[test]
    fn space_is_read_only_every_few_ticks() {
        let root = fixture("basic");
        let (p, calls) = probe(&["/"]);
        let mut collector = DiskCollector::with_probe(&root, p, Instant::now()).unwrap();
        let mut snap = Snapshot::new();
        for _ in 0..(tuxvitals_core::disk::FS_EVERY + 1) {
            collector.collect(&root, &mut snap).unwrap();
        }
        // Three local filesystems, asked on the first tick and on tick FS_EVERY.
        assert_eq!(calls.load(Ordering::Relaxed), 2 * 3);
        // In between, the last list is kept.
        assert_eq!(snap.disk.unwrap().filesystems.len(), 1);
    }

    #[test]
    fn a_hanging_filesystem_does_not_stall_the_tick() {
        /// Answers only after a while, like statvfs on a failing drive.
        struct Slow(Arc<AtomicUsize>);
        impl SpaceProbe for Slow {
            fn space(&self, _: &Path) -> Option<Space> {
                if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                    std::thread::sleep(Duration::from_millis(600));
                }
                Some(Space::from_blocks(1000, 250, 200, 4096))
            }
        }

        let root = fixture("basic");
        let calls = Arc::new(AtomicUsize::new(0));
        let mut collector =
            DiskCollector::with_probe(&root, Box::new(Slow(calls)), Instant::now()).unwrap();
        let mut snap = Snapshot::new();
        let started = Instant::now();
        collector.collect(&root, &mut snap).unwrap();
        // The tick gave up waiting, but the disks themselves are there.
        assert!(started.elapsed() < Duration::from_millis(500));
        let disk = snap.disk.take().unwrap();
        assert!(!disk.disks.is_empty());
        assert!(disk.filesystems.is_empty());

        // A later refresh picks up the late answer.
        std::thread::sleep(Duration::from_millis(700));
        for _ in 0..tuxvitals_core::disk::FS_EVERY {
            collector.collect(&root, &mut snap).unwrap();
        }
        assert_eq!(snap.disk.unwrap().filesystems.len(), 3);
    }

    #[test]
    fn missing_mountinfo_keeps_disks_working() {
        let (p, _) = probe(&["/"]);
        let mut collector = DiskCollector::with_probe(&later(), p, Instant::now()).unwrap();
        let mut snap = Snapshot::new();
        collector.collect(&later(), &mut snap).unwrap();
        let disk = snap.disk.unwrap();
        assert!(!disk.disks.is_empty());
        assert!(disk.filesystems.is_empty());
    }

    #[test]
    fn missing_diskstats_disables_the_module() {
        let error = DiskCollector::new(&SysRoot::at("/nonexistent/tuxvitals-test"))
            .err()
            .unwrap();
        assert_eq!(error.kind(), "io.not_found");
    }
}

#[test]
fn battery_collector_skips_peripherals_and_reads_charge_units() {
    use std::time::Instant;
    use tuxvitals_core::battery::{BatteryCollector, BatteryState, REFRESH};

    let root = fixture("laptop");
    let mut collector = BatteryCollector::new(&root).unwrap();
    let start = Instant::now();
    let mut snap = Snapshot::new();
    collector.collect_at(&mut snap, start);

    let sample = snap.battery.unwrap();
    assert_eq!(sample.ac_online, Some(false));
    // The wireless mouse (scope = Device) is not listed.
    assert_eq!(sample.batteries.len(), 1);
    let bat = &sample.batteries[0];
    assert_eq!(bat.name, "BAT0");
    assert_eq!(bat.model, "Fixture Cell");
    assert_eq!(bat.state, BatteryState::Discharging);
    assert_eq!(bat.capacity, 0.8);
    // 3 Ah at 12 V = 36 Wh; a negative current still means 12 W.
    assert_eq!(bat.energy_wh, Some(36.0));
    assert_eq!(bat.power_w, Some(12.0));
    assert_eq!(bat.time_remaining_secs, Some(3 * 3600));
    assert_eq!(bat.health, Some(0.9375));

    // Within REFRESH the last reading is reused.
    let mut again = Snapshot::new();
    collector.collect_at(&mut again, start + REFRESH / 2);
    assert_eq!(again.battery.unwrap(), sample);
}

#[test]
fn two_batteries_count_as_one_and_a_usb_c_charger_is_power() {
    use std::time::Instant;
    use tuxvitals_core::battery::{BatteryCollector, BatteryState};

    let t = Tree::new("battery-two");
    let bat = |name: &str, now: &str, full: &str, status: &str| {
        let d = format!("sys/class/power_supply/{name}");
        t.write(&format!("{d}/type"), "Battery\n");
        t.write(&format!("{d}/status"), status);
        t.write(&format!("{d}/energy_now"), now);
        t.write(&format!("{d}/energy_full"), full);
        t.write(&format!("{d}/energy_full_design"), full);
        t.write(&format!("{d}/power_now"), "10000000\n");
    };
    // No capacity files: the energy gives the charge.
    bat("BAT0", "20000000\n", "40000000\n", "Charging\n");
    bat("BAT1", "10000000\n", "20000000\n", "Not charging\n");
    t.write(
        "sys/class/power_supply/ucsi-source-psy-USBC000:001/type",
        "USB\n",
    );
    t.write(
        "sys/class/power_supply/ucsi-source-psy-USBC000:001/online",
        "1\n",
    );
    let root = t.root();
    let mut collector = BatteryCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect_at(&mut snap, Instant::now());
    let sample = snap.battery.unwrap();
    assert_eq!(sample.ac_online, Some(true));
    assert_eq!(sample.batteries[0].capacity, 0.5);
    assert_eq!(sample.batteries[0].technology, None, "no made-up chemistry");
    let both = sample.combined().unwrap();
    assert_eq!(both.name, "BAT0+BAT1");
    assert_eq!(both.state, BatteryState::Charging);
    assert_eq!(both.energy_wh, Some(30.0));
    assert_eq!(both.capacity, 0.5);
    assert_eq!(both.power_w, Some(20.0));
    // 30 Wh to go at 20 W.
    assert_eq!(both.time_remaining_secs, Some(5400));
}

#[test]
fn a_laptop_whose_battery_shows_up_late_finds_it() {
    use std::time::Instant;
    use tuxvitals_core::battery::BatteryCollector;

    let t = Tree::new("battery-late");
    t.write("sys/class/dmi/id/chassis_type", "10\n");
    t.write("sys/class/power_supply/AC/type", "Mains\n");
    let root = t.root();
    let mut collector = BatteryCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect_at(&mut snap, Instant::now());
    assert!(snap.battery.is_none());
    t.write("sys/class/power_supply/BAT0/type", "Battery\n");
    t.write("sys/class/power_supply/BAT0/capacity", "77\n");
    collector.collect_at(&mut snap, Instant::now());
    assert_eq!(snap.battery.unwrap().batteries[0].capacity, 0.77);
}

#[test]
fn missing_power_supply_disables_battery() {
    use tuxvitals_core::battery::BatteryCollector;
    assert!(BatteryCollector::new(&fixture("basic")).is_err());
}

#[test]
fn intel_gpu_load_comes_from_its_idle_time() {
    use tuxvitals_core::gpu::{GpuCollector, GpuKind, GpuVendor, Missing};

    let root = fixture("laptop");
    let mut collector = GpuCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();

    let gpu = snap.gpu.take().unwrap();
    // card0-eDP-1 is a connector, not a second card.
    assert_eq!(gpu.devices.len(), 1);
    let dev = &gpu.devices[0];
    assert_eq!(dev.info.vendor, GpuVendor::Intel);
    assert_eq!(dev.info.kind, GpuKind::Integrated);
    assert_eq!(dev.info.driver.as_deref(), Some("i915"));
    assert_eq!(dev.info.nodes, ["card0"]);
    // The load needs two readings of the RC6 counter.
    assert_eq!(dev.load, Err(Missing::Measuring));
    assert_eq!(dev.freq_mhz, Some(700));
    assert_eq!(dev.freq_fraction(), Some(0.5));
    assert_eq!(dev.temp_c, Some(45));

    // The fixture's counter does not move: the GT was never idle.
    std::thread::sleep(std::time::Duration::from_millis(20));
    collector.collect(&root, &mut snap).unwrap();
    assert_eq!(snap.gpu.unwrap().devices[0].load, Ok(1.0));
}

#[test]
fn gpus_of_every_vendor_report_what_their_driver_has() {
    use tuxvitals_core::gpu::{GpuCollector, GpuKind, GpuVendor, Missing, PcieLink};

    let root = fixture("gpus");
    let mut collector = GpuCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let gpus = snap.gpu.unwrap().devices;

    // The network card is not a GPU; discrete cards come before Intel's
    // integrated one.
    let ids: Vec<_> = gpus.iter().map(|g| g.info.id.as_str()).collect();
    assert_eq!(ids, ["0000:01:00.0", "0000:02:00.0", "0000:00:02.0"]);

    let amd = &gpus[0];
    assert_eq!(amd.info.name, "AMD Radeon RX 580 Armor 4G OC");
    assert_eq!(amd.info.vendor, GpuVendor::Amd);
    assert_eq!(amd.info.kind, GpuKind::Discrete);
    assert_eq!(amd.info.driver.as_deref(), Some("amdgpu"));
    assert_eq!(amd.load, Ok(0.37));
    assert_eq!(amd.vram_total, Some(8 << 30));
    // The measured clock, and the top level as the maximum.
    assert_eq!(amd.freq_mhz, Some(1150));
    assert_eq!(amd.max_freq_mhz, Some(1366));
    assert_eq!(amd.mem_freq_mhz, Some(2000));
    assert_eq!(amd.mem_max_freq_mhz, Some(2000));
    assert_eq!(amd.temp_c, Some(61));
    assert_eq!(amd.power_w, Some(98.0));
    assert_eq!(amd.power_cap_w, Some(145.0));
    assert_eq!(amd.fan_rpm(), Some(1210));
    // Every sensor with its name and limits; the junction is closest to
    // its limit.
    let temps: Vec<_> = amd
        .temps
        .iter()
        .map(|t| (t.label.as_str(), t.celsius, t.crit, t.emergency))
        .collect();
    assert_eq!(
        temps,
        [
            ("edge", 61.0, Some(100.0), Some(105.0)),
            ("junction", 75.0, Some(110.0), Some(115.0)),
            ("mem", 70.0, Some(100.0), None),
        ]
    );
    assert_eq!(amd.hottest().unwrap().label, "mem");
    assert_eq!(amd.memory_busy, Some(0.41));
    assert_eq!(amd.gtt_used, Some(432013312));
    assert_eq!(amd.voltage_mv, Some(1050));
    assert!((amd.fan_percent().unwrap() - 97.0 / 255.0).abs() < 1e-6);
    // An idle card slows its link down.
    let link = |generation, width| Some(PcieLink { generation, width });
    assert_eq!(amd.pcie, link(3, 8));
    // What it tells once: versions, the board's maker, its limits.
    assert_eq!(amd.info.pci_ids.as_deref(), Some("1002:67df"));
    assert_eq!(
        amd.info.board_vendor.as_deref(),
        Some("Micro-Star International Co., Ltd. [MSI]")
    );
    let specs = amd.info.specs.as_ref().unwrap();
    assert_eq!(specs.driver_version.as_deref(), Some("Linux 7.3.1-arch1-1"));
    assert_eq!(specs.firmware.as_deref(), Some("113-D0090200-100"));
    assert_eq!(specs.gtt_total, Some(16777216000));
    assert_eq!(specs.pcie_max, link(3, 16));
    assert_eq!(specs.power_limit_range, Some((120.0, 160.0)));

    // Asleep: named, but nothing read (reading would wake it).
    let nvidia = &gpus[1];
    assert_eq!(nvidia.info.name, "NVIDIA GeForce RTX 3060 Lite Hash Rate");
    assert_eq!(nvidia.info.kind, GpuKind::Discrete);
    assert!(nvidia.asleep);
    assert_eq!(nvidia.load, Err(Missing::Asleep));
    assert_eq!(nvidia.temp_c, None);
    // Not even its versions: reading them could wake it.
    assert_eq!(nvidia.info.specs, None);

    let intel = &gpus[2];
    assert_eq!(intel.info.name, "Intel Iris Xe Graphics");
    assert_eq!(intel.info.kind, GpuKind::Integrated);
    assert_eq!(intel.info.driver.as_deref(), Some("xe"));
    assert_eq!(intel.load, Err(Missing::Measuring)); // until the second reading
    assert_eq!(
        (intel.freq_mhz, intel.max_freq_mhz),
        (Some(800), Some(1300))
    );
}

#[test]
fn cards_are_told_apart_by_kind() {
    use tuxvitals_core::gpu::{GpuCollector, GpuKind};

    let t = Tree::new("gpu-kinds");
    // An AMD APU: off bus 0, but its hwmon has the APU's vddnb voltage.
    let apu = t.pci("0000:c4:00.0", "1002", "030000", "amdgpu");
    t.write(&format!("{apu}/hwmon/hwmon1/in1_label"), "vddnb\n");
    // Its power sensor is the whole package's (PPT), and its 512 MiB of
    // "video memory" a carve-out that is always nearly full.
    t.write(&format!("{apu}/hwmon/hwmon1/power1_input"), "18000000\n");
    t.write(&format!("{apu}/mem_info_vram_used"), "530000000\n");
    t.write(&format!("{apu}/mem_info_vram_total"), "536870912\n");
    t.write(&format!("{apu}/gpu_busy_percent"), "12\n");
    t.node("card1", &apu);
    t.node("renderD129", &apu);
    t.write("sys/class/drm/card1-eDP-1/enabled", "enabled\n");
    t.write("sys/class/drm/card1-DP-1/enabled", "disabled\n");
    // A virtual machine's virtio-gpu: the DRM device sits below the PCI one.
    let virtio = t.pci("0000:00:01.0", "1af4", "030000", "virtio-pci");
    let virtio0 = format!("{virtio}/virtio0");
    t.link(&format!("{virtio0}/driver"), "sys/bus/drivers/virtio_gpu");
    t.node("card0", &virtio0);
    // A server's management chip.
    let ast = t.pci("0000:05:00.0", "1a03", "030000", "ast");
    t.node("card2", &ast);
    // An NVIDIA card without nvidia-drm: on PCI only.
    t.pci("0000:01:00.0", "10de", "030000", "nvidia");
    // A virtual function of an SR-IOV card: not a card of its own.
    let vf = t.pci("0000:03:00.1", "8086", "038000", "xe");
    t.link(
        &format!("{vf}/physfn"),
        "sys/devices/pci0000:00/0000:03:00.0",
    );

    let root = t.root();
    let mut collector = GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent)).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let gpus = snap.gpu.unwrap();
    let list: Vec<(&str, GpuKind)> = gpus
        .devices
        .iter()
        .map(|d| (d.info.id.as_str(), d.info.kind))
        .collect();
    assert_eq!(
        list,
        [
            ("0000:01:00.0", GpuKind::Discrete),
            ("0000:c4:00.0", GpuKind::Integrated),
            ("0000:00:01.0", GpuKind::Virtual),
            ("0000:05:00.0", GpuKind::DisplayOnly),
        ]
    );
    let apu = &gpus.devices[1];
    assert_eq!(apu.info.nodes, ["card1", "renderD129"]);
    assert_eq!(apu.info.displays, ["eDP-1"]);
    assert_eq!(apu.load, Ok(0.12));
    assert_eq!(apu.power_w, Some(18.0));
    assert!(apu.power_is_package);
    assert_eq!(apu.vram_used, Some(530_000_000));
    assert_eq!(apu.vram_fraction(), None, "no video memory alert on an APU");
    assert!(!apu.crash_dump);
    assert_eq!(gpus.gpus().count(), 2);
}

#[test]
fn a_crash_dump_says_the_card_was_reset() {
    use tuxvitals_core::gpu::GpuCollector;

    let t = Tree::new("gpu-reset");
    let card = t.pci("0000:03:00.0", "1002", "030000", "amdgpu");
    t.write(&format!("{card}/gpu_busy_percent"), "0\n");
    t.node("card0", &card);
    t.link("sys/class/devcoredump/devcd1/failing_device", &card);
    let root = t.root();
    let mut collector = GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent)).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    assert!(snap.gpu.unwrap().devices[0].crash_dump);
}

#[test]
fn a_card_plugged_in_later_shows_up() {
    use std::time::Duration;
    use tuxvitals_core::gpu::GpuCollector;

    let t = Tree::new("gpu-hotplug");
    let igpu = t.pci("0000:00:02.0", "8086", "030000", "i915");
    t.node("card0", &igpu);
    let root = t.root();
    let mut collector = GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent))
        .unwrap()
        .rediscover_every(Duration::ZERO);
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    assert_eq!(snap.gpu.take().unwrap().devices.len(), 1);

    // An eGPU over Thunderbolt.
    let egpu = t.pci("0000:07:00.0", "1002", "030000", "amdgpu");
    t.node("card1", &egpu);
    collector.collect(&root, &mut snap).unwrap();
    let ids: Vec<String> = snap
        .gpu
        .take()
        .unwrap()
        .devices
        .iter()
        .map(|d| d.info.id.clone())
        .collect();
    assert_eq!(ids, ["0000:07:00.0", "0000:00:02.0"]);

    // Unplugged again.
    std::fs::remove_file(t.0.join("sys/class/drm/card1")).unwrap();
    std::fs::remove_file(t.0.join("sys/bus/pci/devices/0000:07:00.0")).unwrap();
    collector.collect(&root, &mut snap).unwrap();
    assert_eq!(snap.gpu.unwrap().devices.len(), 1);
}

#[test]
fn intel_arc_reports_through_xe_hwmon() {
    use std::time::Duration;
    use tuxvitals_core::gpu::{GpuCollector, GpuKind, Missing, Throttle};

    let t = Tree::new("gpu-arc");
    let arc = t.pci("0000:03:00.0", "8086", "030000", "xe");
    t.node("card1", &arc);
    let h = format!("{arc}/hwmon/hwmon4");
    // xe: no temp1 input; the package, memory and PCIe sensors from temp2.
    t.write(&format!("{h}/temp1_label"), "pkg\n");
    for (i, label, mc) in [(2, "pkg", 54000), (3, "vram", 60000), (5, "pcie", 48000)] {
        t.write(&format!("{h}/temp{i}_label"), &format!("{label}\n"));
        t.write(&format!("{h}/temp{i}_input"), &format!("{mc}\n"));
        t.write(&format!("{h}/temp{i}_crit"), "105000\n");
    }
    t.write(&format!("{h}/power1_max"), "190000000\n");
    t.write(&format!("{h}/energy1_input"), "1000000\n");
    t.write(&format!("{h}/in1_input"), "920\n");
    for (i, rpm) in [(1, 1100), (2, 1150), (3, 0)] {
        t.write(&format!("{h}/fan{i}_input"), &format!("{rpm}\n"));
    }
    let freq = format!("{arc}/tile0/gt0/freq0");
    t.write(&format!("{freq}/act_freq"), "2050\n");
    t.write(&format!("{freq}/max_freq"), "2400\n");
    t.write(&format!("{freq}/rp0_freq"), "2850\n");
    t.write(&format!("{freq}/throttle/reasons"), "pl1 thermal\n");
    t.write(
        &format!("{arc}/tile0/gt0/gtidle/idle_residency_ms"),
        "1000\n",
    );

    let root = t.root();
    let mut collector = GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent)).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let card = snap.gpu.take().unwrap().devices.remove(0);
    assert_eq!(card.info.kind, GpuKind::Discrete);
    assert_eq!(card.load, Err(Missing::Measuring));
    let labels: Vec<&str> = card.temps.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, ["pkg", "vram", "pcie"]);
    assert_eq!(card.temp_c, Some(54));
    assert_eq!(card.temps[1].crit, Some(105.0));
    assert_eq!(card.power_cap_w, Some(190.0));
    // The power comes from the energy counter: none on the first reading.
    assert_eq!(card.power_w, None);
    assert_eq!(card.voltage_mv, Some(920));
    assert_eq!(card.fans.len(), 3);
    assert_eq!(card.fan_rpm(), Some(1100));
    // RP0 is the hardware's top clock; max_freq only today's setting.
    assert_eq!((card.freq_mhz, card.max_freq_mhz), (Some(2050), Some(2850)));
    assert_eq!(
        card.throttle,
        Some(vec![Throttle::Thermal, Throttle::PowerLimit])
    );

    // 10 J in about 0.2 s: about 50 W.
    std::thread::sleep(Duration::from_millis(200));
    t.write(&format!("{h}/energy1_input"), "11000000\n");
    collector.collect(&root, &mut snap).unwrap();
    let card = snap.gpu.unwrap().devices.remove(0);
    let watts = card.power_w.unwrap();
    assert!((20.0..=55.0).contains(&watts), "{watts} W");
    assert!(card.load.is_ok());
}

#[test]
fn nouveau_reports_its_sensors_but_no_load() {
    use tuxvitals_core::gpu::{GpuCollector, Missing};

    let t = Tree::new("gpu-nouveau");
    let card = t.pci("0000:01:00.0", "10de", "030000", "nouveau");
    t.node("card0", &card);
    let h = format!("{card}/hwmon/hwmon1");
    t.write(&format!("{h}/temp1_input"), "47000\n");
    t.write(&format!("{h}/temp1_crit"), "100000\n");
    t.write(&format!("{h}/fan1_input"), "900\n");
    t.write(&format!("{h}/power1_input"), "21000000\n");
    t.write(&format!("{h}/in0_input"), "850\n");
    let root = t.root();
    let mut collector = GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent)).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let card = snap.gpu.unwrap().devices.remove(0);
    assert_eq!(card.load, Err(Missing::NotSupported));
    assert_eq!(card.temp_c, Some(47));
    assert_eq!(card.temps[0].crit, Some(100.0));
    assert_eq!(card.fan_rpm(), Some(900));
    assert_eq!(card.power_w, Some(21.0));
    assert_eq!(card.voltage_mv, Some(850));
}

#[test]
fn intel_integrated_power_needs_root() {
    use tuxvitals_core::gpu::GpuCollector;
    use tuxvitals_core::helper::rapl;

    let t = Tree::new("gpu-igpu-power");
    let igpu = t.pci("0000:00:02.0", "8086", "030000", "i915");
    t.node("card0", &igpu);
    let root = t.root();
    // The counters need root, and the system service is not running.
    let mut collector = GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent))
        .unwrap()
        .with_rapl(rapl::Reader::needing_root(None));
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let card = snap.gpu.unwrap().devices.remove(0);
    assert_eq!(card.power_w, None);
    assert!(card.power_needs_root);
}

#[test]
fn an_arm_gpu_is_named_and_read_from_devfreq_and_thermal_zones() {
    use tuxvitals_core::gpu::{GpuCollector, GpuKind, GpuVendor, Missing};

    let t = Tree::new("gpu-arm");
    let gpu = "sys/devices/platform/fb000000.gpu";
    t.write(
        &format!("{gpu}/of_node/compatible"),
        "rockchip,rk3588-mali\0arm,mali-valhall-csf\0",
    );
    t.link(&format!("{gpu}/driver"), "sys/bus/drivers/panthor");
    t.write(&format!("{gpu}/power/runtime_status"), "active\n");
    t.write(
        &format!("{gpu}/devfreq/fb000000.gpu/cur_freq"),
        "600000000\n",
    );
    t.write(
        &format!("{gpu}/devfreq/fb000000.gpu/max_freq"),
        "1000000000\n",
    );
    t.node("card1", gpu);
    t.node("renderD128", gpu);
    // The display controller is a device of its own.
    let vop = "sys/devices/platform/display-subsystem";
    t.link(&format!("{vop}/driver"), "sys/bus/drivers/rockchip-drm");
    t.node("card0", vop);
    let zone = "sys/class/thermal/thermal_zone5";
    t.write(&format!("{zone}/type"), "gpu-thermal\n");
    t.write(&format!("{zone}/temp"), "48500\n");
    t.write(&format!("{zone}/trip_point_0_type"), "passive\n");
    t.write(&format!("{zone}/trip_point_0_temp"), "85000\n");
    t.write(&format!("{zone}/trip_point_1_type"), "critical\n");
    t.write(&format!("{zone}/trip_point_1_temp"), "115000\n");

    let root = t.root();
    let mut collector = GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent)).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let gpus = snap.gpu.unwrap().devices;
    assert_eq!(gpus.len(), 2);
    let mali = &gpus[0];
    assert_eq!(mali.info.name, "Arm Mali (RK3588)");
    assert_eq!(mali.info.vendor, GpuVendor::Other);
    assert_eq!(mali.info.kind, GpuKind::Integrated);
    assert_eq!(mali.info.id, "fb000000.gpu");
    // No load of its own: the processes' fdinfo gives it.
    assert_eq!(mali.load, Err(Missing::NotSupported));
    assert_eq!((mali.freq_mhz, mali.max_freq_mhz), (Some(600), Some(1000)));
    let temp = &mali.temps[0];
    assert_eq!(temp.label, "gpu-thermal");
    assert_eq!(
        (temp.celsius, temp.crit, temp.emergency),
        (48.0, Some(85.0), Some(115.0))
    );
    assert_eq!(gpus[1].info.kind, GpuKind::DisplayOnly);
}

/// NVML stand-ins: a library that is not there, one from an older driver
/// than the one running, and one with a single card.
mod fake_nvml {
    use tuxvitals_core::gpu::nvml::{NvmlLibrary, NvmlProcess, NvmlSession, NvmlUnavailable};
    use tuxvitals_core::gpu::{EngineClass, Fan, Reading, Specs, Temp, Throttle};

    pub struct Absent;
    impl NvmlLibrary for Absent {
        fn open(&self) -> Result<Box<dyn NvmlSession>, NvmlUnavailable> {
            Err(NvmlUnavailable::Missing)
        }
    }

    pub struct Mismatch;
    impl NvmlLibrary for Mismatch {
        fn open(&self) -> Result<Box<dyn NvmlSession>, NvmlUnavailable> {
            Err(NvmlUnavailable::VersionMismatch)
        }
    }

    pub struct OneCard {
        pub lost: bool,
    }
    impl NvmlLibrary for OneCard {
        fn open(&self) -> Result<Box<dyn NvmlSession>, NvmlUnavailable> {
            Ok(Box::new(Session { lost: self.lost }))
        }
    }

    struct Session {
        lost: bool,
    }
    impl NvmlSession for Session {
        fn device(&mut self, slot: &str) -> Option<usize> {
            (slot == "0000:01:00.0").then_some(0)
        }
        fn name(&self, _: usize) -> Option<String> {
            Some("NVIDIA GeForce RTX 4060 Laptop GPU".into())
        }
        fn read(&self, _: usize) -> Reading {
            if self.lost {
                return Reading {
                    lost: true,
                    ..Reading::default()
                };
            }
            Reading {
                usage: Some(0.71),
                engines: vec![
                    (EngineClass::Render3d, 0.71),
                    (EngineClass::VideoDecode, 0.2),
                ],
                vram_used: Some(3 << 30),
                vram_total: Some(8 << 30),
                temps: vec![Temp {
                    label: String::new(),
                    celsius: 64.0,
                    crit: Some(87.0),
                    emergency: Some(102.0),
                }],
                fans: vec![
                    Fan {
                        rpm: None,
                        percent: Some(0.4),
                    },
                    Fan {
                        rpm: None,
                        percent: Some(0.42),
                    },
                ],
                throttle: Some(vec![Throttle::PowerLimit]),
                perf_state: Some(0),
                energy_j: Some(1234.5),
                ..Reading::default()
            }
        }
        fn specs(&self, _: usize) -> Specs {
            Specs {
                driver_version: Some("580.95.05".into()),
                firmware: Some("95.07.36.00.0B".into()),
                fan_count: Some(2),
                ..Specs::default()
            }
        }
        fn processes(&self, _: usize, since: u64) -> (Vec<NvmlProcess>, u64) {
            let blender = NvmlProcess {
                pid: 48211,
                engines: vec![(EngineClass::Render3d, 0.7)],
                memory: Some(3 << 30),
            };
            (vec![blender], since + 1)
        }
    }
}

#[test]
fn nvidia_cards_are_read_through_nvml() {
    use tuxvitals_core::gpu::{EngineClass, GpuCollector, Missing};

    let t = Tree::new("gpu-nvml");
    t.pci("0000:01:00.0", "10de", "030000", "nvidia");
    let root = t.root();
    let read = |lib: Box<dyn tuxvitals_core::gpu::nvml::NvmlLibrary>| {
        let mut collector = GpuCollector::with_nvml(&root, lib).unwrap();
        let mut snap = Snapshot::new();
        collector.collect(&root, &mut snap).unwrap();
        snap.gpu.unwrap()
    };

    let gpu = read(Box::new(fake_nvml::OneCard { lost: false }));
    let card = &gpu.devices[0];
    assert_eq!(card.info.name, "NVIDIA GeForce RTX 4060 Laptop GPU");
    assert_eq!(card.load, Ok(0.71));
    assert_eq!(card.vram_used, Some(3 << 30));
    assert_eq!(card.temp_c, Some(64));
    assert_eq!(card.temps[0].crit, Some(87.0));
    assert_eq!(card.fans.len(), 2);
    assert_eq!(
        card.throttle,
        Some(vec![tuxvitals_core::gpu::Throttle::PowerLimit])
    );
    assert_eq!(card.engines[1], (EngineClass::VideoDecode, 0.2));
    let specs = card.info.specs.as_ref().unwrap();
    assert_eq!(specs.driver_version.as_deref(), Some("580.95.05"));
    assert_eq!(specs.firmware.as_deref(), Some("95.07.36.00.0B"));
    // Every user's processes, with their card and memory.
    let (pid, usage) = &gpu.processes[0];
    assert_eq!(*pid, 48211);
    assert_eq!(usage.card.as_deref(), Some("0000:01:00.0"));
    assert_eq!(usage.engines, [(EngineClass::Render3d, 0.7)]);
    assert_eq!(usage.memory, Some(3 << 30));

    // Why there is nothing, when there is nothing.
    let lost = read(Box::new(fake_nvml::OneCard { lost: true }));
    assert_eq!(lost.devices[0].load, Err(Missing::Resetting));
    let absent = read(Box::new(fake_nvml::Absent));
    assert_eq!(absent.devices[0].load, Err(Missing::NeedsLibrary));
    let mismatch = read(Box::new(fake_nvml::Mismatch));
    assert_eq!(mismatch.devices[0].load, Err(Missing::NeedsRestart));
}

#[test]
fn network_collector_lists_physical_interfaces_and_tunnels() {
    use std::time::Instant;
    use tuxvitals_core::network::{InterfaceKind, NetworkCollector};

    let root = fixture("desktop");
    let t0 = Instant::now();
    let mut collector = NetworkCollector::starting_at(&root, t0).unwrap();
    let mut snap = Snapshot::new();
    collector
        .collect_at(&root, &mut snap, t0 + Duration::from_secs(1))
        .unwrap();
    let net = snap.network.unwrap();
    let names: Vec<&str> = net.interfaces.iter().map(|i| i.name.as_str()).collect();
    // lo and docker0 are hidden; the tunnel comes last.
    assert_eq!(names, ["enp3s0", "wlp2s0", "wg0"]);

    let eth = &net.interfaces[0];
    assert_eq!(eth.kind, InterfaceKind::Ethernet);
    assert!(eth.connected);
    assert_eq!(eth.link_mbps, Some(1000));
    assert_eq!(eth.mac.as_deref(), Some("a4:5e:60:00:00:01"));
    // Same file twice: no traffic in between.
    assert_eq!(eth.rx_bps, Some(0));
    assert_eq!(eth.rx_total, 1_000_000);

    let wifi = &net.interfaces[1];
    assert_eq!(wifi.kind, InterfaceKind::WiFi);
    // -70 dBm, the way NetworkManager shows it (the quality, 35 of 70,
    // has a scale of the driver's choosing).
    assert!((wifi.signal.unwrap() - 0.6).abs() < 1e-6);
    assert_eq!(wifi.link_mbps, None);

    let vpn = &net.interfaces[2];
    assert_eq!(vpn.kind, InterfaceKind::Vpn);
    assert!(vpn.connected);
    assert_eq!(vpn.mac, None);
}

#[test]
fn sensor_collector_reads_temperatures_and_fans() {
    use tuxvitals_core::sensors::{ChipKind, SensorCollector};

    let root = fixture("desktop");
    let mut collector = SensorCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let sensors = snap.sensors.unwrap();

    let kinds: Vec<ChipKind> = sensors.chips.iter().map(|c| c.kind).collect();
    // acpi_fan has no inputs and is left out; the x86_pkg_temp zone has no
    // hwmon chip and comes from /sys/class/thermal, the acpitz zone has one
    // (hwmon9) and is not read twice.
    assert_eq!(
        kinds,
        [
            ChipKind::Cpu,
            ChipKind::Cpu,
            ChipKind::Storage,
            ChipKind::Board
        ]
    );
    assert_eq!(sensors.chips[1].driver, "x86_pkg_temp");
    assert_eq!(sensors.chips[1].temperatures[0].celsius, 58.0);
    assert_eq!(sensors.cpu_celsius(), Some(61.25));
    assert_eq!(sensors.hottest_celsius(), Some(61.25));

    let nvme = &sensors.chips[2];
    assert_eq!(nvme.model.as_deref(), Some("Samsung SSD 980 PRO 1TB"));
    assert_eq!(nvme.temperatures[0].critical, Some(84.85));

    let board = &sensors.chips[3];
    // AUXTIN0 reads 127 °C: an unwired input, dropped. fan2 reads 0 RPM and
    // has never turned: an empty header, hidden.
    assert_eq!(board.temperatures.len(), 1);
    assert_eq!(board.fans.len(), 1);
    assert_eq!(board.fans[0].label.as_deref(), Some("CPU_FAN"));
    assert_eq!(board.fans[0].rpm, 1180);
}

#[test]
fn a_process_whose_name_is_not_utf8_is_listed() {
    use tuxvitals_core::process::{Parts, ProcessCollector, ProcessSource, Watched};

    static WATCHED: Watched = Watched::new(Parts::ALL);
    let root = fixture("odd-name");
    let mut collector = ProcessCollector::new(&root, ProcessSource::Direct, &WATCHED).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let list = snap.processes.unwrap().processes;
    assert_eq!(list.len(), 1);
    assert_eq!(&*list[0].name, "bad\u{fffd}name");
}

#[test]
fn process_collector_lists_processes_with_full_names() {
    use tuxvitals_core::process::{Parts, ProcessCollector, ProcessSource, Watched};

    static WATCHED: Watched = Watched::new(Parts::ALL);
    let root = fixture("desktop");
    let mut collector = ProcessCollector::new(&root, ProcessSource::Direct, &WATCHED).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let sample = snap.processes.unwrap();

    let mut list = sample.processes.to_vec();
    list.sort_by_key(|p| p.pid);
    assert_eq!(list.len(), 2);
    assert_eq!(&*list[0].name, "systemd");
    // The kernel's name is cut at 15 bytes; the command line completes it.
    assert_eq!(&*list[1].name, "gnome-shell-calendar-server");
    assert_eq!(list[1].threads, 4);
    assert_eq!(list[1].state, 'R');
    let page = u64::try_from(rustix::param::page_size()).unwrap();
    assert_eq!(list[1].memory, 2000 * page);
    assert!(!list[1].user.is_empty());
    // Nothing ran between the two scans of the same files.
    assert_eq!(list[1].cpu, 0.0);
    assert_eq!(sample.generation, 2);
}

#[test]
fn system_collector_reads_uptime_and_load() {
    use tuxvitals_core::system::SystemCollector;

    let mut snap = Snapshot::new();
    SystemCollector
        .collect(&fixture("desktop"), &mut snap)
        .unwrap();
    let system = snap.system.unwrap();
    assert_eq!(system.uptime_secs, 93784);
    assert_eq!(system.load, [0.52, 0.58, 0.59]);
}

#[test]
fn gpu_usage_per_process_comes_from_drm_fdinfo() {
    use tuxvitals_core::process::{Parts, ProcessCollector, ProcessSource, Watched};

    static WATCHED: Watched = Watched::new(Parts::ALL);
    // A fake /proc, written here: the fdinfo must change between two scans.
    let base = std::env::temp_dir().join(format!("tuxvitals-gpu-{}", std::process::id()));
    let proc_ = base.join("proc");
    let pid = proc_.join("500");
    std::fs::create_dir_all(pid.join("fd")).unwrap();
    std::fs::create_dir_all(pid.join("fdinfo")).unwrap();
    std::fs::create_dir_all(base.join("sys")).unwrap();
    std::fs::write(proc_.join("stat"), "cpu  1 0 1 8 0 0 0 0 0 0\n").unwrap();
    std::fs::write(
        pid.join("stat"),
        "500 (game) S 1 500 500 0 -1 0 0 0 0 0 10 10 0 0 20 0 1 0 777 0 0\n",
    )
    .unwrap();
    std::fs::write(pid.join("statm"), "100 50 10 1 0 20 0\n").unwrap();
    std::os::unix::fs::symlink("/dev/dri/renderD128", pid.join("fd/3")).unwrap();
    std::os::unix::fs::symlink("/dev/null", pid.join("fd/4")).unwrap();
    let fdinfo = |ns: u64| {
        format!(
            "drm-driver:\tamdgpu\ndrm-client-id:\t9\ndrm-pdev:\t0000:01:00.0\n\
             drm-engine-gfx:\t{ns} ns\ndrm-resident-vram:\t2048 KiB\n"
        )
    };
    std::fs::write(pid.join("fdinfo/3"), fdinfo(1_000_000_000)).unwrap();

    let root = SysRoot::at(&base);
    // The first scan, in `new`, takes the first reading.
    let mut collector = ProcessCollector::new(&root, ProcessSource::Direct, &WATCHED).unwrap();
    let started = std::time::Instant::now();
    std::thread::sleep(Duration::from_millis(200));
    // 100 ms of work in the ~200 ms that passed: about half.
    std::fs::write(pid.join("fdinfo/3"), fdinfo(1_100_000_000)).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let wall = started.elapsed().as_secs_f32();
    let sample = snap.processes.unwrap();
    use tuxvitals_core::process::GpuAccess;
    assert!(matches!(sample.gpu_access, GpuAccess::Own | GpuAccess::All));
    let game = &sample.processes[0];
    let gpu = game.gpu.expect("own process: GPU usage known");
    assert!((gpu - 0.1 / wall).abs() < 0.1, "gpu {gpu}, wall {wall}");
    // The card it runs on, and its memory there.
    let card = &game.gpu_cards[0];
    assert_eq!(card.card.as_deref(), Some("0000:01:00.0"));
    assert_eq!(card.memory, Some(2 << 20));
    std::fs::remove_dir_all(&base).unwrap();
}

/// A system service on `root`, at the other end of a socket pair, and a
/// client connected to it.
fn service(root: &SysRoot) -> tuxvitals_core::helper::Helper {
    use std::os::unix::net::UnixStream;
    let (client, server) = UnixStream::pair().unwrap();
    let service = tuxvitals_core::helper::server::Service::new(root.clone());
    std::thread::spawn(move || {
        let input = std::io::BufReader::new(server.try_clone().unwrap());
        let _ = tuxvitals_core::helper::server::serve(&service, &|| true, input, server);
    });
    tuxvitals_core::helper::Helper::with_stream(client).unwrap()
}

/// RAPL zones: a package and its `uncore` (Intel graphics).
fn rapl_zones(t: &Tree, package_uj: u64, uncore_uj: u64) {
    let z = "sys/class/powercap/intel-rapl:0";
    t.write(&format!("{z}/name"), "package-0\n");
    t.write(&format!("{z}/energy_uj"), &format!("{package_uj}\n"));
    t.write(&format!("{z}/max_energy_range_uj"), "262143328850\n");
    let u = "sys/class/powercap/intel-rapl:0/intel-rapl:0:1";
    t.write(&format!("{u}/name"), "uncore\n");
    t.write(&format!("{u}/energy_uj"), &format!("{uncore_uj}\n"));
    t.write(&format!("{u}/max_energy_range_uj"), "262143328850\n");
    if t.0
        .join("sys/class/powercap/intel-rapl:0:1")
        .symlink_metadata()
        .is_err()
    {
        t.link("sys/class/powercap/intel-rapl:0:1", u);
    }
    // The MMIO copy of the package zone is not counted twice.
    t.write("sys/class/powercap/intel-rapl-mmio:0/name", "package-0\n");
    t.write("sys/class/powercap/intel-rapl-mmio:0/energy_uj", "5\n");
}

#[test]
fn intel_integrated_power_comes_through_the_service() {
    use tuxvitals_core::gpu::GpuCollector;
    use tuxvitals_core::helper::rapl;

    let t = Tree::new("gpu-igpu-service");
    let igpu = t.pci("0000:00:02.0", "8086", "030000", "i915");
    t.node("card0", &igpu);
    rapl_zones(&t, 1_000_000, 1_000_000);
    let root = t.root();
    let mut collector = GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent))
        .unwrap()
        .with_rapl(rapl::Reader::needing_root(Some(service(&root))));
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let card = snap.gpu.take().unwrap().devices.remove(0);
    assert!(!card.power_needs_root);
    assert_eq!(card.power_w, None, "one read gives no power yet");
    std::thread::sleep(Duration::from_millis(250));
    rapl_zones(&t, 9_000_000, 2_000_000);
    collector.collect(&root, &mut snap).unwrap();
    let card = snap.gpu.unwrap().devices.remove(0);
    // 1 J in a quarter of a second or a little more.
    let w = card.power_w.unwrap();
    assert!((1.0..=4.1).contains(&w), "{w} W");
}

#[test]
fn processor_power_from_its_energy_counters() {
    use tuxvitals_core::helper::rapl;

    let t = Tree::new("cpu-rapl");
    let basic = fixture("basic");
    for file in ["stat", "cpuinfo"] {
        t.write(&format!("proc/{file}"), &basic.read_proc(file).unwrap());
    }
    rapl_zones(&t, 10_000_000, 0);
    let root = t.root();
    let mut collector = CpuCollector::new(&root)
        .unwrap()
        .with_rapl(rapl::Reader::with_service(None));
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    assert_eq!(snap.cpu.as_ref().unwrap().power_w, None);
    std::thread::sleep(Duration::from_millis(250));
    rapl_zones(&t, 13_000_000, 0);
    collector.collect(&root, &mut snap).unwrap();
    let cpu = snap.cpu.unwrap();
    let w = cpu.power_w.unwrap();
    assert!((1.0..=12.1).contains(&w), "{w} W");
    assert!(!cpu.power_needs_root);

    // No counters at all: no power, and nothing that needs root.
    let root = fixture("basic");
    let mut collector = CpuCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let cpu = snap.cpu.unwrap();
    assert_eq!((cpu.power_w, cpu.power_needs_root), (None, false));
}

#[test]
fn the_service_reads_other_processes_files() {
    let t = Tree::new("service-processes");
    let pid = "proc/4242";
    t.write(
        &format!("{pid}/stat"),
        "4242 (game) S 1 4242 4242 0 -1 0 0 0 0 0 10 5 0 0 20 0 3 0 777 0 0\n",
    );
    t.write(
        &format!("{pid}/io"),
        "rchar: 1\nwchar: 2\nread_bytes: 4096\nwrite_bytes: 8192\n",
    );
    t.write(&format!("{pid}/smaps_rollup"), "Rss: 900 kB\nPss: 512 kB\n");
    t.link(&format!("{pid}/exe"), "/usr/bin/game");
    t.link(&format!("{pid}/fd/3"), "/dev/dri/renderD128");
    // A socket link's target is not a path in the tree.
    std::os::unix::fs::symlink("socket:[9001]", t.0.join(format!("{pid}/fd/4"))).unwrap();
    t.link(&format!("{pid}/fd/5"), "/home/someone/secret.txt");
    t.write(
        &format!("{pid}/fdinfo/3"),
        "drm-driver:\tamdgpu\ndrm-client-id:\t7\ndrm-engine-gfx:\t1000 ns\n",
    );
    t.write(&format!("{pid}/fdinfo/5"), "pos:\t0\nflags:\t0100000\n");
    let root = t.root();
    let mut helper = service(&root);
    assert!(helper.connected());

    let fds = helper.gpu_fds(&[4242, 1]).unwrap();
    assert_eq!(fds[&4242], vec![(3, String::from("renderD128"))]);
    assert!(!fds.contains_key(&1));

    // Only GPU descriptors' fdinfo is given: not the private file's.
    let infos = helper.fdinfo(&[(4242, 3), (4242, 5)]).unwrap();
    assert_eq!(infos.len(), 1);
    assert!(infos[&(4242, 3)].contains("drm-engine-gfx:\t1000 ns\n"));

    let owners = helper.socket_owners(&[]).unwrap();
    assert_eq!(owners.sockets.get(&9001), Some(&4242));

    let extras = helper.process(4242).unwrap().unwrap();
    assert_eq!(extras.executable.as_deref(), Some("/usr/bin/game"));
    assert_eq!(extras.io, Some((4096, 8192)));
    assert_eq!(extras.sockets, vec![9001]);
    assert_eq!(extras.pss, Some(512 * 1024));
    let io = helper.disk_io(&[4242, 1]).unwrap();
    assert_eq!(io.get(&4242), Some(&(4096, 8192)));
    assert!(!io.contains_key(&1));
    assert_eq!(helper.process(1).unwrap(), None, "a process that is gone");

    assert!(helper.rapl().unwrap().zones.is_empty());
}

#[test]
fn a_refused_client_is_told_so() {
    use std::os::unix::net::UnixStream;
    let (client, server) = UnixStream::pair().unwrap();
    std::thread::spawn(move || {
        let input = std::io::BufReader::new(server.try_clone().unwrap());
        let service = tuxvitals_core::helper::server::Service::new(SysRoot::at("/nonexistent"));
        let _ = tuxvitals_core::helper::server::serve(&service, &|| false, input, server);
    });
    let err = tuxvitals_core::helper::Helper::with_stream(client)
        .err()
        .unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
}

#[test]
fn no_service_means_no_connection() {
    let mut helper = tuxvitals_core::helper::Helper::at("/nonexistent/daemon.sock");
    assert!(!helper.connected());
    assert!(helper.socket_owners(&[]).is_none());
}

/// A hardware dump read back gives what the machine itself gave.
#[test]
fn a_hardware_dump_reads_back_the_same() {
    use tuxvitals_core::gpu::GpuCollector;
    use tuxvitals_core::sensors::SensorCollector;

    for name in ["desktop", "gpus", "laptop"] {
        let root = fixture(name);
        let out =
            std::env::temp_dir().join(format!("tuxvitals-dump-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        let stats = tuxvitals_core::dump::dump(&root, &out).unwrap();
        assert!(stats.files > 0, "{name}");
        // Card names come from the pci.ids of the computer reading the
        // dump, not from the dump.
        let ids = format!("{}/tests/fixtures/{name}/usr", env!("CARGO_MANIFEST_DIR"));
        if std::path::Path::new(&ids).exists() {
            std::os::unix::fs::symlink(&ids, out.join("usr")).unwrap();
        }
        let copy = SysRoot::at(&out);

        let read = |root: &SysRoot| {
            let mut snap = Snapshot::new();
            if let Ok(mut c) = SensorCollector::new(root) {
                c.collect(root, &mut snap).unwrap();
            }
            if let Ok(mut c) = CpuCollector::new(root) {
                c.collect(root, &mut snap).unwrap();
            }
            if let Ok(mut c) = GpuCollector::with_nvml(root, Box::new(fake_nvml::Absent)) {
                c.collect(root, &mut snap).unwrap();
            }
            snap
        };
        let (a, b) = (read(&root), read(&copy));
        assert_eq!(a.sensors, b.sensors, "{name}: sensors");
        assert_eq!(
            a.cpu.as_ref().map(|c| (&c.info.model, c.info.logical)),
            b.cpu.as_ref().map(|c| (&c.info.model, c.info.logical)),
            "{name}: processor"
        );
        let cards = |s: &Snapshot| {
            s.gpu.as_ref().map(|g| {
                g.devices
                    .iter()
                    .map(|d| (d.info.name.clone(), d.info.kind, d.temp_c, d.vram_total))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(cards(&a), cards(&b), "{name}: graphics");
        let _ = std::fs::remove_dir_all(&out);
    }
}

/// Every real machine's copy in `fixtures/real/` (see tests/HARDWARE.md)
/// reads without a value that should never be shown.
#[test]
fn real_machines_read_cleanly() {
    use tuxvitals_core::sensors::{plausible, SensorCollector};

    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/real");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten().filter(|e| e.path().is_dir()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        let root = SysRoot::at(entry.path());
        let mut snap = Snapshot::new();
        if let Ok(mut c) = CpuCollector::new(&root) {
            c.collect(&root, &mut snap).unwrap();
            let cpu = snap.cpu.as_ref().unwrap();
            assert_ne!(cpu.info.model, "Unknown processor", "{name}");
        }
        if let Ok(mut c) = SensorCollector::new(&root) {
            c.collect(&root, &mut snap).unwrap();
            for chip in &snap.sensors.as_ref().unwrap().chips {
                for t in &chip.temperatures {
                    assert!(plausible(chip.kind, t.celsius), "{name}: {chip:?}");
                }
            }
        }
        if let Ok(mut c) =
            tuxvitals_core::gpu::GpuCollector::with_nvml(&root, Box::new(fake_nvml::Absent))
        {
            c.collect(&root, &mut snap).unwrap();
        }
        if let Ok(mut c) = tuxvitals_core::disk::DiskCollector::new(&root) {
            let _ = c.collect(&root, &mut snap);
        }
    }
}

#[test]
fn usb_drives_and_emmc_are_told_apart() {
    use tuxvitals_core::disk::{DiskCollector, DiskKind};

    let t = Tree::new("disk-kinds");
    let mut stats = String::new();
    let disk = |name: &str, device: &str| {
        t.write(&format!("{device}/model"), "Drive\n");
        t.link(&format!("sys/block/{name}/device"), device);
        t.write(&format!("sys/block/{name}/size"), "1000\n");
        t.write(&format!("sys/block/{name}/removable"), "0\n");
        t.write(&format!("sys/block/{name}/queue/rotational"), "1\n");
    };
    // An SSD in a USB enclosure: rotational and not removable, says the bridge.
    disk(
        "sda",
        "sys/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1:1.0/host0/target0:0:0/0:0:0:0",
    );
    // A board's eMMC and its boot areas.
    disk(
        "mmcblk0",
        "sys/devices/platform/fe2e0000.mmc/mmc_host/mmc0/mmc0:0001",
    );
    t.write(
        "sys/devices/platform/fe2e0000.mmc/mmc_host/mmc0/mmc0:0001/type",
        "MMC\n",
    );
    t.link(
        "sys/block/mmcblk0boot0/device",
        "sys/devices/platform/fe2e0000.mmc/mmc_host/mmc0/mmc0:0001",
    );
    t.write("sys/block/mmcblk0boot0/size", "8192\n");
    for name in ["sda", "mmcblk0", "mmcblk0boot0"] {
        stats.push_str(&format!(" 8 0 {name} 1 0 2 0 1 0 2 0 0 0 0\n"));
    }
    t.write("proc/diskstats", &stats);
    let root = t.root();
    let mut collector = DiskCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let kinds: Vec<(String, DiskKind)> = snap
        .disk
        .unwrap()
        .disks
        .into_iter()
        .map(|d| (d.name, d.kind))
        .collect();
    assert_eq!(
        kinds,
        [
            (String::from("mmcblk0"), DiskKind::Emmc),
            (String::from("sda"), DiskKind::Usb),
        ]
    );
}

#[test]
fn each_process_reads_and_writes_at_some_speed() {
    use tuxvitals_core::process::{Parts, ProcessCollector, ProcessSource, Watched};

    static WATCHED: Watched = Watched::new(Parts::ALL);
    let t = Tree::new("process-io");
    t.write("proc/stat", "cpu  1 0 1 10 0 0 0 0\n");
    t.write(
        "proc/77/stat",
        "77 (writer) S 1 77 77 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 500 0 0\n",
    );
    t.write("proc/77/statm", "100 50 10 0 0 0 0\n");
    t.write("proc/77/io", "read_bytes: 1000\nwrite_bytes: 0\n");
    let root = t.root();
    let mut collector = ProcessCollector::new(&root, ProcessSource::Direct, &WATCHED).unwrap();
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    t.write("proc/77/io", "read_bytes: 1000\nwrite_bytes: 100000\n");
    collector.collect(&root, &mut snap).unwrap();
    let p = &snap.processes.unwrap().processes[0];
    assert_eq!(p.disk_read, Some(0));
    let w = p.disk_write.unwrap();
    assert!((100_000..=600_000).contains(&w), "{w} B/s");
}

/// A type 17 structure of SMBIOS 2.8 (0x28 bytes): 8 GiB DDR4 SODIMM at
/// 3200 MT/s, with its strings, then the end-of-table structure.
fn dmi_table() -> Vec<u8> {
    let mut f = vec![0u8; 0x28];
    f[0] = 17;
    f[1] = 0x28;
    f[0x0C..0x0E].copy_from_slice(&8192u16.to_le_bytes());
    f[0x0E] = 0x0D;
    f[0x10] = 1;
    f[0x12] = 0x1A;
    f[0x15..0x17].copy_from_slice(&3200u16.to_le_bytes());
    f[0x17] = 2;
    f[0x18] = 3;
    f[0x20..0x22].copy_from_slice(&3200u16.to_le_bytes());
    for s in ["ChannelA-DIMM0", "Micron", "SECRET-SERIAL"] {
        f.extend_from_slice(s.as_bytes());
        f.push(0);
    }
    f.push(0);
    f.extend_from_slice(&[127, 4, 0, 0, 0, 0]);
    f
}

#[test]
fn memory_modules_come_from_udev_or_through_the_service() {
    let t = Tree::new("memory-modules");
    t.write(
        "proc/meminfo",
        "MemTotal: 7900000 kB\nMemAvailable: 4000000 kB\n",
    );
    let root = t.root();

    // Neither udev's database nor a service: nothing.
    let mut snap = Snapshot::new();
    MemoryCollector::default()
        .collect(&root, &mut snap)
        .unwrap();
    assert!(snap.memory.unwrap().hardware.is_none());

    // The tables, which only root reads, through the service (which sees
    // them where this user does not).
    let root_view = Tree::new("memory-modules-root");
    let tables = root_view.0.join("sys/firmware/dmi/tables");
    std::fs::create_dir_all(&tables).unwrap();
    std::fs::write(tables.join("DMI"), dmi_table()).unwrap();
    let mut collector = MemoryCollector::with_service(service(&root_view.root()));
    let mut snap = Snapshot::new();
    collector.collect(&root, &mut snap).unwrap();
    let hw = snap.memory.unwrap().hardware.unwrap();
    assert_eq!(hw.installed(), 8 << 30);
    assert_eq!(hw.kind(), Some("DDR4"));
    assert_eq!(hw.speed(), Some(3200));
    let m = &hw.modules[0];
    assert_eq!(m.locator, "ChannelA-DIMM0");
    assert_eq!(m.form.as_deref(), Some("SODIMM"));
    assert_eq!(m.manufacturer.as_deref(), Some("Micron"));
    assert!(!format!("{hw:?}").contains("SECRET"));

    // udev's database, readable by anyone.
    t.write(
        "run/udev/data/+dmi:id",
        "E:MEMORY_ARRAY_NUM_DEVICES=2\nE:MEMORY_DEVICE_0_PRESENT=1\nE:MEMORY_DEVICE_0_SIZE=4294967296\nE:MEMORY_DEVICE_0_TYPE=DDR4\nE:MEMORY_DEVICE_0_LOCATOR=DIMM 0\n",
    );
    let mut snap = Snapshot::new();
    MemoryCollector::default()
        .collect(&root, &mut snap)
        .unwrap();
    let hw = snap.memory.unwrap().hardware.unwrap();
    assert_eq!(hw.installed(), 4 << 30);
    assert_eq!(hw.slots, Some(2));
}

#[test]
fn a_containers_traffic_is_found_by_its_namespace() {
    use tuxvitals_core::process::net;
    let t = Tree::new("netns");
    let link = |pid: u32, ns: u64| {
        let dir = t.0.join(format!("proc/{pid}/ns"));
        std::fs::create_dir_all(&dir).unwrap();
        std::os::unix::fs::symlink(format!("net:[{ns}]"), dir.join("net")).unwrap();
    };
    link(1, 100);
    link(20, 100);
    link(51, 200);
    link(50, 200);
    t.write(
        "proc/50/net/dev",
        "h1\nh2\n    lo: 9 1 0 0 0 0 0 0 9 1 0 0 0 0 0 0\n  eth0: 4000 1 0 0 0 0 0 0 1000 1 0 0 0 0 0 0\n",
    );
    let root = t.root();
    let found = net::namespaces(&root);
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].id, found[0].pid), (200, 50));
    assert_eq!(found[0].bytes.received, 4000);
    // The same through the service.
    assert_eq!(service(&root).namespaces().unwrap(), found);
}

#[test]
fn an_arm_board_reports_processor_power_through_hwmon() {
    let t = Tree::new("arm-power");
    t.write(
        "proc/stat",
        "cpu  1 0 1 10 0 0 0 0 0 0\ncpu0 1 0 1 10 0 0 0 0 0 0\n",
    );
    t.write("proc/cpuinfo", "processor\t: 0\nCPU part\t: 0xd0b\n");
    let h = "sys/class/hwmon/hwmon0";
    t.write(&format!("{h}/name"), "scmi_sensors\n");
    t.write(&format!("{h}/power1_label"), "big cluster\n");
    t.write(&format!("{h}/power1_input"), "1500000\n");
    t.write(&format!("{h}/power2_label"), "little cluster\n");
    t.write(&format!("{h}/power2_input"), "500000\n");
    t.write(&format!("{h}/power3_label"), "GPU\n");
    t.write(&format!("{h}/power3_input"), "900000\n");
    let root = t.root();
    let mut cpu = CpuCollector::new(&root)
        .unwrap()
        .with_rapl(tuxvitals_core::helper::rapl::Reader::with_service(None));
    let mut snap = Snapshot::new();
    cpu.collect(&root, &mut snap).unwrap();
    let cpu = snap.cpu.unwrap();
    assert_eq!(cpu.power_w, Some(2.0));
    assert!(cpu.power_counters);
}

#[test]
fn thermal_zones_that_repeat_coretemp_are_left_out() {
    use tuxvitals_core::sensors::SensorCollector;
    let t = Tree::new("intel-zones");
    let h = "sys/class/hwmon/hwmon1";
    t.write(&format!("{h}/name"), "coretemp\n");
    t.write(&format!("{h}/temp1_label"), "Package id 0\n");
    t.write(&format!("{h}/temp1_input"), "48000\n");
    for (n, kind, milli) in [
        (0, "INT3400 Thermal", "20000"),
        (1, "SEN1", "42000"),
        (2, "TCPU", "48000"),
        (3, "x86_pkg_temp", "48000"),
        (4, "TCPU_PCI", "48000"),
    ] {
        t.write(
            &format!("sys/class/thermal/thermal_zone{n}/type"),
            &format!("{kind}\n"),
        );
        t.write(
            &format!("sys/class/thermal/thermal_zone{n}/temp"),
            &format!("{milli}\n"),
        );
    }
    let root = t.root();
    let mut snap = Snapshot::new();
    SensorCollector::new(&root)
        .unwrap()
        .collect(&root, &mut snap)
        .unwrap();
    let drivers: Vec<String> = snap
        .sensors
        .unwrap()
        .chips
        .iter()
        .map(|c| c.driver.clone())
        .collect();
    // The package sensor once (coretemp), and the board's own sensor.
    assert_eq!(drivers, ["coretemp", "SEN1"]);
}

#[test]
fn every_kind_of_sensor_is_read() {
    use tuxvitals_core::sensors::{ChipKind, MeasureKind, SensorCollector};
    let t = Tree::new("all-sensors");
    // A motherboard chip: voltages (one unwired, at 0 V), a fan and its
    // control, an empty header's control, a current, power, humidity.
    let h = "sys/class/hwmon/hwmon0";
    t.write(&format!("{h}/name"), "nct6798\n");
    t.write(&format!("{h}/in0_input"), "1104\n");
    t.write(&format!("{h}/in0_label"), "Vcore\n");
    t.write(&format!("{h}/in1_input"), "0\n");
    t.write(&format!("{h}/in2_input"), "12096\n");
    t.write(&format!("{h}/fan2_input"), "1250\n");
    t.write(&format!("{h}/fan2_label"), "CPU_FAN\n");
    t.write(&format!("{h}/pwm2"), "128\n");
    t.write(&format!("{h}/pwm2_enable"), "5\n");
    t.write(&format!("{h}/fan3_input"), "0\n");
    t.write(&format!("{h}/pwm3"), "255\n");
    t.write(&format!("{h}/curr1_input"), "2500\n");
    t.write(&format!("{h}/power1_average"), "45500000\n");
    t.write(&format!("{h}/humidity1_input"), "41500\n");
    // A USB-C port's power delivery.
    let u = "sys/class/hwmon/hwmon1";
    t.write(&format!("{u}/name"), "ucsi_source_psy_USBC000:001\n");
    t.write(&format!("{u}/in0_input"), "20000\n");
    t.write(&format!("{u}/curr1_input"), "3250\n");
    // A laptop's light sensor, its ACPI fan, its battery's temperature.
    let als = "sys/bus/iio/devices/iio:device0";
    t.write(&format!("{als}/name"), "als\n");
    t.write(&format!("{als}/in_illuminance_raw"), "1200\n");
    t.write(&format!("{als}/in_illuminance_scale"), "0.1\n");
    let fan = "sys/class/thermal/cooling_device3";
    t.write(&format!("{fan}/type"), "Fan\n");
    t.write(&format!("{fan}/max_state"), "4\n");
    t.write(&format!("{fan}/cur_state"), "2\n");
    let bat = "sys/class/power_supply/BAT0";
    t.write(&format!("{bat}/type"), "Battery\n");
    t.write(&format!("{bat}/temp"), "312\n");

    let root = t.root();
    let mut snap = Snapshot::new();
    SensorCollector::new(&root)
        .unwrap()
        .collect(&root, &mut snap)
        .unwrap();
    let chips = snap.sensors.unwrap().chips;
    let chip = |d: &str| {
        chips
            .iter()
            .find(|c| c.driver == d)
            .unwrap_or_else(|| panic!("{d}: {chips:?}"))
    };
    let value = |d: &str, kind: MeasureKind, index: u32| {
        chip(d)
            .measures
            .iter()
            .find(|m| m.kind == kind && m.index == index)
            .map(|m| (m.value * 1000.0).round() / 1000.0)
    };

    let board = chip("nct6798");
    assert_eq!(value("nct6798", MeasureKind::Voltage, 0), Some(1.104));
    assert_eq!(value("nct6798", MeasureKind::Voltage, 1), None, "unwired");
    assert_eq!(value("nct6798", MeasureKind::Voltage, 2), Some(12.096));
    assert_eq!(value("nct6798", MeasureKind::Current, 1), Some(2.5));
    assert_eq!(value("nct6798", MeasureKind::Power, 1), Some(45.5));
    assert_eq!(value("nct6798", MeasureKind::Humidity, 1), Some(41.5));
    // The fan's control, under the fan's label; not the empty header's.
    let control: Vec<_> = board
        .measures
        .iter()
        .filter(|m| m.kind == MeasureKind::FanControl)
        .collect();
    assert_eq!(control.len(), 1);
    assert_eq!(control[0].label.as_deref(), Some("CPU_FAN"));
    assert!((control[0].value - 50.2).abs() < 0.1);

    assert_eq!(chip("ucsi_source_psy_USBC000:001").kind, ChipKind::Battery);
    assert_eq!(
        value("ucsi_source_psy_USBC000:001", MeasureKind::Voltage, 0),
        Some(20.0)
    );
    assert_eq!(
        value("ucsi_source_psy_USBC000:001", MeasureKind::Current, 1),
        Some(3.25)
    );

    assert_eq!(chip("als").kind, ChipKind::Ambient);
    assert_eq!(value("als", MeasureKind::Light, 1), Some(120.0));
    assert_eq!(chip("acpi_fan").kind, ChipKind::Cooling);
    assert_eq!(value("acpi_fan", MeasureKind::FanControl, 1), Some(50.0));
    assert_eq!(chip("BAT0").temperatures[0].celsius, 31.2);

    // Unplugged, the port reads 0 V and 0 A: shown as nothing at all.
    t.write(&format!("{u}/in0_input"), "0\n");
    t.write(&format!("{u}/curr1_input"), "0\n");
    let mut sensors = SensorCollector::new(&root).unwrap();
    let mut snap = Snapshot::new();
    sensors.collect(&root, &mut snap).unwrap();
    assert!(!snap
        .sensors
        .unwrap()
        .chips
        .iter()
        .any(|c| c.driver.starts_with("ucsi")));
}

/// `exec` keeps the pid and the start time, and a desktop moves an app into
/// its own unit after it started: both are followed.
#[test]
fn a_process_that_becomes_another_program_is_renamed() {
    use tuxvitals_core::process::{Parts, ProcessCollector, ProcessSource, Watched};
    static WATCHED: Watched = Watched::new(Parts::ALL);

    let t = Tree::new("process-exec");
    let basic = fixture("basic");
    t.write("proc/stat", &basic.read_proc("stat").unwrap());
    let become_program = |name: &str, unit: &str| {
        t.write(
            "proc/4242/stat",
            &format!("4242 ({name}) S 1 4242 4242 0 -1 0 0 0 0 0 10 5 0 0 20 0 3 0 777 0 0\n"),
        );
        t.write("proc/4242/statm", "500 300 100 1 0 9 0\n");
        t.write("proc/4242/cmdline", &format!("/usr/bin/{name}\0"));
        t.write(
            "proc/4242/cgroup",
            &format!("0::/user.slice/user@1000.service/app.slice/{unit}\n"),
        );
    };
    let root = t.root();
    become_program("launcher", "session-2.scope");
    let mut collector = ProcessCollector::new(&root, ProcessSource::Direct, &WATCHED).unwrap();
    let mut seen = || {
        let mut snap = Snapshot::new();
        collector.collect(&root, &mut snap).unwrap();
        let sample = snap.processes.unwrap();
        let p = &sample.processes[0];
        (p.name.to_string(), p.group.as_deref().map(str::to_owned))
    };
    assert_eq!(seen(), ("launcher".into(), Some("launcher".into())));
    become_program("browser", "session-2.scope");
    assert_eq!(seen(), ("browser".into(), Some("browser".into())));
    become_program("browser", "app-gnome-org.example.Browser-7.scope");
    assert_eq!(
        seen(),
        ("browser".into(), Some("org.example.Browser".into()))
    );
}

/// A process with one GPU descriptor and one socket, on a tree with nothing
/// else.
fn busy_tree(name: &str, cpu_ticks: u32) -> Tree {
    let t = Tree::new(name);
    t.write("proc/stat", "cpu  1 0 1 10 0 0 0 0\n");
    t.write("proc/77/stat", &stat_line(cpu_ticks));
    t.write("proc/77/statm", "100 50 10 0 0 0 0\n");
    t.write("proc/77/io", "read_bytes: 1000\nwrite_bytes: 0\n");
    t.write(
        "proc/77/fdinfo/3",
        "drm-driver:\tamdgpu\ndrm-client-id:\t9\ndrm-resident-vram:\t2048 KiB\n",
    );
    std::fs::create_dir_all(t.0.join("proc/77/fd")).unwrap();
    t
}

fn stat_line(cpu_ticks: u32) -> String {
    format!("77 (game) S 1 77 77 0 -1 0 0 0 0 0 {cpu_ticks} 0 0 0 20 0 1 0 500 4096 0\n")
}

#[test]
fn only_what_is_shown_is_read() {
    use tuxvitals_core::process::{
        GpuAccess, Parts, ProcessCollector, ProcessInfo, ProcessSource, Watched,
    };

    static WATCHED: Watched = Watched::new(Parts::LIST);
    let t = busy_tree("process-parts", 10);
    t.link("proc/77/fd/3", "/dev/dri/renderD128");
    let root = t.root();
    let mut collector = ProcessCollector::new(&root, ProcessSource::Direct, &WATCHED).unwrap();
    let mut read = |parts: Parts| -> ProcessInfo {
        WATCHED.set(parts);
        let mut snap = Snapshot::new();
        // Speeds need two readings.
        for _ in 0..2 {
            std::thread::sleep(Duration::from_millis(5));
            collector.collect(&root, &mut snap).unwrap();
        }
        let sample = snap.processes.unwrap();
        // Whose use is known does not depend on whether it is read.
        assert_ne!(sample.gpu_access, GpuAccess::Paused);
        sample.processes[0].clone()
    };
    let list = read(Parts::LIST);
    assert_eq!(
        (list.gpu, list.disk_read, list.download),
        (None, None, None)
    );
    assert!(list.memory > 0);
    let disk = read(Parts::DISK);
    assert_eq!((disk.gpu, disk.disk_read), (None, Some(0)));
    let gpu = read(Parts::GPU);
    assert_eq!((gpu.gpu, gpu.disk_read), (Some(0.0), None));
    assert_eq!(gpu.gpu_cards[0].memory, Some(2 << 20));
}

#[test]
fn a_gpu_opened_later_is_found_once_the_process_ran() {
    use tuxvitals_core::process::{gpu, Parts, ProcessCollector, ProcessSource, Watched};

    static WATCHED: Watched = Watched::new(Parts::GPU);
    let t = busy_tree("process-gpu-later", 10);
    let root = t.root();
    let mut collector = ProcessCollector::new(&root, ProcessSource::Direct, &WATCHED).unwrap();
    let mut cards = || {
        let mut snap = Snapshot::new();
        for _ in 0..=gpu::FIND_EVERY {
            collector.collect(&root, &mut snap).unwrap();
        }
        snap.processes.unwrap().processes[0].gpu_cards.len()
    };
    assert_eq!(cards(), 0);
    t.link("proc/77/fd/3", "/dev/dri/renderD128");
    t.write("proc/77/stat", &stat_line(25));
    assert_eq!(cards(), 1);
    // It sleeps: what it has open stays known.
    assert_eq!(cards(), 1);
    std::fs::remove_file(t.0.join("proc/77/fd/3")).unwrap();
    t.write("proc/77/stat", &stat_line(30));
    assert_eq!(cards(), 0);
}

#[test]
fn a_kernel_thread_needs_no_file_but_its_stat() {
    use tuxvitals_core::process::{Parts, ProcessCollector, ProcessSource, Watched};

    static WATCHED: Watched = Watched::new(Parts::ALL);
    let t = Tree::new("process-kernel");
    t.write("proc/stat", "cpu  1 0 1 10 0 0 0 0\n");
    t.write(
        "proc/2/stat",
        "2 (kthreadd) S 0 0 0 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 3 0 0\n",
    );
    let root = t.root();
    let collector = ProcessCollector::new(&root, ProcessSource::Direct, &WATCHED);
    let mut snap = Snapshot::new();
    collector.unwrap().collect(&root, &mut snap).unwrap();
    let list = snap.processes.unwrap().processes;
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].uid, list[0].memory), (Some(0), 0));
    assert!(list[0].kernel_thread);
}

#[test]
fn the_service_finds_the_owners_asked_for() {
    let t = Tree::new("service-owners");
    for (pid, inode) in [(10, 501), (20, 502), (30, 503)] {
        let fd = t.0.join(format!("proc/{pid}/fd"));
        std::fs::create_dir_all(&fd).unwrap();
        std::os::unix::fs::symlink(format!("socket:[{inode}]"), fd.join("3")).unwrap();
    }
    let root = t.root();
    let mut helper = service(&root);
    // The newest processes first, and no further than needed.
    let owners = helper.socket_owners(&[502]).unwrap().sockets;
    assert_eq!(owners.get(&502), Some(&20));
    assert!(!owners.contains_key(&501));
    // One nobody has: looked for everywhere.
    assert_eq!(helper.socket_owners(&[999]).unwrap().sockets.len(), 3);
    assert_eq!(helper.socket_owners(&[]).unwrap().sockets.len(), 3);
}
