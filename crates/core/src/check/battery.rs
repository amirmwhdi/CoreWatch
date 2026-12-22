//! Battery: upower.

use super::report::{margin, moving, Report, EXACT};
use super::tools::{fields, number};
use crate::battery::BatteryState;
use crate::Snapshot;

pub(super) fn compare(r: &mut Report, snap: &Snapshot) {
    let Some(b) = &snap.battery else { return };
    const S: &str = "Battery";
    if b.batteries.is_empty() && b.ac_online.is_none() {
        return;
    }
    let paths = match r.tool("upower", &["-e"]) {
        Ok(t) => t,
        Err(why) => {
            r.number(S, "Charge", "%", None, Err(why), "upower", EXACT);
            return;
        }
    };
    if let Some(online) = b.ac_online {
        // Any supply will do, as for TuxVitals: USB-C laptops have one for
        // each port.
        let mut reference = Ok(None);
        for path in paths.lines().filter(|p| p.contains("line_power")) {
            reference = r
                .tool("upower", &["-i", path])
                .map(|t| fields(&t).get("online").cloned());
            if matches!(&reference, Ok(Some(online)) if online == "yes") {
                break;
            }
        }
        r.word(
            S,
            "On mains power",
            Some(if online { "yes" } else { "no" }),
            reference,
            "upower -i",
        );
    }
    for bat in &b.batteries {
        let path = paths
            .lines()
            .find(|p| p.ends_with(&format!("_{}", bat.name)));
        let info = match path {
            Some(p) => r.tool("upower", &["-i", p]).map(|t| fields(&t)),
            None => Err(format!("upower does not list {}", bat.name)),
        };
        let get = |k: &str| {
            info.as_ref()
                .map(|f| f.get(k).and_then(|v| number(v)))
                .map_err(Clone::clone)
        };
        let n = &bat.name;
        r.number(
            S,
            format!("{n} charge"),
            "%",
            Some(f64::from(bat.capacity) * 100.0),
            get("percentage"),
            "upower -i",
            margin(1.0, 0.0),
        );
        let state = match bat.state {
            BatteryState::Charging => "charging",
            BatteryState::Discharging => "discharging",
            BatteryState::Full => "fully-charged",
            BatteryState::NotCharging => "pending-charge",
            BatteryState::Unknown => "unknown",
        };
        let reference_state = info.as_ref().map(|f| {
            f.get("state").map(|s| {
                // upower says pending-discharge where the kernel says
                // "Not charging" too.
                if s == "pending-discharge" {
                    String::from("pending-charge")
                } else {
                    s.clone()
                }
            })
        });
        r.word(
            S,
            format!("{n} state"),
            Some(state),
            reference_state.map_err(Clone::clone),
            "upower -i",
        );
        r.number(
            S,
            format!("{n} energy"),
            "Wh",
            bat.energy_wh,
            get("energy"),
            "upower -i",
            moving(0.2, 0.01),
        );
        r.number(
            S,
            format!("{n} energy when full"),
            "Wh",
            bat.energy_full_wh,
            get("energy-full"),
            "upower -i",
            margin(0.1, 0.0),
        );
        r.number(
            S,
            format!("{n} design energy"),
            "Wh",
            bat.energy_design_wh,
            get("energy-full-design"),
            "upower -i",
            margin(0.1, 0.0),
        );
        r.number(
            S,
            format!("{n} health"),
            "%",
            bat.health.map(|h| f64::from(h) * 100.0),
            get("capacity"),
            "upower -i",
            margin(1.0, 0.0),
        );
        // TuxVitals smooths the rate over its last readings.
        r.number(
            S,
            format!("{n} power"),
            "W",
            bat.power_w,
            get("energy-rate"),
            "upower -i",
            moving(1.5, 0.3),
        );
        r.number(
            S,
            format!("{n} voltage"),
            "V",
            bat.voltage_v,
            get("voltage"),
            "upower -i",
            moving(0.15, 0.0),
        );
        r.number(
            S,
            format!("{n} charge cycles"),
            "",
            bat.cycle_count.map(f64::from),
            get("charge-cycles"),
            "upower -i",
            EXACT,
        );
    }
}
