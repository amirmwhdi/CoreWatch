//! GPU page: one block per graphics card with its load graph, clocks,
//! video memory, temperature, power and fan, as far as its driver reports
//! them.

use super::{Module, ResourcePage};
use crate::format;
use crate::widgets::{Graph, SensorGroup};
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::gpu::{
    EngineClass, GpuCollector, GpuDevice, GpuInfo, GpuKind, Missing, PcieLink, Temp, Throttle,
};
use corewatch_core::sensors::Home;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use std::cell::RefCell;

fn collector(root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(GpuCollector::new(root)?))
}

fn page() -> Box<dyn ResourcePage> {
    Box::new(GpuPage::new())
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
};

struct GpuPage {
    sensors: SensorGroup,
    root: gtk::Widget,
    gpus_box: gtk::Box,
    /// One block per card, in sample order. Cards are found once at start,
    /// so the blocks are built once.
    blocks: RefCell<Vec<(String, GpuBlock)>>,
}

impl GpuPage {
    fn new() -> Self {
        let view = view::GpuView::new();
        let ui = view.imp();
        Self {
            gpus_box: ui.gpus_box.get(),
            blocks: RefCell::default(),
            sensors: SensorGroup::new(ui.sensors_group.get(), Home::Gpu),
            root: view.upcast(),
        }
    }
}

impl ResourcePage for GpuPage {
    fn id(&self) -> &'static str {
        "gpu"
    }

    fn title(&self) -> String {
        String::from("Graphics")
    }

    fn icon_name(&self) -> &'static str {
        "video-display-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn update(&self, snapshot: &Snapshot) {
        self.sensors.update(snapshot.sensors.as_ref());
        let Some(gpu) = &snapshot.gpu else { return };
        let mut blocks = self.blocks.borrow_mut();
        let same = blocks.len() == gpu.devices.len()
            && blocks
                .iter()
                .zip(&gpu.devices)
                .all(|((id, _), d)| id == &d.info.id);
        if !same {
            for (_, block) in blocks.drain(..) {
                self.gpus_box.remove(&block.container);
            }
            for device in &gpu.devices {
                let block = GpuBlock::new(device);
                self.gpus_box.append(&block.container);
                blocks.push((device.info.id.clone(), block));
            }
        }
        for ((_, block), device) in blocks.iter().zip(&gpu.devices) {
            block.update(device);
        }
    }

    fn has_data(&self, snapshot: &Snapshot) -> bool {
        snapshot.gpu.is_some()
    }

    fn summary(&self, snapshot: &Snapshot) -> Option<String> {
        let gpu = snapshot.gpu.as_ref()?;
        if let Some(usage) = gpu.max_usage() {
            return Some(format::percent(usage));
        }
        let first = gpu.gpus().next().or(gpu.devices.first())?;
        if first.asleep {
            return Some(String::from("Asleep"));
        }
        first.freq_mhz.map(mhz)
    }
}

/// Heading, graph and value rows of one card. Rows the driver has no value
/// for stay hidden.
struct GpuBlock {
    container: gtk::Box,
    /// The card's name; NVML can give a better one after the first tick.
    title: gtk::Label,
    graph: Graph,
    status: adw::ActionRow,
    usage: adw::ActionRow,
    clock: adw::ActionRow,
    mem_clock: adw::ActionRow,
    vram: adw::ActionRow,
    vram_bar: gtk::LevelBar,
    gtt: adw::ActionRow,
    memory_busy: adw::ActionRow,
    engines: adw::ActionRow,
    temp: adw::ActionRow,
    power: adw::ActionRow,
    fan: adw::ActionRow,
    voltage: adw::ActionRow,
    throttle: adw::ActionRow,
    pcie: adw::ActionRow,
    driver: adw::ActionRow,
    firmware: adw::ActionRow,
    board: adw::ActionRow,
}

impl GpuBlock {
    fn new(device: &GpuDevice) -> Self {
        let title = gtk::Label::builder()
            .label(device.info.name.as_str())
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["heading"])
            .build();
        let driver = device
            .info
            .driver
            .clone()
            .unwrap_or_else(|| String::from("Unknown"));
        let description = gtk::Label::builder()
            .label(format::fmt(
                // e.g. "Discrete · Driver amdgpu · 0000:01:00.0"
                "{kind} · Driver {driver} · {id}",
                &[
                    ("kind", &kind_label(device.info.kind)),
                    ("driver", &driver),
                    ("id", &device.info.id),
                ],
            ))
            .xalign(0.0)
            .selectable(true)
            .css_classes(["dim-label", "caption"])
            .build();
        let header = gtk::Box::new(gtk::Orientation::Vertical, 2);
        header.append(&title);
        header.append(&description);

