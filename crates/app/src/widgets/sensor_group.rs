//! `SensorGroup`: the "Sensors" group at the end of a resource page.
//!
//! Each page shows the hwmon sensors that belong to it ([`Home`]): the CPU
//! page its package temperature, the average of its cores and the CPU fan, the Disks page the
//! drive temperatures. What is left stays on the Sensors page. The group is
//! hidden while the page has no sensor.

use super::{sensor_names, set_label, text_row};
use crate::format;
use adw::prelude::*;
use corewatch_core::sensors::{Chip, ChipKind, Home, MeasureKind, SensorSample, Temperature};
use std::cell::RefCell;

/// One row: its title and subtitle. The rows are rebuilt only when these or
/// the units change.
type Shape = (Vec<(String, String)>, u32);

pub struct SensorGroup {
    group: adw::PreferencesGroup,
    home: Home,
    shape: RefCell<Shape>,
    rows: RefCell<Vec<adw::ActionRow>>,
    values: RefCell<Vec<gtk::Label>>,
}

/// One sensor reading of a chip, with what it is called on screen.
pub struct Reading<'a> {
    pub chip: &'a Chip,
    pub title: String,
    /// What the sensor measures, when that is known: "The hottest point
    /// on the whole processor".
    pub about: Option<String>,
    /// "Critical at 95 °C", when the chip reports a critical point.
    pub critical: Option<String>,
    pub value: String,
}

impl Reading<'_> {
    /// What it measures and the critical point, for a row in its chip's
    /// group, which names the chip already.
    pub fn in_group(&self) -> Option<String> {
        match (&self.about, &self.critical) {
            (Some(about), Some(critical)) => Some(format::fmt(
                "{about} · {critical}",
                &[("about", about), ("critical", critical)],
            )),
            (about, critical) => about.clone().or_else(|| critical.clone()),
        }
    }

    /// What it measures (or the device) and the critical point, for a row
    /// outside its chip's group.
    pub fn subtitle(&self) -> String {
        let device = self
            .about
            .as_deref()
            .unwrap_or(self.chip.model.as_deref().unwrap_or(&self.chip.driver));
        match &self.critical {
            Some(critical) => format::fmt(
                // e.g. "k10temp · Critical at 95 °C"
                "{device} · {critical}",
                &[("device", &device), ("critical", critical)],
            ),
            None => device.to_owned(),
        }
    }
}

impl SensorGroup {
    pub fn new(group: adw::PreferencesGroup, home: Home) -> Self {
        Self {
            group,
            home,
            shape: RefCell::default(),
            rows: RefCell::default(),
            values: RefCell::default(),
        }
    }

    pub fn update(&self, sensors: Option<&SensorSample>) {
        self.update_from(sensors, |_| true);
    }

    /// Like [`SensorGroup::update`], from the chips `wanted` only (a page
    /// for one of several graphics cards).
    pub fn update_from(&self, sensors: Option<&SensorSample>, wanted: impl Fn(&Chip) -> bool) {
        let mut readings = sensors.map(|s| readings(s, self.home)).unwrap_or_default();
        readings.retain(|r| wanted(r.chip));
        let shape: Shape = (
            readings
                .iter()
                .map(|r| (r.title.clone(), r.subtitle()))
                .collect(),
            format::units_generation(),
        );
        if *self.shape.borrow() != shape {
            for row in self.rows.take() {
                self.group.remove(&row);
            }
            let mut rows = Vec::with_capacity(readings.len());
            let mut values = Vec::with_capacity(readings.len());
            for r in &readings {
                let row = text_row(&r.title);
                row.set_subtitle(&r.subtitle());
                values.push(value_label(&row));
                self.group.add(&row);
                rows.push(row);
            }
            self.group.set_visible(!rows.is_empty());
            *self.rows.borrow_mut() = rows;
            *self.values.borrow_mut() = values;
            *self.shape.borrow_mut() = shape;
        }
        for (label, r) in self.values.borrow().iter().zip(&readings) {
            set_label(label, &r.value);
        }
    }
}

