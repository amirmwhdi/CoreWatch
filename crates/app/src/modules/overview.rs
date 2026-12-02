//! Overview page: one card per resource with its main number and a small
//! graph. A card opens its resource's page.
//!
//! This page reads every field of the snapshot. Its own collector only reads
//! uptime and load average, for the System card; everything else repeats
//! what the other modules collected.

use super::{battery, network, Module, ResourcePage};
use crate::format;
use crate::widgets::Graph;
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::system::SystemCollector;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use gtk::glib;

fn collector(_root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(SystemCollector))
}

fn page() -> Box<dyn ResourcePage> {
    Box::new(OverviewPage::new())
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: None,
};

struct OverviewPage {
    root: gtk::Widget,
    /// Every graphics card, when there are several.
    gpus: adw::PreferencesGroup,
    gpu_rows: std::cell::RefCell<Vec<(String, adw::ActionRow, gtk::LevelBar, gtk::Label)>>,
    cpu: Card,
    memory: Card,
    gpu: Card,
    disk: Card,
    network: Card,
    system: Card,
    pressure: Card,
    battery: Card,
}

impl OverviewPage {
    fn new() -> Self {
        let view = view::OverviewView::new();
        let cards = view.imp().cards.get();
        let gpus = view.imp().gpus.get();
        let card = |page: &str, title: String, icon: &str| Card::new(&cards, page, &title, icon);
        Self {
            cpu: card("cpu", String::from("Processor"), "computer-symbolic"),
            memory: card("memory", String::from("Memory"), "drive-multidisk-symbolic"),
            gpu: card("gpu", String::from("Graphics"), "video-display-symbolic"),
            disk: card("disk", String::from("Disks"), "drive-harddisk-symbolic"),
            network: Card::new_autoscale(&cards, "network", "Network", "network-wireless-symbolic"),
            system: card(
                "processes",
                String::from("System"),
                "preferences-system-symbolic",
            ),
            pressure: card("cpu", String::from("Pressure"), "cw-pressure-symbolic"),
            battery: card("battery", String::from("Battery"), "battery-symbolic"),
            gpus,
            gpu_rows: std::cell::RefCell::default(),
            root: view.upcast(),
        }
    }
}

impl OverviewPage {
    /// Every graphics card in one list, in the GPU collector's order
    /// (discrete, integrated, virtual, display only), when there are
    /// several: name, kind, load, memory and temperature.
    fn update_gpus(&self, s: &Snapshot) {
        let devices = s
            .gpu
            .as_ref()
            .map(|g| g.devices.as_slice())
            .unwrap_or_default();
        self.gpus.set_visible(devices.len() > 1);
        if devices.len() < 2 {
            return;
        }
        let mut rows = self.gpu_rows.borrow_mut();
        let same = rows.len() == devices.len()
            && rows
                .iter()
                .zip(devices)
                .all(|((id, ..), d)| *id == d.info.id);
        if !same {
            for (_, row, ..) in rows.drain(..) {
                self.gpus.remove(&row);
            }
            for d in devices {
                let row = adw::ActionRow::builder()
                    .title(d.info.name.as_str())
                    .build();
                let bar = gtk::LevelBar::builder()
                    .width_request(100)
                    .valign(gtk::Align::Center)
                    .build();
                let value = gtk::Label::builder()
                    .css_classes(["numeric", "dim-label"])
                    .build();
                row.add_suffix(&value);
                row.add_suffix(&bar);
                self.gpus.add(&row);
                rows.push((d.info.id.clone(), row, bar, value));
            }
        }
        for ((_, row, bar, value), d) in rows.iter().zip(devices) {
            let kind = super::gpu::kind_label(d.info.kind);
            let mut parts = vec![kind];
            if let Some(driver) = &d.info.driver {
                parts.push(driver.clone());
            }
            if let Some(used) = d.vram_used {
                parts.push(format::size(used));
            }
            if let Some(t) = d.temp_c {
                parts.push(format::celsius(t as f32));
            }
            row.set_subtitle(&parts.join(" · "));
            let gpu = d.info.kind.is_gpu();
            bar.set_visible(gpu && d.usage().is_some());
            bar.set_value(f64::from(d.usage().unwrap_or(0.0)));
            value.set_label(&if !gpu {
                String::from("No monitoring data")
            } else {
                super::gpu::load_text(d.load)
            });
        }
    }

