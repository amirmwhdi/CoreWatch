//! PCI Express traffic, measured beside the sampler.
//!
//! NVML counts the traffic of a card over 20 ms and only then answers, once
//! for each direction. On the sampler's thread that would hold up every
//! page for 40 ms per card and tick, so a thread of its own asks, and a
//! tick takes the last answer.

use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

/// Bytes per second received and sent.
pub type Traffic = (u64, u64);

type Latest = Arc<Mutex<HashMap<usize, Option<Traffic>>>>;

/// Measures devices named by a number. Dropping it waits for a measurement
/// that is running, so that nothing uses the library after it is closed.
pub struct PcieMeter {
    ask: Option<SyncSender<usize>>,
    latest: Latest,
    thread: Option<JoinHandle<()>>,
}

impl PcieMeter {
    /// `measure` may take its time.
    pub fn new(measure: impl Fn(usize) -> Option<Traffic> + Send + 'static) -> Self {
        // Room for one tick's cards; a full queue skips a measurement.
        let (ask, todo) = sync_channel::<usize>(16);
        let latest = Latest::default();
        let results = Arc::clone(&latest);
        let thread = std::thread::Builder::new()
            .name("tuxvitals-pcie".into())
            .spawn(move || {
                for device in todo {
                    let traffic = measure(device);
                    results
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(device, traffic);
                }
            })
            .map_err(|e| tracing::warn!("cannot start the PCIe traffic thread: {e}"))
            .ok();
        Self {
            ask: Some(ask),
            latest,
            thread,
        }
    }

    /// The last measurement, and ask for the next; `None` until there is
    /// one. Never waits.
    pub fn read(&self, device: usize) -> Option<Traffic> {
        if let Some(ask) = &self.ask {
            let _ = ask.try_send(device);
        }
        *self
            .latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&device)?
    }
}

impl Drop for PcieMeter {
    fn drop(&mut self) {
        self.ask = None; // ends the thread's loop
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_slow_measurement_holds_nobody_up() {
        let meter = PcieMeter::new(|device| {
            std::thread::sleep(Duration::from_millis(100));
            Some((device as u64, 7))
        });
        let started = Instant::now();
        assert_eq!(meter.read(3), None);
        assert!(started.elapsed() < Duration::from_millis(50));
        let deadline = started + Duration::from_secs(5);
        while meter.read(3).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(meter.read(3), Some((3, 7)));
    }
}
