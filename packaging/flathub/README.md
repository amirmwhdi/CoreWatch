# Publishing on Flathub

`io.github.amirmwhdi.Corewatch.json` here is the manifest for the Flathub
repository. It is the same as `packaging/flatpak/` except that Corewatch is
built from a release tag on GitHub instead of the local folder.

From the first release after 0.6.1 on, add `"config-opts": ["-Ddaemon=false"]`
to the `corewatch` module, as in `packaging/flatpak/`: a Flatpak cannot
install the system service. Release 0.6.1 does not know that option yet and
its build would stop at it.

## First submission

1. Push the release tag (for example `v0.3.0`) and put its commit hash in
   the `commit` field of the manifest:

   ```sh
   git rev-parse v0.3.0^{commit}
   ```

2. Fork <https://github.com/flathub/flathub> on GitHub, and in the fork
   create a branch from `new-pr` (not `master`).
3. Copy `io.github.amirmwhdi.Corewatch.json` and the release tag's
   `cargo-sources.json` into the root of that branch. Take it from the tag,
   not from `main`: the manifest builds the tag, and `main` may already list
   newer crates.

   ```sh
   git show v0.3.0:packaging/flatpak/cargo-sources.json >cargo-sources.json
   ```
4. Open a pull request against the `new-pr` branch of `flathub/flathub`,
   titled `Add io.github.amirmwhdi.Corewatch`.
5. Answer the reviewers. The permissions usually get a question; the
   reasons are in `packaging/flatpak/README.md` (Network page, Processes
   page and its app icons).

The app id `io.github.amirmwhdi.*` is verified through the GitHub account
`amirmwhdi`: Flathub checks that the account owns the repository.

Before submitting, the Flathub linter can be run locally:

```sh
flatpak install -y flathub org.flatpak.Builder
flatpak run --command=flatpak-builder-lint org.flatpak.Builder manifest io.github.amirmwhdi.Corewatch.json
```

## Later releases

After Flathub accepted the app it gets its own repository,
`flathub/io.github.amirmwhdi.Corewatch`. For each release, update `tag` and
`commit` there (and `cargo-sources.json`, from the tag as above, when
`Cargo.lock` changed) and merge the pull request once its test build
passes.

The screenshots in the metainfo file point at the release tag, so they
appear only once the tag is pushed.

## The host permission

The manifest asks for `--talk-name=org.freedesktop.Flatpak`, which lets the
app run commands on the host (`flatpak-spawn --host`), and software centers
show it as full access to the system. Corewatch needs it for one thing: the
sandbox has its own process namespace, so the host's processes (their
names, CPU and memory, and ending or pausing one) can only be read and
acted on from outside. It runs two fixed shell scripts there
(`crates/core/src/process/source.rs` and `details.rs`), with no input
from the network or from other apps. Say this in the submission. If
Flathub's reviewers refuse it, the alternative is a manifest without the
permission, whose Processes page lists only the sandbox's own processes;
every other page works without it.