        let graph = Graph::new(140);
        graph.update_property(&[gtk::accessible::Property::Label(&format::fmt(
            "Load of {model}",
            &[("model", &device.info.name)],
        ))]);

        let rows = adw::PreferencesGroup::new();
        let row = |title: &str| {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle("…")
                .subtitle_selectable(true)
                .visible(false)
                .build();
            rows.add(&row);
            row
        };
        let status = row("Status");
        status.set_subtitle("Asleep to save power; values show when it wakes");
        let usage = row("Load");
        let clock = row("Clock Speed");
        let mem_clock = row("Memory Clock");
        let vram = row("Memory (VRAM)");
        let vram_bar = gtk::LevelBar::builder()
            .width_request(120)
            .valign(gtk::Align::Center)
            .build();
        vram.add_suffix(&vram_bar);
        let gtt = row("Shared Memory (GTT)");
        let memory_busy = row("Memory Controller");
        let engines = row("Engines");
        let temp = row("Temperature");
        let power = row("Power");
        let fan = row("Fan");
        let voltage = row("Core Voltage");
        let throttle = row("Slowing Down");
        let pcie = row("PCIe Link");
        let driver = row("Driver");
        let firmware = row("VBIOS");
        let board = row("Board");

        let container = gtk::Box::new(gtk::Orientation::Vertical, 12);
        container.append(&header);
        container.append(&graph);
        container.append(&rows);
        Self {
            container,
            title,
            graph,
            status,
            usage,
            clock,
            mem_clock,
            vram,
            vram_bar,
            gtt,
            memory_busy,
            engines,
            temp,
            power,
            fan,
            voltage,
            throttle,
            pcie,
            driver,
            firmware,
            board,
        }
    }

    fn update(&self, d: &GpuDevice) {
        if self.title.label() != d.info.name.as_str() {
            self.title.set_label(&d.info.name);
            self.graph
                .update_property(&[gtk::accessible::Property::Label(&format::fmt(
                    "Load of {model}",
                    &[("model", &d.info.name)],
                ))]);
        }
        // Load when the driver reports it; nouveau and older Intel chips
        // without RC6 report only the clock, so the graph shows the clock's
        // share of its maximum there.
        let graph_value = match d.load {
            _ if d.asleep => Some(0.0),
            Err(Missing::Resting) => Some(0.0),
            Ok(load) => Some(load),
            Err(Missing::Measuring) => None,
            Err(_) => d.freq_fraction(),
        };
        if let Some(value) = graph_value {
            self.graph.push(value);
        }
        self.status.set_visible(d.asleep);

        set(
            &self.usage,
            (!d.asleep && d.info.kind.is_gpu()).then(|| load_text(d.load)),
        );
        set(&self.clock, pair(d.freq_mhz, d.max_freq_mhz, mhz));
        set(
            &self.mem_clock,
            pair(d.mem_freq_mhz, d.mem_max_freq_mhz, mhz),
        );
        let vram = match (d.vram_used, d.vram_total) {
            (Some(used), Some(total)) => Some(format::fmt(
                "{used} of {total}",
                &[
                    ("used", &format::size(used)),
                    ("total", &format::size(total)),
                ],
            )),
            _ => None,
        };
        set(&self.vram, vram);
        self.vram_bar
            .set_value(f64::from(d.vram_fraction().unwrap_or(0.0)));
        set(
            &self.gtt,
            d.gtt_used.map(|used| {
                let total = d.info.specs.as_ref().and_then(|s| s.gtt_total);
                match total {
                    Some(total) => format::fmt(
                        "{used} of {total}",
                        &[
                            ("used", &format::size(used)),
                            ("total", &format::size(total)),
                        ],
                    ),
                    None => format::size(used),
                }
            }),
        );
        set(&self.memory_busy, d.memory_busy.map(format::percent));
        set(&self.engines, engines_text(&d.engines));
        set(&self.temp, temps_text(&d.temps));
        set(&self.power, power_text(d));
        set(&self.fan, fans_text(d));
        set(
            &self.voltage,
            d.voltage_mv.map(|mv| {
                format::fmt(
                    "{volts} V",
                    &[("volts", &format!("{:.3}", mv as f32 / 1000.0))],
                )
            }),
        );
        set(&self.throttle, d.throttle.as_deref().map(throttle_text));
        set(
            &self.pcie,
            d.pcie.map(|now| {
                let max = d.info.specs.as_ref().and_then(|s| s.pcie_max);
                match max {
                    Some(max) if max != now => format::fmt(
                        // the link now and at most, e.g. "Gen 3 x8 of Gen 4 x16"
                        "{now} of {max}",
                        &[("now", &link_text(now)), ("max", &link_text(max))],
                    ),
                    _ => link_text(now),
                }
            }),
        );
        set_specs(self, &d.info);
    }
}

