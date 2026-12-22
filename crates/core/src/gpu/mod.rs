//! GPU module: every graphics card with its kind, load, memory, clocks,
//! temperature, power and fan.
//!
//! Cards are found at start and looked for again every few seconds
//! ([`REDISCOVER_EVERY`]), so a card plugged in later (an eGPU) or a driver
//! loaded again shows up without a restart ([`discover`]). Where each value
//! comes from depends on the driver:
//!
//! - amdgpu: `gpu_busy_percent`, `mem_info_vram_*`, the clock levels in
//!   `pp_dpm_sclk` / `pp_dpm_mclk` (the current one is marked `*`), and the
//!   hwmon chip for the measured clock, temperature, power and fan.
//! - i915 and xe (Intel): the GT frequency, and the load from the time the
//!   GT spent idle (RC6 residency, `rc6_residency_ms` on i915,
//!   `gtidle/idle_residency_ms` on xe): Intel has no busy counter in sysfs,
//!   and the engine counters (perf) need root.
//! - nouveau: the hwmon chip only (temperature, fan, power).
//! - nvidia (proprietary): nothing in sysfs; NVML ([`nvml`]) has it all,
//!   including what every process does on the card.
//!
//! A value a card cannot report is `None`, or for the load a [`Missing`]
//! that says why. A laptop's discrete GPU sleeps when unused, and reading its
//! files or asking NVML would wake it. A card whose `power/runtime_status`
//! is `suspended` is reported as asleep and not read.
//!
//! NVML also keeps an NVIDIA card awake for as long as it is open. On a
//! laptop (runtime power management on, `power/control` is `auto`) it is
//! therefore opened only while the card is awake anyway, and closed again
//! when the card has been idle for a few seconds, so the card can go back
//! to sleep ([`NvmlPolicy`]). A desktop card keeps NVML open.

mod card;
pub mod discover;
pub mod nvml;
pub mod pci;
mod pcie_meter;
mod policy;
mod reading;
mod sysfs;

pub use policy::{
    NvmlAction, NvmlPolicy, SleepPolicy, NVML_IDLE_CLOSE, NVML_REOPEN_AFTER, REST_AFTER_IDLE,
    REST_FOR, STAY_AWAKE_FOR,
};
pub use reading::{Fan, PcieLink, Reading, Specs, Temp, Throttle};
pub use sysfs::{load_from_idle, parse_dpm_levels};

use crate::helper::rapl;
use crate::process::gpu::CardUsage;
use crate::{CollectError, Collector, Snapshot, SysRoot};
use card::{driver_of, new_card, Card, Tick};
use nvml::{NvmlLibrary, NvmlSession, NvmlUnavailable, SystemNvml};
use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Intel,
    Amd,
    Nvidia,
    Other,
}

impl GpuVendor {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Intel => "Intel",
            Self::Amd => "AMD",
            Self::Nvidia => "NVIDIA",
            Self::Other => "GPU",
        }
    }

    fn from_pci(vendor: &str) -> Self {
        match vendor {
            "8086" => Self::Intel,
            "1002" => Self::Amd,
            "10de" => Self::Nvidia,
            _ => Self::Other,
        }
    }
}

/// What kind of card. The order is the order of the list: real cards
/// first, the busiest kind first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GpuKind {
    /// Its own chip and memory (a graphics card, a laptop's second GPU).
    Discrete,
    /// Part of the processor, sharing the system's memory.
    Integrated,
    /// A virtual machine's emulated graphics.
    Virtual,
    /// A controller that only drives displays: a server's management chip,
    /// a USB display adapter, the firmware's framebuffer.
    DisplayOnly,
}

impl GpuKind {
    /// Whether the card does graphics work worth monitoring.
    pub fn is_gpu(&self) -> bool {
        matches!(self, Self::Discrete | Self::Integrated)
    }
}

