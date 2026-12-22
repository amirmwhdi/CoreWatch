//! The sysfs files of a card read directly (every driver but NVIDIA's own),
//! found once per card.

use super::reading::{Fan, PcieLink, Reading, Specs, Temp, Throttle};
use super::GpuVendor;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Values outside these ranges are a sensor's error codes or garbage, and
/// are shown as unknown rather than as a number.
pub const TEMP_RANGE_C: std::ops::RangeInclusive<i64> = 1..=150;
pub const FAN_MAX_RPM: u32 = 20_000;
pub const POWER_MAX_W: f32 = 5_000.0;

#[derive(Default)]
pub struct Files {
    pub busy: Option<PathBuf>,
    pub vram_used: Option<PathBuf>,
    pub vram_total: Option<PathBuf>,
    /// amdgpu clock levels (`pp_dpm_sclk`, `pp_dpm_mclk`).
    pub sclk_levels: Option<PathBuf>,
    pub mclk_levels: Option<PathBuf>,
    /// Measured clocks in Hz (amdgpu hwmon `freq1_input`, `freq2_input`).
    pub sclk_hz: Option<PathBuf>,
    pub mclk_hz: Option<PathBuf>,
    /// Intel GT clock in MHz, now and at most.
    pub act_mhz: Option<PathBuf>,
    pub max_mhz: Option<PathBuf>,
    /// The card's hwmon folder.
    pub hwmon: Option<PathBuf>,
    /// Intel: milliseconds each GT has spent idle (in RC6) since boot: the
    /// main one, then, from Meteor Lake on, the media engines'.
    pub idle_ms: Vec<PathBuf>,
    /// hwmon temperature channels (`temp1`, `temp2`, …), the first one
    /// (amdgpu's edge sensor) first.
    pub temps: Vec<PathBuf>,
    /// Microwatts.
    pub power: Option<PathBuf>,
    pub power_cap: Option<PathBuf>,
    pub power_cap_min: Option<PathBuf>,
    pub power_cap_max: Option<PathBuf>,
    /// Fans' speeds in RPM (`fan1_input`, …).
    pub fans: Vec<PathBuf>,
    /// Energy used, in microjoules (Intel's cards report this instead of
    /// the power).
    pub energy: Option<PathBuf>,
    /// Intel: the highest clock the hardware can run (RP0), in MHz.
    pub rp0_mhz: Option<PathBuf>,
    /// Why the clock is held back: xe's `throttle/reasons` list, or the
    /// folder of i915's `throttle_reason_*` files.
    pub throttle: Option<ThrottleSource>,
    /// Fan duty, 0..=`pwm1_max` (255 by default).
    pub pwm: Option<PathBuf>,
    pub pwm_max: Option<PathBuf>,
    /// Core voltage in millivolts (`in0_input`).
    pub voltage: Option<PathBuf>,
    /// amdgpu: memory controller load, GTT, VBIOS.
    pub memory_busy: Option<PathBuf>,
    pub gtt_used: Option<PathBuf>,
    pub gtt_total: Option<PathBuf>,
    pub vbios: Option<PathBuf>,
    /// The PCI device whose link is the card's real link to the machine:
    /// the card itself, or the top of the PCIe switch inside the card.
    pub link: Option<PathBuf>,
    /// amdgpu hwmon `in1_label` is `vddnb`: only APUs have it.
    pub amd_apu: bool,
    /// Off PCI (ARM): the devfreq folder with the clock in Hz.
    pub devfreq: Option<PathBuf>,
    /// Off PCI: thermal zones of the GPU (`/sys/class/thermal/thermal_zoneN`).
    pub thermal_zones: Vec<PathBuf>,
}

pub enum ThrottleSource {
    /// amdgpu: the binary `gpu_metrics` table, whose
    /// `indep_throttle_status` names the reasons the same way on every
    /// card that has it.
    AmdMetrics(PathBuf),
    /// xe: one file listing the reasons, `none` when there are none.
    Xe(PathBuf),
    /// i915: a folder of `throttle_reason_<name>` files holding 0 or 1.
    I915(PathBuf),
}

