//! `corewatch --check-readings`: every value Corewatch shows, next to what
//! the system's own tools report for it (`lscpu`, `free`, `df`, `lsblk`,
//! `sensors`, `ip`, `iw`, `upower`, `nvidia-smi`, `vmstat`, `ps`), so a
//! wrong or missing value on a real machine shows up as such.
//!
//! Values that move (load, clocks, power, temperatures) are read a moment
//! apart by the two sides, so they are compared within a margin. Where no
//! tool reports a value, the kernel's own file for it is named instead.

mod tools;

use crate::battery::{BatteryCollector, BatteryState};
use crate::cpu::CpuCollector;
use crate::disk::DiskCollector;
use crate::gpu::{GpuCollector, GpuVendor};
use crate::memory::MemoryCollector;
use crate::network::NetworkCollector;
use crate::process::{ProcessCollector, ProcessSource};
use crate::sensors::{MeasureKind, SensorCollector};
use crate::{Collector, Snapshot, SysRoot};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use tools::{fields, number, run};

/// How one value compares.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Within the margin.
    Match,
    /// A value that moves, just outside the margin: read again to be sure.
    Close,
    /// Wrong.
    Differs,
    /// The system's tool reports it but Corewatch shows nothing.
    NotShown,
    /// Nothing to compare with (why).
    NoReference(String),
}

/// One value, as Corewatch shows it and as the system reports it.
#[derive(Debug, Clone)]
pub struct Check {
    pub section: &'static str,
    pub item: String,
    pub shown: String,
    pub reference: String,
    pub source: String,
    pub verdict: Verdict,
}

/// How far apart two readings may be.
#[derive(Clone, Copy)]
struct Margin {
    abs: f64,
    rel: f64,
    /// Read a moment apart: a little more is only "close".
    moving: bool,
}

const EXACT: Margin = Margin {
    abs: 0.0,
    rel: 0.0,
    moving: false,
};

fn margin(abs: f64, rel: f64) -> Margin {
    Margin {
        abs,
        rel,
        moving: false,
    }
}

fn moving(abs: f64, rel: f64) -> Margin {
    Margin {
        abs,
        rel,
        moving: true,
    }
}

const MIB: f64 = 1024.0 * 1024.0;

#[derive(Default)]
struct Report {
    checks: Vec<Check>,
    /// Tools that are missing or failed, said once each.
    missing: Vec<String>,
}

impl Report {
    #[allow(clippy::too_many_arguments)]
    fn number(
        &mut self,
        section: &'static str,
        item: impl Into<String>,
        unit: &str,
        shown: Option<f64>,
        reference: Result<Option<f64>, String>,
        source: &str,
        m: Margin,
    ) {
        let (shown_text, reference_text, verdict) = match (shown, reference) {
            (_, Err(why)) => (
                fmt(shown, unit),
                String::from("—"),
                Verdict::NoReference(why),
            ),
            (None, Ok(None)) => return,
            (Some(s), Ok(None)) => (
                fmt(Some(s), unit),
                String::from("—"),
                Verdict::NoReference(format!("{source} does not report it")),
            ),
            (None, Ok(Some(r))) => (
                String::from("(not shown)"),
                fmt(Some(r), unit),
                Verdict::NotShown,
            ),
            (Some(s), Ok(Some(r))) => {
                let allowed = m.abs.max(m.rel * r.abs());
                let diff = (s - r).abs();
                let verdict = if diff <= allowed + 1e-9 {
                    Verdict::Match
                } else if m.moving && diff <= 2.0 * allowed + 1e-9 {
                    Verdict::Close
                } else {
                    Verdict::Differs
                };
                (fmt(Some(s), unit), fmt(Some(r), unit), verdict)
            }
        };
        self.checks.push(Check {
            section,
            item: item.into(),
            shown: shown_text,
            reference: reference_text,
            source: source.to_owned(),
            verdict,
        });
    }

