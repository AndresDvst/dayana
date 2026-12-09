#!/usr/bin/env bash
# Genera data/icons/dayana.ico (16, 24, 32, 48 y 256 px) desde data/icons/dayana.svg y escribe
# data/icons/dayana.ico.sha256 (líneas `svg <hex>` e `ico <hex>`). Lo comprueba crates/dayana/tests/icon.rs.
# Uso: scripts/icon-ico.sh   (necesita rsvg-convert, icotool y sha256sum; no usa sudo ni red)
set -Eeuo pipefail

on_error() {
  local rc=$?
  echo "Error inesperado en la línea $1 (código $rc)." >&2
  exit "$rc"
}
trap 'on_error $LINENO' ERR

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
icons="$root/data/icons"
svg="$icons/dayana.svg"
ico="$icons/dayana.ico"
sizes=(16 24 32 48 256)
readonly root icons svg ico sizes

for tool in rsvg-convert icotool sha256sum cut mv od awk; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "Falta '$tool'. Hace falta librsvg2-bin (rsvg-convert), icoutils (icotool) y coreutils." >&2
    exit 2
  fi
done
[[ -f $svg ]] || { echo "Falta $svg" >&2; exit 2; }

# Carpeta temporal propia dentro del proyecto, borrada al salir.
mkdir -p "$root/target/tmp"
work="$(mktemp -d "$root/target/tmp/icon-ico.XXXXXX")"
# Los temporales viven junto al destino para que `mv` sea atómico (mismo sistema de archivos).
tmp_ico="" tmp_sha="" published_ico=0
sha_file="$icons/dayana.ico.sha256"
# Copia de lo versionado: si el script falla tras publicar el `.ico`, se restaura en vez de borrar.
had_ico=0 had_sha=0
restore() {
  # Un `.ico` publicado sin su `.sha256` nuevo no coincidiría: vuelven los dos anteriores (o ninguno).
  if ((had_ico)); then cp -p -- "$work/prev.ico" "$ico" || return 1; else rm -f -- "$ico" || return 1; fi
  if ((had_sha)); then cp -p -- "$work/prev.sha256" "$sha_file" || return 1; else rm -f -- "$sha_file" || return 1; fi
}
cleanup() {
  local rc=$?
  trap - ERR # un fallo aquí no debe relanzar el aviso de error inesperado
  if ((rc != 0 && published_ico)); then
    restore || echo "No se pudo restaurar $ico y su .sha256; recupéralos con git checkout." >&2
  fi
  rm -rf "$work"
  [[ -z $tmp_ico ]] || rm -f -- "$tmp_ico"
  [[ -z $tmp_sha ]] || rm -f -- "$tmp_sha"
}
trap cleanup EXIT
if [[ -f $ico ]]; then cp -p -- "$ico" "$work/prev.ico"; had_ico=1; fi
if [[ -f $sha_file ]]; then cp -p -- "$sha_file" "$work/prev.sha256"; had_sha=1; fi

# `--keep-aspect-ratio` con -w N -h N no da un PNG cuadrado si el SVG no lo es: se rechaza antes.
# Solo con -w, rsvg-convert conserva la proporción y mide el SVG igual que el render final (viewBox incluido).
rsvg-convert -w 256 "$svg" -o "$work/native.png"
# Firma PNG (89 50 4e 47 = 137 80 78 71) y, de la cabecera IHDR, ancho y alto: enteros big-endian de 4
# bytes en los offsets 16 y 20. Un PNG truncado o ilegible deja `png_dims` vacío.
png_dims="$(od -An -tu1 -w24 -N24 "$work/native.png" | awk '
  NF == 24 && $1 == 137 && $2 == 80 && $3 == 78 && $4 == 71 {
    print $17*16777216+$18*65536+$19*256+$20, $21*16777216+$22*65536+$23*256+$24
  }')" || { echo "No se pudo leer la cabecera de $work/native.png (od o awk fallaron)." >&2; exit 3; }
read -r png_w png_h <<<"$png_dims"
if [[ ! $png_w =~ ^[0-9]+$ || ! $png_h =~ ^[0-9]+$ ]] || ((png_w == 0 || png_h == 0)); then
  echo "rsvg-convert no dio un PNG válido para $svg (cabecera ausente, truncada o de 0 px)." >&2
  exit 3
fi
if ((png_w != png_h)); then
  echo "El SVG $svg no es cuadrado (${png_w}x${png_h}); el icono saldría deformado o con bordes vacíos." >&2
  exit 3
fi

for s in "${sizes[@]}"; do
  rsvg-convert --keep-aspect-ratio -w "$s" -h "$s" "$svg" -o "$work/$s.png"
done

# El de 256 va como PNG crudo ("Vista icons"); los demás, como bitmaps con canal alfa.
tmp_ico="$(mktemp "$icons/.dayana.ico.XXXXXX")"
icotool -c -o "$tmp_ico" \
  "$work/16.png" "$work/24.png" "$work/32.png" "$work/48.png" -r "$work/256.png"
[[ -s $tmp_ico ]] || { echo "icotool no generó $tmp_ico (vacío o ausente)." >&2; exit 3; }
chmod 644 "$tmp_ico" # mktemp crea 600; el .ico es un archivo de datos público

tmp_sha="$(mktemp "$icons/.dayana.ico.sha256.XXXXXX")"
svg_sha="$(sha256sum "$svg" | cut -d' ' -f1)"
ico_sha="$(sha256sum "$tmp_ico" | cut -d' ' -f1)"
{
  echo "svg $svg_sha"
  echo "ico $ico_sha"
} >"$tmp_sha"
chmod 644 "$tmp_sha" # igual que el .ico: mktemp lo crea 600

# Ambos renames son del mismo directorio; el `.sha256` va al final porque es el que el test lee.
mv "$tmp_ico" "$ico"
published_ico=1
tmp_ico=""
mv "$tmp_sha" "$sha_file"
tmp_sha=""

echo "Generado $ico"
