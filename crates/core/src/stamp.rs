//! Time stamps for counters read twice: the time between two readings, or
//! nothing when the two cannot be compared.
//!
//! Busy counters (DRM fdinfo, Intel's RC6 time) are turned into a share of
//! the time that passed. That only works when the machine was running the
//! whole time: across a system suspend the monotonic clock stops while some
//! counters do not, or the other way round, and long gaps happen when the
//! sampler was paused. Such a pair of readings is dropped and the later one
//! becomes the new starting point.

use std::time::{Duration, Instant};

/// Readings further apart than this are not compared.
pub const MAX_GAP: Duration = Duration::from_secs(15);

/// How much longer the boot clock (which counts suspend) may run than the
/// monotonic clock (which does not) before the machine is taken to have
/// slept in between.
const SUSPEND_SLACK: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
pub struct Stamp {
    mono: Instant,
    boot: Option<Duration>,
}

impl Stamp {
    pub fn now() -> Self {
        Self {
            mono: Instant::now(),
            boot: boot_clock(),
        }
    }

    /// The time from `earlier` to this stamp; `None` when the machine was
    /// suspended in between or the gap is longer than [`MAX_GAP`].
    pub fn since(&self, earlier: &Stamp) -> Option<Duration> {
        let wall = self.mono.saturating_duration_since(earlier.mono);
        if wall > MAX_GAP {
            return None;
        }
        if let (Some(then), Some(now)) = (earlier.boot, self.boot) {
            if now.saturating_sub(then) > wall + SUSPEND_SLACK {
                return None;
            }
        }
        Some(wall)
    }

    /// The moment `by` before this one, for a value read that long ago.
    #[must_use]
    pub fn minus(&self, by: Duration) -> Self {
        Self {
            mono: self.mono.checked_sub(by).unwrap_or(self.mono),
            boot: self.boot.map(|b| b.saturating_sub(by)),
        }
    }

    /// A stamp `by` later than this one, for tests.
    pub fn plus(&self, by: Duration) -> Self {
        Self {
            mono: self.mono + by,
            boot: self.boot.map(|b| b + by),
        }
    }

    /// As [`Stamp::plus`], with the machine asleep for `slept` in between.
    pub fn plus_with_sleep(&self, by: Duration, slept: Duration) -> Self {
        Self {
            mono: self.mono + by,
            boot: Some(self.boot.unwrap_or_default() + by + slept),
        }
    }
}

/// `CLOCK_BOOTTIME`: like the monotonic clock, but it keeps counting while
/// the machine is suspended.
fn boot_clock() -> Option<Duration> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid clock id and a pointer to a local timespec.
    let ok = unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) } == 0;
    let secs = u64::try_from(ts.tv_sec).ok()?;
    let nanos = u32::try_from(ts.tv_nsec).ok()?;
    ok.then(|| Duration::new(secs, nanos))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_readings_compare() {
        let a = Stamp::now();
        let b = a.plus(Duration::from_secs(1));
        assert_eq!(b.since(&a), Some(Duration::from_secs(1)));
    }

    #[test]
    fn a_suspend_or_a_long_gap_starts_over() {
        let a = Stamp::now();
        let slept = a.plus_with_sleep(Duration::from_secs(1), Duration::from_secs(600));
        assert_eq!(slept.since(&a), None);
        let late = a.plus(MAX_GAP + Duration::from_secs(1));
        assert_eq!(late.since(&a), None);
    }
}
