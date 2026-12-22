//! Free and used space of a mounted filesystem.
//!
//! `statvfs` reads the real filesystem and cannot be pointed at a fake root,
//! so it sits behind [`SpaceProbe`] and tests swap in their own numbers.

use super::MountEntry;
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Space on one filesystem, in bytes, counted like `df`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    pub used: u64,
    /// Free space an unprivileged user can still write; smaller than
    /// total − used because of blocks reserved for root.
    pub available: u64,
}

impl Space {
    /// Build from `statvfs` block counts.
    pub fn from_blocks(blocks: u64, free: u64, available: u64, block_size: u64) -> Self {
        Self {
            total: blocks.saturating_mul(block_size),
            used: blocks.saturating_sub(free).saturating_mul(block_size),
            available: available.saturating_mul(block_size),
        }
    }

    /// Used share as `df` shows it: used / (used + available), 0.0..=1.0.
    pub fn used_fraction(&self) -> f32 {
        let whole = self.used.saturating_add(self.available);
        if whole == 0 {
            0.0
        } else {
            (self.used as f64 / whole as f64).clamp(0.0, 1.0) as f32
        }
    }
}

/// Where the space numbers come from. Shared by two threads when one of
/// them is stuck (see [`SpaceWorker`]).
pub trait SpaceProbe: Send + Sync {
    /// `None` when the mount point cannot be asked (gone, no permission).
    fn space(&self, mount_point: &Path) -> Option<Space>;
}

/// The real probe: `statvfs(2)`. Only ever called on local, disk-backed
/// filesystems, never on a network server's; it can still hang on a failing
/// drive, so it runs on a thread of its own.
#[derive(Debug, Default, Clone, Copy)]
pub struct Statvfs;

impl SpaceProbe for Statvfs {
    fn space(&self, mount_point: &Path) -> Option<Space> {
        match rustix::fs::statvfs(mount_point) {
            Ok(s) => Some(Space::from_blocks(
                s.f_blocks, s.f_bfree, s.f_bavail, s.f_frsize,
            )),
            Err(error) => {
                tracing::debug!(mount_point = %mount_point.display(), %error, "statvfs failed");
                None
            }
        }
    }
}

/// How long a tick waits for the space of the filesystems. `statvfs`
/// answers in microseconds, but on a failing drive (or a stuck mount) it can
/// hang for minutes; then its last known values stay and everything else
/// keeps updating.
pub const SPACE_WAIT: Duration = Duration::from_millis(200);

/// One filesystem's answer; `None` when it cannot be asked.
type Answer = (MountEntry, Option<Space>);

/// A thread working through one list after another. It sends each answer as
/// it has it, so what is missing tells which filesystem holds it up.
struct Thread {
    requests: mpsc::Sender<Vec<MountEntry>>,
    results: mpsc::Receiver<Answer>,
}

/// A filesystem that did not answer, with the thread that waits for it.
struct Stuck {
    entry: MountEntry,
    results: mpsc::Receiver<Answer>,
}

/// What came back in time.
#[derive(Default)]
pub(crate) struct Answers {
    pub answers: Vec<Answer>,
    /// A filesystem got stuck on this call, and the ones after it were not
    /// asked: ask again soon.
    pub interrupted: bool,
}

/// Asks a [`SpaceProbe`] on its own thread. A filesystem that does not
/// answer keeps that thread; the others go on with a new one, and it is
/// not asked again until it answers.
pub(crate) struct SpaceWorker {
    probe: Arc<dyn SpaceProbe>,
    thread: Option<Thread>,
    stuck: Vec<Stuck>,
}

impl SpaceWorker {
    pub fn new(probe: Box<dyn SpaceProbe>) -> Self {
        Self {
            probe: Arc::from(probe),
            thread: None,
            stuck: Vec::new(),
        }
    }

    /// `None` when the thread cannot start.
    fn spawn(&self) -> Option<Thread> {
        let (requests, todo) = mpsc::channel::<Vec<MountEntry>>();
        let (done, results) = mpsc::channel();
        let probe = Arc::clone(&self.probe);
        std::thread::Builder::new()
            .name("corewatch-space".into())
            .spawn(move || {
                // Ends when `requests` or `results` is dropped.
                for entry in todo.into_iter().flatten() {
                    let space = probe.space(&entry.mount_point);
                    if done.send((entry, space)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| tracing::warn!("cannot start the filesystem space thread: {e}"))
            .ok()?;
        Some(Thread { requests, results })
    }

    /// Ask for the space of `entries` and wait up to [`SPACE_WAIT`]. What
    /// is not in the answers did not answer: its old values should stay.
    pub fn ask(&mut self, entries: Vec<MountEntry>) -> Answers {
        let mut out = Answers::default();
        self.stuck.retain(|stuck| match stuck.results.try_recv() {
            Ok(answer) => {
                tracing::info!(
                    mount_point = %answer.0.mount_point.display(),
                    "filesystem answers again"
                );
                out.answers.push(answer);
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => false,
        });
        let entries: Vec<MountEntry> = entries
            .into_iter()
            .filter(|e| {
                !self.stuck.iter().any(|s| s.entry == *e)
                    && !out.answers.iter().any(|(answered, _)| answered == e)
            })
            .collect();
        if self.thread.is_none() {
            self.thread = self.spawn();
        }
        let Some(thread) = &self.thread else {
            return out;
        };
        if thread.requests.send(entries.clone()).is_err() {
            self.thread = None;
            return out;
        }
        let deadline = Instant::now() + SPACE_WAIT;
        for entry in entries {
            let wait = deadline.saturating_duration_since(Instant::now());
            match thread.results.recv_timeout(wait) {
                Ok(answer) => out.answers.push(answer),
                Err(_) => {
                    tracing::warn!(
                        mount_point = %entry.mount_point.display(),
                        "a filesystem does not answer; its space is not updated"
                    );
                    out.interrupted = true;
                    // Its thread stops once it has answered: nobody can
                    // send it another list.
                    if let Some(Thread { results, .. }) = self.thread.take() {
                        self.stuck.push(Stuck { entry, results });
                    }
                    break;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_like_df() {
        // 1000 blocks of 4 KiB, 400 free, 350 of those usable by normal users.
        let s = Space::from_blocks(1000, 400, 350, 4096);
        assert_eq!(s.total, 4_096_000);
        assert_eq!(s.used, 600 * 4096);
        assert_eq!(s.available, 350 * 4096);
        assert!((s.used_fraction() - 600.0 / 950.0).abs() < 1e-6);
    }

    #[test]
    fn empty_filesystem_has_zero_share() {
        assert_eq!(Space::default().used_fraction(), 0.0);
    }

    #[test]
    fn root_directory_can_be_asked() {
        let s = Statvfs.space(Path::new("/")).expect("statvfs on /");
        assert!(s.total > 0);
    }
}
