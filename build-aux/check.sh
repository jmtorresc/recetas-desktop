#!/bin/bash
# Todo lo que tiene que pasar un cambio: formato, Clippy (con las versiones mínimas de GTK y libadwaita y
# con las del runtime de GNOME 51), pruebas, traducción completa, metadatos y dependencias de Flatpak.
#
# Uso: build-aux/check.sh [--quick]
#   --quick   sin las pruebas
set -euo pipefail
cd "$(dirname "$0")/.."

quick=false
for arg in "$@"; do
  case "$arg" in
    --quick) quick=true ;;
    -h|--help) sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "opción desconocida: $arg (ver --help)" >&2; exit 2 ;;
  esac
done
step() { printf '\n== %s\n' "$*"; }
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

step "Formato"
cargo fmt --all --check

step "Traducciones"
python3 build-aux/check-translations.py
msgfmt --check --statistics -o /dev/null po/es.po

step "Metadatos"
# Con su nombre definitivo, que también se comprueba
cp data/com.jamonete.Recetas.desktop.in "$tmp/com.jamonete.Recetas.desktop"
desktop-file-validate "$tmp/com.jamonete.Recetas.desktop"
appstreamcli validate --no-net data/com.jamonete.Recetas.metainfo.xml.in
glib-compile-schemas --strict --dry-run data

step "Dependencias para Flatpak (cargo-sources.json)"
python3 build-aux/flatpak-cargo-sources.py Cargo.lock "$tmp/cargo-sources.json" >/dev/null
if ! cmp -s cargo-sources.json "$tmp/cargo-sources.json"; then
  echo "cargo-sources.json no está al día: ejecuta build-aux/flatpak-cargo-sources.py" >&2
  exit 1
fi

step "Clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings

step "Clippy con GTK 4.24 y libadwaita 1.10 (GNOME 51)"
cargo clippy -p recetas --all-targets --locked --features gtk/v4_24,adw/v1_10 -- -D warnings

if ! $quick; then
  step "Pruebas"
  cargo test --workspace --locked
fi

printf '\nTodo correcto.\n'