    /// The Pressure card: the resource tasks waited for most, and the card
    /// opens that resource's page.
    fn update_pressure(&self, s: &Snapshot) {
        let all = [
            ("cpu", "CPU", s.cpu.as_ref().and_then(|c| c.pressure)),
            (
                "memory",
                "Memory",
                s.memory.as_ref().and_then(|m| m.pressure),
            ),
            ("disk", "I/O", s.disk.as_ref().and_then(|d| d.pressure)),
        ];
        let known: Vec<_> = all
            .iter()
            .filter_map(|(page, name, p)| Some((*page, *name, p.as_ref()?.some)))
            .collect();
        let Some(&(page, name, worst)) = known.iter().max_by(|a, b| a.2.total_cmp(&b.2)) else {
            return;
        };
        let value = if worst < 0.01 {
            String::from("None")
        } else {
            format::fmt(
                "{resource} {share}",
                &[("resource", &name), ("share", &format::percent(worst))],
            )
        };
        let detail = known
            .iter()
            .map(|(_, name, share)| format!("{name} {}", format::percent(*share)))
            .collect::<Vec<_>>()
            .join(" · ");
        self.pressure.set(Some(worst), &value, &detail);
        self.pressure.open_page(page);
    }
}

impl ResourcePage for OverviewPage {
    fn id(&self) -> &'static str {
        "overview"
    }

    fn title(&self) -> String {
        String::from("Overview")
    }

    fn icon_name(&self) -> &'static str {
        "view-grid-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn update(&self, s: &Snapshot) {
        if let Some(cpu) = &s.cpu {
            let mut details = Vec::new();
            if let Some(mhz) = cpu.max_freq_mhz() {
                details.push(ghz(mhz));
            }
            if let Some(t) = s.sensors.as_ref().and_then(|s| s.cpu_celsius()) {
                details.push(format::celsius(t));
            }
            self.cpu.set(
                Some(cpu.usage),
                &format::percent(cpu.usage),
                &details.join(" · "),
            );
        }

        if let Some(m) = &s.memory {
            self.memory.set(
                Some(m.used_fraction()),
                &format::percent(m.used_fraction()),
                &format::fmt(
                    "{used} of {total}",
                    &[
                        ("used", &format::size(m.used)),
                        ("total", &format::size(m.total)),
                    ],
                ),
            );
        }

        self.update_gpus(s);
        // The card at work: on a hybrid laptop the discrete one sleeps most
        // of the time while the integrated one draws the screen.
        if let Some(g) = s.gpu.as_ref().and_then(|g| {
            g.gpus()
                .find(|d| !d.asleep)
                .or_else(|| g.gpus().next())
                .or(g.devices.first())
        }) {
            // Like the GPU page: usage when the driver reports it, else the clock.
            let value = match (g.usage(), g.freq_mhz) {
                _ if g.asleep => String::from("Asleep"),
                (Some(usage), _) => format::percent(usage),
                // A stopped clock: the chip is at rest.
                (None, Some(0)) => String::from("Idle"),
                (None, Some(mhz)) => format::fmt("{cur} MHz", &[("cur", &mhz)]),
                // No load and no clock (nouveau): what it does report.
                (None, None) => g
                    .temp_c
                    .map(|t| format::celsius(t as f32))
                    .unwrap_or_else(|| "—".to_owned()),
            };
            let share = if g.asleep {
                Some(0.0)
            } else {
                g.usage().or_else(|| g.freq_fraction())
            };
            self.gpu.set(share, &value, &g.info.name);
        }

        if let Some(d) = &s.disk {
            let busiest = d.disks.iter().filter_map(|d| d.busy).fold(0.0, f32::max);
            let sum = |f: fn(&corewatch_core::disk::DiskDevice) -> Option<u64>| {
                d.disks.iter().filter_map(f).fold(0, u64::saturating_add)
            };
            self.disk.set(
                Some(busiest),
                &format::speed(d.total_bps()),
                &format::fmt(
                    "Read {read} · Write {write}",
                    &[
                        ("read", &format::speed(sum(|d| d.read_bps))),
                        ("write", &format::speed(sum(|d| d.write_bps))),
                    ],
                ),
            );
        }

        if let Some(n) = &s.network {
            self.network
                .graph
                .push_pair(n.rx_bps() as f32, n.tx_bps() as f32);
            self.network.set(
                None,
                &format::fmt(
                    // download speed, e.g. "↓ 1.2 MiB/s"
                    "↓ {speed}",
                    &[("speed", &format::net_speed(n.rx_bps()))],
                ),
                &format::fmt(
                    // upload speed, e.g. "↑ 40 KiB/s"
                    "↑ {speed}",
                    &[("speed", &format::net_speed(n.tx_bps()))],
                ),
            );
        }

        if let Some(sys) = &s.system {
            // Load per core: 1.0 means every core had work waiting on average.
            let cores = s.cpu.as_ref().map_or(1, |c| c.info.logical.max(1));
            let load = sys.load[0] / cores as f32;
            let load_text = format!("{:.2}", sys.load[0]);
            let detail = match &s.processes {
                Some(p) => format::fmt(
                    format::plural(
                        p.processes.len(),
                        "Load {load} · {n} process",
                        "Load {load} · {n} processes",
                    ),
                    &[("load", &load_text), ("n", &p.processes.len())],
                ),
                None => format::fmt("Load {load}", &[("load", &load_text)]),
            };
            self.system.set(
                Some(load.clamp(0.0, 1.0)),
                &uptime(sys.uptime_secs),
                &detail,
            );
        }

        self.update_pressure(s);

        if let Some(b) = s.battery.as_ref().and_then(|b| b.combined()) {
            self.battery.set(
                Some(b.capacity),
                &format::percent(b.capacity),
                &battery::state_label(b.state),
            );
        }
    }

    fn has_data(&self, s: &Snapshot) -> bool {
        s.cpu.is_some() || s.memory.is_some()
    }

    fn summary(&self, _: &Snapshot) -> Option<String> {
        None
    }
}

