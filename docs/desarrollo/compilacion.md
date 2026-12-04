# Compilación y pruebas

## Compilar

```bash
# Compilar en release
cargo build --release --workspace
```

## Puertas de calidad (G1)

Antes de enviar un cambio, deben pasar todos los siguientes comandos:

```bash
# Formato
cargo fmt --all -- --check

# Clippy (sin warnings)
cargo clippy --all-targets --all-features -- -D warnings

# Pruebas
cargo test --workspace

# Seguridad de dependencias
cargo deny check
```

### Pruebas adicionales según zona

```bash
# Si toca el banco de voz
cargo test -p dayana-voice --features bench
```

### Pruebas de la isla (GJS)

```bash
# Desde extension/dayana@andresdvst.github.io/
for t in tests/*.test.js; do gjs -m "$t" || exit 1; done
```

## Medir la RAM (CC-01)

Dayana debe usar **≤ 100 MB de RAM en reposo**. El script `scripts/measure-ram.sh` mide el RSS total del cgroup `dayana.service`:

```bash
# Medir con límite
scripts/measure-ram.sh dayana.service 100

# Medir sin límite
scripts/measure-ram.sh

# Auto-test
scripts/test-measure-ram.sh
```

### Interpretación del script

- **Salida 0**: dentro del límite
- **Salida 1**: límite excedido
- **Salida 2**: error de medición o argumentos inválidos

## Toolchains

El proyecto fija el toolchain en `rust-toolchain.toml`:

```bash
rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy
```

## Dependencias

Todas las dependencias deben pasar el análisis de seguridad (`cargo deny check`) y estar justificadas en el plan. Ver `deny.toml` para las reglas.

## Pruebas del detector "Dayana" (P-20)

Banco de pruebas del detector de activación:

```bash
cargo run --release -p dayana-voice --features bench --example wake_bench <folder> [--threshold <0-1>]
```

La carpeta debe contener subdirectorios:
- `training/`
- `positives/`
- `similar/` (opcional)
- `ambient/`

Grabaciones: WAV, 16 kHz, mono, 16-bit. Ver ayuda con `-- --help`.

## Pruebas del banco (voice features)

```bash
cargo test -p dayana-voice --features bench
```

Pruebas del banco que miden detección, falsas activaciones y latencia.

## Instalación de dependencias del sistema (Debian/Ubuntu)

```bash
sudo apt-get update
sudo apt-get install -y \
  git \
  libgtk-4-dev libadwaita-1-dev \
  libpipewire-0.3-dev libspa-0.2-dev \
  libdbus-1-dev libssl-dev \
  pkg-config cmake clang libclang-dev \
  gnome-shell-extension-prefs \
  pipewire-audio-client-libraries \
  wireplumber libwireplumber-0.4-dev \
  wl-clipboard \
  rustfmt clippy
```

> Para instalar `cargo` y `rustup`, usa el script oficial de Rust: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`

## Solución de problemas

Ver [problemas.md](../guia/problemas.md) para soluciones a problemas comunes.