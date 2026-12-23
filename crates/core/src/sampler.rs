//! The background threads that run every collector once per tick.
//!
//! The sampler does not know which modules exist: it only holds
//! `Box<dyn Collector>` and sends finished [`Snapshot`]s over a channel.
//!
//! Each collector has a thread of its own, so one that hangs (a drive or a
//! driver that does not answer) leaves only its own page without data. A
//! tick waits for the collectors at most [`PATIENCE`]; what a slower one
//! brings goes into the next snapshot.

use crate::throttle::{FailureTracker, Report};
use crate::{CollectError, Collector, Snapshot, SysRoot};
use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// One collector's name and failure history, so a permanent failure is
/// logged once and then summarized instead of once per tick.
struct Log {
    name: &'static str,
    failures: FailureTracker,
    /// Set after the collector panicked: its state may be half-updated, so
    /// it is not run again. Its page then shows "Data unavailable".
    broken: bool,
    /// When a slow tick was last logged.
    slow_logged: Option<Instant>,
}

struct Slot {
    collector: Box<dyn Collector>,
    log: Log,
}

/// What one run of a collector gave.
struct Outcome {
    snapshot: Snapshot,
    elapsed: Duration,
    /// `None`: it panicked.
    result: Option<Result<(), CollectError>>,
}

/// How long a tick waits for its collectors. They take a few milliseconds
/// together; the ones that take longer are logged.
const PATIENCE: Duration = Duration::from_millis(250);

/// The least time between two samples, also when one is asked for at once:
/// speeds are differences, and mean nothing over a few milliseconds.
const CLOSEST: Duration = Duration::from_millis(300);

/// At most one slow-tick warning per collector this often.
const SLOW_LOG_EVERY: Duration = Duration::from_secs(600);

/// Control messages sent to the running sampler thread.
pub enum SamplerCommand {
    Stop,
    SetInterval(Duration),
    /// Take a sample now, without waiting for the next tick.
    SampleNow,
}

fn run(collector: &mut dyn Collector, root: &SysRoot) -> Outcome {
    let mut snapshot = Snapshot::new();
    let started = Instant::now();
    // Collectors must not panic, but a bug in one must not end its thread
    // without a word. The panic hook logs the message and backtrace.
    let result =
        std::panic::catch_unwind(AssertUnwindSafe(|| collector.collect(root, &mut snapshot))).ok();
    Outcome {
        snapshot,
        elapsed: started.elapsed(),
        result,
    }
}

impl Log {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            failures: FailureTracker::default(),
            broken: false,
            slow_logged: None,
        }
    }

    /// Log what is worth it, and add what was collected to `snapshot`.
    fn take(&mut self, outcome: Outcome, snapshot: &mut Snapshot) {
        let name = self.name;
        let Some(result) = outcome.result else {
            tracing::error!(collector = name, "collector panicked; disabled");
            self.broken = true;
            return;
        };
        snapshot.merge(outcome.snapshot);
        let elapsed = outcome.elapsed;
        if elapsed >= PATIENCE {
            self.slow(elapsed);
        }
        let elapsed_us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        tracing::debug!(
            collector = name,
            elapsed_us,
            ok = result.is_ok(),
            "collected"
        );
        match (
            self.failures.record(result.is_ok(), Instant::now()),
            &result,
        ) {
            (Some(Report::First), Err(error)) => tracing::warn!(
                collector = name,
                error.kind = error.kind(),
                error = %error.chain(),
                "collector failed"
            ),
            (Some(Report::Ongoing { count }), Err(error)) => tracing::warn!(
                collector = name,
                error.kind = error.kind(),
                count,
                "collector still failing"
            ),
            (Some(Report::Recovered { count }), _) => tracing::info!(
                collector = name,
                failed_ticks = count,
                "collector recovered"
            ),
            _ => {}
        }
    }

    /// The collector takes, or has taken so far, `elapsed`.
    fn slow(&mut self, elapsed: Duration) {
        if self
            .slow_logged
            .is_none_or(|at| at.elapsed() >= SLOW_LOG_EVERY)
        {
            self.slow_logged = Some(Instant::now());
            tracing::warn!(
                collector = self.name,
                elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
                "collector is slow: its page may lag or show no data"
            );
        }
    }
}

/// A collector on its own thread.
struct Worker {
    log: Log,
    /// Asks for one run; dropping it ends the thread once it is idle.
    ask: mpsc::Sender<()>,
    /// Since when it has been running.
    busy: Option<Instant>,
}

