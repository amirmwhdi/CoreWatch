//! A copy of the `/proc` and `/sys` files TuxVitals reads, for testing on
//! hardware the developers do not have (`tuxvitals --dump-hardware`).
//!
//! The copy is a tree laid out like [`SysRoot::at`] expects (`<dir>/proc`,
//! `<dir>/sys`), so it can be read back with `TUXVITALS_SYSROOT=<dir>` or
//! turned into a test fixture as it is. Symbolic links inside `/sys` stay
//! links, pointing inside the copy.
//!
//! What it leaves out, so the copy can be shared ([`scrub`] does the work):
//! - every process (`/proc/<pid>`), and so every program name;
//! - serial numbers, UUIDs, WWIDs, asset tags and hardware addresses, in
//!   files, in file names and in what links point to;
//! - the names of people, of the computer, of folders and volumes they
//!   named, and of the servers mounted;
//! - binary files (ROMs, EDIDs, PCI config space) and anything larger
//!   than [`MAX_FILE`];
//! - write-only files. Files only root may read are left out too, unless
//!   the dump is made as root.
//!
//! Reading a sysfs file has no side effect for the attributes copied here:
//! only regular readable files are read, never `rescan`, `remove` and the
//! like (they are write-only).

mod scrub;

use crate::SysRoot;
use scrub::{is_private, Scrubber};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// The largest file copied from `/sys`, in bytes.
pub const MAX_FILE: u64 = 256 * 1024;

/// The largest file copied from `/proc`: `cpuinfo` takes about 2 KB for
/// each thread, and servers have hundreds.
const MAX_PROC_FILE: u64 = 8 * 1024 * 1024;

