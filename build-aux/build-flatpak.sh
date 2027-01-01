#!/bin/bash
# Construye Coquus para GNOME como Flatpak, sin red durante la compilación (como Flathub), y deja
# un paquete instalable en un solo fichero.
#
# Uso: build-aux/build-flatpak.sh [--deps] [--install] [--run] [--clean] [--devel]
#   --deps      instala antes desde Flathub (para el usuario) el runtime, el SDK y la extensión de
#               Rust que falten
#   --install   instala la aplicación para el usuario (flatpak --user)
#   --run       la instala y la abre
#   --clean     empieza de cero: borra la caché de flatpak-builder y lo construido antes
#   --devel     la versión de desarrollo: otro identificador y otro icono, y se instala junto a la publicada
#
# Deja dist/recetas-VERSIÓN.flatpak, que se instala en cualquier equipo con
#   flatpak install --user recetas-VERSIÓN.flatpak
# (el runtime de GNOME se descarga de Flathub si no está).
set -euo pipefail
cd "$(dirname "$0")/.."

APP_ID=com.jamonete.Recetas
MANIFEST="$APP_ID.json"
BUILD_DIR=_build/flatpak
REPO=_build/repo
FLATHUB=https://dl.flathub.org/repo/flathub.flatpakrepo

deps=false
install=false
run=false
clean=false
devel=false
for arg in "$@"; do
  case "$arg" in
    --deps) deps=true ;;
    --install) install=true ;;
    --run) install=true; run=true ;;
    --clean) clean=true ;;
    --devel) devel=true ;;
    -h|--help) sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "opción desconocida: $arg (ver --help)" >&2; exit 2 ;;
  esac
done
step() { printf '\n== %s\n' "$*"; }
fail() { echo "error: $*" >&2; exit 1; }

for tool in flatpak flatpak-builder python3; do
  command -v "$tool" >/dev/null || fail "falta $tool (en Debian/Ubuntu: apt install flatpak flatpak-builder python3)"
done
version="$(sed -n "s/^  version: '\(.*\)',$/\1/p" meson.build)"
[ -n "$version" ] || fail "no encuentro la versión en meson.build"
read -r runtime sdk branch < <(python3 -c 'import json,sys; m=json.load(open(sys.argv[1])); print(m["runtime"], m["sdk"], m["runtime-version"])' "$MANIFEST")
BUNDLE="dist/recetas-$version.flatpak"

if $devel; then
  # El mismo manifiesto con otro nombre. Tiene que estar en esta carpeta: sus rutas parten de donde está
  APP_ID="$APP_ID.Devel"
  python3 - "$MANIFEST" "$APP_ID" <<'PY'
import json, sys
manifest = json.load(open(sys.argv[1]))
manifest["id"] = sys.argv[2]
manifest["modules"][-1]["config-opts"].append("-Dprofile=development")
json.dump(manifest, open(f"{sys.argv[2]}.json", "w"), indent=4)
PY
  MANIFEST="$APP_ID.json"
  BUILD_DIR=_build/flatpak-devel
  BUNDLE="dist/recetas-devel-$version.flatpak"
fi

step "Runtime y SDK ($sdk//$branch)"
builder_deps=()
if $deps; then
  flatpak remotes --user --columns=name | grep -qx flathub \
    || flatpak remote-add --user --if-not-exists flathub "$FLATHUB"
  builder_deps=(--install-deps-from=flathub)
elif ! flatpak info "$runtime//$branch" >/dev/null 2>&1 || ! flatpak info "$sdk//$branch" >/dev/null 2>&1; then
  fail "falta $runtime//$branch o $sdk//$branch: vuelve a ejecutarlo con --deps"
else
  echo "instalados"
fi

step "Fuentes de Cargo (cargo-sources.json)"
# Flathub compila sin red: cada crate de Cargo.lock tiene que estar en cargo-sources.json
tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT
python3 build-aux/flatpak-cargo-sources.py Cargo.lock "$tmp" >/dev/null
if cmp -s "$tmp" cargo-sources.json; then
  echo "al día"
else
  cp "$tmp" cargo-sources.json
  echo "actualizado a partir de Cargo.lock (inclúyelo en el commit)"
fi

if $clean; then
  step "Limpieza"
  rm -rf .flatpak-builder "$BUILD_DIR" "$REPO" "$BUNDLE"
fi

step "Compilación (sin red)"
builder_install=()
$install && builder_install=(--install)
flatpak-builder --user --force-clean --disable-updates "${builder_deps[@]}" "${builder_install[@]}" \
  --repo="$REPO" "$BUILD_DIR" "$MANIFEST"

step "Paquete"
mkdir -p "$(dirname "$BUNDLE")"
flatpak build-bundle --runtime-repo="$FLATHUB" "$REPO" "$BUNDLE" "$APP_ID"
size="$(du -h "$BUNDLE" | cut -f1)"
sum="$(sha256sum "$BUNDLE" | cut -d' ' -f1)"
printf '%s (%s)\nSHA-256: %s\n' "$PWD/$BUNDLE" "$size" "$sum"
$install && echo "Instalada para el usuario: flatpak run $APP_ID"

if $run; then
  step "Abriendo $APP_ID"
  exec flatpak run "$APP_ID"
fi
