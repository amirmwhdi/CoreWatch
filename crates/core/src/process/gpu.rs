//! Graphics card usage per process, from DRM fdinfo.
//!
//! Every open file of a GPU driver that follows the kernel's DRM usage
//! stats (amdgpu, i915, xe, msm, panfrost, panthor, v3d, …) has
//! `/proc/<pid>/fdinfo/<fd>` lines like
//!
//! ```text
//! drm-driver:     amdgpu
//! drm-client-id:  42
//! drm-pdev:       0000:01:00.0       (the card, on PCI)
//! drm-engine-gfx: 123456789 ns
//! drm-cycles-rcs: 5000               (xe: busy cycles …
//! drm-total-cycles-rcs: 9000         …  out of all cycles)
//! drm-resident-vram: 1024 KiB        (memory, per region)
//! ```
//!
//! The busy time of each engine between two reads, divided by the time that
//! passed, is how busy the process kept that engine. The result is kept per
//! card: a process on a hybrid laptop may use both. Which card a file
//! belongs to comes from `drm-pdev`, or, off PCI, from the device node the
//! descriptor points to (`/dev/dri/renderD128`).
//!
//! Which descriptors are GPU files is found by reading the `/proc/<pid>/fd`
//! links, only every few scans; in between only those few fdinfo files are
//! read. Without root only the user's own processes can be read. The
//! proprietary NVIDIA driver is read through NVML instead (see `gpu::nvml`).

use crate::gpu::EngineClass;
use crate::stamp::Stamp;
use std::collections::{HashMap, HashSet};

/// Scans between two searches for GPU descriptors, in the processes that ran
/// in between.
pub const FIND_EVERY: u32 = 5;

/// One GPU client's counters, by engine.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClientCounters {
    /// `drm-client-id`: the same client open through several descriptors
    /// (or processes) is counted once per process.
    pub client: Option<u64>,
    /// The card, as [`crate::gpu::GpuInfo::id`] names it: from `drm-pdev`,
    /// or set by the caller from the device node.
    pub card: Option<String>,
    /// Busy nanoseconds per engine, divided by its capacity (engines with
    /// several instances).
    pub busy_ns: HashMap<String, f64>,
    /// xe: busy and total cycles per engine, and how many instances each
    /// engine has (the busy cycles add up over them).
    pub cycles: HashMap<String, (u64, u64)>,
    pub cycle_instances: HashMap<String, f64>,
    /// Bytes of the client's buffers in memory, all regions but the CPU's
    /// own (`drm-resident-*`, or amdgpu's older `drm-memory-*`).
    pub resident: Option<u64>,
}

/// What a process does on one card.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CardUsage {
    /// The card's [`crate::gpu::GpuInfo::id`]; `None` when it could not be
    /// told (a driver without `drm-pdev`, off PCI, in a test tree).
    pub card: Option<String>,
    /// How busy the process kept each kind of engine, 0.0..=1.0, busiest
    /// instance per kind; only kinds the driver reports.
    pub engines: Vec<(EngineClass, f32)>,
    /// Bytes of graphics memory the process holds on this card.
    pub memory: Option<u64>,
}

impl CardUsage {
    /// The busiest engine, 0.0..=1.0.
    pub fn busy(&self) -> f32 {
        self.engines.iter().map(|(_, s)| *s).fold(0.0, f32::max)
    }
}

