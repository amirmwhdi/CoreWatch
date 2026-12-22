//! Builds the main window from the module list and feeds it snapshots.
//!
//! The layout lives in `data/ui/stable/window.blp` (the `CwWindow` template).
//! This file never names a resource: it only loops over `modules::all()`.

use crate::modules::{self, ResourcePage};
use crate::settings::{AppSettings, StartPage};
use crate::widgets::PageFrame;
use crate::{alerts, config, logging, sampling, settings, toast};
use adw::prelude::*;
use adw::subclass::prelude::*;
use corewatch_core::{Sampler, Snapshot, SysRoot};
use gtk::{gio, glib};
use std::cell::Cell;
use std::rc::Rc;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/amirmwhdi/Corewatch/ui/window.ui")]
    pub struct Window {
        #[template_child]
        pub toasts: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub split_view: TemplateChild<adw::NavigationSplitView>,
        #[template_child]
        pub sidebar: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub content_page: TemplateChild<adw::NavigationPage>,
        #[template_child]
        pub main_stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub stack: TemplateChild<gtk::Stack>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Window {
        const NAME: &'static str = "CwWindow";
        type Type = super::Window;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Window {}
    impl WidgetImpl for Window {}
    impl WindowImpl for Window {}
    impl ApplicationWindowImpl for Window {}
    impl AdwApplicationWindowImpl for Window {}
}

glib::wrapper! {
    pub struct Window(ObjectSubclass<imp::Window>)
        @extends adw::ApplicationWindow, gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
            gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl Window {
    pub fn new(app: &adw::Application) -> Self {
        glib::Object::builder().property("application", app).build()
    }
}

/// The pages: what fills each, its frame in the stack, its sidebar row.
type Pages = Vec<(Box<dyn ResourcePage>, PageFrame, adw::ActionRow)>;

/// The one window, if Corewatch has made it (it may be hidden).
fn main_window(app: &adw::Application) -> Option<Window> {
    app.windows()
        .into_iter()
        .find_map(|w| w.downcast::<Window>().ok())
}

/// Show the window: a new one, or the one there is when Corewatch is opened
/// while it runs (also when it only watches from the background).
pub fn present(app: &adw::Application) {
    match main_window(app) {
        Some(window) => show(&window),
        None => show(&open(app)),
    }
}

/// Start without showing the window, to watch from the background. `false`
/// when that is turned off in Preferences, and nothing was started.
pub fn start_hidden(app: &adw::Application) -> bool {
    let alerts = AppSettings::load().alerts;
    if !(alerts.enabled && alerts.background) {
        return false;
    }
    if main_window(app).is_none() {
        open(app);
        sampling::set_hidden(true);
    }
    true
}

fn show(window: &Window) {
    sampling::set_hidden(false);
    window.present();
    if let Some(app) = window.application() {
        app.withdraw_notification(BACKGROUND_NOTE);
    }
}

/// Build the window and start sampling.
fn open(app: &adw::Application) -> Window {
    let root = SysRoot::from_env();
    logging::log_startup_banner(&root);
    let settings = AppSettings::load();
    apply_settings(&settings);
    crate::drive_smart::start();

    let mut sampler = Sampler::new(root.clone(), settings.speed.as_duration());

    let window = Window::new(app);
    remember_size(&window, &settings);
    settings::on_problem(glib::clone!(
        #[weak]
        window,
        move |text| tell_problem(&window, text)
    ));
    let ui = window.imp();
    let stack = ui.stack.get();
    let sidebar = ui.sidebar.get();

    // Each module: collector into the sampler, page into the stack, row into the sidebar.
    let mut pages: Vec<(Box<dyn ResourcePage>, PageFrame, adw::ActionRow)> = Vec::new();
    for module in modules::all() {
        let first = (module.page)();
        let id = first.id();
        match module
            .collector
            .map_or(Ok(None), |new| new(&root).map(Some))
        {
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
        let module_pages = match module.pages {
            Some(make) => make(&root),
            None => vec![first],
        };
        for page in module_pages {
            let frame = PageFrame::new(&page.widget());
            stack.add_named(&frame, Some(page.id()));

            let row = adw::ActionRow::builder()
                .title(page.title())
                // A tap opens the page again in a narrow window.
                .activatable(true)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(page.icon_name()));
            row.set_widget_name(page.id());
            sidebar.append(&row);
            pages.push((page, frame, row));
        }
    }
    ui.main_stack
        .set_visible_child_name(if pages.is_empty() { "empty" } else { "pages" });

    let pages = Rc::new(pages);
    connect_sidebar(&window);
    select_start_page(&window, &settings);
    add_app_actions(app, &window, &pages);
    add_page_actions(app, &window, &pages);
    crate::shortcuts::set_accels(app);
    connect_close(&window);

    // Sample and feed every page from the channel.
    let (tx, rx) = async_channel::bounded::<Snapshot>(1);
    match sampler.spawn(tx) {
        Ok(handle) => {
            sampling::started(handle);
            glib::spawn_future_local(feed(app.downgrade(), pages, rx));
        }
        Err(error) => {
            tracing::error!(%error, "cannot start the sampler thread");
            unavailable(&pages);
            tell_problem(&window, &format!("Could not start reading: {error}"));
        }
    }
    window
}

/// What of the settings the whole app uses.
fn apply_settings(settings: &AppSettings) {
    settings.apply_theme();
    crate::format::set_units(settings.units);
    crate::widgets::graph::set_history(settings.speed.history_points(settings.history_minutes));
    crate::widgets::graph::set_smooth(settings.smooth_graphs);
    crate::widgets::graph::follow_power_saver();
    if let Some(display) = gtk::gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        theme.add_resource_path("/io/github/amirmwhdi/Corewatch/icons");
    }
    gtk::Window::set_default_icon_name(config::APP_ID);
}

/// Show a sentence about something that went wrong, in Preferences when it
/// is open: its dialog covers the window.
fn tell_problem(window: &Window, text: &str) {
    let toast = toast::plain(text);
    match window
        .visible_dialog()
        .and_downcast::<adw::PreferencesDialog>()
    {
        Some(dialog) => dialog.add_toast(toast),
        None => window.imp().toasts.add_toast(toast),
    }
}

/// Every row of the sidebar.
fn rows(sidebar: &gtk::ListBox) -> impl Iterator<Item = gtk::ListBoxRow> + '_ {
    (0..).map_while(|i| sidebar.row_at_index(i))
}

