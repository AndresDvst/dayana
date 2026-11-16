# MB-07a · Piper recibe los parámetros de voz (`--length_scale`, `--noise_scale`, `--noise_w`)

**Fecha:** 2026-11-16 · **Fase:** mejora del PC (carril 2, voz) · **Plan:** `docs/planes/mejoras-pc-plan.md`, sección MB-07 (partida en MB-07a, MB-07b y MB-07c). **Requisitos:** RF-06.7 y CC-01.3.

**Estado:** commits `5871227` (RED y GREEN en el mismo encargo, con el rojo comprobado antes de implementar) y `d2261b9` (pruebas del MEDIO de PT), fusionados en `main` con `7c6a475`. G1 ×3: 3 556 ×3, banco 221, deny ✅, `unsafe` = 3. G1 con MB-17a y MB-17d dentro: 3 628, 0 fallos. G2 (R, SEC con SF y PT): APTO en los tres, sin CRÍTICO ni ALTO.

## Qué se construyó y por qué

Dayana ya guarda `length_scale`, `noise_scale` y `noise_w` en `[voice]`, pero Piper no los recibía. Esta unidad hace que lleguen al proceso, para que la velocidad y la expresividad de la voz se puedan ajustar (RF-06.7). Solo se pasan los que están puestos. Sin parámetros, el argv de Piper es idéntico al de antes.

- **`PiperConfig`** gana tres `Option<f32>`, copiados de la `VoiceConfig` en `from_vars`.
- **`voice_args()`** añade `--length_scale`, `--noise_scale` y `--noise_w` solo si el valor está puesto y en rango. Reutiliza `LENGTH_SCALE_RANGE`, `NOISE_SCALE_RANGE` y `NOISE_W_RANGE` de `dayana_common::config`.
- Un valor no finito (`NaN`, `inf`, `-inf`) o fuera de rango se **omite** con un `warn!` que no cita el valor. No se sustituye por otro.

## Archivos

- `crates/dayana/src/voice/tts/config.rs`: los campos, `from_vars` y `voice_args()`.
- `crates/dayana/src/voice/tts/speaker.rs`: una línea.
- `crates/dayana/tests/voice_tts.rs`: pruebas de argv.

## Decisiones y desvíos respecto al plan

- **Nombres con guion bajo (C-2 ✅):** son los del `piper` instalado, comprobados con `piper --help`.
- **Sin cambio cuando no hay parámetros:** el argv es el mismo que antes.
- **Sin sustitución:** un valor fuera de rango no se cambia por el límite más cercano. Se omite y se avisa.

## Pruebas y verificación

- **`voice_tts.rs`:** los tres parámetros, ninguno, uno solo, y los valores `NaN`, `inf`, `-inf`, `9.0` y `-0.1`.
- **`config.rs`:** `from_vars` copia los tres sin cruzarlos, y los bordes de cada rango por separado, generados desde las constantes (MEDIO de PT, cerrado en `d2261b9`).
- **Mutaciones:** las pruebas del MEDIO de PT se comprobaron con dos mutaciones, que hacen fallar las pruebas.
- **Incidencia:** una G1 intermedia dio 1 fallo porque coincidió con una mutación del agente de pruebas en el mismo worktree. Se repitió limpia. Lección: no lanzar la G1 mientras un agente edita el mismo worktree.

## Hallazgos de la revisión y cómo se resolvieron

Revisores: R, SEC (con SF) y PT. Todos APTO, sin CRÍTICO ni ALTO.

- **PT, MEDIO (2), arreglado:** no se probaba que `from_vars` no cruzara los valores, ni los bordes de cada rango. Se añadieron las pruebas y se comprobaron con dos mutaciones.
- **R, comprobado:** el formato `{}` de un `f32` nunca da notación científica (`1.0` sale como «1», válido para Piper).
- **SEC, comprobado:** no se puede inyectar ningún argumento.
- **BAJO, no arreglado:** los campos de `PiperConfig` son `pub`. `voice_args()` es la única puerta de salida, así que no cambia nada hoy.
- **BAJO, no arreglado:** el `warn!` puede repetirse en cada frase. Es casi inalcanzable porque la configuración ya valida al cargar.

## Atajos (`shortcut:`) y pendientes

- **Ninguno nuevo.**
- **Pendiente en el PC:** la G3 de voz (ver abajo).
- **Pendiente:** MB-07b (muestra `PreviewVoice` por D-Bus, después de MA-06) y MB-07c (botón ▶ de la ventana, después de MB-07b).

## Cómo comprobarlo a mano

1. En `config.toml`, en `[voice]`, pon `length_scale = 1.3`.
2. Reinicia el demonio y haz que Dayana hable. La voz tiene que sonar más lenta.
3. Con `length_scale = 9.0` sale un aviso en el registro y la voz suena normal (valor fuera de rango, omitido).
