# Progreso: Windows

Actualizado: 2026-12-04

Orden de los sistemas: **Windows → Linux → macOS**. Enlaces: [General](PROGRESO-GENERAL.md) · [Windows](PROGRESO-WINDOWS.md) · [Linux](PROGRESO-LINUX.md) · [macOS](PROGRESO-MACOS.md) · [README](README.md)

Windows va primero. **Estado: diseño y plan aprobados (G0, 2026-12-04); la construcción no ha empezado.** Todo lo de Windows **necesita prueba real en el PC**: lo que se prueba en otro sistema solo valida la lógica, no la seguridad.

| Documento | Estado |
|---|---|
| [Arquitectura de Windows](docs/arquitectura-windows.md) | ✅ aprobada, con revisión de seguridad |
| [Plan de la fase W](docs/planes/fase-W.md) | ✅ aprobado |
| [Decisión multi-SO](docs/planes/version-windows.md) | ✅ |

Estados: ✅ hecho · 🔄 en curso · ⬜ pendiente. Abre el [tablero](docs/planes/tablero.md) para ver quién lleva cada unidad.

## Entrega 1: texto, aprobaciones, ventana, `run_command`, UAC y bandeja

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-00 | Cadena de compilación de Windows | #24 | ⬜ |
| W-01a, W-01b | Mover lo de Linux a `platform/linux` | #25, #26 | ⬜ |
| W-02a, W-02b | Costuras comunes (`write_atomic`, rutas protegidas, `Source`) | #27, #28 | ⬜ |
| W-03 | Crate `dayana-win32`: DPAPI, DACL y marca de integridad | #29 | ⬜ |
| W-07s | Pico de la barrera de procesos | #30 | ⬜ |
| W-04 | Demonio en modo texto | #31 | ⬜ |
| W-05 | Tubería con nombre y verificación del cliente | #32 | ⬜ |
| W-06a, W-06b | Textos comunes y ventana mínima con aprobación protegida | #33, #34 | ⬜ |
| M-RAM | Medir la RAM de la ventana en el PC | #35 | ⬜ |
| W-07a, W-07b | Lista negra, rutas protegidas y `run_command` con barrera | #36, #37 | ⬜ |
| W-08a, W-08b, W-08c | `sudo` con UAC, papelera, bandeja, toast e `install.ps1` básico | #38, #39, #40 | ⬜ |
| W-11a, W-11b | Ventana: historial, notas, acciones y ajustes | #46, #47 | ⬜ |

## Entrega 2: voz e isla

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-09a, W-09b | Audio WASAPI, Whisper y Piper con barrera | #41, #42 | ⬜ |
| W-10a | Isla siempre visible y su posición | #43 | ⬜ |
| W-10b, W-10c | Música, volumen, energía, fondo, captura y cerrar procesos | #44, #45 | ⬜ |

## Entrega 3: Meet, Wi-Fi, Bluetooth y PDF

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-12a | Meet con loopback por proceso | #48 | ⬜ |
| W-12b | Wi-Fi y Bluetooth | #49 | ⬜ |
| W-12c | `pdftotext` con barrera | #50 | ⬜ |

## Final: instalador y detección común

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-13a | Detección del SO, el escritorio y la RAM, y `[ram]` en el demonio | #51 | ⬜ |
| W-13b | `install.ps1` completo | #52 | ⬜ |

## Peticiones nuevas (también en Linux)

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-P5 | Color de acento | #5 | ⬜ |
| W-P6 | Carita de Dayana como icono | #6 | ⬜ |
| W-P7 | Icono del tipo de archivo en el adjunto | #7 | ⬜ |
| W-P8 | Posición de la isla | #23 | ⬜ |
