//! Memory page: usage graph, used, available, cache, ZFS cache, swap,
//! compressed swap, and the installed modules.

use super::{Module, ResourcePage};
use crate::format;
use crate::widgets::Graph;
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::memory::{MemoryCollector, MemoryHardware, MemoryModule};
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};
use std::cell::RefCell;
use std::sync::Arc;

fn collector(_root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(MemoryCollector::default()))
}

fn page() -> Box<dyn ResourcePage> {
    Box::new(MemoryPage::new())
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: None,
};

struct MemoryPage {
    root: gtk::Widget,
    graph: Graph,
    used: adw::ActionRow,
    available: adw::ActionRow,
    cached: adw::ActionRow,
    zfs: adw::ActionRow,
    zram: adw::ActionRow,
    swap: adw::ActionRow,
    swap_bar: gtk::LevelBar,
    pressure: adw::ActionRow,
    installed: adw::ActionRow,
    kind: adw::ActionRow,
    modules: adw::ExpanderRow,
    /// The modules shown, to fill the rows only when they change.
    shown: RefCell<Option<Arc<MemoryHardware>>>,
    module_rows: RefCell<Vec<adw::ActionRow>>,
}

impl MemoryPage {
    /// The layout comes from `memory-page.blp`; keep handles to the parts
    /// that change.
    fn new() -> Self {
        let view = view::MemoryView::new();
        let ui = view.imp();
        Self {
            graph: ui.graph.get(),
            used: ui.used.get(),
            available: ui.available.get(),
            cached: ui.cached.get(),
            zfs: ui.zfs.get(),
            zram: ui.zram.get(),
            swap: ui.swap.get(),
            swap_bar: ui.swap_bar.get(),
            pressure: ui.pressure.get(),
            installed: ui.installed.get(),
            kind: ui.kind.get(),
            modules: ui.modules.get(),
            shown: RefCell::new(None),
            module_rows: RefCell::new(Vec::new()),
            root: view.upcast(),
        }
    }
}

impl MemoryPage {
    fn show_hardware(&self, hw: Option<&Arc<MemoryHardware>>, total: u64) {
        let same = match (&*self.shown.borrow(), hw) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => !self.installed.subtitle().is_some_and(|s| s == "…"),
            _ => false,
        };
        if same {
            return;
        }
        *self.shown.borrow_mut() = hw.cloned();
        for row in self.module_rows.borrow_mut().drain(..) {
            self.modules.remove(&row);
        }
        let Some(hw) = hw.filter(|hw| !hw.modules.is_empty()) else {
            self.installed.set_subtitle(
                "Not reported: the firmware describes no modules (virtual machines and many \
                 ARM boards), or they need administrator access",
            );
            self.kind.set_visible(false);
            self.modules.set_visible(false);
            return;
        };
        let installed = hw.installed();
        let mut parts = vec![format::size(installed)];
        if hw.soldered() {
            parts.push(String::from("soldered to the board"));
        } else if let Some(slots) = hw.slots.filter(|&s| s > 0) {
            parts.push(format::fmt(
                // e.g. "2 of 4 slots used"
                "{used} of {slots} slots used",
                &[
                    ("used", &hw.modules.len().to_string()),
                    ("slots", &slots.to_string()),
                ],
            ));
        }
        if let Some(max) = hw.max_capacity.filter(|&m| m > installed) {
            parts.push(format::fmt(
                "takes up to {max}",
                &[("max", &format::size(max))],
            ));
        }
        // What the system cannot use: firmware, and graphics memory taken
        // out of RAM by integrated graphics.
        let reserved = installed.saturating_sub(total);
        if reserved > 64 << 20 {
            parts.push(format::fmt(
                "{size} reserved by firmware and integrated graphics",
                &[("size", &format::size(reserved))],
            ));
        }
        self.installed.set_subtitle(&parts.join(" · "));

