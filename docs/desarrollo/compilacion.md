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

Las pruebas de integración de `dayana` están juntas en un solo ejecutable, `it`. Para correr un módulo:

```bash
cargo test -p dayana --test it -- installer_contract::
```

El filtro es por subcadena (`sudo::` también casa con `win_sudo::`). En el PC de Windows, las pruebas `#[ignore]` se ejecutan con un filtro de módulo exacto y `--include-ignored`; las que abren el micrófono, la cámara o el altavoz, solo con alguien delante.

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
cargo run --release -p dayana-voice --features bench --example wake_bench -- <carpeta> [--umbral <0-1>] [--parcial]
```

La carpeta debe contener los subdirectorios:
- `entrenamiento/` (de 1 a 8 grabaciones)
- `positivos/`
- `parecidas/` (opcional)
- `ambiente/`

Grabaciones: WAV, 16 kHz, mono, 16-bit. Ver ayuda con `-- --help`.

## Pruebas del banco (voice features)

```bash
cargo test -p dayana-voice --features bench
```

Son las pruebas de la propia crate de voz y del banco; las medidas de detección salen de `wake_bench` (arriba).

## Instalación de dependencias del sistema (Debian 13)

```bash
sudo apt-get update && sudo apt-get install -y \
  git curl build-essential pkg-config cmake clang libclang-dev \
  libgtk-4-dev libadwaita-1-dev rustup \
  pipewire-bin wireplumber wl-clipboard \
  libonnxruntime1.21 poppler-utils
```

> `cargo` lo pone `rustup`, con el toolchain de `rust-toolchain.toml` (ver Toolchains).

## Solución de problemas

Ver [problemas.md](../guia/problemas.md) para soluciones a problemas comunes.