    /// Text that should name the same thing: equal once spaces, case and
    /// `(R)`/`(TM)` marks are set aside, or one holding the other.
    fn text(
        &mut self,
        section: &'static str,
        item: impl Into<String>,
        shown: Option<&str>,
        reference: Result<Option<String>, String>,
        source: &str,
    ) {
        let norm = |s: &str| {
            s.to_lowercase()
                .replace("(r)", "")
                .replace("(tm)", "")
                .replace(['®', '™'], "")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let shown_text = shown.unwrap_or("(not shown)").to_owned();
        let (reference_text, verdict) = match reference {
            Err(why) => (String::from("—"), Verdict::NoReference(why)),
            Ok(None) => (
                String::from("—"),
                Verdict::NoReference(format!("{source} does not report it")),
            ),
            Ok(Some(r)) => {
                let verdict = match shown {
                    None => Verdict::NotShown,
                    Some(s) => {
                        let (a, b) = (norm(s), norm(&r));
                        if a == b
                            || (!a.is_empty()
                                && !b.is_empty()
                                && (a.contains(&b) || b.contains(&a)))
                        {
                            Verdict::Match
                        } else {
                            Verdict::Differs
                        }
                    }
                };
                (r, verdict)
            }
        };
        self.checks.push(Check {
            section,
            item: item.into(),
            shown: shown_text,
            reference: reference_text,
            source: source.to_owned(),
            verdict,
        });
    }

    /// A tool's output, or the reason it is not there (said once).
    fn tool(&mut self, program: &str, args: &[&str]) -> Result<String, String> {
        run(program, args).inspect_err(|why| {
            if !self.missing.contains(why) {
                self.missing.push(why.clone());
            }
        })
    }
}

fn fmt(v: Option<f64>, unit: &str) -> String {
    let Some(v) = v else {
        return String::from("(not shown)");
    };
    match unit {
        "B" => {
            let (value, unit) = if v.abs() >= 1024.0 * MIB {
                (v / (1024.0 * MIB), "GiB")
            } else {
                (v / MIB, "MiB")
            };
            format!("{value:.2} {unit}")
        }
        "" => format!("{v:.0}"),
        _ if v.abs() < 10.0 && v.fract() != 0.0 => format!("{v:.2} {unit}"),
        _ if v.fract() != 0.0 => format!("{v:.1} {unit}"),
        _ => format!("{v:.0} {unit}"),
    }
}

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
    network(&mut r, &snap);
    let vmstat = vmstat
        .join()
        .unwrap_or_else(|_| Err("vmstat failed".into()));
    cpu(&mut r, &snap, vmstat, rapl.as_ref(), clocks);
    memory(&mut r, &snap);
    disks(&mut r, &snap);
    battery(&mut r, &snap);
    gpus(&mut r, &snap, rapl.as_ref());
    sensors(&mut r, &snap);
    processes(&mut r, &snap);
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

fn cpu(
    r: &mut Report,
    snap: &Snapshot,
    vmstat: Result<String, String>,
    rapl: Option<&Rapl>,
    cpuinfo: (Option<f64>, Option<f64>),
) {
    let Some(cpu) = &snap.cpu else { return };
    const S: &str = "Processor";
    let lscpu = r.tool("lscpu", &[]).map(|t| fields(&t));
    let field = |k: &str| {
        lscpu
            .as_ref()
            .map(|f| f.get(k).cloned())
            .map_err(Clone::clone)
    };
    r.text(
        S,
        "Model",
        Some(&cpu.info.model),
        field("Model name"),
        "lscpu",
    );
    let nproc = r.tool("nproc", &["--all"]).map(|t| number(&t));
    r.number(
        S,
        "Logical processors",
        "",
        Some(cpu.info.logical as f64),
        nproc,
        "nproc --all",
        EXACT,
    );
    let physical = r.tool("lscpu", &["-p=CORE,SOCKET"]).map(|t| {
        let set: std::collections::HashSet<&str> =
            t.lines().filter(|l| !l.starts_with('#')).collect();
        Some(set.len() as f64)
    });
    r.number(
        S,
        "Physical cores",
        "",
        cpu.info.physical.map(|p| p as f64),
        physical,
        "lscpu -p=CORE,SOCKET",
        EXACT,
    );
    r.number(
        S,
        "Highest clock",
        "MHz",
        cpu.info.max_mhz.map(f64::from),
        field("CPU max MHz").map(|v| v.and_then(|v| number(&v))),
        "lscpu",
        margin(1.0, 0.01),
    );
    let vm = vmstat.map(|t| tools::parse_vmstat(&t));
    if let Err(why) = &vm {
        r.missing.push(why.clone());
    }
    r.number(
        S,
        "Usage",
        "%",
        Some(f64::from(cpu.usage) * 100.0),
        vm.clone().map(|v| v.map(|(busy, _)| busy)),
        "vmstat 1",
        moving(8.0, 0.0),
    );
    if cpu.steal > 0.0 || cpu.info.virtual_machine {
        r.number(
            S,
            "Steal",
            "%",
            Some(f64::from(cpu.steal) * 100.0),
            vm.map(|v| v.map(|(_, st)| st)),
            "vmstat 1",
            moving(5.0, 0.0),
        );
    }
    // The cores' clocks on average: /proc/cpuinfo measures them its own way.
    let clocks: Vec<f64> = cpu
        .cores
        .iter()
        .filter_map(|c| c.freq_mhz)
        .map(f64::from)
        .collect();
    let shown = (!clocks.is_empty()).then(|| clocks.iter().sum::<f64>() / clocks.len() as f64);
    // Within what /proc/cpuinfo said just before and just after.
    let (reference, spread) = match cpuinfo {
        (Some(a), Some(b)) => (Some((a + b) / 2.0), (a - b).abs() / 2.0),
        (a, b) => (a.or(b), 0.0),
    };
    r.number(
        S,
        "Clock, all cores on average",
        "MHz",
        shown,
        Ok(reference),
        "/proc/cpuinfo, the same moment",
        moving(150.0_f64.max(spread), 0.25),
    );
    let reference = match rapl {
        Some(rapl) => Ok(rapl.watts(|name| name.starts_with("package-"))),
        None => Err(NEEDS_ROOT.into()),
    };
    if cpu.power_w.is_some() || cpu.power_counters {
        r.number(
            S,
            "Power",
            "W",
            cpu.power_w.map(f64::from),
            reference,
            "RAPL, the same second",
            moving(1.5, 0.2),
        );
    }
}

/// All cores' clock on average, as /proc/cpuinfo measures it.
fn cpuinfo_clock() -> Option<f64> {
    let text = read("/proc/cpuinfo")?;
    let mhz: Vec<f64> = text
        .lines()
        .filter(|l| l.starts_with("cpu MHz"))
        .filter_map(|l| number(l.split_once(':')?.1))
        .collect();
    (!mhz.is_empty()).then(|| mhz.iter().sum::<f64>() / mhz.len() as f64)
}

/// Each RAPL zone's name and energy counter (root only). Only the
/// `intel-rapl:*` zones: on recent Intel laptops `intel-rapl-mmio:0`
/// repeats the package's counter, which would count it twice.
fn rapl_energy() -> Vec<(String, u64)> {
    let Ok(dir) = std::fs::read_dir("/sys/class/powercap") else {
        return Vec::new();
    };
    dir.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("intel-rapl:"))
        .filter_map(|e| {
            let p = e.path();
            Some((
                read(p.join("name"))?,
                read(p.join("energy_uj"))?.parse().ok()?,
            ))
        })
        .collect()
}

/// The RAPL counters over the second of Corewatch's last reading.
struct Rapl {
    before: Vec<(String, u64)>,
    after: Vec<(String, u64)>,
    secs: f64,
}

impl Rapl {
    /// Power of the zones whose name `wanted` picks.
    fn watts(&self, wanted: impl Fn(&str) -> bool) -> Option<f64> {
        let sum = |v: &[(String, u64)]| -> u64 {
            v.iter().filter(|(n, _)| wanted(n)).map(|(_, e)| e).sum()
        };
        let any = self.before.iter().any(|(n, _)| wanted(n));
        let (before, after) = (sum(&self.before), sum(&self.after));
        (any && after >= before && self.secs > 0.0)
            .then(|| (after - before) as f64 / 1e6 / self.secs)
    }
}

