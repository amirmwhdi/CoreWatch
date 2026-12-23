//! TuxVitals: a modern system monitor for Linux.

#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

mod admin;
mod alerts;
mod app_icons;
mod autostart;
mod battery_history;
mod compat;
mod config;
mod drive_smart;
mod format;
mod logging;
mod modules;
mod pages;
mod preferences;
mod sampling;
mod settings;
mod shortcuts;
mod toast;
mod widgets;
mod window;

use adw::prelude::*;
use gtk::{gio, glib};
use std::path::PathBuf;

fn main() -> glib::ExitCode {
    english_only();

    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match command(&args) {
        Ok(Command::Run {
            verbose,
            background,
        }) => run(verbose, background),
        Ok(Command::Version) => {
            println!("tuxvitals {}", config::VERSION);
            glib::ExitCode::SUCCESS
        }
        Ok(Command::Help) => {
            print_help();
            glib::ExitCode::SUCCESS
        }
        Ok(Command::CheckReadings) => check_readings(),
        Ok(Command::DumpHardware(file)) => dump_hardware(file),
        Err(problem) => {
            eprintln!("tuxvitals: {problem}\nTry 'tuxvitals --help' for the options.");
            glib::ExitCode::from(2)
        }
    }
}

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    Run { verbose: bool, background: bool },
    Version,
    Help,
    CheckReadings,
    DumpHardware(Option<PathBuf>),
}

/// Read the arguments. All of them are TuxVitals's own: GApplication sees
/// none.
fn command(args: &[std::ffi::OsString]) -> Result<Command, String> {
    let (mut verbose, mut background) = (false, false);
    let mut other = None;
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let asked = match arg.to_str().unwrap_or_default() {
            "-v" | "--verbose" => {
                verbose = true;
                continue;
            }
            autostart::BACKGROUND_FLAG => {
                background = true;
                continue;
            }
            "-V" | "--version" => Command::Version,
            "-h" | "--help" => Command::Help,
            "--check-readings" => Command::CheckReadings,
            // The file, unless another option follows.
            "--dump-hardware" => Command::DumpHardware(
                args.next_if(|a| !a.to_string_lossy().starts_with('-'))
                    .map(PathBuf::from),
            ),
            _ => return Err(format!("unknown option '{}'", arg.to_string_lossy())),
        };
        other = other.or(Some(asked));
    }
    Ok(other.unwrap_or(Command::Run {
        verbose,
        background,
    }))
}

/// Run the app. `background`: without its window, to send alerts.
fn run(verbose: bool, background: bool) -> glib::ExitCode {
    // Logging starts before anything else; the guard flushes the log file on exit.
    let _log_guard = logging::init(verbose);

    // The UI (Blueprint templates, style.css) is compiled into the binary by build.rs.
    if let Err(error) = register_resources() {
        tracing::error!(%error, "cannot load the built-in UI resources");
        return glib::ExitCode::FAILURE;
    }

    // The name notifications and the window list show.
    glib::set_application_name("TuxVitals");
    let app = adw::Application::builder()
        .application_id(config::APP_ID)
        .build();
    // GTK takes the text direction from the system language's script, not
    // from translations: keep the English interface left to right.
    app.connect_startup(|_| gtk::Widget::set_default_direction(gtk::TextDirection::Ltr));
    // The first activation is this process's own; a later one comes from a
    // TuxVitals started again, which wants to see the window.
    let hidden = std::cell::Cell::new(background);
    app.connect_activate(move |app| {
        if !hidden.take() {
            window::present(app);
        } else if !window::start_hidden(app) {
            tracing::warn!("not started: Keep Watching in the Background is off in Preferences");
        }
    });
    // One TuxVitals per session: when one runs already, this process only
    // asks it to show its window and exits. Say so, or a TuxVitals that is
    // stuck, hidden or on another display looks like one that never starts.
    match app.register(gio::Cancellable::NONE) {
        Ok(()) if app.is_remote() && background => {
            tracing::info!("already running: nothing to start in the background");
            return glib::ExitCode::SUCCESS;
        }
        Ok(()) if app.is_remote() => already_running(&app),
        Ok(()) => {}
        Err(error) => {
            // Running would register again and end the same way: go without
            // the session bus's say, as an instance of its own.
            tracing::warn!(%error, "cannot register on the session bus");
            app.set_flags(gio::ApplicationFlags::NON_UNIQUE);
        }
    }
    let code = app.run_with_args::<&str>(&[]);
    tracing::info!("exiting");
    code
}

