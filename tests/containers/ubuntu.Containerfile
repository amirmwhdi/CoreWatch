# The floor: Ubuntu 24.04 LTS (and Linux Mint 22, Pop!_OS, Zorin, elementary
# built on it), the oldest GTK (4.14) and libadwaita (1.5) Corewatch
# supports.
FROM docker.io/library/ubuntu:24.04

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git build-essential pkg-config \
      libgtk-4-dev libadwaita-1-dev blueprint-compiler \
      meson desktop-file-utils appstream \
      xvfb xauth \
 && rm -rf /var/lib/apt/lists/*

# gtk4-rs needs a newer Rust than Ubuntu ships: stable from rustup.
ENV RUSTUP_HOME=/usr/local/rustup PATH=/usr/local/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | CARGO_HOME=/usr/local/cargo \
      sh -s -- -y --profile minimal --component rustfmt,clippy --no-modify-path \
 && chmod -R a+rX /usr/local/rustup /usr/local/cargo
