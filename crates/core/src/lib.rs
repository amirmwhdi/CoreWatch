//! Data collection for TuxVitals.
//!
//! This crate turns kernel files (`/proc`, `/sys`) into typed numbers. It knows
//! nothing about GTK, formatting or translation: fractions are 0.0..=1.0 and
//! sizes are bytes. The app decides how to show them.
//!
//! Every resource is one [`Collector`] that fills one field of [`Snapshot`].
//! The [`Sampler`] runs all collectors on a background thread.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

pub mod battery;
pub mod check;
pub mod collector;
pub mod cpu;
pub mod disk;
pub mod dump;
pub mod error;
pub mod gpu;
pub mod helper;
pub mod memory;
pub mod network;
pub mod pressure;
pub mod process;
pub mod root;
pub mod sampler;
pub mod sensors;
pub mod snapshot;
pub mod stamp;
pub mod system;
pub mod throttle;

pub use collector::Collector;
pub use error::{CollectError, ErrorChain};
pub use root::{in_flatpak, SysRoot};
pub use sampler::{Sampler, SamplerCommand, SamplerHandle};
pub use snapshot::Snapshot;

/// Give memory that was freed back to the system. The C library keeps it for
/// the next use, which may never come: making the graphics driver's shaders
/// the first time leaves a hundred megabytes. Takes a few milliseconds; other
/// C libraries than glibc need no such call.
pub fn release_free_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: malloc_trim takes no pointer and may be called from any thread.
    unsafe {
        libc::malloc_trim(0);
    }
}
