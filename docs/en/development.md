# Development Guide

Index of documentation for those who contribute code to the Dayana project.

## Content

- **[Contributing](../../CONTRIBUTING.en.md)** — General rules, gates, and security
- **[Project Structure](../desarrollo/estructura.md)** — Cargo workspace, crates, and responsibilities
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

For interpretation of the script, see its help.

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
cargo run --release -p dayana-voice --features bench --example wake_bench <folder> [--threshold <0-1>]
```

The folder should contain subdirectories:
- `training/`
- `positives/`
- `similar/` (optional)
- `ambient/`

Recordings: WAV, 16 kHz, mono, 16-bit. Get help with `-- --help`.

## Benchmark Tests (voice features)

```bash
cargo test -p dayana-voice --features bench
```

Tests measuring detection, false activations, and latency.

## System Dependencies (Debian/Ubuntu)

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

> For `cargo` and `rustup`, use the official Rust install script: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`

## Known Issues

See [../guia/problemas.md](../guia/problemas.md) for common issue solutions.