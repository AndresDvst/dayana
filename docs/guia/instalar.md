# Instalar Dayana

> **Nota:** Hoy Dayana se instala **compilando desde el código**. No hay instalador con un solo comando (`curl | sh`) — eso vendrá en la fase 6 (issue #54/#18). Windows está en desarrollo (fase W) y **todavía no tiene instalador público**.

---

## Linux (GNOME 48, Wayland, Debian 13 / trixie)

### Requisitos previos

```bash
# Paquetes del sistema (Debian 13)
sudo apt-get update && sudo apt-get install -y \
  git curl build-essential pkg-config cmake clang libclang-dev \
  libgtk-4-dev libadwaita-1-dev rustup \
  pipewire-bin wireplumber wl-clipboard \
  libonnxruntime1.21 poppler-utils
```

> `rustup` instala el toolchain que fija `rust-toolchain.toml` (actualmente **Rust 1.99.1**):
> ```bash
> rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy
> ```

### 1. Clonar y compilar

```bash
git clone https://github.com/AndresDvst/dayana.git
cd dayana
cargo build --release --workspace
```

### 2. Verificar calidad (opcional, recomendado)

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
cargo deny check
```

### 3. Instalar la extensión de la isla (GNOME Shell)

La isla es una extensión GJS que vive dentro de `gnome-shell`. Se enlaza desde el repositorio (no se copia) para que los cambios se vean al recargar.

```bash
mkdir -p ~/.local/share/gnome-shell/extensions
ln -s "$PWD/extension/dayana@andresdvst.github.io" ~/.local/share/gnome-shell/extensions/
```

### 4. Instalar el lanzador de la ventana

```bash
mkdir -p ~/.local/share/applications
sed "s|@DAYANA_UI@|$PWD/target/release/dayana-ui|" \
  data/io.github.andresdvst.Dayana.Window.desktop \
  > ~/.local/share/applications/io.github.andresdvst.Dayana.Window.desktop
```

### 5. Cerrar sesión y volver a entrar

En Wayland es necesario para que GNOME cargue la extensión y el `.desktop`.

> Para deshacer: borra el enlace en `~/.local/share/gnome-shell/extensions/` y el archivo `.desktop` copiado.

### 6. Primera ejecución y configuración

1. Abre la ventana desde el menú de aplicaciones o pulsa la isla.
2. Ve a **Ajustes → Proveedores** y configura tus 3 proveedores (API keys, modelos, orden).
3. En **Ajustes → Voz** elige:
   - Proveedor de Whisper (Local / Groq / NVIDIA / OpenRouter)
   - Voz de Piper (descárgala del catálogo `rhasspy/piper-voices` con hash verificado)
   - Sensibilidad de "Dayana" (umbral 0.30–0.95, defecto 0.55)
4. En **Ajustes → Apps** conecta la cuenta de Google y activa o desactiva apps (GitHub, GitLab, etc.).
5. En **Ajustes → Avisos** añade repositorios a vigilar y elige si los avisos se dicen en voz alta.

### 7. Modelo de Whisper local (si lo elegiste)

Si usas Whisper local, descarga un modelo cuantizado (por defecto, `ggml-small-q5_1.bin`) en `~/.local/share/dayana/models/` (o `$XDG_DATA_HOME/dayana/models/`).

---

## Windows

**En desarrollo (fase W).** Hay un `install.ps1` básico, también en desarrollo; **no hay instalador público**.

- El paquete se genera desde Linux con `scripts/build-windows.sh` (mingw-w64).
- Se ejecuta desde la carpeta del paquete, en una PowerShell de 64 bits sin elevar: `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1`
- Pregunta por 3 proveedores y sus modelos, el Whisper, las claves de API (sin mostrarlas) y el arranque con la sesión.
- Si falta el Visual C++ Redistributable 2015-2022 (x64), que necesita la voz, pide permiso, lo descarga de Microsoft, comprueba su firma e instala tras el UAC.
- Con un solo UAC copia el programa a `%ProgramFiles%\Dayana` y verifica su sha256.
- `-WhatIf` no cambia nada; `-Uninstall` desinstala.

La lógica se prueba con Wine; la seguridad no se valida en Wine.

---

## macOS

Planeado para después de Windows y Linux. Sin fecha.

---

## Actualizar

```bash
cd dayana
git pull
cargo build --release --workspace
# Repetir pasos 3 y 4 si cambiaron la extensión o el .desktop
# Cerrar sesión y volver a entrar
```