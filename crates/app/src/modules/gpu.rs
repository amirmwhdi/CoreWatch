//! Graphics pages: one per graphics card, in the sidebar under the card's
//! name (just "Graphics" with a single card).
//!
//! A page shows, from the top: warnings, the card's state when it sleeps or
//! rests, four tiles (load, memory, the sensor closest to its limit,
//! power), the load graph, the engines, memory and clocks, temperatures,
//! power and fans, the processes on the card, and what the card tells once
//! (its specifications). A value the card never reports is left out; one it
//! has but cannot give now says why.

use super::{Module, ResourcePage};
use crate::format;
use crate::widgets::{Graph, SensorGroup};
use adw::prelude::*;
use corewatch_core::gpu::{
    EngineClass, GpuCollector, GpuDevice, GpuInfo, GpuKind, GpuSample, Missing, PcieLink, Temp,
    Throttle,
};
use corewatch_core::process::gpu::CardUsage;
use corewatch_core::process::GpuAccess;
use corewatch_core::sensors::Home;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::{Duration, Instant};

fn collector(root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(GpuCollector::new(root)?))
}

/// A page for one card: the first real GPU, used when the cards cannot be
/// listed ahead.
fn page() -> Box<dyn ResourcePage> {
    Box::new(GpuPage::new("gpu", String::from("Graphics"), None, true))
}

/// One page per real GPU found at start (virtual and display-only devices
/// are listed on the overview); a single "Graphics" page when there is one
/// or none.
fn pages(root: &SysRoot) -> Vec<Box<dyn ResourcePage>> {
    let cards: Vec<_> = GpuCollector::new(root)
        .map(|c| c.cards())
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.kind.is_gpu())
        .collect();
    if cards.len() < 2 {
        return vec![page()];
    }
    // The first keeps the plain id, so a saved start page still works.
    // Eight cards get a page each; more are on the overview.
    cards
        .iter()
        .zip(PAGE_IDS)
        .enumerate()
        .map(|(i, (card, id))| {
            let page: Box<dyn ResourcePage> = Box::new(GpuPage::new(
                id,
                short_name(&card.name),
                Some(card.id.clone()),
                i == 0,
            ));
            page
        })
        .collect()
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: Some(pages),
};

/// Page ids of the graphics pages, in the order of the real GPUs.
const PAGE_IDS: [&str; 8] = [
    "gpu", "gpu-1", "gpu-2", "gpu-3", "gpu-4", "gpu-5", "gpu-6", "gpu-7",
];

/// The page that shows card `id`: its place among the real GPUs, as
/// [`pages`] made them (a single "gpu" page for one card).
pub fn page_of(gpu: &GpuSample, id: &str) -> &'static str {
    let gpus: Vec<&GpuDevice> = gpu.gpus().collect();
    if gpus.len() < 2 {
        return PAGE_IDS[0];
    }
    let index = gpus.iter().position(|d| d.info.id == id).unwrap_or(0);
    PAGE_IDS.get(index).copied().unwrap_or(PAGE_IDS[0])
}

