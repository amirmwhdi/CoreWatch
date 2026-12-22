//! Overview page: one card per resource with its main number and a small
//! graph. A card opens its resource's page.
//!
//! This page reads every field of the snapshot. Its own collector only reads
//! uptime and load average, for the System card; everything else repeats
//! what the other modules collected.

use super::{battery, network, Module, ResourcePage};
use crate::format;
use crate::widgets::page_frame::MISSES_BEFORE_BANNER;
use crate::widgets::rows::{set_bar, usage_bar};
use crate::widgets::{set_label, set_subtitle, text_row, Graph, Scale};
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::gpu::{GpuDevice, GpuSample};
use corewatch_core::system::SystemCollector;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use gtk::glib;
use std::cell::Cell;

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
    sync: None,
};

/// How the graph of the drives' speeds scales: no further in than 1 MiB/s.
const DISK_SCALE: Scale = Scale {
    floor: 1024.0 * 1024.0,
    round: format::speed_scale,
    text: |top| format::speed(top as u64),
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
            cpu: card("cpu", String::from("Processor"), "cw-processor-symbolic"),
            memory: card("memory", String::from("Memory"), "drive-multidisk-symbolic"),
            gpu: card("gpu", String::from("Graphics"), "cw-graphics-symbolic"),
            disk: card("disk", String::from("Disks"), "drive-harddisk-symbolic").scaled(DISK_SCALE),
            network: card(
                "network",
                String::from("Network"),
                "network-wireless-symbolic",
            )
            .scaled(network::SCALE),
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
                let row = text_row(&d.info.name);
                let bar = usage_bar(100);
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
            set_subtitle(row, &parts.join(" · "));
            let gpu = d.info.kind.is_gpu();
            bar.set_visible(gpu && d.usage().is_some());
            let what = format!("Load of {}", d.info.name);
            set_bar(bar, d.usage().unwrap_or(0.0), false, &what);
            let load = if gpu {
                super::gpu::load_text(d.load)
            } else {
                String::from("No monitoring data")
            };
            set_label(value, &load);
        }
    }

    /// The Pressure card: the resource tasks waited for most, and the card
    /// opens that resource's page.
    fn update_pressure(&self, s: &Snapshot) {
        let known = pressures(s);
        let Some(&(page, name, worst)) = worst(&known) else {
            self.pressure.show(None);
            return;
        };
        let value = if worst < 0.01 {
            String::from("None")
        } else {
            format!("{name} {}", format::percent(worst))
        };
        let detail = known
            .iter()
            .map(|(_, name, share)| format!("{name} {}", format::percent(*share)))
            .collect::<Vec<_>>()
            .join(" · ");
        self.pressure.show(Some((value, detail)));
        self.pressure.open_page(page, page_name(page));
    }

    fn update_gpu(&self, s: &Snapshot) {
        let Some(sample) = &s.gpu else {
            self.gpu.show(None);
            return;
        };
        // Every card was unplugged.
        let Some(g) = at_work(sample) else {
            self.gpu.hide();
            return;
        };
        // Like the GPU page: usage when the driver reports it, else the clock.
        let value = match (g.usage(), g.freq_mhz) {
            _ if g.asleep => String::from("Asleep"),
            (Some(usage), _) => format::percent(usage),
            // A stopped clock: the chip is at rest.
            (None, Some(0)) => String::from("Idle"),
            (None, Some(mhz)) => format!("{mhz} MHz"),
            // No load and no clock (nouveau): what it does report.
            (None, None) => g
                .temp_c
                .map(|t| format::celsius(t as f32))
                .unwrap_or_else(|| "—".to_owned()),
        };
        self.gpu.show(Some((value, g.info.name.clone())));
        // The page of the card shown, not the first one's.
        self.gpu
            .open_page(super::gpu::page_of(sample, &g.info.id), "Graphics");
    }
}

/// The card at work: on a hybrid laptop the discrete one sleeps most of the
/// time while the integrated one draws the screen.
fn at_work(gpu: &GpuSample) -> Option<&GpuDevice> {
    gpu.gpus()
        .find(|d| !d.asleep)
        .or_else(|| gpu.gpus().next())
        .or(gpu.devices.first())
}

