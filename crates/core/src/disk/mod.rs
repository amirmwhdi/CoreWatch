//! Disk module: activity and speed per physical disk, space per filesystem.

mod devices;
mod diskstats;
mod mountinfo;
mod space;

pub use diskstats::{parse_diskstats, DiskStat, IoCounters, SECTOR_BYTES};
pub use mountinfo::{local_filesystems, parse_mountinfo, pool, MountEntry};
pub use space::{Space, SpaceProbe, Statvfs, SPACE_WAIT};

use crate::pressure::{self, Pressure, Resource};
use crate::{CollectError, Collector, Snapshot, SysRoot};
use devices::DeviceInfo;
use space::SpaceWorker;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

/// Filesystem space changes slowly; read it once every this many ticks.
pub const FS_EVERY: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskKind {
    Nvme,
    Ssd,
    Hdd,
    /// Cards and sticks the kernel marks removable.
    Removable,
    /// A drive on USB: an external SSD or hard disk. USB bridges report
    /// every drive as rotating and few as removable, so neither tells.
    Usb,
    /// eMMC soldered on the board (single-board computers, Chromebooks).
    Emmc,
}

/// One physical disk in one sample.
#[derive(Debug, Clone, PartialEq)]
pub struct DiskDevice {
    /// Kernel name, e.g. `"nvme0n1"`.
    pub name: String,
    /// Trimmed model string; the kernel name when the disk reports none.
    pub model: String,
    pub kind: DiskKind,
    /// Capacity in bytes.
    pub size: u64,
    /// Bytes per second since the previous sample; `None` on the first
    /// sample after the disk appeared.
    pub read_bps: Option<u64>,
    pub write_bps: Option<u64>,
    /// Share of time the disk was busy, 0.0..=1.0; `None` like the speeds.
    pub busy: Option<f32>,
    /// Bytes read and written since boot.
    pub read_total: u64,
    pub written_total: u64,
    /// The drive's temperature in °C, when it has a sensor.
    pub temp_c: Option<f32>,
}

/// One mounted local filesystem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filesystem {
    /// Where it is mounted; its device inside Flatpak, which does not see
    /// the machine's own mount points.
    pub mount_point: PathBuf,
    /// Device it lives on, e.g. `"/dev/nvme0n1p2"`; the pool on ZFS.
    pub source: String,
    pub fs_type: String,
    /// Mounted read-only: its use never changes, and it is no news that it
    /// is full.
    pub read_only: bool,
    pub space: Space,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiskSample {
    /// Sorted by kernel name.
    pub disks: Vec<DiskDevice>,
    /// Sorted by mount point.
    pub filesystems: Vec<Filesystem>,
    /// How much of the time tasks waited for disk I/O; `None` without PSI.
    pub pressure: Option<Pressure>,
}

impl DiskSample {
    /// Read plus write speed of every disk together, in bytes per second.
    pub fn total_bps(&self) -> u64 {
        self.disks
            .iter()
            .map(|d| {
                d.read_bps
                    .unwrap_or(0)
                    .saturating_add(d.write_bps.unwrap_or(0))
            })
            .fold(0, u64::saturating_add)
    }
}

pub struct DiskCollector {
    space: SpaceWorker,
    prev: HashMap<String, IoCounters>,
    prev_at: Instant,
    info: HashMap<String, DeviceInfo>,
    /// What each filesystem last answered, ZFS datasets one by one.
    known: Vec<Filesystem>,
    /// The list shown: `known`, with ZFS datasets added up to their pools.
    filesystems: Vec<Filesystem>,
    /// Ticks left until the next filesystem refresh; 0 = refresh now.
    fs_countdown: u32,
    mountinfo_failed: bool,
    /// Inside Flatpak the mount points are the sandbox's own (`/usr`): the
    /// numbers are the drive's, the folder is not.
    sandboxed: bool,
}

impl DiskCollector {
    /// Reads `diskstats` once to prime the counters, so the first sample
    /// already holds real speeds. Fails only when `diskstats` is unreadable.
    pub fn new(root: &SysRoot) -> Result<Self, CollectError> {
        Self::with_probe(root, Box::new(Statvfs), Instant::now())
    }

    /// Like [`DiskCollector::new`] with a custom space probe and start time;
    /// used by tests.
    pub fn with_probe(
        root: &SysRoot,
        probe: Box<dyn SpaceProbe>,
        now: Instant,
    ) -> Result<Self, CollectError> {
        let prev = parse_diskstats(&root.read_proc("diskstats")?)?
            .into_iter()
            .map(|s| (s.name, s.counters))
            .collect();
        Ok(Self {
            space: SpaceWorker::new(probe),
            prev,
            prev_at: now,
            info: HashMap::new(),
            known: Vec::new(),
            filesystems: Vec::new(),
            fs_countdown: 0,
            mountinfo_failed: false,
            sandboxed: root.is_host() && crate::in_flatpak(),
        })
    }

