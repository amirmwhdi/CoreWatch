//! Sensors module: every sensor the kernel shows.
//! - hwmon chips (`/sys/class/hwmon`): temperatures, fan speeds, voltages,
//!   currents, power, humidity, and how hard each fan is told to spin;
//! - thermal zones that have no hwmon chip (`/sys/class/thermal`), and ACPI
//!   fans that report only a level (its cooling devices);
//! - IIO environment sensors (`/sys/bus/iio`): light, air temperature,
//!   humidity and pressure;
//! - a battery's own temperature (`/sys/class/power_supply`).
//!
//! Each `hwmonN` directory is one chip (the CPU's thermal sensor, an NVMe
//! drive, the motherboard's fan controller). Which files a chip has is found
//! once and kept, so a tick only reads the values themselves.
//!
//! Motherboard chips (nct67xx, it87) have more inputs than any board wires:
//! the unwired ones read a fixed nonsense value (−128, 0, 127 °C) and the
//! empty fan headers 0 RPM. [`plausible`] drops such temperatures, and a fan
//! is shown only once it has turned.
//!
//! Some sensors cost something to read: a drive answers with its SMART log,
//! a battery through the laptop's embedded controller. Those are read every
//! few seconds ([`slow`]), and what a graphics card's or a battery's own
//! page reads and shows itself is not read here a second time.

mod extra;
pub(crate) mod slow;

use crate::{CollectError, Collector, Snapshot, SysRoot};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Chips are rarely added (a USB drive with a sensor); look for new ones once
/// every this many ticks.
pub const RESCAN_EVERY: u32 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ChipKind {
    Cpu,
    Gpu,
    Storage,
    Board,
    /// Liquid coolers and fan hubs (nzxt, corsair, aquacomputer).
    Cooling,
    /// Memory modules' own sensors (DDR4 jc42, DDR5 spd5118).
    Memory,
    /// Power supplies that report (corsair-psu, nzxt-smart).
    PowerSupply,
    Network,
    Battery,
    /// Sensors of the surroundings: ambient light, air temperature,
    /// humidity and pressure (IIO).
    Ambient,
    Other,
}

/// The page a sensor belongs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Home {
    Cpu,
    Gpu,
    Disk,
    Network,
    Battery,
    /// Everything else: motherboard, case fans, ACPI zones.
    Sensors,
}

/// Whether a chip's page shows a measure of `kind` itself (see
/// [`Chip::measure_shown_by_page`]).
fn page_shows(chip: ChipKind, driver: &str, kind: MeasureKind) -> bool {
    match chip {
        ChipKind::Gpu => matches!(kind, MeasureKind::Power | MeasureKind::FanControl),
        ChipKind::Battery => driver.starts_with("BAT"),
        _ => false,
    }
}

impl Chip {
    /// Whether temperature `index` is one the chip's page already shows on
    /// its own: every sensor of a graphics card on its Graphics page, and
    /// `temp1` of a drive on its Disks entry.
    pub fn shown_by_page(&self, index: u32) -> bool {
        match self.kind {
            ChipKind::Gpu => true,
            ChipKind::Storage => index == 1,
            _ => false,
        }
    }

    /// Whether fan `index` is one the chip's page already shows: every fan
    /// of a graphics card on its Graphics page.
    pub fn fan_shown_by_page(&self, _index: u32) -> bool {
        self.kind == ChipKind::Gpu
    }

    /// Whether a measure of `kind` is one the chip's page already shows: a
    /// graphics card's power and fan control on its Graphics page, a
    /// battery's voltage, current and power on the Battery page.
    pub fn measure_shown_by_page(&self, kind: MeasureKind) -> bool {
        page_shows(self.kind, &self.driver, kind)
    }

