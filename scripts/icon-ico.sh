#!/usr/bin/env bash
# Genera data/icons/dayana.ico (16, 24, 32, 48 y 256 px) desde data/icons/dayana.svg y escribe
# data/icons/dayana.ico.sha256 (líneas `svg <hex>` e `ico <hex>`). Lo comprueba crates/dayana/tests/icon.rs.
# Uso: scripts/icon-ico.sh   (necesita rsvg-convert, icotool y sha256sum; no usa sudo ni red)
set -Eeuo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
icons="$root/data/icons"
svg="$icons/dayana.svg"
ico="$icons/dayana.ico"
sizes=(16 24 32 48 256)

for tool in rsvg-convert icotool sha256sum; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "Falta '$tool'. Hace falta librsvg2-bin (rsvg-convert) e icoutils (icotool)." >&2
    exit 2
  fi
done
[[ -f $svg ]] || { echo "Falta $svg" >&2; exit 2; }

# Carpeta temporal propia dentro del proyecto, borrada al salir.
mkdir -p "$root/target/tmp"
work="$(mktemp -d "$root/target/tmp/icon-ico.XXXXXX")"
trap 'rm -rf "$work"' EXIT

for s in "${sizes[@]}"; do
  rsvg-convert -w "$s" -h "$s" "$svg" -o "$work/$s.png"
done

# El de 256 va como PNG crudo ("Vista icons"); los demás, como bitmaps con canal alfa.
icotool -c -o "$work/dayana.ico" \
  "$work/16.png" "$work/24.png" "$work/32.png" "$work/48.png" -r "$work/256.png"
mv "$work/dayana.ico" "$ico"

{
  echo "svg $(sha256sum "$svg" | cut -d' ' -f1)"
  echo "ico $(sha256sum "$ico" | cut -d' ' -f1)"
} >"$icons/dayana.ico.sha256"
echo "Generado $ico"
