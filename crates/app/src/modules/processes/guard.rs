//! Which processes must not be ended or suspended from here, and which need
//! a warning that says what will really happen.

use super::row::ProcessRow;
use crate::config;
use tuxvitals_core::process::current_uid;

/// What the user is about to do to a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    End,
    Suspend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Fine,
    /// Possible, after this warning.
    Warn(&'static str),
    /// Not from here; why.
    Refuse(&'static str),
}

/// What the verdict looks at.
#[derive(Debug, Clone, Copy)]
struct Subject<'a> {
    pid: u32,
    name: &'a str,
    group: Option<&'a str>,
    uid: u32,
    kernel_thread: bool,
}

/// Who is asking.
#[derive(Debug, Clone, Copy)]
struct Me {
    /// This process; `None` inside Flatpak, where the list has the host's
    /// numbers and this one is the sandbox's.
    pid: Option<u32>,
    uid: u32,
}

/// Programs the whole desktop session runs in or depends on: ending one logs
/// the user out or leaves a dead screen.
const SESSION: &[&str] = &[
    // Shells and compositors.
    "gnome-shell",
    "kwin_wayland",
    "kwin_wayland_wrapper",
    "kwin_x11",
    "cinnamon",
    "budgie-wm",
    "gala",
    "cosmic-comp",
    "sway",
    "hyprland",
    "niri",
    "river",
    "labwc",
    "wayfire",
    "weston",
    "phoc",
    "xorg",
    "x",
    "xwayland",
    // Session managers and login screens.
    "gnome-session",
    "gnome-session-binary",
    "gnome-session-service",
    "gnome-session-init-worker",
    "startplasma-wayland",
    "startplasma-x11",
    "plasma_session",
    "ksmserver",
    "xfce4-session",
    "mate-session",
    "lxqt-session",
    "cinnamon-session",
    "cinnamon-session-binary",
    "cosmic-session",
    "gdm",
    "gdm3",
    "gdm-session-worker",
    "gdm-wayland-session",
    "gdm-x-session",
    "sddm",
    "sddm-helper",
    "lightdm",
    "greetd",
    // What every program of the session talks to or runs under.
    "systemd",
    "dbus-daemon",
    "dbus-broker",
    "dbus-broker-launch",
];

fn judge(act: Act, s: Subject, me: Me) -> Verdict {
    let own = match me.pid {
        Some(pid) => s.pid == pid,
        None => s.group == Some(config::APP_ID),
    };
    if own {
        return Verdict::Refuse(match act {
            Act::End => "This is TuxVitals itself: use Quit in its menu",
            Act::Suspend => "This is TuxVitals itself: suspended, it could not resume itself",
        });
    }
    if s.pid == 1 {
        return Verdict::Refuse("Process 1 runs the whole system: it cannot be ended or suspended");
    }
    if s.kernel_thread {
        return Verdict::Refuse("This is a part of the kernel: it cannot be ended or suspended");
    }
    let name = s.name.to_lowercase();
    if SESSION.contains(&name.as_str()) {
        return Verdict::Warn(match act {
            Act::End => {
                "Your desktop session depends on this program. Ending it can close every \
                 open program and log you out, and unsaved work is lost."
            }
            Act::Suspend => {
                "Your desktop session depends on this program. Suspending it can freeze the \
                 whole screen, and then it cannot be resumed from here."
            }
        });
    }
    // Only root reaches other users' processes.
    if me.uid == 0 && s.uid == 0 {
        return Verdict::Warn(match act {
            Act::End => {
                "This belongs to the system. Ending it can stop a part of the system from \
                 working until the computer restarts."
            }
            Act::Suspend => {
                "This belongs to the system. Suspending it can make a part of the system \
                 stop answering until it is resumed."
            }
        });
    }
    Verdict::Fine
}

/// The verdict on one process.
pub fn check(act: Act, process: &ProcessRow) -> Verdict {
    let me = Me {
        pid: (!tuxvitals_core::in_flatpak()).then(std::process::id),
        uid: current_uid(),
    };
    let (name, group) = (process.name(), process.group());
    let subject = Subject {
        pid: process.pid(),
        name: &name,
        group: group.as_deref(),
        uid: process.uid(),
        kernel_thread: process.is_kernel_thread(),
    };
    judge(act, subject, me)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: Me = Me {
        pid: Some(500),
        uid: 1000,
    };

    fn subject(pid: u32, name: &str) -> Subject<'_> {
        Subject {
            pid,
            name,
            group: None,
            uid: 1000,
            kernel_thread: false,
        }
    }

    #[test]
    fn tuxvitals_and_the_foundations_are_left_alone() {
        let refused = |s, me| {
            [Act::End, Act::Suspend]
                .iter()
                .all(|act| matches!(judge(*act, s, me), Verdict::Refuse(_)))
        };
        assert!(refused(subject(500, "tuxvitals"), USER));
        assert!(refused(subject(1, "systemd"), USER));
        let kernel = Subject {
            kernel_thread: true,
            ..subject(77, "kworker/0:1")
        };
        assert!(refused(kernel, USER));
        // Inside Flatpak the pid says nothing; the app's unit does.
        let sandboxed = Me { pid: None, ..USER };
        let own = Subject {
            group: Some(config::APP_ID),
            ..subject(9000, "tuxvitals")
        };
        assert!(refused(own, sandboxed));
        assert_eq!(
            judge(Act::End, subject(2, "bash"), sandboxed),
            Verdict::Fine
        );
    }

    #[test]
    fn the_desktop_is_ended_only_after_a_warning() {
        for name in ["gnome-shell", "Hyprland", "Xorg", "systemd"] {
            assert!(
                matches!(judge(Act::End, subject(900, name), USER), Verdict::Warn(_)),
                "{name}"
            );
        }
        assert_eq!(
            judge(Act::End, subject(900, "firefox"), USER),
            Verdict::Fine
        );
    }

    #[test]
    fn root_is_warned_about_system_services() {
        let root = Me { uid: 0, ..USER };
        let service = Subject {
            uid: 0,
            ..subject(900, "NetworkManager")
        };
        assert!(matches!(judge(Act::End, service, root), Verdict::Warn(_)));
        assert_eq!(judge(Act::End, subject(901, "bash"), root), Verdict::Fine);
    }
}