fn memory(r: &mut Report, snap: &Snapshot) {
    let Some(m) = &snap.memory else { return };
    const S: &str = "Memory";
    let free = r.tool("free", &["-b"]).map(|t| tools::parse_free(&t));
    let get = |f: fn(&tools::Free) -> u64| {
        free.as_ref()
            .map(|v| v.as_ref().map(|v| f(v) as f64))
            .map_err(Clone::clone)
    };
    r.number(
        S,
        "Total",
        "B",
        Some(m.total as f64),
        get(|f| f.total),
        "free -b",
        margin(MIB, 0.0),
    );
    r.number(
        S,
        "Available",
        "B",
        Some(m.available as f64),
        get(|f| f.available),
        "free -b",
        moving(64.0 * MIB, 0.02),
    );
    r.number(
        S,
        "Used (total − available)",
        "B",
        Some(m.used as f64),
        get(|f| f.total.saturating_sub(f.available)),
        "free -b",
        moving(64.0 * MIB, 0.02),
    );
    r.number(
        S,
        "Swap total",
        "B",
        Some(m.swap_total as f64),
        get(|f| f.swap_total),
        "free -b",
        margin(MIB, 0.0),
    );
    r.number(
        S,
        "Swap used",
        "B",
        Some(m.swap_used as f64),
        get(|f| f.swap_used),
        "free -b",
        moving(16.0 * MIB, 0.02),
    );
    if let Some(hw) = &m.hardware {
        let dmi = if is_root() {
            r.tool("dmidecode", &["-t", "17"])
                .map(|t| dmidecode_installed(&t))
                .and_then(|v| {
                    v.map(Some)
                        .ok_or_else(|| String::from("dmidecode -t 17 lists no module sizes"))
                })
        } else {
            Err(NEEDS_ROOT.into())
        };
        r.number(
            S,
            "Installed",
            "B",
            Some(hw.installed() as f64),
            dmi,
            "dmidecode -t 17",
            EXACT,
        );
    }
}

fn disks(r: &mut Report, snap: &Snapshot) {
    let Some(d) = &snap.disk else { return };
    const S: &str = "Disks";
    let lsblk = r.tool("lsblk", &["-b", "-d", "-n", "-o", "NAME,SIZE,MODEL"]);
    let sensors = r.tool("sensors", &["-u"]).map(|t| tools::parse_sensors(&t));
    for disk in &d.disks {
        let row = lsblk.as_ref().map(|t| {
            t.lines()
                .map(|l| l.split_whitespace().collect::<Vec<_>>())
                .find(|f| f.first() == Some(&disk.name.as_str()))
                .map(|f| f.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
        });
        r.number(
            S,
            format!("{} size", disk.name),
            "B",
            Some(disk.size as f64),
            row.clone()
                .map(|f| f.and_then(|f| f.get(1)?.parse().ok()))
                .map_err(Clone::clone),
            "lsblk",
            EXACT,
        );
        if !disk.model.is_empty() && disk.model != disk.name {
            r.text(
                S,
                format!("{} model", disk.name),
                Some(&disk.model),
                row.map(|f| f.and_then(|f| (f.len() > 2).then(|| f[2..].join(" "))))
                    .map_err(Clone::clone),
                "lsblk",
            );
        }
        // The drive's temperature: nvme's hwmon chip in `sensors`, which
        // names it by the PCI address; SATA through smartctl (root).
        let reference = if disk.name.starts_with("nvme") {
            nvme_sensors_chip(&disk.name)
                .ok_or_else(|| String::from("no PCI address for it"))
                .and_then(|chip| {
                    sensors.as_ref().map_err(Clone::clone).map(|chips| {
                        chips.iter().find(|(c, _)| *c == chip).and_then(|(_, v)| {
                            v.iter().find(|(_, k, _)| k == "temp1_input").map(|t| t.2)
                        })
                    })
                })
        } else if is_root() {
            r.tool("smartctl", &["-A", &format!("/dev/{}", disk.name)])
                .map(|t| smart_temp(&t))
        } else {
            Err(NEEDS_ROOT.into())
        };
        let source = if disk.name.starts_with("nvme") {
            "sensors"
        } else {
            "smartctl -A"
        };
        r.number(
            S,
            format!("{} temperature", disk.name),
            "°C",
            disk.temp_c.map(f64::from),
            reference,
            source,
            moving(2.0, 0.0),
        );
    }
    let df = r
        .tool("df", &["-B1", "--output=target,size,used,avail"])
        .map(|t| tools::parse_df(&t));
    for fs in &d.filesystems {
        let mount = fs.mount_point.to_string_lossy().into_owned();
        let row = df
            .as_ref()
            .map(|m| m.get(&mount).copied())
            .map_err(Clone::clone);
        r.number(
            S,
            format!("{mount} size"),
            "B",
            Some(fs.space.total as f64),
            row.clone().map(|v| v.map(|v| v.0 as f64)),
            "df",
            margin(MIB, 0.001),
        );
        r.number(
            S,
            format!("{mount} used"),
            "B",
            Some(fs.space.used as f64),
            row.clone().map(|v| v.map(|v| v.1 as f64)),
            "df",
            moving(64.0 * MIB, 0.01),
        );
        r.number(
            S,
            format!("{mount} free"),
            "B",
            Some(fs.space.available as f64),
            row.map(|v| v.map(|v| v.2 as f64)),
            "df",
            moving(64.0 * MIB, 0.01),
        );
    }
}

/// `sensors` names an NVMe drive's chip by its PCI address:
/// `0000:01:00.0` → `nvme-pci-0100` (bus, then device << 3 | function).
fn nvme_sensors_chip(disk: &str) -> Option<String> {
    let pci = std::fs::canonicalize(format!("/sys/block/{disk}/device/device")).ok()?;
    let name = pci.file_name()?.to_str()?;
    sensors_pci_suffix(name).map(|s| format!("nvme-pci-{s}"))
}

/// `0000:01:00.0` → `0100`.
fn sensors_pci_suffix(address: &str) -> Option<String> {
    let mut parts = address.rsplitn(3, ':');
    let dev_fn = parts.next()?;
    let bus = u32::from_str_radix(parts.next()?, 16).ok()?;
    let (dev, func) = dev_fn.split_once('.')?;
    let dev = u32::from_str_radix(dev, 16).ok()?;
    let func = u32::from_str_radix(func, 16).ok()?;
    Some(format!("{bus:02x}{:02x}", dev << 3 | func))
}

/// smartctl's temperature: attribute 194's raw value (ATA) or the
/// "Temperature:" line (NVMe, SCSI).
fn smart_temp(text: &str) -> Option<f64> {
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() >= 10 && (f[0] == "194" || f[0] == "190") {
            return number(f[9]);
        }
        let trimmed = line.trim();
        if let Some(v) = trimmed
            .strip_prefix("Temperature:")
            .or_else(|| trimmed.strip_prefix("Current Drive Temperature:"))
        {
            return number(v);
        }
    }
    None
}

