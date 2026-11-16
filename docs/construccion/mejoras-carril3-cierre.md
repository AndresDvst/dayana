# Bitácora · Cierre del carril 3 «Interfaz y configuración» (mejoras del PC)

**Fecha:** 2026-11-16 · **Carril:** 3 de las mejoras del PC (sesión `proyecto-dayana-c4`) · **Plan:** `docs/planes/mejoras-pc-plan.md` · **Rama de los casos compartidos:** `casos-c3` (commits `394c9a5`, `6742c27`, `8b4c8dc`) · **Limpieza:** `b2052fa` en `main`.

**Estado:** **cierre técnico.** Las 16 unidades del carril están en `main` y en GitHub. Ningún trabajo de código del carril queda abierto. **La G3 en el PC sigue pendiente** (guía `docs/guias/sesion-escritorio-mejoras.md`, 44 pruebas), incluida la nitidez de C-7 y MB.5 de la isla.

## Qué se construyó en el carril y por qué

El carril 3 cubre la interfaz y la configuración: Ajustes en pestañas, la ventana con el tema del boceto, la isla como tarjeta con su personaje, las emociones y el guiño de la isla, y las cuentas de Google en Ajustes.

| Unidad | Qué construye | Bitácora |
|---|---|---|
| MB-01 | Configuración nueva: parámetros de Piper y `[alerts]` (batería, disco y aviso hablado apagables). | [MB-01.md](MB-01.md) |
| MB-04 | Avisos: `[alerts]` battery, disk y speak apagables; las forjas apagadas por defecto. | [MB-04.md](MB-04.md) |
| MB-05 | Ajustes en 4 pestañas (Proveedores, Voz, Apps y Avisos) con libadwaita. | [MB-05.md](MB-05.md) |
| MB-05c | Pestaña Apps en secciones (CC-11.8): `AppSection` y `DISPLAY_ORDER`. | [MB-05c.md](MB-05c.md) |
| MB-06 | Pestaña Voz: voces instaladas (`scan_voices`, sin enlaces a voces no instaladas). | [MB-06.md](MB-06.md) |
| MB-11 | Cuenta de Google en Ajustes → Apps (cedida por ef). | [MB-11.md](MB-11.md) |
| MB-13 | Capas SVG y modelo puro del personaje (`model.js`, 10 posturas, 32 SVG). | [MB-13.md](MB-13.md) |
| MB-14 | Personaje de 18 px en la isla, con el **plan B de R-64** (SVG teñido en lugar de la animación prevista), por decisión del usuario, antes de la C-7. | [MB-14.md](MB-14.md) |
| MB-15 | Isla como tarjeta (ADR-46, ADR-47 §6): «Aprobar» en el acento. | [MB-15.md](MB-15.md) |
| MB-15v | La pista de voz sabe si la aprobación admite voz (`ApprovalWire`), acordada con ef. | [MB-15v.md](MB-15v.md) |
| MB-16 | Señal `Mood` del demonio (`mood_for`), que nunca se muestra si algo falló (D-38). | [MB-16.md](MB-16.md) |
| MB-16 (guiño) | Guiño de «¿estás ahí?»: «Aquí estoy» y `Command::Wink` en la máquina de voz. | [MB-16-guino.md](MB-16-guino.md) |
| MB-17a | Ventana con el tema del boceto, barra lateral de 6 páginas y personaje. | [MB-17a.md](MB-17a.md) |
| MB-17b | Página Avisos real: punto de nivel, «Importante» en los warn y «Entendido» con nombre accesible. | [MB-17b.md](MB-17b.md) |
| MB-17c | Conversación del boceto: tarjeta «Próxima reunión» en la fila de resumen. | [MB-17c.md](MB-17c.md) |
| MB-17d | `NextMeeting` en el demonio: propiedad D-Bus `(ssx)` con la próxima reunión de hoy. | [MB-17d.md](MB-17d.md) |

