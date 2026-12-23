//! `Graph`: a live history graph of values in 0.0..=1.0.
//!
//! Keeps the values of the last minutes with the time each was measured, and
//! draws them as a filled line in the accent color. Every page reuses this
//! widget; no page draws by itself.
//!
//! The horizontal axis is time, whatever the update speed: a changed interval
//! does not stretch what is already there, and where nothing was measured
//! (the computer slept, the readings failed) the line breaks. A history with
//! more values than pixels draws the lowest and highest of each few pixels,
//! so spikes stay visible.
//!
//! A graph can also scale itself to the largest value it holds (for speeds,
//! which have no fixed maximum) and draw a second series as a plain line in
//! the text color (upload next to download).
//!
//! The line scrolls smoothly, as in GNOME System Monitor: the newest value
//! enters just past the right edge and slides into view over one update
//! interval, and a self-scaling graph eases to its new top. One timer serves
//! every graph on screen and wakes only when a line has moved by a pixel or
//! more ([`series::scroll_step`]), so
//! the display's frame clock rests in between; the lines are drawn once per
//! value, into a picture, and only the picture moves from then on. "Smooth
//! Graphs" in Preferences turns this off ([`set_smooth`]), and so do the
//! system's power saver mode and its reduced motion setting while they are
//! on ([`follow_power_saver`]), and a processor with no time to spare
//! ([`follow_load`]).

use super::series::{self, Point};
use adw::prelude::*;
use gio::prelude::PowerProfileMonitorExt;
use gtk::subclass::prelude::*;
use gtk::{cairo, gdk, glib, graphene, gsk, pango};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::time::Duration;

/// Assumed time between values until two have arrived.
const DEFAULT_INTERVAL_US: i64 = 1_000_000;
/// Bounds for the measured interval: a stalled tick must not hold the scroll
/// back for long.
const MIN_INTERVAL_US: i64 = 250_000;
const MAX_INTERVAL_US: i64 = 4_000_000;

thread_local! {
    /// How far back every graph reaches, in µs (Preferences, "Graph
    /// History").
    static SPAN: Cell<i64> = const { Cell::new(60_000_000) };
    /// How often a value comes, in µs, as the sampler was last told.
    static EXPECTED: Cell<i64> = const { Cell::new(DEFAULT_INTERVAL_US) };
    /// Whether graphs scroll between samples (Preferences, "Smooth Graphs").
    static SMOOTH: Cell<bool> = const { Cell::new(true) };
    /// The system's power saver mode is on: no scrolling, whatever SMOOTH says.
    static POWER_SAVER: Cell<bool> = const { Cell::new(false) };
    /// The system asks for reduced motion: no scrolling either.
    static REDUCED_MOTION: Cell<bool> = const { Cell::new(false) };
    /// The processor has other work: no scrolling either.
    static OVERLOADED: Cell<bool> = const { Cell::new(false) };
    /// How busy it has been lately, 0.0..=1.0.
    static LOAD: Cell<f32> = const { Cell::new(0.0) };
    static POWER_MONITOR: RefCell<Option<gio::PowerProfileMonitor>> = const { RefCell::new(None) };
    /// Every live graph, so a new history length reaches them all.
    static GRAPHS: RefCell<Vec<glib::WeakRef<Graph>>> = const { RefCell::new(Vec::new()) };
    /// The timer that moves the graphs on screen is running.
    static MOVING: Cell<bool> = const { Cell::new(false) };
}

/// Turn the continuous scroll of every graph on or off. Off, a graph moves
/// once per value and has no work in between.
pub fn set_smooth(smooth: bool) {
    change_scrolling(|| SMOOTH.with(|s| s.set(smooth)));
}

