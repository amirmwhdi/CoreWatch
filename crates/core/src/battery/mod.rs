//! Battery and power supply module: capacity, charging state, health, rate, and time remaining.

use crate::{CollectError, Collector, Snapshot, SysRoot};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatteryState {
    Charging,
    Discharging,
    NotCharging,
    Full,
    Unknown,
}

impl BatteryState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Charging => "Charging",
            Self::Discharging => "Discharging",
            Self::NotCharging => "Not Charging",
            Self::Full => "Full",
            Self::Unknown => "Unknown",
        }
    }
}

impl std::str::FromStr for BatteryState {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s.trim().to_lowercase().as_str() {
            "charging" => Self::Charging,
            "discharging" => Self::Discharging,
            "not charging" => Self::NotCharging,
            "full" => Self::Full,
            _ => Self::Unknown,
        })
    }
}

/// One physical battery, or several taken together ([`BatterySample::combined`]).
#[derive(Debug, Clone, PartialEq)]
pub struct BatteryDevice {
    pub name: String,
    pub model: String,
    /// The chemistry the driver reports (`Li-ion`, `Li-poly`); `None` when
    /// it reports none.
    pub technology: Option<String>,
    pub state: BatteryState,
    /// Percentage in 0.0..=1.0.
    pub capacity: f32,
    /// Current energy in Watt-hours (Wh).
    pub energy_wh: Option<f64>,
    /// Full charge energy in Watt-hours (Wh).
    pub energy_full_wh: Option<f64>,
    /// Design capacity energy in Watt-hours (Wh).
    pub energy_design_wh: Option<f64>,
    /// Battery health: energy_full / energy_design in 0.0..=1.0.
    pub health: Option<f32>,
    /// Charge or discharge rate in Watts (W), smoothed over the last
    /// readings so the time remaining does not jump.
    pub power_w: Option<f64>,
    /// Voltage in Volts (V).
    pub voltage_v: Option<f64>,
    /// Estimated time to empty (if discharging) or full (if charging) in seconds.
    pub time_remaining_secs: Option<u64>,
    /// Charge cycles.
    pub cycle_count: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BatterySample {
    pub ac_online: Option<bool>,
    pub batteries: Vec<BatteryDevice>,
}

impl BatterySample {
    /// The batteries as one: what the laptop runs on. With two (ThinkPads
    /// with a second battery) the charge is weighted by energy, the rates
    /// add up, and the state is the one that matters most (charging, then
    /// discharging).
    pub fn combined(&self) -> Option<BatteryDevice> {
        match self.batteries.as_slice() {
            [] => None,
            [one] => Some(one.clone()),
            all => {
                let sum = |f: fn(&BatteryDevice) -> Option<f64>| -> Option<f64> {
                    all.iter().map(f).sum()
                };
                let energy_wh = sum(|b| b.energy_wh);
                let energy_full_wh = sum(|b| b.energy_full_wh);
                let energy_design_wh = sum(|b| b.energy_design_wh);
                let capacity = match (energy_wh, energy_full_wh) {
                    (Some(now), Some(full)) if full > 0.0 => (now / full).clamp(0.0, 1.0) as f32,
                    _ => all.iter().map(|b| b.capacity).sum::<f32>() / all.len() as f32,
                };
                let state = [
                    BatteryState::Charging,
                    BatteryState::Discharging,
                    BatteryState::NotCharging,
                    BatteryState::Full,
                ]
                .into_iter()
                .find(|s| all.iter().any(|b| b.state == *s))
                .unwrap_or(BatteryState::Unknown);
                let power_w = sum(|b| b.power_w);
                Some(BatteryDevice {
                    name: all
                        .iter()
                        .map(|b| b.name.as_str())
                        .collect::<Vec<_>>()
                        .join("+"),
                    model: all
                        .iter()
                        .map(|b| b.model.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    technology: all[0].technology.clone(),
                    state,
                    capacity,
                    energy_wh,
                    energy_full_wh,
                    energy_design_wh,
                    health: health(energy_full_wh, energy_design_wh),
                    power_w,
                    voltage_v: None,
                    time_remaining_secs: time_remaining(state, power_w, energy_wh, energy_full_wh),
                    cycle_count: None,
                })
            }
        }
    }

    pub fn primary_capacity(&self) -> Option<f32> {
        self.combined().map(|b| b.capacity)
    }

    pub fn primary_state(&self) -> Option<BatteryState> {
        self.combined().map(|b| b.state)
    }
}

/// Battery and AC files sit behind ACPI methods on most laptops, so one read
/// can cost milliseconds. The charge changes slowly: refresh at most this often.
pub const REFRESH: Duration = Duration::from_secs(5);

/// Batteries come and go (a ThinkPad's second battery, a driver that loads
/// late): look again this often.
pub const RESCAN: Duration = Duration::from_secs(30);

/// How much each new power reading counts in the smoothed rate.
const SMOOTHING: f64 = 0.3;

/// Facts that do not change while the battery is plugged in, read once.
struct BatteryDetector {
    name: String,
    path: PathBuf,
    model: String,
    technology: Option<String>,
    /// The smoothed rate in W.
    rate: Option<f64>,
}

pub struct BatteryCollector {
    root: PathBuf,
    detectors: Vec<BatteryDetector>,
    ac_paths: Vec<PathBuf>,
    last: Option<(Instant, BatterySample)>,
    scanned: Instant,
}

/// Whether the firmware says this is a portable computer (SMBIOS chassis
/// types: portable, laptop, notebook, sub-notebook, convertible,
/// detachable): it has a battery even if none is seen yet.
fn is_portable(root: &SysRoot) -> bool {
    fs::read_to_string(root.sys_path("class/dmi/id/chassis_type"))
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok())
        .is_some_and(|t| matches!(t, 8 | 9 | 10 | 14 | 31 | 32))
}

fn scan(dir: &Path) -> (Vec<BatteryDetector>, Vec<PathBuf>) {
    let mut detectors = Vec::new();
    let mut ac_paths = Vec::new();
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            let type_str = read_trimmed(&path, "type").unwrap_or_default();

            // Mice, keyboards and headsets report `scope = Device`: they
            // are not the battery that powers this machine.
            if read_trimmed(&path, "scope").as_deref() == Some("Device") {
                continue;
            }
            if type_str.eq_ignore_ascii_case("battery") || name.starts_with("BAT") {
                let model = read_trimmed(&path, "model_name")
                    .or_else(|| read_trimmed(&path, "manufacturer"))
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| name.clone());
                let technology =
                    read_trimmed(&path, "technology").filter(|t| !t.is_empty() && t != "Unknown");
                detectors.push(BatteryDetector {
                    name,
                    path,
                    model,
                    technology,
                    rate: None,
                });
            } else if type_str.eq_ignore_ascii_case("mains")
                // USB-C chargers: laptops charged only over USB-C report
                // their supply as type USB.
                || type_str.eq_ignore_ascii_case("usb")
                || name.starts_with("AC")
                || name.starts_with("ADP")
            {
                ac_paths.push(path.join("online"));
            }
        }
    }
    detectors.sort_by(|a, b| a.name.cmp(&b.name));
    ac_paths.sort();
    (detectors, ac_paths)
}

