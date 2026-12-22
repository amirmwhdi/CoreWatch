//! `corewatch --check-readings`: every value Corewatch shows, next to what
//! the system's own tools report for it (`lscpu`, `free`, `df`, `lsblk`,
//! `sensors`, `ip`, `iw`, `upower`, `nvidia-smi`, `vmstat`, `ps`), so a
//! wrong or missing value on a real machine shows up as such.
//!
//! Values that move (load, clocks, power, temperatures) are read a moment
//! apart by the two sides, so they are compared within a margin. Where no
//! tool reports a value, the kernel's own file for it is named instead.

mod battery;
mod cpu;
mod disks;
mod gpus;
mod memory;
mod network;
mod processes;
mod report;
mod sensors;
mod tools;

pub use report::{render, Check, Verdict};

use crate::battery::BatteryCollector;
use crate::cpu::CpuCollector;
use crate::disk::DiskCollector;
use crate::gpu::GpuCollector;
use crate::memory::MemoryCollector;
use crate::network::NetworkCollector;
use crate::process::{ProcessCollector, ProcessSource};
use crate::sensors::SensorCollector;
use crate::{Collector, Snapshot, SysRoot};
use cpu::{cpuinfo_clock, rapl_energy, Rapl};
use report::Report;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use tools::run;

/// Read every resource like the app does, then the system's tools, and
/// compare. `samples` readings a second apart come first, so speeds and
/// power have two readings to work from.
pub fn check(root: &SysRoot) -> Vec<Check> {
    static ACTIVE: AtomicBool = AtomicBool::new(true);
    let mut collectors: Vec<Box<dyn Collector>> = Vec::new();
    if let Ok(c) = CpuCollector::new(root) {
        collectors.push(Box::new(c));
    }
    collectors.push(Box::new(MemoryCollector::default()));
    if let Ok(c) = DiskCollector::new(root) {
        collectors.push(Box::new(c));
    }
    if let Ok(c) = GpuCollector::new(root) {
        collectors.push(Box::new(c));
    }
    if let Ok(c) = BatteryCollector::new(root) {
        collectors.push(Box::new(c));
    }
    if let Ok(c) = NetworkCollector::new(root) {
        collectors.push(Box::new(c));
    }
    if let Ok(c) = SensorCollector::new(root) {
        collectors.push(Box::new(c));
    }
    if let Ok(c) = ProcessCollector::new(root, ProcessSource::detect(root), &ACTIVE) {
        collectors.push(Box::new(c));
    }

    // vmstat measures the same last second as the last reading below.
    let vmstat = std::thread::spawn(|| run("vmstat", &["1", "4"]));
    let started = Instant::now();
    let mut snap = Snapshot::new();
    // As root, the RAPL counters around the last two readings: the same
    // second Corewatch measures its power over.
    let mut energy_before = None;
    let mut rapl = None;
    let mut clocks = (None, None);
    for tick in 0..4 {
        let next = started + Duration::from_secs(tick);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        if tick == 2 && is_root() {
            energy_before = Some((rapl_energy(), Instant::now()));
        }
        // The cores' clocks jump between 400 and 4000 MHz many times a
        // second on an idle machine, and the tools this check runs keep
        // them up: /proc/cpuinfo is read right around the last reading.
        if tick == 3 {
            clocks.0 = cpuinfo_clock();
        }
        snap = Snapshot::new();
        for c in &mut collectors {
            let _ = c.collect(root, &mut snap);
        }
        if tick == 3 {
            clocks.1 = cpuinfo_clock();
            rapl = energy_before
                .take()
                .map(|(before, then): (_, Instant)| Rapl {
                    before,
                    after: rapl_energy(),
                    secs: then.elapsed().as_secs_f64(),
                });
        }
    }

    let mut r = Report::default();
    // What moves fastest first (the Wi-Fi signal), right after the reading.
    network::compare(&mut r, &snap);
    let vmstat = vmstat
        .join()
        .unwrap_or_else(|_| Err("vmstat failed".into()));
    cpu::compare(&mut r, &snap, vmstat, rapl.as_ref(), clocks);
    memory::compare(&mut r, &snap);
    disks::compare(&mut r, &snap);
    battery::compare(&mut r, &snap);
    gpus::compare(&mut r, &snap, rapl.as_ref());
    sensors::compare(&mut r, &snap);
    processes::compare(&mut r, &snap);
    for why in std::mem::take(&mut r.missing) {
        r.checks.push(Check {
            section: "Tools",
            item: String::from("(missing)"),
            shown: String::new(),
            reference: String::new(),
            source: why.clone(),
            verdict: Verdict::NoReference(why),
        });
    }
    r.checks
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

fn is_root() -> bool {
    crate::process::current_uid() == 0
}

const NEEDS_ROOT: &str = "needs root: run with sudo";
