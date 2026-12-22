//! `/proc/self/mountinfo` parsing and the choice of filesystems to show.
//!
//! Line layout (see proc(5)):
//! `id parent major:minor root mount-point options [optional...] - type source super-options`

use crate::CollectError;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    /// Directory inside the filesystem that is mounted (`/` for the whole thing).
    pub root: String,
    pub mount_point: PathBuf,
    pub fs_type: String,
    pub source: String,
    /// Mounted read-only (`ro`): an ISO, a DVD, a write-protected card.
    /// Such a filesystem is always "full".
    pub read_only: bool,
}

/// Parse every well-formed line; malformed lines are skipped. A non-empty file
/// where no line is usable is an error. A folder's name need not be UTF-8:
/// the file is taken as bytes, and mount points keep theirs.
pub fn parse_mountinfo(text: impl AsRef<[u8]>) -> Result<Vec<MountEntry>, CollectError> {
    let mut entries = Vec::new();
    let mut lines = 0usize;
    for line in text
        .as_ref()
        .split(|b| *b == b'\n')
        .filter(|l| !l.trim_ascii().is_empty())
    {
        lines += 1;
        if let Some(entry) = parse_line(line) {
            entries.push(entry);
        }
    }
    if lines > 0 && entries.is_empty() {
        return Err(CollectError::parse(
            "/proc/self/mountinfo",
            format!("none of {lines} lines could be read"),
        ));
    }
    Ok(entries)
}

fn parse_line(line: &[u8]) -> Option<MountEntry> {
    let fields: Vec<&[u8]> = line.split(|b| *b == b' ').collect();
    // The optional fields end at a lone "-"; there may be none of them.
    let sep = fields.iter().skip(6).position(|f| *f == b"-")? + 6;
    if fields.len() < sep + 3 {
        return None;
    }
    let text = |field: &[u8]| String::from_utf8_lossy(&unescape(field)).into_owned();
    Some(MountEntry {
        root: text(fields[3]),
        mount_point: PathBuf::from(OsString::from_vec(unescape(fields[4]))),
        fs_type: text(fields[sep + 1]),
        source: text(fields[sep + 2]),
        // The mount's own options, or the filesystem's.
        read_only: is_ro(fields[5]) || fields.get(sep + 3).is_some_and(|o| is_ro(o)),
    })
}

/// Whether a comma-separated option list holds `ro`.
fn is_ro(options: &[u8]) -> bool {
    options.split(|b| *b == b',').any(|o| o == b"ro")
}