/// A card's name without its maker's words: "RTX 4060 Laptop GPU",
/// "Radeon RX 7800 XT", "UHD Graphics 770".
pub fn short_name(name: &str) -> String {
    let mut words: Vec<&str> = name.split_whitespace().collect();
    while words
        .first()
        .is_some_and(|w| matches!(*w, "NVIDIA" | "AMD" | "Intel" | "GeForce" | "Corporation"))
        && words.len() > 2
    {
        words.remove(0);
    }
    words.join(" ")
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

/// The kind of card, for its badge and the overview.
pub fn kind_label(kind: GpuKind) -> String {
    match kind {
        GpuKind::Discrete => String::from("Discrete"),
        GpuKind::Integrated => String::from("Integrated"),
        GpuKind::Virtual => String::from("Virtual"),
        GpuKind::DisplayOnly => String::from("Display only"),
    }
}

/// The load, or why it is not known.
pub fn load_text(load: Result<f32, Missing>) -> String {
    match load {
        Ok(load) => format::percent(load),
        Err(Missing::Measuring) => "…".to_owned(),
        Err(Missing::Asleep) => String::from("Asleep"),
        Err(Missing::Resting) => String::from("Idle"),
        Err(Missing::Resetting) => String::from("Resetting"),
        Err(Missing::NeedsLibrary) => String::from("Needs NVML"),
        Err(Missing::NeedsRestart) => String::from("Restart needed"),
        Err(Missing::NeedsRoot) => String::from("Needs administrator rights"),
        Err(Missing::NotSupported) => String::from("Not reported by this driver"),
    }
}

/// NVIDIA's driver version from the loaded module (`550.120`), for the
/// Flatpak GL extension's name (`nvidia-550-120`).
fn nvidia_version() -> Option<String> {
    std::fs::read_to_string("/sys/module/nvidia/version")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

/// The longer explanation of a missing load, for the state panel: why the
/// driver gives none, and what would give it.
fn missing_text(missing: Missing, driver: Option<&str>) -> Option<(String, String)> {
    let pair = |a: &str, b: &str| Some((a.to_owned(), b.to_owned()));
    let flatpak = std::path::Path::new("/.flatpak-info").exists();
    match missing {
        Missing::NeedsLibrary if flatpak => {
            let ext = nvidia_version().map_or_else(
                || String::from("org.freedesktop.Platform.GL.nvidia-<driver version>"),
                |v| format!("org.freedesktop.Platform.GL.nvidia-{}", v.replace('.', "-")),
            );
            Some((
                String::from("NVIDIA's management library (NVML) is missing"),
                format::fmt(
                    // the Flatpak extension that carries NVIDIA's library
                    "The Flatpak gets it from the NVIDIA GL extension of the driver \
                     that runs: flatpak install flathub {ext}",
                    &[("ext", &ext)],
                ),
            ))
        }
        Missing::NotSupported => match driver {
            Some("nouveau") => pair(
                "The open nouveau driver reports no load",
                "It does not read NVIDIA cards' counters. NVIDIA's own driver does, \
                 and Corewatch reads it through NVML.",
            ),
            Some("radeon") => pair(
                "The older radeon driver reports no load",
                "Radeon HD 7000 and R7/R9 200 cards (GCN 1 and 2) can run on amdgpu, \
                 which reports it: boot with radeon.si_support=0 amdgpu.si_support=1 \
                 (or the cik_ variants).",
            ),
            Some("i915") => pair(
                "The driver reports no idle time",
                "Its power saving (RC6) is off, as in virtual machines: the load comes \
                 from the processes' use instead.",
            ),
            _ => None,
        },
        Missing::Asleep => pair(
            "Asleep, saving power",
            "Corewatch does not wake it. Live values return when an app uses it.",
        ),
        Missing::Resting => pair(
            "Idle, left alone so it can sleep",
            "Reading the card keeps it awake, so it is not read while it is idle.",
        ),
        Missing::Resetting => pair(
            "The card is resetting",
            "Values return when the driver has it back.",
        ),
        Missing::NeedsLibrary => pair(
            "NVIDIA's management library (NVML) is missing",
            "It comes with NVIDIA's driver; in Flatpak, with the NVIDIA GL extension.",
        ),
        Missing::NeedsRestart => pair(
            "Restart needed after a driver update",
            "The new NVIDIA driver is installed but the old one still runs.",
        ),
        _ => None,
    }
}

struct GpuPage {
    id: &'static str,
    title: String,
    /// The card this page shows; `None`: the first real GPU.
    card: Option<String>,
    root: gtk::Widget,
    sensors: Option<SensorGroup>,
    view: CardView,
    /// When the card was last seen awake, for the sleeping state.
    last_awake: Cell<Option<Instant>>,
    /// Since when the card has been slowing down, for the warning.
    slowing_since: Cell<Option<Instant>>,
}

impl GpuPage {
    fn new(id: &'static str, title: String, card: Option<String>, sensors: bool) -> Self {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .css_classes(["cw-page"])
            .build();
        let view = CardView::new(&content);
        let sensors = sensors.then(|| {
            let group = adw::PreferencesGroup::builder()
                .title("Sensors")
                .visible(false)
                .build();
            content.append(&group);
            SensorGroup::new(group, Home::Gpu)
        });
        let clamp = adw::Clamp::builder()
            .maximum_size(1000)
            .child(&content)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();
        // The processes on the card need the process list scanned.
        scroll.connect_map(|_| super::processes::watch(true));
        scroll.connect_unmap(|_| super::processes::watch(false));
        Self {
            id,
            title,
            card,
            root: scroll.upcast(),
            sensors,
            view,
            last_awake: Cell::new(None),
            slowing_since: Cell::new(None),
        }
    }

    fn device<'a>(&self, gpu: &'a GpuSample) -> Option<&'a GpuDevice> {
        match &self.card {
            Some(id) => gpu.devices.iter().find(|d| &d.info.id == id),
            None => gpu.gpus().next().or(gpu.devices.first()),
        }
    }
}

impl ResourcePage for GpuPage {
    fn id(&self) -> &'static str {
        self.id
    }

    fn title(&self) -> String {
        self.title.clone()
    }

    fn icon_name(&self) -> &'static str {
        "video-display-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn update(&self, snapshot: &Snapshot) {
        if let Some(sensors) = &self.sensors {
            sensors.update(snapshot.sensors.as_ref());
        }
        let Some(gpu) = &snapshot.gpu else { return };
        let Some(device) = self.device(gpu) else {
            self.view.gone();
            return;
        };
        let now = Instant::now();
        if !device.asleep {
            self.last_awake.set(Some(now));
        }
        let slowing = device.throttle.as_ref().is_some_and(|t| {
            t.iter().any(|r| {
                matches!(
                    r,
                    Throttle::Thermal | Throttle::PowerLimit | Throttle::Hardware
                )
            })
        });
        if !slowing {
            self.slowing_since.set(None);
        } else if self.slowing_since.get().is_none() {
            self.slowing_since.set(Some(now));
        }
        let processes = processes_on(snapshot, &device.info.id);
        self.view.update(
            device,
            &processes,
            snapshot.processes.as_ref().map(|p| p.gpu_access),
            self.last_awake.get(),
            self.slowing_since.get(),
        );
    }

    fn has_data(&self, snapshot: &Snapshot) -> bool {
        snapshot.gpu.is_some()
    }

    fn summary(&self, snapshot: &Snapshot) -> Option<String> {
        let gpu = snapshot.gpu.as_ref()?;
        let device = self.device(gpu)?;
        Some(
            match (
                device.load,
                own_load(&processes_on(snapshot, &device.info.id)),
            ) {
                (Ok(load), _) => format::percent(load),
                (Err(Missing::NotSupported), Some(load)) => format::percent(load),
                (Err(Missing::Asleep), _) => String::from("Asleep"),
                (Err(Missing::Resting), _) => String::from("Idle"),
                _ => device.freq_mhz.map(mhz).unwrap_or_else(|| "—".to_owned()),
            },
        )
    }
}

/// One process on this card.
struct OnCard {
    pid: u32,
    name: String,
    usage: CardUsage,
}