/// Time since boot: "2 days 3 h", "3 h 12 min", "12 min".
fn uptime(secs: u64) -> String {
    let (days, hours, minutes) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
    if days > 0 {
        format::fmt(
            // uptime, e.g. "2 days 3 h"
            format::plural(days, "{days} day {hours} h", "{days} days {hours} h"),
            &[("days", &days), ("hours", &hours)],
        )
    } else if hours > 0 {
        // uptime, e.g. "3 h 12 min"
        format::fmt(
            "{hours} h {minutes} min",
            &[("hours", &hours), ("minutes", &minutes)],
        )
    } else {
        // uptime, e.g. "12 min"
        format::fmt("{minutes} min", &[("minutes", &minutes)])
    }
}

/// "3.4 GHz"
fn ghz(mhz: u32) -> String {
    let value = format!("{:.1}", f64::from(mhz) / 1000.0);
    // a processor clock, e.g. "3.4 GHz"
    format::fmt("{value} GHz", &[("value", &value)])
}

/// A button showing one resource. Hidden until its data first arrives.
struct Card {
    button: gtk::Button,
    value: gtk::Label,
    detail: gtk::Label,
    graph: Graph,
}

impl Card {
    fn new(cards: &gtk::FlowBox, page: &str, title: &str, icon: &str) -> Self {
        Self::with_graph(cards, page, title, icon, Graph::new(GRAPH_MAX))
    }

    fn new_autoscale(cards: &gtk::FlowBox, page: &str, title: &str, icon: &str) -> Self {
        let graph = Graph::new_autoscale(GRAPH_MAX, network::GRAPH_FLOOR);
        Self::with_graph(cards, page, title, icon, graph)
    }

    fn with_graph(cards: &gtk::FlowBox, page: &str, title: &str, icon: &str, graph: Graph) -> Self {
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        heading.append(&gtk::Image::from_icon_name(icon));
        heading.append(
            &gtk::Label::builder()
                .label(title)
                .xalign(0.0)
                .css_classes(["heading"])
                .build(),
        );
        let value = gtk::Label::builder()
            .label("…")
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["cw-value", "numeric"])
            .build();
        let detail = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption"])
            .build();
        // The card is the button; the small graph inside is decoration.
        graph.remove_css_class("card");
        graph.set_can_target(false);

