//! Processes page: every process in a sortable, searchable table, with a
//! button to end the selected one.
//!
//! - `row`: `TvProcessRow`, the GObject behind each line of the table;
//! - `columns`: the table's columns and how each cell is drawn;
//! - `filter`: the search and the toolbar's filters;
//! - `end`: the End Process dialog and the signal it sends;
//! - `places`: the table's rows as places that stay while processes move;
//! - `guard`: which processes are protected, or need a warning first;
//! - `view`: the Blueprint template of the page.
//!
//! Rows are GObjects kept per pid and updated in place, so a tick changes a
//! few properties instead of rebuilding the table, and only the rows on
//! screen redraw. The rows themselves are places (`places`): a new order
//! changes what is in them, and the selection moves along with its process.

use super::{Module, ResourcePage};
use crate::app_icons::AppIcons;
use crate::format;
use crate::settings::AppSettings;
use adw::prelude::*;
use adw::subclass::prelude::ObjectSubclassIsExt;
use gtk::{gio, glib};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tuxvitals_core::helper::{self, Availability};
use tuxvitals_core::process::gpu::CardUsage;
use tuxvitals_core::process::{
    GpuAccess, Parts, ProcessCollector, ProcessInfo, ProcessSource, Watched,
};
use tuxvitals_core::{CollectError, Collector, Snapshot, SysRoot};

mod columns;
mod end;
mod filter;
pub(crate) mod guard;
pub(crate) mod places;
pub(crate) mod row;
mod view;

pub(crate) use end::confirm_end;
use filter::Filters;
use places::{Place, Places};
use row::ProcessRow;

/// What the pages on screen show of the processes (this one, or a graphics
/// card's): the collector reads only that, and every tick only while there
/// is any.
static WATCHED: Watched = Watched::new(Parts::NONE);

thread_local! {
    /// What each such page on screen shows, by the page's id.
    static WATCHERS: RefCell<HashMap<&'static str, Parts>> = RefCell::default();
}

/// `page` shows `parts` of the processes from now on; [`Parts::NONE`] when it
/// goes off the screen.
pub(crate) fn watch(page: &'static str, parts: Parts) {
    let all = WATCHERS.with_borrow_mut(|watchers| {
        watchers.insert(page, parts);
        watchers.values().fold(Parts::NONE, |all, p| all | *p)
    });
    let before = WATCHED.get();
    WATCHED.set(all);
    if !before.has(all) {
        // The last scan is up to ten samples old, or has not read this:
        // read now, not at the next tick.
        crate::sampling::refresh();
    }
}

/// This page's id.
const ID: &str = "processes";

fn collector(root: &SysRoot) -> Result<Box<dyn Collector>, CollectError> {
    Ok(Box::new(ProcessCollector::new(
        root,
        ProcessSource::detect(root),
        &WATCHED,
    )?))
}

fn page() -> Box<dyn ResourcePage> {
    Box::new(ProcessesPage::new())
}

pub const MODULE: Module = Module {
    collector: Some(collector),
    page,
    pages: None,
    sync: None,
};

/// How long the installed apps are taken as read inside Flatpak, where the
/// host's are not watched for changes.
const APPS_EVERY: Duration = Duration::from_secs(10 * 60);

/// How often to ask again whether the system service could be turned on.
const SERVICE_EVERY: Duration = Duration::from_secs(60);

struct ProcessesPage {
    root: gtk::Widget,
    table: Rc<Table>,
}

/// The page's widgets, models and what it remembers between ticks. Signal
/// handlers hold it weakly.
struct Table {
    view: view::ProcessesView,
    search: gtk::SearchEntry,
    group_toggle: gtk::ToggleButton,
    columns: gtk::ColumnView,
    filters: Filters,
    /// Sorts the tree of rows: the plain list, or the apps.
    sorted: gtk::SortListModel,
    /// The sorted rows, as the list view sees them.
    places: Places,
    selection: gtk::SingleSelection,
    /// The process (or app) the user selected, wherever it is now.
    chosen: RefCell<Option<ProcessRow>>,
    /// Every process, for the plain list.
    store: gio::ListStore,
    /// One row per app or service, its processes as children. Kept up only
    /// while grouping is on.
    groups: gio::ListStore,
    group_rows: RefCell<HashMap<Option<Arc<str>>, ProcessRow>>,
    /// By pid and start time: a pid reused by a new process gets a new row,
    /// not the old process's user and icon.
    rows: RefCell<HashMap<(u32, u64), ProcessRow>>,
    /// The processes of the last update, to group them when asked to.
    last: RefCell<Arc<[ProcessInfo]>>,
    /// App icons, read on a worker thread the first time the list is shown;
    /// the fallback icon until then.
    icons: RefCell<AppIcons>,
    /// When the apps were read; `None` when they must be read (again).
    icons_read: Cell<Option<Instant>>,
    icons_loading: Cell<bool>,
    /// Tells when an app is installed or removed.
    apps: gio::AppInfoMonitor,
    /// Set while the page itself changes the list after an update, which is
    /// not a new order or selection the user chose.
    refreshing: Cell<bool>,
    generation: Cell<u64>,
    /// The units the row texts were made with.
    units: Cell<u32>,
    /// Whether the system service could be turned on, and when that was
    /// asked.
    service_off: Cell<bool>,
    service_asked: Cell<Option<Instant>>,
}

