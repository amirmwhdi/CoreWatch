//! The words of the Graphics pages: what a missing value means, slowdown
//! reasons, units.

use crate::format;
use corewatch_core::gpu::{GpuDevice, Missing, PcieLink, Throttle};
use std::time::Duration;

use super::engine_name;
use super::usage::OnCard;

/// The load, or why it is not known.
pub fn load_text(load: Result<f32, Missing>) -> String {
    match load {
        Ok(load) => format::percent(load),
        Err(Missing::Measuring) => "…".to_owned(),
        Err(Missing::Asleep) => String::from("Asleep"),
        Err(Missing::Resting) => String::from("Idle"),
        Err(Missing::Resetting) => String::from("Resetting"),
        Err(Missing::NeedsLibrary) => String::from("Needs NVML"),
        Err(Missing::NeedsRestart) => String::from("Restart needed"),
        Err(Missing::NeedsRoot) => String::from("Needs administrator rights"),
        Err(Missing::NotSupported) => String::from("Not reported by this driver"),
    }
}

/// NVIDIA's driver version from the loaded module (`550.120`), for the
/// Flatpak GL extension's name (`nvidia-550-120`).
pub(super) fn nvidia_version() -> Option<String> {
    std::fs::read_to_string("/sys/module/nvidia/version")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// The longer explanation of a missing load, for the state panel: why the
/// driver gives none, and what would give it.
pub(super) fn missing_text(missing: Missing, driver: Option<&str>) -> Option<(String, String)> {
    let pair = |a: &str, b: &str| Some((a.to_owned(), b.to_owned()));
    match missing {
        Missing::NeedsLibrary if corewatch_core::in_flatpak() => {
            let ext = nvidia_version().map_or_else(
                || String::from("org.freedesktop.Platform.GL.nvidia-<driver version>"),
                |v| format!("org.freedesktop.Platform.GL.nvidia-{}", v.replace('.', "-")),
            );
            Some((
                String::from("NVIDIA's management library (NVML) is missing"),
                format::fmt(
                    // the Flatpak extension that carries NVIDIA's library
                    "The Flatpak gets it from the NVIDIA GL extension of the driver \
                     that runs: flatpak install flathub {ext}",
                    &[("ext", &ext)],
                ),
            ))
        }
        Missing::NotSupported => match driver {
            Some("nouveau") => pair(
                "The open nouveau driver reports no load",
                "It does not read NVIDIA cards' counters. NVIDIA's own driver does, \
                 and Corewatch reads it through NVML.",
            ),
            Some("radeon") => pair(
                "The older radeon driver reports no load",
                "Radeon HD 7000 and R7/R9 200 cards (GCN 1 and 2) can run on amdgpu, \
                 which reports it: boot with radeon.si_support=0 amdgpu.si_support=1 \
                 (or the cik_ variants).",
            ),
            Some("i915") => pair(
                "The driver reports no idle time",
                "Its power saving (RC6) is off, as in virtual machines: the load comes \
                 from the processes' use instead.",
            ),
            _ => None,
        },
        Missing::Asleep => pair(
            "Asleep, saving power",
            "Corewatch does not wake it. Live values return when an app uses it.",
        ),
        Missing::Resting => pair(
            "Idle, left alone so it can sleep",
            "Reading the card keeps it awake, so it is not read while it is idle.",
        ),
        Missing::Resetting => pair(
            "The card is resetting",
            "Values return when the driver has it back.",
        ),
        Missing::NeedsLibrary => pair(
            "NVIDIA's management library (NVML) is missing",
            "It comes with NVIDIA's driver; in Flatpak, with the NVIDIA GL extension.",
        ),
        Missing::NeedsRestart => pair(
            "Restart needed after a driver update",
            "The new NVIDIA driver is installed but the old one still runs.",
        ),
        _ => None,
    }
}

/// Whether a card without a load has nothing else to show either: it is not
/// read at all now, only why is said. A driver that merely lacks a load
/// figure (nouveau, radeon) still gives temperatures, fans and power.
pub(super) fn nothing_to_read(load: Result<f32, Missing>) -> bool {
    matches!(
        load,
        Err(Missing::Asleep
            | Missing::Resting
            | Missing::Resetting
            | Missing::NeedsLibrary
            | Missing::NeedsRestart)
    )
}

/// What the load graph records: a card asleep or left alone does nothing.
/// `None` leaves a gap.
pub(super) fn graph_value(d: &GpuDevice, load: Option<f32>) -> Option<f32> {
    match d.load {
        _ if d.asleep => Some(0.0),
        Err(Missing::Asleep | Missing::Resting) => Some(0.0),
        Err(Missing::Measuring | Missing::Resetting) => None,
        _ => load.or_else(|| d.freq_fraction()),
    }
}

/// How close to its limit a sensor gets before the page warns.
pub(super) const NEAR_LIMIT_C: f32 = 10.0;
pub(super) const VRAM_ALMOST_FULL: f32 = 0.95;
pub(super) const LONG_SLOWDOWN: Duration = Duration::from_secs(60);

/// "3D 58% · 6.2 GB".
pub(super) fn process_line(p: &OnCard) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some((class, share)) = p
        .usage
        .engines
        .iter()
        .filter(|(_, s)| *s > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
    {
        parts.push(format::fmt(
            "{engine} {share}",
            &[
                ("engine", &engine_name(class)),
                ("share", &format::percent(*share)),
            ],
        ));
    }
    if let Some(m) = p.usage.memory.filter(|m| *m > 0) {
        parts.push(format::size(m));
    }
    parts.join(" · ")
}

/// The drivers' names of sensors, in words.
pub(super) fn sensor_name(label: &str) -> Option<String> {
    Some(match label {
        "" => return None,
        "edge" => String::from("Edge"),
        "junction" => String::from("Junction"),
        "mem" | "vram" => String::from("Memory"),
        "pkg" => String::from("Package"),
        "mctrl" => String::from("Memory controller"),
        "pcie" => String::from("PCIe"),
        "gpu-thermal" | "gpu_thermal" => String::from("GPU"),
        // Intel's integrated graphics: the processor's die
        "shared-package" => String::from("Processor package (shared with the graphics)"),
        other => other.to_owned(),
    })
}

/// Every fan: "1480 RPM · 38%", several separated by commas.
pub(super) fn fans_text(d: &GpuDevice) -> Option<String> {
    if d.fans.is_empty() {
        return None;
    }
    let one = |f: &corewatch_core::gpu::Fan| {
        // Cards stop their fans at low load (zero RPM).
        if f.rpm == Some(0) {
            return String::from("Stopped");
        }
        let parts: Vec<String> = [f.rpm.map(rpm), f.percent.map(format::percent)]
            .into_iter()
            .flatten()
            .collect();
        parts.join(" · ")
    };
    Some(d.fans.iter().map(one).collect::<Vec<_>>().join(", "))
}

pub(super) fn throttle_text(reasons: &[Throttle]) -> String {
    if reasons.is_empty() {
        return String::from("No");
    }
    let words: Vec<String> = reasons
        .iter()
        .map(|r| match r {
            Throttle::Thermal => String::from("too hot"),
            Throttle::PowerLimit => String::from("at its power limit"),
            Throttle::Hardware => String::from("hardware slowdown"),
            Throttle::Other => String::from("other limit"),
        })
        .collect();
    let text = words.join(", ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// "Gen 4 x16".
pub(super) fn link_text(link: PcieLink) -> String {
    format::fmt(
        "Gen {generation} x{width}",
        &[("generation", &link.generation), ("width", &link.width)],
    )
}

/// "9.1 GB of 16 GB".
pub(super) fn used_of(used: u64, total: u64) -> String {
    format::fmt(
        "{used} of {total}",
        &[
            ("used", &format::size(used)),
            ("total", &format::size(total)),
        ],
    )
}

/// "of 16 GB", under a tile's value.
pub(super) fn of(total: String) -> String {
    format::fmt("of {total}", &[("total", &total)])
}

/// "1150 MHz / 1366 MHz", or just the current value without a maximum.
pub(super) fn pair<T: Copy>(
    now: Option<T>,
    max: Option<T>,
    fmt: fn(T) -> String,
) -> Option<String> {
    let now = now?;
    Some(match max {
        Some(max) => format::fmt(
            // a current value and its maximum, e.g. "1150 MHz / 1366 MHz"
            "{now} / {max}",
            &[("now", &fmt(now)), ("max", &fmt(max))],
        ),
        None => fmt(now),
    })
}

pub(super) fn mhz(value: u32) -> String {
    format::fmt("{cur} MHz", &[("cur", &value)])
}

/// The core clock and its maximum. A clock of 0 is a graphics chip at
/// rest: Intel's (and others') stop their clock entirely between frames
/// (RC6), which is most of the time on a quiet desktop.
pub(super) fn core_clock(now: Option<u32>, max: Option<u32>) -> Option<String> {
    match (now?, max) {
        (0, Some(max)) => Some(format::fmt(
            // e.g. "Stopped while idle · up to 1550 MHz"
            "Stopped while idle · up to {max}",
            &[("max", &mhz(max))],
        )),
        (0, None) => Some(String::from("Stopped while idle")),
        _ => pair(now, max, mhz),
    }
}

pub(super) fn watts(value: f32) -> String {
    // Integrated graphics draws well under a watt at rest: "0.4 W", not
    // "0 W". Whole watts from 10 W up.
    let value = if value < 9.95 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    // power in watts, e.g. "98 W"
    format::fmt("{value} W", &[("value", &value)])
}

pub(super) fn rpm(value: u32) -> String {
    crate::widgets::sensor_group::rpm(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_without_a_load_still_shows_the_rest() {
        for driver in ["nouveau", "radeon", "i915"] {
            assert!(missing_text(Missing::NotSupported, Some(driver)).is_some());
        }
        assert!(!nothing_to_read(Err(Missing::NotSupported)));
        assert!(!nothing_to_read(Err(Missing::Measuring)));
        assert!(!nothing_to_read(Ok(0.5)));
        assert!(nothing_to_read(Err(Missing::Asleep)));
        assert!(nothing_to_read(Err(Missing::NeedsLibrary)));
    }

    #[test]
    fn slowdowns_in_words() {
        assert_eq!(throttle_text(&[]), "No");
        assert_eq!(
            throttle_text(&[Throttle::Thermal, Throttle::PowerLimit]),
            "Too hot, at its power limit"
        );
    }
}
