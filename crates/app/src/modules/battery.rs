//! Battery page: the charge history (from UPower, refreshed every minute
//! rather than drawn second by second) with each charge and time on
//! battery, then status, remaining time, power, health and hardware.

use super::{Module, ResourcePage};
use crate::battery_history::{self, Power, Sample, Session, SPANS};
use crate::format;
use crate::format::when;
use crate::widgets::rows::{plain_bar, set_bar};
use crate::widgets::{set_subtitle, text_row, BatteryChart, SensorGroup};
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::battery::{BatteryCollector, BatteryState};
use corewatch_core::sensors::Home;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use gtk::glib;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

fn collector(root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(BatteryCollector::new(root)?))
}

fn page() -> Box<dyn ResourcePage> {
    Box::new(BatteryPage::new())
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: None,
    sync: None,
};

struct BatteryPage {
    sensors: SensorGroup,
    root: gtk::Widget,
    history: Rc<History>,
    history_group: adw::PreferencesGroup,
    status: adw::ActionRow,
    level: adw::ActionRow,
    level_bar: gtk::LevelBar,
    time: adw::ActionRow,
    rate: adw::ActionRow,
    health: adw::ActionRow,
    power_supply: adw::ActionRow,
    hardware: adw::ActionRow,
}

impl BatteryPage {
    fn new() -> Self {
        let view = view::BatteryView::new();
        let ui = view.imp();
        let history = Rc::new(History {
            chart: ui.chart.get(),
            sessions: ui.sessions_group.get(),
            rows: RefCell::default(),
            shown: RefCell::default(),
            asked: Cell::new(0),
            name: RefCell::default(),
            span: Cell::new(1),
            generation: Cell::new(0),
            power: Cell::new(None),
            live: Cell::new(None),
        });
        history.chart.set_message("Reading the history…");
        for (i, button) in [ui.span_short.get(), ui.span_day.get(), ui.span_week.get()]
            .into_iter()
            .enumerate()
        {
            let history = Rc::downgrade(&history);
            button.connect_toggled(move |b| {
                if let (true, Some(h)) = (b.is_active(), history.upgrade()) {
                    h.span.set(i);
                    h.refresh();
                }
            });
        }
        plain_bar(&ui.level_bar);
        Self {
            history,
            history_group: ui.history_group.get(),
            status: ui.status_row.get(),
            level: ui.level_row.get(),
            level_bar: ui.level_bar.get(),
            time: ui.time_row.get(),
            rate: ui.rate_row.get(),
            health: ui.health_row.get(),
            power_supply: ui.power_supply_row.get(),
            hardware: ui.hardware_row.get(),
            sensors: SensorGroup::new(ui.sensors_group.get(), Home::Battery),
            root: view.upcast(),
        }
    }
}

/// The history shown: the chart and the list of sessions, asked from
/// UPower again every minute while the page is on screen, when the span
/// changes, and when the battery starts or stops charging.
struct History {
    chart: BatteryChart,
    sessions: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
    /// What the rows say, to build them again only when that changes.
    shown: RefCell<Vec<SessionText>>,
    /// When UPower was last asked (`glib::monotonic_time`).
    asked: Cell<i64>,
    /// The battery shown (the kernel's `BAT0`).
    name: RefCell<Option<String>>,
    /// Which of [`SPANS`].
    span: Cell<usize>,
    /// Counts requests, so only the newest answer is shown.
    generation: Cell<u64>,
    /// Where the power goes now, to ask again when it changes.
    power: Cell<Option<Power>>,
    /// The charge and power now, which UPower may not have recorded yet.
    live: Cell<Option<(f32, Power)>>,
}

/// One session in words.
#[derive(Clone, PartialEq)]
struct SessionText {
    power: Power,
    subtitle: String,
    change: String,
}

impl History {
    /// Ask again if the last answer is a minute old.
    fn refresh_if_old(self: &Rc<Self>) {
        let age = glib::monotonic_time() - self.asked.get();
        if age >= battery_history::REFRESH.as_micros() as i64 {
            self.refresh();
        }
    }