impl ProcessesPage {
    fn new() -> Self {
        let table = Table::new();
        table.connect_toolbar();
        table.connect_sorting();
        table.connect_rows();
        table.connect_visibility();
        Self {
            root: table.view.clone().upcast(),
            table,
        }
    }
}

/// `list` as the table shows it: a tree of processes, or of apps that open
/// to their processes. Either list is filtered at the top level and within
/// each app, and sorted within each level, so an app's processes stay under
/// it.
fn tree_of(list: &gio::ListStore, filter: &gtk::Filter) -> gtk::TreeListModel {
    let filtered = gtk::FilterListModel::new(Some(list.clone()), Some(filter.clone()));
    let filter = filter.clone();
    gtk::TreeListModel::new(filtered, false, false, move |item| {
        let children = item.downcast_ref::<ProcessRow>()?.children()?;
        Some(gtk::FilterListModel::new(Some(children), Some(filter.clone())).upcast())
    })
}

/// The process (or app) of a tree row.
fn process_of(tree_row: Option<glib::Object>) -> Option<ProcessRow> {
    tree_row
        .and_downcast::<gtk::TreeListRow>()?
        .item()
        .and_downcast()
}

/// The process (or app) in a place of the table.
fn process_in(place: Option<glib::Object>) -> Option<ProcessRow> {
    process_of(place.and_downcast::<Place>()?.row().and_upcast())
}

impl Table {
    fn new() -> Rc<Self> {
        let view = view::ProcessesView::new();
        let ui = view.imp();
        let columns = ui.columns.get();
        let settings = AppSettings::load();
        ui.group.set_active(settings.group_processes);
        let filters = Filters::new(&ui.search, &ui.mine, &ui.gpu_only, &ui.group);

        for spec in &columns::COLUMNS {
            columns::add_column(&columns, spec);
        }
        ui.columns_button
            .set_menu_model(Some(&columns::column_menu(&columns, &view)));
        let by = columns::find(&columns, &settings.sort_column)
            .or_else(|| columns::find(&columns, "cpu"));
        columns.sort_by_column(
            by.as_ref(),
            if settings.sort_descending {
                gtk::SortType::Descending
            } else {
                gtk::SortType::Ascending
            },
        );

        let store = gio::ListStore::new::<ProcessRow>();
        let groups = gio::ListStore::new::<ProcessRow>();
        let shown = if settings.group_processes {
            &groups
        } else {
            &store
        };
        let sorted = gtk::SortListModel::new(
            Some(tree_of(shown, filters.all())),
            Some(gtk::TreeListRowSorter::new(columns.sorter())),
        );
        let places = Places::new(&sorted);
        let selection = gtk::SingleSelection::builder()
            .model(&places)
            .autoselect(false)
            .can_unselect(true)
            .build();
        columns.set_model(Some(&selection));

        Rc::new(Self {
            search: ui.search.get(),
            group_toggle: ui.group.get(),
            columns,
            filters,
            sorted,
            places,
            selection,
            chosen: RefCell::default(),
            store,
            groups,
            group_rows: RefCell::default(),
            rows: RefCell::default(),
            last: RefCell::new(Arc::from([])),
            icons: RefCell::new(AppIcons::empty()),
            icons_read: Cell::new(None),
            icons_loading: Cell::new(false),
            apps: gio::AppInfoMonitor::get(),
            refreshing: Cell::new(false),
            generation: Cell::new(0),
            units: Cell::new(format::units_generation()),
            service_off: Cell::new(false),
            service_asked: Cell::new(None),
            view,
        })
    }

