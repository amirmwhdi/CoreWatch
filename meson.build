project(
  'corewatch',
  version: '0.7.0',
  license: 'GPL-3.0-or-later',
  # Ubuntu 24.04 ships Meson 1.3.
  meson_version: '>= 1.3.0',
)

gnome = import('gnome')

application_id = 'io.github.amirmwhdi.Corewatch'

prefix = get_option('prefix')
bindir = prefix / get_option('bindir')
libexecdir = prefix / get_option('libexecdir')
datadir = prefix / get_option('datadir')

dependency('gtk4', version: '>= 4.14')
dependency('libadwaita-1', version: '>= 1.5')
find_program('blueprint-compiler')
cargo = find_program('cargo')

subdir('data')
subdir('crates/app')
if get_option('daemon')
  subdir('crates/daemon')
endif

gnome.post_install(
  gtk_update_icon_cache: true,
  update_desktop_database: true,
)
