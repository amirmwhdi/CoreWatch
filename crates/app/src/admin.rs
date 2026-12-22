//! Preferences > Administrator Access: turns the system service
//! (`tuxvitals-daemon`, see `tuxvitals_core::helper`) on and off.
//!
//! Turning it on runs `pkexec systemctl enable --now tuxvitals-daemon.service`:
//! polkit asks for an administrator's password once, and systemd starts the
//! service now and with every boot. The collectors connect to it by
//! themselves within a few seconds, so nothing restarts.

use crate::toast;
use adw::prelude::*;
use gtk::{gio, glib};
use std::ffi::OsStr;
use std::time::{Duration, Instant};
use tuxvitals_core::helper::{self, Availability};

/// How long a started service may take to open its socket.
const SETTLE: Duration = Duration::from_secs(3);

/// Show the service's state in `row` and let `button` change it.
pub fn attach(
    dialog: &impl IsA<adw::PreferencesDialog>,
    row: &adw::ActionRow,
    button: &gtk::Button,
) {
    // Until the service has answered.
    button.set_sensitive(false);
    glib::spawn_future_local(glib::clone!(
        #[weak]
        row,
        #[weak]
        button,
        async move { show(&row, &button, availability().await) }
    ));
    button.connect_clicked(glib::clone!(
        #[weak(rename_to = dialog)]
        dialog.upcast_ref::<adw::PreferencesDialog>(),
        #[weak]
        row,
        move |button| {
            button.set_sensitive(false);
            glib::spawn_future_local(glib::clone!(
                #[weak]
                dialog,
                #[weak]
                row,
                #[weak]
                button,
                async move { change(&dialog, &row, &button).await }
            ));
        }
    ));
}

/// The service's state. Asking it waits for its answer, up to a second when
/// it is stuck: not on the main thread.
async fn availability() -> Availability {
    gio::spawn_blocking(helper::availability)
        .await
        .unwrap_or(Availability::NotInstalled)
}

/// Turn the service on, off, or restart it, whichever its state calls for.
async fn change(dialog: &adw::PreferencesDialog, row: &adw::ActionRow, button: &gtk::Button) {
    let before = availability().await;
    let verb = match before {
        Availability::Stopped => "enable",
        Availability::Outdated => "restart",
        Availability::Running | Availability::Denied => "disable",
        other => return show(row, button, other),
    };
    row.set_subtitle("Waiting for an administrator's password…");
    let outcome = systemctl(verb).await;
    if let Outcome::Failed(message) = &outcome {
        dialog.add_toast(toast::plain(message));
    }
    let mut now = availability().await;
    if matches!(outcome, Outcome::Done) {
        // The service takes a moment to open its socket.
        let started = Instant::now();
        while now == before && started.elapsed() < SETTLE {
            glib::timeout_future(Duration::from_millis(200)).await;
            now = availability().await;
        }
    }
    show(row, button, now);
}

/// What came of asking for a change.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Done,
    /// The user closed the password dialog: nothing to say.
    Cancelled,
    /// With a message for the user.
    Failed(String),
}

/// `pkexec systemctl <verb> --now tuxvitals-daemon.service` (`restart`
/// without `--now`).
async fn systemctl(verb: &str) -> Outcome {
    let failed = |message: &str| Outcome::Failed(message.to_owned());
    let Some(pkexec) = glib::find_program_in_path("pkexec") else {
        return failed("pkexec was not found: install polkit to turn the service on");
    };
    let Some(systemctl) = glib::find_program_in_path("systemctl") else {
        return failed("systemctl was not found: this system does not use systemd");
    };
    let mut argv: Vec<&OsStr> = vec![pkexec.as_os_str(), systemctl.as_os_str(), OsStr::new(verb)];
    if verb != "restart" {
        argv.push(OsStr::new("--now"));
    }
    argv.push(OsStr::new(helper::UNIT));
    let process = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::STDERR_PIPE) {
        Ok(process) => process,
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    let stderr = match process.communicate_utf8_future(None).await {
        Ok((_, stderr)) => stderr.map(String::from).unwrap_or_default(),
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    // A signal leaves no exit status.
    let code = process.has_exited().then(|| process.exit_status());
    let outcome = outcome(verb, code, stderr.trim());
    if let Outcome::Failed(_) = outcome {
        tracing::warn!(
            verb,
            ?code,
            stderr = stderr.trim(),
            "the service did not change"
        );
    }
    outcome
}

/// What pkexec's exit status (pkexec(1)) and error text mean.
fn outcome(verb: &str, code: Option<i32>, stderr: &str) -> Outcome {
    match code {
        Some(0) => Outcome::Done,
        Some(126) => Outcome::Cancelled,
        // Not authorized, or nobody to ask: a desktop without a polkit
        // agent shows no password dialog at all.
        Some(127) => Outcome::Failed(String::from(
            "Not authorized. If no password dialog appeared, this desktop runs no polkit \
             authentication agent",
        )),
        _ if stderr.is_empty() => Outcome::Failed(format!("Could not {verb} the system service")),
        _ => Outcome::Failed(format!("Could not {verb} the system service: {stderr}")),
    }
}

fn show(row: &adw::ActionRow, button: &gtk::Button, state: Availability) {
    let (subtitle, label, sensitive) = match state {
        Availability::Root => (
            "Not needed: TuxVitals runs as root and reads everything already",
            None,
            false,
        ),
        Availability::Sandboxed => (
            "Not available in the Flatpak: the sandbox cannot reach a system service. \
             TuxVitals from your distribution's package (deb, rpm or Arch) has it.",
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
            "On, but from another version of TuxVitals: restart it to use it",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_closed_password_dialog_goes_without_a_word() {
        assert_eq!(outcome("enable", Some(0), ""), Outcome::Done);
        assert_eq!(outcome("enable", Some(126), "x"), Outcome::Cancelled);
        let text = |code, stderr| match outcome("enable", code, stderr) {
            Outcome::Failed(text) => text,
            other => panic!("{other:?}"),
        };
        assert!(text(Some(127), "").contains("polkit"));
        assert_eq!(text(Some(1), ""), "Could not enable the system service");
        assert!(text(Some(5), "Unit not found").ends_with("Unit not found"));
        assert!(!text(None, "").is_empty());
    }
}