/// The processes on card `id`: from their DRM files (the user's own) and
/// NVML (everyone's, NVIDIA's driver). A process both report keeps the
/// busier reading.
fn processes_on(snapshot: &Snapshot, id: &str) -> Vec<OnCard> {
    let names: HashMap<u32, &str> = snapshot
        .processes
        .as_ref()
        .map(|p| p.processes.iter().map(|i| (i.pid, &*i.name)).collect())
        .unwrap_or_default();
    let mut list: Vec<OnCard> = Vec::new();
    let mut add = |pid: u32, usage: &CardUsage| {
        if usage.card.as_deref() != Some(id) {
            return;
        }
        match list.iter_mut().find(|p| p.pid == pid) {
            Some(p) if p.usage.busy() >= usage.busy() => {
                p.usage.memory = p.usage.memory.or(usage.memory);
            }
            Some(p) => p.usage = usage.clone(),
            None => list.push(OnCard {
                pid,
                name: names
                    .get(&pid)
                    .map_or_else(|| pid.to_string(), |n| n.to_string()),
                usage: usage.clone(),
            }),
        }
    };
    if let Some(p) = &snapshot.processes {
        for info in p.processes.iter() {
            for usage in &info.gpu_cards {
                add(info.pid, usage);
            }
        }
    }
    if let Some(g) = &snapshot.gpu {
        for (pid, usage) in &g.processes {
            add(*pid, usage);
        }
    }
    list.retain(|p| p.usage.busy() > 0.0 || p.usage.memory.is_some_and(|m| m > 0));
    list.sort_by(|a, b| {
        b.usage
            .busy()
            .total_cmp(&a.usage.busy())
            .then(b.usage.memory.cmp(&a.usage.memory))
    });
    list
}

/// Busy share per kind of engine, summed over the processes.
fn engines_of(processes: &[OnCard]) -> Vec<(EngineClass, f32)> {
    let mut sum: Vec<(EngineClass, f32)> = Vec::new();
    for p in processes {
        for (class, share) in &p.usage.engines {
            match sum.iter_mut().find(|(c, _)| c == class) {
                Some((_, s)) => *s = (*s + share).min(1.0),
                None => sum.push((class.clone(), *share)),
            }
        }
    }
    sum.sort_by(|a, b| a.0.cmp(&b.0));
    sum
}

/// The card's load from what the processes did, for drivers without a
/// load of their own (ARM): their busiest kind of engine.
fn own_load(processes: &[OnCard]) -> Option<f32> {
    let engines = engines_of(processes);
    (!engines.is_empty()).then(|| engines.iter().map(|(_, s)| *s).fold(0.0, f32::max))
}

/// A row with a value on its right; hidden while there is none.
#[derive(Clone)]
struct ValueRow {
    row: adw::ActionRow,
    value: gtk::Label,
}

impl ValueRow {
    fn new(group: &adw::PreferencesGroup, title: &str) -> Self {
        let row = adw::ActionRow::builder()
            .title(title)
            .visible(false)
            .build();
        let value = gtk::Label::builder()
            .selectable(true)
            .xalign(1.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "numeric"])
            .build();
        row.add_suffix(&value);
        group.add(&row);
        Self { row, value }
    }

    /// The group the row is in.
    fn group(&self) -> adw::PreferencesGroup {
        self.row
            .ancestor(adw::PreferencesGroup::static_type())
            .and_downcast()
            .unwrap_or_default()
    }

    fn set(&self, text: Option<String>) {
        self.row.set_visible(text.is_some());
        if let Some(text) = text {
            if self.value.label() != text.as_str() {
                self.value.set_label(&text);
            }
        }
    }
}

/// A tile: caption, big value, small detail.
struct Tile {
    tile: gtk::Box,
    value: gtk::Label,
    detail: gtk::Label,
}

impl Tile {
    fn new(flow: &gtk::FlowBox, caption: &str) -> Self {
        let caption = gtk::Label::builder()
            .label(caption)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        let value = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["cw-value", "numeric"])
            .build();
        let detail = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        let tile = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .css_classes(["card", "cw-card"])
            .build();
        tile.append(&caption);
        tile.append(&value);
        tile.append(&detail);
        flow.append(&tile);
        Self {
            tile,
            value,
            detail,
        }
    }

    /// Show or hide the tile with its place in the grid.
    fn show(&self, visible: bool) {
        show_in_flow(self.tile.upcast_ref(), visible);
    }

    fn set(&self, value: &str, detail: &str) {
        self.show(true);
        if self.value.label() != value {
            self.value.set_label(value);
        }
        if self.detail.label() != detail {
            self.detail.set_label(detail);
        }
        self.detail.set_visible(!detail.is_empty());
    }
}

/// Every widget of a card's page.
struct CardView {
    warnings: gtk::Box,
    warning_texts: RefCell<Vec<String>>,
    title: gtk::Label,
    badge: gtk::Label,
    subtitle: gtk::Label,
    state: adw::PreferencesGroup,
    state_row: adw::ActionRow,
    awake_rows: RefCell<Vec<adw::ActionRow>>,
    monitored: gtk::Box,
    load: Tile,
    memory: Tile,
    hottest: Tile,
    power: Tile,
    graph: Graph,
    engines: adw::PreferencesGroup,
    engine_rows: RefCell<Vec<(EngineClass, adw::ActionRow, gtk::LevelBar)>>,
    vram: ValueRow,
    gtt: ValueRow,
    memory_busy: ValueRow,
    clock: ValueRow,
    mem_clock: ValueRow,
    temps: adw::PreferencesGroup,
    temp_rows: RefCell<Vec<(String, ValueRow)>>,
    slowing: ValueRow,
    power_now: ValueRow,
    power_limit: ValueRow,
    energy: ValueRow,
    fans: ValueRow,
    voltage: ValueRow,
    perf_state: ValueRow,
    pcie: ValueRow,
    pcie_traffic: ValueRow,
    processes: adw::PreferencesGroup,
    process_rows: RefCell<Vec<adw::ActionRow>>,
    specs: adw::ExpanderRow,
    spec_rows: SpecRows,
}