/// Selecting a row fills the page beside the sidebar. In a narrow window,
/// where only one of them shows, the arrow keys move through the sidebar and
/// a tap or Enter goes to the page, also to the one that was open before.
fn connect_sidebar(window: &Window) {
    let ui = window.imp();
    let split = ui.split_view.get();
    ui.sidebar.connect_row_selected(glib::clone!(
        #[weak(rename_to = stack)]
        ui.stack,
        #[weak]
        split,
        #[weak(rename_to = content_page)]
        ui.content_page,
        move |_, row| {
            let Some(row) = row else { return };
            stack.set_visible_child_name(&row.widget_name());
            if let Some(row) = row.downcast_ref::<adw::ActionRow>() {
                content_page.set_title(&row.title());
            }
            if !split.is_collapsed() {
                // The page to show should the window get narrow.
                split.set_show_content(true);
            }
        }
    ));
    ui.sidebar
        .connect_row_activated(move |_, _| split.set_show_content(true));
}

/// Open on the chosen page, or where the user left off; the first page when
/// that page is not available on this machine.
fn select_start_page(window: &Window, settings: &AppSettings) {
    let start = match &settings.start_page {
        StartPage::Last => settings.last_page.as_str(),
        StartPage::Page(id) => id.as_str(),
    };
    if !open_page(window, start) {
        let sidebar = &window.imp().sidebar;
        sidebar.select_row(sidebar.row_at_index(0).as_ref());
        window.imp().split_view.set_show_content(true);
    }
}

/// Go to the page `id`; `false` when there is none.
fn open_page(window: &Window, id: &str) -> bool {
    let ui = window.imp();
    let row = rows(&ui.sidebar).find(|row| row.widget_name() == id);
    if let Some(row) = &row {
        ui.sidebar.select_row(Some(row));
        ui.split_view.set_show_content(true);
    }
    row.is_some()
}

/// Add an action without a parameter.
fn add_action(app: &adw::Application, name: &str, f: impl Fn() + 'static) {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| f());
    app.add_action(&action);
}

