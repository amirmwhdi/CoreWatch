//! One graphics card: how it is found out what it is, and read on each tick.

use super::discover::{self, Found};
use super::nvml::NvmlSession;
use super::pci::{self, PciIds};
use super::sysfs::{self, load_from_idle, Files};
use super::{GpuDevice, GpuInfo, GpuKind, GpuVendor, Missing, Reading, SleepPolicy, Value};
use crate::helper::rapl;
use crate::stamp::Stamp;
use crate::SysRoot;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// A card between two ticks.
pub(super) struct Card {
    pub(super) info: Arc<GpuInfo>,
    /// Read through NVML (the proprietary NVIDIA driver).
    pub(super) nvidia: bool,
    /// The PCI vendor, for finding the card's kind again.
    pci_vendor: String,
    pub(super) runtime_status: PathBuf,
    /// `power/control`: `auto` when the card sleeps when unused. Power
    /// tools (TLP) change it with the charger, so it is read again.
    power_control: PathBuf,
    files: Files,
    /// The card's handle in the open NVML session.
    pub(super) nvml: Option<usize>,
    /// NVML's time of the last process sample read, for the next read.
    pub(super) nvml_seen: u64,
    /// The card sleeps when unused (`power/control` is `auto`).
    pub(super) runtime_pm: bool,
    /// The load NVML reported last tick, to know when the card is idle.
    pub(super) last_nvml_usage: Option<f32>,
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
    pub(super) fn refresh(&mut self, found: &Found) {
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
    pub(super) fn update_info(&mut self, change: impl FnOnce(&mut GpuInfo)) {
        let mut info = (*self.info).clone();
        change(&mut info);
        if info != *self.info {
            self.info = Arc::new(info);
        }
    }
}

/// A card just found. `pci_db`: the text of pci.ids.
pub(super) fn new_card(
    root: &SysRoot,
    found: &Found,
    driver: Option<String>,
    pci_db: &str,
) -> Card {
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

pub(super) fn driver_of(found: &Found) -> Option<String> {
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

/// What every card's reading of one tick needs.
pub(super) struct Tick<'a> {
    pub(super) root: &'a SysRoot,
    pub(super) started: Instant,
    /// NVML, while it is open.
    pub(super) session: Option<&'a dyn NvmlSession>,
    pub(super) nvml_missing: Missing,
    /// The processor's energy counters, when an Intel integrated card
    /// needs them.
    pub(super) rapl: Option<rapl::Power>,
    pub(super) kernel: Option<&'a str>,
    /// The cards with a crash dump waiting, by id.
    pub(super) crashed: Vec<String>,
}

impl Card {
    pub(super) fn is_intel_igpu(&self) -> bool {
        self.info.vendor == GpuVendor::Intel && self.info.kind == GpuKind::Integrated
    }

    /// Read the card for this tick, or say why not.
    pub(super) fn sample(&mut self, asleep: bool, tick: &Tick) -> GpuDevice {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::Temp;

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
}