/// `dir`: the device the DRM nodes hang off; `pci`: the PCI device, when
/// the card is on PCI.
pub fn find_files(
    dir: &Path,
    pci: Option<&Path>,
    vendor: GpuVendor,
    driver: Option<&str>,
) -> Files {
    let existing = |p: PathBuf| p.is_file().then_some(p);
    let mut files = Files {
        hwmon: hwmon_dir(dir),
        ..Files::default()
    };
    if let Some(hwmon) = files.hwmon.clone() {
        let h = |f: &str| existing(hwmon.join(f));
        files.temps = (1..=32)
            .filter(|i| hwmon.join(format!("temp{i}_input")).is_file())
            .map(|i| hwmon.join(format!("temp{i}")))
            .collect();
        // amdgpu's power1_input is instant and power1_average smoothed: the
        // average reads steadier.
        files.power = h("power1_average").or_else(|| h("power1_input"));
        // The limit: amdgpu's cap, else the sustained limit (Intel's PL1,
        // nouveau). xe's first channel is the card, the second the package.
        files.power_cap = h("power1_cap")
            .or_else(|| h("power1_max"))
            .or_else(|| h("power2_max"));
        files.power_cap_min = h("power1_cap_min");
        files.power_cap_max = h("power1_cap_max");
        files.energy = h("energy1_input").or_else(|| h("energy2_input"));
        files.fans = (1..=8)
            .filter_map(|i| h(&format!("fan{i}_input")))
            .collect();
        files.pwm = h("pwm1");
        files.pwm_max = h("pwm1_max");
        // amdgpu's in1 is the APU's northbridge; xe has the core on in1.
        files.voltage = match driver {
            Some("xe") => h("in1_input").or_else(|| h("in0_input")),
            _ => h("in0_input"),
        };
        if vendor == GpuVendor::Amd {
            files.sclk_hz = h("freq1_input");
            files.mclk_hz = h("freq2_input");
            files.amd_apu = fs::read_to_string(hwmon.join("in1_label"))
                .is_ok_and(|label| label.trim() == "vddnb");
        }
    }
    match (vendor, driver) {
        (GpuVendor::Amd, _) => {
            let f = |name: &str| existing(dir.join(name));
            files.busy = f("gpu_busy_percent");
            files.vram_used = f("mem_info_vram_used");
            files.vram_total = f("mem_info_vram_total");
            files.sclk_levels = f("pp_dpm_sclk");
            files.mclk_levels = f("pp_dpm_mclk");
            files.memory_busy = f("mem_busy_percent");
            files.gtt_used = f("mem_info_gtt_used");
            files.gtt_total = f("mem_info_gtt_total");
            files.vbios = f("vbios_version");
            files.throttle = f("gpu_metrics").map(ThrottleSource::AmdMetrics);
        }
        (GpuVendor::Intel, Some("xe")) => {
            let gt = dir.join("tile0/gt0");
            files.act_mhz = existing(gt.join("freq0/act_freq"));
            files.max_mhz = existing(gt.join("freq0/max_freq"));
            files.rp0_mhz = existing(gt.join("freq0/rp0_freq"));
            files.idle_ms = ["tile0/gt0", "tile0/gt1"]
                .iter()
                .filter_map(|gt| existing(dir.join(gt).join("gtidle/idle_residency_ms")))
                .collect();
            files.throttle = existing(gt.join("freq0/throttle/reasons")).map(ThrottleSource::Xe);
        }
        (GpuVendor::Intel, _) => {
            if let Some(card) = first_child(&dir.join("drm"), "card") {
                for gt in [card.clone(), card.join("gt/gt0")] {
                    let act = existing(gt.join("gt_act_freq_mhz"))
                        .or_else(|| existing(gt.join("rps_act_freq_mhz")));
                    if act.is_some() {
                        files.act_mhz = act;
                        files.max_mhz = existing(gt.join("gt_max_freq_mhz"))
                            .or_else(|| existing(gt.join("rps_max_freq_mhz")));
                        files.rp0_mhz = existing(gt.join("gt_RP0_freq_mhz"))
                            .or_else(|| existing(gt.join("rps_RP0_freq_mhz")));
                        break;
                    }
                }
                files.throttle = [card.join("gt/gt0"), card.clone()]
                    .into_iter()
                    .find(|dir| dir.join("throttle_reason_status").is_file())
                    .map(ThrottleSource::I915);
                // RC6 counts idle time only while it is enabled.
                let counter = |dir: PathBuf| {
                    let off =
                        fs::read_to_string(dir.join("rc6_enable")).is_ok_and(|s| s.trim() == "0");
                    existing(dir.join("rc6_residency_ms")).filter(|_| !off)
                };
                let main = [card.join("gt/gt0"), card.join("power")]
                    .into_iter()
                    .find(|dir| dir.join("rc6_residency_ms").is_file())
                    .and_then(counter);
                // The media GT says something only beside the main one.
                let media = main.as_ref().and_then(|_| counter(card.join("gt/gt1")));
                files.idle_ms = main.into_iter().chain(media).collect();
            }
        }
        _ => {}
    }
    files.link = pci.map(|pci| link_device(pci, vendor));
    files
}

