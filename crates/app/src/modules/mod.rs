//! Modules: one collector (data, in `tuxvitals-core`) plus one page (UI, here).
//!
//! To add a resource, create `modules/<name>.rs` with a page and a `MODULE`
//! constant, then add it to [`all`]. Nothing else in the app changes.

/// The `mod view` of a page whose layout is a Blueprint file: a composite
/// template named `$name`, loaded from the resource `$ui`, with the children
/// the page fills in.
macro_rules! page_template {
    ($view:ident, $name:literal, $ui:literal, { $($child:ident: $ty:ty,)+ }) => {
        mod view {
            use adw::subclass::prelude::*;
            use gtk::prelude::StaticTypeExt;
            use gtk::{glib, CompositeTemplate, TemplateChild};

            mod imp {
                use super::*;

                #[derive(Default, CompositeTemplate)]
                #[template(resource = $ui)]
                pub struct $view {
                    $(#[template_child]
                    pub $child: TemplateChild<$ty>,)+
                }

                #[glib::object_subclass]
                impl ObjectSubclass for $view {
                    const NAME: &'static str = $name;
                    type Type = super::$view;
                    type ParentType = adw::Bin;

                    fn class_init(klass: &mut Self::Class) {
                        // The layout may name TuxVitals's own widgets.
                        $(<$ty>::ensure_type();)+
                        klass.bind_template();
                    }

                    fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
                        obj.init_template();
                    }
                }

                impl ObjectImpl for $view {}
                impl WidgetImpl for $view {}
                impl BinImpl for $view {}
            }

            glib::wrapper! {
                pub struct $view(ObjectSubclass<imp::$view>)
                    @extends adw::Bin, gtk::Widget,
                    @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
            }

            impl $view {
                pub fn new() -> Self {
                    glib::Object::new()
                }
            }
        }
    };
}

pub mod battery;
#[cfg(test)]
pub mod checks;
pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod memory;
pub mod network;
pub mod overview;
pub mod process_details;
pub mod processes;
pub mod sensors;

use tuxvitals_core::{CollectError, Collector, Snapshot, SysRoot};

/// The UI half of a module. Lives on the GTK main thread.
///
/// Rules every page follows:
/// - read only your own field of [`Snapshot`];
/// - keep all widgets inside the page; share drawing through `crate::widgets`;
/// - format numbers here, never in `tuxvitals-core`.
///
/// Two pages break the first rule: the overview shows a little of every
/// field, next to its own (uptime and load), and the process list takes the
/// GPU usage per process NVIDIA's driver reports to the GPU collector.
pub trait ResourcePage {
    /// Stable id, used as the stack page name, e.g. `"cpu"`.
    fn id(&self) -> &'static str;

    /// Name shown in the sidebar and the header bar. May change while
    /// TuxVitals runs ("Graphics" is a card's name once there are two).
    fn title(&self) -> String;

    fn icon_name(&self) -> &'static str;

    fn widget(&self) -> gtk::Widget;

    /// Called once per snapshot, also while the page is hidden: add to the
    /// graphs, so they keep their history, and nothing else.
    fn record(&self, _snapshot: &Snapshot) {}

    /// Show a snapshot's values. Called once per snapshot while the page is
    /// on screen, and with the last one when it comes on screen.
    fn update(&self, snapshot: &Snapshot);

    /// Whether this tick holds the page's data. Three misses in a row show
    /// the "Data unavailable" banner (see `widgets::PageFrame`).
    fn has_data(&self, snapshot: &Snapshot) -> bool;

    /// Short live text for the sidebar row, e.g. `"37%"`.
    fn summary(&self, snapshot: &Snapshot) -> Option<String>;

    /// Whether the page has a search entry, for Ctrl+F.
    fn has_search(&self) -> bool {
        false
    }

    /// Move the keyboard focus to the page's search entry. Called only when
    /// [`ResourcePage::has_search`] is true, after the page is shown.
    fn focus_search(&self) {}
}

/// Builds a module's collector; see [`Module::collector`].
pub type NewCollector = fn(&SysRoot) -> Result<Box<dyn Collector>, CollectError>;

/// Builds a module's pages; see [`Module::pages`].
pub type NewPages = fn(&SysRoot) -> Vec<Box<dyn ResourcePage>>;

/// What [`Module::sync`] asks for: pages to add, and the ids of pages to
/// take away.
#[derive(Default)]
pub struct PageChanges {
    pub add: Vec<Box<dyn ResourcePage>>,
    pub remove: Vec<&'static str>,
}

/// Looks for pages that come or go; see [`Module::sync`].
pub type SyncPages = fn(&Snapshot, open: Option<&str>) -> PageChanges;

/// A module = one collector + one page.
pub struct Module {
    /// May fail (missing file, missing driver). The module is then skipped and
    /// the app still starts. `None` for a page that only reads the other
    /// modules' data (the overview).
    pub collector: Option<NewCollector>,
    pub page: fn() -> Box<dyn ResourcePage>,
    /// Several pages sharing the one collector (a page per graphics card),
    /// in place of `page`; `None` for the usual single page.
    pub pages: Option<NewPages>,
    /// Asked after every snapshot whether pages came or went (a graphics
    /// card plugged in or out). `open` is the page on screen, which should
    /// stay until the user leaves it. `None` for modules whose pages stay.
    pub sync: Option<SyncPages>,
}

/// The single registry. Order here is the order in the sidebar.
pub fn all() -> Vec<Module> {
    vec![
        overview::MODULE,
        processes::MODULE,
        cpu::MODULE,
        memory::MODULE,
        gpu::MODULE,
        disk::MODULE,
        network::MODULE,
        battery::MODULE,
        sensors::MODULE,
    ]
}
