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
cleanup() {
  local rc=$?
  rm -rf "$work"
  [[ -z $tmp_ico ]] || rm -f -- "$tmp_ico"
  [[ -z $tmp_sha ]] || rm -f -- "$tmp_sha"
  # Un `.ico` publicado sin su `.sha256` nuevo no coincidiría: mejor que falte a que engañe.
  if ((rc != 0 && published_ico)); then rm -f -- "$ico"; fi
}
trap cleanup EXIT

# `--keep-aspect-ratio` con -w N -h N no da un PNG cuadrado si el SVG no lo es: se rechaza antes.
rsvg-convert "$svg" -o "$work/native.png"
# Ancho y alto del PNG: enteros big-endian de 4 bytes en los offsets 16 y 20 (cabecera IHDR).
read -r png_w png_h < <(od -An -tu1 -j16 -N8 "$work/native.png" |
  awk '{print $1*16777216+$2*65536+$3*256+$4, $5*16777216+$6*65536+$7*256+$8}')
if [[ -z $png_w || $png_w != "$png_h" ]]; then
  echo "El SVG $svg no es cuadrado (${png_w:-?}x${png_h:-?}); el icono saldría deformado o con bordes vacíos." >&2
  exit 3
fi

for s in "${sizes[@]}"; do
  rsvg-convert --keep-aspect-ratio -w "$s" -h "$s" "$svg" -o "$work/$s.png"
done

# El de 256 va como PNG crudo ("Vista icons"); los demás, como bitmaps con canal alfa.
tmp_ico="$(mktemp "$icons/.dayana.ico.XXXXXX")"
icotool -c -o "$tmp_ico" \
  "$work/16.png" "$work/24.png" "$work/32.png" "$work/48.png" -r "$work/256.png"
chmod 644 "$tmp_ico" # mktemp crea 600; el .ico es un archivo de datos público

tmp_sha="$(mktemp "$icons/.dayana.ico.sha256.XXXXXX")"
svg_sha="$(sha256sum "$svg" | cut -d' ' -f1)"
ico_sha="$(sha256sum "$tmp_ico" | cut -d' ' -f1)"
{
  echo "svg $svg_sha"
  echo "ico $ico_sha"
} >"$tmp_sha"
chmod g-w "$tmp_sha"

# Ambos renames son del mismo directorio; el `.sha256` va al final porque es el que el test lee.
mv "$tmp_ico" "$ico"
published_ico=1
tmp_ico=""
mv "$tmp_sha" "$icons/dayana.ico.sha256"
tmp_sha=""

echo "Generado $ico"