/// Every collector on its own thread, and what they bring back.
struct Workers {
    list: Vec<Worker>,
    outcomes: mpsc::Receiver<(usize, Outcome)>,
}

impl Workers {
    fn start(slots: Vec<Slot>, root: &SysRoot) -> std::io::Result<Self> {
        let (done, outcomes) = mpsc::channel();
        let mut list = Vec::with_capacity(slots.len());
        for (index, mut slot) in slots.into_iter().enumerate() {
            let (ask, asked) = mpsc::channel::<()>();
            let (done, root) = (done.clone(), root.clone());
            std::thread::Builder::new()
                .name(format!("tv-{}", slot.log.name))
                .spawn(move || {
                    while asked.recv().is_ok() {
                        let outcome = run(slot.collector.as_mut(), &root);
                        let ended = outcome.result.is_none();
                        if done.send((index, outcome)).is_err() || ended {
                            break;
                        }
                    }
                })?;
            list.push(Worker {
                log: slot.log,
                ask,
                busy: None,
            });
        }
        Ok(Self { list, outcomes })
    }

    /// One tick: run every idle collector and gather what is ready within
    /// [`PATIENCE`], also from runs that began at an earlier tick.
    fn sample(&mut self) -> Snapshot {
        let mut snapshot = Snapshot::new();
        while let Ok((index, outcome)) = self.outcomes.try_recv() {
            self.finish(index, outcome, &mut snapshot);
        }
        let started = Instant::now();
        let mut waiting = 0usize;
        for worker in &mut self.list {
            if worker.busy.is_none() && !worker.log.broken && worker.ask.send(()).is_ok() {
                worker.busy = Some(started);
                waiting += 1;
            }
        }
        while waiting > 0 {
            let left = PATIENCE.saturating_sub(started.elapsed());
            let Ok((index, outcome)) = self.outcomes.recv_timeout(left) else {
                break;
            };
            // One from an earlier tick may come in between.
            if self.list.get(index).and_then(|w| w.busy) == Some(started) {
                waiting -= 1;
            }
            self.finish(index, outcome, &mut snapshot);
        }
        for worker in &mut self.list {
            if let Some(since) = worker.busy {
                worker.log.slow(since.elapsed());
            }
        }
        snapshot
    }

    fn finish(&mut self, index: usize, outcome: Outcome, snapshot: &mut Snapshot) {
        if let Some(worker) = self.list.get_mut(index) {
            worker.busy = None;
            worker.log.take(outcome, snapshot);
        }
    }
}

pub struct Sampler {
    root: SysRoot,
    interval: Duration,
    slots: Vec<Slot>,
}

impl Sampler {
    pub fn new(root: SysRoot, interval: Duration) -> Self {
        Self {
            root,
            interval,
            slots: Vec::new(),
        }
    }

    pub fn add(&mut self, collector: Box<dyn Collector>) {
        let log = Log::new(collector.name());
        self.slots.push(Slot { collector, log });
    }

    /// Number of registered collectors.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Run one tick on the calling thread, one collector after the other.
    /// Used by tests and the example.
    pub fn sample_once(&mut self) -> Snapshot {
        let mut snapshot = Snapshot::new();
        for slot in self.slots.iter_mut().filter(|s| !s.log.broken) {
            let outcome = run(slot.collector.as_mut(), &self.root);
            slot.log.take(outcome, &mut snapshot);
        }
        snapshot
    }

    /// Start the background threads.
    ///
    /// Use a channel with capacity 1: `force_send` replaces an unread snapshot,
    /// so a slow UI always gets the newest one instead of a backlog.
    pub fn spawn(self, tx: async_channel::Sender<Snapshot>) -> std::io::Result<SamplerHandle> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<SamplerCommand>();

