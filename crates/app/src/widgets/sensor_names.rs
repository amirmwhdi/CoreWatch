//! Names and one-line descriptions for the readings that are not
//! temperatures or fan speeds: voltages, currents, power, humidity, fan
//! control, light and air pressure. Drivers name them after the chip's pins
//! (`in0`, `VIN3`, `3VSB`, `SVI2_P_Core`); these say what they are.

use tuxvitals_core::sensors::{Chip, Measure, MeasureKind};

/// What the reading is called on screen.
pub fn title(chip: &Chip, m: &Measure, fan: Option<String>) -> String {
    let label = m.label.as_deref().map(str::trim).filter(|l| !l.is_empty());
    let upper = label.map(str::to_ascii_uppercase);
    let usb_c = chip.driver.starts_with("ucsi_source_psy");
    match m.kind {
        MeasureKind::FanControl if chip.driver == "acpi_fan" => format!("Fan {}", m.index),
        MeasureKind::FanControl => {
            let fan = fan.unwrap_or_else(|| format!("Fan {}", m.index));
            format!("{fan} control")
        }
        MeasureKind::Voltage if usb_c => format!("{} voltage", usb_c_port(&chip.driver)),
        MeasureKind::Current if usb_c => format!("{} current", usb_c_port(&chip.driver)),
        MeasureKind::Voltage => upper
            .as_deref()
            .and_then(voltage_name)
            .map(str::to_owned)
            .or_else(|| label.map(|l| format!("{l} voltage")))
            .unwrap_or_else(|| format!("Voltage {}", m.index)),
        MeasureKind::Current => upper
            .as_deref()
            .and_then(current_name)
            .map(str::to_owned)
            .or_else(|| label.map(|l| format!("{l} current")))
            .unwrap_or_else(|| format!("Current {}", m.index)),
        MeasureKind::Power => upper
            .as_deref()
            .and_then(power_name)
            .map(str::to_owned)
            .or_else(|| label.map(|l| format!("{l} power")))
            .unwrap_or_else(|| format!("Power {}", m.index)),
        MeasureKind::Humidity => {
            label.map_or_else(|| String::from("Humidity"), |l| format!("{l} humidity"))
        }
        MeasureKind::Light => String::from("Ambient light"),
        MeasureKind::Pressure => String::from("Air pressure"),
    }
}

/// `ucsi_source_psy_USBC000:002` → "USB-C port 2".
fn usb_c_port(driver: &str) -> String {
    driver
        .rsplit(':')
        .next()
        .and_then(|n| n.parse::<u32>().ok())
        .map_or_else(|| String::from("USB-C port"), |n| format!("USB-C port {n}"))
}

/// Motherboard and processor voltage labels.
fn voltage_name(label: &str) -> Option<&'static str> {
    let compact: String = label
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect();
    Some(match compact.as_str() {
        "VCORE" | "CPUCORE" | "CPUVCORE" | "VCPU" | "CPUVOLTAGE" | "SVI2CORE" => "Processor core",
        "SVI2SOC" | "VSOC" | "SOC" | "CPUSOC" => "Processor SoC",
        "+12V" | "12V" | "12V0" | "VIN12V" => "12 V supply",
        "+5V" | "5V" | "5VCC" | "VIN5V" => "5 V supply",
        "+3.3V" | "3.3V" | "3VCC" | "3V3" | "VCC3V" => "3.3 V supply",
        "3VSB" | "+3VSB" | "3.3VSB" | "VSB3V" => "3.3 V standby",
        "5VSB" | "+5VSB" => "5 V standby",
        "VBAT" | "BATTERY" | "VBATTERY" | "CMOSBATTERY" => "Motherboard battery",
        "AVCC" => "Sensor chip supply",
        "AVSB" => "Sensor chip standby supply",
        "DRAM" | "VDDQ" | "VDIMM" | "DIMM" | "MEMORY" | "VMEM" => "Memory",
        "VTT" => "Bus termination (VTT)",
        "VCCSA" | "VSA" => "Processor system agent",
        "VCCIO" | "VIO" => "Processor input/output",
        "VCCGT" => "Integrated graphics",
        "VDDGFX" => "Graphics core",
        "VDDNB" => "Graphics memory controller",
        "VDDMEM" => "Graphics memory",
        "VCHIPSET" | "PCH" | "VPCH" | "CHIPSET" => "Chipset",
        _ => return None,
    })
}

fn current_name(label: &str) -> Option<&'static str> {
    let compact: String = label
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect();
    Some(match compact.as_str() {
        "SVI2CCORE" | "ICORE" | "CPUCURRENT" => "Processor core current",
        "SVI2CSOC" | "ISOC" => "Processor SoC current",
        _ => return None,
    })
}

fn power_name(label: &str) -> Option<&'static str> {
    let compact: String = label
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect();
    Some(match compact.as_str() {
        "SVI2PCORE" | "PCORE" => "Processor cores' power",
        "SVI2PSOC" | "PSOC" => "Processor SoC power",
        "PPT" => "Package power (PPT)",
        "SLOWPPT" => "Package power, averaged (slow PPT)",
        "FASTPPT" => "Package power, momentary (fast PPT)",
        _ => return None,
    })
}

