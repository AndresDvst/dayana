# Versión para Windows · decisión y encargo

**Fecha:** 2026-12-03. **Quién decide:** Andrés. **Estado:** ⬜ pendiente de arquitectura, plan y G0.

## 1. La decisión

- **Dayana tendrá una versión para Windows, y va primero.** Andrés pasó su PC a Windows 11 el 2026-12-03. Hasta que la versión de Windows funcione, el trabajo se centra en ella; **Linux queda en segundo plano** (su G3 está en pausa: `docs/guias/resultados-PC-2026-11-27.md`, «Pendiente»).
- **Diseño propio de Windows que no choque con el de Linux.** El código de Linux se conserva tal cual: tiene que seguir compilando y pasando todas sus pruebas (G1 completa en Linux) en cada unidad de Windows.
- **Prioridades del diseño:**
  1. **Bajo consumo.** CC-01 sigue en pie: ≤ 100 MB de RAM en reposo, Whisper y Piper bajo demanda, nada que gire en reposo. Se mide en el PC real.
  2. **Visualmente atractiva**, con el aspecto nativo de Windows 11 (Fluent: Mica o Acrylic, esquinas redondeadas, tema claro y oscuro del sistema), y el personaje de Dayana (RF-06.8).
- **Además, se corrigen los errores de hoy** (§5), en paralelo al diseño.

## 2. El equipo de destino

Mismo portátil de siempre, ahora con **Windows 11 Enterprise LTSC 2024** (compilación 26300): i5-7300U, 15,9 GB de RAM, Intel HD Graphics 620, sin GPU dedicada. Hoy no tiene Rust ni WSL instalados; instalar la cadena de compilación en Windows requiere la aprobación de Andrés (CLAUDE.md §3.5).

## 3. Qué se puede reutilizar y qué no

**Debería servir tal cual (a confirmar por `architect`):** proveedores y respaldo (RF-01), conversación que solo se añade, SQLite, tipos de la política y máquina de aprobaciones (RF-05), detector propio MFCC + DTW, Silero (ONNX Runtime tiene binarios de Windows), Whisper local y Piper (tienen versiones para Windows), Groq/NVIDIA/OpenRouter, Google (Gmail, Drive, Calendar) por HTTP.

**Necesita equivalente en Windows** (orientativo, lo decide `architect`):

| En Linux | Posible equivalente en Windows |
|---|---|
| Isla como extensión de GNOME Shell (Wayland no deja ventanas encima) | Ventana propia siempre encima, sin foco ni barra de tareas (`WS_EX_TOPMOST`, `WS_EX_NOACTIVATE`, `WS_EX_TOOLWINDOW`), con Mica/Acrylic |
| Ventana GTK4 + libadwaita | A decidir midiendo la RAM: Win32 + DirectComposition/Direct2D (crate `windows`), WinUI 3, Slint, egui… (WebView2 suele pasar de 100 MB) |
| D-Bus y comprobación de quién llama (RNF-04) | Tubería con nombre (*named pipe*) con ACL y comprobación del proceso cliente |
| `sudo` con `pkexec` y la ventana propia (RF-05.5) | La ventana propia de Dayana y después UAC (`runas`); la contraseña nunca pasa por el modelo |
| `pw-record` / `pw-play` (PipeWire) | WASAPI; Meet con captura por proceso (*process loopback*) |
| MPRIS, `wpctl`, `nmcli`, `bluetoothctl`, `gsettings` | SMTC (medios), Core Audio, WLAN API, Bluetooth de WinRT, `IDesktopWallpaper` |
| `gio trash` | Papelera de reciclaje (`IFileOperation`) |
| UPower, notificaciones, bloqueo de pantalla (D-6) | `GetSystemPowerStatus`, notificaciones *toast*, `WTSRegisterSessionNotification` |
| Captura de pantalla por el portal | `Windows.Graphics.Capture` |
| `secrets.toml` con permisos 600 | DPAPI o el Administrador de credenciales |
| Barrera de `run_command` (bwrap/Landlock, MB-02b) | *Job objects*, token restringido o AppContainer |
| Rutas protegidas (`~/.ssh`, `/proc/<pid>`…) | Su lista de Windows (`%USERPROFILE%\.ssh`, `%APPDATA%`, credenciales, unidades UNC, uniones y enlaces) |
| `gnome-terminal` + `claude` | Windows Terminal (`wt.exe`) |
| Instalador `.sh` (CC-05) | Instalador de Windows (PowerShell, MSI o winget): **cambia CC-05, se decide en el G0** |

