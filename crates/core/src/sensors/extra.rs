//! Sensors outside hwmon: IIO environment sensors, ACPI fans that report
//! only a level, and batteries' own temperature.

use super::{read_number, read_trimmed, ChipKind, ChipPlan, Input, MeasureInput, MeasureKind};
use crate::SysRoot;
use std::fs;
use std::path::Path;

/// The chips these sources add, leaving out what a hwmon chip (`hwmon`,
/// their driver names) already shows.
pub(super) fn scan(root: &SysRoot, hwmon: &[String]) -> Vec<ChipPlan> {
    let mut chips = iio(root);
    if !hwmon.iter().any(|d| d == "acpi_fan") {
        chips.extend(acpi_fans(root));
    }
    chips.extend(
        batteries(root)
            .into_iter()
            .filter(|b| !hwmon.contains(&b.driver)),
    );
    chips
}

fn entries(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out: Vec<_> = fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    out.sort();
    out
}

fn number_f64(path: &Path) -> Option<f64> {
    read_trimmed(path)?.parse().ok()
}

/// IIO devices measuring the surroundings: ambient light (laptops' screen
/// brightness sensor), and air temperature, humidity and pressure (BME280
/// and the like). Accelerometers and the rest are left out.
///
/// A channel is `in_<kind>_input` (already in its unit) or `in_<kind>_raw`
/// with `_offset` and `_scale` beside it: `(raw + offset) × scale`. The
/// units are lux, thousandths of a degree, thousandths of a percent, and
/// kilopascals.
fn iio(root: &SysRoot) -> Vec<ChipPlan> {
    let mut chips = Vec::new();
    for dir in entries(&root.sys_path("bus/iio/devices")) {
        let Some(name) = read_trimmed(&dir.join("name")) else {
            continue;
        };
        let mut temps = Vec::new();
        let mut measures = Vec::new();
        for (channel, kind, unit) in [
            ("illuminance", Some(MeasureKind::Light), 1.0),
            ("humidityrelative", Some(MeasureKind::Humidity), 1e-3),
            ("pressure", Some(MeasureKind::Pressure), 10.0),
            ("temp", None, 1.0),
        ] {
            let input = dir.join(format!("in_{channel}_input"));
            let raw = dir.join(format!("in_{channel}_raw"));
            let (path, scale, offset) = if input.exists() {
                (input, 1.0, 0.0)
            } else if raw.exists() {
                let scale = number_f64(&dir.join(format!("in_{channel}_scale"))).unwrap_or(1.0);
                let offset = number_f64(&dir.join(format!("in_{channel}_offset"))).unwrap_or(0.0);
                (raw, scale, offset)
            } else {
                continue;
            };
            match kind {
                Some(kind) => measures.push(MeasureInput {
                    kind,
                    label: None,
                    index: 1,
                    path,
                    scale: scale * unit,
                    offset,
                    fan: None,
                }),
                // A temperature read straight in thousandths of a degree.
                None if scale == 1.0 && offset == 0.0 => temps.push(Input {
                    label: None,
                    index: 1,
                    path,
                    critical: None,
                    turned: false,
                    scale: 1.0,
                }),
                None => {}
            }
        }
        if temps.is_empty() && measures.is_empty() {
            continue;
        }
        chips.push(ChipPlan {
            path: dir,
            driver: name,
            kind: ChipKind::Ambient,
            every: super::slow::AMBIENT,
            model: None,
            temps,
            fans: Vec::new(),
            measures,
        });
    }
    chips
}

/// ACPI fans with no speed sensor: the thermal cooling devices of type
/// "Fan", whose state runs from 0 (off) to `max_state` (full speed).
fn acpi_fans(root: &SysRoot) -> Vec<ChipPlan> {
    let mut measures = Vec::new();
    for dir in entries(&root.sys_path("class/thermal")) {
        let is_fan = dir
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("cooling_device"))
            && read_trimmed(&dir.join("type")).is_some_and(|t| t == "Fan");
        let max = read_number(&dir.join("max_state")).filter(|m| *m > 0);
        let (true, Some(max)) = (is_fan, max) else {
            continue;
        };
        measures.push(MeasureInput {
            kind: MeasureKind::FanControl,
            label: None,
            index: measures.len() as u32 + 1,
            path: dir.join("cur_state"),
            scale: 100.0 / max as f64,
            offset: 0.0,
            fan: None,
        });
    }
    if measures.is_empty() {
        return Vec::new();
    }
    vec![ChipPlan {
        path: root.sys_path("class/thermal"),
        driver: String::from("acpi_fan"),
        kind: ChipKind::Cooling,
        every: std::time::Duration::ZERO,
        model: None,
        temps: Vec::new(),
        fans: Vec::new(),
        measures,
    }]
}

/// Batteries that report their own temperature (`temp`, in tenths of a
/// degree), named after the battery (`BAT0`).
fn batteries(root: &SysRoot) -> Vec<ChipPlan> {
    entries(&root.sys_path("class/power_supply"))
        .into_iter()
        .filter(|dir| read_trimmed(&dir.join("type")).is_some_and(|t| t == "Battery"))
        .filter(|dir| dir.join("temp").exists())
        .filter_map(|dir| {
            let name = dir.file_name()?.to_string_lossy().into_owned();
            Some(ChipPlan {
                path: dir.clone(),
                driver: name,
                kind: ChipKind::Battery,
                every: super::slow::BATTERY,
                model: None,
                temps: vec![Input {
                    label: None,
                    index: 1,
                    path: dir.join("temp"),
                    critical: None,
                    turned: false,
                    // Tenths of a degree, read as thousandths.
                    scale: 100.0,
                }],
                fans: Vec::new(),
                measures: Vec::new(),
            })
        })
        .collect()
}
