# MB-07c · Botón ▶ «Escuchar» en la pestaña Voz de Ajustes

**Fecha:** 2026-11-16 · **Fase:** mejora del PC (carril 2, voz) · **Plan:** `docs/planes/mejoras-pc-plan.md`, sección MB-07 (partida en MB-07a, MB-07b y MB-07c). **Requisitos:** RF-06.7, CC-01.3 y ADR-45.

**Estado:** commits `4d558b6` (RED comprobado antes de implementar: las pruebas no compilaban porque faltaban las funciones), arreglos `7416d7f` y fusión en `main` con `7541d1a`. G1 ×3 con `main` dentro: 3 763 ×3, 0 fallos, deny ✅, `unsafe` = 3. G2 (R, y PT junto con SF): APTO, sin CRÍTICO ni ALTO. G3 pendiente en el PC.

## Qué se construyó y por qué

MB-07a dejó que Piper recibiera la velocidad y la expresividad, y MB-07b añadió `PreviewVoice` en el demonio. Esta parte pone el botón que lo usa, para escuchar la voz antes de guardarla (RF-06.7, ADR-45).

- En la fila «Voz» de la pestaña Voz de Ajustes (crate `dayana-ui`), el botón ▶ «Escuchar» manda `Order::PreviewVoice` con la voz y los tres valores que hay en pantalla, estén guardados o no.
- La llamada va por `proxy.preview_voice` con el plazo de 10 s de `timed`.
- El botón se desactiva hasta la respuesta y se reactiva en todos los caminos: éxito, error, plazo, demonio reiniciado (`refuse`) y canal cerrado.
- Los errores se muestran con textos fijos de la ventana, nunca con el texto del demonio (regla de F4):
  - `LimitsExceeded`: «Ahora no puedo: estoy hablando, en una reunión o con el micrófono sin audio.»;
  - `InvalidArgs`: «Esa voz o esos valores no son válidos.»;
  - el resto: «No se pudo reproducir la muestra.».
- Una muestra buena borra el aviso de la anterior solo si ese aviso era de la muestra (`is_preview_error`), para no borrar los de Guardar.

## Archivos

- `crates/dayana-ui/src/view/voice.rs`: `preview_args`, `preview_error_text`, `PREVIEW_ERRORS` e `is_preview_error`.
- `crates/dayana-ui/src/window/dbus.rs`: `Order::PreviewVoice` en `refuse` y en `call`, sin `_ =>`.
- `crates/dayana-ui/src/window/settings/voice.rs` y `crates/dayana-ui/src/window/settings/mod.rs`: el botón y el cableado.
- `crates/dayana-ui/tests/preview_voice.rs`: pruebas nuevas, en archivo propio para no chocar con c4 al final de `window_view.rs`.

## Decisiones y desvíos respecto al plan

- **`preview_args` no sustituye valores:** un `SpinRow` nunca da valores no finitos, y el demonio rechaza lo que no sirve. Así la ventana no decide por el demonio.
- **Textos fijos:** el texto del demonio nunca se muestra en la ventana (regla de F4).
- **Botón sin esperar a que acabe la muestra:** se reactiva cuando el demonio responde, que es al tomar el hueco, no al terminar de sonar (ver BAJO abajo).

## Pruebas y verificación

- **G1 ×3 con `main` dentro:** 3 763 pruebas, ×3, 0 fallos. `cargo deny check` ✅ y `unsafe` = 3, igual que antes.
- **RED previo:** las pruebas de `preview_voice.rs` se escribieron antes que el código y no compilaban, porque faltaban las funciones.
- **Textos de error:** se prueban con los errores reales del bus (`MethodError`), no solo con valores inventados.

## Hallazgos de la revisión y cómo se resolvieron

Revisores: R, y PT junto con SF. APTO, sin CRÍTICO ni ALTO.

- **MEDIO, arreglado (`7416d7f`):** los errores reales del bus (`MethodError`) no estaban probados. Ahora sí.
- **MEDIO, arreglado (`7416d7f`):** el aviso de una muestra fallida se quedaba puesto. Ahora se borra.
- **MEDIO, arreglado (`7416d7f`):** `preview_args` sustituía valores. Ya no lo hace (ver decisiones).
- **MEDIO, justificado:** la reactivación del botón no tiene prueba automática, porque depende de GTK. Se comprueba en la G3 en el PC.
- **BAJO, no arreglado:** «Dayana no está» y `AccessDenied` dan el texto genérico, no uno propio.
- **BAJO, no arreglado:** el botón se reactiva mientras la muestra aún suena. El demonio responde al tomar el hueco y no al acabar de sonar. Si el usuario pulsa otra vez, sale «Ahora no puedo».

## Atajos (`shortcut:`) y pendientes

- **Ninguno nuevo.**
- **Pendiente en el PC:** la G3 de MB-07c (ver abajo).
- **Pendiente:** cerrar MB-07 en el tablero una vez hecha la G3.

## Cómo comprobarlo a mano

1. Abre Ajustes, ve a la pestaña Voz y mueve la velocidad, sin guardar.
2. Pulsa ▶. Tiene que sonar la frase fija con esa velocidad, sin haber guardado la configuración.
3. Con Meet abierto, pulsa ▶. Tiene que salir «Ahora no puedo: estoy hablando, en una reunión o con el micrófono sin audio.».
4. Después, `pgrep piper` debe salir vacío (Piper se libera al terminar).