/// Make a new folder in `parent` that only this user can enter, for the
/// files of a dump on their way into the archive. An existing one is never
/// used: in `/tmp`, someone else could have put it (and links in it) there.
pub fn private_dir(parent: &Path) -> io::Result<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    let mut last = io::Error::from(io::ErrorKind::AlreadyExists);
    for _ in 0..16 {
        // Seeded by the system for each process, and not the same twice.
        let random = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let dir = parent.join(format!("tuxvitals-{random:016x}"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// `/proc` files the collectors read.
const PROC_FILES: &[&str] = &[
    "cpuinfo",
    "stat",
    "meminfo",
    "loadavg",
    "uptime",
    "diskstats",
    "swaps",
    "partitions",
    "net/dev",
    "net/wireless",
    "pressure/cpu",
    "pressure/memory",
    "pressure/io",
    "sys/kernel/osrelease",
    "spl/kstat/zfs/arcstats",
    "self/mountinfo",
];

/// `/sys` directories copied, with how deep below each the walk goes.
const SYS_DIRS: &[(&str, usize)] = &[
    ("class/hwmon", 2),
    ("class/thermal", 2),
    ("class/drm", 1),
    ("class/power_supply", 1),
    ("class/net", 1),
    ("class/powercap", 2),
    ("class/dmi/id", 0),
    ("class/block", 1),
    ("block", 1),
    ("bus/pci/devices", 1),
    ("devices/system/cpu", 3),
    ("firmware/devicetree/base", 0),
    ("devices/cpu_core", 0),
    ("devices/cpu_atom", 0),
    ("devices/cpu_lowpower", 0),
];

/// What a dump copied.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DumpStats {
    pub files: usize,
    pub links: usize,
    pub skipped: usize,
}

struct Walker<'a> {
    root: &'a SysRoot,
    out: PathBuf,
    seen: HashSet<PathBuf>,
    stats: DumpStats,
    scrub: Scrubber,
}

/// Copy what TuxVitals reads from `root` into `out` (created).
pub fn dump(root: &SysRoot, out: &Path) -> io::Result<DumpStats> {
    fs::create_dir_all(out)?;
    let mut w = Walker {
        root,
        out: out.to_path_buf(),
        seen: HashSet::new(),
        stats: DumpStats::default(),
        scrub: Scrubber::new(root),
    };
    for rel in PROC_FILES {
        w.copy_file(&root.proc_path(rel), &Path::new("proc").join(rel));
    }
    for (rel, depth) in SYS_DIRS {
        w.walk(&root.sys_path(rel), *depth);
    }
    // udev's facts about the firmware (the memory modules).
    if let Ok(text) = fs::read_to_string(root.run_path("udev/data/+dmi:id")) {
        let kept: String = text
            .lines()
            .filter(|l| !l.contains("SERIAL") && !l.contains("ASSET_TAG") && !l.contains("UUID"))
            .map(|l| format!("{l}\n"))
            .collect();
        let kept = w.scrub.text(Path::new("run/udev"), &kept);
        let target = out.join("run/udev/data/+dmi:id");
        if target
            .parent()
            .is_some_and(|p| fs::create_dir_all(p).is_ok())
            && fs::write(&target, kept).is_ok()
        {
            w.stats.files += 1;
        }
    }
    Ok(w.stats)
}

impl Walker<'_> {
    /// Where `path` (under the root's `sys`) goes in the copy.
    fn target(&mut self, path: &Path) -> Option<PathBuf> {
        let rel = path.strip_prefix(self.root.sys_path("")).ok()?;
        Some(Path::new("sys").join(self.scrub_path(rel)))
    }

    /// A path with every name in it as the copy has it.
    fn scrub_path(&mut self, path: &Path) -> PathBuf {
        path.components()
            .map(|c| match c {
                Component::Normal(name) => PathBuf::from(self.scrub.name(&name.to_string_lossy())),
                other => PathBuf::from(other.as_os_str()),
            })
            .collect()
    }

    /// Copy the directory `dir` under sys: its files, its links (as links,
    /// followed into `/sys/devices` when they point there), and its real
    /// subdirectories down to `depth` more levels.
    fn walk(&mut self, dir: &Path, depth: usize) {
        if !self.seen.insert(dir.to_path_buf()) {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        // Empty directories count too (a thermal zone's hwmonN).
        if let Some(dest) = self.target(dir) {
            let _ = fs::create_dir_all(self.out.join(dest));
        }
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let Some(dest) = self.target(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                self.copy_link(&path, &dest, &name, depth);
            } else if meta.is_dir() {
                // A device's own subdirectories: hwmon/hwmonN, drm/cardN,
                // cpufreq, topology, power.
                if depth > 0 && name != "subsystem" {
                    self.walk(&path, depth - 1);
                }
            } else if meta.is_file() {
                self.copy_file(&path, &dest);
            }
        }
    }

    /// Keep the link, pointing inside the copy, and copy what it points to
    /// when that is a device directory (`class/hwmon/hwmon0` →
    /// `devices/…/hwmon/hwmon0`, a card's `device`).
    fn copy_link(&mut self, path: &Path, dest: &Path, name: &str, depth: usize) {
        let Ok(resolved) = fs::canonicalize(path) else {
            // A link to nothing (a driver directory the copy leaves out)
            // still names something: its last part is the driver's name.
            if let Ok(raw) = fs::read_link(path) {
                let out_dest = self.out.join(dest);
                if let Some(parent) = out_dest.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let raw = self.scrub_path(&raw);
                if raw.is_relative() && symlink(&raw, &out_dest).is_ok() {
                    self.stats.links += 1;
                }
            }
            return;
        };
        let sys = fs::canonicalize(self.root.sys_path("")).unwrap_or_default();
        let Ok(inside) = resolved.strip_prefix(&sys) else {
            self.stats.skipped += 1;
            return;
        };
        let link_target = Path::new("sys").join(self.scrub_path(inside));
        let out_dest = self.out.join(dest);
        if let Some(parent) = out_dest.parent() {
            let _ = fs::create_dir_all(parent);
            // Relative, so the copy can move.
            let rel = relative(&self.out.join(&link_target), parent);
            if fs::symlink_metadata(&out_dest).is_err() && symlink(&rel, &out_dest).is_ok() {
                self.stats.links += 1;
            }
        }
        // Follow links to devices, not to drivers, subsystems or firmware.
        let follow = inside.starts_with("devices")
            && !matches!(
                name,
                "subsystem" | "driver" | "firmware_node" | "of_node" | "iommu" | "iommu_group"
            )
            && !inside.starts_with("devices/virtual/net/lo");
        if follow && resolved.is_dir() {
            // The device a class entry or a `device` link points to: its
            // files and its own subdirectories two levels down.
            let below = if name == "device" || name == "physfn" {
                2
            } else {
                depth.max(2)
            };
            self.walk(&resolved_in_root(&self.root.sys_path(""), inside), below);
        }
    }

    fn copy_file(&mut self, path: &Path, dest: &Path) {
        let limit = if dest.starts_with("proc") {
            MAX_PROC_FILE
        } else {
            MAX_FILE
        };
        if is_private(dest) {
            self.stats.skipped += 1;
            return;
        }
        let Ok(meta) = fs::metadata(path) else {
            return;
        };
        // Not the write-only ones; sysfs's size is 4096 for every
        // attribute, so the length is checked after reading.
        if meta.permissions().mode() & 0o444 == 0 || meta.len() > limit {
            self.stats.skipped += 1;
            return;
        }
        let Ok(bytes) = fs::read(path) else {
            self.stats.skipped += 1;
            return;
        };
        let text = std::str::from_utf8(&bytes).ok();
        let Some(text) = text.filter(|t| t.len() as u64 <= limit) else {
            self.stats.skipped += 1;
            return;
        };
        let text = self.scrub.text(dest, text);
        let out = self.out.join(dest);
        if let Some(parent) = out.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::write(&out, text).is_ok() {
            self.stats.files += 1;
        }
    }
}

/// `inside` (relative to the real `/sys`) under the root's `sys`.
fn resolved_in_root(sys: &Path, inside: &Path) -> PathBuf {
    sys.join(inside)
}

/// `to` as a path relative to the directory `from`.
fn relative(to: &Path, from: &Path) -> PathBuf {
    let to: Vec<Component> = to.components().collect();
    let from: Vec<Component> = from.components().collect();
    let common = to.iter().zip(&from).take_while(|(a, b)| a == b).count();
    let mut rel = PathBuf::new();
    for _ in common..from.len() {
        rel.push("..");
    }
    for c in &to[common..] {
        rel.push(c);
    }
    rel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(
            relative(
                Path::new("/d/sys/devices/x"),
                Path::new("/d/sys/class/hwmon")
            ),
            PathBuf::from("../../devices/x")
        );
    }
}
