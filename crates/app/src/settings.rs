//! Persistent user settings stored in ~/.config/tuxvitals/settings.ini.
//!
//! [`AppSettings::load`] reads the file once; from then on the settings in
//! memory are the ones that count. [`AppSettings::save`] takes effect at once
//! and writes the file a moment later, so a row that changes many times in a
//! second is one write; [`flush`] writes what is still waiting.
//!
//! The file is never lost to a mistake: one that cannot be read is kept as
//! `settings.ini.bak`, keys this version does not know stay in the file, and
//! a failed write is logged and shown (see [`on_problem`]).

use crate::config::DEFAULT_SAMPLE_INTERVAL;
use crate::format::{NetworkUnits, SizeUnits, TemperatureUnit, Units};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    System = 0,
    Light = 1,
    Dark = 2,
}

impl ThemeMode {
    pub fn from_index(index: u32) -> Self {
        match index {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

/// How far back graphs reach, in minutes, as Preferences offers it.
pub const HISTORY_MINUTES: [u32; 4] = [1, 5, 15, 60];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdateSpeed {
    HalfSecond = 0, // 500ms (0.5s)
    #[default]
    Normal = 1, // 1000ms (1s)
    Slow = 2,       // 2000ms (2s)
}

impl UpdateSpeed {
    pub fn from_index(index: u32) -> Self {
        match index {
            0 => Self::HalfSecond,
            2 => Self::Slow,
            _ => Self::Normal,
        }
    }

    pub fn as_duration(&self) -> Duration {
        match self {
            Self::HalfSecond => Duration::from_millis(500),
            Self::Normal => DEFAULT_SAMPLE_INTERVAL,
            Self::Slow => Duration::from_millis(2000),
        }
    }

    pub fn as_millis(&self) -> u64 {
        self.as_duration().as_millis() as u64
    }

    pub fn from_millis(ms: u64) -> Self {
        match ms {
            0..=750 => Self::HalfSecond,
            751..=1500 => Self::Normal,
            _ => Self::Slow,
        }
    }
}

/// The page shown when TuxVitals starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPage {
    /// The page that was open when TuxVitals was closed.
    Last,
    /// Always this page, by id (`"overview"`, `"cpu"`, …).
    Page(String),
}

impl Default for StartPage {
    fn default() -> Self {
        Self::Page("overview".into())
    }
}

impl StartPage {
    fn as_str(&self) -> &str {
        match self {
            Self::Last => "last",
            Self::Page(id) => id,
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "last" => Self::Last,
            "" => Self::default(),
            id => Self::Page(id.to_owned()),
        }
    }
}

/// The limits past which TuxVitals sends a notification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlertSettings {
    pub enabled: bool,
    /// Processor or graphics card temperature, in °C.
    pub temperature_c: f32,
    /// Share of memory in use, 0.0..=1.0.
    pub memory_share: f32,
    /// Share of a filesystem in use, 0.0..=1.0.
    pub disk_share: f32,
    /// A process keeps a whole core busy for five minutes.
    pub busy_process: bool,
    /// A graphics card close to its temperature limit.
    pub gpu_limit: bool,
    /// A graphics card's video memory almost full.
    pub gpu_memory: bool,
    /// A graphics card slowed down for a minute.
    pub gpu_slowdown: bool,
    /// Closing the window leaves TuxVitals running, to keep watching.
    pub background: bool,
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            temperature_c: 90.0,
            memory_share: 0.9,
            disk_share: 0.95,
            busy_process: true,
            gpu_limit: true,
            gpu_memory: true,
            gpu_slowdown: true,
            background: false,
        }
    }
}

/// The temperature limits Preferences offers, in °C.
pub const TEMPERATURE_LIMITS: std::ops::RangeInclusive<f32> = 50.0..=110.0;

/// How long after a change the file is written.
const WRITE_AFTER: Duration = Duration::from_millis(400);

/// Told about a settings file that cannot be read or written.
type Problem = Rc<dyn Fn(&str)>;