Las unidades MB-17e-d y MB-17e-u («Con voz») y MB-07b/MB-07c (escuchar antes de elegir) son de otros carriles y no están aquí.

## Casos compartidos ventana ↔ isla

Los colores de estado ya coincidían. El saneado del texto no: la isla quitaba 50 caracteres de formato (Cf) que Rust dejaba pasar.

- **Qué se hizo:** `is_unsafe_char` se amplió a lo más estricto (la lista fija de Cf de Unicode 16). En la G2 de SEC se añadieron los selectores mongoles U+180B–180D y U+180F en los dos lados.
- **Efecto:** el asunto de Gmail rechaza esos caracteres con un error claro; títulos, notas y TTS los quitan; en las aprobaciones se ven escapados. `Meeting::new` pone «(sin título)» si el título queda vacío (caso de `calendar.rs`, hecho por ef).
- **Pruebas:** `tests/state_color_cases.tsv` y `tests/unsafe_char_cases.tsv`, leídos por `crates/dayana-ui/tests/shared_cases.rs` y por `extension/…/tests/shared.test.js`. Vistos buenos de ef y aa.
- **G2 (SEC, R, SF, PT):** 0 CRÍTICO, 0 ALTO.

## Limpieza (`refactor-cleaner`, `b2052fa`)

- Fuera `compose_character`, `base_classes` y el parámetro `_now` de `viewFor`.
- `contrast_ratio` y `luminance` solo en pruebas.
- Comentarios y bloques CONTRATO al día.
- G1 ×3: 4 005 pruebas por pasada. G2 (R, GS, SF y PT) sin hallazgos importantes.

## Verificación

- **Pruebas:** 4 008 (G1 de la última tanda de casos compartidos). 0 fallos.
- **RAM en reposo (CC-01):** **11,3 MB** (11 564 kB a los 30 s y a los 60 s), demonio *release* de `eabe6ef` en la VPS, con bus privado y sin configuración, voz ni UPower, como en F5. SIGTERM sale con código 0.
- **Atajos (`shortcut:`):** 20 de 182 en el repositorio, todos con disparador. Los más importantes:
  - la pista de voz al silenciar desde la isla o por voz durante una aprobación (ventana e isla); se cierra cuando el demonio publique el estado de la voz aparte;
  - sin cancelar un login de Google (`CancelGoogleLogin`);
  - `fsync` de Ajustes y una consulta en el hilo de GTK (a vigilar en la G3);
  - reintento de la isla si falla el bus;
  - la lista fija de Cf de Unicode 16 en `is_unsafe_char`.

## Riesgos para la G3 (en el PC)

1. Lo que solo se ve con GTK y GNOME reales: `kind_changed`, `has_unsaved`, el cableado de `serve` y el RSS de la isla, y `enable`/`disable` ×10 de la extensión.
2. Nitidez del personaje a 18 px (C-7).
3. Isla y demonio de la misma versión: `Approval (tsssxb)`. Si no coinciden, la isla no lee bien las aprobaciones.
4. Cuenta de Google en «Producción» (MC-P, del usuario). En «Testing» los tokens caducan a los 7 días.

## Lecciones de proceso

- **Revisores de cada G2 en el tablero.** Anotarlos ahí y dejar el detalle en la bitácora de la unidad.
- **Una sola guía de escritorio.** Hecha: `docs/guias/sesion-escritorio-mejoras.md`, 44 pruebas en orden práctico.
- **Tandas de G1 vacías o intermitentes.** Registrar la causa. Pasó una vez en la G1 de MB-14: se repitió en verde sin saber la causa.

## Cómo comprobarlo a mano

Seguir `docs/guias/sesion-escritorio-mejoras.md` en el PC del usuario. Para la RAM en la VPS: el demonio *release* en un bus privado (`dbus-run-session`) con `XDG_*` temporales, y `VmRSS`/`VmHWM` de `/proc/<pid>/status` a los 30 y 60 s (así se midieron los 11,3 MB). En el PC, cuando el demonio sea un servicio (F6), `scripts/measure-ram.sh`.
