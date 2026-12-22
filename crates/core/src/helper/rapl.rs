//! The processor's energy counters (RAPL), from
//! `/sys/class/powercap/intel-rapl:*`. The AMD processors that have them
//! use the same names.
//!
//! Each zone counts the microjoules used by one part: `package-0` the
//! whole processor, and below it `core`, `uncore` (an Intel integrated GPU)
//! and `dram`. Power is the energy used between two reads. The counters
//! wrap at `max_energy_range_uj`.
//!
//! Since Linux 5.10 only root can read `energy_uj`: read thousands of times a
//! second, it gives away what other programs compute (CVE-2020-8694). Without
//! root the counters come through the system service, which reads them only
//! a few times a second, whoever asks and however often.

use super::Helper;
use crate::stamp::Stamp;
use crate::SysRoot;
use std::collections::{HashMap, HashSet};
use std::io;
use std::time::Duration;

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

/// The zones as the service gives them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reading {
    pub zones: Vec<Zone>,
    /// How long before the answer they were read.
    pub age: Duration,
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

/// How long a counter may stand still from the first read before it is
/// taken as one the processor does not keep.
const STUCK_AFTER: Duration = Duration::from_secs(20);

/// Readings closer together than this give no power of their own: the time
/// between them is not known well enough.
const CLOSEST: Duration = Duration::from_millis(100);

/// Power from energy, zone by zone.
#[derive(Default)]
pub struct Meter {
    last: HashMap<String, (u64, Stamp)>,
    /// Each zone's last known power, for a reading too close to the one
    /// before (the service gave the same one again).
    watts: HashMap<String, f32>,
    /// Each zone's first reading and how long it has been watched since,
    /// until its counter moves: one that has not moved is not believed.
    unmoved: HashMap<String, (u64, Duration)>,
    /// Zones whose counter stays still: reads 0, or has not moved for
    /// [`STUCK_AFTER`]. Some processors list a zone whose counter they do
    /// not keep (the `uncore` one, of the integrated graphics, on many
    /// Intel laptops; it reads 0 until the graphics driver starts it, or
    /// for good).
    pub stuck: HashSet<String>,
}