fn network(r: &mut Report, snap: &Snapshot) {
    let Some(n) = &snap.network else { return };
    const S: &str = "Network";
    for iface in &n.interfaces {
        let ip = r.tool("ip", &["-s", "link", "show", "dev", &iface.name]);
        let (mac, rx, tx) = match &ip {
            Ok(t) => tools::parse_ip_link(t),
            Err(_) => (None, None, None),
        };
        let has = |v: Option<u64>| {
            ip.as_ref()
                .map(|_| v.map(|v| v as f64))
                .map_err(Clone::clone)
        };
        if let Some(shown) = &iface.mac {
            r.text(
                S,
                format!("{} hardware address", iface.name),
                Some(shown),
                ip.as_ref().map(|_| mac.clone()).map_err(Clone::clone),
                "ip link",
            );
        }
        // Read a moment later: a little more traffic.
        let slack = |rate: Option<u64>| moving(MIB.max(rate.unwrap_or(0) as f64 * 5.0), 0.0);
        r.number(
            S,
            format!("{} received", iface.name),
            "B",
            Some(iface.rx_total as f64),
            has(rx),
            "ip -s link",
            slack(iface.rx_bps),
        );
        r.number(
            S,
            format!("{} sent", iface.name),
            "B",
            Some(iface.tx_total as f64),
            has(tx),
            "ip -s link",
            slack(iface.tx_bps),
        );
        if let Some(mbps) = iface.link_mbps {
            let ethtool = r
                .tool("ethtool", &[&iface.name])
                .map(|t| fields(&t).get("Speed").and_then(|v| number(v)));
            r.number(
                S,
                format!("{} link speed", iface.name),
                "Mb/s",
                Some(f64::from(mbps)),
                ethtool,
                "ethtool",
                EXACT,
            );
        }
        if let Some(wifi) = &iface.wifi {
            let iw = r
                .tool("iw", &["dev", &iface.name, "link"])
                .map(|t| fields(&t));
            let get = |k: &str| iw.as_ref().map(|f| f.get(k).cloned()).map_err(Clone::clone);
            r.text(
                S,
                format!("{} network", iface.name),
                wifi.ssid.as_deref(),
                get("SSID"),
                "iw link",
            );
            // Corewatch shows the signal averaged over the last frames, as
            // `iw station dump` does under "signal avg"; `iw link`'s is the
            // last frame's alone.
            let avg = r
                .tool("iw", &["dev", &iface.name, "station", "dump"])
                .map(|t| {
                    let f = fields(&t);
                    f.get("signal avg")
                        .or_else(|| f.get("signal"))
                        .and_then(|v| number(v))
                });
            r.number(
                S,
                format!("{} signal (average)", iface.name),
                "dBm",
                wifi.signal_dbm.map(f64::from),
                avg,
                "iw station dump",
                moving(4.0, 0.0),
            );
            r.number(
                S,
                format!("{} frequency", iface.name),
                "MHz",
                wifi.freq_mhz.map(f64::from),
                get("freq").map(|v| v.and_then(|v| number(&v))),
                "iw link",
                margin(1.0, 0.0),
            );
            r.number(
                S,
                format!("{} send rate", iface.name),
                "Mb/s",
                wifi.tx_mbps.map(f64::from),
                get("tx bitrate").map(|v| v.and_then(|v| number(&v))),
                "iw link",
                moving(1.0, 0.3),
            );
        }
    }
}

