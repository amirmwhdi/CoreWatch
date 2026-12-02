//! Battery page: the charge history (from UPower, refreshed every minute
//! rather than drawn second by second) with each charge and time on
//! battery, then status, remaining time, power, health and hardware.

use super::{Module, ResourcePage};
use crate::battery_history::{self, Power, Sample, Session, SPANS};
use crate::format;
use crate::widgets::battery_chart::when;
use crate::widgets::{BatteryChart, SensorGroup};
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
};

struct BatteryPage {
    sensors: SensorGroup,
    root: gtk::Widget,
    history: Rc<History>,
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
        // Every minute while the page exists.
        let weak = Rc::downgrade(&history);
        glib::timeout_add_local(battery_history::REFRESH, move || match weak.upgrade() {
            Some(h) => {
                h.refresh();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        Self {
            history,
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
/// UPower again every minute, when the span changes, and when the battery
/// starts or stops charging.
struct History {
    chart: BatteryChart,
    sessions: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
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

impl History {
    fn refresh(self: &Rc<Self>) {
        let Some(name) = self.name.borrow().clone() else {
            return;
        };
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
        self.chart
            .update_property(&[gtk::accessible::Property::Label("Battery charge history")]);
        self.list(&sessions, now);
    }

    /// The sessions, newest first.
    fn list(&self, sessions: &[Session], now: i64) {
        for row in self.rows.borrow_mut().drain(..) {
            self.sessions.remove(&row);
        }
        let mut rows = Vec::new();
        for s in sessions.iter().rev().take(40) {
            let ongoing = now - s.end < 120;
            let times = if ongoing {
                format::fmt("Since {start}", &[("start", &when(s.start))])
            } else {
                format::fmt(
                    // e.g. "Today 09:10 – 11:45"
                    "{start} – {end}",
                    &[
                        ("start", &when(s.start)),
                        ("end", &end_time(s.start, s.end)),
                    ],
                )
            };
            let mut subtitle = vec![times, duration(s.seconds())];
            // A rate only where it goes the way the session does (a reading
            // that jumps, as after the battery was swapped, says nothing).
            let rate = s.per_hour().filter(|r| match s.power {
                Power::OnBattery => *r <= -0.005,
                Power::Charging => *r >= 0.005,
                Power::PluggedIn => false,
            });
            if let Some(rate) = rate {
                subtitle.push(match s.power {
                    // e.g. "12% an hour"
                    Power::OnBattery => {
                        format::fmt("{rate} an hour used", &[("rate", &format::percent(-rate))])
                    }
                    _ => format::fmt("{rate} an hour gained", &[("rate", &format::percent(rate))]),
                });
            }
            let row = adw::ActionRow::builder()
                .title(s.power.label())
                .subtitle(subtitle.join(" · "))
                .build();
            let key = gtk::Label::builder()
                .label("●")
                .css_classes([match s.power {
                    Power::Charging => "cw-key-charging",
                    Power::OnBattery => "cw-key-battery",
                    Power::PluggedIn => "cw-key-plugged",
                }])
                .build();
            row.add_prefix(&key);
            let change = if (s.to - s.from).abs() < 0.005 {
                format::percent(s.to)
            } else {
                format!("{} → {}", format::percent(s.from), format::percent(s.to))
            };
            row.add_suffix(
                &gtk::Label::builder()
                    .label(change)
                    .css_classes(["numeric", "dim-label"])
                    .build(),
            );
            self.sessions.add(&row);
            rows.push(row);
        }
        self.sessions.set_visible(!rows.is_empty());
        *self.rows.borrow_mut() = rows;
    }
}

/// The end of a session: just the time when it ended the day it began.
fn end_time(start: i64, end: i64) -> String {
    let day = |t: i64| glib::DateTime::from_unix_local(t).ok().map(|d| d.ymd());
    if day(start) == day(end) {
        glib::DateTime::from_unix_local(end)
            .ok()
            .and_then(|d| d.format("%H:%M").ok())
            .map(|s| s.to_string())
            .unwrap_or_default()
    } else {
        when(end)
    }
}

/// "45 min", "2 h 10 min", "3 d 4 h".
fn duration(seconds: i64) -> String {
    let minutes = seconds / 60;
    let (d, h, m) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    if d > 0 {
        format::fmt("{d} d {h} h", &[("d", &d), ("h", &h)])
    } else if h > 0 && m == 0 {
        format::fmt("{h} h", &[("h", &h)])
    } else if h > 0 {
        format::fmt("{h} h {m} min", &[("h", &h), ("m", &m)])
    } else {
        format::fmt("{m} min", &[("m", &m.max(1))])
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

        // The history is kept per battery: the first one's. Asked again
        // when the battery starts or stops charging.
        let power = power_of(battery.state);
        self.history.live.set(power.map(|p| (battery.capacity, p)));
        let name = &battery_sample.batteries[0].name;
        let new_battery = self.history.name.borrow().as_deref() != Some(name);
        if new_battery {
            *self.history.name.borrow_mut() = Some(name.clone());
        }
        if new_battery || (power.is_some() && power != self.history.power.get()) {
            self.history.power.set(power);
            self.history.refresh();
        }
        self.level_bar.set_value(f64::from(battery.capacity));

        self.status.set_subtitle(&state_label(battery.state));

        self.level.set_subtitle(&format::percent(battery.capacity));

        // Time remaining
        match battery.time_remaining_secs {
            Some(secs) => {
                let hours = secs / 3600;
                let minutes = (secs % 3600) / 60;
                let time_desc = if hours > 0 {
                    format::fmt("{h}h {m}m", &[("h", &hours), ("m", &minutes)])
                } else {
                    format::fmt("{m} minutes", &[("m", &minutes)])
                };
                let full_desc = match battery.state {
                    BatteryState::Charging => {
                        format::fmt("{time} until full", &[("time", &time_desc)])
                    }
                    _ => format::fmt("{time} remaining", &[("time", &time_desc)]),
                };
                self.time.set_subtitle(&full_desc);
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
                self.rate.set_subtitle(&text);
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
                self.health.set_subtitle(&text);
            }
            (Some(health_pct), _, _) => {
                self.health.set_subtitle(&format::percent(health_pct));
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
                self.power_supply.set_subtitle(&if online {
                    String::from("Connected")
                } else {
                    String::from("Disconnected (Running on battery)")
                });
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
        if self.hardware.subtitle().as_deref() != Some(hw_text.as_str()) {
            self.hardware.set_subtitle(&hw_text);
        }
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

/// The `CwBatteryPage` template from `data/ui/stable/battery-page.blp`.
mod view {
    use crate::widgets::BatteryChart;
    use adw::subclass::prelude::*;
    use gtk::prelude::StaticTypeExt;
    use gtk::{glib, CompositeTemplate, TemplateChild};

    mod imp {
        use super::*;

        #[derive(Default, CompositeTemplate)]
        #[template(resource = "/io/github/amirmwhdi/Corewatch/ui/battery-page.ui")]
        pub struct BatteryView {
            #[template_child]
            pub sensors_group: TemplateChild<adw::PreferencesGroup>,
            #[template_child]
            pub chart: TemplateChild<BatteryChart>,
            #[template_child]
            pub span_short: TemplateChild<gtk::ToggleButton>,
            #[template_child]
            pub span_day: TemplateChild<gtk::ToggleButton>,
            #[template_child]
            pub span_week: TemplateChild<gtk::ToggleButton>,
            #[template_child]
            pub sessions_group: TemplateChild<adw::PreferencesGroup>,
            #[template_child]
            pub status_row: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub level_row: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub level_bar: TemplateChild<gtk::LevelBar>,
            #[template_child]
            pub time_row: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub rate_row: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub health_row: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub power_supply_row: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub hardware_row: TemplateChild<adw::ActionRow>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for BatteryView {
            const NAME: &'static str = "CwBatteryPage";
            type Type = super::BatteryView;
            type ParentType = adw::Bin;

            fn class_init(klass: &mut Self::Class) {
                BatteryChart::ensure_type();
                klass.bind_template();
            }

            fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
                obj.init_template();
            }
        }

        impl ObjectImpl for BatteryView {}
        impl WidgetImpl for BatteryView {}
        impl BinImpl for BatteryView {}
    }

    glib::wrapper! {
        pub struct BatteryView(ObjectSubclass<imp::BatteryView>)
            @extends adw::Bin, gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl BatteryView {
        pub fn new() -> Self {
            glib::Object::builder().build()
        }
    }
}