thread_local! {
    /// The settings in use: as read once, or as last saved.
    static CURRENT: RefCell<Option<AppSettings>> = const { RefCell::new(None) };
    /// The write that is due, if any.
    static DUE: Cell<Option<glib::SourceId>> = const { Cell::new(None) };
    static ON_PROBLEM: RefCell<Option<Problem>> = const { RefCell::new(None) };
    /// Problems found before anyone listened.
    static UNTOLD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Call `f` with a sentence for the user when the settings cannot be read or
/// written, and at once with what went wrong before this call.
pub fn on_problem(f: impl Fn(&str) + 'static) {
    for text in UNTOLD.take() {
        f(&text);
    }
    ON_PROBLEM.set(Some(Rc::new(f)));
}

fn tell(text: &str) {
    match ON_PROBLEM.with_borrow(Clone::clone) {
        Some(f) => f(text),
        None => UNTOLD.with_borrow_mut(|u| u.push(text.to_owned())),
    }
}

/// Write the settings now if a change is still waiting to be written.
pub fn flush() {
    if let Some(source) = DUE.take() {
        source.remove();
        write_current();
    }
}

fn write_current() {
    let Some(settings) = CURRENT.with_borrow(Clone::clone) else {
        return;
    };
    if let Err(error) = settings.write_to(&AppSettings::file_path()) {
        tracing::warn!(%error, "cannot save the settings");
        tell(&format!("Could not save the settings: {error}"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppSettings {
    pub theme: ThemeMode,
    pub speed: UpdateSpeed,
    /// Graphs scroll continuously between samples; off, they move once per
    /// sample and draw nothing in between, which saves power.
    pub smooth_graphs: bool,
    pub units: Units,
    pub start_page: StartPage,
    /// The page open when TuxVitals was last closed.
    pub last_page: String,
    /// The process list groups processes by app.
    pub group_processes: bool,
    /// How far back graphs reach; one of [`HISTORY_MINUTES`].
    pub history_minutes: u32,
    /// The process list's columns the user hid, by their id
    /// (`disk-read`, `graphics-card`; see `modules::processes::columns`).
    pub hidden_columns: Vec<String>,
    /// The column the process list is sorted by, by its id, and whether the
    /// largest comes first.
    pub sort_column: String,
    pub sort_descending: bool,
    /// The user closed the process list's note about administrator access.
    pub admin_note_closed: bool,
    pub alerts: AlertSettings,
    /// Apps (see `alerts::app_of`) whose busy processes are no news.
    pub ignored_busy: Vec<String>,
    /// The window's size when last resized, and whether it was maximized;
    /// `None` until the user first resizes it.
    pub window_size: Option<(i32, i32)>,
    pub window_maximized: bool,
}

/// Columns hidden until the user shows them (right click on a column's
/// title): the list stays readable in a narrow window.
pub fn default_hidden_columns() -> Vec<String> {
    ["gpu-memory", "graphics-card", "disk-read", "disk-write"]
        .into_iter()
        .map(String::from)
        .collect()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::default(),
            speed: UpdateSpeed::default(),
            smooth_graphs: true,
            units: Units::default(),
            start_page: StartPage::default(),
            last_page: String::new(),
            group_processes: false,
            history_minutes: 1,
            hidden_columns: default_hidden_columns(),
            sort_column: "cpu".to_owned(),
            sort_descending: true,
            admin_note_closed: false,
            alerts: AlertSettings::default(),
            ignored_busy: Vec::new(),
            window_size: None,
            window_maximized: false,
        }
    }
}

/// What reading the settings file found.
#[derive(Debug, PartialEq, Eq)]
enum FileState {
    Read,
    /// Not there: the first start.
    Missing,
    /// There, but not readable as settings; why.
    Invalid(String),
}

/// Read the settings file, with the keys and comments of its own.
fn read_key_file(path: &Path) -> (glib::KeyFile, FileState) {
    let file = glib::KeyFile::new();
    // Checked first: GLib reports a missing file and an unreadable one with
    // errors of the same kind.
    if matches!(path.try_exists(), Ok(false)) {
        return (file, FileState::Missing);
    }
    match file.load_from_file(path, glib::KeyFileFlags::KEEP_COMMENTS) {
        Ok(()) => (file, FileState::Read),
        // Half of it may have been taken in: start from an empty one.
        Err(error) => (
            glib::KeyFile::new(),
            FileState::Invalid(error.message().to_owned()),
        ),
    }
}

/// `value` for the file, without the digits an `f32` only seems to have
/// (0.9, not 0.89999997615814209).
fn short(value: f32) -> f64 {
    (f64::from(value) * 1000.0).round() / 1000.0
}

/// Where an unreadable settings file is kept.
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".bak");
    path.with_file_name(name)
}

/// What TuxVitals was called up to version 0.7.
const OLD_NAME: &str = "corewatch";

/// The first start under the new name: go on with the settings of the old
/// one. They are copied, so that a version 0.7 still installed keeps its own.
fn take_over(old: &Path, new: &Path) {
    if new.exists() || !old.is_file() {
        return;
    }
    let copied = new
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::copy(old, new));
    match copied {
        Ok(_) => tracing::info!(from = %old.display(), "settings taken over from the old name"),
        Err(error) => tracing::warn!(%error, "cannot take over the old settings"),
    }
}