/// Why a value is not there. The app hides a value the card never reports
/// ([`Missing::NotSupported`]) and explains the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Missing {
    /// The card or its driver has no such value.
    NotSupported,
    /// Comes from a counter and needs a second reading.
    Measuring,
    /// The card sleeps and is not woken to measure it.
    Asleep,
    /// The card is idle and left alone for a while, so it can fall asleep:
    /// reading its files would keep it awake ([`SleepPolicy`]).
    Resting,
    /// The card is being reset, or fell off the bus.
    Resetting,
    /// NVIDIA's management library is not installed.
    NeedsLibrary,
    /// The NVIDIA driver was updated but the old one still runs.
    NeedsRestart,
    /// Only root can read it.
    NeedsRoot,
}

/// A value, or why there is none.
pub type Value<T> = Result<T, Missing>;

/// A kind of engine, as the drivers name them in fdinfo and NVML.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EngineClass {
    /// 3D drawing (amdgpu gfx, Intel render/rcs, ARM GPUs' main engine).
    Render3d,
    Compute,
    /// Intel's video engine, which both decodes and encodes.
    Video,
    VideoDecode,
    VideoEncode,
    /// Intel's video enhancement (scaling, colour) and AMD's VPE.
    VideoEnhance,
    /// Copies between memories (amdgpu dma, Intel copy/bcs).
    Copy,
    /// Any other engine, by the driver's name.
    Other(String),
}