    /// The search, the grouping and the note about administrator access.
    fn connect_toolbar(self: &Rc<Self>) {
        // Typing anywhere on the page starts a search.
        self.search.set_key_capture_widget(Some(&self.view));
        // Escape ends it, and the list has the keyboard again.
        self.search.connect_stop_search(glib::clone!(
            #[weak(rename_to = columns)]
            self.columns,
            move |search| {
                search.set_text("");
                columns.grab_focus();
            }
        ));
        self.group_toggle.connect_toggled(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move |toggle| {
                let grouped = toggle.is_active();
                AppSettings::change(|s| s.group_processes = grouped);
                if grouped {
                    // Not kept up while the plain list was shown.
                    let last = table.last.borrow().clone();
                    table.sync_groups(&last, false);
                }
                let list = if grouped { &table.groups } else { &table.store };
                table
                    .sorted
                    .set_model(Some(&tree_of(list, table.filters.all())));
                scroll_to_top_later(&table.columns);
            }
        ));
        self.view
            .imp()
            .admin_note_close
            .connect_clicked(glib::clone!(
                #[weak(rename_to = table)]
                self,
                move |_| {
                    AppSettings::change(|s| s.admin_note_closed = true);
                    table.view.imp().admin_note.set_reveal_child(false);
                }
            ));
    }

    /// A new order or a new set of rows starts at the top. Without this GTK
    /// keeps the row that was at the top in view, wherever the new order puts
    /// it, and the best matches are scrolled away. The order is remembered.
    fn connect_sorting(self: &Rc<Self>) {
        if let Some(sorter) = self.columns.sorter() {
            sorter.connect_changed(glib::clone!(
                #[weak(rename_to = table)]
                self,
                move |sorter, _| {
                    if table.refreshing.get() {
                        return;
                    }
                    scroll_to_top_later(&table.columns);
                    let Some(sorter) = sorter.downcast_ref::<gtk::ColumnViewSorter>() else {
                        return;
                    };
                    let id = sorter.primary_sort_column().and_then(|c| c.id());
                    let descending = sorter.primary_sort_order() == gtk::SortType::Descending;
                    if let Some(id) = id {
                        AppSettings::change(|s| {
                            s.sort_column = id.into();
                            s.sort_descending = descending;
                        });
                    }
                }
            ));
        }
        self.filters.connect_changed(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move || {
                if !table.refreshing.get() {
                    scroll_to_top_later(&table.columns);
                }
            }
        ));
    }

    /// What can be done with the selected row: its details, and ending it.
    fn connect_rows(self: &Rc<Self>) {
        let ui = self.view.imp();
        // The selection is a place; the user means the process in it.
        self.selection.connect_selected_item_notify(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move |selection| {
                if !table.refreshing.get() && !table.places.filling() {
                    table.chosen.replace(process_in(selection.selected_item()));
                }
            }
        ));
        self.sorted.connect_items_changed(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move |_, _, _, _| {
                if !table.refreshing.get() {
                    table.follow_chosen();
                }
            }
        ));
        let enable = |button: &gtk::Button, when: fn(&ProcessRow) -> bool| {
            self.selection
                .bind_property("selected-item", button, "sensitive")
                .transform_to(move |_, item: Option<glib::Object>| {
                    Some(process_in(item).is_some_and(|p| when(&p)))
                })
                .sync_create()
                .build();
        };
        enable(&ui.details_button, |p| !p.is_group());
        enable(&ui.end_button, ProcessRow::can_end);

        // Enter or a double click: a group opens or closes, a process shows
        // its details.
        self.columns.connect_activate(glib::clone!(
            #[weak(rename_to = selection)]
            self.selection,
            move |columns, position| {
                let place = selection.item(position).and_downcast::<Place>();
                let Some(tree_row) = place.and_then(|p| p.row()) else {
                    return;
                };
                match tree_row.item().and_downcast::<ProcessRow>() {
                    Some(process) if !process.is_group() => {
                        super::process_details::show(columns.upcast_ref(), &process);
                    }
                    _ => tree_row.set_expanded(!tree_row.is_expanded()),
                }
            }
        ));
        ui.details_button.connect_clicked(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move |button| {
                if let Some(process) = table.selected().filter(|p| !p.is_group()) {
                    super::process_details::show(button.upcast_ref(), &process);
                }
            }
        ));
        ui.end_button.connect_clicked(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move |button| {
                if let Some(process) = table.selected().filter(ProcessRow::can_end) {
                    confirm_end(button.upcast_ref(), &table.view.imp().toasts, &process);
                }
            }
        ));

        // Delete on the list: the same as the End Process button.
        let delete = gtk::ShortcutController::new();
        delete.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Delete"),
            Some(gtk::CallbackAction::new(glib::clone!(
                #[weak(rename_to = end_button)]
                ui.end_button,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _| {
                    if !end_button.is_sensitive() {
                        return glib::Propagation::Proceed;
                    }
                    end_button.emit_clicked();
                    glib::Propagation::Stop
                }
            ))),
        ));
        self.columns.add_controller(delete);
    }

    /// The table only needs fresh data, and the apps' icons, while it is on
    /// screen.
    fn connect_visibility(self: &Rc<Self>) {
        self.view.connect_map(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move |_| {
                table.watch();
                table.load_icons();
            }
        ));
        self.view.connect_unmap(|_| watch(ID, Parts::NONE));
        // Another column shown, another order or filter: other readings.
        for column in self.columns.columns().iter::<gtk::ColumnViewColumn>() {
            let Ok(column) = column else { continue };
            column.connect_visible_notify(glib::clone!(
                #[weak(rename_to = table)]
                self,
                move |_| table.watch()
            ));
        }
        if let Some(sorter) = self.columns.sorter() {
            sorter.connect_changed(glib::clone!(
                #[weak(rename_to = table)]
                self,
                move |_, _| {
                    if !table.refreshing.get() {
                        table.watch();
                    }
                }
            ));
        }
        self.view.imp().gpu_only.connect_toggled(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move |_| table.watch()
        ));
        self.apps.connect_changed(glib::clone!(
            #[weak(rename_to = table)]
            self,
            move |_| {
                table.icons_read.set(None);
                if table.view.is_mapped() {
                    table.load_icons();
                }
            }
        ));
    }

    /// Have the collector read what the table shows, sorts and filters by.
    fn watch(&self) {
        if !self.view.is_mapped() {
            return;
        }
        let sorted_by = self
            .columns
            .sorter()
            .and_downcast::<gtk::ColumnViewSorter>()
            .and_then(|s| s.primary_sort_column());
        let mut parts = Parts::LIST;
        for spec in &columns::COLUMNS {
            let used = columns::find(&self.columns, spec.id)
                .is_some_and(|c| c.is_visible() || Some(&c) == sorted_by.as_ref());
            if used {
                parts = parts | spec.needs();
            }
        }
        if self.view.imp().gpu_only.is_active() {
            parts = parts | Parts::GPU;
        }
        watch(ID, parts);
    }

    /// Read the installed apps on a worker thread, unless that was done.
    fn load_icons(self: &Rc<Self>) {
        let fresh = self
            .icons_read
            .get()
            .is_some_and(|at| !tuxvitals_core::in_flatpak() || at.elapsed() < APPS_EVERY);
        if fresh || self.icons_loading.replace(true) {
            return;
        }
        self.icons_read.set(Some(Instant::now()));
        let table = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let read = gio::spawn_blocking(AppIcons::read).await;
            let Some(table) = table.upgrade() else { return };
            table.icons_loading.set(false);
            let Ok(read) = read else { return };
            table.icons.replace(AppIcons::from_table(read));
            {
                let icons = table.icons.borrow();
                for row in table.rows.borrow().values() {
                    row.set_icon(icons.lookup(&row.name()));
                }
            }
            if table.group_toggle.is_active() {
                let last = table.last.borrow().clone();
                table.sync_groups(&last, false);
            }
            // An app was installed while these were read.
            if table.icons_read.get().is_none() {
                table.load_icons();
            }
        });
    }

    /// The process (or app) of the selected row.
    fn selected(&self) -> Option<ProcessRow> {
        self.chosen.borrow().clone()
    }

    /// Select the place the chosen process is in now; none when it ended or
    /// a filter hides it.
    fn follow_chosen(&self) {
        let Some(chosen) = self.selected() else {
            return;
        };
        let before = self.selection.selected();
        let is_chosen = |i: u32| process_of(self.sorted.item(i)).as_ref() == Some(&chosen);
        let now = if is_chosen(before) {
            Some(before)
        } else {
            (0..self.sorted.n_items()).find(|i| is_chosen(*i))
        };
        let refreshing = self.refreshing.replace(true);
        match now {
            Some(place) if place == before => {}
            Some(place) => {
                self.selection.set_selected(place);
                self.focus_place(place);
            }
            None => {
                self.chosen.replace(None);
                self.selection.set_selected(gtk::INVALID_LIST_POSITION);
            }
        }
        self.refreshing.set(refreshing);
    }

    /// Move the keyboard focus, if the list has it, to a place on screen:
    /// the arrow keys go on from the selected process. One off the screen is
    /// left alone, so the list does not scroll by itself.
    fn focus_place(&self, place: u32) {
        let focus = self.columns.root().and_then(|r| r.focus());
        let (true, Some(view), count) = (
            focus.is_some_and(|f| f.is_ancestor(&self.columns)),
            self.columns.vadjustment(),
            self.sorted.n_items().max(1),
        ) else {
            return;
        };
        let height = view.upper() / f64::from(count);
        let top = height * f64::from(place);
        if top >= view.value() && top + height <= view.value() + view.page_size() {
            self.columns
                .scroll_to(place, None, gtk::ListScrollFlags::FOCUS, None);
        }
    }

    /// `nvml`: GPU usage by pid that NVIDIA's driver reports, merged with the
    /// usage the processes' own GPU files give.
    fn sync(
        &self,
        processes: &Arc<[ProcessInfo]>,
        gpus: &GpuNames,
        nvml: &HashMap<u32, Vec<CardUsage>>,
    ) {
        self.refreshing.set(true);
        let units = format::units_generation();
        let relabel = self.units.replace(units) != units;
        let mut changed = false;
        {
            let icons = self.icons.borrow();
            let mut rows = self.rows.borrow_mut();
            let mut added = Vec::new();
            let mut alive = HashSet::with_capacity(processes.len());
            for info in processes.iter() {
                let key = (info.pid, info.start_ticks);
                alive.insert(key);
                let gpu = gpu_of(info, gpus, nvml);
                match rows.get(&key) {
                    Some(row) => changed |= row.update(info, gpu, &icons, relabel),
                    None => {
                        let row = ProcessRow::new(info, gpu, &icons);
                        added.push(row.clone());
                        rows.insert(key, row);
                    }
                }
            }
            if rows.len() > alive.len() {
                rows.retain(|key, _| alive.contains(key));
                self.store.retain(|item| {
                    item.downcast_ref::<ProcessRow>()
                        .is_some_and(|r| alive.contains(&r.key()))
                });
            }
            if !added.is_empty() {
                self.store.extend_from_slice(&added);
            }
        }
        *self.last.borrow_mut() = processes.clone();
        if self.group_toggle.is_active() {
            changed |= self.sync_groups(processes, relabel);
        }
        if changed {
            // GTK places rows that come and go by itself, but not the ones
            // whose values changed.
            self.filter_again();
            self.sort_again();
        }
        self.refreshing.set(false);
        self.follow_chosen();
    }

    /// Sort again if the rows are out of order. One look along them tells:
    /// sorted by name, or while little happens, they are not.
    fn sort_again(&self) {
        let (Some(sorter), Some(by_column)) = (self.sorted.sorter(), self.columns.sorter()) else {
            return;
        };
        let mut last: Option<glib::Object> = None;
        let in_order = self.sorted.iter::<glib::Object>().flatten().all(|row| {
            last.replace(row.clone())
                .is_none_or(|before| sorter.compare(&before, &row) != gtk::Ordering::Larger)
        });
        if !in_order {
            by_column.changed(gtk::SorterChange::Different);
        }
    }

    /// Run the filters in use again. The rows between the first and the last
    /// that came or went are made anew by GTK, so the open apps are opened
    /// again.
    fn filter_again(&self) {
        if !self.filters.active() {
            return;
        }
        let tree_rows = || {
            self.sorted
                .iter::<glib::Object>()
                .flatten()
                .filter_map(|o| o.downcast::<gtk::TreeListRow>().ok())
        };
        let open: Vec<ProcessRow> = if self.group_toggle.is_active() {
            tree_rows()
                .filter(gtk::TreeListRow::is_expanded)
                .filter_map(|r| r.item().and_downcast())
                .collect()
        } else {
            Vec::new()
        };
        self.filters.run();
        if !open.is_empty() {
            let closed: Vec<gtk::TreeListRow> = tree_rows()
                .filter(|r| {
                    !r.is_expanded()
                        && r.item()
                            .and_downcast::<ProcessRow>()
                            .is_some_and(|p| open.contains(&p))
                })
                .collect();
            for row in closed {
                row.set_expanded(true);
            }
        }
    }

    /// One group row per app or service, holding the rows of its processes.
    /// Whether anything changed.
    fn sync_groups(&self, processes: &[ProcessInfo], relabel: bool) -> bool {
        let icons = self.icons.borrow();
        let rows = self.rows.borrow();
        let mut members: HashMap<Option<Arc<str>>, Vec<ProcessRow>> = HashMap::new();
        for info in processes {
            if let Some(row) = rows.get(&(info.pid, info.start_ticks)) {
                let key = match (&info.group, info.kernel_thread) {
                    (Some(group), _) => Some(group.clone()),
                    (None, true) => Some(Arc::from(KERNEL)),
                    (None, false) => None,
                };
                members.entry(key).or_default().push(row.clone());
            }
        }
        let mut changed = false;
        let mut groups = self.group_rows.borrow_mut();
        // Groups whose processes all ended.
        let before = groups.len();
        groups.retain(|key, _| members.contains_key(key));
        if groups.len() != before {
            changed = true;
            self.groups.retain(|item| {
                item.downcast_ref::<ProcessRow>()
                    .is_some_and(|r| groups.contains_key(&r.group()))
            });
        }
        let mut added = Vec::new();
        for (key, list) in &members {
            let group = groups.entry(key.clone()).or_insert_with(|| {
                let row = ProcessRow::new_group(key.clone());
                added.push(row.clone());
                row
            });
            let (name, icon) = match key.as_deref() {
                Some(KERNEL) => ("Kernel".to_owned(), icons.fallback()),
                None => ("Other Processes".to_owned(), icons.fallback()),
                Some(id) => match icons.app(id) {
                    Some((name, icon)) => (name.to_owned(), icon),
                    None => (id.to_owned(), icons.lookup(id)),
                },
            };
            changed |= group.set_group(&name, icon, list, relabel);
            if let Some(children) = group.children() {
                changed |= sync_children(&children, list);
            }
        }
        if !added.is_empty() {
            changed = true;
            self.groups.extend_from_slice(&added);
        }
        changed
    }

    /// The note that other users' processes are blank while the service
    /// could fill them: not for someone who closed it, nor where turning the
    /// service on is not possible or would not help.
    fn show_admin_note(self: &Rc<Self>, access: GpuAccess) {
        let note = &self.view.imp().admin_note;
        let wanted = access == GpuAccess::Own && !AppSettings::load().admin_note_closed;
        note.set_reveal_child(wanted && self.service_off.get());
        let asked_lately = self
            .service_asked
            .get()
            .is_some_and(|at| at.elapsed() < SERVICE_EVERY);
        if !wanted || asked_lately || tuxvitals_core::in_flatpak() {
            return;
        }
        self.service_asked.set(Some(Instant::now()));
        let table = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // The service answers over a socket: not on this thread.
            let state = gio::spawn_blocking(helper::availability).await;
            if let (Some(table), Ok(state)) = (table.upgrade(), state) {
                table.service_off.set(matches!(
                    state,
                    Availability::Stopped | Availability::Outdated
                ));
            }
        });
    }
}

