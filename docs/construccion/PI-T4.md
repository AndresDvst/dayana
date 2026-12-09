# Bitácora · PI-T4: instalación de un comando en Windows (`get.ps1`)

**Issue:** #99 (también #96) · **Plan:** `docs/planes/plan-instalador-y-publicacion.md`, I-T4 y D2 · **Requisitos:** RF-05, CC-05 · **Riesgo:** alto (descargas).

## Qué se construyó y por qué
Decisión D2 de Andrés: una *release* de GitHub con el zip y `get.ps1`, que descarga de una URL fija, comprueba el sha256 fijado y ejecuta `install.ps1`. Hoy `irm … | iex` sobre `install.ps1` no puede funcionar, porque `install.ps1` espera un paquete local con `SHA256SUMS`.

- **`get.ps1`** (raíz, sin BOM porque se usa con `irm | iex`, y sin `param`):
  - La versión y el sha256 van fijados al principio. Con el marcador `PENDIENTE-DE-LA-RELEASE`, o con un hash que no sea de 64 hex, se niega a ejecutarse **antes de descargar nada**.
  - Solo HTTPS y solo `github.com/AndresDvst/dayana/releases/download/` (esquema, host y ruta validados). El zip redirige al almacén de releases de GitHub; el hash fijado es lo que manda.
  - El hash se calcula con .NET (`SHA256.Create()`, como `Get-Sha256Hex` de `install.ps1`; no `Get-FileHash`) y se comprueba **antes de abrir el zip**.
  - Lista blanca exacta (ronda 1 de la G2): el zip debe traer solo `dayana.exe`, `dayana-win-ui.exe`, `dayana.ico`, `install.ps1` y `SHA256SUMS`, cada uno una vez y con el nombre exacto (cubre zip-slip, nombres reservados como CON/NUL, punto final y duplicados por mayúsculas). Se exige antes de extraer; tras extraer se comprueba que lo extraído son esos 5 y que cada ruta cae bajo la carpeta temporal (`GetFullPath`). `build-windows.sh` mete exactamente esos 5 y una prueba lo cruza.
  - Sin `Invoke-Expression` de nada descargado: ejecuta `install.ps1` con `powershell.exe` por ruta absoluta (`%SystemRoot%`) y `-NoProfile -ExecutionPolicy Bypass -File`, sin elevar (el UAC lo pide `install.ps1`).
  - `Set-StrictMode -Version Latest`, `$ErrorActionPreference = 'Stop'`, solo TLS 1.2, descarga con `-TimeoutSec 300`. Mensajes y comentarios en ASCII (`irm` en PS 5.1 puede estropear las tildes). Los fallos son `throw`, nunca `exit` (con `irm | iex` cerraría la terminal); el código del instalador queda en `$global:LASTEXITCODE` y, si no es 0, se lanza.
- **`scripts/build-windows.sh`**: además del paquete deja `target/dist/dayana-windows-x86_64.zip` (archivos sueltos en la raíz) y `…zip.sha256`. Sin `zip` en la VPS, usa `python3 -I -m zipfile -c`. El `cleanup` lo borra si el script falla.
- **`README.md` y `README.en.md`**: el comando de Windows pasa a `irm <url>/get.ps1 | iex`, que sigue en «Próximamente» (sin URL inventada), con una frase de lo que hará.
- **Pruebas:** `crates/dayana/tests/it/get_ps1_contract.rs` (8 contratos de texto).

`install.ps1` no se toca (lo cambia otra tarea).

## Cómo se actualiza en cada release
Está en la cabecera de `get.ps1`: subir el zip a la release `v<versión>`, copiar la versión y el contenido de `dayana-windows-x86_64.zip.sha256` (solo el hash) a `$Version` y `$ExpectedSha256`, y publicar el `get.ps1`.

## Verificación
- `cargo test -p dayana --test it -- get_ps1_contract::`, `cargo fmt --all -- --check`, `cargo clippy -p dayana --all-targets -- -D warnings`, `bash -n scripts/build-windows.sh`.
- Cada contrato se demostró con una rotura temporal, una a una (por ejemplo `Stop-Get` por `Write-Host`, `-or` por `-and`, quitar `$code = $LASTEXITCODE`), y se restauró.

## Atajos y pendientes
- La ejecución real de `get.ps1` no se ha probado: la VPS no tiene PowerShell. **La hace la orquestadora en el PC**, en dos pasos, desde la carpeta del repositorio:
  1. Sonda de sintaxis (PS 5.1): `powershell -NoProfile -Command "$e=$null;$t=$null;[void][System.Management.Automation.Language.Parser]::ParseFile('<ruta>\get.ps1',[ref]$t,[ref]$e);if($e){$e|%{$_.Message};exit 1}else{'ParseFile OK'}"`
  2. Con el marcador, `powershell -NoProfile -ExecutionPolicy Bypass -File <ruta>\get.ps1` debe fallar con «todavía no apunta a una release real» sin descargar nada. Con una release de prueba (versión y hash puestos en una copia), debe instalar; con un hash cambiado, debe parar antes de descomprimir.
- No se publicó ninguna release.
