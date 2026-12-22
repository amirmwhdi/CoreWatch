//! The battery's history, from UPower: its charge over the last hours or
//! days, and whether it was charging, running the computer, or plugged in
//! and full at each point.
//!
//! UPower records each battery's charge and state as they change, and keeps
//! that record (up to a week) whether Corewatch runs or not; asking it gives
//! the whole history at once.

use gtk::{gio, glib};
use std::time::Duration;

/// The spans the history can show.
pub const SPANS: [Duration; 3] = [
    Duration::from_secs(6 * 3600),
    Duration::from_secs(24 * 3600),
    Duration::from_secs(7 * 24 * 3600),
];

/// How often the history is asked for again (and at once when the battery
/// starts or stops charging).
pub const REFRESH: Duration = Duration::from_secs(60);

/// Where the battery's power was going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    /// Charging.
    Charging,
    /// Running the computer: unplugged.
    OnBattery,
    /// Plugged in and not charging: full, or held below full to spare the
    /// battery.
    PluggedIn,
}

impl Power {
    /// UPower's device states: 1 charging, 2 discharging, 3 empty, 4 fully
    /// charged, 5 pending charge, 6 pending discharge; 0 unknown.
    pub fn from_upower(state: u32) -> Option<Self> {
        Some(match state {
            1 => Self::Charging,
            2 | 3 | 6 => Self::OnBattery,
            4 | 5 => Self::PluggedIn,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Charging => "Charging",
            Self::OnBattery => "On battery",
            Self::PluggedIn => "Plugged in, not charging",
        }
    }
}

/// The charge at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// Seconds since 1970.
    pub time: i64,
    /// 0.0..=1.0.
    pub charge: f32,
    pub power: Power,
}

/// A stretch of time with one kind of power: a charge, a time on battery.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Session {
    pub power: Power,
    pub start: i64,
    pub end: i64,
    /// The charge at its start and at its end.
    pub from: f32,
    pub to: f32,
}

impl Session {
    pub fn seconds(&self) -> i64 {
        self.end - self.start
    }

    /// How fast the charge changed, in share per hour (negative on battery),
    /// for sessions long enough to say.
    pub fn per_hour(&self) -> Option<f32> {
        let hours = self.seconds() as f32 / 3600.0;
        (self.seconds() >= 10 * 60).then(|| (self.to - self.from) / hours)
    }
}

/// UPower's D-Bus object for battery `name`. It replaces the characters a
/// path may not hold (`macsmc-battery`) the same way. Asking for a path that
/// is not valid would never be answered at all.
fn device_path(name: &str) -> Result<String, String> {
    let name = name
        .replace(['-', '@'], "_")
        .replace('.', "x")
        .replace(':', "o");
    let path = format!("/org/freedesktop/UPower/devices/battery_{name}");
    if glib::Variant::is_object_path(&path) {
        Ok(path)
    } else {
        Err(format!("UPower has no path for a battery named {name:?}"))
    }
}

/// The history of battery `name` (the kernel's `BAT0`) over `span`, oldest
/// first. An error says why there is none (UPower missing or refusing).
pub async fn history(name: &str, span: Duration) -> Result<Vec<Sample>, String> {
    let bus = gio::bus_get_future(gio::BusType::System)
        .await
        .map_err(|e| e.to_string())?;
    let path = device_path(name)?;
    // UPower thins the record to about this many points over the span.
    let points = 1500u32;
    let reply = bus
        .call_future(
            Some("org.freedesktop.UPower"),
            &path,
            "org.freedesktop.UPower.Device",
            "GetHistory",
            Some(&("charge", span.as_secs() as u32, points).into()),
            Some(glib::VariantTy::new("(a(udu))").expect("valid type")),
            gio::DBusCallFlags::NONE,
            5000,
        )
        .await
        .map_err(|e| e.to_string())?;
    let raw: Vec<(u32, f64, u32)> = reply.child_value(0).get().unwrap_or_default();
    Ok(samples(&raw))
}

/// UPower's `(time, percent, state)` points, in any order, as samples
/// oldest first. Points without a time or a known state are left out.
pub fn samples(raw: &[(u32, f64, u32)]) -> Vec<Sample> {
    let mut out: Vec<Sample> = raw
        .iter()
        .filter(|(t, v, _)| *t > 0 && (0.0..=100.0).contains(v))
        .filter_map(|(t, v, s)| {
            Some(Sample {
                time: i64::from(*t),
                charge: *v as f32 / 100.0,
                power: Power::from_upower(*s)?,
            })
        })
        .collect();
    out.sort_by_key(|s| s.time);
    out.dedup_by_key(|s| s.time);
    out
}

