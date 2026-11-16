# Fase 6: inventario de lo aplazado al instalador · 2026-11-16

Un agente `Explore` reunió esto leyendo unos 55 documentos. No sustituye a la arquitectura: es la lista de entrada para `architect` y `planner`.

> **Resuelto en ADR-53 a ADR-57 y en CC-12** (`docs/planes/fase-6.md`).

**Fuentes:**

| Sigla | Archivo |
|---|---|
| REQ | `REQUERIMIENTOS.md` |
| ARQ | `docs/arquitectura.md` |
| PG | `docs/planes/plan-general.md` |
| F2P / F3P / F4P | `docs/planes/fase-N.md` |
| MPC | `docs/planes/mejoras-pc-plan.md` |
| MPC15 | `docs/planes/mejoras-pc-2026-11-15.md` |
| MF | `docs/planes/mejora-f1-f3.md` |
| C/ | `docs/construccion/` |
| EX/ | `docs/planes/exploraciones/` |

**Unidades previstas** (PG:1173-1186):

- F6-U01: `--check` y el servicio.
- F6-U02: `install.sh` (1): preguntas, paquetes y compilación.
- F6-U03: `install.sh` (2): modelos, configuración, servicio y extensión.
- F6-U04: `--uninstall`, opcional.

**Condiciones:** el usuario tiene que confirmar **P-21** (REQ:623). **Antes de implementar F6** hay que haber terminado el plan de mejoras del PC, G3 incluida (REQ CC-11.1 y MPC:1408).

## 1. Servicio y systemd (F6-U01)

- `data/dayana.service` con:
  - `PartOf` y `WantedBy=graphical-session.target`;
  - `Restart=on-failure`;
  - `RestartSec=3`;
  - `MemoryMax=2G` (ARQ:624-638; RF-06.6, RNF-07).
- **`KillMode=control-group`**, nunca `process` ni `mixed` (PG:1179; F2P:986; C/F2-U19.md:93,120; ARQ:3897; R-21, R-22). Se prueba junto con `StopMeet` (C/F5-cierre.md:102,135).
- `Restart=` hace falta para que un pánico de la voz no tumbe el texto (F3P:1890; C/F3-cierre.md:72,147). `main.rs:144` (`shortcut:`) cuenta con que systemd lo reinicie si se sustituye el binario. `main.rs:646`: `pw-record` puede sobrevivir al `exec`, y lo cierra `KillMode`.
- `After=` pipewire y wireplumber, porque la fuente limpia solo se mira al arrancar (`voice/start.rs:137`; M10).
- `LimitCORE=0` como segunda capa. Valorar `ProtectProc=invisible` y `ProcSubset=pid` después de probar que no rompen la verificación del cliente (PG:832; C/F1-U10.md:103).
- El entorno se fija en la unidad, sin heredar `SSL_CERT_FILE` (PG:1103).
- `LogFilterPatterns=~^Schema error`, para las 567 líneas de onnxruntime (M8 (b); C/M8.md:16,33,65).
- Instalación: `daemon-reload` y `enable --now` (ARQ:659). RAM: `measure-ram.sh dayana.service 100` (PG:1101,1294; CC-01).
- `loginctl lock-session` desde el servicio de usuario (F2P:2846; C/F2-U15a.md:75).

## 2. `dayana --check` (F6-U01)

- Configuración, permisos de los secretos (con 644 sale con un código distinto de 0 y un mensaje claro) y modelos (PG:1179; ARQ:638).
- `RLIMIT_CORE` (PG:1102).
- Avisa si falta la clave del Whisper remoto que se eligió (ARQ:1138).
- Falla si `config.toml` o `secrets.toml` están rotos, aunque el demonio arranque igual (ARQ:2376).
- **Landlock con ABI ≥ 3**: lo comprueba con un conjunto de reglas de prueba, sin aplicarlo. Si no está, avisa de que «sin Landlock, `run_command` no funcionará» (EX/MB-02b-diseno.md:204-206; ADR-43b, R-96).
- El sha256 de Silero en `check_pieces` (F3P:1891; C/F3-cierre.md:73).

## 3. Paquetes y compilación (F6-U02)

