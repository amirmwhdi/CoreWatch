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
use crate::stamp::Stamp;
use crate::{CollectError, Collector, Snapshot, SysRoot};
use discover::Found;
use nvml::{NvmlLibrary, NvmlSession, NvmlUnavailable, SystemNvml};
use pci::PciIds;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sysfs::Files;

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

struct Card {
    info: Arc<GpuInfo>,
    /// Read through NVML (the proprietary NVIDIA driver).
    nvidia: bool,
    /// The PCI vendor, for finding the card's kind again.
    pci_vendor: String,
    runtime_status: PathBuf,
    /// `power/control`: `auto` when the card sleeps when unused. Power
    /// tools (TLP) change it with the charger, so it is read again.
    power_control: PathBuf,
    files: Files,
    /// The card's handle in the open NVML session.
    nvml: Option<usize>,
    /// NVML's time of the last process sample read, for the next read.
    nvml_seen: u64,
    /// The card sleeps when unused (`power/control` is `auto`).
    runtime_pm: bool,
    /// The load NVML reported last tick, to know when the card is idle.
    last_nvml_usage: Option<f32>,
    /// The GTs' idle counters, for the load of Intel's cards.
    idle: Vec<IdleCounter>,
    /// The energy counter (joules) and when it was read, for the power of
    /// cards that report only energy.
    last_energy: Option<(f64, Stamp)>,
    /// When to leave an idle card alone so it can sleep.
    sleep: SleepPolicy,
    /// Whether the last load read was near zero.
    last_idle_tick: bool,
}

/// One GT's idle time and when it was read, for the next tick's load.
struct IdleCounter {
    path: PathBuf,
    last: Option<(u64, Stamp)>,
    /// Whether it has ever counted. The main GT's is believed from the
    /// start (a card at full load does not idle); a second one (Intel's
    /// media GT) only once it has moved, as one that is not kept would look
    /// busy for ever.
    counts: bool,
}

impl IdleCounter {
    fn all(files: &Files) -> Vec<Self> {
        files
            .idle_ms
            .iter()
            .enumerate()
            .map(|(i, path)| Self {
                path: path.clone(),
                last: None,
                counts: i == 0,
            })
            .collect()
    }

    /// The share of the time since the last tick the GT was not idle;
    /// `None` on the first reading, or after a suspend or a long gap.
    fn load(&mut self) -> Option<f32> {
        let idle: u64 = fs::read_to_string(&self.path).ok()?.trim().parse().ok()?;
        let now = Stamp::now();
        let (before, then) = self.last.replace((idle, now))?;
        let passed = idle.checked_sub(before)?;
        self.counts |= passed > 0;
        if !self.counts {
            return None;
        }
        load_from_idle(passed, now.since(&then)?)
    }
}

impl Card {
    /// The load from the idle counters: the busier GT's, as a card that
    /// decodes a video is busy although its 3D engine is not.
    fn idle_load(&mut self) -> Option<f32> {
        self.idle
            .iter_mut()
            .filter_map(IdleCounter::load)
            .max_by(f32::total_cmp)
    }

    /// Look again at what can change while the card stays: whether it may
    /// sleep, and its hwmon chip, which the driver adds a moment after the
    /// card itself, and again under a new number when it is loaded anew.
    /// None of it wakes the card.
    fn refresh(&mut self, found: &Found) {
        self.runtime_pm = fs::read_to_string(&self.power_control).is_ok_and(|c| c.trim() == "auto");
        let mut kind = self.info.kind;
        if sysfs::hwmon_dir(&found.dir) != self.files.hwmon {
            let (vendor, driver) = (self.info.vendor, self.info.driver.as_deref());
            let soc = std::mem::take(&mut self.files);
            self.files = sysfs::find_files(&found.dir, found.pci.as_deref(), vendor, driver);
            self.files.devfreq = soc.devfreq;
            self.files.thermal_zones = soc.thermal_zones;
            self.idle = IdleCounter::all(&self.files);
            kind = discover::kind(found, vendor, &self.pci_vendor, driver, self.files.amd_apu);
        }
        let runtime_pm = self.runtime_pm;
        self.update_info(|info| {
            info.displays = found.displays.clone();
            info.sleeps_when_idle = runtime_pm;
            info.kind = kind;
        });
    }