/// How much of the time tasks waited for each resource: (its page, its
/// name, the share).
fn pressures(s: &Snapshot) -> Vec<(&'static str, &'static str, f32)> {
    let cpu = s.cpu.as_ref().and_then(|c| c.pressure);
    let memory = s.memory.as_ref().and_then(|m| m.pressure);
    let disk = s.disk.as_ref().and_then(|d| d.pressure);
    [
        ("cpu", "CPU", cpu),
        ("memory", "Memory", memory),
        ("disk", "I/O", disk),
    ]
    .into_iter()
    .filter_map(|(page, name, p)| Some((page, name, p?.some)))
    .collect()
}

fn worst<T, U>(known: &[(T, U, f32)]) -> Option<&(T, U, f32)> {
    known.iter().max_by(|a, b| a.2.total_cmp(&b.2))
}

fn page_name(page: &str) -> &'static str {
    match page {
        "memory" => "Memory",
        "disk" => "Disks",
        _ => "Processor",
    }
}

/// The load average per online core: at 1.0 every core had work waiting.
fn load_share(s: &Snapshot) -> Option<f32> {
    let cores = s.cpu.as_ref().map_or(1, |c| c.cores.len().max(1));
    Some((s.system.as_ref()?.load[0] / cores as f32).clamp(0.0, 1.0))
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

    fn record(&self, s: &Snapshot) {
        self.cpu.record(s.cpu.as_ref().map(|c| c.usage));
        self.memory
            .record(s.memory.as_ref().map(|m| m.used_fraction()));
        self.gpu
            .record(s.gpu.as_ref().and_then(at_work).map(|g| match g.asleep {
                true => 0.0,
                false => g.usage().or_else(|| g.freq_fraction()).unwrap_or(0.0),
            }));
        self.disk.record_pair(
            s.disk
                .as_ref()
                .map(|d| (sum(d, |d| d.read_bps), sum(d, |d| d.write_bps))),
        );
        self.network
            .record_pair(s.network.as_ref().map(|n| (n.rx_bps(), n.tx_bps())));
        self.system.record(load_share(s));
        self.pressure.record(worst(&pressures(s)).map(|p| p.2));
        self.battery.record(
            s.battery
                .as_ref()
                .and_then(|b| b.combined())
                .map(|b| b.capacity),
        );
    }

    fn update(&self, s: &Snapshot) {
        self.cpu.show(s.cpu.as_ref().map(|cpu| {
            let clock = cpu
                .max_freq_mhz()
                .map(|mhz| format!("{:.1} GHz", f64::from(mhz) / 1000.0));
            let temperature = s
                .sensors
                .as_ref()
                .and_then(|s| s.cpu_celsius())
                .map(format::celsius);
            let details: Vec<String> = clock.into_iter().chain(temperature).collect();
            (format::percent(cpu.usage), details.join(" · "))
        }));

        self.memory.show(s.memory.as_ref().map(|m| {
            (
                format::percent(m.used_fraction()),
                format!("{} of {}", format::size(m.used), format::size(m.total)),
            )
        }));

        self.update_gpus(s);
        self.update_gpu(s);

        self.disk.show(s.disk.as_ref().map(|d| {
            (
                format::speed(d.total_bps()),
                format!(
                    "Read {} · Write {}",
                    format::speed(sum(d, |d| d.read_bps)),
                    format::speed(sum(d, |d| d.write_bps))
                ),
            )
        }));

        self.network.show(s.network.as_ref().map(|n| {
            (
                format!("↓ {}", format::net_speed(n.rx_bps())),
                format!("↑ {}", format::net_speed(n.tx_bps())),
            )
        }));

        // The graph is the load, so the load is the big number.
        self.system.show(s.system.as_ref().map(|sys| {
            let mut details = vec![format!("Up {}", format::duration(sys.uptime_secs))];
            if let Some(p) = &s.processes {
                let n = p.processes.len();
                details.push(format!("{n} {}", format::plural(n, "process", "processes")));
            }
            (format!("Load {:.2}", sys.load[0]), details.join(" · "))
        }));

        self.update_pressure(s);

        match &s.battery {
            None => self.battery.show(None),
            Some(b) => match b.combined() {
                Some(b) => self.battery.show(Some((
                    format::percent(b.capacity),
                    battery::state_label(b.state),
                ))),
                // Taken out.
                None => self.battery.hide(),
            },
        }
    }

    fn has_data(&self, s: &Snapshot) -> bool {
        s.cpu.is_some() || s.memory.is_some()
    }

    fn summary(&self, _: &Snapshot) -> Option<String> {
        None
    }
}