    fn refresh(self: &Rc<Self>) {
        let Some(name) = self.name.borrow().clone() else {
            return;
        };
        self.asked.set(glib::monotonic_time());
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let span = SPANS[self.span.get().min(SPANS.len() - 1)];
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let answer = battery_history::history(&name, span).await;
            let Some(this) = this.upgrade() else { return };
            if this.generation.get() == generation {
                this.show(answer, span.as_secs() as i64);
            }
        });
    }

    fn show(&self, answer: Result<Vec<Sample>, String>, span: i64) {
        let now = glib::real_time() / 1_000_000;
        let mut samples = match answer {
            Ok(samples) => samples,
            Err(e) => {
                tracing::debug!("no battery history from UPower: {e}");
                self.chart
                    .set_message("No history: it comes from UPower, which does not answer");
                self.sessions.set_visible(false);
                return;
            }
        };
        // Up to now: UPower writes a point only when the charge moves.
        if let Some((charge, power)) = self.live.get() {
            if samples.last().is_none_or(|s| now - s.time >= 30) {
                samples.push(Sample {
                    time: now,
                    charge,
                    power,
                });
            }
        }
        if samples.len() < 2 {
            self.chart
                .set_message("No history yet: UPower records the charge as it changes");
            self.sessions.set_visible(false);
            return;
        }
        let sessions = battery_history::sessions(&samples);
        self.chart.set_history(samples, span, now);
        self.list(&sessions, now);
    }

    /// The sessions, newest first.
    fn list(&self, sessions: &[Session], now: i64) {
        let texts: Vec<SessionText> = sessions
            .iter()
            .rev()
            .take(40)
            .map(|s| session_text(s, now))
            .collect();
        if *self.shown.borrow() != texts {
            for row in self.rows.borrow_mut().drain(..) {
                self.sessions.remove(&row);
            }
            for text in &texts {
                let row = session_row(text);
                self.sessions.add(&row);
                self.rows.borrow_mut().push(row);
            }
        }
        self.sessions.set_visible(!texts.is_empty());
        *self.shown.borrow_mut() = texts;
    }
}

fn session_text(s: &Session, now: i64) -> SessionText {
    let ongoing = now - s.end < 120;
    let times = if ongoing {
        format!("Since {}", when(s.start))
    } else {
        // e.g. "Today 09:10 – 11:45"
        format!("{} – {}", when(s.start), end_time(s.start, s.end))
    };
    let lasted = u64::try_from(s.seconds()).unwrap_or(0).max(60);
    let mut subtitle = vec![times, format::duration(lasted)];
    // A rate only where it goes the way the session does (a reading that
    // jumps, as after the battery was swapped, says nothing).
    subtitle.extend(s.per_hour().and_then(|r| match s.power {
        // e.g. "12% an hour used"
        Power::OnBattery if r <= -0.005 => Some(format!("{} an hour used", format::percent(-r))),
        Power::Charging if r >= 0.005 => Some(format!("{} an hour gained", format::percent(r))),
        _ => None,
    }));
    SessionText {
        power: s.power,
        subtitle: subtitle.join(" · "),
        change: if (s.to - s.from).abs() < 0.005 {
            format::percent(s.to)
        } else {
            format!("{} → {}", format::percent(s.from), format::percent(s.to))
        },
    }
}

fn session_row(text: &SessionText) -> adw::ActionRow {
    let row = text_row(text.power.label());
    row.set_subtitle(&text.subtitle);
    // The dot repeats in color what the title says.
    let key = gtk::Label::builder()
        .label("●")
        .accessible_role(gtk::AccessibleRole::Presentation)
        .css_classes([match text.power {
            Power::Charging => "cw-key-charging",
            Power::OnBattery => "cw-key-battery",
            Power::PluggedIn => "cw-key-plugged",
        }])
        .build();
    row.add_prefix(&key);
    row.add_suffix(
        &gtk::Label::builder()
            .label(&text.change)
            .css_classes(["numeric", "dim-label"])
            .build(),
    );
    row
}

/// The end of a session: just the time when it ended the day it began.
fn end_time(start: i64, end: i64) -> String {
    let day = |t: i64| glib::DateTime::from_unix_local(t).ok().map(|d| d.ymd());
    if day(start) == day(end) {
        glib::DateTime::from_unix_local(end)
            .ok()
            .map(|d| format::clock(&d))
            .unwrap_or_default()
    } else {
        when(end)
    }
}

fn power_of(state: BatteryState) -> Option<Power> {
    match state {
        BatteryState::Charging => Some(Power::Charging),
        BatteryState::Discharging => Some(Power::OnBattery),
        BatteryState::Full | BatteryState::NotCharging => Some(Power::PluggedIn),
        BatteryState::Unknown => None,
    }
}