struct SpecRows {
    model: adw::ActionRow,
    board: adw::ActionRow,
    driver: adw::ActionRow,
    firmware: adw::ActionRow,
    gtt: adw::ActionRow,
    pcie: adw::ActionRow,
    ids: adw::ActionRow,
    displays: adw::ActionRow,
    power_range: adw::ActionRow,
    fans: adw::ActionRow,
    mig: adw::ActionRow,
}

impl CardView {
    fn new(content: &gtk::Box) -> Self {
        let warnings = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.append(&warnings);

        let title = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["title-2"])
            .build();
        let badge = gtk::Label::builder()
            .valign(gtk::Align::Center)
            .css_classes(["caption-heading", "cw-badge"])
            .build();
        let heading = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        heading.append(&title);
        heading.append(&badge);
        let subtitle = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["dim-label"])
            .build();
        let header = gtk::Box::new(gtk::Orientation::Vertical, 4);
        header.append(&heading);
        header.append(&subtitle);
        content.append(&header);

        // Asleep, resting, kept awake: the card's state and why.
        let state = adw::PreferencesGroup::builder().visible(false).build();
        let state_row = adw::ActionRow::builder()
            .title_lines(2)
            .subtitle_lines(3)
            .build();
        state.add(&state_row);
        content.append(&state);

        // Everything below is for cards that are monitored at all.
        let monitored = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.append(&monitored);
        let flow = || {
            gtk::FlowBox::builder()
                .homogeneous(true)
                .min_children_per_line(1)
                .max_children_per_line(4)
                .column_spacing(12)
                .row_spacing(12)
                .selection_mode(gtk::SelectionMode::None)
                .build()
        };
        let tiles = flow();
        tiles.set_min_children_per_line(2);
        let load = Tile::new(&tiles, "Load");
        let memory = Tile::new(&tiles, "Video memory");
        let hottest = Tile::new(&tiles, "Temperature");
        let power = Tile::new(&tiles, "Power");
        monitored.append(&tiles);

        let graph = Graph::new(140);
        monitored.append(&graph);

        let engines = adw::PreferencesGroup::builder().title("Engines").build();
        monitored.append(&engines);

        let groups = flow();
        groups.set_max_children_per_line(3);
        let group = |title: &str| {
            let g = adw::PreferencesGroup::builder().title(title).build();
            groups.append(&g);
            g
        };
        let mem_group = group("Memory and Clocks");
        let vram = ValueRow::new(&mem_group, "Video memory");
        let gtt = ValueRow::new(&mem_group, "Shared memory (GTT)");
        let memory_busy = ValueRow::new(&mem_group, "Memory controller");
        let clock = ValueRow::new(&mem_group, "Core clock");
        let mem_clock = ValueRow::new(&mem_group, "Memory clock");
        let temps = group("Temperatures");
        let slowing = ValueRow::new(&temps, "Slowing down");
        let power_group = group("Power and Fans");
        let power_now = ValueRow::new(&power_group, "Power");
        let power_limit = ValueRow::new(&power_group, "Power limit");
        let energy = ValueRow::new(&power_group, "Energy used");
        let fans = ValueRow::new(&power_group, "Fans");
        let voltage = ValueRow::new(&power_group, "Core voltage");
        let perf_state = ValueRow::new(&power_group, "Performance state");
        let pcie = ValueRow::new(&power_group, "PCIe link");
        let pcie_traffic = ValueRow::new(&power_group, "PCIe traffic");
        monitored.append(&groups);

        let processes = adw::PreferencesGroup::builder()
            .title("Processes on This Card")
            .build();
        monitored.append(&processes);

        let spec_group = adw::PreferencesGroup::new();
        let specs = adw::ExpanderRow::builder().title("Specifications").build();
        spec_group.add(&specs);
        content.append(&spec_group);
        let spec = |title: &str| {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle_selectable(true)
                .visible(false)
                .css_classes(["property"])
                .build();
            specs.add_row(&row);
            row
        };
        let spec_rows = SpecRows {
            model: spec("Model"),
            board: spec("Board"),
            driver: spec("Driver"),
            firmware: spec("VBIOS"),
            gtt: spec("Shared memory (GTT)"),
            pcie: spec("PCIe link at most"),
            ids: spec("PCI ID"),
            displays: spec("Displays"),
            power_range: spec("Power limit range"),
            fans: spec("Fans"),
            mig: spec("MIG instances"),
        };

        Self {
            warnings,
            warning_texts: RefCell::default(),
            title,
            badge,
            subtitle,
            state,
            state_row,
            awake_rows: RefCell::default(),
            monitored,
            load,
            memory,
            hottest,
            power,
            graph,
            engines,
            engine_rows: RefCell::default(),
            vram,
            gtt,
            memory_busy,
            clock,
            mem_clock,
            temps,
            temp_rows: RefCell::default(),
            slowing,
            power_now,
            power_limit,
            energy,
            fans,
            voltage,
            perf_state,
            pcie,
            pcie_traffic,
            processes,
            process_rows: RefCell::default(),
            specs,
            spec_rows,
        }
    }

    /// The card is gone (unplugged, driver unloaded).
    fn gone(&self) {
        self.state.set_visible(true);
        self.state_row.set_title("This card is no longer connected");
        self.state_row
            .set_subtitle("It shows here again when it comes back.");
        self.monitored.set_visible(false);
    }

    fn update(
        &self,
        d: &GpuDevice,
        processes: &[OnCard],
        access: Option<GpuAccess>,
        last_awake: Option<Instant>,
        slowing_since: Option<Instant>,
    ) {
        let info = &d.info;
        if self.title.label() != info.name.as_str() {
            self.title.set_label(&info.name);
            self.graph
                .update_property(&[gtk::accessible::Property::Label(&format::fmt(
                    "Load of {model}",
                    &[("model", &info.name)],
                ))]);
        }
        self.badge.set_label(&kind_label(info.kind));
        let mut sub: Vec<String> = Vec::new();
        if let Some(board) = &info.board_vendor {
            sub.push(board.clone());
        }
        if let Some(driver) = &info.driver {
            sub.push(driver.clone());
        }
        if let Some(link) = d.pcie {
            sub.push(link_text(link));
        }
        self.subtitle.set_label(&sub.join(" · "));
        self.update_specs(info);

        if !info.kind.is_gpu() {
            self.state.set_visible(true);
            self.state_row.set_title("No monitoring data");
            self.state_row.set_subtitle(match info.kind {
                GpuKind::Virtual => "A virtual machine's graphics; its host has the real card.",
                _ => "This device only drives displays.",
            });
            self.monitored.set_visible(false);
            return;
        }
        // Asleep, resting, resetting, no NVML: nothing to read, only why.
        let explained = d
            .load
            .err()
            .and_then(|m| missing_text(m, d.info.driver.as_deref()))
            .is_some();
        self.monitored.set_visible(!explained);
        self.update_warnings(d, slowing_since);
        self.update_state(d, processes, last_awake);
        if explained {
            return;
        }

        // The load: the card's own, else the processes' (ARM).
        let own = own_load(processes);
        let (load, load_detail) = match (d.load, own) {
            (Ok(load), _) => (Some(load), String::new()),
            (Err(Missing::NotSupported), Some(load)) => {
                (Some(load), String::from("From your own processes"))
            }
            (Err(missing), _) => (None, load_text(Err(missing))),
        };
        self.load.set(
            &load.map_or_else(|| "—".to_owned(), format::percent),
            &load_detail,
        );
        let graph_value = match d.load {
            _ if d.asleep => Some(0.0),
            Err(Missing::Resting) => Some(0.0),
            Err(Missing::Measuring) => None,
            _ => load.or_else(|| d.freq_fraction()),
        };
        if let Some(value) = graph_value {
            self.graph.push(value);
        }

        // Memory: video memory, else what an integrated card shares.
        let gtt_total = info.specs.as_ref().and_then(|s| s.gtt_total);
        match (d.vram_used, d.vram_total, d.gtt_used) {
            (Some(used), total, gtt) if info.kind == GpuKind::Discrete || gtt.is_none() => {
                self.memory.set(
                    &format::size(used),
                    &total.map_or_else(String::new, |t| of(format::size(t))),
                )
            }
            (_, _, Some(gtt)) => self.memory.set(
                &format::size(gtt),
                &gtt_total.map_or_else(|| String::from("Shared memory"), |t| of(format::size(t))),
            ),
            // Never reported by the card (Intel's integrated graphics share
            // memory and say nothing of it): what the processes hold.
            _ => {
                let held: Option<u64> = processes
                    .iter()
                    .filter_map(|p| p.usage.memory)
                    .reduce(|a, b| a + b);
                match held {
                    Some(bytes) => self
                        .memory
                        .set(&format::size(bytes), "Shared, held by apps"),
                    None => self.memory.show(false),
                }
            }
        }
        match d.hottest() {
            Some(t) => self.hottest.set(
                &format::celsius(t.celsius),
                &[
                    sensor_name(&t.label),
                    t.crit
                        .map(|c| format::fmt("limit {limit}", &[("limit", &format::celsius(c))])),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", "),
            ),
            None => self.hottest.show(false),
        }
        match (d.power_w, d.power_needs_root) {
            // An APU's sensor counts the processor too.
            (Some(w), _) if d.power_is_package => {
                self.power.set(&watts(w), "Whole processor package")
            }
            (Some(w), _) => self.power.set(
                &watts(w),
                &d.power_cap_w.map_or_else(String::new, |c| of(watts(c))),
            ),
            (None, true) => self
                .power
                .set("—", "Turn on Administrator Access in Preferences"),
            (None, false) => self.power.show(false),
        }

        self.update_engines(d, processes);
        self.vram.set(match (d.vram_used, d.vram_total) {
            (Some(used), Some(total)) => Some(used_of(used, total)),
            (Some(used), None) => Some(format::size(used)),
            _ => None,
        });
        self.gtt.set(d.gtt_used.map(|used| match gtt_total {
            Some(total) => used_of(used, total),
            None => format::size(used),
        }));
        self.memory_busy.set(d.memory_busy.map(format::percent));
        self.clock.set(pair(d.freq_mhz, d.max_freq_mhz, mhz));
        self.mem_clock
            .set(pair(d.mem_freq_mhz, d.mem_max_freq_mhz, mhz));
        self.update_temps(&d.temps);
        self.slowing.set(d.throttle.as_deref().map(throttle_text));
        self.power_now.set(match (d.power_w, d.power_needs_root) {
            (Some(w), _) if d.power_is_package => Some(format::fmt(
                // an APU's power sensor covers the processor cores too
                "{power}, processor and graphics together",
                &[("power", &watts(w))],
            )),
            (Some(w), _) => Some(watts(w)),
            (None, true) => Some(String::from(
                "Needs administrator rights: turn on Administrator Access in Preferences",
            )),
            (None, false) => None,
        });
        self.power_limit.set(d.power_cap_w.map(|cap| {
            match info.specs.as_ref().and_then(|s| s.power_limit_range) {
                Some((min, max)) => format::fmt(
                    // a power limit and the range it can be set in
                    "{cap} ({min} to {max})",
                    &[
                        ("cap", &watts(cap)),
                        ("min", &watts(min)),
                        ("max", &watts(max)),
                    ],
                ),
                None => watts(cap),
            }
        }));
        self.energy.set(
            d.energy_j
                .map(|j| format::fmt("{kwh} kWh", &[("kwh", &format!("{:.3}", j / 3.6e6))])),
        );
        self.fans.set(fans_text(d));
        self.voltage.set(d.voltage_mv.map(|mv| {
            format::fmt(
                "{volts} V",
                &[("volts", &format!("{:.3}", mv as f32 / 1000.0))],
            )
        }));
        self.perf_state
            .set(d.perf_state.map(|p| format::fmt("P{p}", &[("p", &p)])));
        self.pcie.set(d.pcie.map(|now| {
            match info.specs.as_ref().and_then(|s| s.pcie_max) {
                Some(max) if max != now => format::fmt(
                    // the link now and at most, e.g. "Gen 3 x8 of Gen 4 x16"
                    "{now} of {max}",
                    &[("now", &link_text(now)), ("max", &link_text(max))],
                ),
                _ => link_text(now),
            }
        }));
        self.pcie_traffic.set(d.pcie_rx_tx.map(|(rx, tx)| {
            format::fmt(
                "In {rx} · Out {tx}",
                &[("rx", &format::speed(rx)), ("tx", &format::speed(tx))],
            )
        }));
        self.update_processes(processes, access, info);
        show_group_with_rows(
            &self.vram.group(),
            &[
                &self.vram,
                &self.gtt,
                &self.memory_busy,
                &self.clock,
                &self.mem_clock,
            ],
        );
        let temps = self.temp_rows.borrow();
        let mut temp_rows: Vec<&ValueRow> = temps.iter().map(|(_, r)| r).collect();
        temp_rows.push(&self.slowing);
        show_group_with_rows(&self.temps, &temp_rows);
        show_group_with_rows(
            &self.power_now.group(),
            &[
                &self.power_now,
                &self.power_limit,
                &self.energy,
                &self.fans,
                &self.voltage,
                &self.perf_state,
                &self.pcie,
                &self.pcie_traffic,
            ],
        );
    }

    /// Warnings at the top: a sensor close to its limit, video memory
    /// almost full, a long slowdown.
    fn update_warnings(&self, d: &GpuDevice, slowing_since: Option<Instant>) {
        let mut texts: Vec<String> = Vec::new();
        if let Some(t) = d.hottest() {
            if let Some(crit) = t.crit.filter(|c| t.celsius >= c - NEAR_LIMIT_C) {
                texts.push(format::fmt(
                    "{sensor} temperature is {temp}, {left} below its limit",
                    &[
                        (
                            "sensor",
                            &sensor_name(&t.label).unwrap_or_else(|| String::from("The")),
                        ),
                        ("temp", &format::celsius(t.celsius)),
                        ("left", &format::celsius((crit - t.celsius).max(0.0))),
                    ],
                ));
            }
        }
        if d.crash_dump {
            texts.push(String::from(
                "The card hung and the driver reset it; apps using it may have closed. \
                 The kernel log (journalctl -k) says why.",
            ));
        }
        if d.vram_fraction().is_some_and(|f| f >= VRAM_ALMOST_FULL) {
            texts.push(format::fmt(
                "Video memory is almost full: {used}",
                &[(
                    "used",
                    &used_of(d.vram_used.unwrap_or(0), d.vram_total.unwrap_or(0)),
                )],
            ));
        }
        if let (Some(since), Some(reasons)) = (slowing_since, &d.throttle) {
            let secs = since.elapsed().as_secs();
            if Duration::from_secs(secs) >= LONG_SLOWDOWN {
                texts.push(format::fmt(
                    "Slowed down for {minutes} min: {why}",
                    &[
                        ("minutes", &(secs / 60).max(1)),
                        ("why", &throttle_text(reasons)),
                    ],
                ));
            }
        }
        if *self.warning_texts.borrow() == texts {
            return;
        }
        while let Some(child) = self.warnings.first_child() {
            self.warnings.remove(&child);
        }
        for text in &texts {
            let banner = adw::Banner::builder().title(text).revealed(true).build();
            self.warnings.append(&banner);
        }
        *self.warning_texts.borrow_mut() = texts;
    }

    /// Asleep, resting, or awake and kept awake by apps.
    fn update_state(&self, d: &GpuDevice, processes: &[OnCard], last_awake: Option<Instant>) {
        for row in self.awake_rows.borrow_mut().drain(..) {
            self.state.remove(&row);
        }
        let driver = d.info.driver.as_deref();
        if let Some((title, mut subtitle)) = d.load.err().and_then(|m| missing_text(m, driver)) {
            if d.asleep {
                if let Some(when) = last_awake {
                    subtitle = format::fmt(
                        "{text} Last awake {when} ago.",
                        &[("text", &subtitle), ("when", &ago(when.elapsed()))],
                    );
                }
            }
            self.state.set_visible(true);
            self.state_row.set_title(&title);
            self.state_row.set_subtitle(&subtitle);
            return;
        }
        // A discrete card that could sleep: say what keeps it awake.
        let can_sleep = d.info.kind == GpuKind::Discrete && d.info.sleeps_when_idle;
        let users: Vec<&OnCard> = processes.iter().take(8).collect();
        if !can_sleep || (users.is_empty() && d.info.displays.is_empty()) {
            self.state.set_visible(false);
            return;
        }
        self.state.set_visible(true);
        let mut why: Vec<String> = Vec::new();
        if !users.is_empty() {
            why.push(format::fmt(
                format::plural(users.len(), "{n} app", "{n} apps"),
                &[("n", &users.len())],
            ));
        }
        if !d.info.displays.is_empty() {
            why.push(format::fmt(
                "a display ({displays})",
                &[("displays", &d.info.displays.join(", "))],
            ));
        }
        self.state_row.set_title(&format::fmt(
            "Awake, kept awake by {why}",
            &[("why", &why.join(" and "))],
        ));
        self.state_row
            .set_subtitle("When they let go of it, the card can sleep and save power.");
        let mut rows = self.awake_rows.borrow_mut();
        for p in users {
            let row = adw::ActionRow::builder()
                .title(p.name.as_str())
                .subtitle(process_line(p))
                .build();
            self.state.add(&row);
            rows.push(row);
        }
    }

    /// One bar per kind of engine: the card's own figures where it has
    /// them (NVIDIA), else the sum of the processes'.
    fn update_engines(&self, d: &GpuDevice, processes: &[OnCard]) {
        let (engines, from_processes) = if d.engines.is_empty() {
            (engines_of(processes), true)
        } else {
            (d.engines.clone(), false)
        };
        self.engines.set_visible(!engines.is_empty());
        self.engines.set_description(from_processes.then_some(
            "From your own processes; other users' work counts only in the total load.",
        ));
        let mut rows = self.engine_rows.borrow_mut();
        let same = rows.len() == engines.len()
            && rows.iter().zip(&engines).all(|((c, _, _), (e, _))| c == e);
        if !same {
            for (_, row, _) in rows.drain(..) {
                self.engines.remove(&row);
            }
            for (class, _) in &engines {
                let row = adw::ActionRow::builder().title(engine_name(class)).build();
                let bar = gtk::LevelBar::builder()
                    .width_request(160)
                    .valign(gtk::Align::Center)
                    .build();
                row.add_suffix(&bar);
                self.engines.add(&row);
                rows.push((class.clone(), row, bar));
            }
        }
        for ((_, row, bar), (_, share)) in rows.iter().zip(&engines) {
            bar.set_value(f64::from(*share));
            row.set_subtitle(&format::percent(*share));
        }
    }

    fn update_temps(&self, temps: &[Temp]) {
        let mut rows = self.temp_rows.borrow_mut();
        let same = rows.len() == temps.len()
            && rows
                .iter()
                .zip(temps)
                .all(|((label, _), t)| *label == t.label);
        if !same {
            for (_, row) in rows.drain(..) {
                self.temps.remove(&row.row);
            }
            // The "Slowing down" row stays last.
            self.temps.remove(&self.slowing.row);
            for t in temps {
                let title = sensor_name(&t.label).unwrap_or_else(|| String::from("Temperature"));
                rows.push((t.label.clone(), ValueRow::new(&self.temps, &title)));
            }
            self.temps.add(&self.slowing.row);
        }
        for ((_, row), t) in rows.iter().zip(temps) {
            let value = format::celsius(t.celsius);
            row.set(Some(match t.crit {
                Some(crit) => format::fmt(
                    // a temperature and where the card slows down
                    "{value} / {limit}",
                    &[("value", &value), ("limit", &format::celsius(crit))],
                ),
                None => value,
            }));
        }
    }

    fn update_processes(&self, processes: &[OnCard], access: Option<GpuAccess>, info: &GpuInfo) {
        let mut rows = self.process_rows.borrow_mut();
        for row in rows.drain(..) {
            self.processes.remove(&row);
        }
        for p in processes.iter().take(10) {
            let row = adw::ActionRow::builder()
                .title(p.name.as_str())
                .subtitle(process_line(p))
                .build();
            let busy = gtk::Label::builder()
                .label(format::percent(p.usage.busy()))
                .css_classes(["numeric"])
                .build();
            row.add_suffix(&busy);
            self.processes.add(&row);
            rows.push(row);
        }
        // NVML sees everyone's processes; DRM files only the user's own.
        let nvidia = info.driver.as_deref() == Some("nvidia");
        let note = match access {
            _ if nvidia => None,
            Some(GpuAccess::None) => {
                Some("Inside Flatpak the processes' graphics use cannot be read.")
            }
            Some(GpuAccess::Own) => Some(
                "Other users' processes are not shown without administrator rights: \
                     turn on Administrator Access in Preferences.",
            ),
            _ => None,
        };
        self.processes.set_description(note);
        if rows.is_empty() {
            let row = adw::ActionRow::builder()
                .title("No process uses this card now")
                .build();
            self.processes.add(&row);
            rows.push(row);
        }
    }

    fn update_specs(&self, info: &GpuInfo) {
        let r = &self.spec_rows;
        let specs = info.specs.as_ref();
        let set = |row: &adw::ActionRow, text: Option<String>| {
            row.set_visible(text.is_some());
            if let Some(text) = text {
                if row.subtitle().as_deref() != Some(text.as_str()) {
                    row.set_subtitle(&text);
                }
            }
        };
        set(&r.model, Some(info.name.clone()));
        set(&r.board, info.board_vendor.clone());
        set(
            &r.driver,
            info.driver.as_ref().map(|driver| {
                match specs.and_then(|s| s.driver_version.as_ref()) {
                    Some(version) => format::fmt(
                        "{driver}, {version}",
                        &[("driver", driver), ("version", version)],
                    ),
                    None => driver.clone(),
                }
            }),
        );
        set(&r.firmware, specs.and_then(|s| s.firmware.clone()));
        set(&r.gtt, specs.and_then(|s| s.gtt_total).map(format::size));
        set(&r.pcie, specs.and_then(|s| s.pcie_max).map(link_text));
        set(
            &r.ids,
            match (&info.pci_ids, &info.board_ids) {
                (Some(ids), Some(board)) => Some(format::fmt(
                    "{ids} (board {board})",
                    &[("ids", ids), ("board", board)],
                )),
                (Some(ids), None) => Some(ids.clone()),
                _ => None,
            },
        );
        set(
            &r.displays,
            (!info.displays.is_empty()).then(|| info.displays.join(", ")),
        );
        set(
            &r.power_range,
            specs.and_then(|s| s.power_limit_range).map(|(min, max)| {
                format::fmt(
                    "{min} to {max}",
                    &[("min", &watts(min)), ("max", &watts(max))],
                )
            }),
        );
        set(
            &r.fans,
            specs
                .and_then(|s| s.fan_count)
                .filter(|n| *n > 0)
                .map(|n| n.to_string()),
        );
        set(
            &r.mig,
            specs
                .filter(|s| !s.mig_instances.is_empty())
                .map(|s| s.mig_instances.join(", ")),
        );
        self.specs.set_subtitle(match specs {
            None => "Read when the card is first seen awake",
            Some(_) => "",
        });
    }
}

