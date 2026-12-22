//! Text for the UI: named templates, plurals, and numbers with units.
//!
//! Corewatch is in English only. Log messages and `--help` are English too.

use gtk::glib;
use std::cell::Cell;
use std::fmt::Display;

/// Fill named placeholders in a template:
/// `fmt("{used} of {total}", &[("used", &a), ("total", &b)])`.
///
/// Unknown or unclosed placeholders are left as they are, and a value is
/// never scanned for placeholders itself.
pub fn fmt(template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let value = after.find('}').and_then(|end| {
            args.iter()
                .find(|(name, _)| *name == &after[..end])
                .map(|(_, v)| (end, v))
        });
        match value {
            Some((end, value)) => {
                out.push_str(&value.to_string());
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// `one` for a count of 1, `many` otherwise.
pub fn plural<'a>(n: impl TryInto<u64>, one: &'a str, many: &'a str) -> &'a str {
    if n.try_into().ok() == Some(1) {
        one
    } else {
        many
    }
}

/// How long tasks waited for a resource, for a "Pressure" row:
/// "Some tasks waited 12% of the time, all tasks 2% (last 10 s)".
pub fn pressure(p: &corewatch_core::pressure::Pressure, with_full: bool) -> String {
    match p.full.filter(|_| with_full) {
        Some(full) => fmt(
            "Some tasks waited {some} of the time, all tasks {full} (last 10 s)",
            &[("some", &percent(p.some)), ("full", &percent(full))],
        ),
        None => fmt(
            "Some tasks waited {some} of the time (last 10 s)",
            &[("some", &percent(p.some))],
        ),
    }
}

/// Show a "Pressure" row with `p`, or hide it when there is none.
pub fn set_pressure_row(
    row: &adw::ActionRow,
    p: Option<&corewatch_core::pressure::Pressure>,
    with_full: bool,
) {
    use adw::prelude::*;
    row.set_visible(p.is_some());
    if let Some(p) = p {
        row.set_subtitle(&pressure(p, with_full));
    }
}

/// A share 0.0..=1.0 as a whole percentage, e.g. "37%".
pub fn percent(fraction: f32) -> String {
    format!("{:.0}%", fraction * 100.0)
}

/// How numbers with units are shown; chosen in Preferences.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Units {
    pub temperature: TemperatureUnit,
    pub sizes: SizeUnits,
    pub network: NetworkUnits,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TemperatureUnit {
    #[default]
    Celsius,
    Fahrenheit,
}

/// Binary: 1 KiB = 1024 bytes. Decimal: 1 kB = 1000 bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SizeUnits {
    #[default]
    Binary,
    Decimal,
}

/// Network speeds in bytes (MB/s, like files) or bits (Mb/s, like
/// internet plans).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NetworkUnits {
    #[default]
    Bytes,
    Bits,
}

thread_local! {
    /// The UI thread's current units; every formatter below reads them, so a
    /// change shows on the next tick without rebuilding any page.
    static UNITS: Cell<(Units, u32)> = const { Cell::new((
        Units {
            temperature: TemperatureUnit::Celsius,
            sizes: SizeUnits::Binary,
            network: NetworkUnits::Bytes,
        },
        0,
    )) };
}

pub fn units() -> Units {
    UNITS.with(|u| u.get().0)
}

pub fn set_units(units: Units) {
    UNITS.with(|u| {
        let (old, generation) = u.get();
        if old != units {
            u.set((units, generation.wrapping_add(1)));
        }
    });
}

/// Changes every time the units change. Pages that format a label only once
/// (a disk's capacity) compare it to know when to format again.
pub fn units_generation() -> u32 {
    UNITS.with(|u| u.get().1)
}

/// `value` with the largest unit that keeps it at 1 or more, one decimal:
/// "4.1 GiB". `units` are the names from the second step up; below it the
/// value is given in `small` units.
fn scaled(value: u64, base: u64, units: [&str; 6], small: &str) -> String {
    if value < base {
        return format!("{value}\u{a0}{small}");
    }
    let mut scaled = value as f64;
    let mut unit = "";
    for name in units {
        // 1023.96 KiB would print as "1024.0 KiB": the next unit instead.
        if (scaled * 10.0).round() / 10.0 < base as f64 {
            break;
        }
        scaled /= base as f64;
        unit = name;
    }
    format!("{scaled:.1}\u{a0}{unit}")
}

const IEC: [&str; 6] = ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
const SI: [&str; 6] = ["kB", "MB", "GB", "TB", "PB", "EB"];
const SI_BITS: [&str; 6] = ["kb", "Mb", "Gb", "Tb", "Pb", "Eb"];

/// Written here rather than by GLib, which would use the decimal mark of the
/// system's language next to numbers that do not.
fn sized(bytes: u64, small: &str) -> String {
    match units().sizes {
        SizeUnits::Binary => scaled(bytes, 1024, IEC, small),
        SizeUnits::Decimal => scaled(bytes, 1000, SI, small),
    }
}

/// A size, e.g. "4.1 GiB" or "4.4 GB".
pub fn size(bytes: u64) -> String {
    sized(bytes, plural(bytes, "byte", "bytes"))
}

/// A transfer speed of a disk or file, e.g. "12.3 MiB/s".
pub fn speed(bytes_per_sec: u64) -> String {
    format!("{}/s", sized(bytes_per_sec, "B"))
}

/// A network speed: like [`speed`], or in bits, e.g. "98.4 Mb/s".
pub fn net_speed(bytes_per_sec: u64) -> String {
    match units().network {
        NetworkUnits::Bytes => speed(bytes_per_sec),
        NetworkUnits::Bits => {
            let bits = bytes_per_sec.saturating_mul(8);
            format!("{}/s", scaled(bits, 1000, SI_BITS, "b"))
        }
    }
}

/// The smallest round number (1, 2 or 5 and up to two zeros, of a unit that
/// is a power of `base`) that is at least `value`.
fn round_up(value: f64, base: f64) -> f64 {
    let mut unit = 1.0;
    loop {
        for n in [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0] {
            if n * unit >= value {
                return n * unit;
            }
        }
        unit *= base;
    }
}

/// A round top for a graph of disk speeds that holds `peak` bytes per
/// second: 200 KiB/s, 5 MiB/s.
pub fn speed_scale(peak: f32) -> f32 {
    let base = match units().sizes {
        SizeUnits::Binary => 1024.0,
        SizeUnits::Decimal => 1000.0,
    };
    round_up(f64::from(peak.max(1.0)), base) as f32
}

/// A round top for a graph of network speeds, like [`speed_scale`], in
/// bytes per second.
pub fn net_scale(peak: f32) -> f32 {
    match units().network {
        NetworkUnits::Bytes => speed_scale(peak),
        NetworkUnits::Bits => (round_up(f64::from(peak.max(1.0)) * 8.0, 1000.0) / 8.0) as f32,
    }
}

/// A temperature given in degrees Celsius, in the chosen unit, e.g. "54 °C"
/// or "129 °F".
pub fn celsius(value: f32) -> String {
    match units().temperature {
        TemperatureUnit::Celsius => format!("{value:.0} °C"),
        TemperatureUnit::Fahrenheit => format!("{:.0} °F", value * 9.0 / 5.0 + 32.0),
    }
}

/// A difference between two temperatures, given in degrees Celsius: 5 is
/// "5 °C" or "9 °F".
pub fn celsius_delta(value: f32) -> String {
    match units().temperature {
        TemperatureUnit::Celsius => format!("{value:.0} °C"),
        TemperatureUnit::Fahrenheit => format!("{:.0} °F", value * 9.0 / 5.0),
    }
}

/// A length of time in its two largest units: "40 s", "12 min",
/// "2 h 10 min", "3 d 4 h".
pub fn duration(seconds: u64) -> String {
    let minutes = seconds / 60;
    let (d, h, m) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{seconds} s"),
        (0, 0, m) => format!("{m} min"),
        (0, h, 0) => format!("{h} h"),
        (0, h, m) => format!("{h} h {m} min"),
        (d, 0, _) => format!("{d} d"),
        (d, h, _) => format!("{d} d {h} h"),
    }
}

