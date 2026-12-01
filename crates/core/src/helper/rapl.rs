//! The processor's energy counters (RAPL), from
//! `/sys/class/powercap/intel-rapl:*`. The AMD processors that have them
//! use the same names.
//!
//! Each zone counts the microjoules used by one part: `package-0` the
//! whole processor, and below it `core`, `uncore` (an Intel integrated GPU)
//! and `dram`. Power is the energy used between two reads. The counters
//! wrap at `max_energy_range_uj`.
//!
//! Since Linux 5.10 only root can read `energy_uj` (a side channel), so
//! without root the counters come through the system service.

use super::Helper;
use crate::stamp::Stamp;
use crate::SysRoot;
use std::collections::HashMap;
use std::io;

/// One energy counter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    /// The directory name: `intel-rapl:0`, `intel-rapl:0:1`.
    pub id: String,
    /// What it counts: `package-0`, `core`, `uncore`, `dram`, `psys`.
    pub name: String,
    pub energy_uj: u64,
    /// Where the counter wraps to zero.
    pub range_uj: u64,
}

impl Zone {
    /// A whole processor package (`intel-rapl:N`, named `package-N`).
    pub fn is_package(&self) -> bool {
        self.name.starts_with("package") && self.id.matches(':').count() == 1
    }

    /// The protocol line: `R <id> <energy> <range> <name>`.
    pub fn line(&self) -> String {
        format!(
            "R {} {} {} {}",
            self.id, self.energy_uj, self.range_uj, self.name
        )
    }

    pub fn parse_line(line: &str) -> Option<Self> {
        let mut words = line.strip_prefix("R ")?.splitn(4, ' ');
        let id = words.next()?.to_owned();
        let energy_uj = words.next()?.parse().ok()?;
        let range_uj = words.next()?.parse().ok()?;
        let name = words.next()?.to_owned();
        Some(Self {
            id,
            name,
            energy_uj,
            range_uj,
        })
    }
}

/// Every zone under `root`. [`io::ErrorKind::PermissionDenied`] when there
/// are zones but their counters need root; an empty list when there are
/// none.
pub fn read_zones(root: &SysRoot) -> io::Result<Vec<Zone>> {
    let dir = root.sys_path("class/powercap");
    let mut ids: Vec<String> = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            // intel-rapl-mmio:* repeats the package zone: skip it.
            .filter(|n| n.starts_with("intel-rapl:"))
            .collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    ids.sort();
    let mut zones = Vec::with_capacity(ids.len());
    let mut denied = false;
    for id in ids {
        let file = |name: &str| std::fs::read_to_string(dir.join(&id).join(name));
        let energy = match file("energy_uj") {
            Ok(text) => text.trim().parse().ok(),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                denied = true;
                continue;
            }
            Err(_) => None,
        };
        let (Some(energy_uj), Ok(name)) = (energy, file("name")) else {
            continue;
        };
        let range_uj = file("max_energy_range_uj")
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(u64::MAX);
        zones.push(Zone {
            id,
            name: name.trim().to_owned(),
            energy_uj,
            range_uj,
        });
    }
    if zones.is_empty() && denied {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    Ok(zones)
}

/// Power from energy, zone by zone.
#[derive(Default)]
pub struct Meter {
    last: HashMap<String, (u64, Stamp)>,
}

impl Meter {
    /// Watts per zone id since the last call; a zone seen for the first
    /// time, or across a suspend, has none yet.
    pub fn update(&mut self, zones: &[Zone], now: Stamp) -> HashMap<String, f32> {
        let mut watts = HashMap::new();
        for zone in zones {
            let before = self.last.insert(zone.id.clone(), (zone.energy_uj, now));
            let Some((then_uj, then)) = before else {
                continue;
            };
            let Some(secs) = now.since(&then).map(|d| d.as_secs_f64()) else {
                continue;
            };
            let used = if zone.energy_uj >= then_uj {
                zone.energy_uj - then_uj
            } else {
                // Wrapped once (it takes minutes at the least).
                zone.range_uj.saturating_sub(then_uj) + zone.energy_uj
            };
            let w = used as f64 / 1e6 / secs;
            if secs > 0.1 && w <= 5_000.0 {
                watts.insert(zone.id.clone(), w as f32);
            }
        }
        self.last.retain(|id, _| zones.iter().any(|z| &z.id == id));
        watts
    }
}

/// Where the counters come from: read directly when they can be (root, a
/// test tree), through the system service when they need root.
pub struct Reader {
    meter: Meter,
    helper: Option<Helper>,
    /// No zones at all on this machine: stop looking.
    none: bool,
    /// Act as if the counters needed root, whoever runs this (tests run as
    /// root in containers).
    denied: bool,
}

/// One read: each zone with its power, when known.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Power {
    pub zones: Vec<(Zone, Option<f32>)>,
    /// The zones are there but need root, and the service is away.
    pub needs_root: bool,
}

