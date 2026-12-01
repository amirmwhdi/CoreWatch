//! Preferences dialog for Corewatch.
//!
//! Every row saves at once and takes effect on the next tick: units through
//! `format::set_units`, the graph length through `widgets::graph::set_history`.

use crate::format::{self, NetworkUnits, SizeUnits, TemperatureUnit};
use crate::settings::{AppSettings, StartPage, ThemeMode, UpdateSpeed};
use adw::prelude::*;
use adw::subclass::prelude::*;
use corewatch_core::SamplerHandle;
use gtk::glib;
use std::cell::RefCell;
use std::rc::Rc;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/amirmwhdi/Corewatch/ui/preferences.ui")]
    pub struct PreferencesDialog {
        #[template_child]
        pub theme_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub start_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub interval_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub history_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub smooth_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub temperature_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub sizes_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub network_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub alerts_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub alert_temp_row: TemplateChild<adw::SpinRow>,
        #[template_child]
        pub alert_memory_row: TemplateChild<adw::SpinRow>,
        #[template_child]
        pub alert_disk_row: TemplateChild<adw::SpinRow>,
        #[template_child]
        pub alert_busy_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub alert_gpu_limit_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub alert_gpu_memory_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub alert_gpu_slowdown_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub background_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub admin_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub admin_button: TemplateChild<gtk::Button>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PreferencesDialog {
        const NAME: &'static str = "CwPreferencesDialog";
        type Type = super::PreferencesDialog;
        type ParentType = adw::PreferencesDialog;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PreferencesDialog {}
    impl WidgetImpl for PreferencesDialog {}
    impl AdwDialogImpl for PreferencesDialog {}
    impl PreferencesDialogImpl for PreferencesDialog {}
}

glib::wrapper! {
    pub struct PreferencesDialog(ObjectSubclass<imp::PreferencesDialog>)
        @extends adw::PreferencesDialog, adw::Dialog, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// Load the settings, change them with `f`, save, and apply what changed.
fn update(f: impl FnOnce(&mut AppSettings)) -> AppSettings {
    let mut settings = AppSettings::load();
    f(&mut settings);
    settings.save();
    settings
}

impl PreferencesDialog {
    /// `pages` are the (id, title) of the pages in the sidebar, in order.
    pub fn new(
        sampler_handle: Rc<RefCell<Option<SamplerHandle>>>,
        pages: &[(String, String)],
    ) -> Self {
        let dialog: Self = glib::Object::builder().build();
        let imp = dialog.imp();
        let settings = AppSettings::load();

        imp.theme_row.set_selected(settings.theme as u32);
        imp.theme_row.connect_selected_notify(|row| {
            update(|s| s.theme = ThemeMode::from_index(row.selected())).apply_theme();
        });

        // "Last Opened Page" first, then every page by its sidebar title.
        let start_ids: Vec<Option<String>> = std::iter::once(None)
            .chain(pages.iter().map(|(id, _)| Some(id.clone())))
            .collect();
        let titles: Vec<String> = std::iter::once(String::from("Last Opened Page"))
            .chain(pages.iter().map(|(_, title)| title.clone()))
            .collect();
        let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
        imp.start_row
            .set_model(Some(&gtk::StringList::new(&titles)));
        let selected = match &settings.start_page {
            StartPage::Last => 0,
            StartPage::Page(id) => start_ids
                .iter()
                .position(|s| s.as_deref() == Some(id))
                .unwrap_or(0),
        };
        imp.start_row
            .set_selected(u32::try_from(selected).unwrap_or(0));
        imp.start_row.connect_selected_notify(move |row| {
            let choice = start_ids.get(row.selected() as usize).cloned().flatten();
            update(|s| {
                s.start_page = match choice {
                    Some(id) => StartPage::Page(id),
                    None => StartPage::Last,
                }
            });
        });

        let minutes = crate::settings::HISTORY_MINUTES;
        imp.history_row.set_selected(
            minutes
                .iter()
                .position(|m| *m == settings.history_minutes)
                .unwrap_or(0) as u32,
        );
        imp.history_row.connect_selected_notify(move |row| {
            let Some(&m) = minutes.get(row.selected() as usize) else {
                return;
            };
            let settings = update(|s| s.history_minutes = m);
            crate::widgets::graph::set_history(settings.speed.history_points(m));
        });

        imp.smooth_row.set_active(settings.smooth_graphs);
        imp.smooth_row.connect_active_notify(|row| {
            let settings = update(|s| s.smooth_graphs = row.is_active());
            crate::widgets::graph::set_smooth(settings.smooth_graphs);
        });

        imp.interval_row.set_selected(settings.speed as u32);
        imp.interval_row.connect_selected_notify(move |row| {
            let settings = update(|s| s.speed = UpdateSpeed::from_index(row.selected()));
            // The same minute at a new interval: a different number of points.
            crate::widgets::graph::set_history(
                settings.speed.history_points(settings.history_minutes),
            );
            if let Some(handle) = sampler_handle.borrow().as_ref() {
                handle.set_interval(settings.speed.as_duration());
            }
        });

        let units = settings.units;
        imp.temperature_row
            .set_selected(u32::from(units.temperature == TemperatureUnit::Fahrenheit));
        imp.temperature_row.connect_selected_notify(|row| {
            let settings = update(|s| {
                s.units.temperature = if row.selected() == 1 {
                    TemperatureUnit::Fahrenheit
                } else {
                    TemperatureUnit::Celsius
                }
            });
            format::set_units(settings.units);
        });

        imp.sizes_row
            .set_selected(u32::from(units.sizes == SizeUnits::Decimal));
        imp.sizes_row.connect_selected_notify(|row| {
            let settings = update(|s| {
                s.units.sizes = if row.selected() == 1 {
                    SizeUnits::Decimal
                } else {
                    SizeUnits::Binary
                }
            });
            format::set_units(settings.units);
        });

        imp.network_row
            .set_selected(u32::from(units.network == NetworkUnits::Bits));
        imp.network_row.connect_selected_notify(|row| {
            let settings = update(|s| {
                s.units.network = if row.selected() == 1 {
                    NetworkUnits::Bits
                } else {
                    NetworkUnits::Bytes
                }
            });
            format::set_units(settings.units);
        });

        // Alerts. The temperature limit is shown in the chosen unit and
        // kept in °C.
        let a = settings.alerts;
        let fahrenheit = units.temperature == TemperatureUnit::Fahrenheit;
        let shown = move |c: f32| if fahrenheit { c * 9.0 / 5.0 + 32.0 } else { c };
        let celsius = move |v: f64| {
            let v = v as f32;
            if fahrenheit {
                (v - 32.0) * 5.0 / 9.0
            } else {
                v
            }
        };
        imp.alerts_row.set_active(a.enabled);
        imp.alerts_row.connect_active_notify(|row| {
            update(|s| s.alerts.enabled = row.is_active());
        });
        let temp = &imp.alert_temp_row;
        temp.set_title(if fahrenheit {
            "Temperature Limit (°F)"
        } else {
            "Temperature Limit (°C)"
        });
        let (low, high) = if fahrenheit {
            (122.0, 230.0)
        } else {
            (50.0, 110.0)
        };
        temp.adjustment().set_lower(low);
        temp.adjustment().set_upper(high);
        temp.set_value(f64::from(shown(a.temperature_c)).round());
        temp.connect_value_notify(move |row| {
            update(|s| s.alerts.temperature_c = celsius(row.value()));
        });
        imp.alert_memory_row
            .set_value(f64::from(a.memory_share * 100.0).round());
        imp.alert_memory_row.connect_value_notify(|row| {
            update(|s| s.alerts.memory_share = row.value() as f32 / 100.0);
        });
        imp.alert_disk_row
            .set_value(f64::from(a.disk_share * 100.0).round());
        imp.alert_disk_row.connect_value_notify(|row| {
            update(|s| s.alerts.disk_share = row.value() as f32 / 100.0);
        });
        imp.alert_busy_row.set_active(a.busy_process);
        imp.alert_busy_row.connect_active_notify(|row| {
            update(|s| s.alerts.busy_process = row.is_active());
        });
        imp.alert_gpu_limit_row.set_active(a.gpu_limit);
        imp.alert_gpu_limit_row.connect_active_notify(|row| {
            update(|s| s.alerts.gpu_limit = row.is_active());
        });
        imp.alert_gpu_memory_row.set_active(a.gpu_memory);
        imp.alert_gpu_memory_row.connect_active_notify(|row| {
            update(|s| s.alerts.gpu_memory = row.is_active());
        });
        imp.alert_gpu_slowdown_row.set_active(a.gpu_slowdown);
        imp.alert_gpu_slowdown_row.connect_active_notify(|row| {
            update(|s| s.alerts.gpu_slowdown = row.is_active());
        });
        imp.background_row.set_active(a.background);
        imp.background_row.connect_active_notify(|row| {
            update(|s| s.alerts.background = row.is_active());
        });

        crate::admin::attach(&dialog, &imp.admin_row, &imp.admin_button);

        dialog
    }
}