/// A GPU off PCI (ARM): its clock from devfreq, its temperatures from the
/// thermal zones named after it (`gpu-thermal`, `gpu0-thermal`).
pub fn find_soc_files(root: &crate::SysRoot, dir: &Path, files: &mut Files) {
    files.devfreq = first_child(&dir.join("devfreq"), "");
    if let Ok(zones) = fs::read_dir(root.sys_path("class/thermal")) {
        let mut found: Vec<PathBuf> = zones
            .flatten()
            .map(|e| e.path())
            .filter(|zone| {
                fs::read_to_string(zone.join("type"))
                    .is_ok_and(|t| t.to_ascii_lowercase().contains("gpu"))
            })
            .collect();
        found.sort();
        files.thermal_zones = found;
    }
}

/// A GPU's name from the device tree (`arm,mali-valhall-csf`), with the
/// chip it is part of (`rockchip,rk3588-mali`): "Arm Mali (RK3588)".
pub fn soc_name(dir: &Path, driver: Option<&str>) -> Option<String> {
    let compatible = fs::read_to_string(dir.join("of_node/compatible")).ok()?;
    let list: Vec<&str> = compatible.split('\0').filter(|s| !s.is_empty()).collect();
    let family = list.iter().find_map(|c| {
        let (maker, model) = c.split_once(',')?;
        Some(match (maker, model) {
            ("arm", m) if m.starts_with("mali") => "Arm Mali",
            ("brcm", m) if m.contains("v3d") => "Broadcom VideoCore",
            ("qcom", m) if m.starts_with("adreno") => "Qualcomm Adreno",
            ("vivante", _) => "Vivante GPU",
            ("img", _) => "Imagination PowerVR",
            ("apple", _) => "Apple GPU",
            _ => return None,
        })
    });
    let family = family.map(str::to_owned).or_else(|| match driver? {
        "panfrost" | "panthor" | "lima" | "tyr" => Some(String::from("Arm Mali")),
        "v3d" => Some(String::from("Broadcom VideoCore")),
        "msm" | "adreno" => Some(String::from("Qualcomm Adreno")),
        "etnaviv" => Some(String::from("Vivante GPU")),
        "powervr" => Some(String::from("Imagination PowerVR")),
        _ => None,
    })?;
    // The chip: the model part of the first entry, up to its first dash
    // (`rk3588` of `rockchip,rk3588-mali`), when it names one.
    let chip = list
        .first()
        .and_then(|c| c.split_once(','))
        .map(|(_, model)| model.split('-').next().unwrap_or(model))
        .filter(|m| m.chars().any(|c| c.is_ascii_digit()) && !m.starts_with("mali"))
        .map(str::to_ascii_uppercase);
    Some(match chip {
        Some(chip) => format!("{family} ({chip})"),
        None => family,
    })
}

/// A thermal zone's temperature and trip points: where it slows down
/// (`passive`, `hot`) and where it shuts down (`critical`).
fn read_zone(zone: &Path) -> Option<Temp> {
    let read = |f: &str| fs::read_to_string(zone.join(f)).ok();
    let millis: i64 = read("temp")?.trim().parse().ok()?;
    let celsius = celsius(millis / 1000)? as f32;
    let mut crit: Option<f32> = None;
    let mut emergency: Option<f32> = None;
    for i in 0..16 {
        let Some(kind) = read(&format!("trip_point_{i}_type")) else {
            break;
        };
        let Some(temp) = read(&format!("trip_point_{i}_temp"))
            .and_then(|t| t.trim().parse::<i64>().ok())
            .map(|mc| mc as f32 / 1000.0)
            .filter(|c| *c > 0.0 && *c < 200.0)
        else {
            continue;
        };
        match kind.trim() {
            "passive" | "hot" => crit = Some(crit.map_or(temp, |c| c.min(temp))),
            "critical" => emergency = Some(temp),
            _ => {}
        }
    }
    Some(Temp {
        label: read("type")
            .map(|t| t.trim().to_owned())
            .unwrap_or_default(),
        celsius,
        crit,
        emergency,
    })
}