impl AppSettings {
    /// The settings file. Tests never touch the user's own.
    fn file_path() -> PathBuf {
        let base = if cfg!(test) {
            std::env::temp_dir().join(format!("tuxvitals-test-{}", std::process::id()))
        } else {
            glib::user_config_dir()
        };
        base.join("tuxvitals").join("settings.ini")
    }

    /// The settings in use; the file is read the first time only.
    pub fn load() -> Self {
        if let Some(settings) = CURRENT.with_borrow(Clone::clone) {
            return settings;
        }
        let path = Self::file_path();
        if !cfg!(test) {
            let old = glib::user_config_dir().join(OLD_NAME).join("settings.ini");
            take_over(&old, &path);
        }
        let settings = Self::read_from(&path);
        CURRENT.set(Some(settings.clone()));
        settings
    }

    /// Change the settings: load, `f`, save.
    pub fn change(f: impl FnOnce(&mut Self)) -> Self {
        let mut settings = Self::load();
        f(&mut settings);
        settings.save();
        settings
    }

    /// Put these settings to use, and write them to the file soon.
    pub fn save(&self) {
        CURRENT.set(Some(self.clone()));
        if let Some(source) = DUE.take() {
            source.remove();
        }
        DUE.set(Some(glib::timeout_add_local_once(WRITE_AFTER, || {
            DUE.set(None);
            write_current();
        })));
    }

    /// Read `path`. Without a file, the defaults; a file that cannot be read
    /// is kept aside, so that the next save does not overwrite it.
    fn read_from(path: &Path) -> Self {
        let (key_file, state) = read_key_file(path);
        match state {
            FileState::Read => Self::from_key_file(&key_file),
            FileState::Missing => Self::default(),
            FileState::Invalid(why) => {
                let backup = backup_path(path);
                let kept = std::fs::rename(path, &backup);
                tracing::warn!(
                    why,
                    backup = %backup.display(),
                    kept = kept.is_ok(),
                    "the settings file cannot be read: using the defaults"
                );
                tell(&match kept {
                    Ok(()) => format!(
                        "The settings could not be read and are back to their defaults. The old file is kept as {}",
                        backup.display()
                    ),
                    Err(_) => String::from(
                        "The settings could not be read and are back to their defaults",
                    ),
                });
                Self::default()
            }
        }
    }