fn battery(r: &mut Report, snap: &Snapshot) {
    let Some(b) = &snap.battery else { return };
    const S: &str = "Battery";
    if b.batteries.is_empty() && b.ac_online.is_none() {
        return;
    }
    let paths = match r.tool("upower", &["-e"]) {
        Ok(t) => t,
        Err(why) => {
            r.number(S, "Charge", "%", None, Err(why), "upower", EXACT);
            return;
        }
    };
    if let Some(online) = b.ac_online {
        let line = paths.lines().find(|p| p.contains("line_power"));
        let reference = match line {
            Some(p) => r
                .tool("upower", &["-i", p])
                .map(|t| fields(&t).get("online").cloned()),
            None => Ok(None),
        };
        r.text(
            S,
            "On mains power",
            Some(if online { "yes" } else { "no" }),
            reference,
            "upower -i",
        );
    }
    for bat in &b.batteries {
        let path = paths
            .lines()
            .find(|p| p.ends_with(&format!("_{}", bat.name)));
        let info = match path {
            Some(p) => r.tool("upower", &["-i", p]).map(|t| fields(&t)),
            None => Err(format!("upower does not list {}", bat.name)),
        };
        let get = |k: &str| {
            info.as_ref()
                .map(|f| f.get(k).and_then(|v| number(v)))
                .map_err(Clone::clone)
        };
        let n = &bat.name;
        r.number(
            S,
            format!("{n} charge"),
            "%",
            Some(f64::from(bat.capacity) * 100.0),
            get("percentage"),
            "upower -i",
            margin(1.0, 0.0),
        );
        let state = match bat.state {
            BatteryState::Charging => "charging",
            BatteryState::Discharging => "discharging",
            BatteryState::Full => "fully-charged",
            BatteryState::NotCharging => "pending-charge",
            BatteryState::Unknown => "unknown",
        };
        let reference_state = info.as_ref().map(|f| {
            f.get("state").map(|s| {
                // upower says pending-discharge where the kernel says
                // "Not charging" too.
                if s == "pending-discharge" {
                    String::from("pending-charge")
                } else {
                    s.clone()
                }
            })
        });
        r.text(
            S,
            format!("{n} state"),
            Some(state),
            reference_state.map_err(Clone::clone),
            "upower -i",
        );
        r.number(
            S,
            format!("{n} energy"),
            "Wh",
            bat.energy_wh,
            get("energy"),
            "upower -i",
            moving(0.2, 0.01),
        );
        r.number(
            S,
            format!("{n} energy when full"),
            "Wh",
            bat.energy_full_wh,
            get("energy-full"),
            "upower -i",
            margin(0.1, 0.0),
        );
        r.number(
            S,
            format!("{n} design energy"),
            "Wh",
            bat.energy_design_wh,
            get("energy-full-design"),
            "upower -i",
            margin(0.1, 0.0),
        );
        r.number(
            S,
            format!("{n} health"),
            "%",
            bat.health.map(|h| f64::from(h) * 100.0),
            get("capacity"),
            "upower -i",
            margin(1.0, 0.0),
        );
        // Corewatch smooths the rate over its last readings.
        r.number(
            S,
            format!("{n} power"),
            "W",
            bat.power_w,
            get("energy-rate"),
            "upower -i",
            moving(1.5, 0.3),
        );
        r.number(
            S,
            format!("{n} voltage"),
            "V",
            bat.voltage_v,
            get("voltage"),
            "upower -i",
            moving(0.15, 0.0),
        );
        r.number(
            S,
            format!("{n} charge cycles"),
            "",
            bat.cycle_count.map(f64::from),
            get("charge-cycles"),
            "upower -i",
            EXACT,
        );
    }
}