/// The device whose PCIe link is the card's link to the machine. AMD and
/// Intel cards carry a PCIe switch of their own, and the card's own link
/// is the switch's inside link; the real one is above, at the top of the
/// card maker's bridges. Climbs from the card while the device above is a
/// PCI device of the same maker.
fn link_device(pci: &Path, vendor: GpuVendor) -> PathBuf {
    let vendor_of = |dir: &Path| fs::read_to_string(dir.join("vendor")).ok();
    let own = vendor_of(pci);
    let mut link = pci.to_owned();
    if !matches!(vendor, GpuVendor::Amd | GpuVendor::Intel) {
        return link;
    }
    while let Some(parent) = link.parent() {
        let is_pci = parent.join("current_link_speed").is_file();
        if !is_pci || vendor_of(parent) != own {
            break;
        }
        link = parent.to_owned();
    }
    link
}

/// The hwmon chip of the device `dir`.
pub fn hwmon_dir(dir: &Path) -> Option<PathBuf> {
    first_child(&dir.join("hwmon"), "hwmon")
}

/// The first entry of `dir` whose name starts with `prefix`, by name.
pub fn first_child(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let mut children: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
        .map(|e| e.path())
        .collect();
    children.sort();
    children.into_iter().next()
}

/// The current and the highest clock from amdgpu's level list:
///
/// ```text
/// 0: 300Mhz
/// 1: 1366Mhz *
/// ```
pub fn parse_dpm_levels(text: &str) -> (Option<u32>, Option<u32>) {
    let mut current = None;
    let mut max = None;
    for line in text.lines() {
        let Some((_, rest)) = line.split_once(':') else {
            continue;
        };
        let rest = rest.trim();
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let Ok(mhz) = digits.parse::<u32>() else {
            continue;
        };
        max = max.max(Some(mhz));
        if rest.ends_with('*') {
            current = Some(mhz);
        }
    }
    (current, max)
}

/// Load from the idle time that passed during `wall` time. The counters are
/// read at slightly different moments, so the result is clamped.
pub fn load_from_idle(idle_ms: u64, wall: Duration) -> Option<f32> {
    let wall_ms = wall.as_secs_f64() * 1000.0;
    (wall_ms >= 1.0).then(|| (1.0 - idle_ms as f64 / wall_ms).clamp(0.0, 1.0) as f32)
}