/// A silence longer than this while charging or on battery is time the
/// computer was off or asleep: the charge would have moved otherwise.
pub const GAP: i64 = 45 * 60;

/// Whether nothing was recorded between `a` and the next point `b` because
/// the computer was off or asleep: no line is drawn across, and it ends a
/// session. Plugged in and full, UPower records nothing for hours, as the
/// charge does not move: that is no gap.
pub fn is_gap(a: &Sample, b: &Sample) -> bool {
    a.power != Power::PluggedIn && b.time - a.time > GAP
}

/// The samples as sessions, oldest first: a new one each time the power
/// changes or the record has a gap. Sessions shorter than a minute (the
/// moment of plugging in) are left out.
pub fn sessions(samples: &[Sample]) -> Vec<Session> {
    let mut out: Vec<Session> = Vec::new();
    let mut current: Option<Session> = None;
    let mut last: Option<&Sample> = None;
    for s in samples {
        let gap = last.is_some_and(|l| is_gap(l, s));
        last = Some(s);
        match &mut current {
            Some(c) if c.power == s.power && !gap => {
                c.end = s.time;
                c.to = s.charge;
            }
            _ => {
                if let Some(mut c) = current.take() {
                    // A session lasts until the power changes; across a
                    // gap, it ended at its last point.
                    if !gap {
                        c.end = s.time;
                        c.to = s.charge;
                    }
                    out.push(c);
                }
                current = Some(Session {
                    power: s.power,
                    start: s.time,
                    end: s.time,
                    from: s.charge,
                    to: s.charge,
                });
            }
        }
    }
    out.extend(current);
    out.retain(|s| s.seconds() >= 60);
    // Two of a kind left side by side once a short one between them is
    // gone: one session.
    let mut merged: Vec<Session> = Vec::new();
    for s in out {
        match merged.last_mut() {
            Some(m)
                if m.power == s.power
                    && (s.start - m.end <= GAP || m.power == Power::PluggedIn) =>
            {
                m.end = s.end;
                m.to = s.to;
            }
            _ => merged.push(s),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_names_become_upowers_paths() {
        assert_eq!(
            device_path("BAT0").as_deref(),
            Ok("/org/freedesktop/UPower/devices/battery_BAT0")
        );
        assert_eq!(
            device_path("macsmc-battery").as_deref(),
            Ok("/org/freedesktop/UPower/devices/battery_macsmc_battery")
        );
        assert!(device_path("my battery").is_err());
    }

    #[test]
    fn upower_points_become_samples() {
        let raw = [
            // Unordered, as UPower may send them.
            (2000, 80.0, 2),
            (1000, 100.0, 4),
            (0, 50.0, 2),    // no time
            (1500, 90.0, 0), // unknown state
        ];
        let s = samples(&raw);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].power, Power::PluggedIn);
        assert_eq!(s[1].charge, 0.8);
    }

    fn at(time: i64, percent: f32, power: Power) -> Sample {
        Sample {
            time,
            charge: percent / 100.0,
            power,
        }
    }

    #[test]
    fn samples_become_sessions() {
        use Power::*;
        let h = 3600;
        let s = [
            at(0, 40.0, Charging),
            at(h / 2, 65.0, Charging),
            at(h, 90.0, Charging),
            at(h + 30, 90.0, OnBattery), // unplugged for half a minute
            at(h + 60, 90.0, Charging),
            at(h + h / 2, 95.0, Charging),
            at(2 * h, 100.0, PluggedIn),
            // Hours plugged in at 100%: UPower writes nothing.
            at(3 * h, 100.0, OnBattery),
            at(3 * h + 1800, 95.0, OnBattery),
            at(4 * h, 90.0, OnBattery),
            at(4 * h + 1800, 80.0, OnBattery),
            at(5 * h, 60.0, OnBattery),
            // Asleep for two hours, then on battery again.
            at(7 * h, 58.0, OnBattery),
            at(7 * h + 1800, 49.0, OnBattery),
            at(8 * h, 40.0, OnBattery),
        ];
        let sessions = sessions(&s);
        let kinds: Vec<Power> = sessions.iter().map(|s| s.power).collect();
        assert_eq!(kinds, [Charging, PluggedIn, OnBattery, OnBattery]);
        // The half-minute unplugged is dropped, and the charge on both
        // sides of it is one.
        assert_eq!((sessions[0].start, sessions[0].end), (0, 2 * h));
        assert_eq!(sessions[2].from, 1.0);
        assert!((sessions[2].per_hour().unwrap() + 0.2).abs() < 0.001);
        assert_eq!(sessions[3].start, 7 * h);
    }
}
