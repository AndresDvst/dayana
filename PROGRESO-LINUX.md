# Progreso: Linux

Actualizado: 2026-12-04

Orden de los sistemas: **Windows → Linux → macOS**. Enlaces: [General](PROGRESO-GENERAL.md) · [Windows](PROGRESO-WINDOWS.md) · [Linux](PROGRESO-LINUX.md) · [macOS](PROGRESO-MACOS.md) · [README](README.md)

Linux está construido en parte: GNOME en Wayland; otros escritorios, más adelante. En GNOME están hechas las fases 0 a 5; la 6 (instalador) está pendiente. Las pruebas reales en el PC (G3) están **en pausa** (#15) hasta que haya un equipo con Linux.

## Fases de Linux (GNOME)

| Fase | Contenido | Estado | Enlaces |
|---|---|---|---|
| 0 | Preparación, esqueleto y banco del detector | ✅ | [F0-U01](docs/construccion/F0-U01.md), [F0-U02](docs/construccion/F0-U02.md) |
| 1 | Núcleo: proveedores con respaldo y modo texto | ✅ | [cierre](docs/construccion/F1-cierre.md), [plan](docs/planes/plan-general.md) |
| 2 | Herramientas del PC con aprobaciones | ✅ (G3 en parte; el resto, en pausa: #15) | [cierre](docs/construccion/F2-cierre.md), [plan](docs/planes/fase-2.md) |
| 3 | Voz | ✅ (G3 en parte; el resto, en pausa: #15) | [cierre](docs/construccion/F3-cierre.md), [plan](docs/planes/fase-3.md) |
| 4 | Isla (extensión de GNOME Shell) y ventana (GTK4) | ✅ (G3 en parte; el resto, en pausa: #15) | [cierre](docs/construccion/F4-cierre.md), [plan](docs/planes/fase-4.md) |
| 5 | Meet, Calendar y avisos | ✅ (G3 en parte; el resto, en pausa: #15) | [cierre](docs/construccion/F5-cierre.md), [plan](docs/planes/fase-5.md) |
| 6 | Instalador de Linux (`install.sh`, Debian 13 + GNOME 48) | ⏸ plan rehecho como instalador de Linux (#18); espera su G0 (#54), unidades #55 a #62 | [plan](docs/planes/fase-6.md) |

Además se hicieron [mejoras y peticiones nuevas](docs/planes/mejoras-pc-plan.md) ([peticiones](docs/planes/peticiones-nuevas.md)) y arreglos de la G3. El índice completo está en la [bitácora](docs/construccion/README.md).

## G3 y arreglos abiertos

| Issue | Qué | Estado |
|---|---|---|
| #15 | G3 de Linux en el PC | ⏸ en pausa |
| #8 | No se puede adjuntar un PDF desde la ventana | ⬜ |
| #9 | Los puntos de «escribiendo» no se mueven (CSS) | ⬜ |
| #10 | DeepSeek pone los datos en el campo equivocado | ⬜ |
| #11 | La isla deja avisos al desactivarla y activarla | ⬜ necesita prueba real |
| #12 | Medir si la RAM vuelve a reposo tras hablar | ⬜ necesita prueba real |
| #13 | Meet sin micrófono: configurar PipeWire y una llamada real | ⏸ necesita prueba real |

Resultados de la última G3: [2026-11-27](docs/guias/resultados-PC-2026-11-27.md).

## Escritorios futuros

KDE Plasma, Hyprland, XFCE y Cinnamon, **en paralelo**. Hoy todo es de GNOME. Orden:

1. Adaptar lo que es exclusivo de GNOME: la isla como extensión de GNOME Shell, `gsettings` (fondo de pantalla), el portal y las notificaciones.
2. Después, las dependencias propias de cada escritorio.

| Escritorio | Estado |
|---|---|
| GNOME (Wayland) | 🔄 construido en parte: ver las fases |
| KDE Plasma | ⬜ |
| Hyprland | ⬜ |
| XFCE | ⬜ |
| Cinnamon | ⬜ |
