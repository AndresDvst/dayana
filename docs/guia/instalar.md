# Instalar Dayana

> **Nota:** Hoy Dayana se instala **compilando desde el código**. No hay instalador con un solo comando (`curl | sh`) — eso vendrá en la fase 6 (issue #54/#18). Windows está en desarrollo (fase W) y **todavía no tiene instalador público**.

---

## Linux (GNOME 48, Wayland, Debian 13 / trixie)

### Requisitos previos

```bash
# Paquetes del sistema (Debian/Ubuntu)
sudo apt-get update && sudo apt-get install -y \
  git cargo rustup \
  libgtk-4-dev libadwaita-1-dev \
  libpipewire-0.3-dev libspa-0.2-dev \
  libdbus-1-dev libssl-dev \
  pkg-config cmake clang libclang-dev \
  gnome-shell-extension-prefs \
  pipewire-audio-client-libraries \
  wireplumber libwireplumber-0.4-dev \
  wl-clipboard  # para portapapeles (RF-08.8)
```

> `rustup` instala el toolchain que fija `rust-toolchain.toml` (actualmente **Rust 1.99.1**):
> ```bash
> rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy
> ```

### 1. Clonar y compilar

```bash
git clone https://github.com/AndresDvst/Dayana-Agent.git
cd Dayana-Agent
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
4. En **Ajustes → Apps** conecta Google Calendar, Gmail, Drive, GitHub, GitLab.
5. En **Ajustes → Avisos** añade repositorios a vigilar y elige si los avisos se dicen en voz alta.

### 7. Modelo de Whisper local (si lo elegiste)

El instalador de la fase 6 descargará el modelo cuantizado (`small-q5_1` o similar). Mientras tanto, si usas Whisper local, descárgalo a `~/.local/share/dayana/models/` o la ruta que configure `XDG_DATA_HOME`.

---

## Windows

**En desarrollo (fase W).** No hay instalador público todavía.

El plan (`docs/planes/fase-W.md`) prevé:
- `install.ps1` en dos fases: sin elevar (HKCU, clave Run, preguntas, ACEs del marcador) y con un solo UAC (copia a `%ProgramFiles%\Dayana`, ACL, verificación sha256).
- Preguntas: 3 proveedores + API keys (sin mostrar en pantalla), voz, arranque automático.
- Descargas de terceros y modelos con sha256 fijado.
- Desinstalación completa (`install.ps1 --uninstall`).

Para probar en desarrollo se compila con `scripts/build-windows.sh` (mingw-w64 y Wine 10). La lógica se valida con Wine; la seguridad no se valida en Wine.

---

## macOS

Planeado para después de Windows y Linux. Sin fecha.

---

## Actualizar

```bash
cd Dayana-Agent
git pull
cargo build --release --workspace
# Repetir pasos 3 y 4 si cambiaron la extensión o el .desktop
# Cerrar sesión y volver a entrar
```