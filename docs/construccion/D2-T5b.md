# D2-T5b · #151: Whisper con la barrera ya no vence antes de lanzarse

**Fecha:** 2026-12-09 · **Rama:** `d2-t5b` · **Implementó:** un `gan-generator` de Claude.
**Requisitos:** RF-02 (voz), RF-05 (el hijo con barrera) y CC-03.

## Qué se construyó y por qué

Era el ALTO de D2-T5 que bloqueaba la voz de Windows. En `CliTranscriber::transcribe`, `verify_files` y `launch`
corrían dentro de `request_timeout(audio.len())` (~14 s con 2 s de audio). Verificar los 13 binarios y el modelo
de 190 MB tarda ~13 s en el exe de depuración, así que en el PC `whisper_real_con_la_barrera_transcribe_un_wav`
daba `Err(Timeout)` sin llegar a lanzar (commit de partida: ce4d29d1).

## Archivos

- `crates/dayana/src/voice/stt/cli.rs`

## Decisiones

- La verificación y el lanzamiento tienen su propio `LAUNCH_TIMEOUT` de 60 s, igual que Piper (`tts/speaker_win.rs:45`).
- `request_timeout` empieza tras lanzar, también para `child.wait(deadline)`.
- Se mantiene lo del #112: un lanzamiento que no vuelve vence, la cancelación durante el lanzamiento da `Cancelled` y el permit viaja con el hilo.

## Pruebas y verificación

- Nuevas (con `start_paused`): `el_plazo_de_la_transcripcion_empieza_al_lanzar` y
  `un_lanzamiento_colgado_vence_con_el_plazo_de_lanzamiento`. Fallaban con el código viejo.
- `cargo fmt` y clippy (Linux y Windows) limpios. `cargo test -p dayana --lib voice::stt`: 75/0. Wine `voice::`: 261/0.

## Hallazgos de la revisión

G2 con SEC, RR, SFH y PTA: sin CRÍTICO ni ALTO. MEDIO y BAJO (no bloquean), como subtareas del #151:

- [ ] El `Timeout` de lanzamiento y el de transcripción son indistinguibles, y el de lanzamiento no deja `warn!`.
- [ ] Si vence el plazo y el hilo acaba después, su error se pierde y un hijo lanzado queda sin `KillGuard` (lo mata el job `KILL_ON_JOB_CLOSE` al soltarse). Mejor `spawn_detached` + `settle` como Piper.
- [ ] Un lanzamiento que no vuelve retiene la ranura (`shortcut:` ya declarado).
- [ ] Peor caso: 60 s + plazo (70-85 s). Comprobar que ningún llamador espera menos.
- [ ] `LAUNCH_TIMEOUT` duplicada, porque `speaker_win.rs` solo compila en Windows.
- [ ] Pruebas que faltan: ranura retenida tras vencer, verificación que falla antes de 60 s da `Helper`, y 300 ms reales en `SlowLaunch`.

## Atajos

- `shortcut:` constante duplicada; unificar si el módulo de Piper pasa a compilar en todos los SO.

## Pendiente en el PC (orquestadora)

- `whisper_real_con_la_barrera_transcribe_un_wav` con una carpeta de solo los 13 archivos fijados. La de `w09c\whisper` trae el zip entero con `llama.dll` y la verificación la rechaza con razón.