/// Stop scrolling while the system's power saver mode is on (GNOME's
/// "Power Saver" power mode) or it asks for reduced motion, and start again
/// when they go off.
pub fn follow_power_saver() {
    let monitor = gio::PowerProfileMonitor::get_default();
    let update = |monitor: &gio::PowerProfileMonitor| {
        let on = monitor.is_power_saver_enabled();
        change_scrolling(|| POWER_SAVER.with(|p| p.set(on)));
    };
    update(&monitor);
    monitor.connect_power_saver_enabled_notify(update);
    // Kept for the life of the app, so its notifications keep coming.
    POWER_MONITOR.with(|m| m.replace(Some(monitor)));

    if let Some(settings) = gtk::Settings::default() {
        let update = |settings: &gtk::Settings| {
            let reduced = !settings.is_gtk_enable_animations();
            change_scrolling(|| REDUCED_MOTION.with(|r| r.set(reduced)));
        };
        update(&settings);
        settings.connect_gtk_enable_animations_notify(update);
    }
}

/// Stop scrolling while the whole processor is busy, `usage` being its share
/// now: a system monitor is looked at just then, and leaves the time to those
/// who need it. Scrolls again once there is clearly room.
pub fn follow_load(usage: f32) {
    // A short burst changes nothing.
    let load = LOAD.with(Cell::get) * 0.7 + usage * 0.3;
    LOAD.with(|l| l.set(load));
    if let Some(now) = series::overload(OVERLOADED.with(Cell::get), load) {
        change_scrolling(|| OVERLOADED.with(|o| o.set(now)));
    }
}

/// Graphs scroll: "Smooth Graphs" is on, and nothing speaks against it.
fn scrolling() -> bool {
    SMOOTH.with(Cell::get)
        && !POWER_SAVER.with(Cell::get)
        && !REDUCED_MOTION.with(Cell::get)
        && !OVERLOADED.with(Cell::get)
}

/// Make a `change` that may start or stop every graph's scrolling.
fn change_scrolling(change: impl FnOnce()) {
    let before = scrolling();
    change();
    if scrolling() == before {
        return;
    }
    for_each_graph(|graph| {
        graph.imp().settle_top();
        graph.queue_draw();
    });
    keep_moving();
}

fn for_each_graph(mut f: impl FnMut(&Graph)) {
    let graphs: Vec<Graph> = GRAPHS.with(|graphs| {
        let mut graphs = graphs.borrow_mut();
        graphs.retain(|weak| weak.upgrade().is_some());
        graphs.iter().filter_map(glib::WeakRef::upgrade).collect()
    });
    graphs.iter().for_each(&mut f);
}

/// Make every graph, existing and future, reach `minutes` back.
pub fn set_span(minutes: u32) {
    SPAN.with(|s| s.set(i64::from(minutes.max(1)) * 60_000_000));
    for_each_graph(|graph| {
        graph.imp().forget_old();
        graph.imp().changed();
    });
}

/// Values now come every `interval`: less often while TuxVitals watches from
/// the background, which is no break in the line.
pub fn set_interval(interval: Duration) {
    let us = i64::try_from(interval.as_micros()).unwrap_or(DEFAULT_INTERVAL_US);
    EXPECTED.with(|e| e.set(us));
}

/// Start the timer that moves the graphs, unless it runs.
fn keep_moving() {
    if scrolling() && !MOVING.with(|m| m.replace(true)) {
        move_after(Duration::from_millis(16));
    }
}

/// Redraw the graphs whose line has moved a step, and come back when the
/// next one will have. Ends when no graph is on screen or scrolling stops.
fn move_after(wait: Duration) {
    glib::timeout_add_local_once(wait, || {
        let mut next: Option<f32> = None;
        if scrolling() {
            for_each_graph(|graph| {
                if let Some(seconds) = graph.imp().move_line() {
                    next = Some(next.map_or(seconds, |n| n.min(seconds)));
                }
            });
        }
        match next {
            Some(seconds) => move_after(Duration::from_secs_f32(seconds.clamp(0.016, 1.0))),
            None => MOVING.with(|m| m.set(false)),
        }
    });
}