/// Show or hide a widget in a flow box, with the box's child around it.
fn show_in_flow(widget: &gtk::Widget, visible: bool) {
    widget.set_visible(visible);
    if let Some(child) = widget.parent() {
        child.set_visible(visible);
    }
}

/// A group shows only with at least one row to show.
fn show_group_with_rows(group: &adw::PreferencesGroup, rows: &[&ValueRow]) {
    show_in_flow(group.upcast_ref(), rows.iter().any(|r| r.row.is_visible()));
}

/// How close to its limit a sensor gets before the page warns.
const NEAR_LIMIT_C: f32 = 10.0;
const VRAM_ALMOST_FULL: f32 = 0.95;
const LONG_SLOWDOWN: Duration = Duration::from_secs(60);

/// "3D 58% · 6.2 GB".
fn process_line(p: &OnCard) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some((class, share)) = p
        .usage
        .engines
        .iter()
        .filter(|(_, s)| *s > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
    {
        parts.push(format::fmt(
            "{engine} {share}",
            &[
                ("engine", &engine_name(class)),
                ("share", &format::percent(*share)),
            ],
        ));
    }
    if let Some(m) = p.usage.memory.filter(|m| *m > 0) {
        parts.push(format::size(m));
    }
    parts.join(" · ")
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
        "gpu-thermal" | "gpu_thermal" => String::from("GPU"),
        other => other.to_owned(),
    })
}

