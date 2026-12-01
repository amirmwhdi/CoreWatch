//! What one card reports in one tick, from NVML or sysfs, and the value
//! types it is made of.

use super::EngineClass;

/// One temperature sensor of a card.
#[derive(Debug, Clone, PartialEq)]
pub struct Temp {
    /// The driver's name for it: `edge`, `junction`, `mem` (amdgpu),
    /// `pkg`, `vram` (xe); empty when the driver gives none.
    pub label: String,
    pub celsius: f32,
    /// Where the card starts slowing down to cool off.
    pub crit: Option<f32>,
    /// Where the card shuts down.
    pub emergency: Option<f32>,
}

/// One fan of a card.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Fan {
    pub rpm: Option<u32>,
    /// Speed as a share of its maximum, 0.0..=1.0.
    pub percent: Option<f32>,
}

/// A PCI Express link: generation (1 for 2.5 GT/s … 6 for 64 GT/s) and
/// lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PcieLink {
    pub generation: u8,
    pub width: u8,
}

impl PcieLink {
    /// From sysfs: `current_link_speed` (`"16.0 GT/s PCIe"`) and
    /// `current_link_width` (`"16"`).
    pub fn from_sysfs(speed: &str, width: &str) -> Option<Self> {
        let gts: f32 = speed.split_whitespace().next()?.parse().ok()?;
        let generation = match gts {
            g if g < 3.0 => 1,
            g if g < 6.0 => 2,
            g if g < 10.0 => 3,
            g if g < 20.0 => 4,
            g if g < 40.0 => 5,
            _ => 6,
        };
        let width: u8 = width.trim().parse().ok().filter(|w| *w > 0)?;
        Some(Self { generation, width })
    }
}

/// Why a card is running slower than it could.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Throttle {
    /// Too hot.
    Thermal,
    /// At its power limit.
    PowerLimit,
    /// The board asked for it (a power brake, a hardware slowdown signal).
    Hardware,
    /// Set by an application or the display, or another policy.
    Other,
}

/// Everything a card reports in one tick; each value is `None` when the
/// card or driver does not support it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Reading {
    pub usage: Option<f32>,
    /// Busy share per kind of engine, where the card reports it as a whole
    /// (NVIDIA's encoder and decoder).
    pub engines: Vec<(EngineClass, f32)>,
    pub vram_used: Option<u64>,
    pub vram_total: Option<u64>,
    /// System memory the card has mapped for itself (amdgpu GTT).
    pub gtt_used: Option<u64>,
    /// How busy the memory controller is, 0.0..=1.0.
    pub memory_busy: Option<f32>,
    pub freq_mhz: Option<u32>,
    pub max_freq_mhz: Option<u32>,
    pub mem_freq_mhz: Option<u32>,
    pub mem_max_freq_mhz: Option<u32>,
    /// Every temperature sensor, the main one first.
    pub temps: Vec<Temp>,
    pub power_w: Option<f32>,
    pub power_cap_w: Option<f32>,
    /// Energy used since the driver loaded, in joules.
    pub energy_j: Option<f64>,
    pub fans: Vec<Fan>,
    /// Core voltage in millivolts.
    pub voltage_mv: Option<u32>,
    /// Why the card runs slower than it could; empty when it does not.
    /// `None` when the driver does not say.
    pub throttle: Option<Vec<Throttle>>,
    /// NVIDIA's performance state, 0 (fastest) to 15.
    pub perf_state: Option<u32>,
    pub pcie: Option<PcieLink>,
    /// PCI Express traffic, bytes per second received and sent.
    pub pcie_rx_tx: Option<(u64, u64)>,
    /// The card fell off the bus or needs a reset: nothing else is valid.
    pub lost: bool,
}

/// What a card tells once, when it is first seen awake.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Specs {
    pub driver_version: Option<String>,
    /// VBIOS or firmware version.
    pub firmware: Option<String>,
    /// System memory the card can map (amdgpu GTT).
    pub gtt_total: Option<u64>,
    pub pcie_max: Option<PcieLink>,
    /// Lowest and highest power limit that can be set, in watts.
    pub power_limit_range: Option<(f32, f32)>,
    pub fan_count: Option<u32>,
    /// NVIDIA MIG: the instances the card is split into.
    pub mig_instances: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcie_links_from_sysfs() {
        assert_eq!(
            PcieLink::from_sysfs("16.0 GT/s PCIe", "16\n"),
            Some(PcieLink {
                generation: 4,
                width: 16
            })
        );
        assert_eq!(
            PcieLink::from_sysfs("2.5 GT/s PCIe", "1"),
            Some(PcieLink {
                generation: 1,
                width: 1
            })
        );
        assert_eq!(PcieLink::from_sysfs("Unknown", "16"), None);
        assert_eq!(PcieLink::from_sysfs("8.0 GT/s", "0"), None);
    }
}
