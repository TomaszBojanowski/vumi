install_data(
  application_id + '.gschema.xml',
  install_dir: get_option('datadir') / 'glib-2.0' / 'schemas',
)

i18n.merge_file(
  input: application_id + '.desktop.in',
  output: application_id + '.desktop',
  type: 'desktop',
  po_dir: meson.project_source_root() / 'po',
  install: true,
  install_dir: get_option('datadir') / 'applications',
)

# GNOME Shell's search: which app answers, and how D-Bus starts it.
install_data(
  application_id + '.search-provider.ini',
  install_dir: get_option('datadir') / 'gnome-shell' / 'search-providers',
)
configure_file(
  input: application_id + '.service.in',
  output: application_id + '.service',
  configuration: {'bindir': get_option('prefix') / get_option('bindir')},
  install: true,
  install_dir: get_option('datadir') / 'dbus-1' / 'services',
)

# What app stores show (GNOME Software, Flathub), translated like the rest.
metainfo = i18n.merge_file(
  input: application_id + '.metainfo.xml.in',
  output: application_id + '.metainfo.xml',
  po_dir: meson.project_source_root() / 'po',
  install: true,
  install_dir: get_option('datadir') / 'metainfo',
)

# "What's New" in the About dialog: libadwaita reads the release notes from
# the translated metainfo, which the app loads as a resource bundle.
gnome.compile_resources(
  meson.project_name(),
  'vumi.gresource.xml',
  gresource_bundle: true,
  source_dir: meson.current_build_dir(),
  dependencies: metainfo,
  install: true,
  install_dir: get_option('datadir') / meson.project_name(),
)

appstreamcli = find_program('appstreamcli', required: false)
if appstreamcli.found()
  test(
    'validate-metainfo',
    appstreamcli,
    args: ['validate', '--no-net', '--explain', metainfo],
  )
endif

# The application icon in every size, and its symbolic variant.
subdir('icons')

# Symbolic icons the app uses inside (the Radio button, the star of what is not
# a favourite, the Genres section), next to the app icon.
install_data(
  'icons/vumi-radio-symbolic.svg',
  'icons/vumi-star-outline-symbolic.svg',
  'icons/vumi-tag-symbolic.svg',
  install_dir: get_option('datadir') / 'icons' / 'hicolor' / 'symbolic' / 'apps',
)