/// Whether the desktop shows times on a 12-hour clock (GNOME's "Time
/// Format"); 24 hours where it does not say.
fn twelve_hours() -> bool {
    use gtk::gio::prelude::*;
    thread_local! {
        static INTERFACE: Option<gtk::gio::Settings> = {
            const SCHEMA: &str = "org.gnome.desktop.interface";
            gtk::gio::SettingsSchemaSource::default()
                .and_then(|source| source.lookup(SCHEMA, true))
                .filter(|schema| schema.has_key("clock-format"))
                .map(|_| gtk::gio::Settings::new(SCHEMA))
        };
    }
    INTERFACE.with(|s| {
        s.as_ref()
            .is_some_and(|s| s.string("clock-format") == "12h")
    })
}

/// The time of day: "14:05", or "2:05 PM" where the desktop says so.
pub fn clock(t: &glib::DateTime) -> String {
    clock_as(t.hour(), t.minute(), twelve_hours())
}

fn clock_as(hour: i32, minute: i32, twelve: bool) -> String {
    if twelve {
        let half = if hour < 12 { "AM" } else { "PM" };
        format!("{}:{minute:02} {half}", (hour + 11) % 12 + 1)
    } else {
        format!("{hour:02}:{minute:02}")
    }
}

/// "Mon". Named here: the system's language would give its own names.
pub fn weekday(t: &glib::DateTime) -> &'static str {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let day = usize::try_from(t.day_of_week() - 1).unwrap_or(0);
    DAYS.get(day).copied().unwrap_or("")
}

