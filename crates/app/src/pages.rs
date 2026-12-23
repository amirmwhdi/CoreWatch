//! The pages of the window: each module's page in the stack with its row in
//! the sidebar, fed with every snapshot, added and taken away while TuxVitals
//! runs (a graphics card plugged in later).

use crate::modules::{self, ResourcePage, SyncPages};
use crate::widgets::{set_subtitle, text_row, PageFrame};
use adw::prelude::*;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;
use tuxvitals_core::{Sampler, Snapshot, SysRoot};

/// One page with its frame in the stack and its row in the sidebar.
struct Entry {
    /// The page's module, by its place in [`modules::all`].
    module: usize,
    page: Box<dyn ResourcePage>,
    frame: PageFrame,
    row: adw::ActionRow,
}

pub struct Pages {
    stack: gtk::Stack,
    sidebar: gtk::ListBox,
    /// In sidebar order.
    entries: RefCell<Vec<Rc<Entry>>>,
    /// The modules whose pages come and go.
    sync: Vec<(usize, SyncPages)>,
    /// The last snapshot, for a page that comes on screen.
    last: RefCell<Option<Snapshot>>,
}

impl Pages {
    /// Every module: its collector into the sampler, its page into the
    /// stack, its row into the sidebar. A module whose collector cannot
    /// start is left out.
    pub fn new(
        root: &SysRoot,
        sampler: &mut Sampler,
        stack: &gtk::Stack,
        sidebar: &gtk::ListBox,
    ) -> Rc<Self> {
        let mut sync = Vec::new();
        let mut found: Vec<(usize, Box<dyn ResourcePage>)> = Vec::new();
        for (i, module) in modules::all().into_iter().enumerate() {
            let first = (module.page)();
            let id = first.id();
            match module.collector.map_or(Ok(None), |new| new(root).map(Some)) {
                Ok(None) => {}
                Ok(Some(collector)) => {
                    tracing::info!(module = id, "module enabled");
                    sampler.add(collector);
                }
                Err(error) => {
                    tracing::warn!(
                        module = id,
                        error.kind = error.kind(),
                        error = %error.chain(),
                        "module disabled"
                    );
                    continue;
                }
            }
            let pages = module.pages.map_or_else(|| vec![first], |make| make(root));
            found.extend(pages.into_iter().map(|page| (i, page)));
            sync.extend(module.sync.map(|sync| (i, sync)));
        }
        let this = Rc::new(Self {
            stack: stack.clone(),
            sidebar: sidebar.clone(),
            entries: RefCell::default(),
            sync,
            last: RefCell::default(),
        });
        for (module, page) in found {
            this.add(module, page);
        }
        // A page is made and drawn for the first time as it opens, which
        // leaves much freed memory behind.
        stack.connect_visible_child_notify(|_| release_memory_later());
        release_memory_later();
        // The rows' values are not written while nobody sees them.
        sidebar.connect_map(glib::clone!(
            #[weak]
            this,
            move |_| this.show_rows()
        ));
        this
    }

    /// Add a page after its module's others.
    fn add(self: &Rc<Self>, module: usize, page: Box<dyn ResourcePage>) {
        let frame = PageFrame::new(&page.widget());
        self.stack.add_named(&frame, Some(page.id()));
        let row = text_row(&page.title());
        row.add_prefix(&gtk::Image::from_icon_name(page.icon_name()));
        row.set_widget_name(page.id());
        // A click on the row of the page already open emits only
        // `row-activated`: a narrow window needs it to come back to the page.
        row.set_activatable(true);
        let entry = Rc::new(Entry {
            module,
            page,
            frame,
            row,
        });
        // Values are only shown on the page on screen: show the last ones
        // as soon as it comes there.
        entry.frame.connect_map(glib::clone!(
            #[weak(rename_to = this)]
            self,
            #[weak]
            entry,
            move |_| {
                if let Some(snapshot) = &*this.last.borrow() {
                    entry.show(snapshot);
                }
            }
        ));
        let mut entries = self.entries.borrow_mut();
        let at = entries
            .iter()
            .position(|e| e.module > module)
            .unwrap_or(entries.len());
        self.sidebar
            .insert(&entry.row, i32::try_from(at).unwrap_or(-1));
        entries.insert(at, entry);
    }