## 4. Lo que tiene que entregar la VPS antes de escribir código

1. **`architect`:** sección «Versión Windows» en `docs/arquitectura.md` y sus ADR. Tiene que responder, como mínimo:
   - cómo convive con Linux sin romperlo: crates o módulos por plataforma, `cfg(target_os)` y qué parte se comparte;
   - la tecnología de la ventana y de la isla, **con su RAM medida o bien estimada** y su aspecto;
   - comunicación entre procesos y RNF-04; `sudo` → UAC; la barrera de `run_command`; los secretos;
   - cómo se compila y se prueba Windows desde la VPS (Linux): `cargo check`/`clippy`/pruebas con objetivo Windows (`x86_64-pc-windows-gnu` o `-msvc` con `cargo-xwin`) y qué solo se puede probar en el PC;
   - la política de `unsafe` (ADR-22) frente a las llamadas a Win32;
   - las dependencias nuevas (pasan por `security-reviewer` y `cargo deny`);
   - riesgos nuevos y las dudas para Andrés.
2. **`planner`:** `docs/planes/fase-W.md`, en unidades pequeñas con sus RF y criterios de aceptación. Primero lo mínimo útil (texto con los 3 proveedores, aprobaciones, la ventana), después la voz y la isla.
3. **REQUERIMIENTOS:** nueva versión con la plataforma Windows y los cambios (CC-05, RF-06.2, RF-05.5…).
4. **G0 con Andrés.** **No se escribe código de Windows hasta que lo apruebe** (CLAUDE.md §3.1). Lo que no esté decidido se le pregunta con el cuestionario.

## 5. Errores de hoy que hay que corregir

Salen de la G3 del 2026-11-27 (`docs/guias/resultados-PC-2026-11-27.md`). Siguen las puertas de siempre (CLAUDE.md §7).

| ID | Gravedad | Qué | Dónde |
|---|---|---|---|
| AR-24 | 🔴 ALTO | Desde la ventana no se puede adjuntar un PDF: el diálogo abre con el filtro «Texto» y el portal de GNOME no deja cambiarlo | `crates/dayana-ui/src/window/conversation.rs:342-360` (`FILE_FILTERS`). Propuesta: un único filtro por defecto «Todo lo admitido» |
| AR-25 | 🟠 MEDIO | La animación de «escribiendo» (PN1) no se mueve: error del CSS de GTK, `0%, 100% {` en un `@keyframes` | `crates/dayana-ui/src/window/style.css:102`. Añadir una prueba que cargue el CSS con el analizador de GTK |
| AR-04 (reabierto) | 🔴 ALTO | Con DeepSeek (Vertex) primero, sigue poniendo los datos en el campo equivocado: nota 6 rechazos, correo 6, `fs write` 4, borrador 8 (criterio ≤ 1) | Núcleo común: también afecta a Windows |
| AR-16 (resto) | 🟠 MEDIO | `disable`/`enable` ×10 de la isla deja 6 avisos de GNOME Shell (criterio 0) | Solo Linux |
| AR-18 (comprobar) | 🟠 | RAM: 17,9 MB al arrancar y 64,7 MB tras hablar; falta confirmar que vuelve a reposo | Medir en reposo tras 30 s y más |
| AR-11b (decisión) | 🟠 | Con Música apagada, `open_path` de un vídeo se permite | Pendiente de Andrés: ¿bloquear también abrir `.mp3`/`.mp4`, `.eml` e `.ics` con su app apagada? |

