//! Which app or service a process belongs to, from its cgroup.
//!
//! systemd puts every app a desktop starts in its own unit, named after the
//! app's ID (the name of its `.desktop` file):
//!
//! ```text
//! 0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-org.gnome.Nautilus-4242.scope
//! 0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.mozilla.firefox-77.scope
//! 0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-org.kde.dolphin@a1b2.service
//! 0::/system.slice/NetworkManager.service
//! ```
//!
//! (`app-[<launcher>-]<id>[-<random>].scope` or `[@<random>].service`, as
//! the XDG standard for systemd units says.) Every process of one app, its
//! helpers and web content included, shares the app's unit. Services are
//! grouped by unit name; kernel threads have no unit.

/// The group of a process: an app ID or a unit name; `None` for kernel
/// threads and processes outside any unit.
pub fn group(cgroup_file: &str) -> Option<String> {
    // cgroup v2: one line "0::<path>". On v1 the "name=systemd" line has
    // the same path, and a "0::" line may be there too, without a unit.
    let unified = cgroup_file.lines().find_map(|l| l.strip_prefix("0::"));
    let legacy = cgroup_file
        .lines()
        .find_map(|l| l.split_once(":name=systemd:").map(|(_, p)| p));
    let unit = [unified, legacy].into_iter().flatten().find_map(unit_of)?;
    let raw_app = unit.strip_prefix("app-");
    let id = if let Some(app) = raw_app {
        match app.strip_suffix(".scope") {
            Some(name) => app_id(name, true),
            None => app_id(app.strip_suffix(".service")?, false),
        }
    } else {
        let unit = unescape(unit);
        let name = unit
            .strip_suffix(".scope")
            .or_else(|| unit.strip_suffix(".service"))?;
        if let Some(rest) = name.strip_prefix("dbus-:") {
            // A D-Bus activated service: "dbus-:1.2-org.gnome.Calendar@0".
            let (_, id) = rest.split_once('-')?;
            without_instance(id).to_owned()
        } else if name == "init" {
            return None; // the user's or the system's service manager itself
        } else {
            without_instance(name).to_owned()
        }
    };
    (!id.is_empty()).then_some(id)
}

/// The innermost unit in a cgroup path.
fn unit_of(path: &str) -> Option<&str> {
    path.rsplit('/')
        .find(|c| c.ends_with(".scope") || c.ends_with(".service"))
}

/// Whether a group says nothing about the app: a login session's scope
/// (`session-3`), which holds every app a desktop starts without a scope of
/// its own, or a terminal tab's (`vte-spawn-<uuid>`, `ptyxis-spawn-<uuid>`),
/// which holds whatever runs in it.
pub fn is_shared(group: &str) -> bool {
    let session = group
        .strip_prefix("session-")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_alphanumeric()));
    let tab = group.split_once("-spawn-").is_some_and(|(_, id)| {
        id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    });
    session || tab
}

/// Launchers known to put their own name before the app ID, for units that
/// do not escape the dashes inside a name.
const LAUNCHERS: [&str; 8] = [
    "gnome", "flatpak", "kde", "xfce", "cosmic", "lxqt", "mate", "budgie",
];

/// `[<launcher>-]<id>-<random>` (a scope) or `[<launcher>-]<id>[@<random>]`
/// (a service) to `<id>`; `name` still has systemd's escapes.
///
/// The XDG standard escapes a dash inside any part as `\x2d`, so the dashes
/// left tell the parts apart, whoever the launcher is (`Hyprland`, `niri`).
/// Launchers that do not escape are taken apart by name instead.
fn app_id(name: &str, scope: bool) -> String {
    let name = without_instance(name);
    let parts: Vec<&str> = name.split('-').collect();
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let id = match (scope, parts.as_slice()) {
        (true, [_, id, _]) => (*id).to_owned(),
        (_, [launcher, id]) if LAUNCHERS.contains(launcher) => (*id).to_owned(),
        (true, [id, _]) | (false, [_, id] | [id]) => (*id).to_owned(),
        _ => {
            let rest = match name.split_once('-') {
                Some((launcher, rest)) if LAUNCHERS.contains(&launcher) => rest,
                _ => name,
            };
            match rest.rsplit_once('-') {
                Some((id, n)) if scope && number(n) => id.to_owned(),
                _ => rest.to_owned(),
            }
        }
    };
    unescape(&id).into_owned()
}

fn without_instance(name: &str) -> &str {
    name.split_once('@').map_or(name, |(base, _)| base)
}

