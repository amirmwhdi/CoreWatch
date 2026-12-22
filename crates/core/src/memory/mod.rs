//! Memory module: RAM and swap.
//!
//! Used memory is `MemTotal − MemAvailable`, less what ZFS's cache (the
//! ARC) would give back: the kernel does not count the ARC as available,
//! so on ZFS systems memory would look full. zram swap is reported apart,
//! with what it really takes in RAM.

pub mod dmi;
mod meminfo;

pub use dmi::{MemoryHardware, MemoryModule};
pub use meminfo::parse_meminfo;

use crate::helper::Helper;
use crate::pressure::{self, Pressure, Resource};
use crate::{CollectError, Collector, Snapshot, SysRoot};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Compressed swap: how much was swapped out and what that takes in RAM.
/// In bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Zram {
    /// The data as it was before compression.
    pub original: u64,
    /// The RAM used for it, overhead included.
    pub in_ram: u64,
}

impl Zram {
    /// How many times smaller the data got (e.g. 3.1).
    pub fn ratio(&self) -> Option<f32> {
        (self.in_ram > 0).then(|| self.original as f32 / self.in_ram as f32)
    }
}

/// RAM and swap in one sample. All sizes in bytes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MemorySample {
    pub total: u64,
    pub available: u64,
    pub used: u64,
    pub cached: u64,
    pub buffers: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// ZFS's cache that it gives back when memory runs short (ARC size
    /// above its minimum); already left out of `used`. `None` without ZFS.
    pub zfs_cache: Option<u64>,
    /// Compressed swap in RAM (zram), all devices together.
    pub zram: Option<Zram>,
    /// Pages kept compressed in RAM in front of a swap device (zswap, Linux
    /// 5.19 and newer); `None` while it holds none.
    pub zswap: Option<Zram>,
    /// How much of the time tasks waited for memory (reclaim, swap-in);
    /// `None` without PSI.
    pub pressure: Option<Pressure>,
    /// The installed modules, as the firmware describes them; `None` when
    /// it does not (virtual machines, many ARM boards) or they cannot be
    /// read (no udev data, not root and no service).
    pub hardware: Option<Arc<MemoryHardware>>,
}

impl MemorySample {
    /// Used RAM as a share of total, 0.0..=1.0.
    pub fn used_fraction(&self) -> f32 {
        fraction(self.used, self.total)
    }

    /// Used swap as a share of total swap; 0.0 when there is no swap.
    pub fn swap_fraction(&self) -> f32 {
        fraction(self.swap_used, self.swap_total)
    }
}

fn fraction(part: u64, whole: u64) -> f32 {
    if whole == 0 {
        0.0
    } else {
        (part as f64 / whole as f64).clamp(0.0, 1.0) as f32
    }
}

/// How often the modules are asked for again while they are unknown (the
/// service may be turned on later).
const HARDWARE_RETRY: Duration = Duration::from_secs(60);

/// Every sample is a fresh read of `/proc/meminfo`; the modules are read
/// once.
#[derive(Default)]
pub struct MemoryCollector {
    hardware: Option<Arc<MemoryHardware>>,
    helper: Option<Helper>,
    started: bool,
    next_try: Option<Instant>,
}

impl std::fmt::Debug for MemoryCollector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryCollector")
            .field("hardware", &self.hardware)
            .finish_non_exhaustive()
    }
}

impl MemoryCollector {
    /// Asking `helper` for the modules when they cannot be read directly;
    /// for tests.
    pub fn with_service(helper: Helper) -> Self {
        Self {
            helper: Some(helper),
            started: true,
            ..Self::default()
        }
    }

    fn hardware(&mut self, root: &SysRoot) -> Option<Arc<MemoryHardware>> {
        if self.hardware.is_some() || self.next_try.is_some_and(|t| Instant::now() < t) {
            return self.hardware.clone();
        }
        if !self.started {
            self.started = true;
            // The service only for the real machine, outside Flatpak.
            if root.is_host() && crate::process::current_uid() != 0 && !crate::in_flatpak() {
                self.helper = Some(Helper::new());
            }
        }
        let found = dmi::read(root).or_else(|| self.helper.as_mut()?.memory_modules());
        match found {
            Some(hw) => self.hardware = Some(Arc::new(hw)),
            None => self.next_try = Some(Instant::now() + HARDWARE_RETRY),
        }
        self.hardware.clone()
    }
}

impl Collector for MemoryCollector {
    fn name(&self) -> &'static str {
        "memory"
    }

    fn collect(&mut self, root: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
        let mut sample = parse_meminfo(&root.read_proc("meminfo")?)?;
        sample.pressure = pressure::read(root, Resource::Memory);
        sample.zfs_cache = root
            .read_proc("spl/kstat/zfs/arcstats")
            .ok()
            .and_then(|t| reclaimable_arc(&t));
        if let Some(arc) = sample.zfs_cache {
            sample.used = sample.used.saturating_sub(arc);
            sample.available = sample.available.saturating_add(arc).min(sample.total);
        }
        sample.zram = read_zram(root);
        sample.hardware = self.hardware(root);
        out.memory = Some(sample);
        Ok(())
    }
}

/// The ARC's size above its floor (`c_min`), which it frees under memory
/// pressure, from `/proc/spl/kstat/zfs/arcstats`.
pub fn reclaimable_arc(arcstats: &str) -> Option<u64> {
    let field = |name: &str| {
        arcstats.lines().find_map(|l| {
            let mut words = l.split_ascii_whitespace();
            (words.next() == Some(name))
                .then(|| words.nth(1)?.parse::<u64>().ok())
                .flatten()
        })
    };
    let size = field("size")?;
    Some(size.saturating_sub(field("c_min").unwrap_or(0)))
}

/// The `mm_stat` of the zram devices swap is on (one can hold a filesystem
/// just as well): orig_data_size, compr_data_size, mem_used_total, …
fn read_zram(root: &SysRoot) -> Option<Zram> {
    let entries = std::fs::read_dir(root.sys_path("block")).ok()?;
    let swaps = root.read_proc("swaps").ok();
    let mut total: Option<Zram> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_swap = swaps.as_ref().is_none_or(|text| {
            text.lines().any(|l| {
                l.split_ascii_whitespace()
                    .next()
                    .and_then(|device| device.rsplit('/').next())
                    == Some(name.as_str())
            })
        });
        if !name.starts_with("zram") || !is_swap {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path().join("mm_stat")) else {
            continue;
        };
        let nums: Vec<u64> = text
            .split_ascii_whitespace()
            .filter_map(|n| n.parse().ok())
            .collect();
        if let (Some(&original), Some(&in_ram)) = (nums.first(), nums.get(2)) {
            let z = total.get_or_insert_with(Zram::default);
            z.original = z.original.saturating_add(original);
            z.in_ram = z.in_ram.saturating_add(in_ram);
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arc_above_its_floor_can_be_given_back() {
        let stats =
            "13 1 0x01 123 33456 1 2\nname type data\nhits 4 100\nc_min 4 1000\nsize 4 6000\n";
        assert_eq!(reclaimable_arc(stats), Some(5000));
        assert_eq!(reclaimable_arc("hits 4 1\n"), None);
    }

    #[test]
    fn zram_ratio() {
        let z = Zram {
            original: 3_000,
            in_ram: 1_000,
        };
        assert_eq!(z.ratio(), Some(3.0));
    }
}