/// What it measures, for the ones whose name does not say it.
pub fn about(chip: &Chip, m: &Measure) -> Option<String> {
    let upper = m.label.as_deref().map(|l| {
        l.chars()
            .filter(|c| !matches!(c, ' ' | '_' | '-'))
            .collect::<String>()
            .to_ascii_uppercase()
    });
    let usb_c = chip.driver.starts_with("ucsi_source_psy");
    let text = match (m.kind, upper.as_deref()) {
        (MeasureKind::FanControl, _) if chip.driver == "acpi_fan" => {
            "How fast the fan is set to run (the firmware reports a level, not a speed)"
        }
        (MeasureKind::FanControl, _) => "How hard the fan is told to spin",
        (MeasureKind::Voltage, _) if usb_c => "What the charger or device on this port supplies",
        (MeasureKind::Current, _) if usb_c => "The current flowing through this port",
        (MeasureKind::Voltage, Some("VCORE" | "CPUCORE" | "CPUVCORE" | "VCPU" | "SVI2CORE")) => {
            "What the processor's cores run at; it rises with their clock"
        }
        (MeasureKind::Voltage, Some("AVCC" | "AVSB")) => "The sensor chip's own supply",
        (MeasureKind::Voltage, Some("VTT")) => {
            "What the signal lines to the processor or memory are held at"
        }
        (MeasureKind::Voltage, Some(l)) if l.contains("VSB") => {
            "The supply that stays on while the computer is off"
        }
        (
            MeasureKind::Voltage,
            Some("+12V" | "12V" | "+5V" | "5V" | "+3.3V" | "3.3V" | "3VCC" | "5VCC" | "3V3"),
        ) => "A supply line from the power supply",
        (MeasureKind::Voltage, Some("VBAT" | "BATTERY" | "VBATTERY" | "CMOSBATTERY")) => {
            "The coin cell that keeps the clock and settings; replace it below about 2.8 V"
        }
        (MeasureKind::Voltage, Some("VDDGFX")) => "What the graphics core runs at",
        (MeasureKind::Voltage, Some("VDDNB")) => "What the graphics memory controller runs at",
        (MeasureKind::Voltage, None)
            if chip.driver.starts_with("nct") || chip.driver.starts_with("it87") =>
        {
            "A voltage input of the motherboard's sensor chip; which one depends on the board"
        }
        (MeasureKind::Power, Some(l)) if l.contains("PPT") => {
            "The processor package's power, as its power limit counts it"
        }
        (MeasureKind::Light, _) => "The light falling on the screen's sensor",
        (MeasureKind::Pressure, _) => "The air pressure around the computer",
        (MeasureKind::Humidity, _) => "The air's relative humidity",
        _ => return None,
    };
    Some(text.to_owned())
}

/// The reading with its unit.
pub fn value(m: &Measure) -> String {
    let v = m.value;
    match m.kind {
        MeasureKind::Voltage if v < 10.0 => format!("{v:.3} V"),
        MeasureKind::Voltage => format!("{v:.2} V"),
        MeasureKind::Current => format!("{v:.2} A"),
        MeasureKind::Power if v < 10.0 => format!("{v:.2} W"),
        MeasureKind::Power => format!("{v:.1} W"),
        MeasureKind::Humidity => format!("{v:.0}%"),
        MeasureKind::FanControl => format!("{v:.0}%"),
        MeasureKind::Light => format!("{v:.0} lx"),
        MeasureKind::Pressure => format!("{v:.0} hPa"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuxvitals_core::sensors::ChipKind;

    fn chip(driver: &str) -> Chip {
        Chip {
            driver: driver.into(),
            kind: ChipKind::Board,
            model: None,
            temperatures: vec![],
            fans: vec![],
            measures: vec![],
        }
    }

    fn m(kind: MeasureKind, label: Option<&str>, index: u32, value: f64) -> Measure {
        Measure {
            kind,
            label: label.map(Into::into),
            index,
            value,
        }
    }

    #[test]
    fn measures_get_names_people_understand() {
        let board = chip("nct6798");
        assert_eq!(
            title(
                &board,
                &m(MeasureKind::Voltage, Some("Vcore"), 0, 1.1),
                None
            ),
            "Processor core"
        );
        assert_eq!(
            title(
                &board,
                &m(MeasureKind::Voltage, Some("+3.3V"), 3, 3.3),
                None
            ),
            "3.3 V supply"
        );
        assert_eq!(
            title(&board, &m(MeasureKind::Voltage, Some("3VSB"), 7, 3.3), None),
            "3.3 V standby"
        );
        assert_eq!(
            title(&board, &m(MeasureKind::Voltage, None, 4, 1.0), None),
            "Voltage 4"
        );
        assert_eq!(
            title(
                &board,
                &m(MeasureKind::FanControl, None, 2, 50.0),
                Some("Processor fan".into())
            ),
            "Processor fan control"
        );
        let usb = chip("ucsi_source_psy_USBC000:002");
        assert_eq!(
            title(&usb, &m(MeasureKind::Voltage, None, 0, 20.0), None),
            "USB-C port 2 voltage"
        );
        assert_eq!(
            title(
                &chip("ucsi_source_psy_USBC"),
                &m(MeasureKind::Current, None, 0, 1.0),
                None
            ),
            "USB-C port current"
        );
        assert_eq!(
            about(&board, &m(MeasureKind::Voltage, Some("AVSB"), 9, 3.3)).as_deref(),
            Some("The sensor chip's own supply")
        );
        assert_eq!(value(&m(MeasureKind::Humidity, None, 1, 50.0)), "50%");
        let zen = chip("zenpower");
        assert_eq!(
            title(
                &zen,
                &m(MeasureKind::Power, Some("SVI2_P_Core"), 1, 30.0),
                None
            ),
            "Processor cores' power"
        );
        assert!(
            about(&board, &m(MeasureKind::Voltage, Some("VBAT"), 8, 3.0))
                .unwrap()
                .contains("coin cell")
        );
        assert_eq!(value(&m(MeasureKind::Voltage, None, 0, 1.104)), "1.104 V");
        assert_eq!(value(&m(MeasureKind::Voltage, None, 0, 12.096)), "12.10 V");
        assert_eq!(value(&m(MeasureKind::Light, None, 1, 120.4)), "120 lx");
    }
}