/// systemd escapes a "-" inside a name as `\x2d`.
fn unescape(unit: &str) -> std::borrow::Cow<'_, str> {
    if unit.contains("\\x") {
        let mut out = String::with_capacity(unit.len());
        let mut rest = unit;
        while let Some(i) = rest.find("\\x") {
            out.push_str(&rest[..i]);
            let hex = rest.get(i + 2..i + 4);
            match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                Some(byte) if byte.is_ascii() => {
                    out.push(char::from(byte));
                    rest = &rest[i + 4..];
                }
                _ => {
                    out.push_str("\\x");
                    rest = &rest[i + 2..];
                }
            }
        }
        out.push_str(rest);
        out.into()
    } else {
        unit.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_and_terminal_tabs_are_no_app() {
        assert!(is_shared("session-3"));
        assert!(is_shared("session-c2"));
        assert!(!is_shared("session-"));
        assert!(!is_shared("org.gnome.Nautilus"));
        assert!(is_shared("vte-spawn-89aec805-7fe9-4803-8cad-d1c0e9c8e187"));
        assert!(!is_shared("vte-spawn-er"));
    }

    #[test]
    fn launchers_nobody_listed_and_random_parts_that_are_no_number() {
        let id = |unit: &str| group(&format!("{USER}/app.slice/{unit}\n"));
        assert_eq!(
            id("app-Hyprland-firefox-1a2b.scope").as_deref(),
            Some("firefox")
        );
        assert_eq!(
            id("app-niri-org.gnome.Nautilus-77.scope").as_deref(),
            Some("org.gnome.Nautilus")
        );
        assert_eq!(
            id("app-org.kde.konsole-5f3a9c.scope").as_deref(),
            Some("org.kde.konsole")
        );
        assert_eq!(
            id("app-gnome-visual\\x2dstudio-5.scope").as_deref(),
            Some("visual-studio")
        );
        // A name whose dashes were not escaped.
        assert_eq!(
            id("app-gnome-google-chrome-5.scope").as_deref(),
            Some("google-chrome")
        );
        // A v1 machine whose unified line names no unit.
        assert_eq!(
            group("1:name=systemd:/system.slice/cron.service\n0::/\n").as_deref(),
            Some("cron")
        );
    }

    use super::group;

    const USER: &str = "0::/user.slice/user-1000.slice/user@1000.service";

    #[test]
    fn apps_by_id() {
        let cases = [
            (
                "app.slice/app-gnome-org.gnome.Nautilus-4242.scope",
                "org.gnome.Nautilus",
            ),
            ("app.slice/app-gnome-firefox-123.scope", "firefox"),
            (
                "app.slice/app-flatpak-org.mozilla.firefox-77.scope",
                "org.mozilla.firefox",
            ),
            (
                "app.slice/app-org.kde.dolphin@a1b2c3.service",
                "org.kde.dolphin",
            ),
            (
                "app.slice/app-gnome-org.gnome.Evolution\\x2dalarm\\x2dnotify-2367.scope",
                "org.gnome.Evolution-alarm-notify",
            ),
            // A child cgroup inside an app's scope still belongs to the app.
            (
                "app.slice/app-flatpak-com.valvesoftware.Steam-9.scope/game",
                "com.valvesoftware.Steam",
            ),
        ];
        for (path, id) in cases {
            let text = format!("{USER}/{path}\n");
            assert_eq!(group(&text).as_deref(), Some(id), "{path}");
        }
    }

    #[test]
    fn services_by_unit() {
        assert_eq!(
            group("0::/system.slice/NetworkManager.service\n").as_deref(),
            Some("NetworkManager")
        );
        assert_eq!(
            group(&format!(
                "{USER}/session.slice/org.gnome.Shell@wayland.service\n"
            ))
            .as_deref(),
            Some("org.gnome.Shell")
        );
        assert_eq!(
            group(&format!("{USER}/app.slice/app-dbus\\x2d:1.2\\x2dorg.gnome.Calendar.slice/dbus-:1.2-org.gnome.Calendar@0.service\n")).as_deref(),
            Some("org.gnome.Calendar")
        );
        assert_eq!(
            group("0::/user.slice/user-1000.slice/session-3.scope\n").as_deref(),
            Some("session-3")
        );
    }

    #[test]
    fn kernel_threads_and_managers_have_no_group() {
        assert_eq!(group("0::/\n"), None);
        assert_eq!(group(&format!("{USER}/init.scope\n")), None);
        assert_eq!(group("0::/init.scope\n"), None);
        assert_eq!(group(""), None);
    }

    #[test]
    fn cgroup_v1_uses_the_systemd_hierarchy() {
        let text = "12:cpu,cpuacct:/\n1:name=systemd:/system.slice/cron.service\n";
        assert_eq!(group(text).as_deref(), Some("cron"));
    }
}
