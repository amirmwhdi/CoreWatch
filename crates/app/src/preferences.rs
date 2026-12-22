//! Preferences dialog for Corewatch.
//!
//! Every row takes effect at once (`AppSettings::change`): units through
//! `format::set_units`, the graph length through `widgets::graph::set_history`.

use crate::format::{self, NetworkUnits, SizeUnits, TemperatureUnit};
use crate::settings::{
    AlertSettings, AppSettings, StartPage, ThemeMode, UpdateSpeed, HISTORY_MINUTES,
    TEMPERATURE_LIMITS,
};
use crate::{autostart, sampling, toast};
use adw::prelude::*;
use adw::subclass::prelude::*;
use gtk::glib;
use std::cell::Cell;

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
        pub autostart_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub ignored_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub ignored_button: TemplateChild<gtk::Button>,
        /// Set while a row is filled, not changed by the user.
        pub filling: Cell<bool>,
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

/// Save an alert switch: `field` is the setting it stands for.
fn alert_switch(row: &adw::SwitchRow, on: bool, field: fn(&mut AlertSettings) -> &mut bool) {
    row.set_active(on);
    row.connect_active_notify(move |row| {
        AppSettings::change(|s| *field(&mut s.alerts) = row.is_active());
    });
}

/// Save a limit in percent: `field` is the share it stands for.
fn percent_limit(row: &adw::SpinRow, share: f32, field: fn(&mut AlertSettings) -> &mut f32) {
    row.set_value(f64::from(share * 100.0).round());
    row.connect_value_notify(move |row| {
        AppSettings::change(|s| *field(&mut s.alerts) = row.value() as f32 / 100.0);
    });
}

/// A choice between two units.
fn unit_choice<T: Copy + PartialEq + 'static>(
    row: &adw::ComboRow,
    current: T,
    units: [T; 2],
    set: fn(&mut format::Units, T),
) {
    row.set_selected(u32::from(current == units[1]));
    row.connect_selected_notify(move |row| {
        let unit = units[usize::from(row.selected() == 1)];
        let settings = AppSettings::change(|s| set(&mut s.units, unit));
        format::set_units(settings.units);
    });
}

/// A temperature in `unit`, from °C.
fn shown(celsius: f32, unit: TemperatureUnit) -> f64 {
    f64::from(match unit {
        TemperatureUnit::Celsius => celsius,
        TemperatureUnit::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
    })
}

/// The °C of a temperature in `unit`.
fn celsius(shown: f64, unit: TemperatureUnit) -> f32 {
    let v = shown as f32;
    match unit {
        TemperatureUnit::Celsius => v,
        TemperatureUnit::Fahrenheit => (v - 32.0) * 5.0 / 9.0,
    }
}

impl PreferencesDialog {
    /// `pages` are the (id, title) of the pages in the sidebar, in order.
    pub fn new(pages: &[(String, String)]) -> Self {
        let dialog: Self = glib::Object::builder().build();
        let settings = AppSettings::load();
        dialog.fill_general(&settings, pages);
        dialog.fill_units(&settings);
        dialog.fill_alerts(&settings);
        dialog.fill_background(&settings);
        let imp = dialog.imp();
        crate::admin::attach(&dialog, &imp.admin_row, &imp.admin_button);
        dialog
    }

