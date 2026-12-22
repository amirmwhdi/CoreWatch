//! Icons for processes, from the `.desktop` files of installed apps.
//!
//! A process is matched to an app by the program its `Exec` line starts
//! (`firefox`), its `StartupWMClass`, or the app id (`org.gnome.Nautilus`
//! matches `nautilus`). Inside Flatpak the host's apps are read through
//! `/run/host` and the Flatpak export directories, and their icon folders
//! are added to the icon theme.

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Shown for processes that belong to no app, and for kernel threads: the
/// icon GNOME System Monitor shows for them.
pub const FALLBACK: &str = "application-x-executable";

/// The same icon in one colour, for an icon theme without the full-colour one.
const FALLBACK_SYMBOLIC: &str = "application-x-executable-symbolic";

/// Icons and names of the installed apps.
pub struct AppIcons {
    /// Process name (lowercase) to icon.
    icons: HashMap<String, gio::Icon>,
    /// Desktop ID (lowercase) to the app's name and icon.
    apps: HashMap<String, (String, gio::Icon)>,
    fallback: gio::Icon,
}

/// An app's icon as its `.desktop` file names it: a theme icon name, or a
/// file path when it starts with `/`.
type IconSpec = String;

/// What [`AppIcons::read`] finds: process name (lowercase) to icon. Plain
/// strings, so it can be built on another thread; `gio::Icon` cannot.
pub struct IconTable {
    icons: HashMap<String, IconSpec>,
    apps: HashMap<String, (String, IconSpec)>,
    flatpak: bool,
    dirs: Vec<PathBuf>,
}

impl AppIcons {
    /// Only the fallback icon, until [`AppIcons::from_table`] has the apps.
    pub fn empty() -> Self {
        Self {
            icons: HashMap::new(),
            apps: HashMap::new(),
            fallback: gio::ThemedIcon::from_names(&[FALLBACK, FALLBACK_SYMBOLIC]).upcast(),
        }
    }

    /// Read every installed app's `.desktop` file. Hundreds of small files:
    /// call it off the main thread.
    pub fn read() -> IconTable {
        let flatpak = tuxvitals_core::in_flatpak();
        let dirs = data_dirs(flatpak);
        let mut icons = HashMap::new();
        let mut apps = HashMap::new();
        for dir in &dirs {
            let Ok(entries) = std::fs::read_dir(dir.join("applications")) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "desktop") {
                    read_desktop(&path, flatpak, &mut icons, &mut apps);
                }
            }
        }
        IconTable {
            icons,
            apps,
            flatpak,
            dirs,
        }
    }

    /// The icons of a table from [`AppIcons::read`]; on the main thread.
    pub fn from_table(table: IconTable) -> Self {
        if table.flatpak {
            add_icon_paths(&table.dirs);
        }
        // One icon object per distinct icon, shared by all its names.
        let mut made: HashMap<IconSpec, gio::Icon> = HashMap::new();
        let mut icon_of = |spec: IconSpec| {
            made.entry(spec)
                .or_insert_with_key(|spec| make_icon(spec))
                .clone()
        };
        let icons = table
            .icons
            .into_iter()
            .map(|(name, spec)| (name, icon_of(spec)))
            .collect();
        let apps = table
            .apps
            .into_iter()
            .map(|(id, (name, spec))| (id, (name, icon_of(spec))))
            .collect();
        Self {
            icons,
            apps,
            ..Self::empty()
        }
    }

    /// The name and icon of the app with this desktop ID (`"org.gnome.Nautilus"`).
    pub fn app(&self, id: &str) -> Option<(&str, gio::Icon)> {
        let (name, icon) = self.apps.get(&id.to_lowercase())?;
        Some((name.as_str(), icon.clone()))
    }

    /// The icon shown for a group of processes that is not an app.
    pub fn fallback(&self) -> gio::Icon {
        self.fallback.clone()
    }

    pub fn lookup(&self, process: &str) -> gio::Icon {
        let key = process.to_lowercase();
        self.icons
            .get(&key)
            .or_else(|| key.strip_suffix("-bin").and_then(|k| self.icons.get(k)))
            .unwrap_or(&self.fallback)
            .clone()
    }
}

/// Folders with an `applications` subfolder, most specific first, so the
/// user's own apps win.
fn data_dirs(flatpak: bool) -> Vec<PathBuf> {
    let home = glib::home_dir();
    let mut dirs = Vec::new();
    if flatpak {
        // The sandbox's XDG variables point into the sandbox; use the host's.
        dirs.push(home.join(".local/share"));
        dirs.push(home.join(".local/share/flatpak/exports/share"));
        dirs.push(PathBuf::from("/var/lib/flatpak/exports/share"));
        dirs.push(PathBuf::from("/run/host/usr/local/share"));
        dirs.push(PathBuf::from("/run/host/usr/share"));
    } else {
        dirs.push(glib::user_data_dir());
        dirs.extend(glib::system_data_dirs());
    }
    dirs.dedup();
    dirs
}

/// Let the icon theme find the host's icons.
fn add_icon_paths(dirs: &[PathBuf]) {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let theme = gtk::IconTheme::for_display(&display);
    let known = theme.search_path();
    for dir in dirs {
        for sub in ["icons", "pixmaps"] {
            let path = dir.join(sub);
            if path.is_dir() && !known.contains(&path) {
                theme.add_search_path(&path);
            }
        }
    }
}

