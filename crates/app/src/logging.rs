//! Diagnostic logging: terminal, rotating log file, startup banner, panic hook.
//!
//! - stderr: `warn` by default, `debug` with `--verbose`
//! - file: `info` by default, `debug` with `--verbose`, in
//!   `$XDG_STATE_HOME/corewatch/logs` (usually `~/.local/state/corewatch/logs`),
//!   rotated daily, 7 files kept, written on a background thread
//! - `COREWATCH_LOG=<filter>` overrides both levels (same syntax as `RUST_LOG`)
//! - one day's file stops growing at [`MAX_BYTES`]
//! - a panic is written to the file by the thread that panics: one inside a
//!   GTK callback ends the process before the background thread gets to it

use crate::config;
use corewatch_core::SysRoot;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{Builder, RollingFileAppender, Rotation};
use tracing_subscriber::fmt::{format::Writer, time::FormatTime};
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

/// Environment variable with a tracing filter, e.g. `corewatch_core=debug`.
pub const LOG_ENV: &str = "COREWATCH_LOG";

/// Log files kept before the oldest is deleted (one per day).
const KEEP_FILES: usize = 7;

/// How large one day's log may get: an error that repeats must not fill the
/// disk.
const MAX_BYTES: u64 = 50 * 1024 * 1024;

/// Keep this alive until the app exits, or buffered log lines are lost.
pub struct LogGuard {
    _file: Option<WorkerGuard>,
}

/// `$XDG_STATE_HOME/corewatch/logs`, falling back to `~/.local/state/...`.
/// Inside Flatpak, `XDG_STATE_HOME` already points into the app's sandbox.
pub fn log_dir() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".local/state")))
        .unwrap_or_else(std::env::temp_dir);
    state.join("corewatch").join("logs")
}

/// Set up logging. Call first in `main`, before GTK starts.
pub fn init(verbose: bool) -> LogGuard {
    let filter = |default: &str| {
        EnvFilter::try_from_env(LOG_ENV).unwrap_or_else(|_| EnvFilter::new(default))
    };

    let stderr = fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(filter(if verbose { "debug" } else { "warn" }));

    let dir = log_dir();
    let (file, guard) = match open_log_file(&dir) {
        Ok(appender) => {
            let appender = LogFile::new(appender, size_today(&dir));
            install_panic_hook(Some(appender.clone()));
            let (writer, guard) = tracing_appender::non_blocking(appender);
            let layer = fmt::layer()
                .with_ansi(false)
                .with_thread_names(true)
                .with_writer(writer)
                .with_filter(filter(if verbose { "debug" } else { "info" }));
            (Some(layer), Some(guard))
        }
        Err(error) => {
            // The subscriber does not exist yet, so this is the one place
            // where printing directly is correct.
            eprintln!(
                "corewatch: file logging disabled ({}): {error}",
                dir.display()
            );
            install_panic_hook(None);
            (None, None)
        }
    };

    tracing_subscriber::registry()
        .with(stderr)
        .with(file)
        .init();
    LogGuard { _file: guard }
}

fn open_log_file(dir: &Path) -> Result<RollingFileAppender, Box<dyn std::error::Error>> {
    std::fs::create_dir_all(dir)?;
    Ok(Builder::new()
        .rotation(Rotation::DAILY)
        .filename_prefix("corewatch")
        .filename_suffix("log")
        .max_log_files(KEEP_FILES)
        .build(dir)?)
}

/// The size of the newest log file, which is today's: an earlier Corewatch
/// may have written to it.
fn size_today(dir: &Path) -> u64 {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    files
        .filter(|f| f.file_name().to_string_lossy().starts_with("corewatch."))
        .max_by_key(std::fs::DirEntry::file_name)
        .and_then(|f| f.metadata().ok())
        .map_or(0, |m| m.len())
}

/// The day the rotation goes by (UTC), as a number.
fn today() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / (24 * 60 * 60))
}

/// Writes up to a number of bytes a day, and drops the rest.
struct Capped<W> {
    out: W,
    max: u64,
    day: u64,
    written: u64,
}

impl<W: Write> Capped<W> {
    /// Write `text` on the day `day`.
    fn write_on(&mut self, text: &[u8], day: u64) -> io::Result<()> {
        if day != self.day {
            // A new file.
            self.day = day;
            self.written = 0;
        }
        if self.written >= self.max {
            return Ok(());
        }
        self.out.write_all(text)?;
        self.written = self.written.saturating_add(text.len() as u64);
        if self.written >= self.max {
            writeln!(self.out, "The log is full: nothing more is written today.")?;
        }
        Ok(())
    }
}

