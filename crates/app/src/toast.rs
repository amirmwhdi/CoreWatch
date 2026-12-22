//! Toasts with text from outside Corewatch: process names, error messages.

/// A toast that shows `text` as it is. A plain `adw::Toast` reads its title
/// as markup, and an `&` or `<` in it leaves the toast empty.
pub fn plain(text: &str) -> adw::Toast {
    // The order matters: the title is read as it is set.
    let toast = adw::Toast::new("");
    toast.set_use_markup(false);
    toast.set_title(text);
    toast
}
