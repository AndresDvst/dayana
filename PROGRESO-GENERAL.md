# Progreso: lo común a todos los sistemas

Actualizado: 2026-12-04

Orden de los sistemas: **Windows → Linux → macOS**. Enlaces: [General](PROGRESO-GENERAL.md) · [Windows](PROGRESO-WINDOWS.md) · [Linux](PROGRESO-LINUX.md) · [macOS](PROGRESO-MACOS.md) · [README](README.md)

Lo que no depende del sistema operativo. Linux está construido en parte: GNOME en Wayland; otros escritorios, más adelante. Estados: ✅ hecho · 🔄 en curso · ⬜ pendiente. El detalle de cada unidad está en la [bitácora de construcción](docs/construccion/README.md) y los requisitos, en [REQUERIMIENTOS.md](REQUERIMIENTOS.md).

| Área | RF | Estado | Dónde |
|---|---|---|---|
| Proveedores de IA (7 soportados, 3 activos) y respaldo automático | RF-01 | ✅ | [Fase 1](docs/construccion/F1-cierre.md) |
| Conversación que solo se añade, con resumen automático | RF-01.3 | ✅ | [Fase 1](docs/construccion/F1-cierre.md) |
| SQLite: notas, recordatorios y registro de acciones | RF-04, RF-08.3 | ✅ | [Fase 1](docs/construccion/F1-cierre.md) |
| Política de acciones y aprobaciones | RF-05 | ✅ | [Fase 2](docs/construccion/F2-cierre.md) |
| Herramientas del PC con aprobación (archivos, comandos, escritorio) | RF-07 | ✅ en GNOME/Wayland; Windows 🔄 | [Fase 2](docs/construccion/F2-cierre.md) |
| Detector de «Dayana», VAD, Whisper (local o remoto) y Piper | RF-02, RF-03 | ✅ en GNOME/Wayland; Windows 🔄 | [Fase 3](docs/construccion/F3-cierre.md) |
| Meet, Calendar y avisos | RF-07.13, RF-08 | ✅ en GNOME/Wayland; Windows 🔄 | [Fase 5](docs/construccion/F5-cierre.md) |
| Google: Gmail, Drive y Calendar | RF-07 | ✅ | [Fase 5](docs/construccion/F5-cierre.md) |
| Adjuntos (texto, imagen y PDF) y dictado | RF-05, RF-06.1 | ✅ (el adjunto de PDF en la ventana tiene un fallo abierto, #8) | [Bitácora](docs/construccion/README.md) |
| Color de acento, icono de la app y de los adjuntos, posición de la isla | RF-06 | ⬜ (#5, #6, #7, #23) | [Tablero](docs/planes/tablero.md) |
| Un instalador por SO con la detección común y el tope de RAM | CC-05 | ⬜ | Linux: [fase 6](docs/planes/fase-6.md) · Windows: [fase W](docs/planes/fase-W.md) (#40, #51, #52) |
| Licencia, contribuciones y seguridad del repositorio | — | 🔄 (#16, #21) | [Código abierto](docs/planes/codigo-abierto.md) |

**Abierto:** el [tablero](docs/planes/tablero.md) tiene todo lo pendiente, con su issue. Lo hecho hasta el 2026-12-04 está en el [tablero histórico](docs/planes/tablero-historico.md).

**Proveedores abiertos:** #10 (DeepSeek pone datos en el campo equivocado).