    /// Where the sensor with `label` on this chip belongs. A motherboard
    /// sensor labeled for the processor (`CPU_FAN`, `CPUTIN`) goes with the
    /// processor.
    pub fn home(&self, label: Option<&str>) -> Home {
        match self.kind {
            ChipKind::Cpu => Home::Cpu,
            ChipKind::Gpu => Home::Gpu,
            ChipKind::Storage => Home::Disk,
            ChipKind::Network => Home::Network,
            ChipKind::Battery => Home::Battery,
            ChipKind::Board
            | ChipKind::Ambient
            | ChipKind::Cooling
            | ChipKind::Memory
            | ChipKind::PowerSupply
            | ChipKind::Other => {
                let cpu = label.is_some_and(|l| l.to_ascii_lowercase().starts_with("cpu"));
                if cpu {
                    Home::Cpu
                } else {
                    Home::Sensors
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Temperature {
    /// The driver's label (`"Tctl"`, `"Package id 0"`, `"Composite"`), or
    /// `None` when it gives none.
    pub label: Option<String>,
    /// The `N` of the driver's `tempN_input`.
    pub index: u32,
    pub celsius: f32,
    /// The temperature the chip calls critical, when it reports one.
    pub critical: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fan {
    pub label: Option<String>,
    /// The `N` of the driver's `fanN_input`.
    pub index: u32,
    pub rpm: u32,
}

/// What a [`Measure`] is, and so its unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MeasureKind {
    /// Volts.
    Voltage,
    /// Amperes.
    Current,
    /// Watts.
    Power,
    /// Relative humidity, percent.
    Humidity,
    /// How hard a fan is told to spin (PWM duty, or an ACPI fan's level),
    /// percent.
    FanControl,
    /// Ambient light, lux.
    Light,
    /// Air pressure, hectopascals.
    Pressure,
}

/// A reading other than a temperature or a fan speed.
#[derive(Debug, Clone, PartialEq)]
pub struct Measure {
    pub kind: MeasureKind,
    pub label: Option<String>,
    /// The `N` of the driver's `inN_input`, `pwmN`...
    pub index: u32,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chip {
    /// The hwmon driver name, e.g. `"k10temp"`, `"nvme"`, `"nct6798"`.
    pub driver: String,
    pub kind: ChipKind,
    /// Model of the device the chip belongs to (an NVMe or SATA drive).
    pub model: Option<String>,
    pub temperatures: Vec<Temperature>,
    pub fans: Vec<Fan>,
    /// Voltages, currents, power, humidity, fan control, light, pressure.
    pub measures: Vec<Measure>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SensorSample {
    /// Sorted by kind (CPU first), then by driver name.
    pub chips: Vec<Chip>,
}

impl SensorSample {
    /// The processor temperature: a chip's die or package sensor when the
    /// driver labels one, otherwise its first sensor; the hottest of them
    /// on a computer with several processors, or with a sensor for each
    /// cluster (ARM big.LITTLE zones). Without a processor chip, a
    /// motherboard sensor labeled for the processor (`CPUTIN`,
    /// `CPU Temperature`).
    ///
    /// `Tdie` comes before `Tctl`: on some Ryzen and Threadripper models
    /// `Tctl` is the die temperature plus 10 to 27 °C, an offset for the fan
    /// curve, and only `Tdie` is the real one.
    pub fn cpu_celsius(&self) -> Option<f32> {
        // The second processor's package is "Package id 1".
        let preferred = ["Tdie", "Tctl", "Package"];
        let whole = |temps: &[Temperature]| {
            preferred.iter().find_map(|p| {
                temps
                    .iter()
                    .find(|t| t.label.as_deref().is_some_and(|l| l.starts_with(p)))
                    .map(|t| t.celsius)
            })
        };
        let processors = || self.chips.iter().filter(|c| c.kind == ChipKind::Cpu);
        let hottest = |temps: &mut dyn Iterator<Item = f32>| temps.max_by(f32::total_cmp);
        hottest(&mut processors().filter_map(|c| whole(&c.temperatures)))
            .or_else(|| {
                hottest(&mut processors().filter_map(|c| Some(c.temperatures.first()?.celsius)))
            })
            .or_else(|| {
                self.chips
                    .iter()
                    .flat_map(|c| c.temperatures.iter().map(move |t| (c, t)))
                    .find(|(c, t)| c.home(t.label.as_deref()) == Home::Cpu)
                    .map(|(_, t)| t.celsius)
            })
    }

    /// The highest temperature of any sensor.
    pub fn hottest_celsius(&self) -> Option<f32> {
        self.chips
            .iter()
            .flat_map(|c| &c.temperatures)
            .map(|t| t.celsius)
            .max_by(f32::total_cmp)
    }
}

/// The files of one sensor, found once.
#[derive(Debug, Clone)]
struct Input {
    label: Option<String>,
    index: u32,
    path: PathBuf,
    critical: Option<f32>,
    /// A fan: whether it has ever turned since TuxVitals started.
    turned: bool,
    /// What the file's thousandths are multiplied by: 1, or 100 for a
    /// battery's tenths of a degree.
    scale: f32,
}

/// The file of one [`Measure`], found once: its value is
/// `(number in the file + offset) × scale`.
#[derive(Debug, Clone)]
struct MeasureInput {
    kind: MeasureKind,
    label: Option<String>,
    index: u32,
    path: PathBuf,
    scale: f64,
    offset: f64,
    /// A fan control: the fan it drives (`pwmN` drives `fanN`), shown only
    /// while that fan is.
    fan: Option<u32>,
}

/// The highest temperature a motherboard, cooler or memory sensor can
/// truly read; above it is an unwired input.
const BOARD_MAX_C: f32 = 125.0;

/// The highest any sensor can truly read (a GPU hotspot, a CPU at its
/// limit is near 110 °C).
const MAX_C: f32 = 150.0;

/// Fans spin below this; 65535 and the like mean "no fan".
const FAN_MAX_RPM: i64 = 30_000;

/// Whether `celsius` from a chip of `kind` can be a real reading: not an
/// unwired input's fixed value (−128, −55, 0, 127, 255 °C).
pub fn plausible(kind: ChipKind, celsius: f32) -> bool {
    let max = match kind {
        ChipKind::Board | ChipKind::Cooling | ChipKind::Memory | ChipKind::PowerSupply => {
            BOARD_MAX_C - 0.5
        }
        _ => MAX_C,
    };
    // A chip TuxVitals does not know may be a motherboard's all the same:
    // 127 and 127.5 °C are its unwired inputs.
    if kind == ChipKind::Other && (126.9..=128.0).contains(&celsius) {
        return false;
    }
    // Exactly 0 is an unwired input or a sensor not read yet; nothing
    // inside a running computer is at or below freezing.
    celsius > 0.5 && celsius <= max
}

#[derive(Debug, Clone)]
struct ChipPlan {
    /// The chip's directory, which identifies it across rescans: under its
    /// device, not `class/hwmon/hwmonN`, a number that goes to another chip
    /// when drivers are loaded again.
    path: PathBuf,
    driver: String,
    kind: ChipKind,
    model: Option<String>,
    temps: Vec<Input>,
    fans: Vec<Input>,
    measures: Vec<MeasureInput>,
    /// How often its temperatures and measures are read; zero: every tick.
    every: Duration,
}

pub struct SensorCollector {
    plan: Vec<ChipPlan>,
    /// The names in `class/hwmon` at the last scan.
    listed: BTreeSet<OsString>,
    rescan_countdown: u32,
}

/// The names of the hwmon chips there are now.
fn listing(root: &SysRoot) -> BTreeSet<OsString> {
    fs::read_dir(root.sys_path("class/hwmon"))
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default()
}

impl SensorCollector {
    /// Fails when there is no hwmon chip at all, which disables the module.
    pub fn new(root: &SysRoot) -> Result<Self, CollectError> {
        let listed = listing(root);
        let plan = scan(root)?;
        if plan.is_empty() {
            return Err(CollectError::Io {
                path: root.sys_path("class/hwmon"),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "no sensors"),
            });
        }
        Ok(Self {
            plan,
            listed,
            rescan_countdown: RESCAN_EVERY,
        })
    }
}

impl Collector for SensorCollector {
    fn name(&self) -> &'static str {
        "sensors"
    }

    fn collect(&mut self, root: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
        // A chip that came or went shows in the listing at once; a chip that
        // changed under the same number only in a scan.
        let listed = listing(root);
        if self.rescan_countdown == 0 || listed != self.listed {
            self.listed = listed;
            // A failed rescan keeps the chips already known, and what was
            // learned about their fans.
            if let Ok(mut plan) = scan(root) {
                for chip in &mut plan {
                    let Some(old) = self.plan.iter().find(|o| o.path == chip.path) else {
                        continue;
                    };
                    for fan in &mut chip.fans {
                        fan.turned |= old.fans.iter().any(|f| f.path == fan.path && f.turned);
                    }
                }
                self.plan = plan;
            }
            self.rescan_countdown = RESCAN_EVERY;
        }
        self.rescan_countdown -= 1;

        let chips = self
            .plan
            .iter_mut()
            .map(|chip| Chip {
                driver: chip.driver.clone(),
                kind: chip.kind,
                model: chip.model.clone(),
                // A sensor that fails this tick (a drive asleep) is left
                // out, and so is a value no sensor can read.
                temperatures: chip
                    .temps
                    .iter()
                    .filter_map(|t| {
                        let celsius = slow::milli(&t.path, chip.every)? * t.scale;
                        plausible(chip.kind, celsius).then(|| Temperature {
                            label: t.label.clone(),
                            index: t.index,
                            celsius,
                            critical: t.critical,
                        })
                    })
                    .collect(),
                // A fan that has never turned is an empty header.
                fans: chip
                    .fans
                    .iter_mut()
                    .filter_map(|f| {
                        let rpm = read_number(&f.path).filter(|r| (0..FAN_MAX_RPM).contains(r))?;
                        f.turned |= rpm > 0;
                        f.turned.then(|| Fan {
                            label: f.label.clone(),
                            index: f.index,
                            rpm: u32::try_from(rpm).unwrap_or(0),
                        })
                    })
                    .collect(),
                measures: Vec::new(),
            })
            .collect::<Vec<_>>();
        let chips = chips
            .into_iter()
            .zip(&self.plan)
            .map(|(mut c, plan)| {
                let fans: Vec<u32> = c.fans.iter().map(|f| f.index).collect();
                c.measures = plan
                    .measures
                    .iter()
                    // A fan's control shows while the fan does.
                    .filter(|m| m.fan.is_none_or(|n| fans.contains(&n)))
                    .filter_map(|m| {
                        let raw = slow::text(&m.path, plan.every)?.parse::<f64>().ok()?;
                        let value = (raw + m.offset) * m.scale;
                        plausible_measure(c.kind, m.kind, value).then(|| Measure {
                            kind: m.kind,
                            label: m.label.clone(),
                            index: m.index,
                            value,
                        })
                    })
                    .collect();
                // A USB-C port with nothing plugged in reads 0 V, which is
                // left out, and 0 A: leave the current out too, rather than
                // show a port's current with no voltage.
                if c.driver.starts_with("ucsi_source_psy")
                    && !c.measures.iter().any(|m| m.kind == MeasureKind::Voltage)
                {
                    c.measures.clear();
                }
                c
            })
            .filter(|c| !c.temperatures.is_empty() || !c.fans.is_empty() || !c.measures.is_empty())
            .collect();
        out.sensors = Some(SensorSample { chips });
        Ok(())
    }
}

/// Every chip with something to show that no page reads by itself.
fn scan(root: &SysRoot) -> Result<Vec<ChipPlan>, CollectError> {
    let dir = root.sys_path("class/hwmon");
    let entries = fs::read_dir(&dir).map_err(|source| CollectError::Io {
        path: dir.clone(),
        source,
    })?;
    let mut chips: Vec<ChipPlan> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter_map(|path| scan_chip(&path.canonicalize().unwrap_or(path)))
        .collect();
    chips.extend(extra::scan(
        root,
        &chips.iter().map(|c| c.driver.clone()).collect::<Vec<_>>(),
    ));
    let zones = scan_zones(root);
    let hwmon: Vec<String> = chips.iter().map(|c| c.driver.clone()).collect();
    chips.extend(
        zones
            .into_iter()
            .filter(|z| !zone_repeats(&z.driver, &hwmon)),
    );
    for chip in &mut chips {
        leave_to_its_page(chip);
    }
    chips.retain(|c| !(c.temps.is_empty() && c.fans.is_empty() && c.measures.is_empty()));
    chips.sort_by(|a, b| (a.kind, &a.driver).cmp(&(b.kind, &b.driver)));
    Ok(chips)
}

/// Drop what the graphics and battery collectors read themselves. Besides
/// costing twice, it would undo their care: any read of a graphics card's
/// files wakes it or restarts the wait before it sleeps, so a card that may
/// sleep (`power/control` is `auto`) is not touched here at all.
fn leave_to_its_page(chip: &mut ChipPlan) {
    if chip.kind == ChipKind::Gpu {
        chip.temps.clear();
        chip.fans.clear();
        let may_sleep = read_trimmed(&chip.path.join("device/power/control"));
        if may_sleep.as_deref() == Some("auto") {
            chip.measures.clear();
        }
    }
    chip.measures
        .retain(|m| !page_shows(chip.kind, &chip.driver, m.kind));
}

/// How often a chip's values are read (see [`slow`]).
fn read_every(kind: ChipKind, driver: &str) -> Duration {
    match kind {
        ChipKind::Storage => slow::drive(driver),
        // Not a USB-C port, which is a battery chip here too.
        ChipKind::Battery if driver.starts_with("BAT") => slow::BATTERY,
        ChipKind::Ambient => slow::AMBIENT,
        _ => Duration::ZERO,
    }
}

fn scan_chip(dir: &Path) -> Option<ChipPlan> {
    let driver = read_trimmed(&dir.join("name"))?;
    let mut temps = Vec::new();
    let mut fans = Vec::new();
    let mut measures = Vec::new();
    let files: Vec<String> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    let mut names: Vec<String> = files
        .iter()
        .filter(|n| n.ends_with("_input") || is_power_average(n, &files))
        .cloned()
        .collect();
    // temp2 before temp10.
    names.sort_by_key(|n| {
        let digits: String = n.chars().filter(char::is_ascii_digit).collect();
        (n.chars().next(), digits.parse::<u32>().unwrap_or(0))
    });
    for name in names {
        let base = name.trim_end_matches("_input").trim_end_matches("_average");
        let index = base
            .trim_start_matches(|c: char| c.is_ascii_alphabetic())
            .parse()
            .unwrap_or(0);
        let input = Input {
            index,
            label: read_trimmed(&dir.join(format!("{base}_label"))).filter(|l| !l.is_empty()),
            path: dir.join(&name),
            critical: read_milli(&dir.join(format!("{base}_crit")))
                .filter(|c| *c > 0.0 && *c < 200.0),
            turned: false,
            scale: 1.0,
        };
        // hwmon's units: millivolts, milliamperes, microwatts, and
        // thousandths of a percent of humidity.
        let measure = |kind, scale| MeasureInput {
            kind,
            label: input.label.clone(),
            index,
            path: input.path.clone(),
            scale,
            offset: 0.0,
            fan: None,
        };
        if base.starts_with("temp") {
            temps.push(input);
        } else if base.starts_with("fan") {
            fans.push(input);
        } else if base.starts_with("in") {
            measures.push(measure(MeasureKind::Voltage, 1e-3));
        } else if base.starts_with("curr") {
            measures.push(measure(MeasureKind::Current, 1e-3));
        } else if base.starts_with("power") {
            measures.push(measure(MeasureKind::Power, 1e-6));
        } else if base.starts_with("humidity") {
            measures.push(measure(MeasureKind::Humidity, 1e-3));
        }
    }
    // How hard each fan is told to spin: pwmN from 0 to 255, for fanN.
    // Only where the fan is set to be controlled (pwmN_enable 1 or more,
    // or no such file).
    for name in &files {
        let Some(n) = name.strip_prefix("pwm").and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let enable = read_number(&dir.join(format!("pwm{n}_enable")));
        if enable == Some(0) {
            continue;
        }
        measures.push(MeasureInput {
            kind: MeasureKind::FanControl,
            label: read_trimmed(&dir.join(format!("fan{n}_label"))).filter(|l| !l.is_empty()),
            index: n,
            path: dir.join(name),
            scale: 100.0 / 255.0,
            offset: 0.0,
            fan: Some(n),
        });
    }
    measures.sort_by_key(|m| (m.kind, m.index));
    if temps.is_empty() && fans.is_empty() && measures.is_empty() {
        return None;
    }
    let kind = chip_kind(&driver);
    let model = (kind == ChipKind::Storage)
        .then(|| read_trimmed(&dir.join("device/model")))
        .flatten()
        .filter(|m| !m.is_empty());
    Some(ChipPlan {
        path: dir.to_path_buf(),
        every: read_every(kind, &driver),
        driver,
        kind,
        model,
        temps,
        fans,
        measures,
    })
}

/// `powerN_average` where the chip has no `powerN_input` (amdgpu, many
/// power meters report only the average).
fn is_power_average(name: &str, files: &[String]) -> bool {
    name.strip_suffix("_average").is_some_and(|base| {
        base.starts_with("power")
            && base[5..].bytes().all(|b| b.is_ascii_digit())
            && !files.iter().any(|f| *f == format!("{base}_input"))
    })
}

/// Whether a measure can be a real reading, not an unwired input's fixed
/// value or a failed read.
pub fn plausible_measure(chip: ChipKind, kind: MeasureKind, value: f64) -> bool {
    if !value.is_finite() {
        return false;
    }
    match kind {
        // Unwired motherboard inputs read 0 V; mains through a power supply
        // reads up to 250 V.
        MeasureKind::Voltage => {
            let max = if chip == ChipKind::PowerSupply {
                300.0
            } else {
                60.0
            };
            value > 0.01 && value < max
        }
        MeasureKind::Current => (0.0..200.0).contains(&value),
        MeasureKind::Power => (0.0..5000.0).contains(&value),
        MeasureKind::Humidity | MeasureKind::FanControl => (0.0..=100.0).contains(&value),
        MeasureKind::Light => (0.0..200_000.0).contains(&value),
        // 300 to 1100 hPa covers every place on Earth people live.
        MeasureKind::Pressure => (300.0..1100.0).contains(&value),
    }
}

/// Thermal zones that show nothing a hwmon chip does not already show, or
/// nothing at all, on Intel machines:
/// - `x86_pkg_temp`, and DPTF's `TCPU`, `TCPU_PCI` and `B0D4`, read the
///   processor package's own sensor, which coretemp shows as "Package id 0";
/// - DPTF's `INT3400 Thermal` is its manager's zone, with no sensor behind
///   it (it reads a fixed 20 °C).
fn zone_repeats(kind: &str, hwmon: &[String]) -> bool {
    match kind {
        "INT3400 Thermal" => true,
        "x86_pkg_temp" | "TCPU" | "TCPU_PCI" | "B0D4" => hwmon.iter().any(|d| d == "coretemp"),
        _ => false,
    }
}

/// The thermal zones with no hwmon chip of their own (`x86_pkg_temp`, many
/// ARM boards' zones), one chip each, named after the zone's type. A zone
/// that registered a hwmon chip has a `hwmonN` directory and is read there.
fn scan_zones(root: &SysRoot) -> Vec<ChipPlan> {
    let Ok(entries) = fs::read_dir(root.sys_path("class/thermal")) else {
        return Vec::new();
    };
    let mut zones: Vec<ChipPlan> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("thermal_zone"))
        .filter_map(|e| {
            let dir = e.path();
            let has_hwmon = fs::read_dir(&dir)
                .ok()?
                .flatten()
                .any(|f| f.file_name().to_string_lossy().starts_with("hwmon"));
            if has_hwmon || !dir.join("temp").exists() {
                return None;
            }
            let driver = read_trimmed(&dir.join("type"))?;
            Some(ChipPlan {
                path: dir.clone(),
                kind: chip_kind(&driver),
                every: Duration::ZERO,
                driver,
                model: None,
                temps: vec![Input {
                    label: None,
                    index: 1,
                    path: dir.join("temp"),
                    critical: None,
                    turned: false,
                    scale: 1.0,
                }],
                fans: Vec::new(),
                measures: Vec::new(),
            })
        })
        .collect();
    zones.sort_by(|a, b| a.path.cmp(&b.path));
    zones
}

/// What a hwmon driver (or thermal zone type) measures, from its name.
pub fn chip_kind(driver: &str) -> ChipKind {
    let lower = driver.to_ascii_lowercase();
    match driver {
        "k10temp" | "k8temp" | "coretemp" | "zenpower" | "cpu_thermal" | "cpu-thermal"
        | "soc_thermal" | "soc-thermal" | "via_cputemp" | "x86_pkg_temp" | "cpu_temp" => {
            ChipKind::Cpu
        }
        // Thermal zones named for the processor on ARM boards: cpu0_thermal,
        // cpuss0-thermal (Qualcomm), bigcore0_thermal (RK3588), cpu-little.
        _ if (lower.starts_with("cpu")
            || lower.contains("core")
            || lower.starts_with("cluster"))
            && !lower.contains("gpu") =>
        {
            ChipKind::Cpu
        }
        d if d.starts_with("jc42") || d.starts_with("spd5118") || d.starts_with("ee1004") => {
            ChipKind::Memory
        }
        d if d.starts_with("nzxt")
            || d.starts_with("corsaircpro")
            || d.starts_with("corsair_cpro")
            || d.starts_with("kraken")
            || d.starts_with("aquacomputer")
            || d.starts_with("d5next")
            || d.starts_with("hydro")
            || d == "asus_rog_ryujin" =>
        {
            ChipKind::Cooling
        }
        d if d.starts_with("corsairpsu") || d.starts_with("corsair-psu") || d.contains("psu") => {
            ChipKind::PowerSupply
        }
        "amdgpu" | "radeon" | "nouveau" | "i915" | "xe" | "gpu_thermal" | "gpu-thermal" => {
            ChipKind::Gpu
        }
        "nvme" | "drivetemp" => ChipKind::Storage,
        // Intel DPTF's sensors on the motherboard (thermistors the laptop's
        // maker placed: near the charger, the memory, the case), SEN1, SEN2...
        // and named ones for the case (skin), memory, ambient air, charger.
        d if d
            .strip_prefix("SEN")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            || matches!(
                d,
                "TSKN" | "TMEM" | "TAMB" | "TCHG" | "TPWR" | "TVR" | "CHRG"
            ) =>
        {
            ChipKind::Board
        }
        d if d.starts_with("iwlwifi") || d.starts_with("mt79") || d.starts_with("ath") => {
            ChipKind::Network
        }
        d if d.starts_with("nct")
            // The it87 driver names its chips it8603, it8728...
            || d.starts_with("it8")
            // Winbond, Fintek, SMSC, Analog Devices, VIA and National
            // chips of older and industrial boards.
            || d.starts_with("w83")
            || d.starts_with("f71")
            || d.starts_with("f75")
            || d.starts_with("f81")
            || d.starts_with("sch5")
            || d.starts_with("sch311")
            || d.starts_with("smsc47")
            || d.starts_with("dme1737")
            || d.starts_with("adt74")
            || d.starts_with("vt1211")
            || d.starts_with("vt8231")
            || d.starts_with("pc87")
            || matches!(d, "lm78" | "lm79" | "lm85" | "lm87" | "lm93" | "lm96000")
            || d.starts_with("gigabyte_wmi")
            || d.starts_with("asus")
            || d.starts_with("thinkpad")
            || d.starts_with("dell")
            || d == "acpitz"
            || d == "applesmc"
            || d == "pch_cannonlake"
            || d.starts_with("pch_") =>
        {
            ChipKind::Board
        }
        d if d.starts_with("BAT") || d == "battery" => ChipKind::Battery,
        // USB-C ports' power delivery (UCSI): what the charger supplies.
        d if d.starts_with("ucsi_source_psy") => ChipKind::Battery,
        _ => ChipKind::Other,
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

fn read_number(path: &Path) -> Option<i64> {
    read_trimmed(path)?.parse().ok()
}

/// hwmon temperatures are in millidegrees Celsius.
fn read_milli(path: &Path) -> Option<f32> {
    read_number(path).map(|v| v as f32 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drivers_map_to_kinds() {
        assert_eq!(chip_kind("k10temp"), ChipKind::Cpu);
        assert_eq!(chip_kind("coretemp"), ChipKind::Cpu);
        assert_eq!(chip_kind("nvme"), ChipKind::Storage);
        assert_eq!(chip_kind("nct6798"), ChipKind::Board);
        assert_eq!(chip_kind("iwlwifi_1"), ChipKind::Network);
        assert_eq!(chip_kind("BAT0"), ChipKind::Battery);
        assert_eq!(chip_kind("acpi_fan"), ChipKind::Other);
        assert_eq!(chip_kind("x86_pkg_temp"), ChipKind::Cpu);
        assert_eq!(chip_kind("bigcore0_thermal"), ChipKind::Cpu);
        assert_eq!(chip_kind("cpuss0-thermal"), ChipKind::Cpu);
        assert_eq!(chip_kind("gpu_thermal"), ChipKind::Gpu);
        assert_eq!(chip_kind("spd5118"), ChipKind::Memory);
        assert_eq!(chip_kind("nzxtsmart2"), ChipKind::Cooling);
        assert_eq!(chip_kind("corsairpsu"), ChipKind::PowerSupply);
    }

    #[test]
    fn older_motherboards_chips_are_motherboards() {
        for driver in [
            "it8728",
            "w83627ehf",
            "f71882fg",
            "sch5636",
            "lm78",
            "gigabyte_wmi",
        ] {
            assert_eq!(chip_kind(driver), ChipKind::Board, "{driver}");
        }
        // An unwired input on a chip nobody listed.
        assert!(!plausible(ChipKind::Other, 127.0));
        assert!(plausible(ChipKind::Other, 90.0));
    }

    #[test]
    fn the_hotter_of_two_processors() {
        let chip = |label: &str, celsius| Chip {
            driver: String::from("coretemp"),
            kind: ChipKind::Cpu,
            model: None,
            temperatures: vec![Temperature {
                label: Some(label.into()),
                index: 1,
                celsius,
                critical: None,
            }],
            fans: vec![],
            measures: vec![],
        };
        let sample = SensorSample {
            chips: vec![chip("Package id 0", 40.0), chip("Package id 1", 95.0)],
        };
        assert_eq!(sample.cpu_celsius(), Some(95.0));
    }

    #[test]
    fn nonsense_temperatures_are_dropped() {
        for bogus in [-128.0, -55.0, 0.0, 127.0, 255.0] {
            assert!(!plausible(ChipKind::Board, bogus), "{bogus}");
        }
        assert!(plausible(ChipKind::Board, 34.0));
        assert!(plausible(ChipKind::Gpu, 105.0));
        assert!(!plausible(ChipKind::Gpu, 200.0));
    }

    #[test]
    fn tdie_before_tctl_and_a_board_sensor_without_a_cpu_chip() {
        let t = |label: &str, celsius| Temperature {
            label: Some(label.into()),
            index: 1,
            celsius,
            critical: None,
        };
        let chip = |driver: &str, temps| Chip {
            driver: String::from(driver),
            kind: chip_kind(driver),
            model: None,
            temperatures: temps,
            fans: vec![],
            measures: vec![],
        };
        let ryzen = SensorSample {
            chips: vec![chip("k10temp", vec![t("Tctl", 72.0), t("Tdie", 52.0)])],
        };
        assert_eq!(ryzen.cpu_celsius(), Some(52.0));
        let board_only = SensorSample {
            chips: vec![chip("nct6798", vec![t("SYSTIN", 30.0), t("CPUTIN", 45.0)])],
        };
        assert_eq!(board_only.cpu_celsius(), Some(45.0));
        let arm = SensorSample {
            chips: vec![
                chip("bigcore0_thermal", vec![t("x", 60.0)]),
                chip("littlecore_thermal", vec![t("x", 50.0)]),
            ],
        };
        assert_eq!(arm.cpu_celsius(), Some(60.0));
    }

    #[test]
    fn sensors_go_to_their_pages() {
        let chip = |driver: &str| Chip {
            driver: driver.into(),
            kind: chip_kind(driver),
            model: None,
            temperatures: vec![],
            fans: vec![],
            measures: vec![],
        };
        assert_eq!(chip("k10temp").home(Some("Tctl")), Home::Cpu);
        assert_eq!(chip("nvme").home(Some("Composite")), Home::Disk);
        assert_eq!(chip("nct6798").home(Some("CPU_FAN")), Home::Cpu);
        assert_eq!(chip("nct6798").home(Some("SYSTIN")), Home::Sensors);
        assert_eq!(chip("nct6798").home(None), Home::Sensors);
        // The Graphics and Disks pages show temp1 themselves.
        assert!(chip("amdgpu").shown_by_page(1));
        assert!(chip("amdgpu").shown_by_page(2));
        assert!(chip("nvme").shown_by_page(1));
        assert!(!chip("k10temp").shown_by_page(1));
        assert!(chip("amdgpu").fan_shown_by_page(1));
        assert!(!chip("nct6798").fan_shown_by_page(1));
    }

    #[test]
    fn cpu_temperature_prefers_the_package_sensor() {
        let t = |label: &str, celsius| Temperature {
            label: Some(label.into()),
            index: 1,
            celsius,
            critical: None,
        };
        let sample = SensorSample {
            chips: vec![Chip {
                driver: "coretemp".into(),
                kind: ChipKind::Cpu,
                model: None,
                temperatures: vec![t("Core 0", 50.0), t("Package id 0", 55.0)],
                fans: vec![],
                measures: vec![],
            }],
        };
        assert_eq!(sample.cpu_celsius(), Some(55.0));
        assert_eq!(sample.hottest_celsius(), Some(55.0));
    }
}