fn gpus(r: &mut Report, snap: &Snapshot, rapl: Option<&Rapl>) {
    let Some(g) = &snap.gpu else { return };
    const S: &str = "Graphics";
    let sensors = r.tool("sensors", &["-u"]).map(|t| tools::parse_sensors(&t));
    for card in &g.devices {
        let info = &card.info;
        let label = format!("{} ({})", info.name, info.id);
        if card.asleep {
            r.checks.push(Check {
                section: S,
                item: label,
                shown: String::from("asleep"),
                reference: String::new(),
                source: String::new(),
                verdict: Verdict::NoReference(String::from(
                    "asleep: use it (open a game or video) and check again",
                )),
            });
            continue;
        }
        let dev = Path::new("/sys/bus/pci/devices").join(&info.id);
        let item = |what: &str| format!("{label} {what}");
        match info.vendor {
            GpuVendor::Nvidia => {
                const Q: [&str; 9] = [
                    "pci.bus_id",
                    "name",
                    "utilization.gpu",
                    "memory.used",
                    "memory.total",
                    "temperature.gpu",
                    "power.draw",
                    "clocks.gr",
                    "fan.speed",
                ];
                let query = format!("--query-gpu={}", Q.join(","));
                let smi = r
                    .tool("nvidia-smi", &[&query, "--format=csv,noheader,nounits"])
                    .map(|t| {
                        tools::parse_nvidia(&t, &Q).into_iter().find(|f| {
                            f.get("pci.bus_id").is_some_and(|b| {
                                b.to_lowercase().ends_with(&info.id.to_lowercase()[4..])
                            })
                        })
                    });
                let get = |k: &str| {
                    smi.as_ref()
                        .map(|f| f.as_ref().and_then(|f| number(f.get(k)?)))
                        .map_err(Clone::clone)
                };
                r.text(
                    S,
                    item("name"),
                    Some(&info.name),
                    smi.as_ref()
                        .map(|f| f.as_ref().and_then(|f| f.get("name").cloned()))
                        .map_err(Clone::clone),
                    "nvidia-smi",
                );
                r.number(
                    S,
                    item("load"),
                    "%",
                    card.load.ok().map(|l| f64::from(l) * 100.0),
                    get("utilization.gpu"),
                    "nvidia-smi",
                    moving(10.0, 0.0),
                );
                r.number(
                    S,
                    item("memory used"),
                    "B",
                    card.vram_used.map(|v| v as f64),
                    get("memory.used").map(|v| v.map(|m| m * MIB)),
                    "nvidia-smi",
                    moving(64.0 * MIB, 0.02),
                );
                r.number(
                    S,
                    item("memory"),
                    "B",
                    card.vram_total.map(|v| v as f64),
                    get("memory.total").map(|v| v.map(|m| m * MIB)),
                    "nvidia-smi",
                    margin(2.0 * MIB, 0.0),
                );
                r.number(
                    S,
                    item("temperature"),
                    "°C",
                    card.temp_c.map(f64::from),
                    get("temperature.gpu"),
                    "nvidia-smi",
                    moving(2.0, 0.0),
                );
                r.number(
                    S,
                    item("power"),
                    "W",
                    card.power_w.map(f64::from),
                    get("power.draw"),
                    "nvidia-smi",
                    moving(3.0, 0.25),
                );
                r.number(
                    S,
                    item("clock"),
                    "MHz",
                    card.freq_mhz.map(f64::from),
                    get("clocks.gr"),
                    "nvidia-smi",
                    moving(60.0, 0.15),
                );
                let fan = card.fans.first().and_then(|f| f.percent).map(f64::from);
                r.number(
                    S,
                    item("fan"),
                    "%",
                    fan,
                    get("fan.speed"),
                    "nvidia-smi",
                    moving(3.0, 0.0),
                );
            }
            GpuVendor::Amd => {
                let chip = sensors_pci_suffix(&info.id).map(|s| format!("amdgpu-pci-{s}"));
                let reading = |key: &str| {
                    sensors.as_ref().map_err(Clone::clone).map(|chips| {
                        chips
                            .iter()
                            .find(|(c, _)| Some(c) == chip.as_ref())
                            .and_then(|(_, v)| v.iter().find(|(_, k, _)| k == key).map(|t| t.2))
                    })
                };
                let edge = card
                    .temps
                    .iter()
                    .find(|t| t.label == "edge")
                    .map(|t| f64::from(t.celsius));
                r.number(
                    S,
                    item("temperature (edge)"),
                    "°C",
                    edge,
                    reading("temp1_input"),
                    "sensors",
                    moving(2.0, 0.0),
                );
                let power = reading("power1_average").and_then(|p| {
                    if p.is_some() {
                        Ok(p)
                    } else {
                        reading("power1_input")
                    }
                });
                r.number(
                    S,
                    item("power"),
                    "W",
                    card.power_w.map(f64::from),
                    power,
                    "sensors",
                    moving(3.0, 0.25),
                );
                let rpm = card.fans.first().and_then(|f| f.rpm).map(f64::from);
                r.number(
                    S,
                    item("fan"),
                    "rpm",
                    rpm,
                    reading("fan1_input"),
                    "sensors",
                    moving(60.0, 0.1),
                );
                let file = |name: &str| Ok(read(dev.join(name)).and_then(|v| number(&v)));
                r.number(
                    S,
                    item("load"),
                    "%",
                    card.load.ok().map(|l| f64::from(l) * 100.0),
                    file("gpu_busy_percent"),
                    "gpu_busy_percent",
                    moving(15.0, 0.0),
                );
                r.number(
                    S,
                    item("memory used"),
                    "B",
                    card.vram_used.map(|v| v as f64),
                    file("mem_info_vram_used"),
                    "mem_info_vram_used",
                    moving(64.0 * MIB, 0.02),
                );
                r.number(
                    S,
                    item("memory"),
                    "B",
                    card.vram_total.map(|v| v as f64),
                    file("mem_info_vram_total"),
                    "mem_info_vram_total",
                    EXACT,
                );
            }
            GpuVendor::Intel => {
                // i915 keeps the clock under drm/cardN/gt_act_freq_mhz (or
                // gt/gt0/rps_act_freq_mhz), xe under tile0/gt0/freq0.
                let card_node = info.nodes.iter().find(|n| n.starts_with("card"));
                let act = card_node.and_then(|c| {
                    let drm = dev.join("drm").join(c);
                    ["gt_act_freq_mhz", "gt/gt0/rps_act_freq_mhz"]
                        .iter()
                        .find_map(|f| read(drm.join(f)))
                        .or_else(|| read(dev.join("tile0/gt0/freq0/act_freq")))
                        .and_then(|v| number(&v))
                });
                r.number(
                    S,
                    item("clock"),
                    "MHz",
                    card.freq_mhz.map(f64::from),
                    Ok(act),
                    "gt_act_freq_mhz",
                    moving(100.0, 0.2),
                );
                if card.info.kind == crate::gpu::GpuKind::Integrated {
                    let package = sensors.as_ref().map_err(Clone::clone).map(|chips| {
                        chips
                            .iter()
                            .filter(|(c, _)| tools::sensors_driver(c) == "coretemp")
                            .flat_map(|(_, v)| v)
                            .find(|(f, k, _)| f == "Package id 0" && k.ends_with("_input"))
                            .map(|t| t.2)
                    });
                    r.number(
                        S,
                        item("temperature (processor package)"),
                        "°C",
                        card.temp_c.map(f64::from),
                        package,
                        "sensors",
                        moving(3.0, 0.0),
                    );
                    let power = match rapl {
                        Some(rapl) => Ok(rapl.watts(|n| n == "uncore")),
                        None => Err(NEEDS_ROOT.into()),
                    };
                    if card.power_w.is_some() || card.power_not_kept || is_root() {
                        r.number(
                            S,
                            item("power"),
                            "W",
                            card.power_w.map(f64::from),
                            power,
                            "RAPL uncore, the same second",
                            moving(0.3, 0.2),
                        );
                    }
                }
            }
            GpuVendor::Other => {}
        }
    }
}

