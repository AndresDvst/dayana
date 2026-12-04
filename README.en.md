# Dayana

Español: [README.md](README.md)

Dayana is a personal AI agent you control by voice on your desktop. Wake-word detection and the reply voice run locally; speech recognition can be local or remote, depending on configuration. It manages the PC and asks for approval on critical actions.

The rest of the documentation is in Spanish.

## Status

Dayana is multi-OS: Windows first, then Linux (built in part: GNOME on Wayland; other desktops later) and then macOS. Progress is tracked in these files (in Spanish): [`PROGRESO-GENERAL.md`](PROGRESO-GENERAL.md), [`PROGRESO-WINDOWS.md`](PROGRESO-WINDOWS.md), [`PROGRESO-LINUX.md`](PROGRESO-LINUX.md) and [`PROGRESO-MACOS.md`](PROGRESO-MACOS.md).

## Build and verify

```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
```

`rust-toolchain.toml` pins the toolchain to Rust 1.99.1.

## Contributing

Read [`CONTRIBUTING.en.md`](CONTRIBUTING.en.md), the [code of conduct](CODE_OF_CONDUCT.md) (Spanish) and [`SECURITY.md`](SECURITY.md). Report security flaws privately.

## License

GPL-3.0-or-later, with the attribution in [`NOTICE`](NOTICE): "Based on Dayana, by Andrés Campos (https://github.com/AndresDvst/dayana)". Full text in [`LICENSE`](LICENSE).
