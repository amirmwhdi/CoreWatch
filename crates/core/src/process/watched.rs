//! What of the processes someone is looking at.
//!
//! Each kind of reading costs a file (or many) per process, so a scan makes
//! only those the pages on screen show.

use std::ops::BitOr;
use std::sync::atomic::{AtomicU8, Ordering};

/// A set of the readings a scan can make.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Parts(u8);

impl Parts {
    /// Nobody looks: the processes are only counted, now and then.
    pub const NONE: Self = Self(0);
    /// The list itself: names, users, processor time and memory.
    pub const LIST: Self = Self(1);
    /// The list with each process's TCP speeds.
    pub const NETWORK: Self = Self(1 | 1 << 1);
    /// The list with each process's storage speeds.
    pub const DISK: Self = Self(1 | 1 << 2);
    /// The list with what each process does on the graphics cards.
    pub const GPU: Self = Self(1 | 1 << 3);
    pub const ALL: Self = Self(1 | 1 << 1 | 1 << 2 | 1 << 3);

    /// Whether everything in `parts` is in this set.
    pub const fn has(self, parts: Self) -> bool {
        self.0 & parts.0 == parts.0
    }
}

impl BitOr for Parts {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// The [`Parts`] wanted now: the pages set them, the collector's thread
/// reads them at every scan.
#[derive(Debug)]
pub struct Watched(AtomicU8);

impl Watched {
    pub const fn new(parts: Parts) -> Self {
        Self(AtomicU8::new(parts.0))
    }

    pub fn set(&self, parts: Parts) {
        self.0.store(parts.0, Ordering::Relaxed);
    }

    pub fn get(&self) -> Parts {
        Parts(self.0.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reading_brings_the_list() {
        for parts in [Parts::NETWORK, Parts::DISK, Parts::GPU] {
            assert!(parts.has(Parts::LIST) && Parts::ALL.has(parts));
            assert!(!Parts::LIST.has(parts) && !Parts::NONE.has(parts));
        }
        assert!(!(Parts::NETWORK | Parts::DISK).has(Parts::GPU));
        let watched = Watched::new(Parts::NONE);
        watched.set(Parts::GPU | Parts::NETWORK);
        assert!(watched.get().has(Parts::NETWORK));
        assert!(!watched.get().has(Parts::DISK));
    }
}
