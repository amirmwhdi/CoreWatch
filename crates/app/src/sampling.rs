//! How often the sampler thread reads: at the speed of Preferences while the
//! window is open, slower while Corewatch only watches from the background.

use crate::settings::AppSettings;
use corewatch_core::SamplerHandle;
use std::cell::{Cell, RefCell};
use std::time::Duration;

/// The least time between two samples while no window shows them. The alerts
/// wait ten seconds or more, so they lose nothing.
const BACKGROUND: Duration = Duration::from_secs(5);

thread_local! {
    static HANDLE: RefCell<Option<SamplerHandle>> = const { RefCell::new(None) };
    static HIDDEN: Cell<bool> = const { Cell::new(false) };
}

/// The interval for the speed of Preferences, `speed`.
fn interval(speed: Duration, hidden: bool) -> Duration {
    if hidden {
        speed.max(BACKGROUND)
    } else {
        speed
    }
}

/// Keep the running sampler; it stops with [`stop`].
pub fn started(handle: SamplerHandle) {
    let speed = AppSettings::load().speed.as_duration();
    crate::widgets::graph::set_interval(interval(speed, HIDDEN.get()));
    HANDLE.set(Some(handle));
}

/// Whether the sampler was not stopped on purpose.
pub fn running() -> bool {
    HANDLE.with_borrow(Option::is_some)
}

/// Read now, and from now on at the speed that fits. Called when the speed
/// changed, and when a page that needs fresh numbers appears.
pub fn refresh() {
    HANDLE.with_borrow(|handle| {
        if let Some(handle) = handle {
            let speed = AppSettings::load().speed.as_duration();
            let interval = interval(speed, HIDDEN.get());
            crate::widgets::graph::set_interval(interval);
            handle.set_interval(interval);
        }
    });
}

/// The window was hidden (Corewatch watches from the background) or shown.
pub fn set_hidden(hidden: bool) {
    if HIDDEN.replace(hidden) != hidden {
        refresh();
    }
}

/// Stop reading. The thread may be in the middle of a slow read, and
/// dropping the handle waits for it: another thread does the waiting, so the
/// window closes at once.
pub fn stop() {
    if let Some(handle) = HANDLE.take() {
        let spawned = std::thread::Builder::new()
            .name("corewatch-stop".into())
            .spawn(move || drop(handle));
        if let Err(error) = spawned {
            tracing::warn!(%error, "cannot stop the sampler in the background");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slower_in_the_background_and_never_faster() {
        let secs = Duration::from_secs;
        assert_eq!(interval(secs(1), false), secs(1));
        assert_eq!(interval(secs(1), true), BACKGROUND);
        assert_eq!(interval(secs(9), true), secs(9));
    }
}