impl BatteryCollector {
    /// Fails on a computer with no battery, which disables the module; a
    /// portable one whose battery is not seen yet keeps looking.
    pub fn new(root: &SysRoot) -> Result<Self, CollectError> {
        let dir = root.sys_path("class/power_supply");
        let (detectors, ac_paths) = scan(&dir);
        if detectors.is_empty() && !is_portable(root) {
            return Err(CollectError::parse(
                "sys/class/power_supply",
                "no battery detected",
            ));
        }
        Ok(Self {
            root: dir,
            detectors,
            ac_paths,
            last: None,
            scanned: Instant::now(),
        })
    }

    /// [`Collector::collect`] with an explicit clock; used by tests.
    pub fn collect_at(&mut self, out: &mut Snapshot, now: Instant) {
        if now.saturating_duration_since(self.scanned) >= RESCAN || self.detectors.is_empty() {
            self.scanned = now;
            let (detectors, ac_paths) = scan(&self.root);
            let names: Vec<&String> = detectors.iter().map(|d| &d.name).collect();
            if names != self.detectors.iter().map(|d| &d.name).collect::<Vec<_>>() {
                self.last = None;
                self.detectors = detectors;
            }
            self.ac_paths = ac_paths;
        }
        if self.detectors.is_empty() {
            out.battery = None;
            return;
        }
        // Any supply online powers the computer.
        let readings: Vec<bool> = self
            .ac_paths
            .iter()
            .filter_map(|p| {
                fs::read_to_string(p)
                    .ok()
                    .and_then(|s| s.trim().parse::<u8>().ok())
                    // 2: online with a voltage the charger adjusts (USB-C PPS).
                    .map(|val| val != 0)
            })
            .collect();
        let ac_online = (!readings.is_empty()).then(|| readings.contains(&true));
        // Reuse the last reading unless it is old or the charger was just
        // plugged in or out, so the state never lags behind the AC row.
        if let Some((at, sample)) = &self.last {
            if sample.ac_online == ac_online && now.saturating_duration_since(*at) < REFRESH {
                out.battery = Some(sample.clone());
                return;
            }
        }
        let plugged_changed = self
            .last
            .as_ref()
            .is_some_and(|(_, s)| s.ac_online != ac_online);
        let sample = BatterySample {
            ac_online,
            batteries: self
                .detectors
                .iter_mut()
                .map(|d| {
                    if plugged_changed {
                        // The rate turned around: start the average again.
                        d.rate = None;
                    }
                    read_battery(d)
                })
                .collect(),
        };
        out.battery = Some(sample.clone());
        self.last = Some((now, sample));
    }
}

