//! When a card is read and when it is left alone, so that a laptop's card
//! can fall asleep. Pure state, tested on its own.

use std::time::{Duration, Instant};

/// How long an NVIDIA laptop card must show no load before NVML is closed
/// so it can sleep.
pub const NVML_IDLE_CLOSE: Duration = Duration::from_secs(5);
/// After closing NVML for an idle card, how long to wait before opening it
/// again while the card stays awake (something else, an external display
/// for one, may be keeping it awake). Also the wait after NVML failed to
/// start.
pub const NVML_REOPEN_AFTER: Duration = Duration::from_secs(30);

/// When NVML should be open. Pure state, tested on its own.
#[derive(Debug, Default)]
pub struct NvmlPolicy {
    /// Since when every NVIDIA card has shown no load.
    idle_since: Option<Instant>,
    /// No opening before this time.
    pub(super) closed_until: Option<Instant>,
}

/// What [`NvmlPolicy::step`] asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum NvmlAction {
    Open,
    Close,
    Keep,
}

impl NvmlPolicy {
    /// One tick. `runtime_pm`: a laptop card that sleeps when unused.
    /// `awake`: some NVIDIA card is awake now. `idle`: NVML is open and
    /// every card it reads shows no load.
    pub fn step(
        &mut self,
        now: Instant,
        runtime_pm: bool,
        awake: bool,
        open: bool,
        idle: bool,
    ) -> NvmlAction {
        if !awake {
            self.idle_since = None;
            return if open {
                NvmlAction::Close
            } else {
                NvmlAction::Keep
            };
        }
        if !open {
            let waiting = self.closed_until.is_some_and(|until| now < until);
            return if waiting {
                NvmlAction::Keep
            } else {
                self.closed_until = None;
                NvmlAction::Open
            };
        }
        if !runtime_pm || !idle {
            self.idle_since = None;
            return NvmlAction::Keep;
        }
        let since = *self.idle_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= NVML_IDLE_CLOSE {
            self.idle_since = None;
            self.closed_until = Some(now + NVML_REOPEN_AFTER);
            NvmlAction::Close
        } else {
            NvmlAction::Keep
        }
    }

    /// Do not try to open again before `now` + [`NVML_REOPEN_AFTER`].
    pub fn back_off(&mut self, now: Instant) {
        self.closed_until = Some(now + NVML_REOPEN_AFTER);
    }
}

/// How long a discrete card must be idle before it is left alone.
pub const REST_AFTER_IDLE: Duration = Duration::from_secs(5);
/// How long it is left alone, to fall asleep if it can.
pub const REST_FOR: Duration = Duration::from_secs(30);
/// After a rest in which the card did not fall asleep (a display or
/// something else keeps it awake), how long to read it without resting.
pub const STAY_AWAKE_FOR: Duration = Duration::from_secs(600);

/// When to leave an idle discrete card alone so it can fall asleep.
///
/// amdgpu, xe and i915 count every read of their sysfs files as use: each
/// one starts the card's autosuspend delay over, so a card read every
/// second never sleeps. A card that sleeps when unused (runtime power
/// management on) and has been idle for [`REST_AFTER_IDLE`] is therefore
/// not read for [`REST_FOR`]; only its power state is, which costs
/// nothing. If it fell asleep, fine; if it is still awake afterwards,
/// something keeps it awake, and it is read normally for
/// [`STAY_AWAKE_FOR`]. NVIDIA cards have [`NvmlPolicy`] instead.
#[derive(Debug, Default)]
pub struct SleepPolicy {
    idle_since: Option<Instant>,
    resting_until: Option<Instant>,
    awake_until: Option<Instant>,
}

impl SleepPolicy {
    /// One tick of an awake card: whether to read it. `idle`: its last
    /// reading showed (almost) no load.
    pub fn read(&mut self, now: Instant, runtime_pm: bool, idle: bool) -> bool {
        if !runtime_pm {
            return true;
        }
        if let Some(until) = self.resting_until {
            if now < until {
                return false;
            }
            // Rested and still awake: it is kept awake by something else.
            self.resting_until = None;
            self.awake_until = Some(now + STAY_AWAKE_FOR);
        }
        if !idle || self.awake_until.is_some_and(|until| now < until) {
            self.idle_since = None;
            return true;
        }
        let since = *self.idle_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= REST_AFTER_IDLE {
            self.idle_since = None;
            self.resting_until = Some(now + REST_FOR);
            return false;
        }
        true
    }

    /// The card fell asleep: start over when it wakes.
    pub fn asleep(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvml_lets_a_laptop_card_sleep() {
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        let mut p = NvmlPolicy::default();
        // Asleep at start: NVML is not opened.
        assert_eq!(p.step(at(0), true, false, false, false), NvmlAction::Keep);
        // A game wakes the card: open, and keep it open while it works.
        assert_eq!(p.step(at(1), true, true, false, false), NvmlAction::Open);
        assert_eq!(p.step(at(2), true, true, true, false), NvmlAction::Keep);
        // The game ends: idle for a few seconds, then closed.
        assert_eq!(p.step(at(3), true, true, true, true), NvmlAction::Keep);
        assert_eq!(p.step(at(7), true, true, true, true), NvmlAction::Keep);
        assert_eq!(p.step(at(8), true, true, true, true), NvmlAction::Close);
        // Still awake (autosuspend delay): not opened again right away.
        assert_eq!(p.step(at(9), true, true, false, false), NvmlAction::Keep);
        assert_eq!(p.step(at(37), true, true, false, false), NvmlAction::Keep);
        // Something else keeps it awake: open again after the pause.
        assert_eq!(p.step(at(38), true, true, false, false), NvmlAction::Open);
    }

    #[test]
    fn nvml_closes_when_the_card_falls_asleep() {
        let now = Instant::now();
        let mut p = NvmlPolicy::default();
        assert_eq!(p.step(now, true, false, true, false), NvmlAction::Close);
    }

    #[test]
    fn nvml_stays_open_on_a_desktop_card() {
        let t0 = Instant::now();
        let mut p = NvmlPolicy::default();
        assert_eq!(p.step(t0, false, true, false, false), NvmlAction::Open);
        let later = t0 + Duration::from_secs(3600);
        assert_eq!(p.step(later, false, true, true, true), NvmlAction::Keep);
    }

    #[test]
    fn an_idle_card_is_left_alone_to_sleep() {
        let t0 = Instant::now();
        let at = |secs: u64| t0 + Duration::from_secs(secs);
        let mut p = SleepPolicy::default();
        // Busy: read every tick.
        assert!(p.read(at(0), true, false));
        // Idle for a few seconds: then left alone.
        assert!(p.read(at(1), true, true));
        assert!(p.read(at(5), true, true));
        assert!(!p.read(at(6), true, true));
        assert!(!p.read(at(35), true, true));
        // Still awake after the rest: something keeps it awake, so it is
        // read again, idle or not, for a long while.
        assert!(p.read(at(36), true, true));
        assert!(p.read(at(300), true, true));
        // A card without runtime power management is always read.
        let mut desktop = SleepPolicy::default();
        assert!(desktop.read(at(0), false, true));
        assert!(desktop.read(at(100), false, true));
    }
}