        let mut workers = Workers::start(self.slots, &self.root)?;
        let thread = std::thread::Builder::new()
            .name("tv-sampler".into())
            .spawn(move || {
                let mut interval = self.interval;
                let mut next = Instant::now();
                'ticks: loop {
                    let sampled = Instant::now();
                    if tx.force_send(workers.sample()).is_err() {
                        break; // receiver dropped: the window is gone
                    }

                    next += interval;
                    // Fell behind: skip ticks instead of bursting.
                    next = next.max(Instant::now());
                    // Sleep until the next tick, or until shortly after this
                    // one when signaled.
                    loop {
                        let left = next.saturating_duration_since(Instant::now());
                        match cmd_rx.recv_timeout(left) {
                            Err(RecvTimeoutError::Timeout) => break,
                            Ok(SamplerCommand::SetInterval(new_interval)) => {
                                interval = new_interval;
                                next = sampled + CLOSEST.min(interval);
                            }
                            Ok(SamplerCommand::SampleNow) => {
                                next = next.min(sampled + CLOSEST);
                            }
                            Ok(SamplerCommand::Stop) | Err(RecvTimeoutError::Disconnected) => {
                                break 'ticks;
                            }
                        }
                    }
                }
                tracing::debug!("sampler stopped");
            })?;

        Ok(SamplerHandle {
            cmd: Some(cmd_tx),
            thread: Some(thread),
        })
    }
}

/// Owns the sampler thread. Dropping it stops the thread and waits for it to
/// finish: [`PATIENCE`] at the most, since a collector that hangs is left
/// behind.
pub struct SamplerHandle {
    cmd: Option<mpsc::Sender<SamplerCommand>>,
    thread: Option<JoinHandle<()>>,
}

impl SamplerHandle {
    /// Update the sampling interval of the running thread. Takes effect immediately.
    pub fn set_interval(&self, interval: Duration) {
        if let Some(cmd) = &self.cmd {
            let _ = cmd.send(SamplerCommand::SetInterval(interval));
        }
    }
}

impl SamplerHandle {
    /// Take a sample now: a page was opened that needs fresh data.
    pub fn sample_now(&self) {
        if let Some(cmd) = &self.cmd {
            let _ = cmd.send(SamplerCommand::SampleNow);
        }
    }
}

impl Drop for SamplerHandle {
    fn drop(&mut self) {
        if let Some(cmd) = self.cmd.take() {
            let _ = cmd.send(SamplerCommand::Stop);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryCollector;
    use crate::system::SystemSample;
    use std::path::Path;

    /// Hangs from its second run on, until the test lets go.
    struct Hangs {
        runs: u32,
        hold: mpsc::Receiver<()>,
    }

    impl Collector for Hangs {
        fn name(&self) -> &'static str {
            "hangs"
        }

        fn collect(&mut self, _: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
            self.runs += 1;
            if self.runs > 1 {
                let _ = self.hold.recv();
            }
            out.system = Some(SystemSample::default());
            Ok(())
        }
    }

    #[test]
    fn a_collector_that_hangs_holds_up_no_other() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/basic");
        let mut sampler = Sampler::new(SysRoot::at(base), Duration::from_millis(10));
        let (release, hold) = mpsc::channel();
        sampler.add(Box::new(Hangs { runs: 0, hold }));
        sampler.add(Box::new(MemoryCollector::default()));
        // Not the window's channel of one, where a newer snapshot takes the
        // place of an unread one: the late reading is in a single snapshot,
        // and a busy computer may not read it in time.
        let (tx, rx) = async_channel::unbounded();
        let handle = sampler.spawn(tx).unwrap();
        let first = rx.recv_blocking().unwrap();
        assert!(first.system.is_some() && first.memory.is_some());
        for _ in 0..3 {
            let next = rx.recv_blocking().unwrap();
            assert!(next.memory.is_some());
            assert!(next.system.is_none(), "still hanging");
        }
        // It answers at last: what it brings goes into a later snapshot.
        release.send(()).unwrap();
        let released = Instant::now();
        while rx.recv_blocking().unwrap().system.is_none() {
            assert!(released.elapsed() < Duration::from_secs(20), "never came");
        }
        // Hanging again, it does not hold up the end either.
        let started = Instant::now();
        drop(handle);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_sample_can_be_asked_for_at_once() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/basic");
        let mut sampler = Sampler::new(SysRoot::at(base), Duration::from_secs(60));
        sampler.add(Box::new(MemoryCollector::default()));
        let (tx, rx) = async_channel::bounded(1);
        let handle = sampler.spawn(tx).unwrap();
        rx.recv_blocking().unwrap();
        let started = Instant::now();
        handle.sample_now();
        rx.recv_blocking().unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        // Not right after the last one: a speed over no time means nothing.
        let started = Instant::now();
        for _ in 0..3 {
            handle.sample_now();
        }
        rx.recv_blocking().unwrap();
        assert!(started.elapsed() >= CLOSEST - Duration::from_millis(50));
    }
}