/// A name a person understands for a driver's sensor label; drivers
/// mostly name sensors after the chip's pins and registers.
/// `several_processors`: number the packages.
fn friendly(driver: &str, label: Option<&str>, several_processors: bool) -> Option<String> {
    let Some(label) = label else {
        // Drivers whose one sensor has no label.
        return match driver {
            "iwlwifi_1" | "iwlwifi" | "mt7921_phy0" | "ath11k_hwmon" => Some("Wi-Fi card"),
            "acpitz" => Some("Firmware (ACPI)"),
            "x86_pkg_temp" | "TCPU" | "TCPU_PCI" | "B0D4" => Some("Whole chip"),
            "TSKN" => Some("Case surface"),
            "TMEM" => Some("Memory area"),
            "TAMB" => Some("Air inside"),
            "TCHG" | "CHRG" => Some("Charger"),
            "TPWR" => Some("Power supply area"),
            "TVR" => Some("Voltage regulator"),
            d if d
                .strip_prefix("SEN")
                .is_some_and(|n| n.parse::<u32>().is_ok()) =>
            {
                return Some(format!("Board sensor {}", &d[3..]));
            }
            "pch_cannonlake" | "pch_cometlake" | "pch_skylake" | "pch_tigerlake" => Some("Chipset"),
            "spd5118" | "jc42" => Some("Memory module"),
            _ => None,
        }
        .map(str::to_owned);
    };
    let upper = label.to_ascii_uppercase();
    let name = match upper.as_str() {
        // Intel processors: coretemp's package sensor
        "PACKAGE ID 0" if !several_processors => "Whole chip",
        // AMD processors
        "TCTL" => "Control value (Tctl)",
        "TDIE" => "Die (Tdie)",
        // Super I/O chips on motherboards (nct6775, it87)
        "SYSTIN" => "Motherboard",
        "CPUTIN" => "Processor socket",
        "PCH_CHIP_TEMP" | "PCH_CHIP_CPU_MAX_TEMP" => "Chipset",
        "PCH_CPU_TEMP" => "Processor (from the chipset)",
        "PECI AGENT 0" | "PECI AGENT 0 CALIBRATION" => "Processor (PECI)",
        "SMBUSMASTER 0" => "Processor (SMBus)",
        "COMPOSITE" => "Drive",
        _ => {
            if let Some(n) = upper.strip_prefix("PACKAGE ID ") {
                // Machines with several processors: "Processor 2".
                let n: u32 = n.parse().unwrap_or(0);
                return Some(format!("Processor {} (whole chip)", n + 1));
            }
            if let Some(n) = upper.strip_prefix("TCCD") {
                return Some(format!("Core complex {n}"));
            }
            if let Some(n) = upper.strip_prefix("AUXTIN") {
                return Some(format!("Auxiliary {n}"));
            }
            if let Some(n) = upper.strip_prefix("SENSOR ") {
                return Some(format!("Sensor {n}"));
            }
            return Some(label.to_owned());
        }
    };
    Some(name.to_owned())
}

/// A name for an unlabeled sensor from what its chip is.
fn unlabeled(chip: &Chip, label: Option<&str>) -> Option<String> {
    if label.is_some() {
        return None;
    }
    match chip.kind {
        ChipKind::Ambient => Some(String::from("Air temperature")),
        ChipKind::Battery => Some(String::from("Battery")),
        _ => None,
    }
}

/// What a sensor measures, in a sentence, for the ones whose name does not
/// say it.
fn about(driver: &str, label: Option<&str>) -> Option<String> {
    let upper = label.map(str::to_ascii_uppercase);
    let text = match (driver, upper.as_deref()) {
        ("coretemp", Some(l)) if l.starts_with("PACKAGE ID") => {
            "The hottest point on the whole processor chip"
        }
        ("k10temp", Some("TCTL")) => {
            "What the fans and power limits go by; on some Ryzen models set \
             above the real temperature"
        }
        ("k10temp", Some("TDIE")) => "The real temperature of the processor die",
        ("k10temp", Some(l)) if l.starts_with("TCCD") => "One of the chiplets that hold the cores",
        ("nvme", Some("COMPOSITE")) => "The drive's overall temperature, as it reports it",
        ("nvme", Some(l)) if l.starts_with("SENSOR") => {
            "One of the drive's own sensors (often its controller)"
        }
        ("acpitz", _) => "A temperature the firmware reports; often updated rarely",
        ("x86_pkg_temp" | "TCPU" | "TCPU_PCI" | "B0D4", _) => {
            "The processor package's sensor, as the firmware's thermal zone reads it"
        }
        (d, None) if d.starts_with("iwlwifi") || d.starts_with("mt79") || d.starts_with("ath") => {
            "The Wi-Fi card's own sensor"
        }
        (d, None)
            if d.strip_prefix("SEN")
                .is_some_and(|n| n.parse::<u32>().is_ok()) =>
        {
            "A sensor the laptop's maker put on the motherboard (its place is not reported)"
        }
        ("TSKN", None) => "Where the case meets your hands or lap",
        (d, None) if d.starts_with("BAT") => "The battery's own temperature sensor",
        _ => return None,
    };
    Some(text.to_owned())
}