/// Say that another TuxVitals runs and is asked to show its window, and
/// how to end it when no window appears.
fn already_running(app: &adw::Application) {
    // Inside Flatpak the session bus is reached through xdg-dbus-proxy, so
    // the bus names the proxy's process, not TuxVitals's: ending that one
    // would not help. `flatpak kill` finds the right one by the app's ID.
    if tuxvitals_core::in_flatpak() {
        tracing::info!("already running: asking it to show its window");
        eprintln!(
            "tuxvitals: already running; asking it to show its window. If no window \
             appears, run `flatpak kill {id}` and start TuxVitals again.",
            id = config::APP_ID,
        );
        return;
    }
    let shown = primary_pid(app).map_or_else(|| "?".to_owned(), |p| p.to_string());
    tracing::info!(pid = %shown, "already running: asking it to show its window");
    eprintln!(
        "tuxvitals: already running (process {shown}); asking it to show its window. \
         If no window appears, end that process and start TuxVitals again."
    );
}

/// The process ID of the TuxVitals that owns the app's name on the session
/// bus; `None` when the bus does not tell. Outside Flatpak only: inside it,
/// the bus names xdg-dbus-proxy.
fn primary_pid(app: &adw::Application) -> Option<u32> {
    let bus = app.dbus_connection()?;
    let reply = bus
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            Some(&(config::APP_ID,).to_variant()),
            Some(glib::VariantTy::new("(u)").ok()?),
            gio::DBusCallFlags::NONE,
            1000,
            gio::Cancellable::NONE,
        )
        .ok()?;
    reply.child_value(0).get::<u32>()
}

/// TuxVitals is in English only. GTK, libadwaita and GLib bring their own
/// translations (dialog buttons, size units); `LANGUAGE=en` keeps all of it
/// in English, whatever the system language. It must be set before GTK starts, and
/// while no other thread runs: this is the first thing `main` does.
fn english_only() {
    std::env::set_var("LANGUAGE", "en");
}

/// `--check-readings`: what TuxVitals reads, next to what the system's own
/// tools report, for this machine. Fails when a value differs.
fn check_readings() -> glib::ExitCode {
    println!(
        "TuxVitals {}: comparing its readings with the system's tools (a few seconds)...",
        config::VERSION
    );
    let checks = tuxvitals_core::check::check(&tuxvitals_core::SysRoot::host());
    print!("{}", tuxvitals_core::check::render(&checks));
    if tuxvitals_core::process::current_uid() != 0 {
        println!(
            "Run it with sudo too: power, installed memory and SATA drive \
             temperatures need root to compare."
        );
    }
    let differs = checks
        .iter()
        .any(|c| c.verdict == tuxvitals_core::check::Verdict::Differs);
    if differs {
        glib::ExitCode::FAILURE
    } else {
        glib::ExitCode::SUCCESS
    }
}

