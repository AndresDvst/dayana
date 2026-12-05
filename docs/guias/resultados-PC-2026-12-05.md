# G3-E1 de Windows: resultados en el PC (adelantada, 2026-12-05)

Issue: #105. Plan: `docs/planes/fase-W.md`, «G3-E1». La orquestadora lo pasa por SSH en la sesión normal del mantenedor (tareas `/IT /RL LIMITED`, integridad media) **sin instalar**: el paquete de `main` (c368fb1, `scripts/build-windows.sh`) está en una carpeta temporal y el demonio se arranca a mano con `dayana.exe --pipe`. Lo que necesita la instalación con UAC, las claves o las manos del mantenedor queda para la mañana.

## Resultados

| Punto | Resultado | Detalle |
|---|---|---|
| **S1** · otro proceso abre la tubería | ✅ (el registro, tras el #106) | Una PowerShell del usuario que pide más derechos de los que da la DACL (`InOut`) → `ACCESS_DENIED`. Con los derechos exactos (`ReadData, WriteData, ReadAttributes, ReadPermissions, Synchronize`) conecta, pero el demonio cierra la conexión sin contestar al `hello` con un *nonce* falso ni al `approve`. **No queda en el registro:** el cierre solo se anota con `debug!` (#106). |
| **S2** · segunda instancia | ✅ | Un segundo `dayana.exe --pipe` sale con código 2: «no se pudo crear la tubería del demonio (¿ya hay un Dayana en marcha?): Acceso denegado». Un `NamedPipeServerStream` del usuario con el mismo nombre → `UnauthorizedAccessException`. |
| **S3** · servidor falso | ✅ | Con el demonio parado y un servidor de PowerShell con el nombre de la tubería, `dayana-win-ui --window` conecta, no manda nada (comprueba que el servidor no es el demonio) y sale con 0 sin mostrar ninguna ventana. |
| **S13** · DPAPI | ✅ en la misma sesión | `--set-key groq` con una clave **falsa** por stdin: `secrets.bin` ocupa 262 bytes y la clave no está en claro; el demonio lo descifra al arrancar. Carpeta: `D:P(D;OICI;FA;;;<marcador>)(A;OICI;RC;;;OW)(A;OICI;FA;;;SY)(A;OICI;FA;;;<usuario>)`. El archivo no lleva la ACE `OW`: **comprobarlo en S6** (el proceso restringido no debe poder cambiar su DACL). Falta cerrar sesión y volver a entrar (mañana). |
| **RAM** (reposo ≥ 30 s) | ✅ 38 MB | Demonio 16,5 MB y la isla 21,5 MB de conjunto de trabajo (privados: 2,9 y 3,3 MB), sin `config.toml` (las apps apagadas). Falta repetirla con la configuración y la ventana abierta. |

## Sonda del #104 (exe sin consola), casos 1-4

Un exe del subsistema GUI que hace `AttachConsole(ATTACH_PARENT_PROCESS)`, lanzado desde PowerShell 5.1 en una consola real:
- `$out = & exe …` → **PowerShell no espera**: `$LASTEXITCODE` vacío y la salida perdida;
- `& exe …` sin capturar → tampoco espera;
- `'texto' | & exe … | Out-String` → espera, código y salida correctos;
- `ProcessStartInfo` con la entrada redirigida y `WaitForExit` (como `Invoke-DayanaStdin` de `install.ps1`) → correcto.

Consecuencia: en el #104, `install.ps1` tiene que llamar a `dayana.exe` con `ProcessStartInfo`, y `dayana.exe --text` en una terminal queda como límite conocido, que decide el mantenedor. Los casos 5 y 6, que son interactivos, quedan para la mañana.

## #104 y #106 en el PC (paquete de la rama `i104`, más tarde la misma noche)

- **P1:** `install.ps1 -WhatIf` sale con 0, y la clave Run escribe `"C:\Program Files\Dayana\dayana.exe" --pipe`. Antes la escribía sin `--pipe` y el demonio no arrancaba; lo encontró E7.
- **P2:** `dayana.exe --detect | Out-String` devuelve 0 con las 7 claves. `'' | --set-key groq` devuelve 4 con el mensaje, y `'basura' | --init-config` devuelve 4 con «línea 1: no válida». `'hola' | --text` devuelve 0. No se crea ningún `config.toml`.
- **P3:** el demonio, arrancado por una tarea que abre el exe directamente (como la clave Run), y su isla no tienen **ninguna consola hija** (`conhost`).
- **S1 con el #106:** los tres intentos del cliente basura quedan en `%LOCALAPPDATA%\Dayana\dayana.log` como `WARN … conexión rechazada closed=Rejected`, sin la clave falsa.
- **P5:** al matar el demonio, la isla sale y lo anota en `dayana-ui.log`. `dayana-win-ui --basura` sale con 2 y anota el uso.
- **P4:** con un `config.toml` roto, el demonio lo registra como `aviso al arrancar … config.toml inválido (línea 1)`.
- **Falta, con el mantenedor:** `--text` y `--set-key` tecleados en una terminal (PowerShell no espera a un exe GUI; decide si se añade un lanzador `dayana.com`), y la instalación real con UAC.

## Pendiente para la mañana (con el mantenedor)

- Instalar con `install.ps1` (UAC). Justo después, por SSH: **S6**, **S7**, **S15** y la clave Run.
- Con sus manos: **S4** (un `dayana-win-ui.exe` lanzado a mano no puede aprobar), **S5** (`SendInput`), **S9** (UAC desactivado, solo con su permiso), **S11**, **S13** tras cerrar sesión, el Narrador, SmartScreen y la funcionalidad 1 a 7.
- **S8**, **S10**, **S12** y **S14**: después de W-08a (#38) y #104, sobre el paquete nuevo.
