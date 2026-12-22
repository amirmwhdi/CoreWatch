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
use crate::widgets::SensorGroup;
use adw::prelude::*;
use corewatch_core::gpu::{
    EngineClass, GpuCollector, GpuDevice, GpuKind, GpuSample, Missing, Throttle,
};
use corewatch_core::sensors::Home;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use std::cell::Cell;
use std::time::Instant;

mod text;
mod tiles;
mod usage;
mod view;

pub use text::load_text;
use text::mhz;
use usage::{own_load, processes_on};
use view::CardView;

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
                _ => match device.freq_mhz {
                    Some(0) => String::from("Idle"),
                    Some(m) => mhz(m),
                    None => "—".to_owned(),
                },
            },
        )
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