/// Show the first row at the top, without selecting or focusing it.
fn scroll_to_top(columns: &gtk::ColumnView) {
    if columns.model().is_some_and(|m| m.n_items() > 0) {
        columns.scroll_to(0, None, gtk::ListScrollFlags::NONE, None);
    }
}

/// [`scroll_to_top`] once GTK has taken in a new order or a new set of
/// rows: from inside the sorter's or filter's `changed`, the list view has
/// not moved its rows yet and would put the old top row back in view.
fn scroll_to_top_later(columns: &gtk::ColumnView) {
    let columns = columns.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(columns) = columns.upgrade() {
            scroll_to_top(&columns);
        }
    });
}

/// The group of kernel threads; no app ID or unit name looks like this.
pub(crate) const KERNEL: &str = "\0kernel";

/// Make `children` hold exactly `list`, keeping the rows already there (an
/// open group stays open, a selected process stays selected). Whether it
/// changed.
fn sync_children(children: &gio::ListStore, list: &[ProcessRow]) -> bool {
    let wanted: HashSet<(u32, u64)> = list.iter().map(ProcessRow::key).collect();
    let have: HashSet<(u32, u64)> = children
        .iter::<ProcessRow>()
        .flatten()
        .map(|r| r.key())
        .collect();
    if have == wanted {
        return false;
    }
    if !have.is_subset(&wanted) {
        children.retain(|item| {
            item.downcast_ref::<ProcessRow>()
                .is_some_and(|r| wanted.contains(&r.key()))
        });
    }
    let new: Vec<ProcessRow> = list
        .iter()
        .filter(|r| !have.contains(&r.key()))
        .cloned()
        .collect();
    if !new.is_empty() {
        children.extend_from_slice(&new);
    }
    true
}

