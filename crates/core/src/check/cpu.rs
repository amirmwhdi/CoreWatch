//! The processor: lscpu, nproc, vmstat, and the energy counters.

use super::report::{margin, moving, Report, EXACT};
use super::tools::{self, fields, number};
use super::{read, NEEDS_ROOT};
use crate::Snapshot;

pub(super) fn compare(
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
    // Those switched on, as Corewatch counts them.
    let online = r
        .tool("getconf", &["_NPROCESSORS_ONLN"])
        .map(|t| number(&t));
    r.number(
        S,
        "Logical processors",
        "",
        Some(cpu.info.logical as f64),
        online,
        "getconf _NPROCESSORS_ONLN",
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
pub(super) fn cpuinfo_clock() -> Option<f64> {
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
pub(super) fn rapl_energy() -> Vec<(String, u64)> {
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
pub(super) struct Rapl {
    pub(super) before: Vec<(String, u64)>,
    pub(super) after: Vec<(String, u64)>,
    pub(super) secs: f64,
}

impl Rapl {
    /// Power of the zones whose name `wanted` picks.
    pub(super) fn watts(&self, wanted: impl Fn(&str) -> bool) -> Option<f64> {
        let sum = |v: &[(String, u64)]| -> u64 {
            v.iter().filter(|(n, _)| wanted(n)).map(|(_, e)| e).sum()
        };
        let any = self.before.iter().any(|(n, _)| wanted(n));
        let (before, after) = (sum(&self.before), sum(&self.after));
        (any && after >= before && self.secs > 0.0)
            .then(|| (after - before) as f64 / 1e6 / self.secs)
    }
}
