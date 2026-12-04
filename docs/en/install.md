# Installing Dayana

> **Note:** Dayana is currently installed by **compiling from source**. There is no single-command installer (`curl | sh`) — that will come in phase 6 (issue #54/#18). Windows is in development (phase W) and **has no public installer yet**.

---

## Linux (GNOME 48, Wayland, Debian 13 / trixie)

### Prerequisites

```bash
# Install Rust first (if not already installed)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# System packages (Debian/Ubuntu)
sudo apt-get update && sudo apt-get install -y \
  git \
  libgtk-4-dev libadwaita-1-dev \
  libpipewire-0.3-dev libspa-0.2-dev \
  libdbus-1-dev libssl-dev \
  pkg-config cmake clang libclang-dev \
  gnome-shell-extension-prefs \
  pipewire-audio-client-libraries \
  wireplumber libwireplumber-0.4-dev \
  wl-clipboard  # clipboard support (RF-08.8)
```

> `rustup` installs the toolchain pinned in `rust-toolchain.toml` (currently **Rust 1.99.1**):
> ```bash
> rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy
> ```

### 1. Clone and Build

```bash
git clone https://github.com/AndresDvst/Dayana-Agent.git
cd Dayana-Agent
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

In Wayland it's necessary for GNOME to load the extension and the `.desktop` file.

> To undo: delete the symlink in `~/.local/share/gnome-shell/extensions/` and the `.desktop` file you created.

### 6. First Run and Configuration

1. Open the window from the application menu or click the island.
2. Go to **Settings → Providers** and configure your 3 providers (API keys, models, order).
3. In **Settings → Voice** choose:
   - Whisper provider (Local / Groq / NVIDIA / OpenRouter)
   - Piper voice (download from `rhasspy/piper-voices` catalog with verified hash)
   - "Dayana" sensitivity (threshold 0.30–0.95, default 0.55)
4. In **Settings → Apps** connect Google Calendar, Gmail, Drive, GitHub, GitLab.
5. In **Settings → Alerts** add repositories to watch and choose if spoken alerts are enabled.

### 7. Local Whisper Model (if chosen)

For local Whisper, download a quantized model (e.g., `ggml-small-q5_1.bin`) to `~/.local/share/dayana/models/`.

---

## Windows

**In development (phase W).** Basic `install.ps1` exists, in development. No public installer yet.

The plan (`docs/planes/fase-W.md`) includes:
- `install.ps1` in two phases: without elevation (HKCU, Run key, questions, ACEs of marker) and with single UAC (copy to `%ProgramFiles%\Dayana`, ACL, SHA256 verification).
- Questions: 3 providers + API keys (not shown on screen), voice, auto-start.
- Third-party downloads and models with fixed SHA256.
- Complete uninstall (`install.ps1 --uninstall`).

For development testing, compiled for Windows using `scripts/build-windows.sh` (mingw-w64 and Wine 10). Logic validated with Wine; security not validated in Wine.

---

## macOS

Planned after Windows and Linux. No date.

---

## Updating

```bash
cd Dayana-Agent
git pull
cargo build --release --workspace
# Repeat steps 3 and 4 if the extension or .desktop changed
# Log out and log back in
```