- `set -Eeuo pipefail`; se niega a correr como root; comprueba Debian 13 y GNOME 48. Enseña la lista exacta y pide confirmación (PG:1180; ARQ:645-655; CC-05).
- `rustup` con la versión de `rust-toolchain.toml` (1.99.1). `cargo build --release --locked`.
- `unset` de `WHISPER_*`, `GGML_*` y `CMAKE_*`, y se compila en la máquina que lo va a ejecutar (con `GGML_NATIVE` puede dar `SIGILL`; F3P:272).
- **Para compilar:** `build-essential pkg-config cmake clang libclang-dev libgtk-4-dev libadwaita-1-dev`.
- **Para ejecutar:**
  - `pipewire-bin`;
  - `libonnxruntime1.21`;
  - `libgtk-4-1` y `libadwaita-1-0` ≥ 1.7;
  - `libglib2.0-bin` (`gio`);
  - el cargador SVG de librsvg para gdk-pixbuf (falta el nombre exacto del paquete);
  - `wl-clipboard`;
  - `gh` y `glab`, opcionales (MPC:1331).

## 4. Modelos, con descarga verificada (F6-U03)

Por HTTPS, con el sha256 fijado en el script. Si el archivo ya existe y su suma coincide, no se descarga otra vez. Un sha256 distinto aborta la instalación (ARQ:657).

| Modelo | Versión y sha256 | Tamaño | Notas |
|---|---|---|---|
| Whisper `ggml-small-q5_1.bin` | `ae85e4a9…11bb` | 190 085 487 B | Siempre, porque es el respaldo local (F3P:254) |
| Silero `silero_vad.onnx` | v6.2.3, `1a153a22…88e3` | 2 327 524 B | F3P:505 |
| Piper | `2023.11.14-2`, `a50cb45f…5992` | 26 460 462 B | Trae su `libonnxruntime.so.1.14.1` (C/F3-U05.md:43) |
| Voz Daniela | `.onnx` `7ceb1fc0…c985`, `.onnx.json` `aedbf696…852b` | — | MPC:1315; C/MA-09.md |

- Referencias de «Dayana» en `models/wake/`: archivos en 0600 y carpeta en 0700. **No están en el repositorio**, porque son grabaciones personales (P-24). Falta decidir de dónde salen.
- `models_dir` en 700 y los modelos en 600. A `models/` y `piper/` hay que darles un modo explícito: con `umask 002` quedan en 0775 y la voz no arranca (F3P:1636).

## 5. Configuración y secretos (F6-U02 y U03)

- Preguntas: los 3 proveedores, su orden y sus modelos; dónde va Whisper; la voz; el arranque automático.
  - Las claves se piden con `read -rs` (nunca en argv ni en el entorno) y se escriben con `install -m 600` y `umask 077` (ARQ:646-651; REQ:516; RF-01.4, RF-02.1).
  - Si se elige un Whisper remoto, se avisa de que el audio de la frase sale del PC (CC-10.1).
- Si la configuración ya existe, se pregunta antes de sobrescribirla. Para actualizar: `git pull && ./install.sh` (ARQ:658,662).
- Se crea la carpeta de configuración, porque `write_atomic` no la crea (C/F4-U08a.md:69). Hay que fijar el modo de `config.toml`, que hoy queda en 664 (MF:51).
- `wake_threshold` calibrado: 0,6 en el PC. El código sigue con 0,70 por defecto (REQ:627; `dayana-voice/src/wake.rs:74`).
- README: Dayana respeta `HTTPS_PROXY`, `NO_PROXY` y `SSL_CERT_*` (PG:447). Hace falta un README final.

## 6. Extensión y `.desktop` (F6-U03)

- `gnome-extensions install --force` y `enable`. Hay que cerrar sesión, porque es Wayland (ARQ:640). Va con `character/` (MPC:1324).
  - **Duda:** ¿zip o enlace? El README la enlaza, y la carpeta incluye `tests/`.
- En el `.desktop`, `@DAYANA_UI@` se sustituye con comillas, porque la ruta lleva un espacio, y se copia a `~/.local/share/applications` (F4P:54; README:56-77).

## 7. Seguridad

