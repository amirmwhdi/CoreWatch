//! The table's rows as fixed places, filled anew when the order changes.
//!
//! Processes change places at nearly every update. Given the sorted list
//! itself, GTK takes each move for a row taken away and another one put in:
//! it throws row widgets away and makes new ones, a whole table's worth each
//! second, which is most of what the page costs. [`Places`] stands between the
//! two: its items are the first place, the second place, and so on, which
//! stay, and a move only changes which row of the tree a place shows. The
//! list view hears of places that are added or taken away at the end.

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};
use std::cell::{Cell, OnceCell, RefCell};

mod imp {
    use super::*;

    #[derive(Default, glib::Properties)]
    #[properties(wrapper_type = super::Place)]
    pub struct Place {
        /// The row of the tree in this place.
        #[property(get, nullable)]
        pub row: RefCell<Option<gtk::TreeListRow>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Place {
        const NAME: &'static str = "TvPlace";
        type Type = super::Place;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Place {}

    #[derive(Default)]
    pub struct Places {
        pub source: OnceCell<gio::ListModel>,
        pub places: RefCell<Vec<super::Place>>,
        pub filling: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Places {
        const NAME: &'static str = "TvPlaces";
        type Type = super::Places;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for Places {}

    impl ListModelImpl for Places {
        fn item_type(&self) -> glib::Type {
            super::Place::static_type()
        }

        fn n_items(&self) -> u32 {
            u32::try_from(self.places.borrow().len()).unwrap_or(u32::MAX)
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            let places = self.places.borrow();
            places.get(position as usize).map(|p| p.clone().upcast())
        }
    }

    impl Places {
        /// The source replaced `removed` rows at `position` by `added` ones.
        pub fn fill(&self, position: u32, removed: u32, added: u32) {
            let Some(source) = self.source.get() else {
                return;
            };
            self.filling.set(true);
            let row = |at: u32| source.item(at).and_downcast::<gtk::TreeListRow>();
            let (before, now) = (self.n_items(), source.n_items());
            // As many as before: the rows after them stayed where they were.
            let end = if removed == added {
                position + added
            } else {
                now
            };
            for at in position..end.min(before) {
                // Not borrowed while the place tells the table's cells.
                let place = self.places.borrow().get(at as usize).cloned();
                if let Some(place) = place {
                    place.set_row(row(at));
                }
            }
            if now < before {
                self.places.borrow_mut().truncate(now as usize);
                self.obj().items_changed(now, before - now, 0);
            } else if now > before {
                self.places.borrow_mut().extend((before..now).map(|at| {
                    let place = super::Place::default();
                    place.set_row(row(at));
                    place
                }));
                self.obj().items_changed(before, 0, now - before);
            }
            self.filling.set(false);
        }
    }
}

glib::wrapper! {
    /// One place of the table: the third row, whoever is third.
    pub struct Place(ObjectSubclass<imp::Place>);
}

impl Default for Place {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Place {
    fn set_row(&self, row: Option<gtk::TreeListRow>) {
        if *self.imp().row.borrow() != row {
            self.imp().row.replace(row);
            self.notify_row();
        }
    }
}

glib::wrapper! {
    pub struct Places(ObjectSubclass<imp::Places>) @implements gio::ListModel;
}

impl Places {
    /// Places for the rows of `source`, a list of tree rows.
    pub fn new(source: &impl IsA<gio::ListModel>) -> Self {
        let this: Self = glib::Object::new();
        let source = source.upcast_ref::<gio::ListModel>();
        // Just made: it has no source yet.
        let _ = this.imp().source.set(source.clone());
        source.connect_items_changed(glib::clone!(
            #[weak]
            this,
            move |_, position, removed, added| this.imp().fill(position, removed, added)
        ));
        this.imp().fill(0, 0, source.n_items());
        this
    }

    /// Whether the places are being filled right now: what the list view
    /// does then is not something the user did.
    pub fn filling(&self) -> bool {
        self.imp().filling.get()
    }
}

/// How places follow the list. Needs GTK, which one thread may use: called
/// from the template test.
#[cfg(test)]
pub(crate) fn check() {
    use gtk::{SortListModel, StringObject};
    use std::rc::Rc;

    let names = gio::ListStore::new::<StringObject>();
    for name in ["d", "b", "c"] {
        names.append(&StringObject::new(name));
    }
    let tree = gtk::TreeListModel::new(names.clone(), false, false, |_| None);
    let by_name = gtk::StringSorter::new(Some(gtk::PropertyExpression::new(
        StringObject::static_type(),
        gtk::Expression::NONE,
        "string",
    )));
    let sorted = SortListModel::new(
        Some(tree),
        Some(gtk::TreeListRowSorter::new(Some(by_name.clone()))),
    );
    let places = Places::new(&sorted);
    let changes = Rc::new(RefCell::new(Vec::new()));
    let log = changes.clone();
    places.connect_items_changed(move |_, at, removed, added| {
        log.borrow_mut().push((at, removed, added));
    });
    let shown = || -> String {
        let row = |i| places.item(i).and_downcast::<Place>()?.row()?.item();
        (0..places.n_items())
            .filter_map(|i| row(i).and_downcast::<StringObject>())
            .map(|s| s.string().to_string())
            .collect()
    };
    let first = places.item(0);
    assert_eq!(shown(), "bcd");
    // Another order: the same places, and the list view hears nothing.
    by_name.set_ignore_case(false);
    names.splice(0, 1, &[StringObject::new("a")]);
    assert_eq!(shown(), "abc");
    assert!(changes.borrow().iter().all(|&(at, ..)| at >= 2));
    assert_eq!(places.item(0), first);
    // More and fewer: only the end changes.
    changes.borrow_mut().clear();
    names.append(&StringObject::new("0"));
    assert_eq!(shown(), "0abc");
    names.remove(0);
    names.remove(0);
    assert_eq!(shown(), "0c");
    assert_eq!(*changes.borrow(), [(3, 0, 1), (3, 1, 0), (2, 1, 0)]);
    assert_eq!(places.item(0), first);
    assert!(!places.filling());
}