/// The rows of what a card tells once: driver, VBIOS, board.
fn set_specs(block: &GpuBlock, info: &GpuInfo) {
    let specs = info.specs.as_ref();
    set(
        &block.driver,
        info.driver.as_ref().map(
            |driver| match specs.and_then(|s| s.driver_version.as_ref()) {
                Some(version) => format::fmt(
                    "{driver}, {version}",
                    &[("driver", driver), ("version", version)],
                ),
                None => driver.clone(),
            },
        ),
    );
    set(&block.firmware, specs.and_then(|s| s.firmware.clone()));
    let ids = [info.pci_ids.as_deref(), info.board_ids.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    set(
        &block.board,
        match (&info.board_vendor, ids.is_empty()) {
            (Some(vendor), false) => Some(format::fmt(
                "{vendor} · {ids}",
                &[("vendor", vendor), ("ids", &ids)],
            )),
            (Some(vendor), true) => Some(vendor.clone()),
            (None, false) => Some(ids),
            (None, true) => None,
        },
    );
}

/// "Edge 61 °C (limit 100 °C) · Junction 75 °C (limit 110 °C)".
fn temps_text(temps: &[Temp]) -> Option<String> {
    if temps.is_empty() {
        return None;
    }
    let one = |t: &Temp| {
        let value = format::celsius(t.celsius);
        let value = match t.crit {
            Some(crit) => format::fmt(
                // a temperature and where the card slows down, e.g. "75 °C (limit 110 °C)"
                "{value} (limit {limit})",
                &[("value", &value), ("limit", &format::celsius(crit))],
            ),
            None => value,
        };
        match sensor_name(&t.label) {
            Some(name) => format::fmt("{name} {value}", &[("name", &name), ("value", &value)]),
            None => value,
        }
    };
    Some(temps.iter().map(one).collect::<Vec<_>>().join(" · "))
}

/// The drivers' names of sensors, in words.
fn sensor_name(label: &str) -> Option<String> {
    Some(match label {
        "" => return None,
        "edge" => String::from("Edge"),
        "junction" => String::from("Junction"),
        "mem" | "vram" => String::from("Memory"),
        "pkg" => String::from("Package"),
        "mctrl" => String::from("Memory controller"),
        "pcie" => String::from("PCIe"),
        other => other.to_owned(),
    })
}

fn power_text(d: &GpuDevice) -> Option<String> {
    if d.power_needs_root {
        return Some(String::from("Needs administrator rights"));
    }
    let now = pair(d.power_w, d.power_cap_w, watts)?;
    let range = d.info.specs.as_ref().and_then(|s| s.power_limit_range);
    Some(match range {
        Some((min, max)) => format::fmt(
            // power, its limit, and the range the limit can be set in
            "{now} (limit can be {min} to {max})",
            &[("now", &now), ("min", &watts(min)), ("max", &watts(max))],
        ),
        None => now,
    })
}

/// Every fan: "1480 RPM · 38%", several separated by commas.
fn fans_text(d: &GpuDevice) -> Option<String> {
    if d.fans.is_empty() {
        return None;
    }
    let one = |f: &corewatch_core::gpu::Fan| {
        let parts: Vec<String> = [f.rpm.map(rpm), f.percent.map(format::percent)]
            .into_iter()
            .flatten()
            .collect();
        parts.join(" · ")
    };
    Some(d.fans.iter().map(one).collect::<Vec<_>>().join(", "))
}

fn engines_text(engines: &[(EngineClass, f32)]) -> Option<String> {
    if engines.is_empty() {
        return None;
    }
    let list: Vec<String> = engines
        .iter()
        .map(|(class, share)| {
            format::fmt(
                "{engine} {share}",
                &[
                    ("engine", &engine_name(class)),
                    ("share", &format::percent(*share)),
                ],
            )
        })
        .collect();
    Some(list.join(" · "))
}

pub fn engine_name(class: &EngineClass) -> String {
    match class {
        EngineClass::Render3d => String::from("3D"),
        EngineClass::Compute => String::from("Compute"),
        EngineClass::Video => String::from("Video"),
        EngineClass::VideoDecode => String::from("Video decode"),
        EngineClass::VideoEncode => String::from("Video encode"),
        EngineClass::VideoEnhance => String::from("Video enhance"),
        EngineClass::Copy => String::from("Copy"),
        EngineClass::Other(name) => name.clone(),
    }
}

fn throttle_text(reasons: &[Throttle]) -> String {
    if reasons.is_empty() {
        return String::from("No");
    }
    let words: Vec<String> = reasons
        .iter()
        .map(|r| match r {
            Throttle::Thermal => String::from("Too hot"),
            Throttle::PowerLimit => String::from("At its power limit"),
            Throttle::Hardware => String::from("Hardware slowdown"),
            Throttle::Other => String::from("Other limit"),
        })
        .collect();
    words.join(", ")
}

/// "Gen 4 x16".
fn link_text(link: PcieLink) -> String {
    format::fmt(
        "Gen {generation} x{width}",
        &[("generation", &link.generation), ("width", &link.width)],
    )
}

/// The load, or why it is not known.
fn load_text(load: Result<f32, Missing>) -> String {
    match load {
        Ok(load) => format::percent(load),
        Err(Missing::Measuring) => "…".to_owned(),
        Err(Missing::Asleep) => String::from("Asleep"),
        Err(Missing::Resting) => String::from("Idle, left alone so it can sleep"),
        Err(Missing::Resetting) => String::from("The card is resetting"),
        Err(Missing::NeedsLibrary) => String::from("Needs NVIDIA's management library (NVML)"),
        Err(Missing::NeedsRestart) => String::from("Restart needed after a driver update"),
        Err(Missing::NeedsRoot) => String::from("Needs administrator rights"),
        Err(Missing::NotSupported) => String::from("Not reported by this driver"),
    }
}

fn kind_label(kind: GpuKind) -> String {
    match kind {
        GpuKind::Discrete => String::from("Discrete"),
        GpuKind::Integrated => String::from("Integrated"),
        GpuKind::Virtual => String::from("Virtual"),
        GpuKind::DisplayOnly => String::from("Display only"),
    }
}

/// Show `row` with `text`, or hide it when there is none.
fn set(row: &adw::ActionRow, text: Option<String>) {
    row.set_visible(text.is_some());
    if let Some(text) = text {
        if row.subtitle().as_deref() != Some(text.as_str()) {
            row.set_subtitle(&text);
        }
    }
}

/// "1150 MHz / 1366 MHz", or just the current value without a maximum.
fn pair<T: Copy>(now: Option<T>, max: Option<T>, fmt: fn(T) -> String) -> Option<String> {
    let now = now?;
    Some(match max {
        Some(max) => format::fmt(
            // a current value and its maximum, e.g. "1150 MHz / 1366 MHz"
            "{now} / {max}",
            &[("now", &fmt(now)), ("max", &fmt(max))],
        ),
        None => fmt(now),
    })
}

fn mhz(value: u32) -> String {
    format::fmt("{cur} MHz", &[("cur", &value)])
}

fn watts(value: f32) -> String {
    // power in watts, e.g. "98 W"
    format::fmt("{value} W", &[("value", &format!("{value:.0}"))])
}

fn rpm(value: u32) -> String {
    crate::widgets::sensor_group::rpm(value)
}

/// The `CwGpuPage` template from `data/ui/stable/gpu-page.blp`.
mod view {
    use adw::subclass::prelude::*;
    use gtk::{glib, CompositeTemplate, TemplateChild};

    mod imp {
        use super::*;

        #[derive(Default, CompositeTemplate)]
        #[template(resource = "/io/github/amirmwhdi/Corewatch/ui/gpu-page.ui")]
        pub struct GpuView {
            #[template_child]
            pub sensors_group: TemplateChild<adw::PreferencesGroup>,
            #[template_child]
            pub gpus_box: TemplateChild<gtk::Box>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for GpuView {
            const NAME: &'static str = "CwGpuPage";
            type Type = super::GpuView;
            type ParentType = adw::Bin;

            fn class_init(klass: &mut Self::Class) {
                klass.bind_template();
            }

            fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
                obj.init_template();
            }
        }

        impl ObjectImpl for GpuView {}
        impl WidgetImpl for GpuView {}
        impl BinImpl for GpuView {}
    }

    glib::wrapper! {
        pub struct GpuView(ObjectSubclass<imp::GpuView>)
            @extends adw::Bin, gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl GpuView {
        pub fn new() -> Self {
            glib::Object::builder().build()
        }
    }
}
