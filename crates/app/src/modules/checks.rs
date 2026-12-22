//! Checks of the pages with their real widgets, run by the template test in
//! `main.rs`: GTK works on one thread only, so they share its test.

use super::{all, ResourcePage};
use adw::prelude::*;
use std::time::Duration;
use tuxvitals_core::disk::{DiskSample, Filesystem, Space};
use tuxvitals_core::gpu::GpuKind;
use tuxvitals_core::sensors::SensorSample;
use tuxvitals_core::{Sampler, Snapshot, SysRoot};

/// The narrowest window the README promises.
const NARROWEST: i32 = 360;
/// `.tv-page` in style.css, which only the running app loads.
const PAGE_MARGINS: i32 = 2 * 12;

pub fn run() {
    every_machine_fits();
    speeds_fit_their_graph_without_scrolling();
    outside_text_is_not_markup();
    empty_machines_say_so();
    nouveau_shows_what_it_has();
}

/// Two samples of a machine in core's test fixtures, the second with rates.
fn machine(name: &str) -> Vec<Snapshot> {
    let root = SysRoot::at(format!(
        "{}/../core/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ));
    let mut sampler = Sampler::new(root.clone(), Duration::from_secs(1));
    for module in all() {
        if let Some(Ok(collector)) = module.collector.map(|new| new(&root)) {
            sampler.add(collector);
        }
    }
    vec![sampler.sample_once(), sampler.sample_once()]
}

/// The machine's pages after it showed these snapshots, by id.
fn pages(root: &SysRoot, snapshots: &[Snapshot]) -> Vec<Box<dyn ResourcePage>> {
    let mut pages: Vec<Box<dyn ResourcePage>> = Vec::new();
    for module in all() {
        match module.pages {
            Some(make) => pages.extend(make(root)),
            None => pages.push((module.page)()),
        }
    }
    for snapshot in snapshots {
        for page in &pages {
            page.record(snapshot);
            page.update(snapshot);
            let _ = page.summary(snapshot);
        }
    }
    pages
}

fn feed(page: &dyn ResourcePage, snapshot: &Snapshot) {
    page.record(snapshot);
    page.update(snapshot);
}

/// The text of every label that is not hidden, as it is drawn.
fn texts(widget: &gtk::Widget) -> Vec<String> {
    let mut out = Vec::new();
    if !widget.is_visible() {
        return out;
    }
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        out.push(label.text().to_string());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        out.extend(texts(&c));
        child = c.next_sibling();
    }
    out
}

fn module_page(id: &str) -> Box<dyn ResourcePage> {
    all()
        .into_iter()
        .map(|m| (m.page)())
        .find(|p| p.id() == id)
        .unwrap_or_else(|| panic!("no page {id}"))
}

/// Every page of every fixture machine takes its data without a panic and
/// fits the narrowest window.
fn every_machine_fits() {
    let fixtures = format!("{}/../core/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    for name in ["basic", "desktop", "laptop", "gpus", "hybrid", "arm"] {
        let root = SysRoot::at(format!("{fixtures}/{name}"));
        for page in pages(&root, &machine(name)) {
            // The process table scrolls sideways.
            if page.id() == "processes" {
                continue;
            }
            let (narrowest, ..) = page.widget().measure(gtk::Orientation::Horizontal, -1);
            assert!(
                narrowest + PAGE_MARGINS <= NARROWEST,
                "{name}: the {} page needs {narrowest} px",
                page.id()
            );
        }
    }
}

/// With "Smooth Graphs" off, a graph of speeds still scales to its peak.
fn speeds_fit_their_graph_without_scrolling() {
    use crate::widgets::{graph::set_smooth, Graph};
    set_smooth(false);
    let graph = Graph::new_autoscale(100, super::network::SCALE);
    graph.push_pair(5e6, 1e6);
    assert!((5e6..=1.1e7).contains(&graph.top()), "{}", graph.top());
    set_smooth(true);
}

fn outside_text_is_not_markup() {
    let mut snapshot = Snapshot::new();
    snapshot.disk = Some(DiskSample {
        filesystems: vec![Filesystem {
            mount_point: "/run/media/me/R&D <b>x</b>".into(),
            source: "/dev/sda1".into(),
            fs_type: "ext4".into(),
            read_only: false,
            space: Space {
                total: 100,
                used: 97,
                available: 3,
            },
        }],
        ..DiskSample::default()
    });
    let page = module_page("disk");
    feed(&*page, &snapshot);
    let texts = texts(&page.widget());
    assert!(
        texts.iter().any(|t| t == "/run/media/me/R&D <b>x</b>"),
        "{texts:?}"
    );
    assert!(texts.iter().any(|t| t.starts_with("Almost full")));
}

/// A machine that has none of something from the start says so.
fn empty_machines_say_so() {
    let mut snapshot = Snapshot::new();
    snapshot.disk = Some(DiskSample::default());
    snapshot.sensors = Some(SensorSample { chips: vec![] });
    snapshot.network = Some(tuxvitals_core::network::NetworkSample::default());
    for (id, says) in [
        ("disk", "No disks found"),
        ("sensors", "No Other Sensors"),
        ("network", "No network interfaces"),
    ] {
        let page = module_page(id);
        feed(&*page, &snapshot);
        let texts = texts(&page.widget());
        assert!(texts.iter().any(|t| t == says), "{id}: {texts:?}");
        assert!(!texts.iter().any(|t| t == "Filesystems"), "{texts:?}");
    }
}

/// A driver without a load figure still shows its temperature.
fn nouveau_shows_what_it_has() {
    let mut snapshot = machine("gpus").pop().expect("a sample");
    let gpu = snapshot.gpu.as_mut().expect("the fixture has cards");
    gpu.devices.retain(|d| d.info.kind == GpuKind::Discrete);
    gpu.devices.truncate(1);
    let device = gpu.devices.first_mut().expect("a discrete card");
    let info = std::sync::Arc::make_mut(&mut device.info);
    info.driver = Some("nouveau".into());
    device.asleep = false;
    device.load = Err(tuxvitals_core::gpu::Missing::NotSupported);
    device.temps = vec![tuxvitals_core::gpu::Temp {
        label: String::new(),
        celsius: 61.0,
        crit: None,
        emergency: None,
    }];
    let changes = super::gpu::MODULE.sync.expect("graphics pages come and go")(&snapshot, None);
    let page = changes
        .add
        .into_iter()
        .next()
        .unwrap_or_else(|| super::gpu::page_for_test(&snapshot));
    feed(&*page, &snapshot);
    let texts = texts(&page.widget());
    assert!(texts.iter().any(|t| t.contains("nouveau driver reports")));
    assert!(texts.iter().any(|t| t == "61 °C"), "{texts:?}");
}