        let content = gtk::Box::new(gtk::Orientation::Vertical, CARD_SPACING);
        content.append(&heading);
        content.append(&value);
        content.append(&detail);
        content.append(&graph);

        let button = gtk::Button::builder()
            .child(&content)
            .css_classes(["card", "cw-card"])
            .action_name("app.show-page")
            .action_target(&page.to_variant())
            .tooltip_text(format::fmt("Open {page}", &[("page", &title)]))
            .visible(false)
            .build();
        cards.append(&button);
        // Focus the card itself, not the FlowBox cell around it.
        if let Some(cell) = button.parent() {
            cell.set_focusable(false);
            cell.set_visible(false);
        }
        Self {
            button,
            value,
            detail,
            graph,
        }
    }

    /// The page the card opens.
    fn open_page(&self, page: &str) {
        let target = page.to_variant();
        if self.button.action_target_value().as_ref() != Some(&target) {
            self.button.set_action_target_value(Some(&target));
        }
    }

    /// Show the card with new numbers. `fraction` feeds the graph; `None`
    /// leaves the graph to the caller (two-line graphs).
    fn set(&self, fraction: Option<f32>, value: &str, detail: &str) {
        if !self.button.is_visible() {
            self.button.set_visible(true);
            if let Some(cell) = self.button.parent() {
                cell.set_visible(true);
            }
        }
        if let Some(fraction) = fraction {
            self.graph.push(fraction);
        }
        if self.value.label() != value {
            self.value.set_label(value);
        }
        if self.detail.label() != detail {
            self.detail.set_label(detail);
        }
    }
}

/// The tallest a card's graph grows: the height it asks for with room to
/// spare.
const GRAPH_MAX: i32 = 56;

/// The shortest graph still worth showing; below it the graphs are hidden
/// so every card fits.
const GRAPH_MIN: i32 = 24;

/// The most cards side by side.
const MOST_PER_ROW: u32 = 4;

/// The narrowest a card is laid out, for its text to stay readable.
const CARD_WIDTH: i32 = 200;

/// Fit the cards to the page: as many side by side as the width allows (up
/// to [`MOST_PER_ROW`], spread evenly over the rows: 8 cards as 4 and 4, 6
/// as 3 and 3), and graphs as tall as the height allows, so that every card
/// shows without scrolling. When even cards without graphs do not fit (a
/// narrow window, one card per row), the page scrolls with full graphs.
fn fit(cards: &gtk::FlowBox) {
    let cells: Vec<gtk::Widget> = std::iter::successors(cards.first_child(), |c| c.next_sibling())
        .filter(|c| c.is_visible())
        .collect();
    let n = cells.len() as u32;
    if n == 0 {
        return;
    }
    // As many side by side as the width holds at CARD_WIDTH each (not
    // what the cards' text would like: that changes with every number),
    // then spread evenly: the fewest rows, as few per row as fill them.
    let spacing_x = cards.column_spacing() as i32;
    let fit_width = ((cards.width() + spacing_x) / (CARD_WIDTH + spacing_x)).max(1) as u32;
    let most = fit_width.min(MOST_PER_ROW).min(n);
    let per_row = n.div_ceil(n.div_ceil(most));
    if cards.max_children_per_line() != per_row || cards.min_children_per_line() != per_row {
        // Lower the minimum first: it may not exceed the maximum.
        cards.set_min_children_per_line(1);
        cards.set_max_children_per_line(per_row);
        cards.set_min_children_per_line(per_row);
        // Fit the graphs once the new layout is done.
        let cards = cards.downgrade();
        glib::idle_add_local_once(move || {
            if let Some(cards) = cards.upgrade() {
                fit(&cards);
            }
        });
        return;
    }

    let graphs: Vec<gtk::Widget> = cells
        .iter()
        .filter_map(|cell| cell.first_child()?.first_child()?.last_child())
        .collect();
    let Some(scrolled) = cards
        .ancestor(gtk::ScrolledWindow::static_type())
        .and_downcast::<gtk::ScrolledWindow>()
    else {
        return;
    };
    // Rows as laid out now: the cells' distinct tops.
    let mut tops: Vec<i32> = cells
        .iter()
        .filter_map(|c| c.compute_bounds(cards).map(|b| b.y().round() as i32))
        .collect();
    tops.sort_unstable();
    tops.dedup();
    let rows = tops.len().max(1) as i32;

    // The tallest card's height without its graph (and the space above
    // it): a row is as tall as its tallest card.
    let base = cells
        .iter()
        .zip(&graphs)
        .map(|(cell, graph)| {
            let graph_now = if graph.is_visible() {
                graph.height() + CARD_SPACING
            } else {
                0
            };
            // The cell, with the padding around the card.
            cell.height() - graph_now
        })
        .max()
        .unwrap_or(0);
    // Everything on the page around the cards: its margins (set in CSS),
    // the list of graphics cards under them. The scroll range is the whole
    // page's height.
    let around = scrolled.vadjustment().upper() as i32 - cards.height();
    let spacing = cards.row_spacing() as i32;
    let per_row = (scrolled.height() - around - (rows - 1) * spacing) / rows;
    let room = per_row - base - CARD_SPACING;

    let target = if room >= GRAPH_MAX {
        GRAPH_MAX
    } else if room >= GRAPH_MIN {
        room
    } else if per_row >= base {
        0
    } else {
        GRAPH_MAX
    };
    for graph in &graphs {
        graph.set_visible(target > 0);
        if target > 0 && (graph.height_request() - target).abs() >= 2 {
            graph.set_height_request(target);
        }
    }
}