    fn from_key_file(key_file: &glib::KeyFile) -> Self {
        let text = |key: &str| key_file.string("General", key).ok().map(String::from);
        let units = Units {
            temperature: match text("temperature").as_deref() {
                Some("fahrenheit") => TemperatureUnit::Fahrenheit,
                _ => TemperatureUnit::Celsius,
            },
            sizes: match text("sizes").as_deref() {
                Some("decimal") => SizeUnits::Decimal,
                _ => SizeUnits::Binary,
            },
            network: match text("network_speed").as_deref() {
                Some("bits") => NetworkUnits::Bits,
                _ => NetworkUnits::Bytes,
            },
        };
        Self {
            theme: text("theme")
                .map(|s| ThemeMode::from_str(&s))
                .unwrap_or_default(),
            speed: key_file
                .int64("General", "update_interval_ms")
                .ok()
                .and_then(|ms| u64::try_from(ms).ok())
                .map(UpdateSpeed::from_millis)
                .unwrap_or_default(),
            smooth_graphs: key_file.boolean("General", "smooth_graphs").unwrap_or(true),
            units,
            start_page: text("start_page")
                .map(|s| StartPage::from_str(&s))
                .unwrap_or_default(),
            last_page: text("last_page").unwrap_or_default(),
            group_processes: key_file
                .boolean("General", "group_processes")
                .unwrap_or(false),
            history_minutes: key_file
                .integer("General", "history_minutes")
                .ok()
                .and_then(|m| u32::try_from(m).ok())
                .filter(|m| HISTORY_MINUTES.contains(m))
                .unwrap_or(1),
            hidden_columns: key_file
                .string("Processes", "hidden_columns")
                .ok()
                .map(|l| {
                    l.split(',')
                        .filter(|c| !c.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_else(default_hidden_columns),
            sort_column: key_file
                .string("Processes", "sort_column")
                .map_or_else(|_| "cpu".to_owned(), String::from),
            sort_descending: key_file
                .boolean("Processes", "sort_descending")
                .unwrap_or(true),
            admin_note_closed: key_file
                .boolean("Processes", "admin_note_closed")
                .unwrap_or(false),
            ignored_busy: key_file
                .string("Alerts", "ignored_busy")
                .map(|l| {
                    // One per line: a name may hold any other separator.
                    l.lines()
                        .filter(|a| !a.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            window_size: key_file
                .integer("Window", "width")
                .ok()
                .zip(key_file.integer("Window", "height").ok())
                // A size that fits no screen is a broken file.
                .filter(|(w, h)| (200..=16_384).contains(w) && (200..=16_384).contains(h)),
            window_maximized: key_file.boolean("Window", "maximized").unwrap_or(false),
            alerts: {
                let default = AlertSettings::default();
                let flag = |key: &str, d: bool| key_file.boolean("Alerts", key).unwrap_or(d);
                let number = |key: &str, d: f32, range: std::ops::RangeInclusive<f32>| {
                    key_file
                        .double("Alerts", key)
                        .ok()
                        .map(|v| v as f32)
                        .filter(|v| range.contains(v))
                        .unwrap_or(d)
                };
                AlertSettings {
                    enabled: flag("enabled", default.enabled),
                    temperature_c: number(
                        "temperature_c",
                        default.temperature_c,
                        TEMPERATURE_LIMITS,
                    ),
                    memory_share: number("memory_share", default.memory_share, 0.5..=1.0),
                    disk_share: number("disk_share", default.disk_share, 0.5..=1.0),
                    busy_process: flag("busy_process", default.busy_process),
                    gpu_limit: flag("gpu_limit", default.gpu_limit),
                    gpu_memory: flag("gpu_memory", default.gpu_memory),
                    gpu_slowdown: flag("gpu_slowdown", default.gpu_slowdown),
                    background: flag("background", default.background),
                }
            },
        }
    }

    /// Write these settings into the file at `path`, over the keys that are
    /// there: the ones this version does not know, and comments, stay.
    fn write_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // A file that turned unreadable meanwhile is replaced.
        let (key_file, _) = read_key_file(path);
        key_file.set_string("General", "theme", self.theme.as_str());
        key_file.set_int64(
            "General",
            "update_interval_ms",
            self.speed.as_millis() as i64,
        );
        key_file.set_boolean("General", "smooth_graphs", self.smooth_graphs);
        let units = self.units;
        key_file.set_string(
            "General",
            "temperature",
            match units.temperature {
                TemperatureUnit::Celsius => "celsius",
                TemperatureUnit::Fahrenheit => "fahrenheit",
            },
        );
        key_file.set_string(
            "General",
            "sizes",
            match units.sizes {
                SizeUnits::Binary => "binary",
                SizeUnits::Decimal => "decimal",
            },
        );
        key_file.set_string(
            "General",
            "network_speed",
            match units.network {
                NetworkUnits::Bytes => "bytes",
                NetworkUnits::Bits => "bits",
            },
        );
        key_file.set_string("General", "start_page", self.start_page.as_str());
        key_file.set_string("General", "last_page", &self.last_page);
        key_file.set_boolean("General", "group_processes", self.group_processes);
        key_file.set_integer(
            "General",
            "history_minutes",
            i32::try_from(self.history_minutes).unwrap_or(1),
        );
        key_file.set_string(
            "Processes",
            "hidden_columns",
            &self.hidden_columns.join(","),
        );
        key_file.set_string("Processes", "sort_column", &self.sort_column);
        key_file.set_boolean("Processes", "sort_descending", self.sort_descending);
        key_file.set_boolean("Processes", "admin_note_closed", self.admin_note_closed);
        if let Some((width, height)) = self.window_size {
            key_file.set_integer("Window", "width", width);
            key_file.set_integer("Window", "height", height);
        }
        key_file.set_boolean("Window", "maximized", self.window_maximized);
        let a = &self.alerts;
        key_file.set_boolean("Alerts", "enabled", a.enabled);
        key_file.set_double("Alerts", "temperature_c", short(a.temperature_c));
        key_file.set_double("Alerts", "memory_share", short(a.memory_share));
        key_file.set_double("Alerts", "disk_share", short(a.disk_share));
        key_file.set_boolean("Alerts", "busy_process", a.busy_process);
        key_file.set_boolean("Alerts", "gpu_limit", a.gpu_limit);
        key_file.set_boolean("Alerts", "gpu_memory", a.gpu_memory);
        key_file.set_boolean("Alerts", "gpu_slowdown", a.gpu_slowdown);
        key_file.set_boolean("Alerts", "background", a.background);
        key_file.set_string("Alerts", "ignored_busy", &self.ignored_busy.join("\n"));
        // GLib writes a new file and moves it into place.
        key_file
            .save_to_file(path)
            .map_err(|e| e.message().to_owned())
    }

    pub fn apply_theme(&self) {
        let style = adw::StyleManager::default();
        match self.theme {
            ThemeMode::System => style.set_color_scheme(adw::ColorScheme::Default),
            ThemeMode::Light => style.set_color_scheme(adw::ColorScheme::ForceLight),
            ThemeMode::Dark => style.set_color_scheme(adw::ColorScheme::ForceDark),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_page_roundtrip() {
        assert_eq!(StartPage::from_str("last"), StartPage::Last);
        assert_eq!(StartPage::from_str("cpu"), StartPage::Page("cpu".into()));
        assert_eq!(StartPage::from_str(""), StartPage::default());
        assert_eq!(StartPage::Last.as_str(), "last");
    }

    #[test]
    fn theme_mode_roundtrip() {
        assert_eq!(ThemeMode::from_index(0), ThemeMode::System);
        assert_eq!(ThemeMode::from_index(1), ThemeMode::Light);
        assert_eq!(ThemeMode::from_index(2), ThemeMode::Dark);

        assert_eq!(ThemeMode::from_str("light"), ThemeMode::Light);
        assert_eq!(ThemeMode::from_str("dark"), ThemeMode::Dark);
        assert_eq!(ThemeMode::from_str("other"), ThemeMode::System);
    }

    #[test]
    fn update_speed_roundtrip() {
        assert_eq!(UpdateSpeed::from_index(0), UpdateSpeed::HalfSecond);
        assert_eq!(UpdateSpeed::from_index(1), UpdateSpeed::Normal);
        assert_eq!(UpdateSpeed::from_index(2), UpdateSpeed::Slow);

        assert_eq!(
            UpdateSpeed::HalfSecond.as_duration(),
            Duration::from_millis(500)
        );
        assert_eq!(
            UpdateSpeed::Normal.as_duration(),
            Duration::from_millis(1000)
        );
        assert_eq!(UpdateSpeed::Slow.as_duration(), Duration::from_millis(2000));
    }

    /// A fresh folder of its own under the system's temporary one.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tuxvitals-settings-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("settings.ini")
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn every_setting_comes_back_as_it_was_saved() {
        let dir = Dir::new("roundtrip");
        let saved = AppSettings {
            theme: ThemeMode::Dark,
            speed: UpdateSpeed::Slow,
            smooth_graphs: false,
            units: Units {
                temperature: TemperatureUnit::Fahrenheit,
                sizes: SizeUnits::Decimal,
                network: NetworkUnits::Bits,
            },
            start_page: StartPage::Last,
            last_page: "disk".into(),
            group_processes: true,
            history_minutes: 15,
            hidden_columns: vec!["user".into(), "id".into()],
            sort_column: "memory".into(),
            sort_descending: false,
            admin_note_closed: true,
            alerts: AlertSettings {
                enabled: false,
                temperature_c: 80.0,
                memory_share: 0.75,
                disk_share: 0.5,
                busy_process: false,
                gpu_limit: false,
                gpu_memory: false,
                gpu_slowdown: false,
                background: true,
            },
            ignored_busy: vec!["org.blender.Blender".into(), "a;b".into()],
            window_size: Some((800, 600)),
            window_maximized: true,
        };
        saved.write_to(&dir.file()).unwrap();
        assert_eq!(AppSettings::read_from(&dir.file()), saved);
    }

    #[test]
    fn a_missing_file_is_no_problem_and_a_broken_one_is_kept() {
        let dir = Dir::new("broken");
        assert_eq!(read_key_file(&dir.file()).1, FileState::Missing);
        assert_eq!(AppSettings::read_from(&dir.file()), AppSettings::default());
        assert!(!backup_path(&dir.file()).exists());

        std::fs::write(dir.file(), "[General\ntheme=dark\n").unwrap();
        assert_eq!(AppSettings::read_from(&dir.file()), AppSettings::default());
        assert!(!dir.file().exists());
        assert_eq!(
            std::fs::read_to_string(backup_path(&dir.file())).unwrap(),
            "[General\ntheme=dark\n"
        );
    }

    #[test]
    fn keys_of_another_version_and_comments_stay() {
        let dir = Dir::new("unknown");
        std::fs::write(
            dir.file(),
            "# mine\n[General]\ntheme=dark\nfrom_the_future=7\n\n[Tomorrow]\nx=1\n",
        )
        .unwrap();
        let mut settings = AppSettings::read_from(&dir.file());
        assert_eq!(settings.theme, ThemeMode::Dark);
        settings.theme = ThemeMode::Light;
        settings.write_to(&dir.file()).unwrap();
        let text = std::fs::read_to_string(dir.file()).unwrap();
        for kept in [
            "# mine",
            "from_the_future=7",
            "[Tomorrow]",
            "x=1",
            "theme=light",
        ] {
            assert!(text.contains(kept), "{kept} in {text}");
        }
    }

    #[test]
    fn values_out_of_range_fall_back_one_by_one() {
        let dir = Dir::new("range");
        std::fs::write(
            dir.file(),
            "[General]\nupdate_interval_ms=-5\nhistory_minutes=7\ntheme=dark\n\
             [Alerts]\ntemperature_c=4000\nmemory_share=0.8\n[Window]\nwidth=1\nheight=1\n",
        )
        .unwrap();
        let s = AppSettings::read_from(&dir.file());
        assert_eq!(s.speed, UpdateSpeed::default());
        assert_eq!(s.history_minutes, 1);
        assert_eq!(
            s.alerts.temperature_c,
            AlertSettings::default().temperature_c
        );
        assert_eq!(s.alerts.memory_share, 0.8);
        assert_eq!(s.window_size, None);
        assert_eq!(s.theme, ThemeMode::Dark);
    }

    #[test]
    fn the_settings_of_the_old_name_are_taken_over_once() {
        let dir = Dir::new("old-name");
        let old = dir.0.join(OLD_NAME).join("settings.ini");
        let new = dir.0.join("tuxvitals").join("settings.ini");
        take_over(&old, &new);
        assert!(!new.exists(), "nothing to take over");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, "[General]\ntheme=dark\n").unwrap();
        take_over(&old, &new);
        assert_eq!(AppSettings::read_from(&new).theme, ThemeMode::Dark);
        assert!(old.exists(), "the old program keeps its own");
        // Later changes are not undone.
        std::fs::write(&new, "[General]\ntheme=light\n").unwrap();
        take_over(&old, &new);
        assert_eq!(AppSettings::read_from(&new).theme, ThemeMode::Light);
    }

    #[test]
    fn a_write_that_fails_says_so() {
        let dir = Dir::new("denied");
        // A file where the folder should be.
        std::fs::write(dir.0.join("tuxvitals"), "").unwrap();
        let path = dir.0.join("tuxvitals").join("settings.ini");
        assert!(AppSettings::default().write_to(&path).is_err());
    }
}
