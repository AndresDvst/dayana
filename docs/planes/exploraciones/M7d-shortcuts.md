# Exploración de M7d: repaso de los `shortcut:` (carril 2) · 2026-11-16

`code-explorer` hizo esta exploración solo leyendo código. Las líneas son de `main` antes de M7c-2b. Desde M7c-2b, `tools/mod.rs:1340` está en `tools/tests.rs:223`, y `tools/mod.rs:61` y `:957` están en `tools/mod.rs:73` y en `tools/specs.rs:100`.

**Total: 145.** Por grupo:

- **A** (sigue valiendo): 124.
- **B** (disparador cumplido u obsoleto): 9.
- **C** (es de la fase 6): 2.
- **D** (sin disparador): 3.
- **E** (riesgo que conviene arreglar antes de la fase 6): 7.

El grupo A se clasificó en su mayor parte por el texto del comentario, con comprobaciones sueltas.

## B · Disparador cumplido u obsoleto → M7d-1 (solo comentarios)

| archivo:línea | qué pasa | acción |
|---|---|---|
| `providers/anthropic.rs:100` | `effort` fijo «low»; dice «medirlo en F2-U06» | disparador: «cuando haya clave de Anthropic» |
| `tools/tests.rs:223` (antes `tools/mod.rs:1340`) | estimador chars/4 ×1,3; «contrastar en F2-U06» | disparador nuevo (contrastar con `usage.prompt_tokens`) |
| `exec.rs:924` | subenums con `(_)` «hasta F2-U07+» | actualizar con lo que de verdad queda |
| `agent/turn/gate.rs:425` | resumen por `Debug` «hasta F2-U09+» | quitar la fase; disparador real |
| `dayana-ui/src/view/voice.rs:133` | «afinar en MB-07» (hecha) | quitar la referencia y decir por qué siguen fijos |
| `agent/compact.rs:87` | imagen como marcador «cuando la ventana adjunte imágenes (F4)» | disparador real |
| `voice/text.rs:165` | «revisar con frases reales en U07b» | disparador nuevo |
| `voice/stt/fallback.rs:225` | hilos según núcleos, «fijarlo con R-6 (U07b)» | disparador nuevo |
| `tools/net.rs:117` | «cuando haya órdenes locales (F3)» | «cuando exista un modo sin conexión» |

## C · Para la fase 6 (se anotan en su plan y no se tocan)

- `main.rs:144`: si se sustituye el binario, el `exec` falla, el demonio sale con 2 y lo reinicia systemd. Necesita `Restart=` en la unidad.
- `main.rs:646`: `pw-record` puede sobrevivir al `exec`. Lo cierra `KillMode=control-group` (R-22).

## D · Sin disparador → M7d-1

- `dayana-common/src/localtime.rs:4`: la zona horaria se lee una sola vez. Se le pone un disparador.
- `voice/tts/play.rs:99`: no hay plazo tras SIGKILL. Disparador: un `aplay` que se quede en estado D.
- `tools/desktop.rs:815`: que `gsettings` salga con 0 no prueba que dconf guardara el valor. Disparador: la G3 ve un fondo que no cambió.

## Rutas viejas en comentarios → M7d-1

- `tests/voice.rs:1369`: `voice_loop.rs` → `voice/voice_loop/transition.rs`.
- `tests/voice_chain.rs:12`: `dayana-voice/src/vad.rs` → `dayana-voice/src/vad/mod.rs`.
- `policy/caller.rs:202`: `turn.rs` → `agent/turn/gate.rs` (el `#[allow]` está en `gate.rs:308`).
- `tests/system.rs:613`: ya se corrigió en M7c-2b.

## E · Riesgo → M7d-2 (código y pruebas, G2 completa)

| archivo:línea | riesgo |
|---|---|
| `exec.rs:74` | `MAX_DISCARD` (64 MiB) también corta un comando **aprobado** que escribe mucho, así que puede dejar a medias algo que modifica |
| `tools/fs/write.rs:407` | `copy_file` sin tope: una copia enorme puede llenar el disco |
| `tools/fs/write.rs:310` | al escribir, el inodo nuevo pierde propietario, ACL, xattr y enlaces duros sin avisar |
| `redact.rs:22` | `hide_secrets` no cubre `curl -u a:b` ni `-H "Authorization: …"`, así que pueden llegar al registro y a `actions` (RF-08.3) |
| `providers/http.rs:157` | no ve una clave con `\/`, y un cuerpo cortado puede dejar un prefijo de la clave en un error |
| `agent/turn/steps.rs:371` | si el proceso muere a mitad de una orden que no es de energía, no queda fila en `actions` (RF-08.3) |
| `tools/desktop.rs:402` | el texto del portapapeles va en el `argv` de `wl-copy` (visible en `/proc/<pid>/cmdline`); arreglarlo pide stdin en `CmdSpec`: **lo decide el usuario** |

## Del grupo A, para saber

- `voice/lock.rs:53` (DEUDA M4): si se corta la señal del bloqueo, falla cerrado y la voz se queda sorda hasta reiniciar el demonio.
- Los plazos tras SIGKILL de `voice/stt/local.rs` y de `tts/speaker.rs` podrían reutilizar el de M2a en `exec.rs`. Es opcional.

## Añadido (2026-11-16, ef)

- `policy/blacklist/mod.rs:151` (`names_off_app`) y `:199` (la comprobación textual de `dayana`, R-66): estaban en el grupo A, pero **no tenían disparador** (son del grupo D). Les pone el disparador ef, en su carril: «si la G3 o el registro muestran negaciones de más, analizar el comando sin ejecutarlo en vez de mirar el texto».