/// "Mon 3 Nov".
pub fn date(t: &glib::DateTime) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = usize::try_from(t.month() - 1).unwrap_or(0);
    let month = MONTHS.get(month).copied().unwrap_or("");
    format!("{} {} {month}", weekday(t), t.day_of_month())
}

/// A moment, in seconds since 1970, as a person reads it: "Today 14:05",
/// "Yesterday 22:40", "Mon 3 Nov 09:12".
pub fn when(t: i64) -> String {
    let (Ok(then), Ok(now)) = (
        glib::DateTime::from_unix_local(t),
        glib::DateTime::now_local(),
    ) else {
        return String::new();
    };
    let time = clock(&then);
    if then.ymd() == now.ymd() {
        format!("Today {time}")
    } else if now.add_days(-1).is_ok_and(|y| then.ymd() == y.ymd()) {
        format!("Yesterday {time}")
    } else {
        format!("{} {time}", date(&then))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_named_placeholders_in_any_order() {
        let text = fmt(
            "{total} total, {used} used",
            &[("used", &1), ("total", &"2 GB")],
        );
        assert_eq!(text, "2 GB total, 1 used");
    }

    #[test]
    fn repeats_and_unknown_names_are_handled() {
        assert_eq!(fmt("{a}-{a}", &[("a", &7)]), "7-7");
        assert_eq!(fmt("{b} {a}", &[("a", &1)]), "{b} 1");
        assert_eq!(fmt("open { brace", &[]), "open { brace");
    }

    #[test]
    fn values_are_not_expanded_again() {
        assert_eq!(fmt("{a}", &[("a", &"{a}")]), "{a}");
    }

    #[test]
    fn english_plurals() {
        assert_eq!(plural(1, "process", "processes"), "process");
        assert_eq!(plural(0, "process", "processes"), "processes");
        assert_eq!(plural(2, "process", "processes"), "processes");
    }

    #[test]
    fn non_ascii_text_around_placeholders() {
        assert_eq!(fmt("— {n} —", &[("n", &3)]), "— 3 —");
    }

    #[test]
    fn sizes_and_speeds() {
        assert_eq!(size(0), "0\u{a0}bytes");
        assert_eq!(size(1), "1\u{a0}byte");
        assert_eq!(size(1536), "1.5\u{a0}KiB");
        assert_eq!(size(1024 * 1024 - 1), "1.0\u{a0}MiB");
        assert_eq!(size(u64::MAX), "16.0\u{a0}EiB");
        assert_eq!(speed(0), "0\u{a0}B/s");
        assert_eq!(scaled(98_400_000, 1000, SI_BITS, "b"), "98.4\u{a0}Mb");
    }

    #[test]
    fn graph_tops_are_round_and_hold_the_peak() {
        assert_eq!(speed_scale(0.0), 1.0);
        assert_eq!(speed_scale(16.0 * 1024.0), 20.0 * 1024.0);
        assert_eq!(speed_scale(1024.0 * 1024.0), 1024.0 * 1024.0);
        assert_eq!(speed_scale(700.0 * 1024.0), 1024.0 * 1024.0);
        for peak in [3.0, 999.0, 5e5, 7.7e9_f32] {
            assert!(speed_scale(peak) >= peak);
        }
    }

    #[test]
    fn a_temperature_difference_has_no_offset() {
        let before = units();
        set_units(Units {
            temperature: TemperatureUnit::Fahrenheit,
            ..before
        });
        assert_eq!(celsius(5.0), "41 °F");
        assert_eq!(celsius_delta(5.0), "9 °F");
        set_units(before);
        assert_eq!(celsius_delta(5.0), "5 °C");
    }

    #[test]
    fn durations_name_two_units() {
        let texts = [40, 60, 3600, 7800, 86_400, 273_600].map(duration);
        assert_eq!(
            texts,
            ["40 s", "1 min", "1 h", "2 h 10 min", "1 d", "3 d 4 h"]
        );
    }

    #[test]
    fn clocks_of_twelve_and_twenty_four_hours() {
        assert_eq!(clock_as(0, 5, true), "12:05 AM");
        assert_eq!(clock_as(12, 0, true), "12:00 PM");
        assert_eq!(clock_as(14, 5, true), "2:05 PM");
        assert_eq!(clock_as(9, 5, false), "09:05");
    }

    #[test]
    fn dates_are_english_in_every_locale() {
        let t = glib::DateTime::from_utc(2026, 11, 2, 9, 12, 0.0).unwrap();
        assert_eq!(date(&t), "Mon 2 Nov");
    }
}
