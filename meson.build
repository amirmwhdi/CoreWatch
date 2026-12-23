project(
  'tuxvitals',
  version: '0.8.0',
  license: 'GPL-3.0-or-later',
  # Ubuntu 24.04 ships Meson 1.3.
  meson_version: '>= 1.3.0',
)

gnome = import('gnome')

application_id = 'io.github.amirmwhdi.TuxVitals'

prefix = get_option('prefix')
bindir = prefix / get_option('bindir')
libexecdir = prefix / get_option('libexecdir')
datadir = prefix / get_option('datadir')

dependency('gtk4', version: '>= 4.14')
dependency('libadwaita-1', version: '>= 1.5')
find_program('blueprint-compiler')
cargo = find_program('cargo')

# The crates compiled in ask for their license texts to go along.
custom_target(
  'third-party-licenses',
  output: 'THIRD-PARTY-LICENSES',
  input: 'Cargo.lock',
  command: [
    find_program('scripts/third-party-licenses.py'),
    meson.project_source_root() / 'Cargo.toml',
    '@OUTPUT@',
    cargo,
  ],
  install: true,
  install_dir: datadir / 'doc' / 'tuxvitals',
)

subdir('data')
subdir('crates/app')
if get_option('daemon')
  subdir('crates/daemon')
endif

gnome.post_install(
  gtk_update_icon_cache: true,
  update_desktop_database: true,
)