/// The main menu's actions, and those of notifications and banners.
fn add_app_actions(app: &adw::Application, window: &Window, pages: &Rc<Pages>) {
    add_action(
        app,
        "preferences",
        glib::clone!(
            #[weak]
            window,
            #[weak]
            pages,
            move || {
                let list: Vec<(String, String)> = pages
                    .iter()
                    .map(|(page, _, _)| (page.id().to_owned(), page.title()))
                    .collect();
                crate::preferences::PreferencesDialog::new(&list).present(Some(&window));
            }
        ),
    );
    add_action(
        app,
        "shortcuts",
        glib::clone!(
            #[weak]
            window,
            move || crate::compat::show_shortcuts(window.upcast_ref(), crate::shortcuts::groups())
        ),
    );
    add_action(
        app,
        "about",
        glib::clone!(
            #[weak]
            window,
            move || about().present(Some(&window))
        ),
    );
    // Quit ends Corewatch, also when it keeps watching in the background.
    add_action(
        app,
        "quit",
        glib::clone!(
            #[weak]
            app,
            #[weak]
            window,
            move || {
                save_last_page(&window);
                app.quit();
            }
        ),
    );
    // The banner's "Details" button: open the folder with the log file.
    add_action(
        app,
        "show-log",
        glib::clone!(
            #[weak]
            window,
            move || {
                let dir = gio::File::for_path(logging::log_dir());
                gtk::FileLauncher::new(Some(&dir)).launch(
                    Some(&window),
                    gio::Cancellable::NONE,
                    |result| {
                        if let Err(error) = result {
                            tracing::warn!(%error, "cannot open the log folder");
                        }
                    },
                );
            }
        ),
    );
    // A busy app's alert: "Do Not Tell Again".
    let ignore = gio::SimpleAction::new("ignore-busy", Some(glib::VariantTy::STRING));
    ignore.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, param| {
            if let Some(id) = param.and_then(|p| p.str()) {
                alerts::ignore_busy(app.upcast_ref(), id);
            }
        }
    ));
    app.add_action(&ignore);
    // Nothing takes the alerts back, or writes the settings, once Corewatch
    // is gone.
    app.connect_shutdown(|app| {
        sampling::stop();
        alerts::withdraw_all(app.upcast_ref());
        app.withdraw_notification(BACKGROUND_NOTE);
        settings::flush();
    });
}

/// The actions that go to a page.
fn add_page_actions(app: &adw::Application, window: &Window, pages: &Rc<Pages>) {
    // Overview cards and alerts open their page: `app.show-page("cpu")`.
    let show_page = gio::SimpleAction::new("show-page", Some(glib::VariantTy::STRING));
    show_page.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, param| {
            // An alert's notification may come while the window is hidden.
            show(&window);
            if let Some(id) = param.and_then(|p| p.str()) {
                open_page(&window, id);
            }
        }
    ));
    app.add_action(&show_page);

    // Ctrl+1 … Ctrl+9: the pages in sidebar order.
    let show_page_number = gio::SimpleAction::new("show-page-number", Some(glib::VariantTy::INT32));
    show_page_number.connect_activate(glib::clone!(
        #[weak]
        window,
        move |_, param| {
            // `(2)` in an action name is an int32, so the type must be one.
            let row = param
                .and_then(|p| p.get::<i32>())
                .and_then(|n| window.imp().sidebar.row_at_index(n - 1));
            if let Some(row) = row {
                open_page(&window, &row.widget_name());
            }
        }
    ));
    app.add_action(&show_page_number);

    // Ctrl+F: search on the open page, otherwise on the first page that has
    // a search (the process list).
    add_action(
        app,
        "find",
        glib::clone!(
            #[weak]
            window,
            #[weak]
            pages,
            move || {
                let open = window.imp().stack.visible_child_name();
                let searchable = || pages.iter().filter(|(page, _, _)| page.has_search());
                let target = searchable()
                    .find(|(page, _, _)| open.as_deref() == Some(page.id()))
                    .or_else(|| searchable().next());
                if let Some((page, _, _)) = target {
                    open_page(&window, page.id());
                    page.focus_search();
                }
            }
        ),
    );
}

/// Show every snapshot until the channel closes.
async fn feed(
    app: glib::WeakRef<adw::Application>,
    pages: Rc<Pages>,
    snapshots: async_channel::Receiver<Snapshot>,
) {
    while let Ok(snapshot) = snapshots.recv().await {
        if let Some(app) = app.upgrade() {
            alerts::check(app.upcast_ref(), &snapshot);
        }
        for (page, frame, row) in pages.iter() {
            if frame.set_has_data(page.has_data(&snapshot)) {
                row.set_subtitle(UNAVAILABLE);
                continue;
            }
            page.update(&snapshot);
            match page.summary(&snapshot) {
                Some(text) => row.set_subtitle(&text),
                // A page without a summary has data again.
                None if row.subtitle().as_deref() == Some(UNAVAILABLE) => row.set_subtitle(""),
                None => {}
            }
        }
    }
    // The channel closed. When Corewatch stopped the sampler this is the
    // normal end; otherwise its thread died, and every page shows "Data
    // unavailable" instead of frozen numbers.
    if sampling::running() {
        tracing::error!("the sampler thread stopped");
        unavailable(&pages);
    }
}

/// The subtitle of a page without data.
const UNAVAILABLE: &str = "Unavailable";

/// Show every page as one without data.
fn unavailable(pages: &Pages) {
    for (_, frame, row) in pages {
        while !frame.set_has_data(false) {}
        row.set_subtitle(UNAVAILABLE);
    }
}

