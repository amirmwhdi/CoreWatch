//! Graphics pages: one per graphics card, in the sidebar under the card's
//! name (just "Graphics" with a single card). A page belongs to its card for
//! as long as the card is there; cards plugged in or out while TuxVitals
//! runs get and lose theirs ([`sync`]).
//!
//! A page shows, from the top: warnings, the card's state when it sleeps or
//! rests, four tiles (load, memory, the sensor closest to its limit,
//! power), the load graph, the engines, memory and clocks, temperatures,
//! power and fans, the processes on the card, and what the card tells once
//! (its specifications). A value the card never reports is left out; one it
//! has but cannot give now says why.

use super::{Module, PageChanges, ResourcePage};
use crate::format;
use crate::widgets::SensorGroup;
use adw::prelude::*;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use tuxvitals_core::gpu::{
    EngineClass, GpuCollector, GpuDevice, GpuInfo, GpuKind, GpuSample, Missing, Throttle,
};
use tuxvitals_core::process::Parts;
use tuxvitals_core::sensors::Home;
use tuxvitals_core::{CollectError, Collector, Snapshot, SysRoot};

mod slots;
mod text;
mod tiles;
mod usage;
mod view;

use slots::{Slots, PAGE_IDS};
pub use text::load_text;
use text::mhz;
use usage::{load_of, processes_on};
use view::CardView;

/// The GPU collector, started when the first card shows up: a machine
/// without one now may get one (an eGPU).
struct LateGpu {
    collector: Option<GpuCollector>,
    next_try: Instant,
}

/// How often a machine without a graphics card is asked for one.
const LOOK_EVERY: Duration = Duration::from_secs(5);

impl Collector for LateGpu {
    fn name(&self) -> &'static str {
        "gpu"
    }

    fn collect(&mut self, root: &SysRoot, out: &mut Snapshot) -> Result<(), CollectError> {
        if self.collector.is_none() && Instant::now() >= self.next_try {
            self.next_try = Instant::now() + LOOK_EVERY;
            // Without a card this is one listing of /sys/class/drm.
            if !tuxvitals_core::gpu::discover::find_cards(root).is_empty() {
                self.collector = GpuCollector::new(root).ok();
            }
        }
        match &mut self.collector {
            Some(collector) => collector.collect(root, out),
            None => Ok(()),
        }
    }
}

fn collector(root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    let collector = GpuCollector::new(root)
        .map_err(|e| tracing::info!("{}; looking again later", e.chain()))
        .ok();
    Ok(Box::new(LateGpu {
        collector,
        next_try: Instant::now() + LOOK_EVERY,
    }))
}

thread_local! {
    /// Which card each page belongs to.
    static SLOTS: RefCell<Slots> = RefCell::default();
}

/// A page for no card in particular, for the window's template test.
fn page() -> Box<dyn ResourcePage> {
    Box::new(GpuPage::new(PAGE_IDS[0], String::new(), String::new()))
}

/// The pages for the cards found at start; none without a card.
fn pages(root: &SysRoot) -> Vec<Box<dyn ResourcePage>> {
    let cards = GpuCollector::new(root)
        .map(|c| c.cards())
        .unwrap_or_default();
    let cards: Vec<&GpuInfo> = cards.iter().map(|c| &**c).collect();
    SLOTS.with(|slots| {
        // A new window starts over.
        *slots.borrow_mut() = Slots::default();
        slots.borrow_mut().update(&with_pages(&cards), None)
    });
    let mut pages: Vec<Box<dyn ResourcePage>> = Vec::new();
    for card in cards {
        if let Some(id) = SLOTS.with(|s| s.borrow().page_of(&card.id)) {
            pages.push(new_page(id, card));
        }
    }
    pages
}

fn new_page(id: &'static str, card: &GpuInfo) -> Box<dyn ResourcePage> {
    Box::new(GpuPage::new(id, short_name(&card.name), card.id.clone()))
}

/// A page for the first card of `snapshot`.
#[cfg(test)]
pub fn page_for_test(snapshot: &Snapshot) -> Box<dyn ResourcePage> {
    let gpu = snapshot.gpu.as_ref().expect("a card");
    new_page(PAGE_IDS[0], &gpu.devices[0].info)
}

/// The ids of the cards that get a page: the real GPUs. A machine with
/// nothing but a virtual or display-only device gets one page for it, which
/// says that there is nothing to monitor.
fn with_pages<'a>(cards: &[&'a GpuInfo]) -> Vec<&'a str> {
    let real: Vec<&str> = cards
        .iter()
        .filter(|c| c.kind.is_gpu())
        .map(|c| c.id.as_str())
        .collect();
    if real.is_empty() {
        return cards.first().map(|c| c.id.as_str()).into_iter().collect();
    }
    real
}