/// Now, in µs, on a clock that also counts the time the computer slept
/// (`g_get_monotonic_time` stops then). `measure`: look whether it slept
/// since the last time; between values the answer cannot have changed.
fn clock_us(measure: bool) -> i64 {
    thread_local! {
        /// When last looked, the boot clock's lead over the monotonic one
        /// then, and how much of it was sleep.
        static SLEPT: Cell<Option<(i64, i64, i64)>> = const { Cell::new(None) };
    }
    let now = glib::monotonic_time();
    let known = SLEPT.with(Cell::get);
    let slept = known.map_or(0, |(_, _, slept)| slept);
    if !measure || known.is_some_and(|(at, ..)| now - at < 100_000) {
        return now + slept;
    }
    // "12345.67 …": seconds since boot, suspend included.
    let uptime = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok());
    let Some(uptime) = uptime else {
        return now + slept;
    };
    let lead = (uptime * 1e6) as i64 - now;
    let (lead, slept) = match known {
        // The two clocks only part while the computer sleeps.
        Some((_, before, slept)) if lead - before > 1_000_000 => (lead, slept + lead - before),
        Some((_, before, slept)) => (before, slept),
        None => (lead, 0),
    };
    SLEPT.with(|s| s.set(Some((now, lead, slept))));
    now + slept
}

/// How a graph without a fixed maximum scales itself.
#[derive(Clone, Copy)]
pub struct Scale {
    /// The graph never zooms in further than this.
    pub floor: f32,
    /// A round top for the largest value held.
    pub round: fn(f32) -> f32,
    /// The top in words: "200 KiB/s".
    pub text: fn(f32) -> String,
}

/// The lines as built for one size and top, to be moved, not built again,
/// as they scroll.
struct Paths {
    width: f32,
    height: f32,
    top: f32,
    /// The time at x = 0.
    origin: i64,
    fill: gsk::Path,
    line: gsk::Path,
    second: Option<gsk::Path>,
    /// The lines drawn, for as long as they only move.
    picture: Option<Picture>,
}

/// The colors a graph's lines are drawn in.
#[derive(Clone, Copy, PartialEq)]
struct Colors {
    line: gdk::RGBA,
    fill: gdk::RGBA,
    second: gdk::RGBA,
}

/// A graph's lines as a picture: moving it costs the graphics card next to
/// nothing, while lines are drawn by the processor each time.
struct Picture {
    texture: gdk::Texture,
    colors: Colors,
    /// Device pixels per pixel.
    scale: f64,
    /// Where its left edge is, from the paths' x = 0.
    left: f32,
}

/// The widest and highest picture; a graph beyond it draws its lines.
const LARGEST_PICTURE: f64 = 8192.0;

/// The small texts in a graph, laid out: the top's value and the time span.
struct Captions {
    texts: [String; 2],
    /// The font settings they were laid out with.
    serial: u32,
    layouts: [pango::Layout; 2],
}

mod imp {
    use super::*;

    pub struct Graph {
        pub points: RefCell<VecDeque<Point>>,
        /// There is a second series, drawn as a line without fill.
        pub two_lines: Cell<bool>,
        /// `Some`: values are raw and the graph finds its own top.
        pub scale: Cell<Option<Scale>>,
        /// Write the top and the time span into the graph.
        pub captions: Cell<bool>,
        /// The accessible description last set, so an unchanged value does
        /// not reach the accessibility bus every tick.
        pub announced: RefCell<String>,
        /// Time between values, measured and smoothed, in µs.
        pub interval: Cell<i64>,
        /// [`EXPECTED`] when the last value came.
        pub expected: Cell<i64>,
        /// The time at the right edge when last drawn.
        pub drawn_at: Cell<i64>,
        /// The value at the top edge: 1.0, or on its way to `target`.
        pub top: Cell<f32>,
        pub target: Cell<f32>,
        /// Runs only while the top is on its way.
        pub easing: RefCell<Option<gtk::TickCallbackId>>,
        pub(super) paths: RefCell<Option<Paths>>,
        pub(super) caption_layouts: RefCell<Option<Captions>>,
        /// StyleManager is global: its handlers must go when the graph does,
        /// or every removed disk block would leave two closures behind.
        pub style_handlers: RefCell<Vec<glib::SignalHandlerId>>,
    }