/// Motherboard fan headers: `CPU_FAN` → "Processor fan".
fn fan_name(label: &str) -> String {
    match label.to_ascii_uppercase().replace(['_', ' '], "").as_str() {
        "CPUFAN" => String::from("Processor fan"),
        "CPUOPT" | "CPUOPTFAN" => String::from("Processor fan 2"),
        "PUMP" | "AIOPUMP" | "WPUMP" => String::from("Pump"),
        "CHAFAN" | "SYSFAN" => String::from("Case fan"),
        _ => label.to_owned(),
    }
}

/// Whether the machine has more than one processor package.
fn several_processors(sensors: &SensorSample) -> bool {
    let packages = sensors
        .chips
        .iter()
        .flat_map(|c| &c.temperatures)
        .filter_map(|t| t.label.as_deref())
        .filter(|l| l.to_ascii_uppercase().starts_with("PACKAGE ID "));
    packages.count() > 1
}

/// Every reading that belongs on `home`, temperatures before fans per chip.
pub fn readings(sensors: &SensorSample, home: Home) -> Vec<Reading<'_>> {
    let mut out = Vec::new();
    let several = several_processors(sensors);
    for chip in &sensors.chips {
        // Intel's coretemp has one sensor per core; they are shown as one
        // average, after the package temperature.
        let mut cores: Vec<&Temperature> = Vec::new();
        for (i, t) in chip.temperatures.iter().enumerate() {
            if chip.home(t.label.as_deref()) != home || chip.shown_by_page(t.index) {
                continue;
            }
            if chip.driver == "coretemp" && t.label.as_deref().is_some_and(is_core_label) {
                cores.push(t);
                continue;
            }
            let title = friendly(&chip.driver, t.label.as_deref(), several)
                .or_else(|| unlabeled(chip, t.label.as_deref()))
                .unwrap_or_else(|| numbered("Temperature", i));
            let critical = t.critical.map(critical_at);
            out.push(Reading {
                chip,
                title,
                about: about(&chip.driver, t.label.as_deref()),
                critical,
                value: format::celsius(t.celsius),
            });
        }
        if !cores.is_empty() {
            let n = cores.len().to_string();
            let critical = cores.iter().find_map(|t| t.critical).map(critical_at);
            let average = cores.iter().map(|t| t.celsius).sum::<f32>() / cores.len() as f32;
            out.push(Reading {
                chip,
                title: String::from("Cores, on average"),
                about: Some(format::fmt(
                    // e.g. "The average of the 8 cores' own sensors"
                    "The average of the {n} cores' own sensors",
                    &[("n", &n)],
                )),
                critical: critical.clone(),
                value: format::celsius(average),
            });
            // The warmest core is the one that slows down first.
            let hottest = cores.iter().map(|t| t.celsius).fold(f32::MIN, f32::max);
            out.push(Reading {
                chip,
                title: String::from("Hottest core"),
                about: Some(String::from(
                    "The warmest core right now: the first to slow down",
                )),
                critical,
                value: format::celsius(hottest),
            });
        }
        for (i, f) in chip.fans.iter().enumerate() {
            if chip.home(f.label.as_deref()) != home || chip.fan_shown_by_page(f.index) {
                continue;
            }
            let title = f
                .label
                .as_deref()
                .map(fan_name)
                .unwrap_or_else(|| numbered("Fan", i));
            out.push(Reading {
                chip,
                title,
                about: None,
                critical: None,
                value: rpm(f.rpm),
            });
        }
        // Voltages, currents, power, humidity, fan control, light, pressure.
        for m in &chip.measures {
            // A fan's control goes where the fan goes.
            let label = match m.kind {
                MeasureKind::FanControl => chip
                    .fans
                    .iter()
                    .find(|f| f.index == m.index)
                    .and_then(|f| f.label.as_deref())
                    .or(m.label.as_deref()),
                _ => m.label.as_deref(),
            };
            if chip.home(label) != home || chip.measure_shown_by_page(m.kind) {
                continue;
            }
            let fan = (m.kind == MeasureKind::FanControl)
                .then(|| fan_title(chip, m.index))
                .flatten();
            out.push(Reading {
                chip,
                title: sensor_names::title(chip, m, fan),
                about: sensor_names::about(chip, m),
                critical: None,
                value: sensor_names::value(m),
            });
        }
    }
    out
}

