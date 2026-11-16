# MB-17c · Conversación del boceto: Próxima reunión, burbujas y tarjeta de aprobación (ADR-47 §1, §4 y §6)

**Fecha:** 2026-11-16 · **Fase:** Mejoras PC, carril 3 (`proyecto-dayana-f0`) · **Riesgo:** alto (aprobación) · **RF-05:** sí (RF-05.4) · **Plan:** `docs/planes/mejoras-pc-plan.md`, «MB-17c». **Requisitos:** RF-06.1 y RF-05.4; ADR-47 §1, §4 y §6. **Rama:** `mb-17c` (worktree `.worktrees/MB-17c`). Commits: `b306ce1` (RED), `e398f90` (GREEN) y `832f348` (arreglos de la G2). La fusión en `main` la hace el orquestador.

**Estado:** terminada en la rama. G1 pasada y G2 con el ALTO cerrado. **G3 en el PC pendiente** (ver «Cómo comprobarlo a mano»).

## Qué se construyó y por qué

- **Textos y reglas puras** en `view/conversation.rs`:
  - `meeting_text`: los 5 textos de ADR-47 §4. Devuelve `None` si no hay propiedad `NextMeeting`, y entonces la tarjeta no se muestra (RF-06.1).
  - `VOICE_HINT` y `voice_hint_visible(heard, meet, kind)`: la pista de voz solo se ve con la voz oyendo, sin Meet y en reposo, y solo en la tarjeta normal. Nunca en `sudo` (RF-05.4).
  - `heard_state`: recuerda el último estado de voz, porque el demonio publica `State = approval` por encima de `muted`.
  - `contrast_ratio` (WCAG) y `bubble_side`, compartido por Conversación e Historial.
- **`MeetWire`** (`Off`, `Recording`, `Finishing`, `Disabled`, `Unknown`) en `dayana-common/src/dbus_api.rs`. Es la única fuente de los nombres para el demonio, la ventana y `fake_daemon`. Incluye el proxy `meet()`.
- **Ventana:** sigue `NextMeeting` y `Meet` (`window/dbus.rs`, con los eventos `NextMeeting`, `MeetingFailed`, `Meet` y `MeetFailed`, y `forget_live` en Up, Down y Relinking).
- **Tarjeta «Próxima reunión»** en la fila de resumen (`window/summary.rs`). La hora se formatea en local con `glib::DateTime`. Si falla, muestra «--:--» y deja un `warn`.
- **Burbujas** (`window/turns.rs`): el usuario a la derecha con el acento, Dayana a la izquierda con el avatar de 32 px quieto. Una sola textura por proceso (`window/character.rs`).
- **Tarjeta de aprobación** (`window/card.rs`, solo estilo): es una burbuja de Dayana con `avatar-alert`. Aprobar va con el acento (`suggested-action` y `dayana-approve`), Rechazar en `#26262B`, y la pista va bajo los botones.
- **Cabecera:** título «Conversación» en `title-1`. «Con voz» se crea como `ToggleButton` oculto, sin función, para MB-17e.
- **CSS:** `--dayana-approve-bg`, `--dayana-approve-fg`, `--dayana-user-bubble-bg` y `--dayana-user-bubble-fg`.

La lógica de aprobar no cambió: 1,5 s, `seen_end`, Rechazar por defecto y `sudo` sin botones. Las pruebas existentes no se tocaron. SEC lo revisó línea a línea y el orquestador lo comprobó con el `git diff`.

## Archivos

- `crates/dayana-common/src/dbus_api.rs`: `MeetWire` y el proxy `meet()`.
- `crates/dayana-ui/src/view.rs` y `view/conversation.rs`: funciones puras.
- `crates/dayana-ui/src/window/{conversation.rs, dbus.rs, mod.rs, summary.rs, turns.rs, character.rs, card.rs, style.css}`.
- `crates/dayana-ui/examples/fake_daemon.rs`: usa `MeetWire`.
- `crates/dayana/src/dbus.rs`: 12 líneas, con los nombres de `MeetWire`.
- `crates/dayana-ui/tests/window_view.rs`: pruebas nuevas (214 líneas).
- `docs/planes/mejoras-pc-plan.md`: 5 líneas de la nota de la G2.

## Desvíos respecto al plan

