//! The table's columns: a label (and, for the name, an icon and the
//! group arrow) bound to one property of the row.

use super::row;
use crate::settings::AppSettings;
use adw::prelude::*;
use gtk::{gio, glib};

/// One column of the table.
pub(super) struct Column {
    /// Its name in the settings file; never change one.
    pub id: &'static str,
    title: &'static str,
    /// The row's text property it shows.
    text: &'static str,
    /// The row's property it sorts by.
    sort: &'static str,
    /// Texts are left-aligned and sort by alphabet, numbers right-aligned.
    is_text: bool,
}

const fn number(
    id: &'static str,
    title: &'static str,
    text: &'static str,
    sort: &'static str,
) -> Column {
    Column {
        id,
        title,
        text,
        sort,
        is_text: false,
    }
}

const fn text(id: &'static str, title: &'static str, property: &'static str) -> Column {
    Column {
        id,
        title,
        text: property,
        sort: property,
        is_text: true,
    }
}

/// The name's column always shows.
pub(super) const NAME: &str = "name";

pub(super) const COLUMNS: [Column; 12] = [
    text(NAME, "Name", "name"),
    text("user", "User", "user"),
    number("cpu", "CPU", "cpu-text", "cpu"),
    number("memory", "Memory", "memory-text", "memory"),
    number("gpu", "GPU", "gpu-text", "gpu"),
    number("gpu-memory", "GPU Memory", "gpu-memory-text", "gpu-memory"),
    text("graphics-card", "Graphics Card", "gpu-card"),
    number("download", "Download", "download-text", "download"),
    number("upload", "Upload", "upload-text", "upload"),
    number("disk-read", "Disk Read", "disk-read-text", "disk-read"),
    number("disk-write", "Disk Write", "disk-write-text", "disk-write"),
    number("id", "ID", "pid-text", "pid"),
];

/// Make the column and add it to `columns`. Only the name column expands.
pub(super) fn add_column(columns: &gtk::ColumnView, spec: &'static Column) {
    let property = spec.text;
    let text = spec.is_text;
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let label = gtk::Label::builder()
            .xalign(if text { 0.0 } else { 1.0 })
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        if !text {
            label.add_css_class("numeric");
        }
        // The name keeps room for a readable name however many columns show.
        if property == "name" {
            label.set_width_chars(16);
        }
        // Each item is a tree row; its own item is the process (or app).
        let process = item
            .property_expression("item")
            .chain_property::<gtk::TreeListRow>("item");
        process.chain_property::<row::ProcessRow>(property).bind(
            &label,
            "label",
            gtk::Widget::NONE,
        );
        // The GPU column tells, on hover, what the process does on each card.
        if property == "gpu-text" {
            process
                .chain_property::<row::ProcessRow>("gpu-detail")
                .bind(&label, "tooltip-text", gtk::Widget::NONE);
        }
        if property != "name" {
            item.set_child(Some(&label));
            return;
        }
        // The name column also shows the app's icon, and the arrow that
        // opens an app's processes.
        let icon = gtk::Image::builder().pixel_size(24).build();
        process
            .chain_property::<row::ProcessRow>("icon")
            .bind(&icon, "gicon", gtk::Widget::NONE);
        let cell = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        cell.append(&icon);
        cell.append(&label);
        let expander = gtk::TreeExpander::builder()
            .child(&cell)
            .indent_for_icon(false)
            .build();
        item.property_expression("item")
            .bind(&expander, "list-row", gtk::Widget::NONE);
        item.set_child(Some(&expander));
    });
    let expr = gtk::PropertyExpression::new(
        row::ProcessRow::static_type(),
        gtk::Expression::NONE,
        spec.sort,
    );
    let sorter: gtk::Sorter = if text {
        gtk::StringSorter::new(Some(expr)).upcast()
    } else {
        gtk::NumericSorter::new(Some(expr)).upcast()
    };
    let column = gtk::ColumnViewColumn::builder()
        .id(spec.id)
        .title(spec.title)
        .factory(&factory)
        .sorter(&sorter)
        .expand(spec.id == NAME)
        .resizable(true)
        .build();
    columns.append_column(&column);
}

/// The column with this id.
pub(super) fn find(columns: &gtk::ColumnView, id: &str) -> Option<gtk::ColumnViewColumn> {
    columns
        .columns()
        .iter::<gtk::ColumnViewColumn>()
        .flatten()
        .find(|c| c.id().is_some_and(|i| i == id))
}

/// A menu that shows or hides each column but the name, for a right click on
/// a column's title and the toolbar's button; the choice is kept in the
/// settings.
///
/// The actions go on `page`, which holds both the table and the button.
pub(super) fn column_menu(
    columns: &gtk::ColumnView,
    page: &impl IsA<gtk::Widget>,
) -> gio::MenuModel {
    let hidden = AppSettings::load().hidden_columns;
    let group = gio::SimpleActionGroup::new();
    let menu = gio::Menu::new();
    for spec in COLUMNS.iter().filter(|c| c.id != NAME) {
        let Some(column) = find(columns, spec.id) else {
            continue;
        };
        column.set_visible(!hidden.iter().any(|h| h == spec.id));
        let action =
            gio::SimpleAction::new_stateful(spec.id, None, &column.is_visible().to_variant());
        action.connect_change_state(glib::clone!(
            #[weak]
            column,
            move |action, state| {
                let Some(visible) = state.and_then(|s| s.get::<bool>()) else {
                    return;
                };
                action.set_state(&visible.to_variant());
                column.set_visible(visible);
                AppSettings::change(|s| {
                    s.hidden_columns.retain(|c| c != spec.id);
                    if !visible {
                        s.hidden_columns.push(spec.id.to_owned());
                    }
                });
            }
        ));
        group.add_action(&action);
        menu.append(Some(spec.title), Some(&format!("columns.{}", spec.id)));
    }
    page.insert_action_group("columns", Some(&group));
    let menu: gio::MenuModel = menu.upcast();
    for column in columns.columns().iter::<gtk::ColumnViewColumn>().flatten() {
        column.set_header_menu(Some(&menu));
    }
    menu
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hidden_columns_of_the_settings_exist() {
        for id in crate::settings::default_hidden_columns() {
            assert!(COLUMNS.iter().any(|c| c.id == id), "{id}");
        }
        let mut ids: Vec<&str> = COLUMNS.iter().map(|c| c.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), COLUMNS.len());
    }
}
