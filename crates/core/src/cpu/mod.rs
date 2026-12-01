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
        out.cpu = Some(CpuSample {
            info: Arc::clone(&self.info),
            topology: Arc::clone(&self.topology),
            usage: now.total.usage_since(&self.prev.total),
            steal: now.total.steal_since(&self.prev.total),
            cores,
            pressure: pressure::read(root, Resource::Cpu),
            power_w: power.package_w(),
            power_needs_root: power.needs_root,
            power_counters: power.needs_root || power.zones.iter().any(|(z, _)| z.is_package()),
        });
        self.prev = now;
        Ok(())
    }
}