/// One speed of every drive together.
fn sum(
    d: &corewatch_core::disk::DiskSample,
    f: fn(&corewatch_core::disk::DiskDevice) -> Option<u64>,
) -> u64 {
    d.disks.iter().filter_map(f).fold(0, u64::saturating_add)
}

/// A button showing one resource. Hidden until its data first arrives.
struct Card {
    button: gtk::Button,
    value: gtk::Label,
    detail: gtk::Label,
    graph: Graph,
    /// Snapshots in a row without this card's data.
    misses: Cell<u32>,
}

impl Card {
    fn new(cards: &gtk::FlowBox, page: &str, title: &str, icon: &str) -> Self {
        // The card is the button; the small graph inside is decoration.
        let graph = Graph::decorative(GRAPH_MAX);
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
            .visible(false)
            .build();
        // What it opens; its name is its title, and its numbers describe it.
        button.set_tooltip_text(Some(&format!(
            "Open {}",
            match page {
                "processes" => "Processes",
                _ => title,
            }
        )));
        button.update_property(&[gtk::accessible::Property::Label(title)]);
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
            misses: Cell::new(0),
        }
    }

    /// A card for speeds, whose graph finds its own top.
    fn scaled(self, scale: Scale) -> Self {
        self.graph.set_scale(scale);
        self
    }

    /// The page the card opens, and its name.
    fn open_page(&self, page: &str, name: &str) {
        let target = page.to_variant();
        if self.button.action_target_value().as_ref() != Some(&target) {
            self.button.set_action_target_value(Some(&target));
        }
        let tooltip = format!("Open {name}");
        if self.button.tooltip_text().as_deref() != Some(tooltip.as_str()) {
            self.button.set_tooltip_text(Some(&tooltip));
        }
    }

    /// Add to the graph; `None` when this snapshot lacks the card's data,
    /// which leaves a gap.
    fn record(&self, value: Option<f32>) {
        self.count(value.is_some());
        if let Some(value) = value {
            self.graph.push(value);
        }
    }

    fn record_pair(&self, values: Option<(u64, u64)>) {
        self.count(values.is_some());
        if let Some((a, b)) = values {
            self.graph.push_pair(a as f32, b as f32);
        }
    }

    fn count(&self, has_data: bool) {
        self.misses.set(if has_data {
            0
        } else {
            self.misses.get().saturating_add(1)
        });
    }

    /// Show the card with new numbers (the big one and the line under it).
    /// Without any for several snapshots, a card on screen says so instead
    /// of keeping its last ones.
    fn show(&self, text: Option<(String, String)>) {
        let (value, detail) = match text {
            Some(text) => text,
            None if self.misses.get() < MISSES_BEFORE_BANNER || !self.button.is_visible() => return,
            None => (String::from("—"), String::from("Unavailable")),
        };
        self.set_visible(true);
        if self.value.label() != value || self.detail.label() != detail {
            set_label(&self.value, &value);
            set_label(&self.detail, &detail);
            self.button
                .update_property(&[gtk::accessible::Property::Description(&format!(
                    "{value}, {detail}"
                ))]);
        }
    }

    /// There is nothing to show any more: the battery was taken out.
    fn hide(&self) {
        self.set_visible(false);
    }

    fn set_visible(&self, visible: bool) {
        if self.button.is_visible() != visible {
            self.button.set_visible(visible);
            // The FlowBox cell around it.
            if let Some(cell) = self.button.parent() {
                cell.set_visible(visible);
            }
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