impl ResourcePage for ProcessesPage {
    fn id(&self) -> &'static str {
        ID
    }

    fn title(&self) -> String {
        String::from("Processes")
    }

    fn icon_name(&self) -> &'static str {
        "view-list-symbolic"
    }

    fn widget(&self) -> gtk::Widget {
        self.root.clone()
    }

    fn update(&self, snapshot: &Snapshot) {
        let Some(sample) = &snapshot.processes else {
            return;
        };
        let table = &self.table;
        // Hidden page or no new scan: nothing to do.
        if sample.generation == table.generation.get() || !self.root.is_mapped() {
            return;
        }
        table.generation.set(sample.generation);
        table.show_admin_note(sample.gpu_access);
        // The one other field this page reads: NVIDIA cards report usage per
        // process to the GPU collector (NVML), not in the processes' files.
        let mut nvml: HashMap<u32, Vec<CardUsage>> = HashMap::new();
        let mut gpus = GpuNames {
            unknown: match sample.gpu_access {
                GpuAccess::None => {
                    "Not known: inside Flatpak the processes' graphics use cannot be read"
                }
                _ => {
                    "Not known: another user's process needs administrator rights \
                     (Preferences > Administrator Access)"
                }
            },
            ..GpuNames::default()
        };
        if let Some(g) = &snapshot.gpu {
            for (pid, usage) in &g.processes {
                nvml.entry(*pid).or_default().push(usage.clone());
            }
            for d in &g.devices {
                gpus.names
                    .insert(d.info.id.clone(), super::gpu::short_name(&d.info.name));
            }
        }
        table.sync(&sample.processes, &gpus, &nvml);
    }

    fn has_data(&self, snapshot: &Snapshot) -> bool {
        snapshot.processes.is_some()
    }

    fn summary(&self, snapshot: &Snapshot) -> Option<String> {
        let n = snapshot.processes.as_ref()?.processes.len();
        Some(format::fmt(
            format::plural(n, "{n} process", "{n} processes"),
            &[("n", &n)],
        ))
    }

    fn has_search(&self) -> bool {
        true
    }

    fn focus_search(&self) {
        self.table.search.grab_focus();
        self.table.search.select_region(0, -1);
    }
}