fn sensors(r: &mut Report, snap: &Snapshot) {
    let Some(s) = &snap.sensors else { return };
    const S: &str = "Sensors";
    let dump = match r.tool("sensors", &["-u"]) {
        Ok(t) => tools::parse_sensors(&t),
        Err(why) => {
            r.number(S, "every sensor", "", None, Err(why), "sensors", EXACT);
            return;
        }
    };
    // What Corewatch shows, chip by chip; a driver with several chips
    // (two NVMe drives) matches any of them.
    let mut matched = std::collections::HashSet::new();
    for chip in &s.chips {
        let theirs: Vec<(usize, &tools::SensorsChip)> = dump
            .iter()
            .enumerate()
            .filter(|(_, (c, _))| tools::sensors_driver(c) == chip.driver)
            .collect();
        let mut compare = |key: String, shown: f64, name: String, unit: &str, m: Margin| {
            let found = theirs.iter().find_map(|(i, (_, v))| {
                v.iter()
                    .find(|(_, k, value)| {
                        *k == key && (value - shown).abs() <= m.abs.max(m.rel * value.abs())
                    })
                    .or_else(|| v.iter().find(|(_, k, _)| *k == key))
                    .map(|(f, _, value)| (*i, f.clone(), *value))
            });
            let reference = if theirs.is_empty() && is_thermal_zone(&chip.driver) {
                Err(String::from(
                    "a thermal zone (/sys/class/thermal): sensors reads only hwmon chips",
                ))
            } else if theirs.is_empty() {
                Err(format!("sensors does not list {}", chip.driver))
            } else {
                Ok(found.as_ref().map(|f| f.2))
            };
            if let Some((i, _, _)) = &found {
                matched.insert((*i, key.clone()));
            }
            r.number(S, name, unit, Some(shown), reference, "sensors -u", m);
        };
        for t in &chip.temperatures {
            let name = format!(
                "{} {}",
                chip.driver,
                t.label
                    .clone()
                    .unwrap_or_else(|| format!("temp{}", t.index))
            );
            compare(
                format!("temp{}_input", t.index),
                f64::from(t.celsius),
                name,
                "°C",
                moving(2.0, 0.0),
            );
        }
        for f in &chip.fans {
            let name = format!(
                "{} {}",
                chip.driver,
                f.label.clone().unwrap_or_else(|| format!("fan{}", f.index))
            );
            compare(
                format!("fan{}_input", f.index),
                f64::from(f.rpm),
                name,
                "rpm",
                moving(60.0, 0.08),
            );
        }
        // Voltages, currents, power and humidity, in sensors' own units
        // (volts, amperes, watts, percent).
        for m in &chip.measures {
            let (key, unit, margin) = match m.kind {
                MeasureKind::Voltage => (format!("in{}_input", m.index), "V", moving(0.03, 0.02)),
                MeasureKind::Current => (format!("curr{}_input", m.index), "A", moving(0.1, 0.1)),
                MeasureKind::Power => {
                    let input = format!("power{}_input", m.index);
                    let listed = theirs
                        .iter()
                        .any(|(_, (_, v))| v.iter().any(|(_, k, _)| *k == input));
                    let key = if listed {
                        input
                    } else {
                        format!("power{}_average", m.index)
                    };
                    (key, "W", moving(1.0, 0.15))
                }
                MeasureKind::Humidity => {
                    (format!("humidity{}_input", m.index), "%", moving(2.0, 0.0))
                }
                // sensors does not show fan control, light or pressure.
                _ => continue,
            };
            let name = format!(
                "{} {}",
                chip.driver,
                m.label
                    .clone()
                    .unwrap_or_else(|| key.trim_end_matches("_input").to_owned())
            );
            compare(key, m.value, name, unit, margin);
        }
    }
    // What `sensors` lists that Corewatch leaves out (on purpose: readings
    // out of range, fans that never turned, chips other pages show).
    for (i, (chip, values)) in dump.iter().enumerate() {
        for (feature, key, value) in values {
            let kind = if key.starts_with("temp") && key.ends_with("_input") {
                "°C"
            } else if key.starts_with("fan") && key.ends_with("_input") {
                "rpm"
            } else if key.starts_with("in") && key.ends_with("_input") {
                "V"
            } else if key.starts_with("curr") && key.ends_with("_input") {
                "A"
            } else if key.starts_with("power")
                && (key.ends_with("_input") || key.ends_with("_average"))
            {
                "W"
            } else if key.starts_with("humidity") && key.ends_with("_input") {
                "%"
            } else {
                continue;
            };
            if matched.contains(&(i, key.clone())) {
                continue;
            }
            let driver = tools::sensors_driver(chip);
            // Corewatch leaves out on purpose what no sensor can read: an
            // unwired input (0 V, −128 °C), an empty fan header (0 rpm).
            let chip_kind = crate::sensors::chip_kind(driver);
            let real = match kind {
                "°C" => crate::sensors::plausible(chip_kind, *value as f32),
                "rpm" => *value > 0.0,
                "V" => crate::sensors::plausible_measure(chip_kind, MeasureKind::Voltage, *value),
                _ => true,
            };
            if !real {
                continue;
            }
            let shown_elsewhere = s.chips.iter().any(|c| c.driver == driver);
            if shown_elsewhere {
                // The chip is shown; only this reading is not.
                let listed = s.chips.iter().filter(|c| c.driver == driver).any(|c| {
                    let index: u32 = key
                        .trim_start_matches(|c: char| c.is_ascii_alphabetic())
                        .trim_end_matches("_input")
                        .trim_end_matches("_average")
                        .parse()
                        .unwrap_or(0);
                    let measure =
                        |k: MeasureKind| c.measures.iter().any(|m| m.kind == k && m.index == index);
                    match kind {
                        "°C" => c.temperatures.iter().any(|t| t.index == index),
                        "rpm" => c.fans.iter().any(|f| f.index == index),
                        "V" => measure(MeasureKind::Voltage),
                        "A" => measure(MeasureKind::Current),
                        "W" => measure(MeasureKind::Power),
                        _ => measure(MeasureKind::Humidity),
                    }
                });
                if listed {
                    continue;
                }
            }
            r.checks.push(Check {
                section: S,
                item: format!("{chip} {feature}"),
                shown: String::from("(not shown)"),
                reference: fmt(Some(*value), kind),
                source: String::from("sensors -u"),
                verdict: Verdict::NotShown,
            });
        }
    }
}

/// The installed memory from `dmidecode -t 17`: each module's "Size:"
/// line, "8 GiB" (dmidecode 3.5 and newer) or "8192 MB" (older), empty
/// slots ("No Module Installed") left out.
fn dmidecode_installed(text: &str) -> Option<f64> {
    let total: f64 = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Size:"))
        .filter_map(|v| {
            let n = number(v)?;
            let unit = v.split_whitespace().nth(1)?;
            let scale = match unit {
                "kB" | "KB" | "KiB" => 1.0 / 1024.0,
                "MB" | "MiB" => 1.0,
                "GB" | "GiB" => 1024.0,
                "TB" | "TiB" => 1024.0 * 1024.0,
                _ => return None,
            };
            Some(n * scale * MIB)
        })
        .sum();
    (total > 0.0).then_some(total)
}

/// A thermal zone of that type, which `sensors` does not read.
fn is_thermal_zone(kind: &str) -> bool {
    std::fs::read_dir("/sys/class/thermal").is_ok_and(|d| {
        d.flatten()
            .any(|z| read(z.path().join("type")).is_some_and(|t| t == kind))
    })
}

