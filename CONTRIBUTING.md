# Contributing to TuxVitals

Thank you for helping. TuxVitals reads a lot of different hardware, and
nobody owns all of it: a bug report from a machine we have never seen is
worth as much as a patch.

- [Ways to help](#ways-to-help)
- [Reporting a bug](#reporting-a-bug)
- [Setting up](#setting-up)
- [How the code is laid out](#how-the-code-is-laid-out)
- [Making a change](#making-a-change)
- [Tests](#tests)
- [Code style](#code-style)
- [Commits and pull requests](#commits-and-pull-requests)
- [Adding a module](#adding-a-module)
- [Working on the system service](#working-on-the-system-service)
- [License](#license)

Be kind, assume good faith, and talk about the code, not the person. The
maintainers remove comments that do otherwise.

## Ways to help

| You have… | You can… |
| --- | --- |
| A computer | Run `tuxvitals --check-readings` and report every `DIFF` and `MISS` |
| Unusual hardware (a server, an ARM board, several graphics cards or batteries) | Send a [hardware copy](#a-copy-of-your-hardwares-files), so the tests cover it |
| An idea | Open a [feature request](https://github.com/amirmwhdi/TuxVitals/issues/new/choose) |
| Some Rust | Take an [open issue](https://github.com/amirmwhdi/TuxVitals/issues); say so in a comment, so nobody does it twice |
| An eye for design or accessibility | Tell us what is hard to read, reach or understand |

For anything larger than a bug fix, open an issue before you write the code.
It saves you from building something that does not fit.

**A security problem** does not go into a public issue: see
[SECURITY.md](SECURITY.md).

## Reporting a bug

Use the [bug report form](https://github.com/amirmwhdi/TuxVitals/issues/new/choose).
What helps most:

1. What you did, what you expected, and what happened.
2. Today's log file, from `~/.local/state/tuxvitals/logs/` (in Flatpak
   `~/.var/app/io.github.amirmwhdi.TuxVitals/.local/state/tuxvitals/logs/`).
   Its first lines name your versions of everything. Read it before you
   attach it.
3. For a wrong or missing value, the output of `tuxvitals --check-readings`.

### A copy of your hardware's files

```sh
tuxvitals --dump-hardware
```

saves the `/proc` and `/sys` files TuxVitals reads as
`~/tuxvitals-hardware-<date>.tar.gz`. It leaves out processes and replaces
serial numbers, network addresses, UUIDs and names with made-up ones. Issues
are public, so **look through it before you attach it** all the same, and
tell us if it holds anything personal: that is a bug.

Do not send a copy made by version 0.7.0 or older (Corewatch). Those hold your Wi-Fi
card's address, serial numbers and your user name.

## Setting up

You need Rust 1.92 or newer, GTK 4.14, libadwaita 1.5 and
`blueprint-compiler`. The README lists the
[packages for each distribution](README.md#build-from-source).

```sh
git clone https://github.com/amirmwhdi/TuxVitals.git
cd TuxVitals
cargo run -p tuxvitals
```

TuxVitals runs once per session: quit an installed one first (Ctrl+Q), or it
will only show its window.

Useful while developing:

```sh
cargo run -p tuxvitals -- --verbose                 # detailed logs
cargo run -p tuxvitals-core --example print         # the readings, without a window
TUXVITALS_SYSROOT=crates/core/tests/fixtures/laptop \
    cargo run -p tuxvitals                          # another machine's hardware
```

## How the code is laid out

```
crates/core      reads /proc and /sys into plain numbers; knows nothing of GTK
crates/app       the GTK app: pages, widgets, alerts, settings
crates/daemon    the optional system service ("administrator access")
data/ui/stable   the UI layout, in Blueprint (the Graphics pages are built in code)
packaging        Flatpak, Arch, Debian and RPM recipes
```

Every resource is a **module**: a `Collector` in `crates/core` that fills one
field of `Snapshot`, and a `ResourcePage` in `crates/app` that shows it.

- Each collector runs on a thread of its own, once per tick. The snapshot is
  the only thing that crosses to the UI.
- A page's `record` runs with every snapshot and keeps the graphs' history.
  Its `update` writes the values, and runs only while the page is on screen.
- The core gives raw units (bytes, °C, shares from 0.0 to 1.0). Only the app
  formats them, in `format.rs`.
- Every file is read through `SysRoot`, which is what lets the tests run on
  copies of other machines.

## Making a change

1. Fork the repository and branch from `main`.
2. Make the change, with a test (see below).
3. Run what CI runs:

   ```sh
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```

4. If you touched the UI, look at it in the light and the dark style, and in
   a window 360 pixels wide.
5. Update the README when what it says is no longer true.
6. Open a pull request.

If you changed `Cargo.lock`, regenerate `cargo-sources.json` too
([how](packaging/flatpak/README.md)). Think twice before adding a crate:
each one is more to trust, build and ship.

## Tests

- **A bug fix comes with a test that fails without it.**
- Parsers are tested next to their code, collectors on the fake machines in
  `crates/core/tests/fixtures/`. A new fixture holds only the files the test
  needs.
- UI logic (what to show, when to warn) goes into plain functions, so it can
  be tested without a window.
- Tests never depend on the machine they run on, and never touch processes
  or settings that are not their own.

[tests/README.md](tests/README.md) says where everything is, and
[tests/HARDWARE.md](tests/HARDWARE.md) how a real machine becomes a test.

## Code style

`rustfmt` and Clippy decide most of it. Beyond that:

- **Say unknown when it is unknown.** Never show 0, or the last value, for
  something that could not be read. Use `Option`, and tell the user why.
- **Expect the file to be missing, empty or odd.** Drivers differ. No
  `unwrap`, `expect` or `panic!` in `crates/core` outside tests (Clippy
  refuses them).
- **Never hold up the UI.** No files, D-Bus calls or programs on the GTK main
  thread; use `gio::spawn_blocking` or an async call.
- **Do not wake the hardware to measure it.** Leave sleeping disks and
  graphics cards asleep, and read slow sensors rarely.
- **Text from outside is not markup.** Process names, mount points and Wi-Fi
  names go into rows with `use_markup(false)`.
- **Do not rely on colour alone,** and give graphs and bars a name and a
  value for screen readers.
- **Comments say why,** not what, in plain English. Every `unsafe` block has a
  `SAFETY:` comment.
- GTK 4.14 and libadwaita 1.5 are the floor; newer API goes through
  `compat.rs`.
- The interface is in English only for now. Write short sentences, the way
  the existing text does.

## Commits and pull requests

- One topic per pull request. Moving code and changing it are separate
  commits.
- The subject names the part and what is different for the user:
  `Disks: a mounted ISO is not "almost full"`. The body says why.
- Describe how you tested, on which distribution and hardware. A screenshot
  helps for anything visible.
- Using an AI tool is fine. You answer for the result: read, understand and
  test it before you send it.
- CI has to pass. A maintainer reviews, and may ask for changes; that is
  normal. Pull requests are squashed or merged as they are, whichever keeps
  the history readable.

## Adding a module

1. `crates/core/src/<name>/`: the parser with its tests, `<Name>Sample` and
   `<Name>Collector`.
2. `crates/core/src/lib.rs` and `snapshot.rs`: `pub mod <name>;`, one field
   in `Snapshot`, and its line in `new` and `merge`.
3. `crates/app/src/modules/<name>.rs`: the page and `pub const MODULE`.
4. `crates/app/src/modules/mod.rs`: `pub mod <name>;` and `<name>::MODULE` in
   `all()`. Pages that come and go with the hardware use the module's `sync`,
   as the graphics cards' do.

The window and the sampler do not change.

## Working on the system service

`tuxvitals-daemon` reads other users' processes, so it gets the strictest
review:

- It only reads. No request takes a path or anything else but numbers.
- It answers administrators only, and says nothing that would surprise them:
  think about what any program running as that user could do with a new
  answer, and how often it could ask.
- The protocol is described at the top of `crates/core/src/helper/mod.rs`. A
  change that an older client or service would misread needs a new
  `VERSION`.

To try it on your machine, install from source with Meson
([how](README.md#build-from-source)), then turn it on in Preferences.

## License

TuxVitals is licensed under the
[GNU General Public License, version 3 or later](LICENSE). By contributing
you agree that your work is published under it, and that you have the right
to submit it. You keep your copyright, and contributors are named in the
About dialog.