/// Parse one fdinfo file. `None` for a descriptor that is not a GPU client.
pub fn parse_fdinfo(text: &str) -> Option<ClientCounters> {
    let mut counters = ClientCounters::default();
    let mut capacity: HashMap<&str, f64> = HashMap::new();
    let mut busy: HashMap<&str, u64> = HashMap::new();
    let mut cycles: HashMap<&str, u64> = HashMap::new();
    let mut total: HashMap<&str, u64> = HashMap::new();
    let mut resident: Option<u64> = None;
    let mut legacy_memory: Option<u64> = None;
    let mut is_drm = false;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let number = || value.split_ascii_whitespace().next()?.parse::<u64>().ok();
        if key == "drm-driver" {
            is_drm = true;
        } else if key == "drm-client-id" {
            counters.client = number();
        } else if key == "drm-pdev" {
            counters.card = Some(value.to_owned()).filter(|v| !v.is_empty());
        } else if let Some(engine) = key.strip_prefix("drm-engine-capacity-") {
            if let Some(n) = number().filter(|n| *n > 0) {
                capacity.insert(engine, n as f64);
            }
        } else if let Some(engine) = key.strip_prefix("drm-engine-") {
            if value.ends_with("ns") {
                if let Some(ns) = number() {
                    busy.insert(engine, ns);
                }
            }
        } else if let Some(engine) = key.strip_prefix("drm-total-cycles-") {
            if let Some(n) = number() {
                total.insert(engine, n);
            }
        } else if let Some(engine) = key.strip_prefix("drm-cycles-") {
            if let Some(n) = number() {
                cycles.insert(engine, n);
            }
        } else if let Some(region) = key.strip_prefix("drm-resident-") {
            if region != "cpu" {
                if let Some(bytes) = parse_size(value) {
                    resident = Some(resident.unwrap_or(0).saturating_add(bytes));
                }
            }
        } else if let Some(region) = key.strip_prefix("drm-memory-") {
            if region != "cpu" {
                if let Some(bytes) = parse_size(value) {
                    legacy_memory = Some(legacy_memory.unwrap_or(0).saturating_add(bytes));
                }
            }
        }
    }
    if !is_drm {
        return None;
    }
    counters.busy_ns = busy
        .into_iter()
        .map(|(engine, ns)| {
            let instances = capacity.get(engine).copied().unwrap_or(1.0);
            (engine.to_owned(), ns as f64 / instances)
        })
        .collect();
    // Cycles count only with their total (msm, panfrost and panthor give
    // cycles without one, next to the busy time that is used instead).
    counters.cycles = cycles
        .into_iter()
        .filter_map(|(engine, c)| Some((engine.to_owned(), (c, *total.get(engine)?))))
        .collect();
    counters.cycle_instances = counters
        .cycles
        .keys()
        .filter_map(|engine| Some((engine.clone(), *capacity.get(engine.as_str())?)))
        .collect();
    // amdgpu writes both; the standard keys win.
    counters.resident = resident.or(legacy_memory);
    Some(counters)
}

/// A size as fdinfo prints it: bytes, or with a `KiB` / `MiB` unit.
fn parse_size(value: &str) -> Option<u64> {
    let mut words = value.split_ascii_whitespace();
    let n: u64 = words.next()?.parse().ok()?;
    let factor = match words.next() {
        None => 1,
        Some("KiB") => 1 << 10,
        Some("MiB") => 1 << 20,
        Some("GiB") => 1 << 30,
        Some(_) => return None,
    };
    n.checked_mul(factor)
}

