# Ubuntu 24.04 LTS builds the source tarball, the .deb and the AppImage. It
# is the floor: a binary built against its glibc (2.39), GTK 4.14 and
# libadwaita 1.5 runs on it, on Linux Mint 22 and Pop!_OS, on Debian 13 and
# on every newer system. (The step names still say "debian": the package
# format, not the distribution.)
FROM docker.io/library/ubuntu:24.04

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git xz-utils file librsvg2-bin \
      build-essential debhelper meson blueprint-compiler \
      libgtk-4-dev libadwaita-1-dev desktop-file-utils appstream \
 && rm -rf /var/lib/apt/lists/*

# gtk4-rs needs a newer Rust than Ubuntu ships: stable from rustup.
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path