    impl Default for Graph {
        fn default() -> Self {
            Self {
                points: RefCell::default(),
                two_lines: Cell::new(false),
                scale: Cell::new(None),
                captions: Cell::new(false),
                announced: RefCell::default(),
                interval: Cell::new(DEFAULT_INTERVAL_US),
                expected: Cell::new(DEFAULT_INTERVAL_US),
                drawn_at: Cell::new(0),
                top: Cell::new(1.0),
                target: Cell::new(1.0),
                easing: RefCell::default(),
                paths: RefCell::default(),
                caption_layouts: RefCell::default(),
                style_handlers: RefCell::default(),
            }
        }
    }

    impl Graph {
        /// The time at the right edge now: see [`series::right_edge`], or
        /// the newest value's own time without scrolling.
        fn right_edge(&self) -> i64 {
            let newest = self.points.borrow().back().map_or(0, |p| p.t);
            if scrolling() {
                series::right_edge(clock_us(false), newest, self.interval.get())
            } else {
                newest
            }
        }

        fn pixels_per_us(&self) -> f32 {
            self.obj().width() as f32 / SPAN.with(Cell::get) as f32
        }

        /// Redraw if the line has moved. Returns the seconds until it has
        /// again; `None` while there is nothing to move.
        pub fn move_line(&self) -> Option<f32> {
            let obj = self.obj();
            if !obj.is_mapped() || obj.width() <= 0 {
                return None;
            }
            // Minimized or on another workspace: look again in a second.
            let window = obj.root().and_downcast::<gtk::Window>();
            if window.is_some_and(|w| w.is_suspended()) {
                return Some(1.0);
            }
            let scale = self.pixels_per_us();
            let right = self.right_edge();
            let newest = self.points.borrow().back().map_or(0, |p| p.t);
            // Everything has left on the left: nothing moves any more.
            let empty = newest < self.drawn_at.get() - SPAN.with(Cell::get);
            let step = series::scroll_step(scale * 1e6);
            // A little under it: the timer wakes just about then.
            if !empty && (right - self.drawn_at.get()) as f32 * scale >= step - 0.1 {
                obj.queue_draw();
            }
            Some(step / (scale * 1e6))
        }

        pub fn add(&self, value: f32, second: f32) {
            let now = clock_us(true);
            let mut points = self.points.borrow_mut();
            let elapsed = points.back().map(|last| now - last.t);
            // The wait for this value may have begun at the interval before.
            let expected = EXPECTED.with(Cell::get);
            let longest = self
                .interval
                .get()
                .max(expected)
                .max(self.expected.replace(expected));
            let after_gap = elapsed.is_some_and(|e| series::is_gap(e, longest));
            if let (Some(elapsed), false) = (elapsed, after_gap) {
                let measured = elapsed.clamp(MIN_INTERVAL_US, MAX_INTERVAL_US);
                // Smooth out timer jitter; follow a new update speed in a
                // few values.
                self.interval.set((self.interval.get() * 2 + measured) / 3);
            }
            points.push_back(Point {
                t: now,
                value,
                second,
                after_gap,
            });
            drop(points);
            self.forget_old();
            self.changed();
        }

        /// Drop what has left the graph.
        pub fn forget_old(&self) {
            let mut points = self.points.borrow_mut();
            if let Some(newest) = points.back().map(|p| p.t) {
                let start = newest - SPAN.with(Cell::get) - 2 * self.interval.get();
                series::prune(&mut points, start);
            }
        }

        /// The values, the span or the units changed.
        pub fn changed(&self) {
            if let Some(scale) = self.scale.get() {
                let peak = series::peak(&self.points.borrow(), scale.floor);
                self.target.set((scale.round)(peak));
            }
            self.paths.replace(None);
            if self.top.get() != self.target.get() {
                if scrolling() && self.obj().is_mapped() {
                    self.ease_top();
                } else {
                    self.settle_top();
                }
            }
            self.obj().queue_draw();
        }

