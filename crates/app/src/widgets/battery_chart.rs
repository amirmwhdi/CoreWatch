//! `BatteryChart`: the battery's charge over the last hours or days, each
//! stretch colored by where its power was going: green while charging, the
//! accent color on battery, gray plugged in and full. Gaps (the computer off
//! or asleep) are left empty. Pointing at it says the time, charge and state;
//! a screen reader is told the charge now and the lowest and highest shown.

use crate::battery_history::{is_gap, Power, Sample, GAP};
use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use std::cell::{Cell, RefCell};

/// Space for the axes' labels.
const LEFT: f32 = 44.0;
const BOTTOM: f32 = 22.0;
const TOP: f32 = 8.0;
const RIGHT: f32 = 8.0;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct BatteryChart {
        pub samples: RefCell<Vec<Sample>>,
        /// The span shown, in seconds, ending at `now`.
        pub span: Cell<i64>,
        pub now: Cell<i64>,
        /// Shown instead of the chart: why there is no history.
        pub message: RefCell<Option<String>>,
        pub style_handlers: RefCell<Vec<glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for BatteryChart {
        const NAME: &'static str = "TvBatteryChart";
        type Type = super::BatteryChart;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for BatteryChart {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_has_tooltip(true);
            obj.connect_query_tooltip(|chart, x, _y, _keyboard, tooltip| {
                let Some(text) = chart.imp().describe_at(x as f32) else {
                    return false;
                };
                tooltip.set_text(Some(&text));
                true
            });
            obj.update_property(&[gtk::accessible::Property::Label("Battery charge history")]);
            *self.style_handlers.borrow_mut() = super::super::graph::redraw_with_style(&*obj);
        }

        fn dispose(&self) {
            super::super::graph::forget_style(self.style_handlers.take());
        }
    }

    impl WidgetImpl for BatteryChart {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            if w <= LEFT + RIGHT || h <= TOP + BOTTOM {
                return;
            }
            let fg = widget.color();
            let faint = |a: f32| gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), a);
            let plot = graphene::Rect::new(LEFT, TOP, w - LEFT - RIGHT, h - TOP - BOTTOM);

            // Charge lines at every quarter, labeled at 0, 50 and 100 %.
            for (share, label) in [
                (0.0, "0%"),
                (0.25, ""),
                (0.5, "50%"),
                (0.75, ""),
                (1.0, "100%"),
            ] {
                let y = (plot.y() + plot.height() * (1.0 - share)).round();
                snapshot.append_color(
                    &faint(0.10),
                    &graphene::Rect::new(plot.x(), y, plot.width(), 1.0),
                );
                if !label.is_empty() {
                    self.text(
                        snapshot,
                        label,
                        &faint(0.6),
                        Anchor::Right(plot.x() - 6.0),
                        y,
                    );
                }
            }

            if let Some(message) = self.message.borrow().as_deref() {
                let layout = widget.create_pango_layout(Some(message));
                layout.set_width(plot.width() as i32 * pango::SCALE);
                layout.set_alignment(pango::Alignment::Center);
                layout.set_wrap(pango::WrapMode::WordChar);
                let th = layout.pixel_size().1;
                snapshot.save();
                snapshot.translate(&graphene::Point::new(
                    plot.x(),
                    plot.y() + (plot.height() - th as f32) / 2.0,
                ));
                snapshot.append_layout(&layout, &faint(0.6));
                snapshot.restore();
                return;
            }

            let span = self.span.get().max(1);
            let now = self.now.get();
            let start = now - span;
            let x = |t: i64| {
                plot.x() + plot.width() * ((t - start) as f32 / span as f32).clamp(0.0, 1.0)
            };
            let y = |c: f32| plot.y() + plot.height() * (1.0 - c.clamp(0.0, 1.0));

            // Time labels along the bottom.
            for (t, label) in ticks(start, now) {
                let tx = x(t).round();
                snapshot.append_color(
                    &faint(0.06),
                    &graphene::Rect::new(tx, plot.y(), 1.0, plot.height()),
                );
                self.text(
                    snapshot,
                    &label,
                    &faint(0.6),
                    Anchor::Center(tx),
                    plot.y() + plot.height() + 11.0,
                );
            }

            // Each run of one kind of power: its area, then its line. A
            // stretch takes the power of the point it starts from.
            let samples = self.samples.borrow();
            let colors = colors(&*widget);
            let stroke = gsk::Stroke::new(2.0);
            stroke.set_line_join(gsk::LineJoin::Round);
            let mut i = 0;
            while i + 1 < samples.len() {
                let power = samples[i].power;
                let mut j = i;
                while j + 1 < samples.len()
                    && samples[j].power == power
                    && !is_gap(&samples[j], &samples[j + 1])
                {
                    j += 1;
                }
                if j > i {
                    let run = &samples[i..=j];
                    let line = gsk::PathBuilder::new();
                    let area = gsk::PathBuilder::new();
                    let bottom = plot.y() + plot.height();
                    area.move_to(x(run[0].time), bottom);
                    for (k, s) in run.iter().enumerate() {
                        let (px, py) = (x(s.time), y(s.charge));
                        if k == 0 {
                            line.move_to(px, py);
                        } else {
                            line.line_to(px, py);
                        }
                        area.line_to(px, py);
                    }
                    area.line_to(x(run[run.len() - 1].time), bottom);
                    area.close();
                    let color = colors.of(power);
                    let fill = gdk::RGBA::new(color.red(), color.green(), color.blue(), 0.22);
                    snapshot.append_fill(&area.to_path(), gsk::FillRule::Winding, &fill);
                    snapshot.append_stroke(&line.to_path(), &stroke, &color);
                }
                i = j.max(i + 1);
            }
        }
    }

    impl BatteryChart {
        fn text(
            &self,
            snapshot: &gtk::Snapshot,
            text: &str,
            color: &gdk::RGBA,
            anchor: Anchor,
            middle_y: f32,
        ) {
            let layout = self.obj().create_pango_layout(Some(text));
            let attrs = pango::AttrList::new();
            attrs.insert(pango::AttrFloat::new_scale(0.8));
            layout.set_attributes(Some(&attrs));
            let (tw, th) = layout.pixel_size();
            let left = match anchor {
                Anchor::Right(x) => x - tw as f32,
                Anchor::Center(x) => x - tw as f32 / 2.0,
            };
            snapshot.save();
            snapshot.translate(&graphene::Point::new(left, middle_y - th as f32 / 2.0));
            snapshot.append_layout(&layout, color);
            snapshot.restore();
        }

        /// What the chart says at `x`: the time, the charge then, and where
        /// the power was going.
        fn describe_at(&self, x: f32) -> Option<String> {
            let w = self.obj().width() as f32 - LEFT - RIGHT;
            if self.message.borrow().is_some() || w <= 0.0 || x < LEFT {
                return None;
            }
            let span = self.span.get();
            let t = self.now.get() - span + ((x - LEFT) / w * span as f32) as i64;
            let samples = self.samples.borrow();
            let i = samples.iter().rposition(|s| s.time <= t)?;
            let s = samples[i];
            // Inside a gap: nothing was recorded.
            if samples.get(i + 1).is_some_and(|n| is_gap(&s, n)) && t - s.time > GAP {
                return None;
            }
            Some(format!(
                "{} · {} · {}",
                crate::format::when(t),
                crate::format::percent(s.charge),
                s.power.label()
            ))
        }
    }
}