/// What the fan `index` of `chip` is called, as its own row calls it.
fn fan_title(chip: &Chip, index: u32) -> Option<String> {
    let (i, f) = chip
        .fans
        .iter()
        .enumerate()
        .find(|(_, f)| f.index == index)?;
    Some(
        f.label
            .as_deref()
            .map(fan_name)
            .unwrap_or_else(|| numbered("Fan", i)),
    )
}

fn critical_at(celsius: f32) -> String {
    format::fmt(
        "Critical at {value}",
        &[("value", &format::celsius(celsius))],
    )
}

/// "Core 3", one core's sensor on coretemp.
fn is_core_label(label: &str) -> bool {
    label
        .strip_prefix("Core ")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub fn value_label(row: &adw::ActionRow) -> gtk::Label {
    let label = gtk::Label::builder()
        .label("…")
        .valign(gtk::Align::Center)
        .css_classes(["numeric"])
        .build();
    row.add_suffix(&label);
    label
}

/// "Fan 2" for the second unlabeled fan.
pub fn numbered(what: &str, index: usize) -> String {
    format::fmt(
        // an unnamed sensor and its number, e.g. "Fan 2"
        "{what} {number}",
        &[("what", &what), ("number", &(index + 1))],
    )
}

pub fn rpm(value: u32) -> String {
    // fan speed in revolutions per minute, e.g. "1200 RPM"
    format::fmt("{value} RPM", &[("value", &value)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use corewatch_core::sensors::ChipKind;

    #[test]
    fn intel_cores_are_shown_as_one_average() {
        let t = |label: &str, index, celsius| Temperature {
            label: Some(label.into()),
            index,
            celsius,
            critical: Some(100.0),
        };
        let sample = SensorSample {
            chips: vec![Chip {
                driver: "coretemp".into(),
                kind: ChipKind::Cpu,
                model: None,
                temperatures: vec![
                    t("Package id 0", 1, 62.0),
                    t("Core 0", 2, 50.0),
                    t("Core 4", 6, 60.0),
                ],
                fans: vec![],
                measures: vec![],
            }],
        };
        let readings = readings(&sample, Home::Cpu);
        let titles: Vec<&str> = readings.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["Whole chip", "Cores, on average", "Hottest core"]);
        assert!(readings[1].value.starts_with("55"), "{}", readings[1].value);
        assert!(readings[2].value.starts_with("60"), "{}", readings[2].value);
        assert_eq!(
            readings[0].about.as_deref(),
            Some("The hottest point on the whole processor chip")
        );
        assert!(is_core_label("Core 12"));
        assert!(!is_core_label("Core"));
        assert!(!is_core_label("Package id 0"));
    }

    #[test]
    fn sensor_labels_get_names_people_understand() {
        assert_eq!(
            friendly("k10temp", Some("Tccd2"), false).as_deref(),
            Some("Core complex 2")
        );
        assert_eq!(
            friendly("nct6798", Some("SYSTIN"), false).as_deref(),
            Some("Motherboard")
        );
        assert_eq!(
            friendly("nvme", Some("Composite"), false).as_deref(),
            Some("Drive")
        );
        assert_eq!(
            friendly("iwlwifi_1", None, false).as_deref(),
            Some("Wi-Fi card")
        );
        assert_eq!(friendly("foo", None, false), None);
        let package = |n, several| friendly("coretemp", Some(n), several);
        assert_eq!(
            package("Package id 0", false).as_deref(),
            Some("Whole chip")
        );
        assert_eq!(
            package("Package id 0", true).as_deref(),
            Some("Processor 1 (whole chip)")
        );
        assert_eq!(
            package("Package id 1", true).as_deref(),
            Some("Processor 2 (whole chip)")
        );
        assert_eq!(fan_name("CPU_FAN"), "Processor fan");
        assert_eq!(fan_name("Front"), "Front");
    }
}