impl ResourcePage for BatteryPage {
    fn id(&self) -> &'static str {
        "battery"
    }

    fn title(&self) -> String {
        String::from("Battery")
    }

    fn icon_name(&self) -> &'static str {
        "battery-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn update(&self, snapshot: &Snapshot) {
        self.sensors.update(snapshot.sensors.as_ref());
        let Some(battery_sample) = &snapshot.battery else {
            return;
        };
        // Two batteries (a ThinkPad's second one) are shown as one, the
        // way the laptop uses them; the hardware row lists each.
        let Some(battery) = battery_sample.combined() else {
            return;
        };
        let battery = &battery;

        // UPower keeps a history per battery: the first one's is shown, so
        // its own charge ends the line, not that of both together. Asked
        // again when it starts or stops charging.
        if let Some(first) = battery_sample.batteries.first() {
            self.history_group.set_description(
                (battery_sample.batteries.len() > 1)
                    .then(|| {
                        glib::markup_escape_text(&format!(
                            "Of the first battery, {} ({})",
                            first.name, first.model
                        ))
                    })
                    .as_deref(),
            );
            let power = power_of(first.state);
            self.history.live.set(power.map(|p| (first.capacity, p)));
            let new_battery = self.history.name.borrow().as_ref() != Some(&first.name);
            if new_battery {
                *self.history.name.borrow_mut() = Some(first.name.clone());
            }
            if new_battery || (power.is_some() && power != self.history.power.get()) {
                self.history.power.set(power);
                self.history.refresh();
            } else {
                self.history.refresh_if_old();
            }
        }
        set_bar(&self.level_bar, battery.capacity, false, "Battery charge");

        set_subtitle(&self.status, &state_label(battery.state));

        set_subtitle(&self.level, &format::percent(battery.capacity));

        // Time remaining
        match battery.time_remaining_secs {
            Some(secs) => {
                let time_desc = format::duration(secs.max(60));
                let full_desc = match battery.state {
                    BatteryState::Charging => {
                        format::fmt("{time} until full", &[("time", &time_desc)])
                    }
                    _ => format::fmt("{time} remaining", &[("time", &time_desc)]),
                };
                set_subtitle(&self.time, &full_desc);
                self.time.set_visible(true);
            }
            None => {
                self.time.set_visible(false);
            }
        }

        // Power rate
        match battery.power_w {
            Some(w) => {
                // a power draw, e.g. "7.4 W"
                let text = format::fmt("{watts} W", &[("watts", &format!("{w:.1}"))]);
                set_subtitle(&self.rate, &text);
                self.rate.set_visible(true);
            }
            None => {
                self.rate.set_visible(false);
            }
        }

        // Health & Capacity
        match (
            battery.health,
            battery.energy_full_wh,
            battery.energy_design_wh,
        ) {
            (Some(health_pct), Some(full), Some(design)) => {
                let text = format::fmt(
                    // e.g. "92% · 46.1 Wh of 50.0 Wh design"
                    "{health} · {full} Wh of {design} Wh design",
                    &[
                        ("health", &format::percent(health_pct)),
                        ("full", &format!("{full:.1}")),
                        ("design", &format!("{design:.1}")),
                    ],
                );
                set_subtitle(&self.health, &text);
            }
            (Some(health_pct), _, _) => {
                set_subtitle(&self.health, &format::percent(health_pct));
            }
            // The driver does not report the design capacity: no guess,
            // but say so.
            _ => self
                .health
                .set_subtitle("Not reported by the battery's driver"),
        }

        // AC adapter
        match battery_sample.ac_online {
            Some(online) => {
                set_subtitle(
                    &self.power_supply,
                    &if online {
                        String::from("Connected")
                    } else {
                        String::from("Disconnected (Running on battery)")
                    },
                );
                self.power_supply.set_visible(true);
            }
            None => self.power_supply.set_visible(false),
        }

        // Hardware facts: the model, chemistry and cycles of each battery.
        let hw_text = battery_sample
            .batteries
            .iter()
            .map(|b| {
                let mut parts = vec![b.model.clone()];
                parts.extend(b.technology.clone());
                parts.extend(
                    b.cycle_count
                        .map(|c| format::fmt("{c} cycles", &[("c", &c)])),
                );
                if battery_sample.batteries.len() > 1 {
                    parts.push(format::percent(b.capacity));
                }
                parts.join(" · ")
            })
            .collect::<Vec<_>>()
            .join("\n");
        set_subtitle(&self.hardware, &hw_text);
    }

    fn has_data(&self, snapshot: &Snapshot) -> bool {
        snapshot.battery.is_some()
    }

    fn summary(&self, snapshot: &Snapshot) -> Option<String> {
        let b = snapshot.battery.as_ref()?;
        let dev = b.combined()?;
        let pct = format::percent(dev.capacity);
        match dev.state {
            BatteryState::Charging => Some(format::fmt("{pct} (Charging)", &[("pct", &pct)])),
            _ => Some(pct),
        }
    }
}

pub fn state_label(state: BatteryState) -> String {
    match state {
        BatteryState::Charging => String::from("Charging"),
        BatteryState::Discharging => String::from("Discharging"),
        BatteryState::NotCharging => String::from("Not charging"),
        BatteryState::Full => String::from("Fully charged"),
        BatteryState::Unknown => String::from("Unknown"),
    }
}

// The `CwBatteryPage` template from `data/ui/stable/battery-page.blp`.
page_template!(BatteryView, "CwBatteryPage", "/io/github/amirmwhdi/Corewatch/ui/battery-page.ui", {
    history_group: adw::PreferencesGroup,
    sensors_group: adw::PreferencesGroup,
    chart: crate::widgets::BatteryChart,
    span_short: gtk::ToggleButton,
    span_day: gtk::ToggleButton,
    span_week: gtk::ToggleButton,
    sessions_group: adw::PreferencesGroup,
    status_row: adw::ActionRow,
    level_row: adw::ActionRow,
    level_bar: gtk::LevelBar,
    time_row: adw::ActionRow,
    rate_row: adw::ActionRow,
    health_row: adw::ActionRow,
    power_supply_row: adw::ActionRow,
    hardware_row: adw::ActionRow,
});