/// Every fan: "1480 RPM · 38%", several separated by commas.
fn fans_text(d: &GpuDevice) -> Option<String> {
    if d.fans.is_empty() {
        return None;
    }
    let one = |f: &corewatch_core::gpu::Fan| {
        // Cards stop their fans at low load (zero RPM).
        if f.rpm == Some(0) {
            return String::from("Stopped");
        }
        let parts: Vec<String> = [f.rpm.map(rpm), f.percent.map(format::percent)]
            .into_iter()
            .flatten()
            .collect();
        parts.join(" · ")
    };
    Some(d.fans.iter().map(one).collect::<Vec<_>>().join(", "))
}

fn throttle_text(reasons: &[Throttle]) -> String {
    if reasons.is_empty() {
        return String::from("No");
    }
    let words: Vec<String> = reasons
        .iter()
        .map(|r| match r {
            Throttle::Thermal => String::from("too hot"),
            Throttle::PowerLimit => String::from("at its power limit"),
            Throttle::Hardware => String::from("hardware slowdown"),
            Throttle::Other => String::from("other limit"),
        })
        .collect();
    let text = words.join(", ");
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => text,
    }
}

/// "Gen 4 x16".
fn link_text(link: PcieLink) -> String {
    format::fmt(
        "Gen {generation} x{width}",
        &[("generation", &link.generation), ("width", &link.width)],
    )
}