fn processes(r: &mut Report, snap: &Snapshot) {
    let Some(p) = &snap.processes else { return };
    const S: &str = "Processes";
    let ps = r
        .tool("ps", &["-e", "--no-headers", "-o", "pid"])
        .map(|t| Some(t.lines().count() as f64));
    r.number(
        S,
        "Count",
        "",
        Some(p.processes.len() as f64),
        ps,
        "ps -e",
        moving(5.0, 0.03),
    );
    let me = std::process::id();
    let mine = p.processes.iter().find(|q| q.pid == me);
    let user = r.tool("id", &["-un"]).map(|u| Some(u.trim().to_owned()));
    r.text(
        S,
        "This check's own user",
        mine.map(|q| &*q.user),
        user,
        "id -un",
    );
    let rss = r
        .tool("ps", &["-o", "rss=", "-p", &me.to_string()])
        .map(|t| number(&t).map(|kib| kib * 1024.0));
    // Corewatch counts a process's own memory (not the shared libraries it
    // maps), ps its resident set: more than zero and no more than that.
    if let (Some(q), Ok(Some(rss))) = (mine, &rss) {
        let shown = q.memory as f64;
        r.checks.push(Check {
            section: S,
            item: String::from("This check's own memory (at most its resident set)"),
            shown: fmt(Some(shown), "B"),
            reference: fmt(Some(*rss), "B"),
            source: String::from("ps -o rss"),
            verdict: if shown > 0.0 && shown <= rss * 1.05 + MIB {
                Verdict::Match
            } else {
                Verdict::Differs
            },
        });
    }
}

/// The report as a table, and a line of totals.
pub fn render(checks: &[Check]) -> String {
    let mut out = String::new();
    let width = |f: fn(&Check) -> &str| {
        checks
            .iter()
            .map(|c| f(c).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (wi, ws, wr) = (
        width(|c| &c.item).min(52),
        width(|c| &c.shown).min(20),
        width(|c| &c.reference).min(20),
    );
    let mut section = "";
    for c in checks {
        if c.section != section {
            section = c.section;
            let _ = writeln!(out, "\n{section}");
        }
        let (mark, note) = match &c.verdict {
            Verdict::Match => ("ok  ", String::new()),
            Verdict::Close => (
                "~   ",
                String::from("moving value, just outside the margin"),
            ),
            Verdict::Differs => ("DIFF", String::new()),
            Verdict::NotShown => ("MISS", String::new()),
            Verdict::NoReference(why) => ("-   ", why.clone()),
        };
        if c.section == "Tools" {
            let _ = writeln!(out, "  -    {note}");
            continue;
        }
        let _ = writeln!(
            out,
            "  {mark} {:<wi$}  {:>ws$}  {:>wr$}  {}{}",
            c.item,
            c.shown,
            c.reference,
            c.source,
            if note.is_empty() {
                String::new()
            } else {
                format!("  ({note})")
            },
        );
    }
    let count = |v: fn(&Verdict) -> bool| checks.iter().filter(|c| v(&c.verdict)).count();
    let _ = writeln!(
        out,
        "\n{} match, {} close, {} differ, {} not shown by Corewatch, {} without a reference",
        count(|v| *v == Verdict::Match),
        count(|v| *v == Verdict::Close),
        count(|v| *v == Verdict::Differs),
        count(|v| *v == Verdict::NotShown),
        count(|v| matches!(v, Verdict::NoReference(_))),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn margins() {
        let mut r = Report::default();
        r.number(
            "S",
            "a",
            "W",
            Some(10.0),
            Ok(Some(10.4)),
            "t",
            margin(0.5, 0.0),
        );
        r.number(
            "S",
            "b",
            "W",
            Some(10.0),
            Ok(Some(10.8)),
            "t",
            moving(0.5, 0.0),
        );
        r.number(
            "S",
            "c",
            "W",
            Some(10.0),
            Ok(Some(12.0)),
            "t",
            moving(0.5, 0.0),
        );
        r.number("S", "d", "W", None, Ok(Some(3.0)), "t", EXACT);
        r.number(
            "S",
            "e",
            "W",
            Some(1.0),
            Err("x is not installed".into()),
            "t",
            EXACT,
        );
        r.text(
            "S",
            "f",
            Some("Intel(R) Core(TM) i5"),
            Ok(Some("Intel Core i5".into())),
            "t",
        );
        let v: Vec<_> = r.checks.iter().map(|c| c.verdict.clone()).collect();
        assert_eq!(
            v,
            [
                Verdict::Match,
                Verdict::Close,
                Verdict::Differs,
                Verdict::NotShown,
                Verdict::NoReference("x is not installed".into()),
                Verdict::Match
            ]
        );
        assert!(render(&r.checks).contains("1 differ"));
    }

    #[test]
    fn pci_addresses_as_sensors_names_them() {
        assert_eq!(sensors_pci_suffix("0000:01:00.0").as_deref(), Some("0100"));
        assert_eq!(sensors_pci_suffix("0000:c1:00.1").as_deref(), Some("c101"));
        assert_eq!(sensors_pci_suffix("0000:00:02.0").as_deref(), Some("0010"));
    }

    #[test]
    fn installed_memory_from_dmidecode() {
        // dmidecode 3.7 on an i5-13420H laptop: one empty slot, one module.
        let new = "Memory Device\n\tSize: No Module Installed\n\tType: Unknown\nMemory Device\n\tSize: 8 GiB\n\tType: DDR4\n\tNon-Volatile Size: None\n\tVolatile Size: 8 GiB\n\tCache Size: None\n\tLogical Size: None\n";
        assert_eq!(dmidecode_installed(new), Some(8.0 * 1024.0 * MIB));
        let old = "Memory Device\n\tSize: 8192 MB\nMemory Device\n\tSize: 16 GB\n";
        assert_eq!(dmidecode_installed(old), Some(24.0 * 1024.0 * MIB));
        assert_eq!(dmidecode_installed("\tSize: No Module Installed\n"), None);
    }

    #[test]
    fn drive_temperatures_from_smartctl() {
        let ata = "194 Temperature_Celsius     0x0022   064   052   000    Old_age   Always       -       36 (Min/Max 18/48)";
        assert_eq!(smart_temp(ata), Some(36.0));
        assert_eq!(
            smart_temp("Temperature:                        41 Celsius"),
            Some(41.0)
        );
    }
}