impl EngineClass {
    /// The class of an engine named in fdinfo (`drm-engine-<name>`).
    pub fn from_fdinfo(name: &str) -> Self {
        match name {
            "gfx" | "render" | "rcs" | "gpu" | "fragment" | "vertex-tiler" | "bin" | "panthor" => {
                Self::Render3d
            }
            "compute" | "ccs" | "csd" => Self::Compute,
            "video" | "vcs" => Self::Video,
            "dec" | "jpeg" => Self::VideoDecode,
            "enc" | "enc_1" => Self::VideoEncode,
            "video-enhance" | "vecs" | "vpe" => Self::VideoEnhance,
            "dma" | "copy" | "bcs" | "tfu" => Self::Copy,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// What does not change while a card is plugged in.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuInfo {
    /// PCI address (`"0000:01:00.0"`), or the device folder's name off PCI.
    pub id: String,
    /// Model name, e.g. `"AMD Radeon RX 580 Armor 4G OC"`.
    pub name: String,
    pub vendor: GpuVendor,
    pub kind: GpuKind,
    pub driver: Option<String>,
    /// On PCI.
    pub pci: bool,
    /// Its DRM nodes, e.g. `["card1", "renderD128"]`.
    pub nodes: Vec<String>,
    /// Connectors with a display on (`DP-1`); looked at every few seconds.
    pub displays: Vec<String>,
    /// Runtime power management is on (`power/control` is `auto`): the
    /// card sleeps when nothing uses it.
    pub sleeps_when_idle: bool,
    /// PCI vendor and device ids, `"1002:747e"`, and the board's
    /// (subsystem) ids.
    pub pci_ids: Option<String>,
    pub board_ids: Option<String>,
    /// Who made the board, from pci.ids (`"Sapphire Technology Limited"`);
    /// `None` when it is the chip's maker.
    pub board_vendor: Option<String>,
    /// Read once the card is first seen awake (reading a sleeping card
    /// would wake it); `None` until then.
    pub specs: Option<Specs>,
}

/// One graphics card in one sample. Values the driver does not report are
/// `None`, and so is everything while the card is asleep.
#[derive(Debug, Clone, PartialEq)]
pub struct GpuDevice {
    pub info: Arc<GpuInfo>,
    /// Powered down by runtime power management.
    pub asleep: bool,
    /// Share of time the GPU was busy, 0.0..=1.0, or why it is unknown.
    pub load: Value<f32>,
    /// Dedicated video memory in bytes.
    pub vram_used: Option<u64>,
    pub vram_total: Option<u64>,
    /// Core clock in MHz, now and at most.
    pub freq_mhz: Option<u32>,
    pub max_freq_mhz: Option<u32>,
    /// Memory clock in MHz, now and at most.
    pub mem_freq_mhz: Option<u32>,
    pub mem_max_freq_mhz: Option<u32>,
    /// System memory the card has mapped for itself (amdgpu GTT), bytes.
    pub gtt_used: Option<u64>,
    /// How busy the memory controller is, 0.0..=1.0.
    pub memory_busy: Option<f32>,
    /// Busy share per kind of engine, where the card reports it as a whole
    /// (NVIDIA's encoder and decoder); else the processes' sum gives it.
    pub engines: Vec<(EngineClass, f32)>,
    /// Main temperature in °C (amdgpu's edge sensor, NVIDIA's GPU sensor).
    pub temp_c: Option<u32>,
    /// Every temperature sensor with its limits, the main one first.
    pub temps: Vec<Temp>,
    /// Power draw and limit in watts.
    pub power_w: Option<f32>,
    pub power_cap_w: Option<f32>,
    /// Energy used since the driver loaded, in joules.
    pub energy_j: Option<f64>,
    pub fans: Vec<Fan>,
    /// Core voltage in millivolts.
    pub voltage_mv: Option<u32>,
    /// Why the card runs slower than it could (empty: it does not); `None`
    /// when the driver does not say.
    pub throttle: Option<Vec<Throttle>>,
    /// NVIDIA's performance state, 0 (fastest) to 15.
    pub perf_state: Option<u32>,
    /// The PCIe link now; cards slow it down when idle.
    pub pcie: Option<PcieLink>,
    /// PCIe traffic, bytes per second received and sent.
    pub pcie_rx_tx: Option<(u64, u64)>,
    /// The power draw exists but only root can read it (Intel's integrated
    /// graphics, through the processor's RAPL counters), and the system
    /// service that would read it is not running.
    pub power_needs_root: bool,
    /// The power draw's counter is there but the processor does not keep
    /// it: Intel's integrated graphics on many laptops, whose RAPL
    /// `uncore` counter reads 0 (or stands still).
    pub power_not_kept: bool,
    /// `power_w` is the whole processor package's, graphics and CPU
    /// together: what amdgpu reports for an APU (its PPT sensor).
    pub power_is_package: bool,
    /// The driver reset the card after it hung, and kept a crash dump of
    /// it (`/sys/class/devcoredump`, until it is read or 5 minutes pass).
    pub crash_dump: bool,
}

impl GpuDevice {
    pub fn usage(&self) -> Option<f32> {
        self.load.ok()
    }

    /// Current clock as a share of the maximum clock.
    pub fn freq_fraction(&self) -> Option<f32> {
        match (self.freq_mhz, self.max_freq_mhz) {
            (Some(cur), Some(max)) if max > 0 => Some((cur as f32 / max as f32).clamp(0.0, 1.0)),
            _ => None,
        }
    }

    /// The sensor closest to its limit, as (temperature, limit); without
    /// limits, the hottest one.
    pub fn hottest(&self) -> Option<&Temp> {
        let left = |t: &Temp| t.crit.map(|c| c - t.celsius);
        let nearest = self
            .temps
            .iter()
            .filter_map(|t| Some((t, left(t)?)))
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(t, _)| t);
        nearest.or_else(|| {
            self.temps
                .iter()
                .max_by(|a, b| a.celsius.total_cmp(&b.celsius))
        })
    }

    /// The first fan's speed in RPM.
    pub fn fan_rpm(&self) -> Option<u32> {
        self.fans.iter().find_map(|f| f.rpm)
    }

    /// The first fan's speed as a share of its maximum.
    pub fn fan_percent(&self) -> Option<f32> {
        self.fans.iter().find_map(|f| f.percent)
    }

    /// How full the video memory is; `None` for integrated graphics, whose
    /// "video memory" is a small carve-out the firmware reserves (512 MiB
    /// on most APUs) that the driver fills and then spills into shared
    /// memory: full is normal there.
    pub fn vram_fraction(&self) -> Option<f32> {
        if self.info.kind == GpuKind::Integrated {
            return None;
        }
        match (self.vram_used, self.vram_total) {
            (Some(used), Some(total)) if total > 0 => {
                Some((used as f64 / total as f64).clamp(0.0, 1.0) as f32)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GpuSample {
    /// Discrete cards, then integrated, then virtual and display-only ones
    /// ([`GpuKind`]), each by id.
    pub devices: Vec<GpuDevice>,
    /// What each process does on an NVIDIA card (proprietary driver, read
    /// through NVML, every user's processes), by pid; other drivers report
    /// this per process in fdinfo (see `process::gpu`).
    pub processes: Vec<(u32, CardUsage)>,
}

impl GpuSample {
    /// The busiest GPU's usage.
    pub fn max_usage(&self) -> Option<f32> {
        self.devices
            .iter()
            .filter_map(GpuDevice::usage)
            .max_by(|a, b| a.total_cmp(b))
    }

    /// The real GPUs, without virtual and display-only devices.
    pub fn gpus(&self) -> impl Iterator<Item = &GpuDevice> {
        self.devices.iter().filter(|d| d.info.kind.is_gpu())
    }
}

pub struct GpuCollector {
    cards: Vec<Card>,
    nvml_lib: Box<dyn NvmlLibrary>,
    nvml: Option<Box<dyn NvmlSession>>,
    /// Why NVML is not there, once it failed to open for good.
    nvml_unavailable: Option<NvmlUnavailable>,
    nvml_policy: NvmlPolicy,
    rediscover_every: Duration,
    next_discovery: Instant,
    /// The processor's energy counters, for the power of Intel integrated
    /// graphics; made when such a card is first read.
    rapl: Option<rapl::Reader>,
    /// "Linux 6.12.1": every driver but NVIDIA's comes with the kernel.
    kernel: Option<String>,
}

/// How often the list of cards is read again.
pub const REDISCOVER_EVERY: Duration = Duration::from_secs(5);
impl GpuCollector {
    /// Fails when the machine has no graphics card, which disables the module.
    pub fn new(root: &SysRoot) -> Result<Self, CollectError> {
        Self::with_nvml(root, Box::new(SystemNvml))
    }

    /// As [`GpuCollector::new`], with NVML from `nvml_lib` (tests).
    pub fn with_nvml(root: &SysRoot, nvml_lib: Box<dyn NvmlLibrary>) -> Result<Self, CollectError> {
        let mut collector = Self {
            cards: Vec::new(),
            nvml_lib,
            nvml: None,
            nvml_unavailable: None,
            nvml_policy: NvmlPolicy::default(),
            rediscover_every: REDISCOVER_EVERY,
            next_discovery: Instant::now(),
            rapl: None,
            kernel: root
                .read_proc("sys/kernel/osrelease")
                .ok()
                .map(|r| format!("Linux {}", r.trim())),
        };
        collector.discover(root);
        if collector.cards.is_empty() {
            // WSL2 passes Windows' GPU through /dev/dxg, which has no DRM
            // device and no counters Linux can read.
            let wsl = root.is_host() && std::path::Path::new("/dev/dxg").exists();
            return Err(CollectError::parse(
                "sys/class/drm",
                if wsl {
                    "no graphics card Linux can read: WSL2's GPU (/dev/dxg) is Windows' and \
                     Windows' Task Manager shows it"
                } else {
                    "no graphics card found"
                },
            ));
        }
        Ok(collector)
    }

    /// The cards found, in the order samples list them.
    pub fn cards(&self) -> Vec<Arc<GpuInfo>> {
        self.cards.iter().map(|c| Arc::clone(&c.info)).collect()
    }

    /// Read the processor's energy counters through `reader` (tests).
    pub fn with_rapl(mut self, reader: rapl::Reader) -> Self {
        self.rapl = Some(reader);
        self
    }

    /// Look for cards every `every` instead of [`REDISCOVER_EVERY`] (tests).
    pub fn rediscover_every(mut self, every: Duration) -> Self {
        self.rediscover_every = every;
        self.next_discovery = Instant::now() + every;
        self
    }

    /// Look for cards again: keep the ones still there, add new ones, drop
    /// the ones gone. A card whose driver changed (unbound and bound again)
    /// starts over.
    fn discover(&mut self, root: &SysRoot) {
        self.next_discovery = Instant::now() + self.rediscover_every;
        let found = discover::find_cards(root);
        let mut cards: Vec<Card> = Vec::with_capacity(found.len());
        // The names' list is large: read for a new card, and not kept.
        let mut pci_ids: Option<String> = None;
        for f in found {
            let id = f.id();
            let driver = driver_of(&f);
            let kept = self.cards.iter().position(|c| {
                c.info.id == id && c.info.driver == driver && c.info.nodes == f.nodes
            });
            match kept {
                Some(i) => {
                    let mut card = self.cards.swap_remove(i);
                    card.refresh(&f);
                    cards.push(card);
                }
                None => {
                    let ids = pci_ids.get_or_insert_with(|| read_pci_ids(root).unwrap_or_default());
                    let mut card = new_card(root, &f, driver, ids);
                    if card.nvidia {
                        if let Some(session) = self.nvml.as_mut() {
                            card.nvml = session.device(&card.info.id);
                        }
                    }
                    cards.push(card);
                }
            }
        }
        cards.sort_by(|a, b| (a.info.kind, &a.info.id).cmp(&(b.info.kind, &b.info.id)));
        self.cards = cards;
    }

    /// Open or close NVML for this tick; `asleep` is per card.
    fn manage_nvml(&mut self, asleep: &[bool], now: Instant) {
        if self
            .nvml_unavailable
            .is_some_and(|u| u != NvmlUnavailable::Failed)
        {
            return;
        }
        let nvidia = || self.cards.iter().zip(asleep).filter(|(c, _)| c.nvidia);
        if nvidia().next().is_none() {
            // The last one was unplugged.
            self.nvml = None;
            return;
        }
        let awake = nvidia().any(|(_, asleep)| !asleep);
        let runtime_pm = nvidia().any(|(c, _)| c.runtime_pm);
        let idle = self.nvml.is_some()
            && nvidia().all(|(c, _)| c.last_nvml_usage.is_some_and(|u| u < 0.01));
        let action = self
            .nvml_policy
            .step(now, runtime_pm, awake, self.nvml.is_some(), idle);
        match action {
            NvmlAction::Keep => {}
            NvmlAction::Close => {
                tracing::debug!("closing NVML so the card can sleep");
                for card in &mut self.cards {
                    card.nvml = None;
                    card.last_nvml_usage = None;
                }
                self.nvml = None;
            }
            NvmlAction::Open => match self.nvml_lib.open() {
                Err(why) => {
                    tracing::debug!("NVML unavailable: {why:?}");
                    self.nvml_unavailable = Some(why);
                    self.nvml_policy.back_off(now);
                }
                Ok(mut session) => {
                    self.nvml_unavailable = None;
                    for card in self.cards.iter_mut().filter(|c| c.nvidia) {
                        card.nvml = session.device(&card.info.id);
                        card.nvml_seen = 0;
                        if let Some(name) = card.nvml.and_then(|d| session.name(d)) {
                            card.update_info(|info| info.name = name);
                        }
                    }
                    self.nvml = Some(session);
                }
            },
        }
    }

    /// Why an NVIDIA card has no values, when NVML is not open.
    fn nvml_missing(&self) -> Missing {
        match self.nvml_unavailable {
            Some(NvmlUnavailable::Missing) => Missing::NeedsLibrary,
            Some(NvmlUnavailable::VersionMismatch) => Missing::NeedsRestart,
            // Closed so an idle laptop card can sleep ([`NvmlPolicy`]).
            None if self.nvml_policy.closed_until.is_some() => Missing::Resting,
            _ => Missing::Measuring,
        }
    }
}

fn read_pci_ids(root: &SysRoot) -> Option<String> {
    if root.is_host() {
        pci::PCI_IDS_PATHS
            .iter()
            .find_map(|p| fs::read_to_string(p).ok())
    } else {
        // A test tree keeps its own copy next to `sys`.
        let base = root.sys_path("").parent()?.to_owned();
        fs::read_to_string(base.join("usr/share/hwdata/pci.ids")).ok()
    }
}

impl Collector for GpuCollector {
    fn name(&self) -> &'static str {
        "gpu"
    }

    fn collect(&mut self, root: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
        let started = Instant::now();
        if started >= self.next_discovery {
            self.discover(root);
        }
        let asleep: Vec<bool> = self
            .cards
            .iter()
            .map(|card| {
                fs::read_to_string(&card.runtime_status).is_ok_and(|s| s.trim() == "suspended")
            })
            .collect();
        self.manage_nvml(&asleep, started);
        // Intel integrated graphics report no power of their own: the
        // processor's `uncore` energy counter has it.
        let wants_rapl = self
            .cards
            .iter()
            .zip(&asleep)
            .any(|(card, asleep)| !asleep && card.is_intel_igpu());
        let rapl = wants_rapl.then(|| {
            self.rapl
                .get_or_insert_with(|| rapl::Reader::new(root))
                .read(root)
        });
        let tick = Tick {
            root,
            started,
            session: self.nvml.as_deref(),
            nvml_missing: self.nvml_missing(),
            rapl,
            kernel: self.kernel.as_deref(),
            crashed: crash_dumps(root),
        };
        let devices = self
            .cards
            .iter_mut()
            .zip(asleep)
            .map(|(card, asleep)| card.sample(asleep, &tick))
            .collect();
        let mut processes: Vec<(u32, CardUsage)> = Vec::new();
        if let Some(session) = self.nvml.as_deref() {
            for card in &mut self.cards {
                let Some(device) = card.nvml else { continue };
                let (list, seen) = session.processes(device, card.nvml_seen);
                card.nvml_seen = seen;
                for p in list {
                    processes.push((
                        p.pid,
                        CardUsage {
                            card: Some(card.info.id.clone()),
                            engines: p.engines,
                            memory: p.memory,
                        },
                    ));
                }
            }
        }
        out.gpu = Some(GpuSample { devices, processes });
        let elapsed = started.elapsed();
        if elapsed > TICK_BUDGET * self.cards.len().max(1) as u32 {
            tracing::debug!(
                "reading {} graphics cards took {elapsed:?}",
                self.cards.len()
            );
        }
        Ok(())
    }
}

/// What one card may cost per tick (SRS GPU-N-04); slower ticks are logged.
pub const TICK_BUDGET: Duration = Duration::from_millis(5);

/// The PCI addresses of the devices that have a crash dump waiting: amdgpu,
/// i915 and xe write one when they reset a hung card.
fn crash_dumps(root: &SysRoot) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(root.sys_path("class/devcoredump")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let device = std::fs::canonicalize(e.path().join("failing_device")).ok()?;
            Some(device.file_name()?.to_string_lossy().into_owned())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_names_of_every_driver() {
        use EngineClass::*;
        for (name, class) in [
            ("gfx", Render3d),
            ("rcs", Render3d),
            ("render", Render3d),
            ("panthor", Render3d),
            ("compute", Compute),
            ("ccs", Compute),
            ("vcs", Video),
            ("dec", VideoDecode),
            ("enc_1", VideoEncode),
            ("vecs", VideoEnhance),
            ("bcs", Copy),
            ("dma", Copy),
        ] {
            assert_eq!(EngineClass::from_fdinfo(name), class, "{name}");
        }
        assert_eq!(EngineClass::from_fdinfo("xyz"), Other("xyz".into()));
    }
}
