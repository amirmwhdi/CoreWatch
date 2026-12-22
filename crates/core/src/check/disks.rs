//! Disks: lsblk, sensors, smartctl and df.

use super::report::{margin, moving, Report, EXACT, MIB};
use super::tools::{self, number};
use super::{is_root, NEEDS_ROOT};
use crate::Snapshot;

pub(super) fn compare(r: &mut Report, snap: &Snapshot) {
    let Some(d) = &snap.disk else { return };
    const S: &str = "Disks";
    let lsblk = r.tool("lsblk", &["-b", "-d", "-n", "-o", "NAME,SIZE,MODEL"]);
    let sensors = r.tool("sensors", &["-u"]).map(|t| tools::parse_sensors(&t));
    for disk in &d.disks {
        let row = lsblk.as_ref().map(|t| {
            t.lines()
                .map(|l| l.split_whitespace().collect::<Vec<_>>())
                .find(|f| f.first() == Some(&disk.name.as_str()))
                .map(|f| f.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
        });
        r.number(
            S,
            format!("{} size", disk.name),
            "B",
            Some(disk.size as f64),
            row.clone()
                .map(|f| f.and_then(|f| f.get(1)?.parse().ok()))
                .map_err(Clone::clone),
            "lsblk",
            EXACT,
        );
        if !disk.model.is_empty() && disk.model != disk.name {
            r.text(
                S,
                format!("{} model", disk.name),
                Some(&disk.model),
                row.map(|f| f.and_then(|f| (f.len() > 2).then(|| f[2..].join(" "))))
                    .map_err(Clone::clone),
                "lsblk",
            );
        }
        // The drive's temperature: nvme's hwmon chip in `sensors`, which
        // names it by the PCI address; SATA through smartctl (root).
        let reference = if disk.name.starts_with("nvme") {
            nvme_sensors_chip(&disk.name)
                .ok_or_else(|| String::from("no PCI address for it"))
                .and_then(|chip| {
                    sensors.as_ref().map_err(Clone::clone).map(|chips| {
                        chips.iter().find(|(c, _)| *c == chip).and_then(|(_, v)| {
                            v.iter().find(|(_, k, _)| k == "temp1_input").map(|t| t.2)
                        })
                    })
                })
        } else if is_root() {
            r.tool("smartctl", &["-A", &format!("/dev/{}", disk.name)])
                .map(|t| smart_temp(&t))
        } else {
            Err(NEEDS_ROOT.into())
        };
        let source = if disk.name.starts_with("nvme") {
            "sensors"
        } else {
            "smartctl -A"
        };
        r.number(
            S,
            format!("{} temperature", disk.name),
            "°C",
            disk.temp_c.map(f64::from),
            reference,
            source,
            // Read up to 10 seconds ago (a minute for SATA).
            moving(5.0, 0.0),
        );
    }
    // Only these mounts, one at a time: a dead network mount elsewhere would
    // hang `df`, and one that fails would cost all the others.
    for fs in &d.filesystems {
        let mount = fs.mount_point.to_string_lossy().into_owned();
        let row = if fs.fs_type == "zfs" {
            Err(String::from(
                "df shows each dataset by itself, not what the pool holds",
            ))
        } else {
            r.tool("df", &["-B1", "--output=target,size,used,avail", &mount])
                .map(|t| tools::parse_df(&t).into_values().next())
        };
        r.number(
            S,
            format!("{mount} size"),
            "B",
            Some(fs.space.total as f64),
            row.clone().map(|v| v.map(|v| v.0 as f64)),
            "df",
            margin(MIB, 0.001),
        );
        r.number(
            S,
            format!("{mount} used"),
            "B",
            Some(fs.space.used as f64),
            row.clone().map(|v| v.map(|v| v.1 as f64)),
            "df",
            moving(64.0 * MIB, 0.01),
        );
        r.number(
            S,
            format!("{mount} free"),
            "B",
            Some(fs.space.available as f64),
            row.map(|v| v.map(|v| v.2 as f64)),
            "df",
            moving(64.0 * MIB, 0.01),
        );
    }
}

/// `sensors` names an NVMe drive's chip by its PCI address:
/// `0000:01:00.0` → `nvme-pci-0100` (bus, then device << 3 | function).
fn nvme_sensors_chip(disk: &str) -> Option<String> {
    let pci = std::fs::canonicalize(format!("/sys/block/{disk}/device/device")).ok()?;
    let name = pci.file_name()?.to_str()?;
    sensors_pci_suffix(name).map(|s| format!("nvme-pci-{s}"))
}

/// `0000:01:00.0` → `0100`.
pub(super) fn sensors_pci_suffix(address: &str) -> Option<String> {
    let mut parts = address.rsplitn(3, ':');
    let dev_fn = parts.next()?;
    let bus = u32::from_str_radix(parts.next()?, 16).ok()?;
    let (dev, func) = dev_fn.split_once('.')?;
    let dev = u32::from_str_radix(dev, 16).ok()?;
    let func = u32::from_str_radix(func, 16).ok()?;
    Some(format!("{bus:02x}{:02x}", dev << 3 | func))
}

/// smartctl's temperature: attribute 194's raw value (ATA) or the
/// "Temperature:" line (NVMe, SCSI).
fn smart_temp(text: &str) -> Option<f64> {
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() >= 10 && (f[0] == "194" || f[0] == "190") {
            return number(f[9]);
        }
        let trimmed = line.trim();
        if let Some(v) = trimmed
            .strip_prefix("Temperature:")
            .or_else(|| trimmed.strip_prefix("Current Drive Temperature:"))
        {
            return number(v);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_addresses_as_sensors_names_them() {
        assert_eq!(sensors_pci_suffix("0000:01:00.0").as_deref(), Some("0100"));
        assert_eq!(sensors_pci_suffix("0000:c1:00.1").as_deref(), Some("c101"));
        assert_eq!(sensors_pci_suffix("0000:00:02.0").as_deref(), Some("0010"));
    }

    #[test]
    fn drive_temperatures_from_smartctl() {
        let ata = "194 Temperature_Celsius     0x0022   064   052   000    Old_age   Always       -       36 (Min/Max 18/48)";
        assert_eq!(smart_temp(ata), Some(36.0));
        assert_eq!(
            smart_temp("Temperature:                        41 Celsius"),
            Some(41.0)
        );
    }
}
