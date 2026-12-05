#!/usr/bin/env bash
# Compila Dayana para Windows desde Linux y deja el paquete de instalación (W-08c, CC-05, ADR-68).
# Uso: scripts/build-windows.sh            (sin argumentos)
# Paquete: target/dist/windows/ con install.ps1, dayana.exe, dayana-win-ui.exe, dayana.ico y SHA256SUMS.
# Los exe van sin símbolos (la subida al PC es lenta) y sin DLL de MinGW que Windows no tiene.
# Respeta las variables CARGO_* del entorno (CARGO_BUILD_JOBS, CARGO_INCREMENTAL, ...).
set -Eeuo pipefail
on_error() {
  local rc=$?
  echo "Error inesperado en la línea $1 (código $rc)." >&2
  exit "$rc"
}
trap 'on_error $LINENO' ERR

if (($# != 0)); then
  echo "Error: sobran argumentos. Uso: scripts/build-windows.sh" >&2
  exit 2
fi

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd -- "$root"

target=x86_64-pc-windows-gnu
release_dir="target/win/$target/release"
dist="target/dist/windows"
exes=(dayana.exe dayana-win-ui.exe)

# El icono lo genera W-08b desde el SVG; si no coincide con su sha256, alguien lo tocó sin regenerarlo.
icon_sha="$(awk '$1 == "ico" { print $2 }' data/icons/dayana.ico.sha256)"
if [[ ! "$icon_sha" =~ ^[0-9a-f]{64}$ ]]; then
  echo "Error: data/icons/dayana.ico.sha256 no trae una línea 'ico' válida." >&2
  exit 1
fi
if [[ "$(sha256sum -- data/icons/dayana.ico | cut -d' ' -f1)" != "$icon_sha" ]]; then
  echo "Error: data/icons/dayana.ico no coincide con su línea 'ico' de dayana.ico.sha256." >&2
  exit 1
fi

cargo build --release --target "$target" --target-dir target/win -p dayana -p dayana-win-ui

mkdir -p -- "$dist"
# Solo se borran los 5 archivos del paquete, nunca la carpeta entera.
rm -f -- "$dist/dayana.exe" "$dist/dayana-win-ui.exe" "$dist/dayana.ico" "$dist/install.ps1" "$dist/SHA256SUMS"

for exe in "${exes[@]}"; do
  x86_64-w64-mingw32-strip -o "$dist/$exe" "$release_dir/$exe"
done
cp -- install.ps1 "$dist/install.ps1"
cp -- data/icons/dayana.ico "$dist/dayana.ico"

# En el PC no existen estas DLL: un exe que las importe no arranca.
for exe in "${exes[@]}"; do
  dump="$(x86_64-w64-mingw32-objdump -p "$dist/$exe")" # si objdump falla, falla el script
  imports="$(grep 'DLL Name' <<<"$dump" || true)"
  if [[ -z "$imports" ]]; then
    echo "Error: objdump no listó ninguna DLL importada de $exe (todo exe importa KERNEL32)." >&2
    exit 1
  fi
  if grep -qiE 'libgcc_s|libwinpthread|libstdc\+\+' <<<"$imports"; then
    echo "Error: $exe importa una DLL de MinGW que Windows no tiene:" >&2
    grep -iE 'libgcc_s|libwinpthread|libstdc\+\+' <<<"$imports" >&2
    exit 1
  fi
done

(
  cd -- "$dist"
  sha256sum -- "${exes[@]}" dayana.ico >SHA256SUMS
  sha256sum -c SHA256SUMS
)

echo "Paquete listo en: $root/$dist"
