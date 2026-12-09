# D2-T5c · #151: el plazo de Whisper cubre la primera transcripción en frío

**Fecha:** 2026-12-09 · **Rama:** `d2-t5c`.
**Requisitos:** RF-02 (voz), RF-05 (el hijo con barrera) y CC-03.

## Qué se construyó y por qué

Era el ALTO de D2-T5b (#151). Con la barrera, la primera transcripción en frío de Whisper local tarda 15,0 s con
2 s de audio (caliente, 3,7 s; medido en el PC de Andrés). El plazo de la petición era de 15 s, así que
`whisper_real_con_la_barrera_transcribe_un_wav` daba `Timeout`. Se amplían los plazos y se reajusta la cadena
completa para que ningún nivel venza antes que el de dentro.

## Archivos (`git diff --stat`)

- `crates/dayana/src/voice/stt/mod.rs`: `REQUEST_TIMEOUT` 15/25 s pasa a 30/45 s.
- `crates/dayana/src/voice/stt/cli.rs`: `LAUNCH_TIMEOUT` 60 a 30 s; campo `launch_timeout` inyectable solo en pruebas; prueba del peor caso de Windows.
- `crates/dayana/src/voice/voice_loop/mod.rs`: `TRANSCRIBE_WINDOW` 45 a 85 s.
- `crates/dayana-ui/src/window/dbus.rs`: `DICTATE_TIMEOUT` 110 a 155 s.
- `crates/dayana-common/src/dbus_api.rs`: documentación.
- `crates/dayana/tests/it/voice_stt.rs` y `voice_loop.rs`: pruebas ajustadas a los plazos nuevos.

## Decisiones

- Se descartó un plazo mayor solo para la primera petición: `whisper-cli` carga el modelo en cada petición, así que todas son «en frío».
- Invariantes: Linux 8+10+45 = 63 s y Windows 8+30+45 = 83 s, ambos <= 85 s (`TRANSCRIBE_WINDOW`); dictado 60+85 < 155 s.
- Coste: el peor caso patológico espera hasta 85 s (antes 45).

## Pruebas y verificación

- `cargo fmt` y clippy (Linux y Windows) limpios.
- G1 ligera: `cargo test -p dayana -p dayana-ui -p dayana-common` en Linux 5766/0; Wine `-p dayana` 2924/0.

## Hallazgos de la revisión

G2: ALTO de `rust-reviewer` y `silent-failure-hunter` (el invariante no cubría Windows) y arreglado dentro de la unidad. MEDIO y BAJO van a la lista de deuda de voz (#154):

- [ ] La ventana vence en silencio, sin `STT_FAILED` (`voice_loop/transition.rs:~410`).
- [ ] No hay aviso intermedio: `Transcribing` se publica como `Listening` (`daemon.rs:~116`).
- [ ] Ninguna prueba ata `DICTATE_TIMEOUT` a `LISTEN_MAX` + `TRANSCRIBE_WINDOW` (están en crates distintos).
- [ ] En Linux, el «listo» del ayudante (`READY_TIMEOUT` 10 s) podría vencer con la carga en frío de ~15 s; comprobar si `dayana-stt` escribe «listo» antes o después de cargar el modelo.
- [ ] El hecho medido se fija solo contra la constante.
- [ ] El suelo de 30 s se calibró con un solo punto: falta un `shortcut:`.
- [ ] `N5` pasa a `N15`.

## Atajos

- Ninguno marcado en el código; el suelo de 30 s (un solo punto de medida) queda como deuda arriba.

## Cómo comprobarlo a mano

En el PC, con la carpeta de solo los 13 archivos fijados, `whisper_real_con_la_barrera_transcribe_un_wav`: la primera petición, en frío, debe dar `Ok`.