/// What the GPU columns need besides the process: the cards' short names
/// by card id, and why a process's GPU use may be unknown.
#[derive(Default)]
struct GpuNames {
    names: HashMap<String, String>,
    unknown: &'static str,
}

/// What a process does on the graphics cards, from its DRM files and NVML:
/// NVML knows every user's processes, DRM files only the readable ones. A
/// card both report keeps the busier reading.
fn gpu_of(
    info: &ProcessInfo,
    gpus: &GpuNames,
    nvml: &HashMap<u32, Vec<CardUsage>>,
) -> row::ProcGpu {
    let mut cards: Vec<CardUsage> = info.gpu_cards.clone();
    for usage in nvml.get(&info.pid).into_iter().flatten() {
        match cards.iter_mut().find(|c| c.card == usage.card) {
            Some(card) if card.busy() >= usage.busy() => {
                card.memory = card.memory.or(usage.memory);
            }
            Some(card) => *card = usage.clone(),
            None => cards.push(usage.clone()),
        }
    }
    let busy = match (info.gpu, nvml.contains_key(&info.pid)) {
        (None, false) => None,
        _ => Some(cards.iter().map(CardUsage::busy).fold(0.0, f32::max)),
    };
    let memory = cards
        .iter()
        .filter_map(|c| c.memory)
        .reduce(u64::saturating_add);
    let name = |card: &CardUsage| {
        card.card
            .as_ref()
            .and_then(|id| gpus.names.get(id).cloned())
            .unwrap_or_else(|| String::from("Graphics card"))
    };
    let used: Vec<&CardUsage> = cards
        .iter()
        .filter(|c| c.busy() > 0.0 || c.memory.is_some_and(|m| m > 0))
        .collect();
    let mut names: Vec<String> = used.iter().map(|c| name(c)).collect();
    names.dedup();
    let detail = used
        .iter()
        .map(|c| {
            let mut parts: Vec<String> = c
                .engines
                .iter()
                .filter(|(_, share)| *share > 0.0)
                .map(|(class, share)| {
                    format::fmt(
                        "{engine} {share}",
                        &[
                            ("engine", &super::gpu::engine_name(class)),
                            ("share", &format::percent(*share)),
                        ],
                    )
                })
                .collect();
            if let Some(m) = c.memory.filter(|m| *m > 0) {
                parts.push(format::size(m));
            }
            format::fmt(
                "{card}: {parts}",
                &[("card", &name(c)), ("parts", &parts.join(" · "))],
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    row::ProcGpu {
        busy,
        memory,
        cards: names.join(", "),
        detail: if busy.is_none() {
            gpus.unknown.to_owned()
        } else {
            detail
        },
    }
}

/// The list with processes that come, go and change, as the user sees it.
/// Needs GTK, which one thread may use: called from the template test.
#[cfg(test)]
pub(crate) fn check_list() {
    fn info(pid: u32, name: &str, group: Option<&str>) -> ProcessInfo {
        ProcessInfo {
            pid,
            name: name.into(),
            user: "someone".into(),
            uid: Some(4_000_000),
            cpu: 0.01,
            memory: 1 << 20,
            threads: 1,
            state: 'S',
            start_ticks: 1,
            download: None,
            upload: None,
            disk_read: None,
            disk_write: None,
            group: group.map(Into::into),
            kernel_thread: false,
            gpu: Some(0.0),
            gpu_cards: Vec::new(),
        }
    }
    fn busy(info: &mut ProcessInfo, share: f32) {
        info.gpu_cards = vec![CardUsage {
            engines: vec![(tuxvitals_core::gpu::EngineClass::Render3d, share)],
            ..CardUsage::default()
        }];
    }
    let mut list = vec![
        info(1000, "firefox", Some("firefox")),
        info(1001, "Isolated Web Co", Some("firefox")),
        info(1200, "bash", None),
        info(1201, "blender", Some("blender")),
    ];
    let table = Table::new();
    table.connect_toolbar();
    table.connect_sorting();
    table.connect_rows();
    let sync = |list: &[ProcessInfo]| {
        table.sync(&Arc::from(list), &GpuNames::default(), &HashMap::new());
    };
    let shown = || -> Vec<String> {
        let mut names: Vec<String> = (0..table.sorted.n_items())
            .filter_map(|i| process_of(table.sorted.item(i)))
            .map(|p| p.name())
            .collect();
        names.sort();
        names
    };
    let search = |text: &str| {
        table.search.set_text(text);
        // The entry waits a moment after the last key.
        table.search.emit_by_name::<()>("search-changed", &[]);
    };
    let ui = table.view.imp();
    ui.group.set_active(false);
    sync(&list);
    assert_eq!(shown().len(), 4);

    // The graphics filter follows what the processes do.
    ui.gpu_only.set_active(true);
    assert!(shown().is_empty());
    busy(&mut list[3], 0.5);
    busy(&mut list[0], 0.1);
    sync(&list);
    assert_eq!(shown(), ["blender", "firefox"]);
    // A selected row stays selected when others come and go around it.
    let blender = (0..2)
        .find(|i| process_of(table.sorted.item(*i)).is_some_and(|p| p.name() == "blender"))
        .unwrap();
    table.selection.set_selected(blender);
    busy(&mut list[0], 0.0);
    busy(&mut list[1], 0.2);
    busy(&mut list[2], 0.2);
    sync(&list);
    assert_eq!(shown(), ["Isolated Web Co", "bash", "blender"]);
    assert_eq!(
        table.selected().map(|p| p.name()).as_deref(),
        Some("blender")
    );
    ui.gpu_only.set_active(false);

    // Apps: a match of the app shows all of its processes.
    ui.group.set_active(true);
    assert_eq!(
        shown(),
        ["Other Processes (1)", "blender (1)", "firefox (2)"]
    );
    search("firefox");
    assert_eq!(shown(), ["firefox (2)"]);
    let app = table
        .sorted
        .item(0)
        .and_downcast::<gtk::TreeListRow>()
        .unwrap();
    app.set_expanded(true);
    assert_eq!(shown(), ["Isolated Web Co", "firefox", "firefox (2)"]);
    // Neither the count nor a process ID it does not have finds an app.
    for nothing in ["0", "(2)"] {
        search(nothing);
        assert!(!shown().contains(&"firefox (2)".to_owned()), "{nothing}");
    }
    // A process that matches brings its app into view, also later.
    search("webgl-thing");
    assert!(shown().is_empty());
    list.push(info(1300, "webgl-thing", Some("firefox")));
    sync(&list);
    assert_eq!(shown(), ["firefox (3)"]);
    // Escape ends the search.
    table.search.emit_by_name::<()>("stop-search", &[]);
    assert_eq!(table.search.text(), "");

    // The order is remembered.
    let memory = columns::find(&table.columns, "memory").unwrap();
    table
        .columns
        .sort_by_column(Some(&memory), gtk::SortType::Ascending);
    let settings = AppSettings::load();
    assert_eq!(settings.sort_column, "memory");
    assert!(!settings.sort_descending);

    // The table follows the values, and the selection its process.
    ui.group.set_active(false);
    let order = || -> Vec<String> {
        (0..table.places.n_items())
            .filter_map(|i| process_in(table.places.item(i)))
            .map(|p| p.name())
            .collect()
    };
    for (i, p) in list.iter_mut().enumerate() {
        p.memory = (i as u64 + 1) << 20;
    }
    sync(&list);
    assert_eq!(
        order(),
        [
            "firefox",
            "Isolated Web Co",
            "bash",
            "blender",
            "webgl-thing"
        ]
    );
    table.selection.set_selected(1);
    list[1].memory = 1 << 30;
    sync(&list);
    assert_eq!(
        order(),
        [
            "firefox",
            "bash",
            "blender",
            "webgl-thing",
            "Isolated Web Co"
        ]
    );
    assert_eq!(table.selection.selected(), 4);
    let selected = || process_in(table.selection.selected_item()).map(|p| p.name());
    assert_eq!(selected().as_deref(), Some("Isolated Web Co"));
    assert!(ui.end_button.is_sensitive());
    // It ends: another process in its place is not selected instead.
    list.remove(1);
    list.push(info(1400, "zsh", None));
    list[4].memory = 1 << 30;
    sync(&list);
    assert_eq!(order().last().map(String::as_str), Some("zsh"));
    assert_eq!(selected(), None);
    assert!(table.selected().is_none() && !ui.end_button.is_sensitive());
    ui.group.set_active(false);
}
