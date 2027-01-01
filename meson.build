project(
  'recetas',
  'rust',
  version: '0.16.0',
  meson_version: '>= 1.0.0',
  license: 'GPL-3.0-or-later',
  default_options: ['warning_level=2', 'werror=false'],
)

i18n = import('i18n')
gnome = import('gnome')

dependency('gtk4', version: '>= 4.22')
dependency('libadwaita-1', version: '>= 1.9')
dependency('openssl')

# La de desarrollo se instala junto a la publicada, con otro identificador
base_id = 'com.jamonete.Recetas'
devel = get_option('profile') == 'development'
application_id = devel ? base_id + '.Devel' : base_id

subdir('data')
subdir('src')
subdir('po')

gnome.post_install(
  glib_compile_schemas: true,
  gtk_update_icon_cache: true,
  update_desktop_database: true,
)