        /// Move the top to its target over a few frames.
        fn ease_top(&self) {
            if self.easing.borrow().is_some() {
                return;
            }
            let id = self.obj().add_tick_callback(|graph, _| {
                let imp = graph.imp();
                graph.queue_draw();
                match series::ease(imp.top.get(), imp.target.get()) {
                    Some(top) => {
                        imp.top.set(top);
                        glib::ControlFlow::Continue
                    }
                    None => {
                        imp.top.set(imp.target.get());
                        // Removed by the return value.
                        imp.easing.take();
                        glib::ControlFlow::Break
                    }
                }
            });
            self.easing.replace(Some(id));
        }

        /// The top at its target at once.
        pub fn settle_top(&self) {
            if let Some(id) = self.easing.take() {
                id.remove();
            }
            self.top.set(self.target.get());
        }

        /// The lines at this size and top.
        fn build(&self, width: f32, height: f32) -> Option<Paths> {
            let points = self.points.borrow();
            let origin = points.front()?.t;
            let top = self.top.get().max(f32::MIN_POSITIVE);
            let scale = self.pixels_per_us();
            let bucket = series::bucket_us(points.len(), width, SPAN.with(Cell::get));
            let place = |(t, v): (i64, f32)| {
                let x = (t - origin) as f32 * scale;
                (x, height - (v / top).clamp(0.0, 1.0) * (height - 2.0) - 1.0)
            };
            let draw = |value: fn(&Point) -> f32| {
                let line = gsk::PathBuilder::new();
                let fill = gsk::PathBuilder::new();
                for run in series::lines(&points, bucket, value) {
                    trace(
                        run.into_iter().map(place),
                        bucket == 0,
                        height,
                        &line,
                        &fill,
                    );
                }
                (line.to_path(), fill.to_path())
            };
            let (line, fill) = draw(|p| p.value);
            Some(Paths {
                width,
                height,
                top: self.top.get(),
                origin,
                fill,
                line,
                second: self.two_lines.get().then(|| draw(|p| p.second).0),
                picture: None,
            })
        }

        /// The two captions, laid out again only when they or the font
        /// changed.
        fn caption_layouts(&self) -> [pango::Layout; 2] {
            let top = match self.scale.get() {
                Some(scale) => (scale.text)(self.target.get()),
                None => String::from("100%"),
            };
            let texts = [top, span_text(SPAN.with(Cell::get))];
            let serial = self.obj().pango_context().serial();
            let mut kept = self.caption_layouts.borrow_mut();
            if let Some(c) = kept
                .as_ref()
                .filter(|c| c.serial == serial && c.texts == texts)
            {
                return c.layouts.clone();
            }
            let layouts = texts.each_ref().map(|text| {
                let layout = self.obj().create_pango_layout(Some(text));
                let attrs = pango::AttrList::new();
                attrs.insert(pango::AttrFloat::new_scale(0.8));
                layout.set_attributes(Some(&attrs));
                layout
            });
            *kept = Some(Captions {
                texts,
                serial,
                layouts: layouts.clone(),
            });
            layouts
        }