/// The log file, shared by the background thread and the panic hook.
#[derive(Clone)]
struct LogFile(Arc<Mutex<Capped<RollingFileAppender>>>);

impl LogFile {
    fn new(out: RollingFileAppender, written: u64) -> Self {
        Self(Arc::new(Mutex::new(Capped {
            out,
            max: MAX_BYTES,
            day: today(),
            written,
        })))
    }

    /// Write at once from the thread that calls. Gives up when the file is
    /// in use for long: the panic may have come from writing to it.
    fn write_now(&self, text: &str) {
        for _ in 0..50 {
            if let Ok(mut file) = self.0.try_lock() {
                let _ = file.write_on(text.as_bytes(), today());
                let _ = file.out.flush();
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Write for LogFile {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        let mut file = self
            .0
            .lock()
            .map_err(|_| io::Error::other("the log file is broken"))?;
        file.write_on(text, today())?;
        Ok(text.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.0.lock() {
            Ok(mut file) => file.out.flush(),
            Err(_) => Ok(()),
        }
    }
}

/// Write panics (message, thread, backtrace) to the log file before the
/// default handler prints them and the process may end.
fn install_panic_hook(file: Option<LogFile>) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(file) = &file {
            let thread = std::thread::current();
            let backtrace = std::backtrace::Backtrace::force_capture();
            file.write_now(&panic_text(
                thread.name().unwrap_or("unnamed"),
                &info.to_string(),
                &backtrace.to_string(),
            ));
        }
        default_hook(info);
    }));
}

/// A panic as the log shows its other lines.
fn panic_text(thread: &str, panic: &str, backtrace: &str) -> String {
    let mut time = String::new();
    let _ = tracing_subscriber::fmt::time::SystemTime.format_time(&mut Writer::new(&mut time));
    format!("{time} ERROR {thread} corewatch: panic: {panic}\n{backtrace}\n")
}

/// One `info` line that answers "what system is this?" in every bug report.
pub fn log_startup_banner(sysroot: &SysRoot) {
    let distro = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|os| {
            os.lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .map(|v| v.trim_matches('"').to_owned())
        })
        .unwrap_or_else(|| "unknown".into());
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "unknown".into());
    let env_or = |key: &str| std::env::var(key).unwrap_or_else(|_| "unknown".into());

    tracing::info!(
        version = config::VERSION,
        app_id = config::APP_ID,
        build_level = "stable",
        gtk = %format!("{}.{}.{}", gtk::major_version(), gtk::minor_version(), gtk::micro_version()),
        adw = %format!("{}.{}.{}", adw::major_version(), adw::minor_version(), adw::micro_version()),
        %distro,
        %kernel,
        flatpak = corewatch_core::in_flatpak(),
        session = %env_or("XDG_SESSION_TYPE"),
        desktop = %env_or("XDG_CURRENT_DESKTOP"),
        ?sysroot,
        log_dir = %log_dir().display(),
        "starting"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_days_log_stops_growing_and_the_next_day_starts_over() {
        let mut log = Capped {
            out: Vec::new(),
            max: 10,
            day: 1,
            written: 0,
        };
        for _ in 0..5 {
            log.write_on(b"12345\n", 1).unwrap();
        }
        let text = String::from_utf8(log.out.clone()).unwrap();
        assert_eq!(text.matches("12345").count(), 2);
        assert_eq!(text.matches("The log is full").count(), 1);
        log.write_on(b"next\n", 2).unwrap();
        assert!(log.out.ends_with(b"next\n"));
    }

    #[test]
    fn a_panic_is_written_by_the_thread_that_panics() {
        let dir = std::env::temp_dir().join(format!("corewatch-log-{}", std::process::id()));
        let file = LogFile::new(open_log_file(&dir).unwrap(), 0);
        file.write_now(&panic_text("main", "boom", "0: here"));
        let size = size_today(&dir);
        let path = std::fs::read_dir(&dir).unwrap().flatten().next().unwrap();
        let text = std::fs::read_to_string(path.path()).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(text.contains("ERROR main corewatch: panic: boom\n0: here"));
        assert_eq!(size, text.len() as u64);
    }
}
