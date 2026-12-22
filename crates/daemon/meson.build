# The system service: the binary (built by Cargo, like the app) and its
# systemd unit. Packages install both but do not turn the service on: the
# user does that from Preferences.

custom_target(
  'cargo-build-daemon',
  build_by_default: true,
  build_always_stale: true,
  output: 'tuxvitals-daemon',
  console: true,
  install: true,
  install_dir: libexecdir,
  env: {
    'CARGO_TARGET_DIR': cargo_target_dir,
  },
  command: [
    find_program('sh'),
    '-c',
    'c="$1"; m="$2"; src="$3"; dst="$4"; shift 4; "$c" build --manifest-path "$m" -p tuxvitals-daemon "$@" && cp "$src" "$dst"',
    'sh',
    cargo,
    meson.project_source_root() / 'Cargo.toml',
    cargo_target_dir / rust_profile / 'tuxvitals-daemon',
    '@OUTPUT@',
    cargo_profile_args,
  ],
)

unit_dir = get_option('systemdunitdir')
if unit_dir == ''
  unit_dir = prefix / 'lib' / 'systemd' / 'system'
endif

configure_file(
  input: 'tuxvitals-daemon.service.in',
  output: 'tuxvitals-daemon.service',
  configuration: {'libexecdir': libexecdir},
  install: true,
  install_dir: unit_dir,
)

install_data(
  'tuxvitals.sysusers',
  rename: 'tuxvitals.conf',
  install_dir: prefix / 'lib' / 'sysusers.d',
)

meson.add_install_script(
  find_program('../../scripts/post-install.sh'),
  prefix / 'lib' / 'sysusers.d' / 'tuxvitals.conf',
)
