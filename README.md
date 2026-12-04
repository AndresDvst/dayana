# Proyecto Dayana

English: [README.en.md](README.en.md)

Dayana es un agente de IA personal que se controla por voz en el PC del usuario: Windows primero; Linux, construido en parte: GNOME en Wayland; otros escritorios, más adelante (KDE Plasma, Hyprland, XFCE y Cinnamon); macOS después. La activación y la voz de respuesta se procesan en el propio equipo; el reconocimiento de voz puede ser local o remoto, según la configuración.

**Estado:** Dayana es multi-SO: Windows primero, después Linux (construido en parte: GNOME en Wayland; otros escritorios, más adelante) y luego macOS. El progreso está en [`PROGRESO-GENERAL.md`](PROGRESO-GENERAL.md), [`PROGRESO-WINDOWS.md`](PROGRESO-WINDOWS.md), [`PROGRESO-LINUX.md`](PROGRESO-LINUX.md) y [`PROGRESO-MACOS.md`](PROGRESO-MACOS.md).

## Estructura

- `crates/`: workspace de Cargo con 5 crates (`dayana-voice` incluye la API del detector de activación y su banco de pruebas):
  - `dayana-common`: código compartido.
  - `dayana-voice`: voz.
  - `dayana-stt`: ayudante de Whisper local en su propio proceso (protocolo por stdin y stdout).
  - `dayana`: demonio (biblioteca y binario).
  - `dayana-ui`: ventana.
- `scripts/`: herramientas de desarrollo (medición de RAM y su auto-test).
- `docs/`: documentación, ver más abajo.

## Compilar y verificar

```
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --workspace
```

`rust-toolchain.toml` fija el toolchain en **Rust 1.99.1**, que se instala con `rustup toolchain install 1.99.1 --profile minimal --component rustfmt,clippy`. Detalle en la [bitácora de F0-U01](docs/construccion/F0-U01.md).

En código de producción están prohibidos `unwrap()`, `expect()` y `let _ =`. `clippy.toml` los permite solo en las pruebas.

## Medir la RAM

```
scripts/measure-ram.sh [unidad] [límite_MB]
```

- `unidad`: unidad de usuario de systemd. Por defecto, `dayana.service`.
- `límite_MB`: opcional, entero de 0 a 999999. Se compara con el RSS total, que es el criterio conservador.
- Códigos de salida:
  - `0`: correcto, dentro del límite (o sin límite);
  - `1`: el límite se ha superado;
  - `2`: error, medición incompleta o argumentos no válidos.

Ejemplo, con el criterio CC-01 (≤ 100 MB en reposo): `scripts/measure-ram.sh dayana.service 100`.

Auto-test: `scripts/test-measure-ram.sh`. Crea dos unidades transitorias de usuario, las mide y las para al salir. Necesita systemd de usuario.

## Banco del detector de activación

Mide el detector de "Dayana" (P-20) con grabaciones de tu voz. Las grabaciones van fuera del repositorio.

```
cargo run --release -p dayana-voice --features bench --example wake_bench -- <carpeta> [--umbral <0-1>] [--parcial]
```

`<carpeta>` lleva `entrenamiento/`, `positivos/`, `parecidas/` y `ambiente/`, con WAV de 16 kHz, mono y 16 bits. Ayuda completa: añade `-- --help`. Detalle en la [bitácora de F0-U02](docs/construccion/F0-U02.md).

## Probar la isla y la ventana (hasta F6)

Hasta que exista el instalador (fase 6), la isla de GNOME Shell y la ventana se prueban a mano. Estos pasos cambian tu sesión de GNOME (un enlace en `~/.local` y un lanzador), así que hazlos a propósito. El instalador de F6 los hará solo.

Desde la raíz del repositorio, después de `cargo build --release --workspace`:

1. **Enlazar la extensión** de GNOME Shell. Es un enlace a la carpeta del repositorio, no una copia:

   ```
   mkdir -p ~/.local/share/gnome-shell/extensions
   ln -s "$PWD/extension/dayana@andresdvst.github.io" ~/.local/share/gnome-shell/extensions/
   ```

2. **Copiar el lanzador de la ventana.** La plantilla tiene `@DAYANA_UI@`; se sustituye por la ruta absoluta de `dayana-ui`, entre comillas porque la ruta tiene espacios:

   ```
   mkdir -p ~/.local/share/applications
   sed "s|@DAYANA_UI@|$PWD/target/release/dayana-ui|" data/io.github.andresdvst.Dayana.Window.desktop > ~/.local/share/applications/io.github.andresdvst.Dayana.Window.desktop
   ```

3. **Cerrar sesión y volver a entrar** (Wayland), para que GNOME lea la extensión y el lanzador.

Para quitarlos: borra el enlace de `~/.local/share/gnome-shell/extensions/` y el archivo `.desktop` copiado. La sesión de escritorio con el doble del demonio y las pruebas de la isla están en [`docs/guias/sesion-escritorio-F4.md`](docs/guias/sesion-escritorio-F4.md).

## Documentación

- [`REQUERIMIENTOS.md`](REQUERIMIENTOS.md): requisitos. Es la fuente de verdad.
- [`CLAUDE.md`](CLAUDE.md): reglas del proyecto y del equipo de construcción.
- [`docs/arquitectura.md`](docs/arquitectura.md): arquitectura.
- [`docs/planes/`](docs/planes/): plan general por fases y tablero de unidades.
- [`docs/construccion/`](docs/construccion/): bitácora de construcción, una por unidad. Su índice está en su [README](docs/construccion/README.md).
- [`docs/mockup/`](docs/mockup/): referencia visual de la interfaz.

## Contribuir

Lee [`CONTRIBUTING.md`](CONTRIBUTING.md), el [código de conducta](CODE_OF_CONDUCT.md) y [`SECURITY.md`](SECURITY.md) (los fallos de seguridad se avisan en privado).

## Licencia

GPL-3.0-or-later, con la atribución del [`NOTICE`](NOTICE): «Basado en Dayana, de Andrés Campos (https://github.com/AndresDvst/dayana)». Texto completo en [`LICENSE`](LICENSE).