/// The kernel writes space, tab, newline and backslash as `\040`, `\011`,
/// `\012` and `\134`.
fn unescape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if let (b'\\', Some(digits)) = (bytes[i], bytes.get(i + 1..i + 4)) {
            if let Some(value) = octal_byte(digits) {
                out.push(value);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Three octal digits (`"040"`) to the byte they name, if they fit in a byte.
fn octal_byte(digits: &[u8]) -> Option<u8> {
    digits.iter().try_fold(0u8, |acc, d| match d {
        b'0'..=b'7' => acc.checked_mul(8)?.checked_add(d - b'0'),
        _ => None,
    })
}

/// Filesystem types that are an image of files packed once: always full,
/// and mounted by the dozen (snap packages, system extensions).
const IMAGES: &[&str] = &["squashfs", "erofs", "cramfs"];

/// Whether a mount is on a drive of this machine. A source under `/dev/`
/// tells, so network filesystems, which could make `statvfs` hang, are
/// never touched. A program's own FUSE mount can name `/dev/fuse` as its
/// source and hang just the same; `fuseblk` (NTFS) is a real drive.
fn is_local(entry: &MountEntry) -> bool {
    let fuse = entry.fs_type == "fuse" || entry.fs_type.starts_with("fuse.");
    entry.fs_type == "zfs"
        || (entry.source.starts_with("/dev/") && !fuse && !IMAGES.contains(&entry.fs_type.as_str()))
}

/// Local, disk-backed filesystems, one per source, sorted by mount point.
///
/// Of several mounts on one folder only the last is there to be seen. A
/// source mounted several times (bind mounts, btrfs subvolumes) is kept
/// once: whole-filesystem mounts first, then the shortest mount point.
/// Every ZFS dataset is its own source here; [`pool`] adds them up.
pub fn local_filesystems(entries: &[MountEntry]) -> Vec<MountEntry> {
    let mut visible: HashMap<&Path, usize> = HashMap::new();
    for (i, entry) in entries.iter().enumerate() {
        visible.insert(&entry.mount_point, i);
    }
    let mut best: HashMap<&str, &MountEntry> = HashMap::new();
    for (i, entry) in entries.iter().enumerate() {
        if visible.get(entry.mount_point.as_path()) != Some(&i) || !is_local(entry) {
            continue;
        }
        let key = |e: &MountEntry| (e.root != "/", e.mount_point.as_os_str().len());
        best.entry(entry.source.as_str())
            .and_modify(|current| {
                if key(entry) < key(current) {
                    *current = entry;
                }
            })
            .or_insert(entry);
    }
    let mut chosen: Vec<MountEntry> = best.into_values().cloned().collect();
    chosen.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
    chosen
}

/// The ZFS pool a dataset is in: `rpool/ROOT/ubuntu` → `rpool`.
pub fn pool(source: &str) -> &str {
    source.split('/').next().unwrap_or(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
23 22 259:1 / /boot/efi rw,relatime shared:2 - vfat /dev/nvme0n1p1 rw,fmask=0077
24 22 0:5 / /proc rw,nosuid - proc proc rw
25 22 8:1 / /mnt/My\\040Data rw,relatime - ext4 /dev/sda1 rw
26 22 7:0 / /snap/core/1 ro,relatime shared:9 - squashfs /dev/loop0 ro
27 22 259:2 /home /srv/home rw,relatime - ext4 /dev/nvme0n1p2 rw
28 22 0:40 / /net rw - nfs4 server:/export rw
";

    #[test]
    fn parses_fields_with_and_without_optional_tags() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        assert_eq!(entries.len(), 7);
        assert_eq!(entries[0].mount_point, PathBuf::from("/"));
        assert_eq!(entries[0].fs_type, "ext4");
        assert_eq!(entries[0].source, "/dev/nvme0n1p2");
        assert_eq!(entries[2].source, "proc");
        assert_eq!(entries[5].root, "/home");
    }

    #[test]
    fn decodes_escaped_spaces() {
        let entries = parse_mountinfo(SAMPLE).unwrap();
        assert_eq!(entries[3].mount_point, PathBuf::from("/mnt/My Data"));
        assert_eq!(unescape(b"a\\011b\\134c"), b"a\tb\\c");
        assert_eq!(unescape(b"trailing\\04"), b"trailing\\04");
    }

    #[test]
    fn keeps_local_disks_once_and_drops_the_rest() {
        let chosen = local_filesystems(&parse_mountinfo(SAMPLE).unwrap());
        let points: Vec<_> = chosen
            .iter()
            .map(|e| e.mount_point.to_string_lossy().into_owned())
            .collect();
        // No /proc, no squashfs, no NFS, and the /srv/home bind mount folds into /.
        assert_eq!(points, ["/", "/boot/efi", "/mnt/My Data"]);
    }

    #[test]
    fn btrfs_subvolumes_fold_into_the_shortest_mount_point() {
        let text = "\
30 1 0:31 /@ / rw - btrfs /dev/sda2 rw
31 30 0:32 /@home /home rw - btrfs /dev/sda2 rw
";
        let chosen = local_filesystems(&parse_mountinfo(text).unwrap());
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].mount_point, PathBuf::from("/"));
    }

    #[test]
    fn only_what_is_mounted_last_on_a_folder_is_seen() {
        let text = "\
40 1 8:1 / / rw - ext4 /dev/sda1 rw
41 40 8:2 / /mnt rw - ext4 /dev/sda2 rw
42 40 8:3 / /mnt rw - ext4 /dev/sda3 rw
43 40 8:4 / /data rw - ext4 /dev/sda4 rw
44 40 0:9 / /data rw - tmpfs tmpfs rw
";
        let chosen = local_filesystems(&parse_mountinfo(text).unwrap());
        let sources: Vec<_> = chosen.iter().map(|e| e.source.as_str()).collect();
        assert_eq!(sources, ["/dev/sda1", "/dev/sda3"]);
    }

    #[test]
    fn programs_fuse_mounts_are_not_drives() {
        let text = "\
40 1 8:1 / / rw - fuseblk /dev/sda1 rw
41 40 0:50 / /tmp/clipboard rw - fuse /dev/fuse rw
42 40 0:51 / /run/user/1000/doc rw - fuse.portal /dev/fuse rw
43 40 7:1 / /opt/image ro - erofs /dev/loop1 ro
";
        let chosen = local_filesystems(&parse_mountinfo(text).unwrap());
        assert_eq!(chosen.len(), 1);
        assert_eq!(chosen[0].fs_type, "fuseblk");
    }

    #[test]
    fn names_that_are_not_utf8_keep_their_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let entries =
            parse_mountinfo(&b"40 1 8:1 / /mnt/\xff\xfe rw - ext4 /dev/sda1 rw\n"[..]).unwrap();
        assert_eq!(
            entries[0].mount_point.as_os_str().as_bytes(),
            b"/mnt/\xff\xfe"
        );
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse_mountinfo("not a mount line\n").is_err());
        assert!(parse_mountinfo("").unwrap().is_empty());
    }
}
