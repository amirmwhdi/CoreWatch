//! Sensors: every hwmon chip next to `sensors -u`.

use super::read;
use super::report::{fmt, moving, Check, Margin, Report, Verdict, EXACT};
use super::tools;
use crate::sensors::{ChipKind, MeasureKind};
use crate::Snapshot;

pub(super) fn compare(r: &mut Report, snap: &Snapshot) {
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
                // A drive's was read up to 10 seconds ago.
                moving(
                    if chip.kind == ChipKind::Storage {
                        5.0
                    } else {
                        2.0
                    },
                    0.0,
                ),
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
            // Read and shown by their own pages, and compared there.
            let own_page = chip_kind == ChipKind::Gpu || driver.starts_with("BAT");
            if !real || own_page {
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

/// A thermal zone of that type, which `sensors` does not read.
fn is_thermal_zone(kind: &str) -> bool {
    std::fs::read_dir("/sys/class/thermal").is_ok_and(|d| {
        d.flatten()
            .any(|z| read(z.path().join("type")).is_some_and(|t| t == kind))
    })
}
