# Installing Dayana

> **Note:** Dayana is currently installed by **compiling from source**. There is no single-command installer (`curl | sh`) — that will come in phase 6 (issue #54/#18). Windows is in development (phase W) and **has no public installer yet**.

---

## Linux (GNOME 48, Wayland, Debian 13 / trixie)

### Prerequisites

```bash
# System packages (Debian 13)
sudo apt-get update && sudo apt-get install -y \
  git curl build-essential pkg-config cmake clang libclang-dev \
  libgtk-4-dev libadwaita-1-dev rustup \
  pipewire-bin wireplumber wl-clipboard \
  libonnxruntime1.21 poppler-utils
```

> `rustup` installs the toolchain pinned in `rust-toolchain.toml` (currently **Rust 1.99.1**):
> ```bash
> rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy
> ```

### 1. Clone and Build

```bash
git clone https://github.com/AndresDvst/dayana.git
cd dayana
cargo build --release --workspace
```

### 2. Verify Quality (optional, recommended)

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
```

### 3. Install the Island Extension (GNOME Shell)

The island is a GJS extension that lives inside `gnome-shell`. It is symlinked from the repository (not copied) so changes are visible when reloaded.

```bash
mkdir -p ~/.local/share/gnome-shell/extensions
ln -s "$PWD/extension/dayana@andresdvst.github.io" ~/.local/share/gnome-shell/extensions/
```

### 4. Install the Window Launcher

```bash
mkdir -p ~/.local/share/applications
sed "s|@DAYANA_UI@|$PWD/target/release/dayana-ui|" \
  data/io.github.andresdvst.Dayana.Window.desktop \
  > ~/.local/share/applications/io.github.andresdvst.Dayana.Window.desktop
```

### 5. Log Out and Log Back In

In Wayland it's necessary for GNOME to load the extension and the `.desktop` file. After logging back in, enable it:

```bash
gnome-extensions enable dayana@andresdvst.github.io
```

> To undo: delete the symlink in `~/.local/share/gnome-shell/extensions/` and the `.desktop` file you created.

### 6. Piper and the VAD Model

On Linux the daemon does not download these by itself. Put them in place by hand (voice does not start without them):

- **VAD (Silero):** the file `silero_vad.onnx` (v6.2.3, 2,327,524 bytes) in `~/.local/share/dayana/models/`. Dayana checks its SHA256 on load and rejects it if it does not match. The `libonnxruntime1.21` library is already in the packages above.
- **Piper:** the executable at `~/.local/share/dayana/piper/piper`, owned by your user and not writable by group or others (`chmod go-w`). Download: `piper_linux_x86_64.tar.gz` from release 2023.11.14-2 of `rhasspy/piper` (SHA256 `a50cb45f355b7af1f6d758c1b360717877ba0a398cc8cbe6d2a7a3a26e225992`, per `docs/construccion/F3-U05.md`; the code only fixes the path, it does not download Piper on Linux). Voices are downloaded later from **Settings → Voice** and stored in `~/.local/share/dayana/models/` (`<voice>.onnx` and `<voice>.onnx.json`; the default is `es_AR-daniela-high`).

> These commands have not been tested on a clean machine.

### 7. Start the Daemon

There is no startup service yet (it will come with the phase 6 installer). Start it by hand:

```bash
./target/release/dayana &
```

### 8. First Run and Configuration

1. Open the window from the application menu or click the island.
2. Go to **Settings → Providers** and configure your 3 providers (API keys, models, order).
3. In **Settings → Voice** choose:
   - Whisper provider (Local / Groq / NVIDIA / OpenRouter)
   - Piper voice (download from `rhasspy/piper-voices` catalog with verified hash)
   - "Dayana" sensitivity (threshold 0.30–0.95, default 0.55)
4. In **Settings → Apps** connect your Google account and turn apps on or off (GitHub, GitLab, etc.).
5. In **Settings → Alerts** add repositories to watch and choose if spoken alerts are enabled.

### 9. Local Whisper Model (if chosen)

If you use local Whisper, download a quantized model (default: `ggml-small-q5_1.bin`) to `~/.local/share/dayana/models/` (or `$XDG_DATA_HOME/dayana/models/`).

---

## Windows

**In development (phase W).** There is a basic `install.ps1`, also in development; **there is no public installer**.

- The package is built from Linux with `scripts/build-windows.sh` (mingw-w64).
- Run it from the package folder, in a non-elevated 64-bit PowerShell: `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1`
- It asks for 3 providers and their models (suggests Vertex, NVIDIA and AI Studio, in that order), the Whisper option, the API keys (not shown) and auto-start at login.
- If the Visual C++ Redistributable 2015-2022 (x64) that voice needs is missing, it asks permission, downloads it from Microsoft, checks its signature and installs it after the UAC prompt.
- With a single UAC prompt it copies the program to `%ProgramFiles%\Dayana` and verifies its SHA256.
- `-WhatIf` changes nothing; `-Uninstall` uninstalls.

Logic is tested with Wine; security is not validated in Wine.

---

## macOS

Planned after Windows and Linux. No date.

---

## Updating

```bash
cd dayana
git pull
cargo build --release --workspace
# Repeat steps 3 and 4 if the extension or .desktop changed
# Log out and log back in
```
