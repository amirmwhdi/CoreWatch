//! Performance and efficient cores, on processors that have both.
//!
//! Intel's hybrid processors (12th generation and later) list their cores
//! by type in `/sys/devices/cpu_core/cpus` (performance) and
//! `/sys/devices/cpu_atom/cpus` (efficient), and from Arrow Lake on the
//! low-power ones apart in `/sys/devices/cpu_lowpower/cpus`. On ARM each core has a
//! `cpu_capacity`: with two sizes the larger are performance cores and the
//! smaller efficient ones; with three (phones' and laptops' prime, big and
//! LITTLE clusters) the largest are prime cores. AMD's Zen 5 + Zen 5c
//! processors say nothing of it, but their two kinds of core top out at
//! clearly different clocks (5.1 and 3.3 GHz), which tells them apart.
//! Everything else has cores that are all alike.

use crate::SysRoot;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CoreKind {
    /// The one or two largest cores of a three-cluster ARM chip.
    Prime,
    /// P-core, or a "big" core.
    Performance,
    /// E-core, a "LITTLE" core, or AMD's compact Zen c core.
    Efficient,
}

/// Each logical CPU's kind, and how many physical cores of each kind there
/// are. Empty when all cores are alike.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Topology {
    kinds: HashMap<usize, CoreKind>,
    /// Physical cores (not threads) of each kind.
    pub prime_cores: usize,
    pub performance_cores: usize,
    pub efficient_cores: usize,
}

/// Two clocks this far apart are two kinds of core, not a favored core.
const CLOCK_GAP: f64 = 1.25;

/// ARM cores this close in capacity are one kind: chips are sorted by how
/// fast they came out, and two clusters of the same core can differ by a
/// few percent (1007 and 1024 on some RK3588 boards).
const CAPACITY_GAP: f64 = 1.1;

impl Topology {
    /// Read once at start; `ids` are the logical CPUs `/proc/stat` lists.
    pub fn read(root: &SysRoot, ids: &[usize]) -> Self {
        let kinds = intel_hybrid(root)
            .or_else(|| arm_capacity(root, ids))
            .or_else(|| clock_tiers(root, ids));
        let Some(kinds) = kinds.filter(|k| {
            let found: HashSet<_> = k.values().collect();
            found.len() >= 2
        }) else {
            return Self::default();
        };
        let cores = |kind: CoreKind| {
            kinds
                .iter()
                .filter(|(_, k)| **k == kind)
                .map(|(cpu, _)| physical_core(root, *cpu))
                .collect::<HashSet<_>>()
                .len()
        };
        Self {
            prime_cores: cores(CoreKind::Prime),
            performance_cores: cores(CoreKind::Performance),
            efficient_cores: cores(CoreKind::Efficient),
            kinds,
        }
    }

    /// The kind of logical CPU `id`; `None` when cores are all alike.
    pub fn kind(&self, id: usize) -> Option<CoreKind> {
        self.kinds.get(&id).copied()
    }

    pub fn is_hybrid(&self) -> bool {
        !self.kinds.is_empty()
    }
}

fn intel_hybrid(root: &SysRoot) -> Option<HashMap<usize, CoreKind>> {
    let list = |dir: &str| {
        root.read_sys(&format!("devices/{dir}/cpus"))
            .ok()
            .and_then(|text| parse_cpu_list(&text))
    };
    let (p, e) = (list("cpu_core")?, list("cpu_atom")?);
    let mut kinds: HashMap<usize, CoreKind> = p
        .into_iter()
        .map(|cpu| (cpu, CoreKind::Performance))
        .collect();
    let low_power = list("cpu_lowpower").unwrap_or_default();
    kinds.extend(
        e.into_iter()
            .chain(low_power)
            .map(|cpu| (cpu, CoreKind::Efficient)),
    );
    Some(kinds)
}

/// Kinds from one number per core: the largest value is the top tier, with
/// all within [`CAPACITY_GAP`] of it. Two tiers: performance and efficient;
/// three or more: prime, performance, then efficient for all the rest.
fn tiers(values: Vec<(usize, u64)>) -> Option<HashMap<usize, CoreKind>> {
    let distinct: BTreeSet<u64> = values.iter().map(|(_, v)| *v).collect();
    // The largest value of each tier, largest first.
    let mut ranked: Vec<u64> = Vec::new();
    for v in distinct.into_iter().rev() {
        let same = ranked
            .last()
            .is_some_and(|top| *top as f64 <= v as f64 * CAPACITY_GAP);
        if !same {
            ranked.push(v);
        }
    }
    if ranked.len() < 2 {
        return None;
    }
    Some(
        values
            .into_iter()
            .map(|(cpu, v)| {
                let rank = ranked.iter().filter(|top| **top >= v).count() - 1;
                let kind = match (ranked.len(), rank) {
                    (2, 0) => CoreKind::Performance,
                    (2, _) => CoreKind::Efficient,
                    (_, 0) => CoreKind::Prime,
                    (_, 1) => CoreKind::Performance,
                    _ => CoreKind::Efficient,
                };
                (cpu, kind)
            })
            .collect(),
    )
}

