//! The sysfs files of a card read directly (every driver but NVIDIA's own),
//! found once per card.

use super::nvml::NvmlReading;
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
    /// Intel: milliseconds the GT has spent idle (in RC6) since boot.
    pub idle_ms: Option<PathBuf>,
    pub temp: Option<PathBuf>,
    /// Microwatts.
    pub power: Option<PathBuf>,
    pub power_cap: Option<PathBuf>,
    pub fan: Option<PathBuf>,
    /// amdgpu hwmon `in1_label` is `vddnb`: only APUs have it.
    pub amd_apu: bool,
}

pub fn find_files(dir: &Path, vendor: GpuVendor, driver: Option<&str>) -> Files {
    let existing = |p: PathBuf| p.is_file().then_some(p);
    let mut files = Files::default();
    if let Some(hwmon) = first_child(&dir.join("hwmon"), "hwmon") {
        let h = |f: &str| existing(hwmon.join(f));
        files.temp = h("temp1_input");
        files.power = h("power1_average").or_else(|| h("power1_input"));
        files.power_cap = h("power1_cap");
        files.fan = h("fan1_input");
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
        }
        (GpuVendor::Intel, Some("xe")) => {
            let gt = dir.join("tile0/gt0");
            files.act_mhz = existing(gt.join("freq0/act_freq"));
            files.max_mhz = existing(gt.join("freq0/max_freq"));
            files.idle_ms = existing(gt.join("gtidle/idle_residency_ms"));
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
                        break;
                    }
                }
                // RC6 counts idle time only while it is enabled.
                files.idle_ms = [card.join("gt/gt0"), card.join("power")]
                    .into_iter()
                    .find(|dir| dir.join("rc6_residency_ms").is_file())
                    .filter(|dir| {
                        fs::read_to_string(dir.join("rc6_enable")).map_or(true, |s| s.trim() != "0")
                    })
                    .map(|dir| dir.join("rc6_residency_ms"));
            }
        }
        _ => {}
    }
    files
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
pub fn read_files(f: &Files) -> NvmlReading {
    let levels = |p: &Option<PathBuf>| {
        p.as_ref()
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|t| parse_dpm_levels(&t))
            .unwrap_or((None, None))
    };
    let (sclk_now, sclk_max) = levels(&f.sclk_levels);
    let (mclk_now, mclk_max) = levels(&f.mclk_levels);
    let hz_to_mhz = |p: &Option<PathBuf>| read_num::<u64>(p).map(|hz| (hz / 1_000_000) as u32);
    let watts = |p: &Option<PathBuf>| {
        read_num::<u64>(p)
            .map(|uw| uw as f32 / 1_000_000.0)
            .filter(|w| *w <= POWER_MAX_W)
    };
    NvmlReading {
        usage: read_num::<f32>(&f.busy)
            .filter(|pct| (0.0..=100.0).contains(pct))
            .map(|pct| pct / 100.0),
        vram_used: read_num(&f.vram_used),
        vram_total: read_num(&f.vram_total).filter(|t| *t > 0),
        // The measured clock is more precise than the level it sits at.
        freq_mhz: hz_to_mhz(&f.sclk_hz)
            .or(sclk_now)
            .or_else(|| read_num(&f.act_mhz)),
        max_freq_mhz: sclk_max.or_else(|| read_num(&f.max_mhz)).filter(|m| *m > 0),
        mem_freq_mhz: hz_to_mhz(&f.mclk_hz).or(mclk_now),
        mem_max_freq_mhz: mclk_max.filter(|m| *m > 0),
        temp_c: read_num::<i64>(&f.temp).and_then(|mc| celsius(mc / 1000)),
        power_w: watts(&f.power),
        power_cap_w: watts(&f.power_cap).filter(|w| *w > 0.0),
        fan_percent: None,
        lost: false,
    }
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
    fn impossible_temperatures_are_unknown() {
        assert_eq!(celsius(61), Some(61));
        assert_eq!(celsius(0), None);
        assert_eq!(celsius(-40), None);
        assert_eq!(celsius(255), None);
    }
}