/// One tick of a card read from sysfs. A file that cannot be read leaves
/// only its own value out.
pub fn read_files(f: &Files) -> Reading {
    let levels = |p: &Option<PathBuf>| {
        p.as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|t| parse_dpm_levels(&t))
            .unwrap_or((None, None))
    };
    let (sclk_now, sclk_max) = levels(&f.sclk_levels);
    let (mclk_now, mclk_max) = levels(&f.mclk_levels);
    let hz_to_mhz = |p: &Option<PathBuf>| read_num::<u64>(p).map(|hz| (hz / 1_000_000) as u32);
    let percent = |p: &Option<PathBuf>| {
        read_num::<f32>(p)
            .filter(|pct| (0.0..=100.0).contains(pct))
            .map(|pct| pct / 100.0)
    };
    // The duty belongs to the first fan.
    let duty = read_num::<f32>(&f.pwm).and_then(|duty| {
        let max = read_num::<f32>(&f.pwm_max).unwrap_or(255.0);
        (max > 0.0 && duty <= max).then(|| duty / max)
    });
    let mut fans: Vec<Fan> = f
        .fans
        .iter()
        .map(|p| Fan {
            rpm: fan_rpm(&Some(p.clone())),
            percent: None,
        })
        .collect();
    match fans.first_mut() {
        Some(first) => first.percent = duty,
        None if duty.is_some() => fans.push(Fan {
            rpm: None,
            percent: duty,
        }),
        None => {}
    }
    Reading {
        usage: percent(&f.busy),
        engines: Vec::new(),
        vram_used: read_num(&f.vram_used),
        vram_total: read_num(&f.vram_total).filter(|t| *t > 0),
        gtt_used: read_num(&f.gtt_used),
        memory_busy: percent(&f.memory_busy),
        // The measured clock is more precise than the level it sits at.
        freq_mhz: hz_to_mhz(&f.sclk_hz)
            .or(sclk_now)
            .or_else(|| read_num(&f.act_mhz))
            .or_else(|| hz_to_mhz(&f.devfreq.as_ref().map(|d| d.join("cur_freq")))),
        max_freq_mhz: sclk_max
            .or_else(|| read_num(&f.rp0_mhz))
            .or_else(|| read_num(&f.max_mhz))
            .or_else(|| hz_to_mhz(&f.devfreq.as_ref().map(|d| d.join("max_freq"))))
            .filter(|m| *m > 0),
        mem_freq_mhz: hz_to_mhz(&f.mclk_hz).or(mclk_now),
        mem_max_freq_mhz: mclk_max.filter(|m| *m > 0),
        temps: f
            .temps
            .iter()
            .filter_map(|t| read_temp(t))
            .chain(f.thermal_zones.iter().filter_map(|z| read_zone(z)))
            .collect(),
        power_w: watts(&f.power),
        power_cap_w: watts(&f.power_cap).filter(|w| *w > 0.0),
        energy_j: read_num::<u64>(&f.energy).map(|uj| uj as f64 / 1e6),
        fans,
        voltage_mv: read_num::<u32>(&f.voltage).filter(|mv| *mv > 0),
        throttle: f.throttle.as_ref().and_then(read_throttle),
        perf_state: None,
        pcie: f.link.as_deref().and_then(|dir| link_of(dir, "current")),
        pcie_rx_tx: None,
        lost: false,
    }
}

/// What a card read from sysfs tells once.
pub fn read_specs(f: &Files) -> Specs {
    let range = match (watts(&f.power_cap_min), watts(&f.power_cap_max)) {
        (Some(min), Some(max)) if max > 0.0 => Some((min, max)),
        _ => None,
    };
    Specs {
        driver_version: None,
        firmware: f
            .vbios
            .as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty()),
        gtt_total: read_num(&f.gtt_total).filter(|t| *t > 0),
        pcie_max: f.link.as_deref().and_then(|dir| link_of(dir, "max")),
        power_limit_range: range,
        fan_count: (!f.fans.is_empty()).then_some(f.fans.len() as u32),
        mig_instances: Vec::new(),
    }
}

/// Why the card runs slower than it could.
fn read_throttle(source: &ThrottleSource) -> Option<Vec<Throttle>> {
    let names: Vec<String> = match source {
        ThrottleSource::AmdMetrics(file) => {
            return amd_throttle(&fs::read(file).ok()?);
        }
        ThrottleSource::Xe(file) => {
            let text = fs::read_to_string(file).ok()?;
            let text = text.trim();
            if text == "none" {
                Vec::new()
            } else {
                text.split_whitespace().map(str::to_owned).collect()
            }
        }
        ThrottleSource::I915(dir) => {
            if fs::read_to_string(dir.join("throttle_reason_status"))
                .ok()?
                .trim()
                == "0"
            {
                return Some(Vec::new());
            }
            fs::read_dir(dir)
                .ok()?
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let reason = name.strip_prefix("throttle_reason_")?.to_owned();
                    let set = fs::read_to_string(e.path()).ok()?.trim() == "1";
                    (set && reason != "status").then_some(reason)
                })
                .collect()
        }
    };
    let mut reasons: Vec<Throttle> = names.iter().map(|n| intel_reason(n)).collect();
    reasons.sort();
    reasons.dedup();
    Some(reasons)
}

/// Where `indep_throttle_status` (a u64) sits in amdgpu's `gpu_metrics`,
/// by (format, content) revision, from the structs in the kernel's
/// `kgd_pp_interface.h` (natural alignment, not packed): 112 in v1.3
/// (discrete cards), 120 in v2.2 to v2.4 (APUs). Other revisions have no
/// such field (v1.0 to v1.2, v1.4 and v1.5 for Instinct, v3.0).
fn indep_offset(format: u8, content: u8) -> Option<usize> {
    match (format, content) {
        (1, 3) => Some(112),
        (2, 2..=4) => Some(120),
        _ => None,
    }
}