    /// [`Collector::collect`] with an explicit clock; used by tests.
    pub fn collect_at(
        &mut self,
        root: &SysRoot,
        out: &mut Snapshot,
        now: Instant,
    ) -> Result<(), CollectError> {
        let stats = parse_diskstats(&root.read_proc("diskstats")?)?;
        let secs = now.saturating_duration_since(self.prev_at).as_secs_f64();

        let mut disks = Vec::new();
        let mut seen = HashMap::new();
        for DiskStat { name, counters } in stats {
            let Some(size) = devices::physical_size(root, &name) else {
                continue;
            };
            let info = self
                .info
                .entry(name.clone())
                .or_insert_with(|| devices::read_info(root, &name));
            let rates = self
                .prev
                .get(&name)
                .filter(|_| secs > 0.0)
                .map(|before| Rates::between(before, &counters, secs));

            disks.push(DiskDevice {
                model: info.model.clone(),
                kind: info.kind,
                size,
                read_bps: rates.map(|r| r.read_bps),
                write_bps: rates.map(|r| r.write_bps),
                busy: rates.map(|r| r.busy),
                read_total: counters.sectors_read.saturating_mul(SECTOR_BYTES),
                written_total: counters.sectors_written.saturating_mul(SECTOR_BYTES),
                temp_c: info
                    .temp_path
                    .as_deref()
                    .and_then(crate::sensors::read_drive_temp),
                name: name.clone(),
            });
            seen.insert(name, counters);
        }
        disks.sort_by(|a, b| a.name.cmp(&b.name));

        // Forget unplugged disks, so a new disk reusing the name is read afresh.
        self.info.retain(|name, _| seen.contains_key(name));
        self.prev = seen;
        self.prev_at = now;

        if self.fs_countdown == 0 {
            // A filesystem that just got stuck kept the ones after it from
            // being asked: ask those on the next tick.
            let complete = self.refresh_filesystems(root);
            self.fs_countdown = if complete {
                FS_EVERY.saturating_sub(1)
            } else {
                0
            };
        } else {
            self.fs_countdown -= 1;
        }

        out.disk = Some(DiskSample {
            disks,
            filesystems: self.filesystems.clone(),
            pressure: pressure::read(root, Resource::Io),
        });
        Ok(())
    }

    /// A broken `mountinfo` keeps the last list and is logged once, so disk
    /// activity keeps working. Returns whether every filesystem was asked.
    fn refresh_filesystems(&mut self, root: &SysRoot) -> bool {
        let path = root.proc_path("self/mountinfo");
        let entries = match std::fs::read(&path)
            .map_err(|source| CollectError::Io { path, source })
            .and_then(parse_mountinfo)
        {
            Ok(entries) => entries,
            Err(error) => {
                if !self.mountinfo_failed {
                    tracing::warn!(
                        error.kind = error.kind(),
                        error = %error.chain(),
                        "filesystem list unavailable"
                    );
                    self.mountinfo_failed = true;
                }
                return true;
            }
        };
        self.mountinfo_failed = false;
        let entries = local_filesystems(&entries);
        let answers = self.space.ask(entries.clone());
        self.known = entries
            .into_iter()
            .filter_map(|entry| {
                let space = match answers.answers.iter().find(|(e, _)| *e == entry) {
                    Some((_, space)) => (*space)?,
                    // No answer: what it said last, if it ever did.
                    None => {
                        self.known
                            .iter()
                            .find(|f| {
                                f.mount_point == entry.mount_point && f.source == entry.source
                            })?
                            .space
                    }
                };
                (space.total > 0).then_some(Filesystem {
                    mount_point: entry.mount_point,
                    source: entry.source,
                    fs_type: entry.fs_type,
                    read_only: entry.read_only,
                    space,
                })
            })
            .collect();
        self.filesystems = add_up_pools(&self.known);
        if self.sandboxed {
            for fs in &mut self.filesystems {
                fs.mount_point = PathBuf::from(&fs.source);
            }
        }
        !answers.interrupted
    }
}

/// ZFS datasets share their pool's free space, and `statvfs` gives each one
/// only what it holds itself: one line per pool, at its shortest mount
/// point, with everything its mounted datasets hold. (Datasets that are not
/// mounted, and snapshots, are not counted: only `zpool` knows them.)
fn add_up_pools(known: &[Filesystem]) -> Vec<Filesystem> {
    let mut out: Vec<Filesystem> = Vec::with_capacity(known.len());
    for fs in known {
        if fs.fs_type != "zfs" {
            out.push(fs.clone());
            continue;
        }
        let name = pool(&fs.source);
        match out
            .iter_mut()
            .find(|f| f.fs_type == "zfs" && f.source == name)
        {
            Some(whole) => {
                if fs.mount_point.as_os_str().len() < whole.mount_point.as_os_str().len() {
                    whole.mount_point = fs.mount_point.clone();
                }
                whole.read_only &= fs.read_only;
                whole.space.used = whole.space.used.saturating_add(fs.space.used);
                // A dataset with a quota has less left than the pool.
                whole.space.available = whole.space.available.max(fs.space.available);
            }
            None => out.push(Filesystem {
                source: name.to_owned(),
                ..fs.clone()
            }),
        }
    }
    for fs in out.iter_mut().filter(|f| f.fs_type == "zfs") {
        fs.space.total = fs.space.used.saturating_add(fs.space.available);
    }
    out.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    out
}

impl Collector for DiskCollector {
    fn name(&self) -> &'static str {
        "disk"
    }

    fn collect(&mut self, root: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
        self.collect_at(root, out, Instant::now())
    }
}

#[derive(Debug, Clone, Copy)]
struct Rates {
    read_bps: u64,
    write_bps: u64,
    busy: f32,
}

impl Rates {
    /// A counter that went down (wrapped, or the disk was swapped) counts as
    /// no activity for this tick instead of a huge jump.
    fn between(before: &IoCounters, now: &IoCounters, secs: f64) -> Self {
        let per_sec =
            |sectors: u64| (sectors.saturating_mul(SECTOR_BYTES) as f64 / secs).round() as u64;
        let io_ms = now.io_ms.saturating_sub(before.io_ms) as f64;
        Self {
            read_bps: per_sec(now.sectors_read.saturating_sub(before.sectors_read)),
            write_bps: per_sec(now.sectors_written.saturating_sub(before.sectors_written)),
            busy: (io_ms / (secs * 1000.0)).clamp(0.0, 1.0) as f32,
        }
    }
}
