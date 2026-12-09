# Progreso: Windows

Actualizado: 2026-12-09

Orden de los sistemas: **Windows → Linux → macOS**. Enlaces: [General](PROGRESO-GENERAL.md) · [Windows](PROGRESO-WINDOWS.md) · [Linux](PROGRESO-LINUX.md) · [macOS](PROGRESO-MACOS.md) · [README](README.md)

Windows va primero. **Estado: en construcción.** El modo texto ya funciona (fase 1); herramientas, voz, isla, ventana y Meet están en curso. Una unidad en ✅ está construida e integrada, pero casi todo lo de Windows **todavía necesita prueba en un equipo real**: probarlo en otro sistema solo valida la lógica, no la seguridad. Todavía no hay instalador público.

| Documento | Estado |
|---|---|
| [Arquitectura de Windows](docs/arquitectura-windows.md) | ✅ aprobada, con revisión de seguridad |
| [Plan de la fase W](docs/planes/fase-W.md) | ✅ aprobado |
| [Decisión multi-SO](docs/planes/version-windows.md) | ✅ |

Estados: ✅ hecho · 🔄 en curso · ⬜ pendiente. El detalle de lo abierto está en el [tablero](docs/planes/tablero.md).

## Entrega 1: texto, aprobaciones, ventana, `run_command`, UAC y bandeja

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-00 | Cadena de compilación de Windows | #24 | ✅ |
| W-01a, W-01b | Mover lo de Linux a `platform/linux` | #25, #26 | ✅ |
| W-02a, W-02b | Costuras comunes (`write_atomic`, rutas protegidas, `Source`) | #27, #28 | ✅ |
| W-03 | Crate `dayana-win32`: DPAPI, DACL y marca de integridad | #29 | ✅ |
| W-07s | Pico de la barrera de procesos | #30 | ✅ |
| W-04a, W-04b, W-04c | Demonio en modo texto | #63, #64, #31 | ✅ |
| W-05 | Tubería con nombre y verificación del cliente | #32 | ✅ |
| W-06a, W-06b | Textos comunes y ventana mínima con aprobación protegida | #33, #34 | ✅ |
| M-RAM | Medir la RAM de la ventana en un equipo con Windows | #35 | ✅ |
| W-07a | Lista negra y rutas protegidas | #36 | ✅ |
| W-07b | `run_command` con barrera | #37 | ✅ |
| W-08a | `sudo` con UAC y papelera | #38 | ✅ |
| W-08b, W-08c | Bandeja, *toast* e `install.ps1` básico | #39, #40 | ✅ |
| W-11a | Ventana: historial y notas | #46 | 🔄 |
| W-11b | Ventana: acciones y ajustes | #47 | ✅ |

## Entrega 2: voz e isla

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-09a | Audio WASAPI y bloqueo | #41 | ✅ |
| W-09b | Whisper y Piper con barrera | #42 | ✅ |
| W-09c | Voz en el demonio de Windows | #108 | ✅ |
| W-10a | Isla siempre visible | #43 | 🔄 |
| W-10d | Posición de la isla en Ajustes | #97 | ✅ |
| W-10b | Música, volumen, energía y apagado | #44 | ✅ |
| W-10c | Fondo, captura, cerrar procesos y terminal | #45 | 🔄 |

## Entrega 3: Meet, Wi-Fi, Bluetooth y PDF

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-12a | Meet con *loopback* por proceso | #48 | ✅ |
| W-12b | Wi-Fi y Bluetooth | #49 | ✅ |
| W-12c | `pdftotext` con barrera | #50 | ✅ |

## Final: instalador y detección común

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-13a | Detección del SO, el escritorio y la RAM, y `[ram]` en el demonio | #51 | ✅ |
| W-13b-1 | `install.ps1`: preguntas, claves y desinstalación | #52 | ✅ |
| W-13b-2 | `install.ps1`: descargas de terceros y modelos verificados | #88 | ✅ |

## Peticiones nuevas (también en Linux)

| Unidad | Qué | Issue | Estado |
|---|---|---|---|
| W-P5 | Color de acento | #5 | ✅ |
| W-P6 | Carita de Dayana como icono | #6 | ✅ |
| W-P7 | Icono del tipo de archivo en el adjunto | #7 | ✅ |
| W-P8 | Posición de la isla | #23 | ✅ |

## Seguridad pendiente

| Qué | Issue | Estado |
|---|---|---|
| Integridad baja para las órdenes que se ejecutan sin aprobación | #85 | ⬜ |