/// Closing the window ends Corewatch, or hides it when it is to keep
/// watching: hidden, it reads less often, the pages draw nothing and the
/// process list is not scanned every time.
fn connect_close(window: &Window) {
    let told = Cell::new(false);
    window.connect_close_request(move |window| {
        save_last_page(window);
        let alerts = AppSettings::load().alerts;
        if alerts.enabled && alerts.background {
            window.set_visible(false);
            sampling::set_hidden(true);
            if !told.replace(true) {
                tell_background(window);
            }
            return glib::Propagation::Stop;
        }
        // The channel closes, and the update loop ends.
        sampling::stop();
        glib::Propagation::Proceed
    });
}

/// Open at the size the window had when last resized (and maximized if it
/// was), and keep that size.
fn remember_size(window: &Window, settings: &AppSettings) {
    if let Some((width, height)) = settings.window_size {
        window.set_default_size(width, height);
    }
    if settings.window_maximized {
        window.maximize();
    }
    // Many times a second while the window is dragged: the file is written
    // once it rests (see `AppSettings::save`).
    let save = |window: &Window| {
        let maximized = window.is_maximized();
        // A maximized window keeps the size it returns to.
        let size = (!maximized)
            .then(|| window.default_size())
            .filter(|(width, height)| *width > 0 && *height > 0);
        AppSettings::change(|s| {
            s.window_maximized = maximized;
            s.window_size = size.or(s.window_size);
        });
    };
    for property in ["default-width", "default-height", "maximized"] {
        window.connect_notify_local(Some(property), move |window, _| save(window));
    }
}

/// Remember the open page for "Open On: Last Opened Page".
fn save_last_page(window: &Window) {
    if let Some(id) = window.imp().stack.visible_child_name() {
        AppSettings::change(|s| s.last_page = id.into());
    }
}

/// The notification that Corewatch runs without its window.
const BACKGROUND_NOTE: &str = "background";

/// The first time the window hides, say that Corewatch still runs.
fn tell_background(window: &Window) {
    let Some(app) = window.application() else {
        return;
    };
    let notification = gio::Notification::new("Corewatch keeps watching");
    notification.set_body(Some(
        "It runs in the background and sends alerts. Open it again to see everything, or quit it from its menu.",
    ));
    notification.set_default_action("app.show-page::overview");
    notification.add_button("Quit", "app.quit");
    app.send_notification(Some(BACKGROUND_NOTE), &notification);
}

/// The About dialog, with the newest release's notes and a link to the
/// source this build came from.
fn about() -> adw::AboutDialog {
    let about = adw::AboutDialog::builder()
        .application_name("Corewatch")
        .application_icon(config::APP_ID)
        .version(config::VERSION)
        .copyright("© 2026 Amirmahdi and contributors")
        .license_type(gtk::License::Gpl30)
        .developer_name("Amirmahdi")
        .developers(["Amirmahdi https://github.com/amirmwhdi", "Ehsan Fazli"])
        .website("https://github.com/amirmwhdi/CoreWatch")
        .issue_url("https://github.com/amirmwhdi/CoreWatch/issues")
        .release_notes_version(config::RELEASE_VERSION)
        .release_notes(config::RELEASE_NOTES)
        .build();
    if !config::COMMIT.is_empty() {
        about.add_link(
            "Source of This Build",
            &format!(
                "https://github.com/amirmwhdi/CoreWatch/commit/{}",
                config::COMMIT
            ),
        );
    }
    about
}

/// Moving through the sidebar in a wide and a narrow window. Needs GTK, which
/// one thread may use: called from the template test.
#[cfg(test)]
pub(crate) fn check_sidebar(app: &adw::Application) {
    let window = Window::new(app);
    let ui = window.imp();
    for id in ["overview", "cpu"] {
        ui.stack.add_named(&gtk::Label::new(Some(id)), Some(id));
        let row = adw::ActionRow::builder()
            .title(id)
            .activatable(true)
            .build();
        row.set_widget_name(id);
        ui.sidebar.append(&row);
    }
    connect_sidebar(&window);
    let settings = AppSettings {
        start_page: StartPage::Page("not here".into()),
        ..AppSettings::default()
    };
    select_start_page(&window, &settings);
    let page = || ui.stack.visible_child_name().unwrap_or_default();
    assert_eq!(page(), "overview");
    assert!(ui.split_view.shows_content());

    ui.split_view.set_collapsed(true);
    // Back to the sidebar, and into the page that was open.
    ui.split_view.set_show_content(false);
    let row = |i| ui.sidebar.row_at_index(i).unwrap();
    ui.sidebar.emit_by_name::<()>("row-activated", &[&row(0)]);
    assert!(ui.split_view.shows_content());
    // The arrow keys select, and do not leave the sidebar.
    ui.split_view.set_show_content(false);
    ui.sidebar.select_row(Some(&row(1)));
    assert_eq!(page(), "cpu");
    assert!(!ui.split_view.shows_content());
    assert!(!open_page(&window, "nowhere"));
    assert!(open_page(&window, "overview"));
    assert!(ui.split_view.shows_content());
    window.destroy();
}
