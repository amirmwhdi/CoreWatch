//! CPU module: model, total and per-core usage, frequency, power.

mod info;
mod stat;
mod topology;

pub use info::CpuInfo;
pub use stat::{parse_stat, CoreTimes, CpuTimes, StatTimes};
pub use topology::{parse_cpu_list, CoreKind, Topology};

use crate::helper::rapl;
use crate::pressure::{self, Pressure, Resource};
use crate::{CollectError, Collector, Snapshot, SysRoot};
use std::sync::Arc;

/// One logical core in one sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoreSample {
    /// Kernel core number (`cpuN`).
    pub id: usize,
    /// Busy share since the previous sample, 0.0..=1.0.
    pub usage: f32,
    /// Current frequency, if the kernel exposes it.
    pub freq_mhz: Option<u32>,
    /// Performance or efficient core, on processors that have both.
    pub kind: Option<CoreKind>,
}

#[derive(Debug, Clone)]
pub struct CpuSample {
    pub info: Arc<CpuInfo>,
    /// Which cores are performance and which efficient; empty on processors
    /// whose cores are all alike.
    pub topology: Arc<Topology>,
    /// Whole CPU, 0.0..=1.0.
    pub usage: f32,
    /// One entry per online logical core, in kernel order.
    pub cores: Vec<CoreSample>,
    /// How much of the time tasks waited for a CPU; `None` without PSI.
    pub pressure: Option<Pressure>,
    /// Power of the whole processor, from its energy counters (RAPL);
    /// `None` without them, and on the first sample.
    pub power_w: Option<f32>,
    /// The counters are there, but only root can read them and the system
    /// service is not running.
    pub power_needs_root: bool,
    /// The processor has energy counters at all (none in virtual machines,
    /// on ARM, on processors older than Sandy Bridge or Zen).
    pub power_counters: bool,
    /// Share of the time the host took for other guests (virtual machines
    /// only; 0 elsewhere).
    pub steal: f32,
}

impl CpuSample {
    /// Highest current core frequency, if any core reports one.
    pub fn max_freq_mhz(&self) -> Option<u32> {
        self.cores.iter().filter_map(|c| c.freq_mhz).max()
    }
}

pub struct CpuCollector {
    info: Arc<CpuInfo>,
    topology: Arc<Topology>,
    prev: StatTimes,
    rapl: rapl::Reader,
    /// Power sensors of the processor in hwmon (`power*_input`), for
    /// machines without RAPL (ARM boards, zenpower); found once.
    hwmon_power: Option<Vec<std::path::PathBuf>>,
}

impl CpuCollector {
    /// Reads the static info and primes the counters, so the first sample
    /// already holds real usage.
    pub fn new(root: &SysRoot) -> Result<Self, CollectError> {
        let prev = stat::parse_stat(&root.read_proc("stat")?)?;
        let ids: Vec<usize> = prev.cores.iter().map(|c| c.id).collect();
        let info = Arc::new(info::read_info(root, &ids)?);
        let topology = Arc::new(Topology::read(root, &ids));
        Ok(Self {
            info,
            topology,
            prev,
            rapl: rapl::Reader::new(root),
            hwmon_power: None,
        })
    }

    /// Read the energy counters through `reader` (tests).
    pub fn with_rapl(mut self, reader: rapl::Reader) -> Self {
        self.rapl = reader;
        self
    }
}

