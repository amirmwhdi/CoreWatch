//! Graphics cards: nvidia-smi, sensors and the driver's own files.

use super::cpu::Rapl;
use super::disks::sensors_pci_suffix;
use super::report::{margin, moving, Check, Report, Verdict, EXACT, MIB};
use super::tools::{self, number};
use super::{is_root, read, NEEDS_ROOT};
use crate::gpu::{GpuDevice, GpuVendor};
use crate::Snapshot;
use std::path::Path;

const S: &str = "Graphics";

pub(super) fn compare(r: &mut Report, snap: &Snapshot, rapl: Option<&Rapl>) {
    let Some(g) = &snap.gpu else { return };
    let sensors = r.tool("sensors", &["-u"]).map(|t| tools::parse_sensors(&t));
    for card in &g.devices {
        let info = &card.info;
        let label = format!("{} ({})", info.name, info.id);
        if card.asleep {
            r.checks.push(Check {
                section: S,
                item: label,
                shown: String::from("asleep"),
                reference: String::new(),
                source: String::new(),
                verdict: Verdict::NoReference(String::from(
                    "asleep: use it (open a game or video) and check again",
                )),
            });
            continue;
        }
        let dev = Path::new("/sys/bus/pci/devices").join(&info.id);
        match info.vendor {
            GpuVendor::Nvidia => nvidia(r, card),
            GpuVendor::Amd => amd(r, card, &dev, &sensors),
            GpuVendor::Intel => intel(r, card, &dev, &sensors, rapl),
            GpuVendor::Other => {}
        }
    }
}

type Sensors = Result<tools::SensorsDump, String>;

/// The proprietary driver, next to nvidia-smi.
fn nvidia(r: &mut Report, card: &GpuDevice) {
    let info = &card.info;
    let item = |what: &str| format!("{} ({}) {what}", info.name, info.id);
    const Q: [&str; 9] = [
        "pci.bus_id",
        "name",
        "utilization.gpu",
        "memory.used",
        "memory.total",
        "temperature.gpu",
        "power.draw",
        "clocks.gr",
        "fan.speed",
    ];
    let query = format!("--query-gpu={}", Q.join(","));
    let smi = r
        .tool("nvidia-smi", &[&query, "--format=csv,noheader,nounits"])
        .map(|t| {
            tools::parse_nvidia(&t, &Q).into_iter().find(|f| {
                f.get("pci.bus_id")
                    .is_some_and(|b| b.to_lowercase().ends_with(&info.id.to_lowercase()[4..]))
            })
        });
    let get = |k: &str| {
        smi.as_ref()
            .map(|f| f.as_ref().and_then(|f| number(f.get(k)?)))
            .map_err(Clone::clone)
    };
    r.text(
        S,
        item("name"),
        Some(&info.name),
        smi.as_ref()
            .map(|f| f.as_ref().and_then(|f| f.get("name").cloned()))
            .map_err(Clone::clone),
        "nvidia-smi",
    );
    r.number(
        S,
        item("load"),
        "%",
        card.load.ok().map(|l| f64::from(l) * 100.0),
        get("utilization.gpu"),
        "nvidia-smi",
        moving(10.0, 0.0),
    );
    r.number(
        S,
        item("memory used"),
        "B",
        card.vram_used.map(|v| v as f64),
        get("memory.used").map(|v| v.map(|m| m * MIB)),
        "nvidia-smi",
        moving(64.0 * MIB, 0.02),
    );
    r.number(
        S,
        item("memory"),
        "B",
        card.vram_total.map(|v| v as f64),
        get("memory.total").map(|v| v.map(|m| m * MIB)),
        "nvidia-smi",
        margin(2.0 * MIB, 0.0),
    );
    r.number(
        S,
        item("temperature"),
        "°C",
        card.temp_c.map(f64::from),
        get("temperature.gpu"),
        "nvidia-smi",
        moving(2.0, 0.0),
    );
    r.number(
        S,
        item("power"),
        "W",
        card.power_w.map(f64::from),
        get("power.draw"),
        "nvidia-smi",
        moving(3.0, 0.25),
    );
    r.number(
        S,
        item("clock"),
        "MHz",
        card.freq_mhz.map(f64::from),
        get("clocks.gr"),
        "nvidia-smi",
        moving(60.0, 0.15),
    );
    let fan = card.fans.first().and_then(|f| f.percent).map(f64::from);
    r.number(
        S,
        item("fan"),
        "%",
        fan,
        get("fan.speed"),
        "nvidia-smi",
        moving(3.0, 0.0),
    );
}