/// Pages for cards plugged in since the last snapshot, and the pages of
/// cards that are gone.
fn sync(snapshot: &Snapshot, open: Option<&str>) -> PageChanges {
    let Some(gpu) = &snapshot.gpu else {
        return PageChanges::default();
    };
    let cards: Vec<&GpuInfo> = gpu.devices.iter().map(|d| &*d.info).collect();
    let changes = SLOTS.with(|s| s.borrow_mut().update(&with_pages(&cards), open));
    PageChanges {
        add: changes
            .added
            .iter()
            .filter_map(|(page, id)| {
                let card = cards.iter().find(|c| c.id == *id)?;
                Some(new_page(page, card))
            })
            .collect(),
        remove: changes.removed,
    }
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: Some(pages),
    sync: Some(sync),
};

/// The page that shows card `id`; the first graphics page for a card
/// without one (a virtual device, a ninth card), and the overview when there
/// is no graphics page at all.
pub fn page_of(_gpu: &GpuSample, id: &str) -> &'static str {
    SLOTS.with(|slots| {
        let slots = slots.borrow();
        slots
            .page_of(id)
            .or_else(|| slots.first())
            .unwrap_or("overview")
    })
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

struct GpuPage {
    id: &'static str,
    /// The card's short name, for the title.
    name: String,
    /// The card this page shows.
    card: String,
    root: gtk::Widget,
    sensors: SensorGroup,
    view: CardView,
    /// When the card was last seen awake, for the sleeping state.
    last_awake: Cell<Option<Instant>>,
    /// Since when the card has been slowing down, for the warning.
    slowing_since: Cell<Option<Instant>>,
}

impl GpuPage {
    fn new(id: &'static str, name: String, card: String) -> Self {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .css_classes(["tv-page"])
            .build();
        let view = CardView::new(&content);
        let group = adw::PreferencesGroup::builder()
            .title("Sensors")
            .visible(false)
            .build();
        content.append(&group);
        let clamp = adw::Clamp::builder()
            .maximum_size(1000)
            .child(&content)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .build();
        // The processes on the card need the process list scanned.
        scroll.connect_map(move |_| super::processes::watch(id, Parts::GPU));
        scroll.connect_unmap(move |_| super::processes::watch(id, Parts::NONE));
        Self {
            id,
            name,
            card,
            root: scroll.upcast(),
            sensors: SensorGroup::new(group, Home::Gpu),
            view,
            last_awake: Cell::new(None),
            slowing_since: Cell::new(None),
        }
    }

    fn device<'a>(&self, gpu: &'a GpuSample) -> Option<&'a GpuDevice> {
        gpu.devices.iter().find(|d| d.info.id == self.card)
    }
}

/// Whether the leftover sensors of a chip go on the page of card `id`. A
/// chip only tells its driver: it goes to the first card with that driver,
/// or to the first card.
fn has_chip(gpu: &GpuSample, id: &str, driver: &str) -> bool {
    let of_driver = |d: &&GpuDevice| d.info.driver.as_deref() == Some(driver);
    gpu.gpus()
        .find(of_driver)
        .or_else(|| gpu.gpus().next())
        .is_some_and(|d| d.info.id == id)
}

impl ResourcePage for GpuPage {
    fn id(&self) -> &'static str {
        self.id
    }

    fn title(&self) -> String {
        if SLOTS.with(|s| s.borrow().len()) > 1 {
            self.name.clone()
        } else {
            String::from("Graphics")
        }
    }

    fn icon_name(&self) -> &'static str {
        "tv-graphics-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn record(&self, snapshot: &Snapshot) {
        let Some(device) = snapshot.gpu.as_ref().and_then(|g| self.device(g)) else {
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
        if device.info.kind.is_gpu() {
            self.view.record(device, load_of(snapshot, device));
        }
    }

    fn update(&self, snapshot: &Snapshot) {
        let Some(gpu) = &snapshot.gpu else { return };
        self.sensors.update_from(snapshot.sensors.as_ref(), |chip| {
            has_chip(gpu, &self.card, &chip.driver)
        });
        let Some(device) = self.device(gpu) else {
            self.view.gone();
            return;
        };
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
        let Some(device) = self.device(gpu) else {
            return Some(String::from("Not connected"));
        };
        Some(match (load_of(snapshot, device), device.load) {
            (Some(load), _) => format::percent(load),
            (None, Err(Missing::Asleep)) => String::from("Asleep"),
            (None, Err(Missing::Resting)) => String::from("Idle"),
            _ => match (device.freq_mhz, device.temp_c) {
                (Some(0), _) => String::from("Idle"),
                (Some(m), _) => mhz(m),
                // Neither a load nor a clock (nouveau).
                (None, Some(t)) => format::celsius(t as f32),
                (None, None) => "—".to_owned(),
            },
        })
    }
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
