//! Memory: free and dmidecode.

use super::report::{margin, moving, Report, EXACT, MIB};
use super::tools::{self, number};
use super::{is_root, NEEDS_ROOT};
use crate::Snapshot;

pub(super) fn compare(r: &mut Report, snap: &Snapshot) {
    let Some(m) = &snap.memory else { return };
    const S: &str = "Memory";
    let free = r.tool("free", &["-b"]).map(|t| tools::parse_free(&t));
    // What ZFS caches is available too, which `free` does not know.
    let cache = m.zfs_cache.unwrap_or(0);
    let get = |f: &dyn Fn(&tools::Free) -> u64| {
        free.as_ref()
            .map(|v| v.as_ref().map(|v| f(v) as f64))
            .map_err(Clone::clone)
    };
    r.number(
        S,
        "Total",
        "B",
        Some(m.total as f64),
        get(&|f| f.total),
        "free -b",
        margin(MIB, 0.0),
    );
    r.number(
        S,
        "Available",
        "B",
        Some(m.available as f64),
        get(&|f| f.available + cache),
        "free -b",
        moving(64.0 * MIB, 0.02),
    );
    r.number(
        S,
        "Used (total − available)",
        "B",
        Some(m.used as f64),
        get(&|f| f.total.saturating_sub(f.available + cache)),
        "free -b",
        moving(64.0 * MIB, 0.02),
    );
    r.number(
        S,
        "Swap total",
        "B",
        Some(m.swap_total as f64),
        get(&|f| f.swap_total),
        "free -b",
        margin(MIB, 0.0),
    );
    r.number(
        S,
        "Swap used",
        "B",
        Some(m.swap_used as f64),
        get(&|f| f.swap_used),
        "free -b",
        moving(16.0 * MIB, 0.02),
    );
    if let Some(hw) = &m.hardware {
        let dmi = if is_root() {
            r.tool("dmidecode", &["-t", "17"])
                .map(|t| dmidecode_installed(&t))
                .and_then(|v| {
                    v.map(Some)
                        .ok_or_else(|| String::from("dmidecode -t 17 lists no module sizes"))
                })
        } else {
            Err(NEEDS_ROOT.into())
        };
        r.number(
            S,
            "Installed",
            "B",
            Some(hw.installed() as f64),
            dmi,
            "dmidecode -t 17",
            EXACT,
        );
    }
}

/// The installed memory from `dmidecode -t 17`: each module's "Size:"
/// line, "8 GiB" (dmidecode 3.5 and newer) or "8192 MB" (older), empty
/// slots ("No Module Installed") left out.
fn dmidecode_installed(text: &str) -> Option<f64> {
    let total: f64 = text
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Size:"))
        .filter_map(|v| {
            let n = number(v)?;
            let unit = v.split_whitespace().nth(1)?;
            let scale = match unit {
                "kB" | "KB" | "KiB" => 1.0 / 1024.0,
                "MB" | "MiB" => 1.0,
                "GB" | "GiB" => 1024.0,
                "TB" | "TiB" => 1024.0 * 1024.0,
                _ => return None,
            };
            Some(n * scale * MIB)
        })
        .sum();
    (total > 0.0).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_memory_from_dmidecode() {
        // dmidecode 3.7 on an i5-13420H laptop: one empty slot, one module.
        let new = "Memory Device\n\tSize: No Module Installed\n\tType: Unknown\nMemory Device\n\tSize: 8 GiB\n\tType: DDR4\n\tNon-Volatile Size: None\n\tVolatile Size: 8 GiB\n\tCache Size: None\n\tLogical Size: None\n";
        assert_eq!(dmidecode_installed(new), Some(8.0 * 1024.0 * MIB));
        let old = "Memory Device\n\tSize: 8192 MB\nMemory Device\n\tSize: 16 GB\n";
        assert_eq!(dmidecode_installed(old), Some(24.0 * 1024.0 * MIB));
        assert_eq!(dmidecode_installed("\tSize: No Module Installed\n"), None);
    }
}