/// Space between the lines of a card (its vertical box).
const CARD_SPACING: i32 = 6;

/// The `CwOverviewPage` template from `data/ui/stable/overview-page.blp`.
mod view {
    use adw::prelude::*;
    use adw::subclass::prelude::*;
    use gtk::{glib, CompositeTemplate, TemplateChild};

    mod imp {
        use super::*;

        #[derive(Default, CompositeTemplate)]
        #[template(resource = "/io/github/amirmwhdi/Corewatch/ui/overview-page.ui")]
        pub struct OverviewView {
            #[template_child]
            pub cards: TemplateChild<gtk::FlowBox>,
            #[template_child]
            pub gpus: TemplateChild<adw::PreferencesGroup>,
            /// A fit is already waiting for the layout to settle.
            pub fitting: std::cell::Cell<bool>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for OverviewView {
            const NAME: &'static str = "CwOverviewPage";
            type Type = super::OverviewView;
            type ParentType = adw::Bin;

            fn class_init(klass: &mut Self::Class) {
                klass.bind_template();
            }

            fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
                obj.init_template();
            }
        }

        impl ObjectImpl for OverviewView {
            /// Fit the cards each time the page's height or the cards'
            /// layout changes (the scroll area's range changes with both),
            /// once the layout settles: sizes cannot change while it runs.
            fn constructed(&self) {
                self.parent_constructed();
                let Some(scrolled) = self
                    .cards
                    .ancestor(gtk::ScrolledWindow::static_type())
                    .and_downcast::<gtk::ScrolledWindow>()
                else {
                    return;
                };
                let obj = self.obj().downgrade();
                scrolled.vadjustment().connect_changed(move |_| {
                    let Some(view) = obj.upgrade() else { return };
                    if view.imp().fitting.replace(true) {
                        return;
                    }
                    let obj = view.downgrade();
                    glib::idle_add_local_once(move || {
                        if let Some(view) = obj.upgrade() {
                            view.imp().fitting.set(false);
                            super::super::fit(&view.imp().cards);
                        }
                    });
                });
            }
        }

        impl WidgetImpl for OverviewView {}
        impl BinImpl for OverviewView {}
    }

    glib::wrapper! {
        pub struct OverviewView(ObjectSubclass<imp::OverviewView>)
            @extends adw::Bin, gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl OverviewView {
        pub fn new() -> Self {
            glib::Object::new()
        }
    }
}
