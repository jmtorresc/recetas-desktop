# Los ficheros llevan escrito el identificador de la versión publicada
named = {}
foreach name : ['desktop.in', 'metainfo.xml.in', 'search-provider.ini', 'service.in']
  named += {name: configure_file(
    input: base_id + '.' + name,
    output: '@0@.@1@'.format(application_id, name),
    command: ['sed', '-e', 's/@0@/@1@/g'.format('[.]'.join(base_id.split('.')), application_id),
              '-e', devel ? 's/^Name=Coquus$/Name=Coquus (Devel)/' : '', '@INPUT@'],
    capture: true,
  )}
endforeach

desktop_file = i18n.merge_file(
        input: named['desktop.in'],
       output: application_id + '.desktop',
         type: 'desktop',
       po_dir: '../po',
      install: true,
  install_dir: get_option('datadir') / 'applications'
)

desktop_utils = find_program('desktop-file-validate', required: false, disabler: true)
test('Validate desktop file', desktop_utils, args: [desktop_file])

appstream_file = i18n.merge_file(
        input: named['metainfo.xml.in'],
       output: application_id + '.metainfo.xml',
       po_dir: '../po',
      install: true,
  install_dir: get_option('datadir') / 'metainfo'
)

appstreamcli = find_program('appstreamcli', required: false, disabler: true)
test('Validate appstream file', appstreamcli,
     args: ['validate', '--no-net', '--explain', appstream_file])

install_data('com.jamonete.Recetas.gschema.xml',
  install_dir: get_option('datadir') / 'glib-2.0' / 'schemas'
)

compile_schemas = find_program('glib-compile-schemas', required: false, disabler: true)
test('Validate schema file',
     compile_schemas,
     args: ['--strict', '--dry-run', meson.current_source_dir()])

# La búsqueda desde la vista de actividades de GNOME (src/search_provider.rs)
install_data(named['search-provider.ini'],
  install_dir: get_option('datadir') / 'gnome-shell' / 'search-providers'
)

service_conf = configuration_data()
service_conf.set('bindir', get_option('prefix') / get_option('bindir'))
configure_file(
  input: named['service.in'],
  output: application_id + '.service',
  configuration: service_conf,
  install_dir: get_option('datadir') / 'dbus-1' / 'services'
)

subdir('icons')