- **`heard_state`:** no estaba en el RED. Hizo falta porque `State = approval` tapa a `muted`, y sin él la pista no se podía calcular bien.
- **Sin subtítulo del boceto («Hoy · …»):** la conversación visible no es necesariamente la de hoy.
- **«Con voz» creado oculto:** su función llega en MB-17e.
- **Silenciar desde la ventana durante una aprobación:** oculta la pista (`muted_here`). Desde la isla o por voz no la oculta hasta que acabe la aprobación (ver «Atajos»).

## Pruebas y verificación

- **RED** (`b306ce1`): pruebas de `meeting_text`, de la pista de voz honesta, de Meet activo, del lado de la burbuja y del contraste atado al CSS, antes de la implementación.
- **G1:** `cargo fmt --all -- --check` sin diferencias; `cargo clippy --all-targets --all-features -- -D warnings` sin avisos; `cargo test --workspace`: 3 710 pasan y 0 fallan; la isla pasa con `gjs`; `reqwest` no aparece en `dayana-ui`. G1 ×3 no se ha ejecutado: se hace al fusionar en `main`.
- **Dependencias:** ninguna nueva.

## Hallazgos de la revisión y cómo se resolvieron

Revisores de la G2: SEC, R, SF, PT y TD. Una ronda de arreglos (`832f348`).

**ALTO, cerrado en `832f348`:**
- **PT:** las pruebas de contraste no comprobaban que las reglas reales usaran las variables. Ahora `approve_and_user_bubble_paint_with_the_measured_variables` lo verifica. Re-revisión de PT: **CERRADO**. Queda un BAJO residual: la prueba solo mira los selectores exactos (no `:hover` ni compuestos); hoy no existe ninguna regla así.

**MEDIO, arreglados en `832f348`:**
- **`MeetWire` (TD, SF):** un único tipo compartido por demonio, ventana y `fake_daemon`.
- **Pista de voz (PT, TD):** pasa a una función pura, sin parámetros `bool` posicionales.
- **Silenciar desde la ventana (SEC, R):** oculta la pista durante una aprobación.

**BAJO, arreglado en `832f348`:** `warn` en `local_hhmm` si falla el formateo. Se quitó una prueba de texto poco útil.

**MEDIO y BAJO sin arreglar, justificados en el plan:**
- **Aprobar pasa de rojo (`destructive-action`) al acento (R MEDIO 3):** es lo que pide ADR-47 §6, aprobado por el usuario con el boceto. La lógica no cambia y `sudo` sigue sin botones.
- **Silenciar desde la isla o por voz durante una aprobación (SEC MEDIO, R MEDIO 1):** el demonio publica `State = approval` por encima de `muted`, así que la pista sigue visible hasta que termina la aprobación. Un «sí» por voz no se acepta en ese caso, así que no hay riesgo de seguridad. Se cierra cuando el demonio publique el estado de la voz aparte.
- **Contraste de otros colores (PT MEDIO 5):** el plan pide solo Aprobar y la burbuja del usuario. La burbuja de Dayana, Rechazar y la etiqueta de reunión son texto claro sobre fondo oscuro. Se miran en la G3.
- **`heard_state` sin un tipo más estrecho (TD BAJO-2), icono de respaldo del avatar (SF BAJO 3) y `contrast_ratio` público (TD BAJO-3):** no cambian el comportamiento.

## Atajos (`shortcut:`) y pendientes

- **Una marca `shortcut:` nueva** (`git diff b306ce1~1..HEAD`), en `view/conversation.rs`: silenciar desde la isla o por voz durante una aprobación no oculta la pista (`State` sigue en `approval`). Se mejora cuando el demonio publique el estado de la voz aparte. La documentación de `heard_state` remite a esa misma marca.
- **Pendiente:** la G3 en el PC. BAJO residual de PT: una regla futura con otro selector (`:hover`, compuesto) no la vería la prueba de contraste.

## Cómo comprobarlo a mano

**G3 en el PC, pendiente:**
1. Aprobar y rechazar desde la conversación: Aprobar aparece gris durante 1,5 s y solo se activa al ver el final; Intro rechaza.
2. Un `sudo` muestra el comando, sin botones y sin pista.
3. La pista de voz: visible con la voz en reposo, oculta con Meet, oculta con la voz silenciada, sorda o apagada, y oculta al abrir la ventana con una aprobación ya pendiente; silenciar desde la ventana la oculta.
4. Silenciar desde la ventana durante una aprobación oculta la pista.
5. Orca lee las burbujas y la pista, y no anuncia los avatares.
6. Con Contraste alto, los textos se leen bien.
7. «Próxima reunión» aparece con MB-17d ya en `main`.
8. GTK no avisa de errores en `style.css`.