    fn fill_general(&self, settings: &AppSettings, pages: &[(String, String)]) {
        let imp = self.imp();
        imp.theme_row.set_selected(settings.theme as u32);
        imp.theme_row.connect_selected_notify(|row| {
            AppSettings::change(|s| s.theme = ThemeMode::from_index(row.selected())).apply_theme();
        });

        // "Last Opened Page" first, then every page by its sidebar title.
        let titles: Vec<&str> = std::iter::once("Last Opened Page")
            .chain(pages.iter().map(|(_, title)| title.as_str()))
            .collect();
        imp.start_row
            .set_model(Some(&gtk::StringList::new(&titles)));
        let ids: Vec<String> = pages.iter().map(|(id, _)| id.clone()).collect();
        imp.start_row
            .set_selected(start_index(&settings.start_page, &ids));
        imp.start_row.connect_selected_notify(move |row| {
            let page = (row.selected() as usize)
                .checked_sub(1)
                .and_then(|i| ids.get(i));
            AppSettings::change(|s| {
                s.start_page = page.map_or(StartPage::Last, |id| StartPage::Page(id.clone()));
            });
        });

        let minutes = HISTORY_MINUTES
            .iter()
            .position(|m| *m == settings.history_minutes);
        imp.history_row.set_selected(minutes.unwrap_or(0) as u32);
        imp.history_row.connect_selected_notify(|row| {
            let Some(&minutes) = HISTORY_MINUTES.get(row.selected() as usize) else {
                return;
            };
            let settings = AppSettings::change(|s| s.history_minutes = minutes);
            crate::widgets::graph::set_history(settings.speed.history_points(minutes));
        });

        imp.smooth_row.set_active(settings.smooth_graphs);
        imp.smooth_row.connect_active_notify(|row| {
            let settings = AppSettings::change(|s| s.smooth_graphs = row.is_active());
            crate::widgets::graph::set_smooth(settings.smooth_graphs);
        });

        imp.interval_row.set_selected(settings.speed as u32);
        imp.interval_row.connect_selected_notify(|row| {
            let settings =
                AppSettings::change(|s| s.speed = UpdateSpeed::from_index(row.selected()));
            // The same minute at a new interval: a different number of points.
            crate::widgets::graph::set_history(
                settings.speed.history_points(settings.history_minutes),
            );
            sampling::refresh();
        });
    }