/// "9.1 GB of 16 GB".
fn used_of(used: u64, total: u64) -> String {
    format::fmt(
        "{used} of {total}",
        &[
            ("used", &format::size(used)),
            ("total", &format::size(total)),
        ],
    )
}

/// "of 16 GB", under a tile's value.
fn of(total: String) -> String {
    format::fmt("of {total}", &[("total", &total)])
}

/// "12 minutes", "40 seconds".
fn ago(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs < 120 {
        format::fmt(
            format::plural(secs, "{n} second", "{n} seconds"),
            &[("n", &secs)],
        )
    } else {
        let minutes = secs / 60;
        format::fmt(
            format::plural(minutes, "{n} minute", "{n} minutes"),
            &[("n", &minutes)],
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names_drop_the_makers_words() {
        assert_eq!(
            short_name("NVIDIA GeForce RTX 4060 Laptop GPU"),
            "RTX 4060 Laptop GPU"
        );
        assert_eq!(short_name("AMD Radeon RX 7800 XT"), "Radeon RX 7800 XT");
        assert_eq!(short_name("Intel UHD Graphics 770"), "UHD Graphics 770");
        assert_eq!(short_name("Intel Graphics"), "Intel Graphics");
        assert_eq!(short_name("Arm Mali (RK3588)"), "Arm Mali (RK3588)");
    }
}