/// What a process did on each of its cards between two readings of all its
/// clients. `wall_ns`: the time between the readings. A client that is new
/// (no earlier reading) shows its memory but no engine use yet; a counter
/// that went backwards (a reused client) shows no use for that engine.
pub fn usage_between(
    before: &[ClientCounters],
    now: &[ClientCounters],
    wall_ns: f64,
) -> Vec<CardUsage> {
    let mut cards: Vec<CardUsage> = Vec::new();
    // Busy share per (card, engine name), summed over the process's clients.
    let mut shares: HashMap<(Option<String>, String), f64> = HashMap::new();
    for client in now {
        let entry = match cards.iter_mut().position(|c| c.card == client.card) {
            Some(i) => &mut cards[i],
            None => {
                cards.push(CardUsage {
                    card: client.card.clone(),
                    ..CardUsage::default()
                });
                let last = cards.len() - 1;
                &mut cards[last]
            }
        };
        if let Some(bytes) = client.resident {
            entry.memory = Some(entry.memory.unwrap_or(0).saturating_add(bytes));
        }
        let old = before
            .iter()
            .find(|c| c.client.is_some() && c.client == client.client && c.card == client.card);
        let Some(old) = old else {
            continue; // a new client: no difference yet
        };
        if wall_ns > 0.0 {
            for (engine, ns) in &client.busy_ns {
                if let Some(old_ns) = old.busy_ns.get(engine) {
                    let delta = (ns - old_ns).max(0.0);
                    *shares
                        .entry((client.card.clone(), engine.clone()))
                        .or_default() += delta / wall_ns;
                }
            }
        }
        for (engine, (busy, all)) in &client.cycles {
            if let Some((old_busy, old_all)) = old.cycles.get(engine) {
                let all = all.saturating_sub(*old_all);
                if all > 0 {
                    let instances = client.cycle_instances.get(engine).copied().unwrap_or(1.0);
                    let share = busy.saturating_sub(*old_busy) as f64 / all as f64 / instances;
                    *shares
                        .entry((client.card.clone(), engine.clone()))
                        .or_default() += share;
                }
            }
        }
    }
    // Several engines of one kind (amdgpu's enc and enc_1): the busiest.
    for ((card, engine), share) in shares {
        let share = share.clamp(0.0, 1.0) as f32;
        let class = EngineClass::from_fdinfo(&engine);
        let Some(entry) = cards.iter_mut().find(|c| c.card == card) else {
            continue;
        };
        match entry.engines.iter_mut().find(|(c, _)| *c == class) {
            Some((_, s)) => *s = s.max(share),
            None => entry.engines.push((class, share)),
        }
    }
    for card in &mut cards {
        card.engines.sort_by(|a, b| a.0.cmp(&b.0));
    }
    cards
}

/// Usage per process, kept between scans.
#[derive(Default)]
pub struct GpuTracker {
    /// GPU descriptors by pid, with the device node each points to
    /// (`renderD128`), from the last search.
    pub fds: HashMap<u32, Vec<(u32, String)>>,
    pub find_countdown: u32,
    /// The processor time (ticks) each process had used when it was last
    /// searched, by pid and start time.
    searched: HashMap<(u32, u64), u64>,
    /// Last reading per process: pid and start time, so a reused pid does
    /// not inherit another process's counters.
    last: HashMap<(u32, u64), (Vec<ClientCounters>, Stamp)>,
}

impl GpuTracker {
    /// Forget everything, while the process list is not shown.
    pub fn pause(&mut self) {
        self.fds.clear();
        self.last.clear();
        self.search_all();
    }

    /// Search every process again at the next scan.
    pub fn search_all(&mut self) {
        self.searched.clear();
        self.find_countdown = 0;
    }

    /// Whether to search a process that has used `ticks` of processor time:
    /// one that did not run since its last search opened nothing. Opening a
    /// GPU takes many ticks. Counts as searched from here on.
    pub fn is_due(&mut self, pid: u32, start: u64, ticks: u64) -> bool {
        self.searched.insert((pid, start), ticks) != Some(ticks)
    }

    /// Record a reading of a process's clients and return what it did on
    /// each card since the last one: per card memory at once, engine use
    /// from the second reading on (until then without engines).
    pub fn usage(
        &mut self,
        pid: u32,
        start: u64,
        clients: Vec<ClientCounters>,
        now: Stamp,
    ) -> Vec<CardUsage> {
        let before = self.last.insert((pid, start), (clients, now));
        let Some((clients, _)) = self.last.get(&(pid, start)) else {
            return Vec::new();
        };
        let (old, wall_ns) = match &before {
            Some((old, then)) => match now.since(then) {
                Some(wall) => (old.as_slice(), wall.as_nanos() as f64),
                // Asleep in between, or too long ago: start over.
                None => (&[][..], 0.0),
            },
            None => (&[][..], 0.0),
        };
        usage_between(old, clients, wall_ns)
    }

