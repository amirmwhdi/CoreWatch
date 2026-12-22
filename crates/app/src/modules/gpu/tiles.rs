//! The two building blocks of a Graphics page: a tile with a big value,
//! and a row with a value on its right.

use adw::prelude::*;

use super::view::show_in_flow;

/// A row with a value on its right; hidden while there is none.
#[derive(Clone)]
pub(super) struct ValueRow {
    pub(super) row: adw::ActionRow,
    value: gtk::Label,
}

impl ValueRow {
    pub(super) fn new(group: &adw::PreferencesGroup, title: &str) -> Self {
        let row = adw::ActionRow::builder()
            .title(title)
            .visible(false)
            .build();
        let value = gtk::Label::builder()
            .selectable(true)
            .xalign(1.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "numeric"])
            .build();
        row.add_suffix(&value);
        group.add(&row);
        Self { row, value }
    }

    /// The group the row is in.
    pub(super) fn group(&self) -> adw::PreferencesGroup {
        self.row
            .ancestor(adw::PreferencesGroup::static_type())
            .and_downcast()
            .unwrap_or_default()
    }

    pub(super) fn set(&self, text: Option<String>) {
        self.row.set_visible(text.is_some());
        if let Some(text) = text {
            if self.value.label() != text.as_str() {
                self.value.set_label(&text);
            }
        }
    }
}

/// A tile: caption, big value, small detail.
pub(super) struct Tile {
    tile: gtk::Box,
    value: gtk::Label,
    detail: gtk::Label,
}

impl Tile {
    pub(super) fn new(flow: &gtk::FlowBox, caption: &str) -> Self {
        let caption = gtk::Label::builder()
            .label(caption)
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        let value = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["cw-value", "numeric"])
            .build();
        let detail = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build();
        let tile = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .css_classes(["card", "cw-card"])
            .build();
        tile.append(&caption);
        tile.append(&value);
        tile.append(&detail);
        flow.append(&tile);
        Self {
            tile,
            value,
            detail,
        }
    }

    /// Show or hide the tile with its place in the grid.
    pub(super) fn show(&self, visible: bool) {
        show_in_flow(self.tile.upcast_ref(), visible);
    }

    pub(super) fn set(&self, value: &str, detail: &str) {
        self.show(true);
        if self.value.label() != value {
            self.value.set_label(value);
        }
        if self.detail.label() != detail {
            self.detail.set_label(detail);
        }
        self.detail.set_visible(!detail.is_empty());
    }
}