/// The reasons amdgpu slows the card down, from `gpu_metrics`. The
/// ASIC-independent bits (amdgpu_smu.h): 0–15 power limits (PPT, SPL,
/// FPPT, SPPT), 16–31 current limits (TDC, EDC), 32–43 temperatures,
/// 44–47 VRHOT and PROCHOT signals, 56–63 other (PPM, FIT).
pub fn amd_throttle(metrics: &[u8]) -> Option<Vec<Throttle>> {
    let size = usize::from(u16::from_le_bytes([*metrics.first()?, *metrics.get(1)?]));
    let offset = indep_offset(*metrics.get(2)?, *metrics.get(3)?)?;
    if size < offset + 8 || metrics.len() < offset + 8 {
        return None;
    }
    let bits = u64::from_le_bytes(metrics[offset..offset + 8].try_into().ok()?);
    let mut reasons = Vec::new();
    if bits & 0xffff_ffff != 0 {
        reasons.push(Throttle::PowerLimit);
    }
    if bits & (0x0fff << 32) != 0 {
        reasons.push(Throttle::Thermal);
    }
    if bits & (0xf << 44) != 0 {
        reasons.push(Throttle::Hardware);
    }
    if bits & (0xff << 56) != 0 {
        reasons.push(Throttle::Other);
    }
    reasons.sort();
    Some(reasons)
}

/// Intel's names for slowdown reasons (`pl1`, `thermal`, `prochot`, …).
fn intel_reason(name: &str) -> Throttle {
    match name {
        "thermal" | "prochot" | "ratl" | "vr_thermalert" | "vr_thermal" | "soc_thermal"
        | "mem_thermal" | "soc_avg_thermal" => Throttle::Thermal,
        "pl1" | "pl2" | "pl4" | "psys_pl1" | "psys_pl2" | "iccmax" | "vr_tdc" => {
            Throttle::PowerLimit
        }
        "pwrbrk" => Throttle::Hardware,
        _ => Throttle::Other,
    }
}

/// `current` or `max` link of a PCI device.
fn link_of(dir: &Path, which: &str) -> Option<PcieLink> {
    let speed = fs::read_to_string(dir.join(format!("{which}_link_speed"))).ok()?;
    let width = fs::read_to_string(dir.join(format!("{which}_link_width"))).ok()?;
    PcieLink::from_sysfs(&speed, &width)
}

/// Microwatts in a file, as watts.
fn watts(p: &Option<PathBuf>) -> Option<f32> {
    read_num::<u64>(p)
        .map(|uw| uw as f32 / 1_000_000.0)
        .filter(|w| *w <= POWER_MAX_W)
}

/// One hwmon temperature channel (`…/temp2`): its value, label and limits.
fn read_temp(channel: &Path) -> Option<Temp> {
    let file = |suffix: &str| PathBuf::from(format!("{}_{suffix}", channel.display()));
    let millis = |suffix: &str| read_num::<i64>(&Some(file(suffix)));
    let celsius = celsius(millis("input")? / 1000)? as f32;
    let limit = |suffix: &str| {
        millis(suffix)
            .map(|mc| mc as f32 / 1000.0)
            .filter(|c| *c > 0.0 && *c < 200.0)
    };
    Some(Temp {
        label: fs::read_to_string(file("label"))
            .map(|l| l.trim().to_owned())
            .unwrap_or_default(),
        celsius,
        crit: limit("crit").or_else(|| limit("max")),
        emergency: limit("emergency"),
    })
}

/// The label of [`cpu_package_temp`]'s reading.
pub const SHARED_PACKAGE: &str = "shared-package";

/// The processor package's temperature (coretemp's "Package id 0"), for
/// Intel's integrated graphics, which sits on the same die.
pub fn cpu_package_temp(root: &crate::SysRoot) -> Option<Temp> {
    let dir = fs::read_dir(root.sys_path("class/hwmon")).ok()?;
    for chip in dir.flatten() {
        let path = chip.path();
        if !fs::read_to_string(path.join("name")).is_ok_and(|n| n.trim() == "coretemp") {
            continue;
        }
        for n in 1..=4 {
            let label = fs::read_to_string(path.join(format!("temp{n}_label")));
            if !label.is_ok_and(|l| l.trim() == "Package id 0") {
                continue;
            }
            let milli = |f: &str| {
                fs::read_to_string(path.join(format!("temp{n}_{f}")))
                    .ok()?
                    .trim()
                    .parse::<i64>()
                    .ok()
                    .map(|m| m as f32 / 1000.0)
            };
            return Some(Temp {
                label: SHARED_PACKAGE.to_owned(),
                celsius: milli("input")?,
                crit: milli("max"),
                emergency: milli("crit"),
            });
        }
    }
    None
}