enum Anchor {
    Right(f32),
    Center(f32),
}

struct Colors {
    charging: gdk::RGBA,
    on_battery: gdk::RGBA,
    plugged: gdk::RGBA,
}

impl Colors {
    fn of(&self, power: Power) -> gdk::RGBA {
        match power {
            Power::Charging => self.charging,
            Power::OnBattery => self.on_battery,
            Power::PluggedIn => self.plugged,
        }
    }
}

fn colors(widget: &impl IsA<gtk::Widget>) -> Colors {
    let fg = widget.color();
    #[allow(deprecated, reason = "GTK 4.14 has no other way to read a theme color")]
    let success = widget
        .style_context()
        .lookup_color("success_color")
        .unwrap_or_else(|| gdk::RGBA::new(0.15, 0.64, 0.41, 1.0));
    Colors {
        charging: success,
        on_battery: super::graph::accent_color(widget),
        plugged: gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), 0.45),
    }
}

/// Where the time labels go between `start` and `now`, and what they say:
/// every hour, every four hours, or every midnight, depending on the span.
fn ticks(start: i64, now: i64) -> Vec<(i64, String)> {
    let Ok(first) = glib::DateTime::from_unix_local(start) else {
        return Vec::new();
    };
    ticks_from(&first, now)
}

/// [`ticks`] in the time zone of `start`.
fn ticks_from(start: &glib::DateTime, now: i64) -> Vec<(i64, String)> {
    let hours = match now - start.to_unix() {
        s if s <= 8 * 3600 => 1,
        s if s <= 2 * 24 * 3600 => 4,
        _ => 24,
    };
    let mut out = Vec::new();
    // Counted in days and hours of the calendar, not in seconds: around a
    // clock change a day has 23 or 25 hours.
    let (year, month, day) = start.ymd();
    let midnight = glib::DateTime::new(&start.timezone(), year, month, day, 0, 0, 0.0)
        .unwrap_or(start.clone());
    for d in 0..=8 {
        let Ok(day) = midnight.add_days(d) else { break };
        let (year, month, date) = day.ymd();
        for hour in (0..24).step_by(hours) {
            let at = glib::DateTime::new(&start.timezone(), year, month, date, hour, 0, 0.0);
            // An hour that a clock change skipped: GLib gives the next one.
            let Some(at) = at.ok().filter(|t| t.hour() == hour) else {
                continue;
            };
            let t = at.to_unix();
            if t <= start.to_unix() {
                continue;
            }
            if t >= now {
                return out;
            }
            let label = if hours == 24 {
                crate::format::weekday(&at).to_owned()
            } else {
                crate::format::clock(&at)
            };
            out.push((t, label));
        }
    }
    out
}