    fn remove(&self, id: &str) {
        let mut entries = self.entries.borrow_mut();
        if let Some(at) = entries.iter().position(|e| e.page.id() == id) {
            let entry = entries.remove(at);
            drop(entries);
            self.sidebar.remove(&entry.row);
            self.stack.remove(&entry.frame);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.borrow().is_empty()
    }

    /// The id and title of every page, in sidebar order.
    pub fn list(&self) -> Vec<(String, String)> {
        self.entries
            .borrow()
            .iter()
            .map(|e| (e.page.id().to_owned(), e.page.title()))
            .collect()
    }

    /// Open the search: on the page on screen when it has one, otherwise on
    /// the first that does. `show` brings the content into view.
    pub fn search(&self, show: impl FnOnce()) {
        let open = self.stack.visible_child_name();
        let entries = self.entries.borrow().clone();
        let searchable = || entries.iter().filter(|e| e.page.has_search());
        let target = searchable()
            .find(|e| open.as_deref() == Some(e.page.id()))
            .or_else(|| searchable().next());
        if let Some(entry) = target {
            self.sidebar.select_row(Some(&entry.row));
            show();
            entry.page.focus_search();
        }
    }

    /// Feed a snapshot to every page.
    pub fn update(self: &Rc<Self>, snapshot: Snapshot) {
        self.sync(&snapshot);
        let entries = self.entries.borrow().clone();
        for entry in &entries {
            entry.page.record(&snapshot);
            let has_data = entry.page.has_data(&snapshot);
            entry.frame.set_has_data(has_data);
            if entry.frame.is_mapped() {
                entry.show(&snapshot);
            }
        }
        self.last.replace(Some(snapshot));
        if self.sidebar.is_mapped() {
            self.show_rows();
        }
    }

    /// Add and take away pages, and follow titles that change with it.
    fn sync(self: &Rc<Self>, snapshot: &Snapshot) {
        let open = self.stack.visible_child_name();
        for (module, sync) in &self.sync {
            let changes = sync(snapshot, open.as_deref());
            if changes.add.is_empty() && changes.remove.is_empty() {
                continue;
            }
            for id in changes.remove {
                tracing::info!(page = id, "page removed");
                self.remove(id);
            }
            for page in changes.add {
                tracing::info!(page = page.id(), "page added");
                self.add(*module, page);
            }
            for entry in self.entries.borrow().iter() {
                let title = entry.page.title();
                if entry.row.title() == title {
                    continue;
                }
                entry.row.set_title(&title);
                // Over the content too, when it is the page on screen.
                let content = self.stack.ancestor(adw::NavigationPage::static_type());
                if let (true, Some(content)) = (
                    open.as_deref() == Some(entry.page.id()),
                    content.and_downcast::<adw::NavigationPage>(),
                ) {
                    content.set_title(&title);
                }
            }
        }
    }

    /// The number under each title in the sidebar.
    fn show_rows(&self) {
        let last = self.last.borrow();
        let Some(snapshot) = &*last else { return };
        for entry in self.entries.borrow().iter() {
            let text = if entry.frame.is_unavailable() {
                String::from("Unavailable")
            } else {
                entry.page.summary(snapshot).unwrap_or_default()
            };
            set_subtitle(&entry.row, &text);
        }
    }

    /// No more snapshots will come (the sampler died): say so on every page
    /// instead of leaving frozen numbers.
    pub fn stopped(&self) {
        for entry in self.entries.borrow().iter() {
            while !entry.frame.set_has_data(false) {}
        }
        self.show_rows();
    }
}

/// Give freed memory back once the page that just opened has settled, on a
/// thread of its own. Opening several pages in a row does it once.
fn release_memory_later() {
    thread_local! {
        static OPENED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    let this = OPENED.get().wrapping_add(1);
    OPENED.set(this);
    glib::timeout_add_seconds_local_once(3, move || {
        if OPENED.get() == this {
            gio::spawn_blocking(tuxvitals_core::release_free_memory);
        }
    });
}

impl Entry {
    fn show(&self, snapshot: &Snapshot) {
        if !self.frame.is_unavailable() {
            self.page.update(snapshot);
        }
    }
}