impl Meter {
    /// Watts per zone id since the last call; a zone seen for the first
    /// time, or across a suspend, has none yet.
    pub fn update(&mut self, zones: &[Zone], now: Stamp) -> HashMap<String, f32> {
        let mut watts = HashMap::new();
        for zone in zones {
            // The same reading again, or nearly: the power has not changed.
            let again = self
                .last
                .get(&zone.id)
                .and_then(|(_, then)| now.since(then))
                .is_some_and(|d| d < CLOSEST);
            if again {
                if let Some(w) = self.watts.get(&zone.id) {
                    watts.insert(zone.id.clone(), *w);
                }
                continue;
            }
            // A counter that has not moved since it was first read: no
            // power from it yet, and after a while none at all.
            if let Some(&(first_uj, waited)) = self.unmoved.get(&zone.id) {
                if zone.energy_uj == first_uj {
                    // Time watched, read after read (a suspend or a long
                    // pause does not count).
                    let since_last = self
                        .last
                        .get(&zone.id)
                        .and_then(|(_, then)| now.since(then))
                        .unwrap_or_default();
                    let waited = waited + since_last;
                    self.unmoved.insert(zone.id.clone(), (first_uj, waited));
                    if zone.energy_uj == 0 || waited >= STUCK_AFTER {
                        self.stuck.insert(zone.id.clone());
                    }
                    self.last.insert(zone.id.clone(), (zone.energy_uj, now));
                    continue;
                }
                self.unmoved.remove(&zone.id);
                self.stuck.remove(&zone.id);
            } else if !self.last.contains_key(&zone.id) {
                self.unmoved
                    .insert(zone.id.clone(), (zone.energy_uj, Duration::ZERO));
                if zone.energy_uj == 0 {
                    self.stuck.insert(zone.id.clone());
                }
            }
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
            if w <= 5_000.0 {
                watts.insert(zone.id.clone(), w as f32);
            }
        }
        self.last.retain(|id, _| zones.iter().any(|z| &z.id == id));
        self.unmoved
            .retain(|id, _| zones.iter().any(|z| &z.id == id));
        self.stuck.retain(|id| zones.iter().any(|z| &z.id == id));
        self.watts.clone_from(&watts);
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
    /// Zones whose counter stays still (see [`Meter::stuck`]).
    pub stuck: Vec<String>,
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

    /// Whether the zone called `name` is there but its counter stays still.
    pub fn is_stuck(&self, name: &str) -> bool {
        self.zones
            .iter()
            .any(|(z, _)| z.name == name && self.stuck.contains(&z.id))
    }

    /// Whether a zone called `name` exists, even if it cannot be read.
    pub fn has_zone(&self, name: &str) -> bool {
        self.zones.iter().any(|(z, _)| z.name == name)
    }
}

impl Reader {
    /// The service is asked only for the real machine outside Flatpak.
    pub fn new(root: &SysRoot) -> Self {
        let helper = (root.is_host() && crate::process::current_uid() != 0 && !crate::in_flatpak())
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
            needs_root: true,
            ..Power::default()
        })
    }

    /// The zones through the service; `Err` when it is away.
    fn zones_from_service(&mut self) -> Result<Reading, NeedsRoot> {
        self.helper.as_mut().and_then(Helper::rapl).ok_or(NeedsRoot)
    }

    /// `Err` when the counters need root and the service is away.
    fn try_read(&mut self, root: &SysRoot) -> Result<Power, NeedsRoot> {
        if self.none {
            return Ok(Power::default());
        }
        let direct = |zones| Reading {
            zones,
            age: Duration::ZERO,
        };
        let reading = match read_zones(root) {
            Ok(_) if self.denied => self.zones_from_service()?,
            Ok(zones) if zones.is_empty() => {
                self.none = true;
                return Ok(Power::default());
            }
            Ok(zones) => direct(zones),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => self.zones_from_service()?,
            Err(_) => return Ok(Power::default()),
        };
        let zones = reading.zones;
        let watts = self.meter.update(&zones, Stamp::now().minus(reading.age));
        let stuck = zones
            .iter()
            .filter(|z| self.meter.stuck.contains(&z.id))
            .map(|z| z.id.clone())
            .collect();
        Ok(Power {
            stuck,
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
    fn the_same_reading_twice_keeps_the_power() {
        let mut meter = Meter::default();
        let t0 = Stamp::now();
        let package = |uj| [zone("intel-rapl:0", "package-0", uj)];
        meter.update(&package(10_000_000), t0);
        let t1 = t0.plus(Duration::from_secs(1));
        meter.update(&package(25_000_000), t1);
        let w = meter.update(&package(25_000_000), t1.plus(Duration::from_millis(1)));
        assert!((w["intel-rapl:0"] - 15.0).abs() < 0.01);
        // The next real one is measured from the last real one.
        let w = meter.update(&package(35_000_000), t1.plus(Duration::from_secs(1)));
        assert!((w["intel-rapl:0"] - 10.0).abs() < 0.01);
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
            ..Power::default()
        };
        assert_eq!(power.package_w(), Some(15.0));
        assert_eq!(power.zone_w("uncore"), Some(2.0));
        assert_eq!(Power::default().package_w(), None);
    }

    #[test]
    fn a_counter_that_stays_still_gives_no_power() {
        let t0 = Stamp::now();
        let at = |s: u64| t0.plus(Duration::from_secs(s));
        let uncore = |uj| zone("intel-rapl:0:1", "uncore", uj);
        let package = |uj| zone("intel-rapl:0", "package-0", uj);

        // Reads 0 (the processor does not keep it): stuck at once, no power.
        let mut meter = Meter::default();
        meter.update(&[package(1_000_000), uncore(0)], t0);
        let w = meter.update(&[package(6_000_000), uncore(0)], at(1));
        assert!((w["intel-rapl:0"] - 5.0).abs() < 0.01);
        assert!(!w.contains_key("intel-rapl:0:1"));
        assert!(meter.stuck.contains("intel-rapl:0:1"));

        // Stands still at a value: no power, and after a while stuck.
        let mut meter = Meter::default();
        meter.update(&[uncore(500)], t0);
        assert!(meter.update(&[uncore(500)], at(1)).is_empty());
        assert!(meter.stuck.is_empty());
        for s in (3..=25).step_by(2) {
            assert!(meter.update(&[uncore(500)], at(s)).is_empty());
        }
        assert!(meter.stuck.contains("intel-rapl:0:1"));

        // Starts moving (the graphics driver started it): believed from
        // then on, idle readings included.
        assert!(meter
            .update(&[uncore(2_500_500)], at(26))
            .contains_key("intel-rapl:0:1"));
        assert!(meter.stuck.is_empty());
        let w = meter.update(&[uncore(2_500_500)], at(27));
        assert_eq!(w["intel-rapl:0:1"], 0.0);
    }
}
