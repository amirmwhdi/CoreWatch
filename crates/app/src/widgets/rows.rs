//! Rows and level bars every page builds the same way.
//!
//! libadwaita reads a row's title and subtitle as Pango markup unless told
//! otherwise. What Corewatch shows there mostly comes from outside (mount
//! points, Wi-Fi names, process names, drive models): `R&D` would show as
//! nothing, and `<b>` would style the row. Rows made here show plain text.

use adw::prelude::*;

/// A row whose title and subtitle are shown as they are, never as markup.
pub fn text_row(title: &str) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    // Before the title: properties given to a builder take effect together,
    // and the title would be read as markup once.
    row.set_use_markup(false);
    row.set_title(title);
    row
}

/// Set a row's subtitle only when it changed.
pub fn set_subtitle(row: &impl IsA<adw::ActionRow>, text: &str) {
    if row.subtitle().as_deref() != Some(text) {
        row.set_subtitle(text);
    }
}

/// Set a label's text only when it changed.
pub fn set_label(label: &gtk::Label, text: &str) {
    if label.label() != text {
        label.set_label(text);
    }
}

/// A bar that shows a share, in the accent color. GTK's own bar turns green
/// when nearly full, which reads as "good" for a busy graphics card.
pub fn usage_bar(width: i32) -> gtk::LevelBar {
    let bar = gtk::LevelBar::builder()
        .width_request(width)
        .valign(gtk::Align::Center)
        .build();
    plain_bar(&bar);
    bar
}

/// Make a bar from a layout file a [`usage_bar`].
pub fn plain_bar(bar: &gtk::LevelBar) {
    for name in [
        gtk::LEVEL_BAR_OFFSET_LOW,
        gtk::LEVEL_BAR_OFFSET_HIGH,
        gtk::LEVEL_BAR_OFFSET_FULL,
    ] {
        bar.remove_offset_value(Some(name));
    }
}

/// Fill a [`usage_bar`] to `share`, in the warning color when `warn` (say
/// why in words next to it: color alone is not enough). `what` names the bar
/// for screen readers.
pub fn set_bar(bar: &gtk::LevelBar, share: f32, warn: bool, what: &str) {
    bar.set_value(f64::from(share.clamp(0.0, 1.0)));
    if warn {
        bar.add_css_class("cw-warning");
    } else {
        bar.remove_css_class("cw-warning");
    }
    // Set once per name: every change goes over the accessibility bus.
    if bar.widget_name() != what {
        bar.set_widget_name(what);
        bar.update_property(&[gtk::accessible::Property::Label(what)]);
    }
}