- **Los binarios, en una carpeta de root** que el usuario no pueda escribir: de esa carpeta depende la identidad de `Window` y `SudoWindow` (PG:644,1186; F2P:555; C/F2-U12.md:124). Se decide en **P-21**.
  - Es otro argumento contra `~/.local/bin`: una unidad y unos binarios en `~` quedan fuera de Landlock (R-97; C/MB-02b.md:86).
- Binarios y carpetas en **755** (error 12; F3P:1872).
- Landlock: no hay nada que instalar, solo comprobarlo (§2). No usar `chattr +i`.
- Heredado de SEC (F2P:2824,3018,3232), en F6-SECa y F6-SECb (CC-12.4):
  - poner un tiempo de espera a `suspend` y `lock` en bucle;
  - pedir `Confirm` si hay más de 3 cierres de procesos en 60 s;
  - `wifi_off`, `wifi_connect` y `bt_disconnect` con `tainted`;
  - `set_authorizer` de SQLite.

  **Decidido en CC-12.4: unidades aparte, F6-SECa y F6-SECb.**

## 8. Voz y PipeWire

- `~/.config/pipewire/pipewire.conf.d/60-dayana-microfono-limpio.conf` (`module-echo-cancel` WebRTC) y reinicio de PipeWire, con aprobación (M10; MF:23).

## 9. Google, `gh` y `glab`

- Guía para publicar la app en **Producción**: en Testing, el token caduca a los 7 días (CC-11.9, R-45/R-46).
- `dayana --google-login` (no `--calendar-login`).
- `gh` y `glab` son opcionales; si faltan, Ajustes muestra `missing_tool`.

## 10. Desinstalación (F6-U04, obligatoria, CC-12.3)

- Para y deshabilita el servicio. Quita los binarios, la unidad, el `.desktop` y la extensión.
- Por defecto conserva la configuración, los datos, los modelos y las reuniones.
- Ofrece «Desconectar Google» y borrar las voces descargadas (MPC:1332).

## 11. Otros

- Criterio de la fase:
  - una instalación real;
  - una segunda ejecución que no cambia nada;
  - `shellcheck` limpio;
  - la isla escucha al iniciar sesión (PG:1180,1294).
- El índice de `actions` en `schema.sql` (C/F4-U06.md:102).
- Un script que falle si un `shortcut:` no trae disparador (C/F5-cierre.md:97). Los `shortcut:` del grupo C de M7d (`EX/M7d-shortcuts.md`).
- La «limpieza de F6» (partir los archivos de voz) ya la hizo M7.

## Contradicciones y dudas que hay que cerrar en el diseño

1. **Dónde van los binarios:** ARQ:629,656 dice `~/.local/bin`, y PG, F2P y C/F2-U12 piden una carpeta de root (`/usr/lib/dayana`, `/opt/dayana`…). Lo decide **P-21**.
2. **Piper en una carpeta de root no funciona hoy:** `check_piper` exige que el dueño sea el usuario (`voice/tts/config.rs:143-151`). Solo `dayana-stt` acepta root.
3. **Google:** PG:1181 y ARQ:655,658 siguen hablando del ADC de `gcloud`. Pero Vertex usa una clave API (REQ:339,666) y Calendar su propio OAuth (ADR-33). R-12 sale como resuelto en ARQ:2382 y como abierto en ARQ:3887.
4. **`gh` y `glab`:** están en la lista de apt (ARQ:654), pero son opcionales (MPC:1331).
5. **`libonnxruntime1.21`** falta en la lista de ARQ:654, y ADR-26 todavía habla de la *release* de Microsoft.
6. **Las preguntas:** CC-05 (REQ:516) no pregunta por Whisper, ni por Vertex, ni por Calendar; ARQ y PG sí.
7. **`--uninstall`:** CC-05 no lo pide, y ARQ:664 lo da por hecho.
8. **Las referencias de «Dayana»** no están en el repositorio. Y el umbral por defecto (0,70) no coincide con el calibrado (0,6).
9. **El modo de `config.toml`** no está fijado.
10. **Puede que ya estén hechos:**
    - el registro antes de apagar, que ya cubre M3;
    - el error 11, porque el texto ya no dice `systemctl`.
11. **La extensión:** ¿zip o enlace?, y qué entra en el paquete.
12. **`ProtectProc`** está sin probar, y la comprobación de Landlock falta en la aceptación de F6-U01.