impl Collector for BatteryCollector {
    fn name(&self) -> &'static str {
        "battery"
    }

    fn collect(&mut self, _root: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
        self.collect_at(out, Instant::now());
        Ok(())
    }
}

fn read_trimmed(dir: &Path, file: &str) -> Option<String> {
    fs::read_to_string(dir.join(file))
        .ok()
        .map(|s| s.trim().to_string())
}

fn health(full: Option<f64>, design: Option<f64>) -> Option<f32> {
    match (full, design) {
        (Some(full), Some(design)) if design > 0.0 => Some((full / design).clamp(0.0, 1.0) as f32),
        _ => None,
    }
}

fn time_remaining(
    state: BatteryState,
    power_w: Option<f64>,
    energy_wh: Option<f64>,
    energy_full_wh: Option<f64>,
) -> Option<u64> {
    match (state, power_w, energy_wh, energy_full_wh) {
        (BatteryState::Discharging, Some(p), Some(now), _) if p > 0.1 => {
            Some((now / p * 3600.0) as u64)
        }
        (BatteryState::Charging, Some(p), Some(now), Some(full)) if p > 0.1 && full > now => {
            Some(((full - now) / p * 3600.0) as u64)
        }
        _ => None,
    }
}

fn read_battery(det: &mut BatteryDetector) -> BatteryDevice {
    let path = det.path.clone();
    let read_u64 = |file: &str| -> Option<u64> { read_trimmed(&path, file)?.parse().ok() };
    // Some drivers report the discharge current or power as a negative number.
    let read_abs = |file: &str| -> Option<u64> {
        read_trimmed(&path, file)?
            .parse::<i64>()
            .ok()
            .map(i64::unsigned_abs)
    };
    let state = read_trimmed(&path, "status")
        .and_then(|s| s.parse().ok())
        .unwrap_or(BatteryState::Unknown);
    let cycle_count = read_u64("cycle_count")
        .and_then(|c| u32::try_from(c).ok())
        .filter(|c| *c > 0);
    let voltage_v = read_u64("voltage_now").map(|uv| uv as f64 / 1_000_000.0);
    // Charge (µAh) becomes energy at the nominal voltage when the driver
    // gives it: the voltage now swings with the load.
    let nominal_v = read_u64("voltage_min_design")
        .map(|uv| uv as f64 / 1_000_000.0)
        .filter(|v| *v > 1.0)
        .or(voltage_v);
    // Energy in µWh, or charge in µAh times the voltage.
    let energy = |energy_file: &str, charge_file: &str| -> Option<f64> {
        let uwh = read_u64(energy_file)
            .map(|e| e as f64)
            .or_else(|| Some(read_u64(charge_file)? as f64 * nominal_v?))?;
        Some(uwh / 1_000_000.0)
    };
    let energy_wh = energy("energy_now", "charge_now");
    let energy_full_wh = energy("energy_full", "charge_full");
    let energy_design_wh = energy("energy_full_design", "charge_full_design");
    // `capacity` is missing on a few drivers: the energy gives it.
    let capacity = read_u64("capacity")
        .map(|c| c as f32 / 100.0)
        .or_else(|| match (energy_wh, energy_full_wh) {
            (Some(now), Some(full)) if full > 0.0 => Some((now / full) as f32),
            _ => None,
        })
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    // Power in µW, or current in µA times the voltage now.
    let instant = read_abs("power_now")
        .map(|uw| uw as f64 / 1_000_000.0)
        .or_else(|| Some(read_abs("current_now")? as f64 * voltage_v? / 1_000_000.0));
    det.rate = match (det.rate, instant) {
        (Some(avg), Some(now)) if now > 0.1 => Some(avg + SMOOTHING * (now - avg)),
        (_, now) => now,
    };
    let power_w = det.rate;
    BatteryDevice {
        name: det.name.clone(),
        model: det.model.clone(),
        technology: det.technology.clone(),
        state,
        capacity,
        energy_wh,
        energy_full_wh,
        energy_design_wh,
        health: health(energy_full_wh, energy_design_wh),
        power_w,
        voltage_v,
        time_remaining_secs: time_remaining(state, power_w, energy_wh, energy_full_wh),
        cycle_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_state_parsing() {
        assert_eq!("Charging".parse(), Ok(BatteryState::Charging));
        assert_eq!("Discharging".parse(), Ok(BatteryState::Discharging));
        assert_eq!("Not charging".parse(), Ok(BatteryState::NotCharging));
        assert_eq!("Full".parse(), Ok(BatteryState::Full));
        assert_eq!("other".parse(), Ok(BatteryState::Unknown));
    }
}