/// `--dump-hardware`: copy what TuxVitals reads into a `.tar.gz` that a
/// bug report can carry, and that tests can read back.
fn dump_hardware(file: Option<std::path::PathBuf>) -> glib::ExitCode {
    let stamp = glib::DateTime::now_local()
        .and_then(|d| d.format("%Y%m%d-%H%M%S"))
        .map_or_else(|_| String::from("now"), |s| s.to_string());
    let name = format!("tuxvitals-hardware-{stamp}");
    let file = file.unwrap_or_else(|| glib::home_dir().join(format!("{name}.tar.gz")));
    let work = match tuxvitals_core::dump::private_dir(&std::env::temp_dir()) {
        Ok(work) => work,
        Err(error) => {
            eprintln!("tuxvitals: cannot make a temporary folder: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let dir = work.join(&name);
    let result =
        tuxvitals_core::dump::dump(&tuxvitals_core::SysRoot::host(), &dir).and_then(|stats| {
            let about = format!(
                "tuxvitals {}\nfiles {}, links {}, left out {}\n",
                config::VERSION,
                stats.files,
                stats.links,
                stats.skipped
            );
            std::fs::write(dir.join("tuxvitals.txt"), about)?;
            let status = std::process::Command::new("tar")
                // The archive names no owner either: that is the user's name.
                .args(["--owner=0", "--group=0", "--numeric-owner"])
                .arg("-czf")
                .arg(&file)
                .arg("-C")
                .arg(&work)
                .arg(&name)
                .status()?;
            if status.success() {
                Ok(stats)
            } else {
                Err(std::io::Error::other(format!("tar failed: {status}")))
            }
        });
    let _ = std::fs::remove_dir_all(&work);
    match result {
        Ok(stats) => {
            println!(
                "Saved {} files to {}\n\
                 Processes are left out; serial numbers, network addresses, UUIDs and \
                 names are replaced. Issues are public: look through it before you \
                 attach it to one at https://github.com/amirmwhdi/TuxVitals/issues",
                stats.files,
                file.display()
            );
            glib::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("tuxvitals: cannot save the hardware files: {error}");
            glib::ExitCode::FAILURE
        }
    }
}

/// Embed the GResource built by build.rs and register the custom widget
/// types that templates refer to, such as `$TvGraph`.
fn register_resources() -> Result<(), glib::Error> {
    gio::resources_register_include!("tuxvitals.gresource")?;
    widgets::Graph::ensure_type();
    widgets::PageFrame::ensure_type();
    preferences::PreferencesDialog::ensure_type();
    Ok(())
}

fn print_help() {
    println!(
        "Usage: tuxvitals [OPTIONS]

Options:
  -v, --verbose   Detailed logs in the terminal and the log file
      --background
                  Start without a window, to send alerts (needs Preferences >
                  Keep Watching in the Background)
      --check-readings
                  Compare every reading with what the system's own tools
                  report (sensors, free, df, upower, iw, nvidia-smi, ...)
      --dump-hardware [FILE.tar.gz]
                  Save the system files TuxVitals reads, without processes and
                  with names and numbers replaced, to send with a bug report
  -V, --version   Print the version and exit
  -h, --help      Print this help and exit

Environment:
  {log}=<filter>   Log filter, e.g. debug or tuxvitals_core=trace
  {root}=<dir>  Read <dir>/proc and <dir>/sys instead of the real ones

Log files: {dir}",
        log = logging::LOG_ENV,
        root = tuxvitals_core::root::SYSROOT_ENV,
        dir = logging::log_dir().display(),
    );
}

#[cfg(test)]
mod tests {
    /// Every template must load: a Blueprint `id` that Rust expects but the
    /// file lacks only shows up at run time. Needs a display (CI runs the
    /// tests under xvfb-run); without one the check is skipped.
    #[test]
    fn templates_load() {
        super::register_resources().expect("resources");
        if gtk::init().is_err() {
            // On CI there is always one: a check that skips itself is no check.
            assert!(
                std::env::var_os("TUXVITALS_NO_SKIPS").is_none(),
                "no display to test the window on"
            );
            eprintln!("no display: skipping template check");
            return;
        }
        let app = adw::Application::builder()
            .application_id("io.github.amirmwhdi.TuxVitals.Test")
            .flags(super::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        // Started, as an application is before it makes its windows.
        super::gio::prelude::ApplicationExt::register(&app, super::gio::Cancellable::NONE)
            .expect("the application starts");
        let _window = super::window::Window::new(&app);
        let pages = [("cpu".to_owned(), "Processor".to_owned())];
        let _pref = super::preferences::PreferencesDialog::new(&pages);
        super::window::check_sidebar(&app);
        super::modules::processes::places::check();
        super::modules::processes::check_list();
        for module in super::modules::all() {
            let page = (module.page)();
            let frame = super::widgets::PageFrame::new(&page.widget());
            // Two misses are tolerated, the third shows the banner, data hides it.
            assert!(!frame.set_has_data(false));
            assert!(!frame.set_has_data(false));
            assert!(frame.set_has_data(false));
            assert!(!frame.set_has_data(true));
        }
        super::modules::checks::run();
    }

    #[test]
    fn the_command_line() {
        use super::{command, Command};
        let read = |args: &[&str]| {
            let args: Vec<std::ffi::OsString> = args.iter().map(Into::into).collect();
            command(&args)
        };
        let run = |verbose, background| {
            Ok(Command::Run {
                verbose,
                background,
            })
        };
        assert_eq!(read(&[]), run(false, false));
        assert_eq!(read(&["-v"]), run(true, false));
        assert_eq!(read(&["--background", "--verbose"]), run(true, true));
        assert_eq!(read(&["-v", "--version"]), Ok(Command::Version));
        assert_eq!(read(&["--dump-hardware"]), Ok(Command::DumpHardware(None)));
        assert_eq!(
            read(&["--dump-hardware", "a.tar.gz"]),
            Ok(Command::DumpHardware(Some("a.tar.gz".into())))
        );
        // An option is no file name.
        assert_eq!(
            read(&["--dump-hardware", "--verbose"]),
            Ok(Command::DumpHardware(None))
        );
        assert_eq!(read(&["--verbos"]), Err("unknown option '--verbos'".into()));
        assert_eq!(read(&[""]), Err("unknown option ''".into()));
    }
}
