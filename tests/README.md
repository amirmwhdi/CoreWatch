# Testing Corewatch

The tests run on GitHub, in the CI workflow (`.github/workflows/ci.yml`),
on every pull request, every push to `main` and once a week. The Release
workflow (`.github/workflows/release.yml`; see the main README) runs it too,
and publishes nothing unless it passes.
Testing on real hardware, with copies of real machines' files, is in
[`HARDWARE.md`](HARDWARE.md).

## What CI checks

| Job | What |
| --- | --- |
| Ubuntu 24.04 (floor), Debian 13, Fedora, Arch | every file names the same version (`scripts/version.sh check`), `cargo fmt --check`, Clippy with warnings as errors, `cargo test` under a virtual display (so the template test builds the real window), the desktop entry and metainfo, and a release build. Ubuntu 24.04 has the oldest GTK (4.14) and libadwaita (1.5) Corewatch supports, Arch the newest |
| Oldest Rust | everything builds with the `rust-version` in `Cargo.toml` |
| ARM (aarch64) | the tests of the data collection and the service |
| Dependencies | no crate has a known vulnerability or a license that does not fit (`deny.toml`), and each brings its license text for the packages |
| Shell scripts | ShellCheck |
| System service (systemd) | the service installed as the packages install it, on a machine booted with systemd: it runs as its own user with only its two capabilities, reads another user's process, answers every request, and refuses a user outside the administrator groups |
| Flatpak (GNOME 49) | `packaging/flatpak/cargo-sources.json` lists exactly the crates in `Cargo.lock`, and the Flatpak builds |

A failed run shows in the commit's checks on GitHub and in the Actions tab.

## On your own machine

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p corewatch-core           # fast, needs no GTK
cargo test -p corewatch-core cpu::     # with a filter
scripts/run-with-display.sh cargo test --workspace   # under Xvfb, as CI
```

Without a display (and without Xvfb) the template test skips itself.

## Where the tests are

Cargo looks for tests in fixed places, so they stay next to the code:

| Where | What |
| --- | --- |
| `crates/core/src/**` (`#[cfg(test)] mod tests`) | Unit tests of the parsers, process signals and error handling |
| `crates/core/tests/collectors.rs` | Each collector against a fake machine, and the system service over a socket pair |
| `crates/core/tests/fixtures/<machine>/` | The fake `/proc` and `/sys` trees: `basic`, `desktop`, `laptop`, `gpus`, `hybrid`, `arm`, ... |
| `crates/app/src/main.rs` | The template test: every Blueprint file loads and every page builds |
| `crates/app/src/**` | Unit tests of formatting, settings, alerts, graphs, app icons and the process search |

A new fixture machine is a folder under `crates/core/tests/fixtures/` with
only the files the test needs, copied from a real `/proc` and `/sys`. Point
the app at one to see it in the real window:

```sh
COREWATCH_SYSROOT=crates/core/tests/fixtures/laptop cargo run
```