        let kind = [
            hw.kind().map(str::to_owned),
            hw.speed().map(|s| format!("{s} MT/s")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        self.kind.set_visible(!kind.is_empty());
        self.kind.set_subtitle(&kind.join(" · "));

        self.modules.set_visible(true);
        self.modules.set_subtitle(&format::fmt(
            "{n} installed",
            &[("n", &hw.modules.len().to_string())],
        ));
        let mut rows = self.module_rows.borrow_mut();
        for m in &hw.modules {
            let row = adw::ActionRow::builder()
                .title(module_title(m))
                .subtitle(module_text(m))
                .subtitle_selectable(true)
                .build();
            self.modules.add_row(&row);
            rows.push(row);
        }
    }
}

fn module_title(m: &MemoryModule) -> String {
    match (m.locator.is_empty(), m.bank.is_empty()) {
        (false, false) if !m.locator.contains(&m.bank) => format!("{} ({})", m.locator, m.bank),
        (false, _) => m.locator.clone(),
        (true, false) => m.bank.clone(),
        (true, true) => String::from("Module"),
    }
}

/// e.g. "16 GiB DDR5 DIMM · 5600 MT/s (rated 6000) · Kingston KF560C40-16 · 2 ranks"
fn module_text(m: &MemoryModule) -> String {
    let mut first = format::size(m.size);
    for word in [m.kind.as_deref(), m.form.as_deref()].into_iter().flatten() {
        first.push(' ');
        first.push_str(word);
    }
    let mut parts = vec![first];
    match (m.configured_speed, m.speed) {
        (Some(run), Some(rated)) if rated > run => {
            parts.push(format!("{run} MT/s (rated {rated})"));
        }
        (Some(s), _) | (None, Some(s)) => parts.push(format!("{s} MT/s")),
        (None, None) => {}
    }
    let maker = [m.manufacturer.as_deref(), m.part.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    if !maker.is_empty() {
        parts.push(maker);
    }
    if let Some(rank) = m.rank {
        parts.push(if rank == 1 {
            String::from("1 rank")
        } else {
            format!("{rank} ranks")
        });
    }
    parts.join(" · ")
}

impl ResourcePage for MemoryPage {
    fn id(&self) -> &'static str {
        "memory"
    }

    fn title(&self) -> String {
        String::from("Memory")
    }

    fn icon_name(&self) -> &'static str {
        "drive-multidisk-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn update(&self, snapshot: &Snapshot) {
        let Some(m) = &snapshot.memory else { return };
        let size = format::size;

        self.graph.push(m.used_fraction());
        self.graph
            .update_property(&[gtk::accessible::Property::Label(&format::fmt(
                "Memory used: {value}",
                &[("value", &format::percent(m.used_fraction()))],
            ))]);
        self.used.set_subtitle(&format::fmt(
            // e.g. "6.2 GiB of 16 GiB (39%)"
            "{used} of {total} ({percent})",
            &[
                ("used", &size(m.used)),
                ("total", &size(m.total)),
                ("percent", &format::percent(m.used_fraction())),
            ],
        ));
        self.available.set_subtitle(&size(m.available));
        self.cached.set_subtitle(&format::fmt(
            "{cache} cache · {buffers} buffers",
            &[("cache", &size(m.cached)), ("buffers", &size(m.buffers))],
        ));

        self.zfs.set_visible(m.zfs_cache.is_some());
        if let Some(arc) = m.zfs_cache {
            self.zfs.set_subtitle(&format::fmt(
                // ZFS's cache, which it frees when programs need the memory
                "{size}, given back when programs need it (not counted as used)",
                &[("size", &size(arc))],
            ));
        }
        let zram = m.zram.filter(|z| z.original > 0);
        self.zram.set_visible(zram.is_some());
        if let Some(z) = zram {
            self.zram.set_subtitle(&format::fmt(
                // e.g. "2.1 GiB swapped, taking 700 MiB of RAM (3.0× smaller)"
                "{original} swapped, taking {in_ram} of RAM ({ratio}× smaller)",
                &[
                    ("original", &size(z.original)),
                    ("in_ram", &size(z.in_ram)),
                    ("ratio", &format!("{:.1}", z.ratio().unwrap_or(1.0))),
                ],
            ));
        }

        if m.swap_total == 0 {
            self.swap.set_subtitle("No swap configured");
            self.swap_bar.set_visible(false);
        } else {
            self.swap.set_subtitle(&format::fmt(
                "{used} of {total}",
                &[("used", &size(m.swap_used)), ("total", &size(m.swap_total))],
            ));
            self.swap_bar.set_visible(true);
            self.swap_bar.set_value(f64::from(m.swap_fraction()));
        }
        format::set_pressure_row(&self.pressure, m.pressure.as_ref(), true);
        self.show_hardware(m.hardware.as_ref(), m.total);
    }

    fn has_data(&self, snapshot: &Snapshot) -> bool {
        snapshot.memory.is_some()
    }

    fn summary(&self, snapshot: &Snapshot) -> Option<String> {
        snapshot
            .memory
            .as_ref()
            .map(|m| format::percent(m.used_fraction()))
    }
}

/// The `CwMemoryPage` template from `data/ui/stable/memory-page.blp`.
mod view {
    use crate::widgets::Graph;
    use adw::subclass::prelude::*;
    use gtk::prelude::StaticTypeExt;
    use gtk::{glib, CompositeTemplate, TemplateChild};

    mod imp {
        use super::*;

        #[derive(Default, CompositeTemplate)]
        #[template(resource = "/io/github/amirmwhdi/Corewatch/ui/memory-page.ui")]
        pub struct MemoryView {
            #[template_child]
            pub graph: TemplateChild<Graph>,
            #[template_child]
            pub used: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub available: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub cached: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub zfs: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub zram: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub swap: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub swap_bar: TemplateChild<gtk::LevelBar>,
            #[template_child]
            pub pressure: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub installed: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub kind: TemplateChild<adw::ActionRow>,
            #[template_child]
            pub modules: TemplateChild<adw::ExpanderRow>,
        }

        #[glib::object_subclass]
        impl ObjectSubclass for MemoryView {
            const NAME: &'static str = "CwMemoryPage";
            type Type = super::MemoryView;
            type ParentType = adw::Bin;

            fn class_init(klass: &mut Self::Class) {
                Graph::ensure_type();
                klass.bind_template();
            }

            fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
                obj.init_template();
            }
        }

        impl ObjectImpl for MemoryView {}
        impl WidgetImpl for MemoryView {}
        impl BinImpl for MemoryView {}
    }

    glib::wrapper! {
        pub struct MemoryView(ObjectSubclass<imp::MemoryView>)
            @extends adw::Bin, gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl MemoryView {
        pub fn new() -> Self {
            glib::Object::new()
        }
    }
}
