//! Memory page: usage graph, used, available, cache, ZFS cache, swap and
//! compressed swap.

use super::{Module, ResourcePage};
use crate::format;
use crate::widgets::Graph;
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use corewatch_core::memory::MemoryCollector;
use corewatch_core::{CollectError, Collector, Snapshot, SysRoot};

fn collector(_root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(MemoryCollector))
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
            root: view.upcast(),
        }
    }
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