    /// Drop what is kept of processes that are gone. `alive`: whether the
    /// process of a pid and start time is still there and readable.
    pub fn retain(&mut self, alive: impl Fn(u32, u64) -> bool) {
        self.last.retain(|(pid, start), _| alive(*pid, *start));
        self.searched.retain(|(pid, start), _| alive(*pid, *start));
        // A reused pid has none of the old process's descriptors.
        let searched: HashSet<u32> = self.searched.keys().map(|(pid, _)| *pid).collect();
        self.fds.retain(|pid, _| searched.contains(pid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const AMDGPU: &str = "pos:\t0\nflags:\t02100002\nmnt_id:\t26\n\
        drm-driver:\tamdgpu\ndrm-client-id:\t7\ndrm-pdev:\t0000:01:00.0\n\
        drm-memory-vram:\t1024 KiB\ndrm-memory-cpu:\t4 KiB\n\
        drm-resident-vram:\t2048 KiB\ndrm-resident-gtt:\t1024\ndrm-resident-cpu:\t4 KiB\n\
        drm-engine-gfx:\t1000000000 ns\ndrm-engine-compute:\t0 ns\n\
        drm-engine-enc:\t0 ns\ndrm-engine-enc_1:\t0 ns\n";
    const XE: &str = "drm-driver:\txe\ndrm-client-id:\t3\ndrm-pdev:\t0000:00:02.0\n\
        drm-cycles-rcs:\t1000\ndrm-total-cycles-rcs:\t10000\n\
        drm-cycles-vcs:\t0\ndrm-total-cycles-vcs:\t10000\n\
        drm-resident-system:\t3 MiB\n";

    #[test]
    fn reads_card_engines_and_memory() {
        let a = parse_fdinfo(AMDGPU).unwrap();
        assert_eq!(a.client, Some(7));
        assert_eq!(a.card.as_deref(), Some("0000:01:00.0"));
        assert_eq!(a.busy_ns["gfx"], 1e9);
        // "drm-engine-capacity-*" is a capacity, not an engine.
        assert!(!a.busy_ns.contains_key("capacity-gfx"));
        // The standard keys win over amdgpu's older ones; the CPU's region
        // is not graphics memory.
        assert_eq!(a.resident, Some((2048 << 10) + 1024));
        let x = parse_fdinfo(XE).unwrap();
        assert_eq!(x.cycles["rcs"], (1000, 10000));
        assert_eq!(x.resident, Some(3 << 20));
        // Not a GPU file at all.
        assert_eq!(parse_fdinfo("pos:\t0\nflags:\t02\n"), None);
    }

    #[test]
    fn usage_per_engine_kind() {
        let before = parse_fdinfo(AMDGPU).unwrap();
        let mut now = before.clone();
        // 0.25 s of gfx work and 0.1 s of encoding in 0.5 s.
        *now.busy_ns.get_mut("gfx").unwrap() += 250_000_000.0;
        *now.busy_ns.get_mut("enc_1").unwrap() += 50_000_000.0;
        let cards = usage_between(&[before], &[now], 500_000_000.0);
        assert_eq!(cards.len(), 1);
        let card = &cards[0];
        assert_eq!(card.card.as_deref(), Some("0000:01:00.0"));
        assert!((card.busy() - 0.5).abs() < 1e-6);
        let engine = |c| card.engines.iter().find(|(e, _)| *e == c).map(|(_, s)| *s);
        assert_eq!(engine(EngineClass::Render3d), Some(0.5));
        assert_eq!(engine(EngineClass::Compute), Some(0.0));
        // enc and enc_1 are both the encoder: the busier one.
        assert!((engine(EngineClass::VideoEncode).unwrap() - 0.1).abs() < 1e-6);
        assert_eq!(card.memory, Some((2048 << 10) + 1024));
    }

    #[test]
    fn xe_usage_comes_from_cycles() {
        let before = parse_fdinfo(XE).unwrap();
        let mut now = before.clone();
        now.cycles.insert("rcs".into(), (1000 + 300, 10000 + 1000));
        let cards = usage_between(&[before], &[now], 1e9);
        assert!((cards[0].busy() - 0.3).abs() < 1e-6);
    }

    #[test]
    fn two_cards_are_kept_apart() {
        let amd = parse_fdinfo(AMDGPU).unwrap();
        let xe = parse_fdinfo(XE).unwrap();
        let mut amd_now = amd.clone();
        *amd_now.busy_ns.get_mut("gfx").unwrap() += 100_000_000.0;
        let cards = usage_between(&[amd, xe.clone()], &[amd_now, xe], 1e9);
        assert_eq!(cards.len(), 2);
        let by = |id: &str| {
            cards
                .iter()
                .find(|c| c.card.as_deref() == Some(id))
                .unwrap()
        };
        assert!((by("0000:01:00.0").busy() - 0.1).abs() < 1e-6);
        assert_eq!(by("0000:00:02.0").busy(), 0.0);
    }

    #[test]
    fn engines_with_several_instances_are_divided() {
        let text = "drm-driver:\ti915\ndrm-client-id:\t1\n\
            drm-engine-video:\t2000000000 ns\ndrm-engine-capacity-video:\t2\n";
        assert_eq!(parse_fdinfo(text).unwrap().busy_ns["video"], 1e9);
        // xe: two video engines, each busy half the time: half the class.
        let xe = |busy: u64, total: u64| {
            format!(
                "drm-driver:\txe\ndrm-client-id:\t1\ndrm-cycles-vcs:\t{busy}\n\
                 drm-total-cycles-vcs:\t{total}\ndrm-engine-capacity-vcs:\t2\n"
            )
        };
        let before = parse_fdinfo(&xe(0, 0)).unwrap();
        let now = parse_fdinfo(&xe(1000, 1000)).unwrap();
        let cards = usage_between(&[before], &[now], 1e9);
        assert!((cards[0].busy() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn a_new_client_shows_memory_but_no_use_yet() {
        let now = parse_fdinfo(AMDGPU).unwrap();
        let cards = usage_between(&[], &[now], 1e9);
        assert_eq!(cards[0].busy(), 0.0);
        assert!(cards[0].engines.is_empty());
        assert!(cards[0].memory.is_some());
    }

    #[test]
    fn a_counter_that_goes_back_counts_as_idle() {
        let before = parse_fdinfo(AMDGPU).unwrap();
        let mut now = before.clone();
        *now.busy_ns.get_mut("gfx").unwrap() = 0.0;
        let cards = usage_between(&[before], &[now], 1e9);
        assert_eq!(cards[0].busy(), 0.0);
    }

    #[test]
    fn a_reused_pid_starts_from_scratch() {
        let mut tracker = GpuTracker::default();
        let t0 = Stamp::now();
        let first = parse_fdinfo(AMDGPU).unwrap();
        tracker.usage(500, 100, vec![first.clone()], t0);
        // Another process got pid 500, with a busier counter.
        let mut other = first;
        *other.busy_ns.get_mut("gfx").unwrap() += 900_000_000.0;
        let cards = tracker.usage(500, 200, vec![other], t0.plus(Duration::from_secs(1)));
        assert_eq!(cards[0].busy(), 0.0);
    }

    #[test]
    fn readings_across_a_suspend_are_not_compared() {
        let mut tracker = GpuTracker::default();
        let t0 = Stamp::now();
        let first = parse_fdinfo(AMDGPU).unwrap();
        tracker.usage(1, 1, vec![first.clone()], t0);
        let mut later = first;
        *later.busy_ns.get_mut("gfx").unwrap() += 500_000_000.0;
        let woke = t0.plus_with_sleep(Duration::from_secs(1), Duration::from_secs(3600));
        let cards = tracker.usage(1, 1, vec![later], woke);
        assert_eq!(cards[0].busy(), 0.0);
    }

    #[test]
    fn sizes_with_units() {
        assert_eq!(parse_size("12"), Some(12));
        assert_eq!(parse_size("2 KiB"), Some(2048));
        assert_eq!(parse_size("3 MiB"), Some(3 << 20));
        assert_eq!(parse_size("x"), None);
    }
}
