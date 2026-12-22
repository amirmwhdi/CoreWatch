# Testing TuxVitals

The tests run on GitHub, in the CI workflow (`.github/workflows/ci.yml`),
on every pull request, every push to `main` and once a week. The Release
workflow (`.github/workflows/release.yml`; see the main README) runs it too,
and publishes nothing unless it passes.
Testing on real hardware, with copies of real machines' files, is in
[`HARDWARE.md`](HARDWARE.md).

## What CI checks

| Job | What |
| --- | --- |
| Ubuntu 24.04 (floor), Debian 13, Fedora, Arch | every file names the same version (`scripts/version.sh check`), `cargo fmt --check`, Clippy with warnings as errors, `cargo test` under a virtual display, the desktop entry and metainfo, a release build, and `scripts/smoke-test.sh`: the real program opens every page and dialog on nine machines, and any complaint of GTK's or its own is a failure. Ubuntu 24.04 has the oldest GTK (4.14) and libadwaita (1.5) TuxVitals supports, Arch the newest |
| Oldest Rust | everything builds with the `rust-version` in `Cargo.toml` |
| ARM (aarch64) | the tests of the data collection and the service |
| Memory errors | the same tests under AddressSanitizer, for the code that talks to C and the kernel |
| Dependencies | no crate has a known vulnerability or a license that does not fit (`deny.toml`), each brings its license text, and `packaging/flatpak/cargo-sources.json` lists exactly the crates in `Cargo.lock` |
| Scripts, workflows, spelling | ShellCheck, actionlint, zizmor and typos |
| Documentation of the code | `cargo doc` without a broken link |
| System service (systemd) | the service installed as the packages install it, on a machine booted with systemd: it runs as its own user with only its two capabilities, reads another user's process, answers every request, and refuses a user outside the administrator groups |
| Packages | every package builds, installs, runs, takes the place of the last one under the old name, and can be removed; the AppImage and the Flatpak run |
| **CI passed** | every job above passed, and none was skipped. The one to require before a merge |

A test that would skip itself for want of a display or a kernel feature fails
on CI instead (`TUXVITALS_NO_SKIPS`).

A failed run shows in the commit's checks on GitHub and in the Actions tab.

## On your own machine

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p tuxvitals-core           # fast, needs no GTK
cargo test -p tuxvitals-core cpu::     # with a filter
scripts/run-with-display.sh cargo test --workspace   # under Xvfb, as CI
scripts/run-with-display.sh scripts/smoke-test.sh target/debug/tuxvitals   # use the real program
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
TUXVITALS_SYSROOT=crates/core/tests/fixtures/laptop cargo run
```