        /// The top's value and the time span, small, at the left edge, each
        /// on a patch of the card's colour: the lines pass behind them.
        fn draw_captions(&self, snapshot: &gtk::Snapshot, height: f32, color: &gdk::RGBA) {
            let patch = if adw::StyleManager::default().is_dark() {
                gdk::RGBA::new(0.2, 0.2, 0.21, 0.8)
            } else {
                gdk::RGBA::new(1.0, 1.0, 1.0, 0.8)
            };
            let [top, span] = self.caption_layouts();
            for (layout, at_top) in [(top, true), (span, false)] {
                let (w, h) = layout.pixel_size();
                let y = if at_top { 4.0 } else { height - h as f32 - 4.0 };
                let around = graphene::Rect::new(-4.0, -1.0, w as f32 + 8.0, h as f32 + 2.0);
                snapshot.save();
                snapshot.translate(&graphene::Point::new(10.0, y));
                snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(around, 5.0));
                snapshot.append_color(&patch, &around);
                snapshot.pop();
                snapshot.append_layout(&layout, color);
                snapshot.restore();
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Graph {
        const NAME: &'static str = "TvGraph";
        type Type = super::Graph;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("tv-graph");
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for Graph {
        /// Setup shared by `Graph::new` and graphs built from Blueprint.
        fn constructed(&self) {
            self.parent_constructed();
            let graph = self.obj();
            GRAPHS.with(|graphs| {
                let mut graphs = graphs.borrow_mut();
                // Drop the graphs that are gone (a removed disk or network
                // interface), so the list does not grow for ever.
                graphs.retain(|weak| weak.upgrade().is_some());
                graphs.push(graph.downgrade());
            });
            graph.set_hexpand(true);
            graph.set_overflow(gtk::Overflow::Hidden);
            graph.add_css_class("card");
            *self.style_handlers.borrow_mut() = redraw_with_style(&*graph);

            // Scroll only while on screen.
            graph.connect_map(|_| keep_moving());
            graph.connect_unmap(|graph| graph.imp().settle_top());
        }

        fn dispose(&self) {
            forget_style(self.style_handlers.take());
        }
    }

    impl WidgetImpl for Graph {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let (w, h) = (widget.width() as f32, widget.height() as f32);
            if w <= 0.0 || h <= 0.0 {
                return;
            }

            // Quiet guide lines at 25%, 50% and 75%.
            let fg = widget.color();
            let faint = |a: f32| gdk::RGBA::new(fg.red(), fg.green(), fg.blue(), a);
            for share in [0.25_f32, 0.5, 0.75] {
                let y = (h * share).round();
                snapshot.append_color(&faint(0.08), &graphene::Rect::new(0.0, y, w, 1.0));
            }

            let right = self.right_edge();
            self.drawn_at.set(right);
            let mut paths = self.paths.borrow_mut();
            if !paths
                .as_ref()
                .is_some_and(|p| p.width == w && p.height == h && p.top == self.top.get())
            {
                *paths = self.build(w, h);
            }
            if let Some(paths) = &mut *paths {
                let accent = accent_color(&*widget);
                let colors = Colors {
                    line: accent,
                    // A solid fill: GTK's push_clip only accepts a Rect, so a
                    // gradient cannot be cut to the line.
                    fill: gdk::RGBA::new(accent.red(), accent.green(), accent.blue(), 0.25),
                    second: faint(0.55),
                };
                let x = w - (right - paths.origin) as f32 * self.pixels_per_us();
                // While the top moves, every frame has other lines.
                let moves_only = scrolling() && self.easing.borrow().is_none();
                if !moves_only || !paths.append_picture(snapshot, &*widget, x, &colors) {
                    snapshot.save();
                    snapshot.translate(&graphene::Point::new(x, 0.0));
                    snapshot.append_fill(&paths.fill, gsk::FillRule::Winding, &colors.fill);
                    let stroke = stroke_for(h);
                    snapshot.append_stroke(&paths.line, &stroke, &colors.line);
                    if let Some(second) = &paths.second {
                        snapshot.append_stroke(second, &stroke, &colors.second);
                    }
                    snapshot.restore();
                }
            }
            if self.captions.get() {
                self.draw_captions(snapshot, h, &faint(0.7));
            }
        }
    }
}

/// The pen for a graph `height` pixels high: thinner in the small graphs of
/// single cores.
fn stroke_for(height: f32) -> gsk::Stroke {
    let stroke = gsk::Stroke::new(if height < 60.0 { 1.6 } else { 2.4 });
    stroke.set_line_cap(gsk::LineCap::Round);
    stroke.set_line_join(gsk::LineJoin::Round);
    stroke
}

impl Paths {
    /// Draw the lines, with the paths' x = 0 at `x` in `widget`, as a
    /// picture that is made once. `false`: draw them some other way.
    fn append_picture(
        &mut self,
        snapshot: &gtk::Snapshot,
        widget: &impl IsA<gtk::Widget>,
        x: f32,
        colors: &Colors,
    ) -> bool {
        let Some(native) = widget.native() else {
            return false;
        };
        let scale = native.surface().map_or(1.0, |s| s.scale());
        let fits = self
            .picture
            .as_ref()
            .is_some_and(|p| p.scale == scale && p.colors == *colors);
        if !fits {
            self.picture = self.draw(scale, colors);
        }
        let Some(picture) = &self.picture else {
            return false;
        };
        // On whole device pixels, or every line would be blurred.
        let origin = widget
            .compute_point(&native, &graphene::Point::zero())
            .unwrap_or_else(graphene::Point::zero);
        let (inset_x, inset_y) = native.surface_transform();
        let snap = |at: f32, origin: f64| {
            (((f64::from(at) + origin) * scale).round() / scale - origin) as f32
        };
        let (width, height) = (picture.texture.width(), picture.texture.height());
        snapshot.append_texture(
            &picture.texture,
            &graphene::Rect::new(
                snap(x + picture.left, f64::from(origin.x()) + inset_x),
                snap(0.0, f64::from(origin.y()) + inset_y),
                (f64::from(width) / scale) as f32,
                (f64::from(height) / scale) as f32,
            ),
        );
        true
    }

