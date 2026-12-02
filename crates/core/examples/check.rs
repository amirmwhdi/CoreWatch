//! `corewatch --check-readings` without the app (no GTK needed):
//!
//!     cargo run -p corewatch-core --example check

fn main() {
    let checks = corewatch_core::check::check(&corewatch_core::SysRoot::host());
    print!("{}", corewatch_core::check::render(&checks));
}