fn make_icon(spec: &str) -> gio::Icon {
    if spec.starts_with('/') {
        gio::FileIcon::new(&gio::File::for_path(spec)).upcast()
    } else {
        gio::ThemedIcon::new(spec).upcast()
    }
}

fn read_desktop(
    path: &Path,
    flatpak: bool,
    icons: &mut HashMap<String, IconSpec>,
    apps: &mut HashMap<String, (String, IconSpec)>,
) {
    let file = glib::KeyFile::new();
    if file.load_from_file(path, glib::KeyFileFlags::NONE).is_err() {
        return;
    }
    const GROUP: &str = "Desktop Entry";
    let get = |key: &str| file.string(GROUP, key).ok().map(String::from);
    if get("Type").as_deref() != Some("Application") {
        return;
    }
    // An app without an icon still has a name for its group.
    let icon = get("Icon")
        .filter(|i| !i.is_empty())
        .unwrap_or_else(|| FALLBACK.to_owned());
    // A host path; inside Flatpak the host's /usr is under /run/host.
    let icon = match icon.strip_prefix("/usr/") {
        Some(rest) if flatpak => format!("/run/host/usr/{rest}"),
        _ => icon,
    };

    let id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    // The app's name, for its group in the process list. The first folder
    // (the user's own) wins, as for the icons.
    if let Some(name) = get("Name").filter(|n| !n.is_empty()) {
        apps.entry(id.to_lowercase())
            .or_insert_with(|| (name, icon.clone()));
    }
    let mut keys = Vec::new();
    if let Some(exec) = get("Exec") {
        keys.extend(exec_program(&exec));
    }
    keys.extend(get("StartupWMClass"));
    keys.push(id.to_owned());
    if let Some(last) = id.rsplit('.').next() {
        keys.push(last.to_owned());
    }
    for key in keys {
        let key = key.to_lowercase();
        if key.is_empty() {
            continue;
        }
        // The kernel keeps 15 bytes of a name; Flatpak sees only those.
        if let Some(short) = key.get(..15).filter(|_| key.len() > 15) {
            icons
                .entry(short.to_owned())
                .or_insert_with(|| icon.clone());
        }
        icons.entry(key).or_insert_with(|| icon.clone());
    }
}

/// The program an `Exec` line starts: `env A=B foo %U` gives `foo`,
/// `flatpak run --command=foo org.App` gives `foo`, and `flatpak run
/// org.example.App` gives `app` (matched through the app id). An app that a
/// script runner starts (`python3 /usr/bin/foo`) gives the script: the
/// runner starts many programs, and none of them is this app.
pub fn exec_program(exec: &str) -> Option<String> {
    let mut words = exec.split_whitespace().map(|w| w.trim_matches('"'));
    let mut program = words.next()?;
    if base(program) == "env" {
        program = words.find(|w| !w.contains('=') && !w.starts_with('-'))?;
    }
    if base(program) == "flatpak" {
        let rest: Vec<&str> = words.collect();
        if let Some(cmd) = rest.iter().find_map(|w| w.strip_prefix("--command=")) {
            return Some(base(cmd).to_owned());
        }
        let app = rest.iter().find(|w| !w.starts_with('-') && **w != "run")?;
        return app.rsplit('.').next().map(str::to_owned);
    }
    if is_runner(base(program)) {
        // The script, not an option or the text of `sh -c`.
        let script = words.next().filter(|w| !w.starts_with('-'))?;
        return Some(base(script).to_owned());
    }
    Some(base(program).to_owned())
}

/// Whether `program` only runs what its arguments name: a script's
/// interpreter, or a launcher.
fn is_runner(program: &str) -> bool {
    const RUNNERS: &[&str] = &[
        "sh",
        "bash",
        "dash",
        "zsh",
        "fish",
        "ksh",
        "python",
        "perl",
        "ruby",
        "node",
        "gjs",
        "java",
        "mono",
        "wine",
        "lua",
        "php",
        "pkexec",
        "sudo",
        "xdg-open",
        "gtk-launch",
        "electron",
    ];
    // python3, python3.13, electron37
    let name = program.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    RUNNERS.contains(&name)
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::exec_program;

    #[test]
    fn exec_lines_name_their_program() {
        assert_eq!(
            exec_program("/usr/bin/firefox %u").as_deref(),
            Some("firefox")
        );
        assert_eq!(
            exec_program("env GDK_BACKEND=x11 code --new-window").as_deref(),
            Some("code")
        );
        assert_eq!(
            exec_program("/usr/bin/flatpak run --branch=stable --command=telegram-desktop org.telegram.desktop -- %u")
                .as_deref(),
            Some("telegram-desktop")
        );
        assert_eq!(
            exec_program("flatpak run org.gnome.Calculator").as_deref(),
            Some("Calculator")
        );
    }

    #[test]
    fn a_script_runner_is_not_the_app() {
        assert_eq!(
            exec_program("python3 /usr/bin/hplip-toolbox --x").as_deref(),
            Some("hplip-toolbox")
        );
        assert_eq!(exec_program("sh -c \"foo --bar\"").as_deref(), None);
        assert_eq!(
            exec_program("env A=1 python3.13 /opt/a/main.py").as_deref(),
            Some("main.py")
        );
        assert_eq!(
            exec_program("electron37 /usr/lib/code/code.js").as_deref(),
            Some("code.js")
        );
        assert_eq!(exec_program("shotwell %U").as_deref(), Some("shotwell"));
    }
}