/// amdgpu, next to `sensors` and the driver's own files.
fn amd(r: &mut Report, card: &GpuDevice, dev: &Path, sensors: &Sensors) {
    let info = &card.info;
    let item = |what: &str| format!("{} ({}) {what}", info.name, info.id);
    let chip = sensors_pci_suffix(&info.id).map(|s| format!("amdgpu-pci-{s}"));
    let reading = |key: &str| {
        sensors.as_ref().map_err(Clone::clone).map(|chips| {
            chips
                .iter()
                .find(|(c, _)| Some(c) == chip.as_ref())
                .and_then(|(_, v)| v.iter().find(|(_, k, _)| k == key).map(|t| t.2))
        })
    };
    let edge = card
        .temps
        .iter()
        .find(|t| t.label == "edge")
        .map(|t| f64::from(t.celsius));
    r.number(
        S,
        item("temperature (edge)"),
        "°C",
        edge,
        reading("temp1_input"),
        "sensors",
        moving(2.0, 0.0),
    );
    let power = reading("power1_average").and_then(|p| {
        if p.is_some() {
            Ok(p)
        } else {
            reading("power1_input")
        }
    });
    r.number(
        S,
        item("power"),
        "W",
        card.power_w.map(f64::from),
        power,
        "sensors",
        moving(3.0, 0.25),
    );
    let rpm = card.fans.first().and_then(|f| f.rpm).map(f64::from);
    r.number(
        S,
        item("fan"),
        "rpm",
        rpm,
        reading("fan1_input"),
        "sensors",
        moving(60.0, 0.1),
    );
    let file = |name: &str| Ok(read(dev.join(name)).and_then(|v| number(&v)));
    r.number(
        S,
        item("load"),
        "%",
        card.load.ok().map(|l| f64::from(l) * 100.0),
        file("gpu_busy_percent"),
        "gpu_busy_percent",
        moving(15.0, 0.0),
    );
    r.number(
        S,
        item("memory used"),
        "B",
        card.vram_used.map(|v| v as f64),
        file("mem_info_vram_used"),
        "mem_info_vram_used",
        moving(64.0 * MIB, 0.02),
    );
    r.number(
        S,
        item("memory"),
        "B",
        card.vram_total.map(|v| v as f64),
        file("mem_info_vram_total"),
        "mem_info_vram_total",
        EXACT,
    );
}

/// i915 and xe, next to their clock file and the processor's counters.
fn intel(r: &mut Report, card: &GpuDevice, dev: &Path, sensors: &Sensors, rapl: Option<&Rapl>) {
    let info = &card.info;
    let item = |what: &str| format!("{} ({}) {what}", info.name, info.id);
    // i915 keeps the clock under drm/cardN/gt_act_freq_mhz (or
    // gt/gt0/rps_act_freq_mhz), xe under tile0/gt0/freq0.
    let card_node = info.nodes.iter().find(|n| n.starts_with("card"));
    let act = card_node.and_then(|c| {
        let drm = dev.join("drm").join(c);
        ["gt_act_freq_mhz", "gt/gt0/rps_act_freq_mhz"]
            .iter()
            .find_map(|f| read(drm.join(f)))
            .or_else(|| read(dev.join("tile0/gt0/freq0/act_freq")))
            .and_then(|v| number(&v))
    });
    r.number(
        S,
        item("clock"),
        "MHz",
        card.freq_mhz.map(f64::from),
        Ok(act),
        "gt_act_freq_mhz",
        moving(100.0, 0.2),
    );
    if card.info.kind == crate::gpu::GpuKind::Integrated {
        let package = sensors.as_ref().map_err(Clone::clone).map(|chips| {
            chips
                .iter()
                .filter(|(c, _)| tools::sensors_driver(c) == "coretemp")
                .flat_map(|(_, v)| v)
                .find(|(f, k, _)| f == "Package id 0" && k.ends_with("_input"))
                .map(|t| t.2)
        });
        r.number(
            S,
            item("temperature (processor package)"),
            "°C",
            card.temp_c.map(f64::from),
            package,
            "sensors",
            moving(3.0, 0.0),
        );
        let power = match rapl {
            Some(rapl) => Ok(rapl.watts(|n| n == "uncore")),
            None => Err(NEEDS_ROOT.into()),
        };
        if card.power_w.is_some() || card.power_not_kept || is_root() {
            r.number(
                S,
                item("power"),
                "W",
                card.power_w.map(f64::from),
                power,
                "RAPL uncore, the same second",
                moving(0.3, 0.2),
            );
        }
    }
}
