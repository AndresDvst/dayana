# Estructura del proyecto

Dayana es un agente de IA personal por voz escrito en **Rust** con un workspace de Cargo. También tiene una extensión de GNOME Shell en **JavaScript (GJS)** y una ventana en **GTK4 + libadwaita**.

## Workspace de Cargo

La estructura del workspace es la siguiente:

```
Proyecto Dayana/
├── Cargo.toml              # Workspace root con 7 crates
├── Cargo.lock              # Bloqueo de dependencias
├── rust-toolchain.toml     # Fija Rust 1.99.1
├── README.md               # README principal
├── CLAUDE.md               # Reglas del proyecto
├── REQUERIMIENTOS.md       # Fuente de verdad de requisitos
├── install.ps1             # Instalador para Windows
├── crates/
│   ├── dayana-common/      # Compartido: configuración, secretos, rutas, SQLite, D-Bus
│   ├── dayana-voice/       # Voz: captura, VAD, detector, Whisper, Piper
│   ├── dayana/             # Demonio: agente, proveedores, herramientas, aprobaciones
│   ├── dayana-ui/          # Ventana GTK4 y modo --sudo
│   ├── dayana-stt/         # Ayudante Whisper local (proceso separado)
│   ├── dayana-win32/       # Biblioteca FFI para Windows (UAC, DPI, etc.)
│   └── dayana-win-ui/      # UI para Windows (Slint)
├── extension/                # Extensión GNOME Shell (GJS)
│   └── dayana@andresdvst.github.io/
├── data/                     # Archivos de datos, iconos, servicios systemd
├── scripts/                  # Herramientas de desarrollo
└── docs/                     # Documentación
```

## Crates

### `dayana-common` (lib)

Esquema de configuración y secretos, rutas XDG, esquema y consultas SQLite, nombres y tipos D-Bus. Lo comparten el demonio y la ventana sin arrastrar la voz ni GTK.

### `dayana-voice` (lib)

Procesos `pw-record`/`pw-play`, anillo, VAD, trait `WakeDetector`, Whisper, Piper, captura de Meet. Aísla las FFI y C++ (whisper.cpp, ONNX Runtime). Fase 3 independiente.

### `dayana` (lib + bin)

Agente, proveedores, enrutador, herramientas, política, aprobaciones, ejecutor, servidor D-Bus, avisos, Meet, registro. El demonio. Se divide en `lib` para pruebas de integración en `tests/`.

### `dayana-ui` (bin)

Ventana GTK4/libadwaita y modo `--sudo`. Proceso aparte (CC-01.3).

### `dayana-stt` (bin)

Ayudante Whisper local en su propio proceso (protocolo por stdin/stdout).

### `dayana-win32` (lib)

FFI para Windows: UAC, DPI, registro, bandeja de sistema, acceso a carpetas. Es una biblioteca que enlazan `dayana` y `dayana-win-ui`, no un proceso.

### `dayana-win-ui` (bin)

UI para Windows usando Slint. Proceso aparte (CC-01.3).

## Extensión GNOME Shell

Ubicada en `extension/dayana@andresdvst.github.io/`.

Estructura:

- `metadata.json` — Metadatos de la extensión
- `extension.js` — Entrada principal
- `island.js` — Isla flotante
- `daemon.js` — Cliente D-Bus
- `stylesheet.css` — Estilos

## Rutas de datos

| Qué | Ruta Linux |
|-----|------------|
| Configuración | `~/.config/dayana/config.toml` |
| Secretos | `~/.config/dayana/secrets.toml` (permisos 600) |
| Base de datos | `~/.local/share/dayana/dayana.db` |
| Reuniones | `~/Documentos/Reuniones/` |

## Flujo de trabajo

1. **Clonar** el repositorio
2. **Crear worktree** para una unidad de trabajo (`git worktree add .worktrees/<id> <id>`)
3. **Crear issue** previo a cualquier cambio
4. **Trabajar** en la unidad con sus pruebas (TDD)
5. **Abrir PR** citando el issue
6. **Puentear** (G1, G2, G3) y fusionar en `main`

Ver el [tablero de unidades](../planes/tablero.md) para el estado actual.