**Peticiones nuevas de Andrés** (necesitan diseño y G0; conviene diseñarlas **para Windows y Linux a la vez**):

- **PN-5:** elegir el color de acento de la ventana y de la isla (hoy todo es morado fijo), guardado en `config.toml`, respetando el contraste y el alto contraste. En Windows puede seguir el color de acento del sistema.
- **PN-6:** el icono de Dayana para el sistema debe ser la carita, no un micrófono (en Linux, `extension/…/island.js:80`; en Windows, el icono de la app y de la bandeja).
- **PN-7:** icono del tipo de archivo (texto, imagen, PDF) en la burbuja del adjunto, con nombre accesible.

**Decisiones pendientes de Andrés** (de la G3): AR-10c «Escuchando» o «Te escucho»; la isla en reposo «Escuchando» o «Dayana»; AR-11b (arriba).

## 6. Dayana multi-SO (decisión de Andrés, 2026-12-03)

**Dayana pasa a ser multi-SO: Windows, Linux y macOS.**
- Lo que hace funcionar a Dayana y no depende del sistema es común.
- Cada SO tiene su parte propia.

Andrés va a dar más indicaciones antes de empezar: **todavía no se encarga nada**.

**Cuatro documentos de progreso nuevos, en la raíz, junto al README y enlazados desde él** (decisión de Andrés: excepción a la regla de que toda la documentación vive en `docs/`):

| Archivo | Contenido |
|---|---|
| `PROGRESO-GENERAL.md` | **Progreso de lo común**, lo que no depende del SO: proveedores y respaldo (RF-01), la conversación, SQLite (notas, recordatorios y registro), la política y las aprobaciones (RF-05), el detector de «Dayana», Whisper y Piper, Google (Gmail, Drive y Calendar)… |
| `PROGRESO-WINDOWS.md` | Progreso de la versión de Windows (este plan, que va primero) |
| `PROGRESO-LINUX.md` | **El progreso de Linux hasta hoy** (fases 0 a 6, con la G3 en pausa). Además, que **en el futuro se adaptará a otros escritorios, no solo a GNOME: KDE Plasma, Hyprland, XFCE y Cinnamon** |
| `PROGRESO-MACOS.md` | Progreso de macOS (sin empezar) |

**Orden de los SO:** primero Windows, después Linux (terminar su G3) y después macOS.

**Un instalador para todos los SO** (cambia CC-05 y la fase 6). El instalador:
- detecta el **sistema operativo**;
- si es Linux, detecta también el **escritorio** (GNOME, KDE Plasma, Hyprland, XFCE, Cinnamon…);
- lee la **RAM del equipo** y calcula el **tope de RAM**: comprueba que el equipo tiene RAM suficiente para que Dayana funcione y para lo que necesita al trabajar (Whisper, Piper y lo demás que se carga bajo demanda). Guarda el tope en `config.toml`. **Solo es un tope:** no cambia qué se instala, y el reposo sigue en ≤ 100 MB (CC-01);
- instala lo que corresponda a ese SO y ese escritorio.

**Consecuencias para el diseño** (para `architect` y `planner`, cuando Andrés dé la señal):
- La separación por plataforma de W-ARQ se piensa para los tres SO, aunque ahora solo se construya Windows.
- El plan de la fase 6 se rehace: el `install.sh` actual es solo para Debian y GNOME.
- Los 4 documentos los escribe `doc-updater` a partir del tablero y de las bitácoras.

**Escritorios de Linux** (cuando le toque a Linux, después de Windows; se hacen **en paralelo**):
1. Primero se adapta **lo que hoy es exclusivo de GNOME**: la isla, que es una extensión de GNOME Shell; `gsettings`; el portal y lo demás que solo existe en GNOME.
2. Después, **las dependencias de cada escritorio**: KDE Plasma, Hyprland, XFCE y Cinnamon.

**Dudas para el G0:** las cifras del tope de RAM (cuánto necesita Dayana para funcionar y para trabajar) y qué hace el instalador si el equipo no llega. Las propone `architect`.
