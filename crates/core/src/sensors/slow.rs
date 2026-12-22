//! Sensors that are not free to read, read every few seconds.
//!
//! The last value of each file is kept here, for the Sensors and the Disks
//! collector alike: both show a drive's temperature, and the drive is asked
//! once.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

/// A SATA drive's temperature (drivetemp). Each read is a SMART command,
/// and the kernel's drivetemp documentation warns that it may reset a hard
/// disk's spin-down timer: once a minute, so a disk can still go to sleep.
pub const DRIVETEMP: Duration = Duration::from_secs(60);

/// An NVMe drive's: each read makes the drive answer with its SMART log,
/// for which it has to leave its low-power state, and takes milliseconds.
pub const NVME: Duration = Duration::from_secs(10);

/// A battery's: the laptop's embedded controller answers, in tens of
/// milliseconds on some machines.
pub const BATTERY: Duration = Duration::from_secs(10);

/// Light, air temperature and the like: often behind a sensor hub that is
/// powered up for the reading.
pub const AMBIENT: Duration = Duration::from_secs(5);

/// How often a drive with this hwmon driver is asked.
pub fn drive(driver: &str) -> Duration {
    match driver {
        "drivetemp" => DRIVETEMP,
        _ => NVME,
    }
}

type Readings = HashMap<PathBuf, (Instant, Option<String>)>;

fn readings() -> MutexGuard<'static, Readings> {
    static LAST: OnceLock<Mutex<Readings>> = OnceLock::new();
    LAST.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// The file's text, read again when the last reading is older than `every`.
pub fn text(path: &Path, every: Duration) -> Option<String> {
    if every.is_zero() {
        return super::read_trimmed(path);
    }
    let mut last = readings();
    if let Some((at, value)) = last.get(path) {
        if at.elapsed() < every {
            return value.clone();
        }
    }
    let value = super::read_trimmed(path);
    // Files of devices that are gone are asked for no more.
    last.retain(|_, (at, _)| at.elapsed() < 2 * DRIVETEMP);
    last.insert(path.to_path_buf(), (Instant::now(), value.clone()));
    value
}

/// Thousandths of a degree, as hwmon gives them, in °C.
pub fn milli(path: &Path, every: Duration) -> Option<f32> {
    let value: i64 = text(path, every)?.parse().ok()?;
    Some(value as f32 / 1000.0)
}

/// Another device may be behind this file now: read it afresh.
pub fn forget(path: &Path) {
    readings().remove(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_file_is_read_once_in_a_while() {
        let path = std::env::temp_dir().join(format!("corewatch-slow-{}", std::process::id()));
        std::fs::write(&path, "41000\n").unwrap();
        assert_eq!(milli(&path, NVME), Some(41.0));
        std::fs::write(&path, "50000\n").unwrap();
        assert_eq!(milli(&path, NVME), Some(41.0));
        assert_eq!(milli(&path, Duration::ZERO), Some(50.0));
        forget(&path);
        assert_eq!(milli(&path, NVME), Some(50.0));
        std::fs::remove_file(&path).unwrap();
    }
}