impl Power {
    /// The whole processor: the packages added up.
    pub fn package_w(&self) -> Option<f32> {
        let packages: Vec<Option<f32>> = self
            .zones
            .iter()
            .filter(|(z, _)| z.is_package())
            .map(|(_, w)| *w)
            .collect();
        if packages.is_empty() {
            return None;
        }
        packages.into_iter().sum()
    }

    /// The first zone called `name` (`uncore`: an Intel integrated GPU).
    pub fn zone_w(&self, name: &str) -> Option<f32> {
        self.zones
            .iter()
            .find(|(z, _)| z.name == name)
            .and_then(|(_, w)| *w)
    }

    /// Whether a zone called `name` exists, even if it cannot be read.
    pub fn has_zone(&self, name: &str) -> bool {
        self.zones.iter().any(|(z, _)| z.name == name)
    }
}

impl Reader {
    /// The service is asked only for the real machine outside Flatpak.
    pub fn new(root: &SysRoot) -> Self {
        let helper = (root.is_host()
            && crate::process::current_uid() != 0
            && !std::path::Path::new("/.flatpak-info").exists())
        .then(Helper::new);
        Self {
            meter: Meter::default(),
            helper,
            none: false,
            denied: false,
        }
    }

    /// Through `helper` when the counters need root; for tests.
    pub fn with_service(helper: Option<Helper>) -> Self {
        Self {
            meter: Meter::default(),
            helper,
            none: false,
            denied: false,
        }
    }

    /// As if the counters needed root, read through `helper` if given; for
    /// tests.
    pub fn needing_root(helper: Option<Helper>) -> Self {
        Self {
            meter: Meter::default(),
            helper,
            none: false,
            denied: true,
        }
    }

    pub fn read(&mut self, root: &SysRoot) -> Power {
        self.try_read(root).unwrap_or(Power {
            zones: Vec::new(),
            needs_root: true,
        })
    }

    /// The zones through the service; `Err` when it is away.
    fn zones_from_service(&mut self) -> Result<Vec<Zone>, NeedsRoot> {
        self.helper.as_mut().and_then(Helper::rapl).ok_or(NeedsRoot)
    }

    /// `Err` when the counters need root and the service is away.
    fn try_read(&mut self, root: &SysRoot) -> Result<Power, NeedsRoot> {
        if self.none {
            return Ok(Power::default());
        }
        let zones = match read_zones(root) {
            Ok(_) if self.denied => self.zones_from_service()?,
            Ok(zones) if zones.is_empty() => {
                self.none = true;
                return Ok(Power::default());
            }
            Ok(zones) => zones,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => self.zones_from_service()?,
            Err(_) => return Ok(Power::default()),
        };
        let watts = self.meter.update(&zones, Stamp::now());
        Ok(Power {
            zones: zones
                .into_iter()
                .map(|z| {
                    let w = watts.get(&z.id).copied();
                    (z, w)
                })
                .collect(),
            needs_root: false,
        })
    }
}

struct NeedsRoot;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn zone(id: &str, name: &str, uj: u64) -> Zone {
        Zone {
            id: id.into(),
            name: name.into(),
            energy_uj: uj,
            range_uj: 1_000_000_000,
        }
    }

    #[test]
    fn power_from_energy_and_a_wrapped_counter() {
        let mut meter = Meter::default();
        let t0 = Stamp::now();
        assert!(meter
            .update(&[zone("intel-rapl:0", "package-0", 10_000_000)], t0)
            .is_empty());
        let t1 = t0.plus(Duration::from_secs(1));
        let w = meter.update(&[zone("intel-rapl:0", "package-0", 25_000_000)], t1);
        assert!((w["intel-rapl:0"] - 15.0).abs() < 0.01);
        // Wrapped: 999_000_000 → 4_000_000 is 5 J in 1 s.
        let mut meter = Meter::default();
        meter.update(&[zone("intel-rapl:0", "package-0", 999_000_000)], t0);
        let w = meter.update(&[zone("intel-rapl:0", "package-0", 4_000_000)], t1);
        assert!((w["intel-rapl:0"] - 5.0).abs() < 0.01);
    }

    #[test]
    fn lines_and_packages() {
        let z = zone("intel-rapl:0:1", "uncore", 42);
        assert_eq!(Zone::parse_line(&z.line()), Some(z.clone()));
        assert!(!z.is_package());
        assert!(zone("intel-rapl:1", "package-1", 0).is_package());
        let power = Power {
            zones: vec![
                (zone("intel-rapl:0", "package-0", 0), Some(10.0)),
                (zone("intel-rapl:1", "package-1", 0), Some(5.0)),
                (z, Some(2.0)),
            ],
            needs_root: false,
        };
        assert_eq!(power.package_w(), Some(15.0));
        assert_eq!(power.zone_w("uncore"), Some(2.0));
        assert_eq!(Power::default().package_w(), None);
    }
}