/// A temperature in °C, or `None` outside [`TEMP_RANGE_C`].
pub fn celsius(c: i64) -> Option<u32> {
    TEMP_RANGE_C
        .contains(&c)
        .then(|| u32::try_from(c).ok())
        .flatten()
}

/// A fan speed, or `None` above [`FAN_MAX_RPM`].
pub fn fan_rpm(path: &Option<PathBuf>) -> Option<u32> {
    read_num::<u32>(path).filter(|rpm| *rpm <= FAN_MAX_RPM)
}

pub fn read_num<T: std::str::FromStr>(path: &Option<PathBuf>) -> Option<T> {
    fs::read_to_string(path.as_ref()?).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amd_throttle_reasons_from_gpu_metrics() {
        // A v1.3 table (discrete card): 120 bytes, the bits at 112.
        let mut v13 = vec![0u8; 120];
        v13[0..2].copy_from_slice(&120u16.to_le_bytes());
        v13[2] = 1;
        v13[3] = 3;
        let bits: u64 = (1 << 0) | (1 << 36);
        v13[112..120].copy_from_slice(&bits.to_le_bytes());
        assert_eq!(
            amd_throttle(&v13),
            Some(vec![Throttle::Thermal, Throttle::PowerLimit])
        );
        // A v2.2 table (APU), the bits at 120; none set.
        let mut v22 = vec![0u8; 128];
        v22[0..2].copy_from_slice(&128u16.to_le_bytes());
        v22[2] = 2;
        v22[3] = 2;
        assert_eq!(amd_throttle(&v22), Some(vec![]));
        // A revision without the field, and a short table: nothing.
        v13[3] = 1;
        assert_eq!(amd_throttle(&v13), None);
        assert_eq!(amd_throttle(&[1, 0]), None);
    }

    #[test]
    fn dpm_levels_give_current_and_highest_clock() {
        let text = "0: 300Mhz\n1: 600Mhz\n2: 1366Mhz *\n3: 1411Mhz\n";
        assert_eq!(parse_dpm_levels(text), (Some(1366), Some(1411)));
        assert_eq!(parse_dpm_levels("0: 300MHz *\n"), (Some(300), Some(300)));
        assert_eq!(parse_dpm_levels(""), (None, None));
    }

    #[test]
    fn load_is_the_time_not_spent_idle() {
        let second = Duration::from_secs(1);
        assert_eq!(load_from_idle(750, second), Some(0.25));
        assert_eq!(load_from_idle(0, second), Some(1.0));
        // The idle counter ran a little ahead of the clock.
        assert_eq!(load_from_idle(1010, second), Some(0.0));
        assert_eq!(load_from_idle(0, Duration::ZERO), None);
    }

    #[test]
    fn soc_gpu_names() {
        let dir = std::env::temp_dir().join(format!("corewatch-soc-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("of_node")).unwrap();
        let name = |compatible: &str, driver| {
            std::fs::write(dir.join("of_node/compatible"), compatible).unwrap();
            soc_name(&dir, Some(driver))
        };
        assert_eq!(
            name("rockchip,rk3588-mali\0arm,mali-valhall-csf\0", "panthor").as_deref(),
            Some("Arm Mali (RK3588)")
        );
        assert_eq!(
            name("brcm,2712-v3d\0", "v3d").as_deref(),
            Some("Broadcom VideoCore (2712)")
        );
        assert_eq!(
            name("arm,mali-t860\0", "panfrost").as_deref(),
            Some("Arm Mali")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn intel_slowdown_reasons() {
        assert_eq!(intel_reason("pl1"), Throttle::PowerLimit);
        assert_eq!(intel_reason("prochot"), Throttle::Thermal);
        assert_eq!(intel_reason("p0_freq"), Throttle::Other);
    }

    #[test]
    fn impossible_temperatures_are_unknown() {
        assert_eq!(celsius(61), Some(61));
        assert_eq!(celsius(0), None);
        assert_eq!(celsius(-40), None);
        assert_eq!(celsius(255), None);
    }
}