/// What the chart shows, in words: "64% now, on battery. Between 20% and
/// 100% in this time."
fn in_words(samples: &[Sample]) -> String {
    let Some(last) = samples.last() else {
        return String::new();
    };
    let low = samples.iter().map(|s| s.charge).fold(1.0, f32::min);
    let high = samples.iter().map(|s| s.charge).fold(0.0, f32::max);
    let percent = crate::format::percent;
    format!(
        "{} now, {}. Between {} and {} in the time shown.",
        percent(last.charge),
        last.power.label().to_lowercase(),
        percent(low),
        percent(high)
    )
}

glib::wrapper! {
    pub struct BatteryChart(ObjectSubclass<imp::BatteryChart>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl BatteryChart {
    /// Show `samples` over the `span` seconds up to `now`.
    pub fn set_history(&self, samples: Vec<Sample>, span: i64, now: i64) {
        let imp = self.imp();
        imp.span.set(span);
        imp.now.set(now);
        self.update_property(&[gtk::accessible::Property::Description(&in_words(&samples))]);
        *imp.samples.borrow_mut() = samples;
        *imp.message.borrow_mut() = None;
        self.queue_draw();
    }

    /// Show `message` instead of a chart.
    pub fn set_message(&self, message: &str) {
        self.update_property(&[gtk::accessible::Property::Description(message)]);
        *self.imp().message.borrow_mut() = Some(message.to_owned());
        self.queue_draw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_stay_at_midnight_across_a_clock_change() {
        // Berlin went from summer to winter time on 25 October 2026.
        let berlin = glib::TimeZone::from_identifier(Some("Europe/Berlin"));
        let Some(berlin) = berlin else { return };
        let start = glib::DateTime::new(&berlin, 2026, 10, 22, 15, 0, 0.0).unwrap();
        let now = start.add_days(7).unwrap().to_unix();
        let ticks = ticks_from(&start, now);
        let days: Vec<&str> = ticks.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(days, ["Fri", "Sat", "Sun", "Mon", "Tue", "Wed", "Thu"]);
        for (t, _) in ticks {
            let at = glib::DateTime::from_unix_utc(t).unwrap();
            assert_eq!(at.to_timezone(&berlin).unwrap().hour(), 0);
        }
    }

    #[test]
    fn a_day_is_labeled_every_four_hours() {
        let start = glib::DateTime::from_utc(2026, 11, 2, 9, 30, 0.0).unwrap();
        let ticks = ticks_from(&start, start.to_unix() + 24 * 3600);
        let hours: Vec<i64> = ticks.iter().map(|(t, _)| t / 3600 % 24).collect();
        assert_eq!(hours, [12, 16, 20, 0, 4, 8]);
    }

    #[test]
    fn the_history_in_words() {
        let at = |time, charge, power| Sample {
            time,
            charge,
            power,
        };
        let words = in_words(&[
            at(0, 0.2, Power::Charging),
            at(60, 1.0, Power::PluggedIn),
            at(120, 0.64, Power::OnBattery),
        ]);
        assert_eq!(
            words,
            "64% now, on battery. Between 20% and 100% in the time shown."
        );
    }
}
