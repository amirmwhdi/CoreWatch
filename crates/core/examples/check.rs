//! `tuxvitals --check-readings` without the app (no GTK needed):
//!
//!     cargo run -p tuxvitals-core --example check

fn main() {
    let checks = tuxvitals_core::check::check(&tuxvitals_core::SysRoot::host());
    print!("{}", tuxvitals_core::check::render(&checks));
}