    /// The lines as a picture, at `scale` device pixels per pixel.
    fn draw(&self, scale: f64, colors: &Colors) -> Option<Picture> {
        let stroke = stroke_for(self.height);
        // Without a line there is nothing to draw; the graph is empty.
        let bounds = self.line.stroke_bounds(&stroke)?;
        let left = bounds.x().floor();
        let width = (f64::from(bounds.x() + bounds.width() - left) * scale).ceil();
        let height = (f64::from(self.height) * scale).ceil();
        let size = 1.0..=LARGEST_PICTURE;
        if !size.contains(&width) || !size.contains(&height) {
            return None;
        }
        let (width, height) = (width as i32, height as i32);
        let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
        {
            let cr = cairo::Context::new(&surface).ok()?;
            cr.scale(scale, scale);
            cr.translate(-f64::from(left), 0.0);
            cr.set_source_color(&colors.fill);
            self.fill.to_cairo(&cr);
            cr.fill().ok()?;
            stroke.to_cairo(&cr);
            let second = self.second.as_ref().map(|line| (line, &colors.second));
            for (line, color) in [(&self.line, &colors.line)].into_iter().chain(second) {
                cr.set_source_color(color);
                line.to_cairo(&cr);
                cr.stroke().ok()?;
            }
        }
        let stride = usize::try_from(surface.stride()).ok()?;
        let pixels = glib::Bytes::from(&*surface.data().ok()?);
        // Cairo's pixels are numbers in the machine's byte order.
        let format = if cfg!(target_endian = "little") {
            gdk::MemoryFormat::B8g8r8a8Premultiplied
        } else {
            gdk::MemoryFormat::A8r8g8b8Premultiplied
        };
        let texture = gdk::MemoryTexture::new(width, height, format, &pixels, stride);
        Some(Picture {
            texture: texture.upcast(),
            colors: *colors,
            scale,
            left,
        })
    }
}

/// Add one unbroken stretch to a line, and to the fill below it. `smooth`:
/// as curves through the points, for graphs that draw every value.
fn trace(
    mut points: impl Iterator<Item = (f32, f32)>,
    smooth: bool,
    bottom: f32,
    line: &gsk::PathBuilder,
    fill: &gsk::PathBuilder,
) {
    let Some(first) = points.next() else { return };
    line.move_to(first.0, first.1);
    fill.move_to(first.0, bottom);
    fill.line_to(first.0, first.1);
    let mut prev = first;
    for (x, y) in points {
        if smooth {
            let half = (x - prev.0) / 2.0;
            line.cubic_to(prev.0 + half, prev.1, x - half, y, x, y);
            fill.cubic_to(prev.0 + half, prev.1, x - half, y, x, y);
        } else {
            line.line_to(x, y);
            fill.line_to(x, y);
        }
        prev = (x, y);
    }
    if prev == first {
        // A single value between two breaks: a dot.
        line.line_to(first.0 + 0.1, first.1);
    }
    fill.line_to(prev.0, bottom);
    fill.close();
}

/// "1 min", "5 min", "1 h".
fn span_text(span_us: i64) -> String {
    crate::format::duration(u64::try_from(span_us / 1_000_000).unwrap_or(0))
}

glib::wrapper! {
    pub struct Graph(ObjectSubclass<imp::Graph>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Graph {
    /// A graph that asks for `height` pixels and keeps the current history.
    pub fn new(height: i32) -> Self {
        glib::Object::builder()
            .property("height-request", height)
            .build()
    }

    /// A graph for values without a fixed maximum (speeds): its top follows
    /// the largest value shown.
    pub fn new_autoscale(height: i32, scale: Scale) -> Self {
        let graph = Self::new(height);
        graph.set_scale(scale);
        graph
    }

    /// A graph next to the number it shows, which screen readers skip.
    pub fn decorative(height: i32) -> Self {
        glib::Object::builder()
            .property("height-request", height)
            .property("accessible-role", gtk::AccessibleRole::Presentation)
            .build()
    }

    pub fn set_scale(&self, scale: Scale) {
        let imp = self.imp();
        imp.scale.set(Some(scale));
        imp.changed();
        imp.settle_top();
    }

    /// Write what the top edge stands for, and how far back the graph
    /// reaches, into the graph.
    pub fn show_captions(&self) {
        self.imp().captions.set(true);
        self.queue_draw();
    }

    /// Append a value: 0.0..=1.0, or raw on a self-scaling graph.
    pub fn push(&self, value: f32) {
        self.imp().add(value, 0.0);
        if self.imp().scale.get().is_none() {
            self.describe(&crate::format::percent(value.clamp(0.0, 1.0)));
        }
    }

    /// Append one value to each of two lines. What they mean the page says,
    /// with [`Graph::describe`].
    pub fn push_pair(&self, primary: f32, secondary: f32) {
        self.imp().two_lines.set(true);
        self.imp().add(primary, secondary);
    }

    /// The value its top edge stands for.
    #[cfg(test)]
    pub fn top(&self) -> f32 {
        self.imp().top.get()
    }

    /// The value now, in words, for screen readers.
    pub fn describe(&self, text: &str) {
        // Hidden graphs say it once they are shown: at their next value.
        if !self.is_mapped() || *self.imp().announced.borrow() == text {
            return;
        }
        *self.imp().announced.borrow_mut() = text.to_owned();
        self.update_property(&[gtk::accessible::Property::Description(text)]);
    }
}

/// Draw `widget` again when the accent color (libadwaita 1.6 and later) or
/// the light or dark style changes. End it with [`forget_style`].
pub(crate) fn redraw_with_style(widget: &impl IsA<gtk::Widget>) -> Vec<glib::SignalHandlerId> {
    let widget = widget.upcast_ref::<gtk::Widget>();
    let style = adw::StyleManager::default();
    let mut handlers = Vec::new();
    if style.find_property("accent-color-rgba").is_some() {
        handlers.push(style.connect_notify_local(
            Some("accent-color-rgba"),
            glib::clone!(
                #[weak]
                widget,
                move |_, _| widget.queue_draw()
            ),
        ));
    }
    handlers.push(style.connect_dark_notify(glib::clone!(
        #[weak]
        widget,
        move |_| widget.queue_draw()
    )));
    handlers
}

pub(crate) fn forget_style(handlers: Vec<glib::SignalHandlerId>) {
    let style = adw::StyleManager::default();
    for handler in handlers {
        style.disconnect(handler);
    }
}

/// The accent color: the user's choice on libadwaita 1.6 and later, the
/// theme's accent before (Ubuntu 24.04's libadwaita 1.5 has no choice).
pub(crate) fn accent_color(widget: &impl IsA<gtk::Widget>) -> gdk::RGBA {
    let style = adw::StyleManager::default();
    if style.find_property("accent-color-rgba").is_some() {
        return style.property::<gdk::RGBA>("accent-color-rgba");
    }
    #[allow(deprecated, reason = "GTK 4.14 has no other way to read a theme color")]
    widget
        .style_context()
        .lookup_color("accent_bg_color")
        .unwrap_or_else(|| gdk::RGBA::new(0.208, 0.518, 0.894, 1.0))
}
