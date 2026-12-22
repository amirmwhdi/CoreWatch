//! `/proc/stat` parsing and usage math.
//!
//! `/proc/stat` holds cumulative time counters, not usage. Usage is the busy
//! share of the difference between two reads.

use crate::CollectError;

const WHAT: &str = "/proc/stat";

/// Cumulative busy and idle time of one CPU (or all of them), in kernel ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuTimes {
    pub busy: u64,
    pub idle: u64,
    /// Time a virtual machine's CPU waited while the host ran something
    /// else ("steal"): neither this system's work nor idle.
    pub steal: u64,
}

impl CpuTimes {
    pub fn total(&self) -> u64 {
        self.busy
            .saturating_add(self.idle)
            .saturating_add(self.steal)
    }

    /// Share of the time the host took away (virtual machines), 0.0..=1.0.
    pub fn steal_since(&self, prev: &CpuTimes) -> f32 {
        let total = self.total().saturating_sub(prev.total());
        if total == 0 {
            return 0.0;
        }
        let steal = self.steal.saturating_sub(prev.steal);
        (steal as f64 / total as f64).clamp(0.0, 1.0) as f32
    }

    /// Busy share between `prev` and `self`, in 0.0..=1.0.
    pub fn usage_since(&self, prev: &CpuTimes) -> f32 {
        let total = self.total().saturating_sub(prev.total());
        if total == 0 {
            return 0.0;
        }
        let busy = self.busy.saturating_sub(prev.busy);
        (busy as f64 / total as f64).clamp(0.0, 1.0) as f32
    }
}

/// Counters of one logical core, with the kernel's core number.
///
/// The number comes from the `cpuN` label, so offline cores leave a gap
/// instead of shifting every core after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreTimes {
    pub id: usize,
    pub times: CpuTimes,
}

/// Parsed `/proc/stat`: the aggregate line and one entry per online core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatTimes {
    pub total: CpuTimes,
    pub cores: Vec<CoreTimes>,
}

/// Parse `/proc/stat`.
///
/// Columns: user nice system idle iowait irq softirq steal [guest guest_nice].
/// Guest time is already included in user time, so it is ignored.
pub fn parse_stat(text: &str) -> Result<StatTimes, CollectError> {
    let mut total = None;
    let mut cores = Vec::new();

    for line in text.lines() {
        let mut fields = line.split_ascii_whitespace();
        let Some(label) = fields.next() else { continue };
        let Some(suffix) = label.strip_prefix("cpu") else {
            continue;
        };

        let mut values = [0u64; 8];
        let mut count = 0;
        for (i, field) in fields.take(8).enumerate() {
            values[i] = field
                .parse::<u64>()
                .map_err(|e| CollectError::parse(WHAT, format!("{label}: {e}")))?;
            count += 1;
        }
        if count < 4 {
            return Err(CollectError::parse(
                WHAT,
                format!("{label}: too few columns"),
            ));
        }
        let times = CpuTimes {
            busy: [0, 1, 2, 5, 6]
                .iter()
                .fold(0, |sum: u64, i| sum.saturating_add(values[*i])),
            idle: values[3].saturating_add(values[4]),
            steal: values[7],
        };

        if suffix.is_empty() {
            total = Some(times);
        } else {
            let id = suffix
                .parse()
                .map_err(|_| CollectError::parse(WHAT, format!("bad core label {label}")))?;
            cores.push(CoreTimes { id, times });
        }
    }

    let total = total.ok_or_else(|| CollectError::parse(WHAT, "no aggregate cpu line"))?;
    Ok(StatTimes { total, cores })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "cpu  100 0 100 800 0 0 0 0 0 0\n\
                     cpu0 50 0 50 400 0 0 0 0 0 0\n\
                     cpu1 50 0 50 400 0 0 0 0 0 0\n\
                     intr 1\nctxt 5\n";
    const B: &str = "cpu  200 0 200 1000 0 0 0 0 0 0\n\
                     cpu0 150 0 150 400 0 0 0 0 0 0\n\
                     cpu1 50 0 50 600 0 0 0 0 0 0\n\
                     intr 2\nctxt 9\n";

    #[test]
    fn usage_between_two_reads() {
        let a = parse_stat(A).unwrap();
        let b = parse_stat(B).unwrap();
        assert_eq!(b.total.usage_since(&a.total), 0.5);
        assert_eq!(b.cores[0].times.usage_since(&a.cores[0].times), 1.0);
        assert_eq!(b.cores[1].times.usage_since(&a.cores[1].times), 0.0);
    }

    #[test]
    fn no_time_passed_is_zero() {
        let a = parse_stat(A).unwrap();
        assert_eq!(a.total.usage_since(&a.total), 0.0);
    }

    #[test]
    fn counters_going_backwards_do_not_underflow() {
        let a = parse_stat(A).unwrap();
        let b = parse_stat(B).unwrap();
        assert_eq!(a.total.usage_since(&b.total), 0.0);
    }

    #[test]
    fn iowait_and_steal_are_counted_correctly() {
        // user nice system idle iowait irq softirq steal
        let s = parse_stat("cpu  1 2 3 4 5 6 7 8 9 10\n").unwrap();
        assert_eq!(s.total.busy, 1 + 2 + 3 + 6 + 7);
        assert_eq!(s.total.idle, 4 + 5);
        assert_eq!(s.total.steal, 8);
    }

    #[test]
    fn core_ids_come_from_labels() {
        let s = parse_stat("cpu  1 0 1 8\ncpu0 1 0 1 8\ncpu3 1 0 1 8\n").unwrap();
        let ids: Vec<_> = s.cores.iter().map(|c| c.id).collect();
        assert_eq!(ids, [0, 3]);
    }

    #[test]
    fn missing_aggregate_line_is_an_error() {
        assert!(parse_stat("cpu0 1 0 1 8\n").is_err());
    }

    #[test]
    fn short_line_is_an_error() {
        assert!(parse_stat("cpu  1 2\n").is_err());
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse_stat("cpu  a b c d\n").is_err());
    }
}
