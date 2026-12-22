//! The search and the toolbar's filters of the process list.
//!
//! The same filters run on the apps and on the processes under each app. An
//! app shows when it or one of its processes matches; when the app itself
//! matches a search, all of its processes show under it.

use super::row::ProcessRow;
use adw::prelude::*;
use gtk::glib;
use tuxvitals_core::process::current_uid;

pub(super) struct Filters {
    all: gtk::EveryFilter,
    /// Each filter, and whether it is in use.
    each: Vec<(gtk::CustomFilter, Box<dyn Fn() -> bool>)>,
}

impl Filters {
    pub fn new(
        search: &gtk::SearchEntry,
        mine: &gtk::ToggleButton,
        gpu_only: &gtk::ToggleButton,
        group: &gtk::ToggleButton,
    ) -> Self {
        let query = |entry: &gtk::SearchEntry| entry.text().trim().to_owned();
        let by_search = custom(glib::clone!(
            #[weak]
            search,
            #[weak]
            group,
            #[upgrade_or]
            true,
            move |row| {
                let query = Query::new(&search.text());
                if row.is_group() {
                    return query.finds(&row.group_name(), "", None)
                        || any_child(row, |r| query.finds_process(r));
                }
                query.finds_process(row)
                    || (group.is_active() && query.finds(&row.app_name(), "", None))
            }
        ));
        search.connect_search_changed(glib::clone!(
            #[weak]
            by_search,
            move |_| by_search.changed(gtk::FilterChange::Different)
        ));
        let my_uid = current_uid();
        let owner = toggled(mine, move |r| r.uid() == my_uid);
        let gpu = toggled(gpu_only, |r| r.gpu() > 0.0 || r.gpu_memory() > 0);

        let all = gtk::EveryFilter::new();
        for filter in [&by_search, &owner, &gpu] {
            all.append(filter.clone());
        }
        let (search, mine, gpu_only) = (search.clone(), mine.clone(), gpu_only.clone());
        Self {
            all,
            each: vec![
                (by_search, Box::new(move || !query(&search).is_empty())),
                (owner, Box::new(move || mine.is_active())),
                (gpu, Box::new(move || gpu_only.is_active())),
            ],
        }
    }

    /// All of them together.
    pub fn all(&self) -> &gtk::Filter {
        self.all.upcast_ref()
    }

    /// Whether any filter is in use.
    pub fn active(&self) -> bool {
        self.each.iter().any(|(_, active)| active())
    }

    /// Run the filters in use again: the rows' values have changed.
    pub fn run(&self) {
        for (filter, _) in self.each.iter().filter(|(_, active)| active()) {
            filter.changed(gtk::FilterChange::Different);
        }
    }

    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.all.connect_changed(move |_, _| f());
    }
}

fn custom(f: impl Fn(&ProcessRow) -> bool + 'static) -> gtk::CustomFilter {
    gtk::CustomFilter::new(move |item| item.downcast_ref::<ProcessRow>().is_some_and(&f))
}

/// While `toggle` is on, only the processes that are `f`, and their apps.
fn toggled(
    toggle: &gtk::ToggleButton,
    f: impl Fn(&ProcessRow) -> bool + 'static,
) -> gtk::CustomFilter {
    let filter = custom(glib::clone!(
        #[weak]
        toggle,
        #[upgrade_or]
        true,
        move |row| !toggle.is_active()
            || if row.is_group() {
                any_child(row, &f)
            } else {
                f(row)
            }
    ));
    toggle.connect_toggled(glib::clone!(
        #[weak]
        filter,
        move |_| filter.changed(gtk::FilterChange::Different)
    ));
    filter
}

/// Whether one of a group row's processes is `f`.
fn any_child(row: &ProcessRow, f: impl Fn(&ProcessRow) -> bool) -> bool {
    row.children().is_some_and(|children| {
        children
            .iter::<ProcessRow>()
            .flatten()
            .any(|child| f(&child))
    })
}

/// What the user typed, ready to compare.
struct Query(String);

impl Query {
    fn new(text: &str) -> Self {
        Self(text.trim().to_lowercase())
    }

    fn finds_process(&self, row: &ProcessRow) -> bool {
        self.finds(&row.name(), &row.user(), Some(&row.pid_text()))
    }

    /// Whether the name contains it, it is the user's whole name (a part of
    /// it would match every process of the user), or the process ID starts
    /// with it. Everything matches an empty search.
    fn finds(&self, name: &str, user: &str, pid: Option<&str>) -> bool {
        self.0.is_empty()
            || name.to_lowercase().contains(&self.0)
            || user.to_lowercase() == self.0
            || (self.0.bytes().all(|b| b.is_ascii_digit())
                && pid.is_some_and(|pid| pid.starts_with(&self.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::Query;

    fn finds(query: &str, name: &str, user: &str, pid: Option<&str>) -> bool {
        Query::new(query).finds(name, user, pid)
    }

    #[test]
    fn search_by_name_user_or_process_id() {
        let firefox = |query| finds(query, "Firefox", "amir", Some("4242"));
        assert!(firefox(""));
        assert!(firefox(" fire "));
        assert!(firefox("FOX"));
        assert!(firefox("42"));
        assert!(!firefox("24"));
        assert!(firefox("Amir"));
        assert!(!firefox("ami"), "a part of a user's name is no search");
        assert!(!finds("fire", "bash", "root", Some("1")));
        // Digits in a name still match the name.
        assert!(finds("3", "python3", "root", Some("900")));
    }

    #[test]
    fn an_app_has_no_process_id_to_find() {
        assert!(!finds("0", "Firefox", "", None));
        assert!(!finds("12", "Firefox", "", None));
        assert!(finds("fire", "Firefox", "", None));
    }
}
