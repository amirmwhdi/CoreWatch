//! Preferences > Administrator Access: turns the system service
//! (`corewatch-daemon`, see `corewatch_core::helper`) on and off.
//!
//! Turning it on runs `pkexec systemctl enable --now corewatch-daemon.service`:
//! polkit asks for an administrator's password once, and systemd starts the
//! service now and with every boot. The collectors connect to it by
//! themselves within a few seconds, so nothing restarts.

use adw::prelude::*;
use corewatch_core::helper::{self, Availability};
use gtk::{gio, glib};
use std::ffi::OsStr;
use std::time::Duration;

/// Show the service's state in `row` and let `button` change it.
pub fn attach(
    dialog: &impl IsA<adw::PreferencesDialog>,
    row: &adw::ActionRow,
    button: &gtk::Button,
) {
    show(row, button, helper::availability());
    let dialog = dialog.clone().upcast::<adw::PreferencesDialog>();
    let row = row.clone();
    button.connect_clicked(move |button| {
        let before = helper::availability();
        let verb = match before {
            Availability::Stopped => "enable",
            Availability::Outdated => "restart",
            Availability::Running | Availability::Denied => "disable",
            _ => return,
        };
        button.set_sensitive(false);
        row.set_subtitle("Waiting for an administrator's password…");
        let (dialog, row, button) = (dialog.clone(), row.clone(), button.clone());
        glib::spawn_future_local(async move {
            if let Err(message) = systemctl(verb).await {
                dialog.add_toast(adw::Toast::new(&message));
            }
            // The service takes a moment to open its socket.
            let mut now = helper::availability();
            for _ in 0..15 {
                if now != before {
                    break;
                }
                glib::timeout_future(Duration::from_millis(200)).await;
                now = helper::availability();
            }
            show(&row, &button, now);
        });
    });
}

/// `pkexec systemctl <verb> --now corewatch-daemon.service` (`restart`
/// without `--now`). `Err` with a message for the user, unless they only
/// closed the password dialog.
async fn systemctl(verb: &str) -> Result<(), String> {
    let Some(pkexec) = glib::find_program_in_path("pkexec") else {
        return Err(String::from(
            "pkexec was not found: install polkit to turn the service on",
        ));
    };
    let Some(systemctl) = glib::find_program_in_path("systemctl") else {
        return Err(String::from(
            "systemctl was not found: this system does not use systemd",
        ));
    };
    let mut argv: Vec<&OsStr> = vec![pkexec.as_os_str(), systemctl.as_os_str(), OsStr::new(verb)];
    if verb != "restart" {
        argv.push(OsStr::new("--now"));
    }
    argv.push(OsStr::new(helper::UNIT));
    let process = gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDERR_PIPE)
        .map_err(|e| e.to_string())?;
    let (_, stderr) = process
        .communicate_utf8_future(None)
        .await
        .map_err(|e| e.to_string())?;
    match process.exit_status() {
        0 => Ok(()),
        // The password dialog was closed, or the password was wrong
        // three times: nothing to say.
        126 | 127 => Ok(()),
        code => {
            let detail = stderr.as_deref().map(str::trim).unwrap_or_default();
            tracing::warn!("systemctl {verb} {}: exit {code}: {detail}", helper::UNIT);
            Err(if detail.is_empty() {
                format!("Could not {verb} the system service")
            } else {
                format!("Could not {verb} the system service: {detail}")
            })
        }
    }
}

fn show(row: &adw::ActionRow, button: &gtk::Button, state: Availability) {
    let (subtitle, label, sensitive) = match state {
        Availability::Root => (
            "Not needed: Corewatch runs as root and reads everything already",
            None,
            false,
        ),
        Availability::Sandboxed => (
            "Not available in the Flatpak: the sandbox cannot reach a system service. \
             Corewatch from your distribution's package (deb, rpm or Arch) has it.",
            None,
            false,
        ),
        Availability::NotInstalled => (
            "Not installed: the service comes with the deb, rpm and Arch packages, \
             not with the AppImage",
            None,
            false,
        ),
        Availability::NoSystemd => (
            "Not available: the service runs under systemd, which this system does not use",
            None,
            false,
        ),
        Availability::Outdated => (
            "On, but from another version of Corewatch: restart it to use it",
            Some("Restart"),
            true,
        ),
        Availability::Stopped => (
            "Off: other users' processes and the processor's power are not shown",
            Some("Turn On"),
            true,
        ),
        Availability::Running => (
            "On: every user's processes and the processor's power are shown",
            Some("Turn Off"),
            true,
        ),
        Availability::Denied => (
            "On, but your account is not an administrator (in the wheel or sudo group), \
             so the service does not answer it",
            Some("Turn Off"),
            true,
        ),
    };
    row.set_subtitle(subtitle);
    row.set_sensitive(sensitive);
    button.set_visible(label.is_some());
    button.set_sensitive(sensitive);
    if let Some(label) = label {
        button.set_label(label);
    }
    if matches!(label, Some("Turn On" | "Restart")) {
        button.add_css_class("suggested-action");
    } else {
        button.remove_css_class("suggested-action");
    }
}
