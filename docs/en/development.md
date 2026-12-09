# Development Guide

Index of documentation for those who contribute code to the Dayana project.

## Content

- **[Contributing](../../CONTRIBUTING.en.md)** — General rules, gates, and security
- **[Project Structure](../desarrollo/estructura.md)** (in Spanish) — Cargo workspace, crates, and responsibilities
- **[Build and Test](../desarrollo/compilacion.md)** — Commands, verification, and measurements
- **[Architecture](../arquitectura.md)** — Diagrams, processes, RAM, and components
- **[Work Board](../planes/tablero.md)** — Units, gates, and issue states

## Key Rules

- **Language:** code names in English, comments and documentation in Spanish
- **Code:** forbidden `unwrap()`, `expect()` and default values that hide failures
- **Tests:** mandatory for security, provider fallback, and every new requirement
- **No real effects:** tests with mocks, no real `sudo` or D-Bus

## Main Tools

```bash
# Build in release
cargo build --release --workspace

# Verify quality
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
```

The integration tests of `dayana` are grouped in a single binary, `it`. To run one module:

```bash
cargo test -p dayana --test it -- installer_contract::
```

The filter matches by substring (`sudo::` also matches `win_sudo::`). On the Windows PC, run `#[ignore]` tests with an exact module filter and `--include-ignored`; those that open the microphone, camera or speaker only with someone present.

## Island Tests (GJS)

```bash
# From extension/dayana@andresdvst.github.io/
for t in tests/*.test.js; do gjs -m "$t" || exit 1; done
```

## Measuring RAM (CC-01)

Dayana must use **≤ 100 MB RAM at rest**. The script `scripts/measure-ram.sh` measures the RSS total of the `dayana.service` cgroup:

```bash
# Measure with limit
scripts/measure-ram.sh dayana.service 100

# Measure without limit
scripts/measure-ram.sh

# Auto-test
scripts/test-measure-ram.sh
```

### Interpreting the Script

- **Exit 0**: within the limit
- **Exit 1**: limit exceeded
- **Exit 2**: measurement error or invalid arguments

## Toolchains

The project pins the toolchain in `rust-toolchain.toml`:

```bash
rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy
```

## Dependencies

All dependencies must pass security analysis (`cargo deny check`) and be justified in the plan. See `deny.toml` for rules.

## Wake-word Detector Tests (P-20)

Wake-word detector benchmark:

```bash
cargo run --release -p dayana-voice --features bench --example wake_bench -- <carpeta> [--umbral <0-1>] [--parcial]
```

The folder must contain these subdirectories:
- `entrenamiento/` (training, 1 to 8 recordings)
- `positivos/` (positives)
- `parecidas/` (similar words, optional)
- `ambiente/` (ambient audio)

Recordings: WAV, 16 kHz, mono, 16-bit. Get help with `-- --help`.

## Benchmark Tests (voice features)

```bash
cargo test -p dayana-voice --features bench
```

These are the tests of the voice crate and of the benchmark itself; detection measurements come from `wake_bench` (above).

## System Dependencies (Debian 13)

```bash
sudo apt-get update && sudo apt-get install -y \
  git curl build-essential pkg-config cmake clang libclang-dev \
  libgtk-4-dev libadwaita-1-dev rustup \
  pipewire-bin wireplumber wl-clipboard \
  libonnxruntime1.21 poppler-utils
```

> `cargo` comes from `rustup`, with the toolchain in `rust-toolchain.toml` (see Toolchains).

## Known Issues

See [../guia/problemas.md](../guia/problemas.md) for common issue solutions.