    fn fill_units(&self, settings: &AppSettings) {
        let imp = self.imp();
        let units = settings.units;
        unit_choice(
            &imp.temperature_row,
            units.temperature,
            [TemperatureUnit::Celsius, TemperatureUnit::Fahrenheit],
            |units, unit| units.temperature = unit,
        );
        // The alerts' limit is shown in the same unit.
        imp.temperature_row.connect_selected_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |_| dialog.show_temperature_limit()
        ));
        unit_choice(
            &imp.sizes_row,
            units.sizes,
            [SizeUnits::Binary, SizeUnits::Decimal],
            |units, unit| units.sizes = unit,
        );
        unit_choice(
            &imp.network_row,
            units.network,
            [NetworkUnits::Bytes, NetworkUnits::Bits],
            |units, unit| units.network = unit,
        );
    }

    fn fill_alerts(&self, settings: &AppSettings) {
        let imp = self.imp();
        let a = settings.alerts;
        alert_switch(&imp.alerts_row, a.enabled, |a| &mut a.enabled);
        alert_switch(&imp.alert_busy_row, a.busy_process, |a| &mut a.busy_process);
        alert_switch(&imp.alert_gpu_limit_row, a.gpu_limit, |a| &mut a.gpu_limit);
        alert_switch(&imp.alert_gpu_memory_row, a.gpu_memory, |a| {
            &mut a.gpu_memory
        });
        alert_switch(&imp.alert_gpu_slowdown_row, a.gpu_slowdown, |a| {
            &mut a.gpu_slowdown
        });
        percent_limit(&imp.alert_memory_row, a.memory_share, |a| {
            &mut a.memory_share
        });
        percent_limit(&imp.alert_disk_row, a.disk_share, |a| &mut a.disk_share);

        self.show_temperature_limit();
        imp.alert_temp_row.connect_value_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |row| {
                if dialog.imp().filling.get() {
                    return;
                }
                let unit = AppSettings::load().units.temperature;
                AppSettings::change(|s| s.alerts.temperature_c = celsius(row.value(), unit));
            }
        ));

        // The apps the user told the busy alert to leave alone.
        imp.ignored_row
            .set_visible(!settings.ignored_busy.is_empty());
        imp.ignored_row
            .set_subtitle(&settings.ignored_busy.join(", "));
        imp.ignored_button.connect_clicked(glib::clone!(
            #[weak(rename_to = row)]
            imp.ignored_row,
            move |_| {
                AppSettings::change(|s| s.ignored_busy.clear());
                row.set_visible(false);
            }
        ));
    }

    /// The temperature limit in the chosen unit; it is kept in °C.
    fn show_temperature_limit(&self) {
        let imp = self.imp();
        let settings = AppSettings::load();
        let unit = settings.units.temperature;
        let row = &imp.alert_temp_row;
        imp.filling.set(true);
        row.set_title(match unit {
            TemperatureUnit::Celsius => "Temperature Limit (°C)",
            TemperatureUnit::Fahrenheit => "Temperature Limit (°F)",
        });
        let adjustment = row.adjustment();
        // The new range first makes room for the new value, in any order.
        let (low, high) = (
            shown(*TEMPERATURE_LIMITS.start(), unit),
            shown(*TEMPERATURE_LIMITS.end(), unit),
        );
        adjustment.set_lower(low.min(adjustment.lower()));
        adjustment.set_upper(high.max(adjustment.upper()));
        adjustment.set_value(shown(settings.alerts.temperature_c, unit).round());
        adjustment.set_lower(low);
        adjustment.set_upper(high);
        imp.filling.set(false);
        let near = match unit {
            TemperatureUnit::Celsius => format!("{:.0} °C", crate::alerts::GPU_NEAR_LIMIT_C),
            TemperatureUnit::Fahrenheit => {
                format!("{:.0} °F", crate::alerts::GPU_NEAR_LIMIT_C * 9.0 / 5.0)
            }
        };
        imp.alert_gpu_limit_row.set_subtitle(&format::fmt(
            "A sensor of a graphics card, the junction too, within {near} of where the card slows down",
            &[("near", &near)],
        ));
    }

    /// Keep watching after the window closes, and from the login on.
    fn fill_background(&self, settings: &AppSettings) {
        let imp = self.imp();
        let background = &imp.background_row;
        let autostart = &imp.autostart_row;
        alert_switch(background, settings.alerts.background, |a| {
            &mut a.background
        });
        if !autostart::available() {
            autostart.set_sensitive(false);
            autostart.set_subtitle(
                "Not available in the Flatpak. Your desktop's own settings may have a list of programs to start at login.",
            );
            return;
        }
        autostart.set_active(autostart::enabled());
        // It starts without a window, which only makes sense while Corewatch
        // keeps watching without one.
        let possible = glib::clone!(
            #[weak(rename_to = alerts)]
            imp.alerts_row,
            #[weak]
            background,
            #[weak]
            autostart,
            move || autostart.set_sensitive(alerts.is_active() && background.is_active())
        );
        possible();
        for row in [&imp.alerts_row, background] {
            let possible = possible.clone();
            row.connect_active_notify(move |_| possible());
        }
        background.connect_active_notify(glib::clone!(
            #[weak]
            autostart,
            move |row| {
                if !row.is_active() {
                    autostart.set_active(false);
                }
            }
        ));
        autostart.connect_active_notify(glib::clone!(
            #[weak(rename_to = dialog)]
            self,
            move |row| {
                let on = row.is_active();
                if on == autostart::enabled() {
                    return;
                }
                if let Err(error) = autostart::set_enabled(on) {
                    tracing::warn!(%error, on, "cannot change the autostart entry");
                    dialog.add_toast(toast::plain(&format::fmt(
                        "Could not change what starts at login: {error}",
                        &[("error", &error)],
                    )));
                    row.set_active(!on);
                }
            }
        ));
    }
}

/// The row of the start page choice: 0 is the last opened page, then
/// the pages `ids`. A page this machine does not have shows as the first
/// one, which is what opens instead.
fn start_index(page: &StartPage, ids: &[String]) -> u32 {
    match page {
        StartPage::Last => 0,
        StartPage::Page(id) => {
            let index = ids.iter().position(|i| i == id).unwrap_or(0);
            u32::try_from(index + 1).unwrap_or(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_convert_between_units() {
        assert_eq!(shown(90.0, TemperatureUnit::Celsius), 90.0);
        assert_eq!(shown(90.0, TemperatureUnit::Fahrenheit), 194.0);
        for c in [50.0, 87.0, 110.0] {
            let back = celsius(
                shown(c, TemperatureUnit::Fahrenheit).round(),
                TemperatureUnit::Fahrenheit,
            );
            assert!((back - c).abs() < 0.6, "{c} became {back}");
        }
    }

    #[test]
    fn a_missing_start_page_shows_as_the_first() {
        let ids = ["overview".to_owned(), "cpu".to_owned()];
        assert_eq!(start_index(&StartPage::Last, &ids), 0);
        assert_eq!(start_index(&StartPage::Page("cpu".into()), &ids), 2);
        assert_eq!(start_index(&StartPage::Page("battery".into()), &ids), 1);
    }
}