fn arm_capacity(root: &SysRoot, ids: &[usize]) -> Option<HashMap<usize, CoreKind>> {
    let capacities: Vec<(usize, u64)> = ids
        .iter()
        .filter_map(|&cpu| {
            let text = root
                .read_sys(&format!("devices/system/cpu/cpu{cpu}/cpu_capacity"))
                .ok()?;
            Some((cpu, text.trim().parse().ok()?))
        })
        .collect();
    if capacities.is_empty() {
        return None;
    }
    tiers(capacities)
}

/// Two groups of cores whose top clocks are far apart (AMD Zen 5 and
/// Zen 5c). Cores of one kind differ by a few percent (favored cores): a
/// gap of [`CLOCK_GAP`] or more between exactly two groups is needed.
fn clock_tiers(root: &SysRoot, ids: &[usize]) -> Option<HashMap<usize, CoreKind>> {
    let clocks: Vec<(usize, u64)> = ids
        .iter()
        .filter_map(|&cpu| {
            let text = root
                .read_sys(&format!(
                    "devices/system/cpu/cpu{cpu}/cpufreq/cpuinfo_max_freq"
                ))
                .ok()?;
            Some((cpu, text.trim().parse().ok()?))
        })
        .collect();
    let top = clocks.iter().map(|(_, c)| *c).max()?;
    let low: Vec<u64> = clocks
        .iter()
        .map(|(_, c)| *c)
        .filter(|c| (top as f64) / (*c as f64) >= CLOCK_GAP)
        .collect();
    let low_top = low.iter().max()?;
    // The slow group must itself be one group: its clocks within the gap.
    if low
        .iter()
        .any(|c| (*low_top as f64) / (*c as f64) >= CLOCK_GAP)
    {
        return None;
    }
    Some(
        clocks
            .into_iter()
            .map(|(cpu, c)| {
                let kind = if (top as f64) / (c as f64) >= CLOCK_GAP {
                    CoreKind::Efficient
                } else {
                    CoreKind::Performance
                };
                (cpu, kind)
            })
            .collect(),
    )
}

/// Which physical core a logical CPU belongs to: the threads that share
/// it (`core_cpus_list`), else (package, core id), else the CPU itself.
/// ARM's core ids repeat from one cluster to the next: the thread list
/// does not.
fn physical_core(root: &SysRoot, cpu: usize) -> String {
    let read = |name: &str| {
        root.read_sys(&format!("devices/system/cpu/cpu{cpu}/topology/{name}"))
            .ok()
            .map(|t| t.trim().to_owned())
    };
    read("core_cpus_list")
        .or_else(|| read("thread_siblings_list"))
        .or_else(|| match (read("physical_package_id"), read("core_id")) {
            (Some(package), Some(core)) => Some(format!("{package}:{core}")),
            _ => None,
        })
        .unwrap_or_else(|| format!("cpu{cpu}"))
}

/// Parse a kernel CPU list: `"0-3,8,10-11"`.
pub fn parse_cpu_list(text: &str) -> Option<Vec<usize>> {
    let mut cpus = Vec::new();
    for part in text.trim().split(',').filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((from, to)) => {
                let (from, to): (usize, usize) = (from.parse().ok()?, to.parse().ok()?);
                if to < from || to - from > 65536 {
                    return None;
                }
                cpus.extend(from..=to);
            }
            None => cpus.push(part.parse().ok()?),
        }
    }
    Some(cpus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_lists() {
        assert_eq!(
            parse_cpu_list("0-3,8,10-11\n"),
            Some(vec![0, 1, 2, 3, 8, 10, 11])
        );
        assert_eq!(parse_cpu_list("5"), Some(vec![5]));
        assert_eq!(parse_cpu_list(""), Some(vec![]));
        assert_eq!(parse_cpu_list("3-1"), None);
        assert_eq!(parse_cpu_list("a"), None);
    }

    #[test]
    fn three_clusters_have_prime_cores() {
        let kinds = tiers(vec![(0, 400), (1, 400), (2, 900), (3, 1024)]).unwrap();
        assert_eq!(kinds[&0], CoreKind::Efficient);
        assert_eq!(kinds[&2], CoreKind::Performance);
        assert_eq!(kinds[&3], CoreKind::Prime);
        assert!(tiers(vec![(0, 1024), (1, 1024)]).is_none());
    }

    #[test]
    fn two_clusters_of_the_same_core_are_one_kind() {
        let kinds = tiers(vec![(0, 381), (1, 381), (2, 1007), (3, 1024)]).unwrap();
        assert_eq!(kinds[&0], CoreKind::Efficient);
        assert_eq!(kinds[&2], CoreKind::Performance);
        assert_eq!(kinds[&3], CoreKind::Performance);
    }
}