impl Collector for CpuCollector {
    fn name(&self) -> &'static str {
        "cpu"
    }

    fn collect(&mut self, root: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
        let now = stat::parse_stat(&root.read_proc("stat")?)?;
        // Cores switched on or off since: count and sort them again.
        let ids = |times: &StatTimes| times.cores.iter().map(|c| c.id).collect::<Vec<_>>();
        let online = ids(&now);
        if online != ids(&self.prev) {
            if let Ok(info) = info::read_info(root, &online) {
                self.info = Arc::new(info);
            }
            self.topology = Arc::new(Topology::read(root, &online));
        }
        // Without cpufreq (virtual machines), /proc/cpuinfo's "cpu MHz".
        let no_cpufreq = now
            .cores
            .first()
            .is_some_and(|c| info::read_freq_mhz(root, c.id).is_none());
        let fallback = if no_cpufreq {
            root.read_proc("cpuinfo")
                .map(|t| info::cpuinfo_mhz(&t))
                .unwrap_or_default()
        } else {
            Default::default()
        };

        let cores = now
            .cores
            .iter()
            .map(|core| {
                // Match by kernel id, so a core going offline does not shift the rest.
                let usage = self
                    .prev
                    .cores
                    .iter()
                    .find(|p| p.id == core.id)
                    .map_or(0.0, |p| core.times.usage_since(&p.times));
                CoreSample {
                    id: core.id,
                    usage,
                    freq_mhz: info::read_freq_mhz(root, core.id)
                        .or_else(|| fallback.get(&core.id).copied()),
                    kind: self.topology.kind(core.id),
                }
            })
            .collect();

        let power = self.rapl.read(root);
        let mut power_w = power.package_w();
        // Also while the energy counters need root: zenpower's sensors, on
        // the same processors, do not.
        if power_w.is_none() {
            let sensors = self
                .hwmon_power
                .get_or_insert_with(|| hwmon_power_sensors(root));
            power_w = read_hwmon_power(sensors);
        }
        let power_needs_root = power.needs_root && power_w.is_none();
        out.cpu = Some(CpuSample {
            info: Arc::clone(&self.info),
            topology: Arc::clone(&self.topology),
            usage: now.total.usage_since(&self.prev.total),
            steal: now.total.steal_since(&self.prev.total),
            cores,
            pressure: pressure::read(root, Resource::Cpu),
            power_w,
            power_needs_root,
            power_counters: power.needs_root
                || power.zones.iter().any(|(z, _)| z.is_package())
                || self.hwmon_power.as_ref().is_some_and(|s| !s.is_empty()),
        });
        self.prev = now;
        Ok(())
    }
}

/// The processor's power sensors in hwmon: zenpower's core and SoC rails
/// (`SVI2_P_Core`, `SVI2_P_SoC`), and on ARM boards sensors labeled for
/// the processor (SCMI's `CPU`, `big`, `little`).
fn hwmon_power_sensors(root: &SysRoot) -> Vec<std::path::PathBuf> {
    let Ok(chips) = std::fs::read_dir(root.sys_path("class/hwmon")) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for chip in chips.flatten() {
        let dir = chip.path();
        let name = std::fs::read_to_string(dir.join("name")).unwrap_or_default();
        let name = name.trim();
        // Graphics cards and batteries report power too: not the processor's.
        if matches!(name, "amdgpu" | "nouveau" | "i915" | "xe" | "radeon")
            || name.starts_with("BAT")
        {
            continue;
        }
        for n in 1..=16 {
            let input = dir.join(format!("power{n}_input"));
            if !input.exists() {
                continue;
            }
            let label = std::fs::read_to_string(dir.join(format!("power{n}_label")))
                .unwrap_or_default()
                .to_ascii_lowercase();
            let label = label.trim();
            let cpu = if name == "zenpower" {
                label.contains("core") || label.contains("soc")
            } else {
                label.starts_with("cpu")
                    || label.contains("big")
                    || label.contains("little")
                    || label == "soc"
            };
            if cpu {
                found.push(input);
            }
        }
    }
    found
}

/// The sensors' sum in watts (they report microwatts).
fn read_hwmon_power(sensors: &[std::path::PathBuf]) -> Option<f32> {
    let mut total = None;
    for path in sensors {
        if let Some(uw) = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok())
        {
            *total.get_or_insert(0.0) += uw as f32 / 1e6;
        }
    }
    total
}