    /// Replace the card's facts; the samples share them until they change.
    fn update_info(&mut self, change: impl FnOnce(&mut GpuInfo)) {
        let mut info = (*self.info).clone();
        change(&mut info);
        if info != *self.info {
            self.info = Arc::new(info);
        }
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

/// A card just found. `pci_db`: the text of pci.ids.
fn new_card(root: &SysRoot, found: &Found, driver: Option<String>, pci_db: &str) -> Card {
    let ids_dir = found.pci.as_ref().unwrap_or(&found.dir);
    let ids = PciIds::read(ids_dir);
    let vendor = GpuVendor::from_pci(&ids.vendor);
    let mut files = sysfs::find_files(&found.dir, found.pci.as_deref(), vendor, driver.as_deref());
    if found.pci.is_none() {
        sysfs::find_soc_files(root, &found.dir, &mut files);
    }
    let kind = discover::kind(found, vendor, &ids.vendor, driver.as_deref(), files.amd_apu);
    // NVML is opened on a tick, and only for a card that is awake;
    // until then the name comes from pci.ids.
    let name = pci::model_name(pci_db, &ids)
        .map(|model| with_vendor(vendor, &model))
        .or_else(|| sysfs::soc_name(&found.dir, driver.as_deref()))
        .unwrap_or_else(|| format!("{} Graphics", vendor.as_str()));
    let on_pci = found.pci.is_some() && !ids.vendor.is_empty();
    let pair = |a: &str, b: &str| (!a.is_empty() && !b.is_empty()).then(|| format!("{a}:{b}"));
    // A board made by the chip's maker has nothing to add.
    let board_vendor = (on_pci && ids.subsystem_vendor != ids.vendor)
        .then(|| pci::vendor_name(pci_db, &ids.subsystem_vendor))
        .flatten();
    let power = found.pci.as_ref().unwrap_or(&found.dir).join("power");
    let power_control = power.join("control");
    let runtime_pm = fs::read_to_string(&power_control).is_ok_and(|c| c.trim() == "auto");
    Card {
        nvidia: driver.as_deref() == Some("nvidia"),
        runtime_pm,
        power_control,
        pci_vendor: ids.vendor.clone(),
        runtime_status: power.join("runtime_status"),
        info: Arc::new(GpuInfo {
            id: found.id(),
            name,
            vendor,
            kind,
            driver,
            pci: found.pci.is_some(),
            nodes: found.nodes.clone(),
            displays: found.displays.clone(),
            sleeps_when_idle: runtime_pm,
            pci_ids: on_pci.then(|| pair(&ids.vendor, &ids.device)).flatten(),
            board_ids: on_pci
                .then(|| pair(&ids.subsystem_vendor, &ids.subsystem_device))
                .flatten(),
            board_vendor,
            specs: None,
        }),
        idle: IdleCounter::all(&files),
        files,
        nvml: None,
        nvml_seen: 0,
        last_nvml_usage: None,
        last_energy: None,
        sleep: SleepPolicy::default(),
        last_idle_tick: false,
    }
}

fn driver_of(found: &Found) -> Option<String> {
    // The DRM device's driver (virtio_gpu), else the PCI device's.
    [Some(&found.dir), found.pci.as_ref()]
        .into_iter()
        .flatten()
        .find_map(|dir| fs::read_link(dir.join("driver")).ok())
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
}

/// "AMD Radeon RX 580", without doubling a vendor the name already has.
fn with_vendor(vendor: GpuVendor, model: &str) -> String {
    let prefix = vendor.as_str();
    if vendor == GpuVendor::Other || model.starts_with(prefix) {
        model.to_owned()
    } else {
        format!("{prefix} {model}")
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

/// What every card's reading of one tick needs.
struct Tick<'a> {
    root: &'a SysRoot,
    started: Instant,
    /// NVML, while it is open.
    session: Option<&'a dyn NvmlSession>,
    nvml_missing: Missing,
    /// The processor's energy counters, when an Intel integrated card
    /// needs them.
    rapl: Option<rapl::Power>,
    kernel: Option<&'a str>,
    /// The cards with a crash dump waiting, by id.
    crashed: Vec<String>,
}

impl Card {
    fn is_intel_igpu(&self) -> bool {
        self.info.vendor == GpuVendor::Intel && self.info.kind == GpuKind::Integrated
    }

    /// Read the card for this tick, or say why not.
    fn sample(&mut self, asleep: bool, tick: &Tick) -> GpuDevice {
        if asleep {
            // Counters start over when it wakes.
            for idle in &mut self.idle {
                idle.last = None;
            }
            self.last_energy = None;
            self.sleep.asleep();
        }
        let rests_here = !self.nvidia && self.info.kind == GpuKind::Discrete;
        let resting = !asleep
            && rests_here
            && !self
                .sleep
                .read(tick.started, self.runtime_pm, self.last_idle_tick);
        if !asleep && self.info.specs.is_none() {
            self.read_specs(tick);
        }
        let (mut reading, load) = if asleep {
            (Reading::default(), Err(Missing::Asleep))
        } else if resting {
            (Reading::default(), Err(Missing::Resting))
        } else {
            let (reading, load) = self.read(tick);
            self.last_idle_tick = load.is_ok_and(|l| l < 0.01);
            (reading, load)
        };
        if let Some(energy) = reading.energy_j {
            let power = self.power_from_energy(energy);
            reading.power_w = reading.power_w.or(power);
        }
        let mut power_needs_root = false;
        let mut power_not_kept = false;
        if !asleep && self.is_intel_igpu() {
            let rapl = tick.rapl.as_ref();
            if reading.power_w.is_none() {
                reading.power_w = rapl.and_then(|p| p.zone_w("uncore"));
            }
            if reading.power_w.is_none() {
                power_needs_root = rapl.is_some_and(|p| p.needs_root);
                power_not_kept = rapl.is_some_and(|p| p.is_stuck("uncore"));
            }
            // It has no sensor of its own: it shares the processor's die,
            // so the package temperature is its temperature too.
            if reading.temps.is_empty() {
                reading.temps.extend(sysfs::cpu_package_temp(tick.root));
            }
        }
        GpuDevice {
            info: Arc::clone(&self.info),
            asleep,
            load,
            vram_used: reading.vram_used,
            vram_total: reading.vram_total,
            freq_mhz: reading.freq_mhz,
            max_freq_mhz: reading.max_freq_mhz,
            mem_freq_mhz: reading.mem_freq_mhz,
            mem_max_freq_mhz: reading.mem_max_freq_mhz,
            gtt_used: reading.gtt_used,
            memory_busy: reading.memory_busy,
            engines: reading.engines,
            temp_c: reading
                .temps
                .first()
                .and_then(|t| sysfs::celsius(t.celsius as i64)),
            temps: reading
                .temps
                .into_iter()
                .filter(|t| sysfs::celsius(t.celsius as i64).is_some())
                .collect(),
            crash_dump: tick.crashed.contains(&self.info.id),
            power_is_package: self.info.vendor == GpuVendor::Amd
                && self.info.kind == GpuKind::Integrated
                && reading.power_w.is_some(),
            power_w: reading.power_w,
            power_cap_w: reading.power_cap_w,
            energy_j: reading.energy_j,
            fans: reading.fans,
            voltage_mv: reading.voltage_mv,
            throttle: reading.throttle,
            perf_state: reading.perf_state,
            pcie: reading.pcie,
            pcie_rx_tx: reading.pcie_rx_tx,
            power_needs_root,
            power_not_kept,
        }
    }

    /// Once, while it is awake: versions, limits, the link.
    fn read_specs(&mut self, tick: &Tick) {
        let mut specs = match (tick.session, self.nvml) {
            (Some(session), Some(device)) => session.specs(device),
            _ if self.nvidia => return, // until NVML is open
            _ => sysfs::read_specs(&self.files),
        };
        if specs.driver_version.is_none() {
            specs.driver_version = if self.nvidia {
                fs::read_to_string(tick.root.sys_path("module/nvidia/version"))
                    .ok()
                    .map(|v| v.trim().to_owned())
            } else {
                tick.kernel.map(str::to_owned)
            };
        }
        self.update_info(|info| info.specs = Some(specs));
    }

    /// The values of a card that is awake, through NVML or from its files,
    /// and its load.
    fn read(&mut self, tick: &Tick) -> (Reading, Value<f32>) {
        if let (Some(session), Some(device)) = (tick.session, self.nvml) {
            let reading = session.read(device);
            self.last_nvml_usage = reading.usage;
            let load = if reading.lost {
                Err(Missing::Resetting)
            } else {
                reading.usage.ok_or(Missing::NotSupported)
            };
            return (reading, load);
        }
        if self.nvidia {
            // While NVML is closed: the card's files say nothing, and
            // reading them could keep it awake.
            return (Reading::default(), Err(tick.nvml_missing));
        }
        let reading = sysfs::read_files(&self.files);
        let load = match reading.usage {
            Some(usage) => Ok(usage),
            None if self.idle.is_empty() => Err(Missing::NotSupported),
            None => self.idle_load().ok_or(Missing::Measuring),
        };
        (reading, load)
    }

    /// Power from the energy counter, for cards that count energy instead
    /// (Intel's). A counter that went back (reset) gives nothing.
    fn power_from_energy(&mut self, energy: f64) -> Option<f32> {
        let now = Stamp::now();
        let (then_j, then) = self.last_energy.replace((energy, now))?;
        let secs = now.since(&then)?.as_secs_f64();
        let joules = energy - then_j;
        (secs > 0.1 && joules >= 0.0)
            .then(|| (joules / secs) as f32)
            .filter(|w| *w <= sysfs::POWER_MAX_W)
    }
}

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

    fn card(temps: Vec<Temp>) -> GpuDevice {
        let t = crate::SysRoot::at("/nonexistent");
        let found = Found {
            pci: None,
            dir: PathBuf::from("/nonexistent/gpu"),
            nodes: Vec::new(),
            displays: Vec::new(),
        };
        let tick = Tick {
            root: &t,
            started: Instant::now(),
            session: None,
            nvml_missing: Missing::Measuring,
            rapl: None,
            kernel: None,
            crashed: Vec::new(),
        };
        let mut device = new_card(&t, &found, None, "").sample(true, &tick);
        device.temps = temps;
        device
    }

    #[test]
    fn the_sensor_that_matters_most() {
        let temp = |label: &str, celsius, crit| Temp {
            label: label.into(),
            celsius,
            crit,
            emergency: None,
        };
        // The nearest to its limit, not the hottest.
        let limits = card(vec![
            temp("edge", 70.0, Some(100.0)),
            temp("mem", 90.0, Some(95.0)),
            temp("junction", 92.0, Some(110.0)),
        ]);
        assert_eq!(limits.hottest().unwrap().label, "mem");
        // Without limits the hottest, wherever it is in the list.
        let none = card(vec![
            temp("a", 40.0, None),
            temp("b", 80.0, None),
            temp("c", 50.0, None),
        ]);
        assert_eq!(none.hottest().unwrap().label, "b");
        assert!(card(Vec::new()).hottest().is_none());
    }

    #[test]
    fn vendor_is_named_once() {
        assert_eq!(
            with_vendor(GpuVendor::Amd, "Radeon RX 580"),
            "AMD Radeon RX 580"
        );
        assert_eq!(
            with_vendor(GpuVendor::Nvidia, "NVIDIA GeForce RTX 3060"),
            "NVIDIA GeForce RTX 3060"
        );
    }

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
