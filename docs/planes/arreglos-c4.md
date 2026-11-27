# Plan de implementación: arreglos del carril c4 tras la G3 en el PC (AR-07, 08, 09, 10, 15v, 16, 17, 20, 21)

## Resumen

Son 14 unidades pequeñas: 11 en Rust (`dayana-ui`, y una consulta de `dayana-common`), 2 solo en GJS y 1 mixta. Ninguna toca el demonio. AR-07 se queda entera en c4: el arreglo está en la ventana o, como mucho, en `ConfigDraft::save`. Si al final la causa está en `dayana-common/src/config.rs`, se avisa a ef, pero no hace falta que haga nada. El plan cuenta con el código actual de `main`, después de PN1, PN2b y PN4c.

## Requisitos

- RF-06.1 (ventana), RF-06.2 (isla), RF-03.2 (umbral), RF-05 y R-65 (AR-07 falla cerrado), CC-01 (la CPU de la isla en reposo: ≤ 30 ticks en 5 min, C7) y CC-11 (personaje).
- CC-03: pruebas primero, y puras siempre que se pueda. Las pruebas de cada unidad van **en línea, en el archivo `view/*` que toca** (`#[cfg(test)]`), no al final de `tests/window_view.rs`: así no chocan entre *worktrees*. La excepción es `provider_cases.tsv`, que comparten Rust y JS.

## Causas encontradas al leer el código (lo que fija cada unidad)

| AR | Causa | Dónde |
|---|---|---|
| 08 | `gtk::Picture` toma como tamaño natural el de la textura (64 o 112 px) y crece con el contenedor. `width_request` solo fija el mínimo | `window/character.rs:36-45` (`picture()`) y `:172-183` (`avatar()`) |
| 09 (1) | `created_at` ya se guarda en hora local (`Db::local_now`, `db/record.rs:11-17`) y la consulta lo pasa otra vez a local: `datetime(t.created_at, 'localtime')` | `dayana-common/src/db/history.rs:157` |
| 09 (2) | `turn_widget` pinta `turn.tools` como chips con el nombre interno | `window/turns.rs:130-132` y `:154-171` |
| 09 (3) | El cuerpo va por `text()`, que fuerza `use_markup(false)` | `window/turns.rs:123-129` |
| 09 (4) | La `HeaderBar` del contenido enseña el título de la `NavigationPage` («Conversación»), y la página repite `title-1` | `window/mod.rs:399` y `:402-405`; `window/conversation.rs:110` |
| 10 | Cada fila centra su loseta (`halign(Center)`); `state_view` da «Dayana» en reposo; Notas enseña «0» y Avisos se oculta; el pie usa `kind.name()` y el id crudo del modelo; «Añadir» se apaga sin decir por qué; solo Conversación tiene `title-1` | `mod.rs:482-498`, `view.rs:27`, `summary.rs:158-161`, `view/sidebar.rs:78-97`, `settings/providers.rs:173` y `:215-219`, `view/settings.rs:166` |
| 15v | La etiqueta dice «Sensibilidad», pero el valor es un umbral: subirlo hace que Dayana oiga menos | `settings/voice.rs:91-95` |
| 16 | En el constructor se llama a `_update()` (que pone `style_class`) **antes** de `addChrome`: el actor aún no está en el escenario. `_reposition()` va con `notify::width` también sin asignación de tamaño | `island.js:72-75`, `:157`, `:208` |
| 17 | La postura `rest` parpadea cada 5-8 s (`blinkDelayMs`), también en la píldora plegada. Los bucles de pensar y hablar son pequeños: escala 1,12 y salto de 0,125 del lado | `model.js:531` y `:543`; `character.js:241-245`, `:264` y `:268` |
| 07 | **No se ve en una lectura del código.** El camino teórico es correcto: `apps_to_show(None)` → todas apagadas, `apps_merge(read_ok = false)` → `Some(now)` y `render_full` escribe `[apps]` si `!is_empty()`. Hay que reproducirlo con una prueba (ver AR-07) | `view/settings.rs:452-496`, `settings/alerts.rs:102-125`, `save.rs:70-81`, `config.rs:885-900` |

## Decisiones de Andrés (2026-11-26, cuestionario)

Mandan sobre las opciones recomendadas del plan de arriba.

| Pregunta | Decisión | Qué cambia en el plan |
|---|---|---|
| P1 · AR-09b, llamadas a herramientas en la Conversación | **El icono de la app que usó y la acción exacta que hizo** | AR-09b ya no oculta: cada llamada sale como una línea discreta con el icono de la app (el mismo de Ajustes → Apps) y la acción concreta. Por ejemplo, «Envió un correo a ana@…», «Movió 3 archivos a la papelera» o «Leyó el evento de las 10:00». Si la herramienta no es una app, sale con un icono genérico. El texto sale de los argumentos de la llamada guardados en el turno, saneado con `sanitize_line` y recortado; reutiliza el resumen de `actions` si existe. Riesgo medio: texto del modelo en la ventana, así que se suma `security-reviewer`. Pruebas puras de la función que arma la línea, para cada herramienta |
| P2 · AR-09c, Markdown | Interpretar la negrita y el código | Como en el plan (recomendada) |
| P3 · AR-15v, el umbral | **Invertir la escala** (sigue llamándose «Sensibilidad») | AR-15v toma la opción b: `shown = 1 − umbral` en `set_voice` y `threshold_to_save`, con las pruebas de ida y vuelta y de redondeo. Se suma `security-reviewer`, porque cambia lo que se escribe en `config.toml`. De serie se ve 0,45 (umbral 0,55). La nota avisa si la sensibilidad baja de 0,35 (umbral > 0,65) |
| P4 · AR-10a, el modelo en el pie | **Un nombre bonito sacado de una tabla** | AR-10a añade `model_label(id)`, con una tabla corta de los modelos en uso (DeepSeek V4.1 Flash, Nemotron 3.5 Lightning y Gemini 3.6 Flash). Un id desconocido sale con su último tramo. El id completo va en el *tooltip*. `// shortcut:` con la tabla: se actualiza cuando se retira un modelo |
| P5 · AR-10c, el estado en reposo | **«Escuchando»** | `sidebar_state_label` devuelve «Escuchando» en reposo, como el boceto |
| P6 · AR-20, proveedor sin modelo | Explicarlo y marcar la fila | Como en el plan (recomendada) |
| P7 · AR-17, el reposo | **Solo más espaciado** | Sin quitar el parpadeo de la isla plegada: `blinkDelayMs` pasa a 12-20 s en todas las posturas `rest`. El criterio sigue siendo C7, ≤ 30 ticks en 5 min. Si no llega, se vuelve a preguntar |
| P8 · AR-17, pensar y hablar | **Más visibles y con algo más que los distinga** | Además del doble (arcos a 1,3 y salto de 0,25), cada estado lleva un rasgo propio que se reconozca de un vistazo. Por ejemplo, al pensar, un brillo suave del color del estado en la píldora; al hablar, los puntos con el ritmo de la voz. Se ajusta con Andrés en la G3 |
| P9 · AR-10, capturas | Pendiente: Andrés las manda | Con la ventana a 900×640: las 6 páginas, Ajustes en sus 4 pestañas, una aprobación con el detalle largo, la isla plegada y desplegada, y un círculo en lo que vea descuadrado |

## Unidades

### AR-07 · Ilegible + Guardar = apps apagadas (RF-05, R-65) · riesgo ALTO

- **Archivos:** `crates/dayana-ui/src/window/settings/save.rs`, `window/settings/alerts.rs`, `view/settings.rs` y, solo si la causa está ahí, `dayana-common/src/config.rs` (en ese caso se avisa a ef). **NO TOCAR:** el demonio (`daemon.rs:1022-1023` ya apaga todas sin configuración), `settings/providers.rs` y `settings/voice.rs`.
- **Paso 0 (`code-explorer`, solo lectura):** seguir el D7 real, que fue un archivo de más de 64 KiB (`Previous::TooLarge`):
  - primer Guardar rechazado por `model` vacío;
  - el usuario escribe el modelo;
  - segundo Guardar.
  
  Hipótesis por orden:
  - (a) algo vuelve a poner `sections_read` a `true` entre los dos Guardar (`reload()` en `mod.rs:257-265` al volver a la página, o `reload_sections`);
  - (b) `fresh` vuelve a leer `Some` y `loaded == now` da `None`, y `ConfigDraft` conserva un `[apps]` que no existe;
  - (c) en el PC corría un binario de la ventana anterior al arreglo de R-65 (se mira con la fecha del binario en la G3).
- **Pruebas primero:**
  - `unreadable_oversized_config_saved_twice_keeps_all_apps_off`: archivo de 70 000 `#`, el camino puro `apps_to_show(None)` → `apps_merge(..., false)` → `ConfigDraft::save`, dos veces, la primera con error de modelo. Después, `Config::load(..).apps_off() == AppsOff::ALL` y el texto contiene `[apps]`. Va en `crates/dayana-ui/tests/settings_write.rs`, que ya existe para `render` y `parse`.
  - `apps_merge_after_failed_save_still_uses_screen`: `read_ok = false` sigue en `false` tras un Guardar que no escribió.
  - `apps_on_by_hand_are_the_only_ones_on`: se enciende una a mano y solo esa queda fuera de `off`.
- **Cambio:** arreglar la causa que encuentre el paso 0. Si es (a), no se marca `sections_read = true` sin una lectura con `Some` del archivo actual. Si las pruebas pasan sin tocar nada, la unidad se queda en esas pruebas y se va a la G3 con el binario nuevo (hipótesis c).
- **Hecho cuando:** las 3 pruebas pasan; G1; el `config.toml` que sale de un ilegible lleva `[apps] off = [<todas salvo las encendidas>]`.
- **G2 completa** (RF-05): `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer`.
- **ENELPC:** repetir D7 (copia, 70 000 `#`, Ajustes → Apps todas apagadas, encender solo «Música», Guardar con el modelo vacío y después con el modelo).
  - `grep -A1 '^\[apps\]' ~/.config/dayana/config.toml` lista todas menos `music`.
  - El arranque registra las apps apagadas.
  - Se restaura la copia.

### AR-08 · Avatar a 32 px y personaje a 56 px, nítidos (RF-06.1, CC-11) · riesgo bajo

- **Archivos:** `window/character.rs`. **NO TOCAR:** `turns.rs`, `card.rs` y `conversation.rs` (usan `avatar()` tal cual).
- **Cambio:**
  - `avatar()` (`:172-183`) y `picture()` (`:36-45`) pasan de `gtk::Picture` a `gtk::Image` con `pixel_size(AVATAR)` / `pixel_size(SIZE)` y `set_paintable(..)`. `gtk::Image` respeta el tamaño exacto y reduce la textura de escala 2 sin ampliarla.
  - Se mantienen `can_target(false)` y `AccessibleRole::Presentation`.
  - En `Character`, los campos `base` y `accents` pasan a `gtk::Image`.
- **Pruebas:** no hay prueba pura posible del tamaño (sin pantalla). La única lógica ya está probada (`compose_layers`). Se pide a `pr-test-analyzer` que lo confirme y no se añade ninguna.
- **Hecho cuando:** G1 y `grep -n "Picture" crates/dayana-ui/src/window/character.rs` vacío.
- **G2:** `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- **ENELPC:** sacar una tarjeta de aprobación y una conversación; captura. El avatar mide 32 px junto a la tarjeta y en cada burbuja, nítido y alineado a la misma x. El personaje de la barra mide 56 px (comparar con `capturas-PC-2026-11-17-personaje-tarjeta.png`).

### AR-09a · Horas bien y cortas (RF-06.1) · riesgo bajo

- **Archivos:** `dayana-common/src/db/history.rs:157`, `dayana-common/src/db/types.rs:328` (comentario), `dayana-ui/src/view/conversation.rs` (función pura) y `window/turns.rs:117-121`.
- **Cambio:**
  - `history.rs:157`: `datetime(t.created_at, 'localtime')` pasa a `t.created_at`.
  - Función nueva `pub fn turn_time(at_local: &str, today: &str) -> String`:
    - «16:03» si la fecha es la de hoy;
    - «17/11 16:03» si es de otro día;
    - si no tiene el formato `AAAA-MM-DD HH:MM[:SS]`, el texto tal cual, limpio.
  - En `turn_widget`, `today` sale de `glib::DateTime::now_local()` formateado como `%Y-%m-%d`. Si falla, la fecha va siempre: sin `unwrap`.
- **Pruebas primero:**
  - `conversation_rows_keep_stored_local_time` en `db/tests.rs`: se inserta `created_at = '2026-11-17 16:03'` y `at_local == "2026-11-17 16:03"`, sin desplazamiento.
  - En línea: `turn_time_today_shows_only_hhmm`, `turn_time_other_day_shows_date`, `turn_time_drops_seconds` y `turn_time_malformed_is_passed_through`.
- **G2:** `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- **ENELPC:** escribir «hola» a las HH:MM; la burbuja dice «Tú · HH:MM», sin segundos. En Historial, una conversación de ayer lleva «dd/mm HH:MM».

### AR-09b · Sin burbujas de herramientas (RF-06.1) · riesgo bajo · *depende de la respuesta P1*

- **Archivos:** `window/turns.rs` y `view/conversation.rs` (función pura).
- **Cambio (opción recomendada, ocultar):**
  - se borran `chips()` y su llamada (`turns.rs:130-132`, `:154-171`);
  - función pura `pub fn turn_visible(text_empty: bool, skipped: bool) -> bool`: un turno sin texto ni nada omitido no se pinta;
  - lo hecho queda en Registro (RF-08.3).
  
  Con la opción de la línea discreta: una línea `caption dim-label` «Usó Gmail», con `app_label` cuando la herramienta es una app y el nombre tal cual si no lo es.
- **Pruebas primero:** `tool_only_turn_is_hidden` y `text_turn_with_tools_is_shown` (en línea).
- **G2:** `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- **ENELPC:** «¿qué correos tengo?»; no sale ninguna burbuja con «gmail» y la respuesta sí sale. En Registro está la fila de `gmail`.

### AR-09c · Markdown básico (RF-06.1) · riesgo medio (*markup* de texto que viene de fuera) · *depende de P2*

- **Archivos:** `view/conversation.rs` (función pura) y `window/turns.rs:123-129`.
- **Cambio (recomendado):** `pub fn markdown_markup(raw: &str) -> String`.
  - Primero se escapa todo con `glib::markup_escape_text`.
  - Después se convierten solo `**x**` en `<b>x</b>` y `` `x` `` en `<tt>x</tt>`, emparejados dentro de una línea. Un signo sin pareja se queda tal cual.
  - El cuerpo usa `set_markup`, después de `strip_unsafe`.
  
  La alternativa (P2 b) es `strip_markdown`, que quita los signos, y la etiqueta sigue sin *markup*.
- **Pruebas primero:**
  - `markup_escapes_before_formatting` (`<b>hola</b>` del modelo sale literal);
  - `markup_bold_and_code`;
  - `markup_unpaired_markers_stay`;
  - `markup_no_cross_line_pairs`;
  - `markup_ampersand_and_quotes`;
  - `markup_survives_pango_parse`, que se comprueba con `gtk::pango::parse_markup`: es puro y no necesita pantalla.
- **G2:** `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y **`security-reviewer`** (inyección de *markup*, O-2).
- **ENELPC:** «explícame en negrita qué es Rust y pon `cargo build` como código»; se ve la negrita y la letra monoespaciada, sin `**`. Orca lee el texto sin los signos.

### AR-10a · Nombres visibles de los proveedores (RF-06.1, RF-06.2) · riesgo bajo

- **Archivos:**
  - `view/sidebar.rs`: `pub fn provider_label(name: &str) -> &str` con la tabla nvidia → NVIDIA, openrouter → OpenRouter, ai_studio / aistudio → Google AI Studio, vertex → Vertex AI, openai → OpenAI, anthropic → Anthropic y groq → Groq; lo desconocido sale tal cual. Se usa en `provider_line`.
  - `window/settings/providers.rs:215-219`: el desplegable «Tipo» enseña la etiqueta; el valor guardado sigue siendo `ProviderKind::name`.
  - `extension/.../model.js`: la misma tabla en `providerText`.
  - `tests/provider_cases.tsv`: los casos esperados pasan a «Usando Vertex AI». Esta tabla la leen Rust (`tests/window_view.rs:2729`) y JS.
- **Modelo en el pie (P4):** recomendado, el último tramo del id (`deepseek-v4.1-flash-maas`), con el id entero en el *tooltip*. Sin tabla de nombres de modelo, porque se retiran cada pocas semanas.
- **Pruebas primero:** `provider_label_maps_all_seven_kinds` (recorre `ProviderKind::ALL`, sin dejarse ninguno), `provider_label_unknown_passthrough` y las filas nuevas del TSV. En JS, `model.test.js` §12 actualizado.
- **NO TOCAR:** `ProviderKind::name`, porque es el valor de `config.toml`.
- **G2:** `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `gnome-shell-reviewer`. También `gjs -m tests/model.test.js`.
- **ENELPC:** el pie dice «Usando Vertex AI · deepseek-v4.1-flash-maas» sin cortarse a 280 px. La isla dice «Usando Vertex AI». En Ajustes, «Tipo» lista los 7 nombres y, tras Guardar, `config.toml` sigue diciendo `kind = 'vertex'`.

### AR-10b · Cabecera y títulos de página (RF-06.1; también cubre AR-09 punto 4) · riesgo bajo

- **Archivos:** `window/mod.rs` y nada más.
- **Cambio:**
  - `mod.rs:399`: `adw::HeaderBar::builder().show_title(false).build()` (la de la barra lateral también, `:544`).
  - En `shell()` (`:381-391`), cada página que no es Conversación va dentro de una caja con `text(title, &["title-1"])` y los márgenes del boceto (28/32), sacando el título de `PAGES`.
  - Conversación conserva el suyo (`conversation.rs:110`).
  - La primera burbuja tapada: se comprueba en la G3 si sigue pasando sin el título doble. Si sigue, se ajusta `turn_list` en una unidad nueva con la captura.
- **Pruebas:** no hay lógica nueva. Si se saca algo de `PAGES`, la prueba de `sidebar_pages` existente basta.
- **G2:** `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- **ENELPC:** en cada una de las 6 páginas, un solo título grande y ninguno en la cabecera. En Conversación, la primera burbuja se ve entera bajo «Nueva conversación / Detener». Captura de las 6.

### AR-10c · Barra lateral del boceto (RF-06.1) · riesgo bajo · *después de AR-10a y AR-10b*

- **Archivos:** `window/mod.rs` (`sidebar()`, `:447-563`), `view/sidebar.rs`, `window/summary.rs:155-177` y `window/style.css`.
- **Cambio:**
  - Loseta de 32 px con `halign(Start)`; el texto con `hexpand(true)` y `xalign(0)`; el contador al final. Es lo que hace `Ventana.dc.html:30-35`.
  - `pub fn sidebar_state_label(state) -> String`: en reposo, «En reposo» (P5); los demás estados, como `state_view`.
  - `pub fn notes_badge_text(n: i64) -> Option<String>`: `None` con 0, como Avisos.
  - El pie con `ellipsize(End)` y el *tooltip* que pone AR-10a.
  - `style.css`: márgenes y radios de la fila (44 px de alto mínimo y 14 px de radio).
- **Pruebas primero:** `sidebar_state_idle_is_not_dayana`, `sidebar_state_others_match_state_view` y `notes_badge_hidden_at_zero`.
- **G2:** `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- **ENELPC:** captura de la barra lateral frente al boceto: iconos en la misma columna, «En reposo» bajo «Dayana», contadores solo con más de 0 y el personaje con el color del estado. Si sigue blanco, se apunta con el estado y la captura: es una unidad nueva.

### AR-10d · Ajustes: «Aplicado», «Añadir proveedor» y el modelo vacío (RF-06.1; también AR-20) · riesgo bajo

- **Archivos:** `window/settings/mod.rs:115-163`, `window/settings/providers.rs:173` y `:197-205`, y `view/settings.rs`.
- **Cambio:**
  - «Aplicado» y los demás mensajes van en la misma fila que Aplicar/Guardar, con `caption` y alineados a la izquierda de los botones. Sin capa nueva de *toasts*.
  - «Añadir proveedor» apagado lleva el *tooltip* «Como mucho 3 proveedores (uno principal y dos de respaldo)» (`pub fn add_tooltip(rows) -> Option<&str>`).
  - **AR-20 (P6, recomendado: explicarlo):**
    - `pub fn missing_model(rows) -> Option<(usize, String)>` antes de `save_steps`;
    - el texto: «Escribe el modelo del proveedor N (por ejemplo, el id que da la página de modelos de NVIDIA)»;
    - la fila Modelo con la clase `error`, como se hace con los repositorios (`save.rs:61-63`);
    - sin tabla de modelos de serie.
- **Pruebas primero:** `add_tooltip_only_when_full`, `missing_model_points_to_row` y `missing_model_none_when_all_filled`.
- **G2:** `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer` (la configuración es un disparador; el riesgo es mínimo).
- **ENELPC:**
  - con 3 proveedores, el *tooltip* de «Añadir»;
  - Guardar → «Aplicado» junto a los botones;
  - D7 con el modelo vacío: mensaje claro y fila marcada.

### AR-15v · El control del umbral se entiende (RF-03.2) · riesgo bajo · *depende de P3*

- **Archivos:** `window/settings/voice.rs:91-95` y, solo si se invierte la escala, `view/voice.rs:185-225`.
- **Cambio (recomendado, renombrar):**
  - el título pasa a «Exigencia de «Dayana»»;
  - el subtítulo: «Más alto, hay que decirlo más claro y te oye menos; más bajo, te oye más fácil (y se equivoca más). De serie, 0,55»;
  - una nota fija si el valor pasa de 0,65: «Con más de 0,65 a muchas voces les cuesta activarla».
  - El valor de serie ya es 0,55 (`d3a3fe6`, aa).
  
  Con inversión (P3 b): `shown = 1 − umbral` en `set_voice` y en `threshold_to_save`, con pruebas de ida y vuelta y de redondeo.
- **Pruebas primero:** `threshold_high_note_above_065` y `threshold_no_note_at_default`. Con inversión, además, `inverted_roundtrip_keeps_stored_value` y `inverted_untouched_saves_nothing`.
- **G2:** `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`. Si se invierte, también `security-reviewer`, porque cambia lo que se escribe en `config.toml`.
- **ENELPC:** Ajustes → Voz dice «Exigencia…» y 0,55. Subir a 0,7 muestra la nota. Guardar escribe `wake_threshold = 0.7` y, con eso, cuesta activarla (lo esperado).

### AR-21 · Se ve que el detalle sigue (RF-05.2) · riesgo bajo

- **Archivos:** `window/card.rs:105-127` y `:180-186`, y `view.rs` (o donde vive `SCROLL_HINT`).
- **Cambio:**
  - `max_content_height(220)` pasa a una altura que corte una línea por la mitad: 210 con monoespaciado de unos 17 px (se ajusta en la G3).
  - En `show()`, `scroll_hint` visible desde el principio si `!seen_end()`, en un `idle` tras medir, como en `connect_scrolled`.
  - El texto de `SCROLL_HINT`: «Hay más abajo: baja hasta el final para poder aprobar».
- **Pruebas:** `seen_all` ya está probada. Se añade `scroll_hint_text_mentions_approve` (constante).
- **G2:** `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`. Toca la aprobación, pero no la lógica de `seen_all` ni la activación: si `pr-test-analyzer` ve riesgo, se suma `security-reviewer`.
- **ENELPC:** aprobación con un detalle largo (`fs write` de 40 líneas). La última línea visible sale cortada por la mitad y el aviso se ve sin desplazarse. Aprobar se activa solo al final.

### AR-16 · Isla sin avisos de Clutter ni de St (RF-06.2) · riesgo medio · sin cargo

- **Archivos:** `extension/.../island.js`. **NO TOCAR:** `model.js` ni `character.js`.
- **Cambio:**
  - en el constructor, `this._update(...)` (`:72`) va **después** de `addChrome` (`:75`);
  - `_reposition()` sale sin hacer nada si `!this._actor.get_stage()` o si `!this._actor.has_allocation()`;
  - el `notify::width` (`:157`) solo con el actor en el escenario.
  - Revisar que `_dropCharacter` y `_clearAlertRows` sigan antes de `removeChrome` (ya lo están).
- **Pruebas:** `gjs -m tests/*.test.js` sin regresiones. No hay prueba pura del escenario: lo cubre la G3.
- **G2:** `gnome-shell-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- **ENELPC:**
  - `for i in $(seq 10); do gnome-extensions disable dayana@andresdvst.github.io; gnome-extensions enable dayana@andresdvst.github.io; done`;
  - `journalctl --user -b -o cat /usr/bin/gnome-shell --since "-2min" | grep -c dayana-island` debe dar 0;
  - después, 5 cambios de estado (hablar con Dayana), y lo mismo con «Can't update stage views»: 0.

### AR-17 · Animaciones: menos CPU en reposo y más visibles al pensar y hablar (RF-06.2, CC-01) · riesgo bajo · sin cargo · *depende de P7 y P8*

- **Archivos:** `extension/.../model.js` (`animationPlan`, `blinkDelayMs`), `character.js` (`_opts`, `:264` y `:268`) y `tests/model.test.js`.
- **Cambio (recomendado):**
  - `animationPlan` recibe `opts.expanded` (`this._size > 18`): en la píldora plegada no hay parpadeo;
  - con la isla desplegada, el parpadeo cada 12-20 s;
  - el pulso de los arcos pasa de 1,12 a 1,3 y empieza con la opacidad en 120;
  - el salto de los puntos pasa de 0,125 a 0,25 del lado.
- **Pruebas primero:** `animationPlan: rest plegada sin parpadeo`, `rest desplegada con parpadeo`, `blinkDelayMs dentro de 12000-20000` y las demás posturas sin cambios.
- **G2:** `gnome-shell-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- **ENELPC:**
  - C7: isla plegada en reposo, `cat /proc/$(pgrep -x gnome-shell)/stat` al principio y a los 5 min; la diferencia de `utime + stime` frente a la de antes (+56) debe ser **≤ 30**;
  - pensar y hablar se notan a simple vista (Andrés lo confirma);
  - con las animaciones del sistema apagadas, todo quieto.

## Orden y paralelismo

| Ola | Unidades a la vez | Por qué no se pisan |
|---|---|---|
| 1 | **AR-07** (cargo), **AR-08** (cargo) y **AR-16** (gjs) | `settings/{save,alerts}.rs` + `view/settings.rs` · `character.rs` · `island.js` |
| 2 | **AR-09a** (cargo), **AR-15v** (cargo) y **AR-17** (gjs) | `history.rs` + `turns.rs` + `view/conversation.rs` · `settings/voice.rs` · `model.js` + `character.js` |
| 3 | **AR-09b** (cargo), **AR-21** (cargo) y **AR-10a** (cargo + gjs, espera a un hueco de cargo) | `turns.rs` · `card.rs` · `sidebar.rs` + `providers.rs` + `model.js` (AR-17 ya fusionada) |
| 4 | **AR-09c**, **AR-10b** y **AR-10d** | `turns.rs` + `view/conversation.rs` · `mod.rs` · `settings/mod.rs` + `providers.rs` + `view/settings.rs` (AR-07 y AR-10a ya fusionadas) |
| 5 | **AR-10c** | `mod.rs` + `sidebar.rs` + `summary.rs` + `style.css`, después de 10a y 10b |

- **En serie por fuerza:**
  - `turns.rs`: 09a → 09b → 09c;
  - `providers.rs`: 10a → 10d;
  - `view/settings.rs`: 07 → 10d;
  - `mod.rs`: 10b → 10c;
  - `view/sidebar.rs`: 10a → 10c;
  - `model.js`: 17 → 10a.
- **Cargo:** como mucho 2 por ola. Antes de cada uno, `free -g`, `CARGO_BUILD_JOBS=3` y `nice -n 10` para compilar.
- **G3 en el PC:** se puede hacer una sola sesión al acabar la ola 5. Si se quiere probar antes lo que más importa, una más corta tras la ola 1 (AR-07, 08 y 16).

## Preguntas para Andrés (antes de construir)

1. **AR-09, llamadas a herramientas en la Conversación:**
   - a) ocultarlas (lo hecho queda en Registro) **(recomendada)**;
   - b) una línea discreta «Usó Gmail».
2. **AR-09, Markdown:**
   - a) interpretar negrita y código **(recomendada)**;
   - b) quitar los signos `**` y `` ` ``.
3. **AR-15v, el control del umbral:**
   - a) llamarlo «Exigencia» (el valor no cambia) **(recomendada)**;
   - b) invertirlo y seguir llamándolo «Sensibilidad» (sensibilidad = 1 − umbral).
   - Y el aviso de las puntuaciones: ¿basta con una nota fija por encima de 0,65 **(recomendada)**, o se quiere que Ajustes muestre las puntuaciones recientes? Eso pide un cambio en el demonio (carril aa).
4. **AR-10a, el modelo en el pie:**
   - a) el id corto, `deepseek-v4.1-flash-maas` **(recomendada)**;
   - b) un nombre bonito de una tabla («DeepSeek V4.1 Flash»), que hay que mantener cada vez que se retira un modelo;
   - c) solo el proveedor.
5. **AR-10c, el estado bajo «Dayana» en reposo:**
   - a) «En reposo» **(recomendada)**;
   - b) «Escuchando», como el boceto;
   - c) nada.
6. **AR-20, proveedor sin modelo tras un ilegible:**
   - a) explicarlo y marcar la fila **(recomendada)**;
   - b) rellenar un modelo de serie por tipo.
7. **AR-17, en reposo:**
   - a) sin parpadeo con la isla plegada y cada 12-20 s desplegada **(recomendada)**;
   - b) sin parpadeo nunca;
   - c) solo más espaciado.
8. **AR-17, cuánto más visibles pensar y hablar:**
   - a) el doble (arcos al 1,3 y puntos con el doble de salto) **(recomendada)**;
   - b) también un brillo del color en la píldora;
   - c) él dirá tras verlo.
9. **AR-10, capturas que le pedimos** (con la ventana a 900×640, el tamaño de serie):
   - las 6 páginas;
   - Ajustes, en sus 4 pestañas;
   - una aprobación con el detalle largo;
   - la isla plegada y desplegada;
   - y que marque con un círculo **qué más ve descuadrado**.

## Riesgos y lo que se descarta

- **El CSS, los tamaños y las animaciones no se pueden probar sin escritorio.** La parte pura se prueba; el resto queda para la G3 con capturas. Se acepta que haga falta una segunda ronda visual (AR-08, 10b, 10c, 21 y 17).
- **AR-07 puede no reproducirse en la VPS (hipótesis c, un binario viejo).** Entonces la unidad deja las pruebas como guarda y la G3 decide. No se toca el demonio sin tener la causa.
- **AR-09a:** turnos viejos guardados en UTC (si los hubo antes de `local_now`) saldrían 5 h antes. Se comprueba en la G3 con una conversación de la fase 1. No se migra nada.
- **AR-09c:** *markup* sobre texto del modelo. El escape va primero y hay una prueba con `pango::parse_markup`, con revisión de seguridad.
- **`provider_cases.tsv` es compartido:** AR-10a tiene que cambiar los dos lados a la vez o se rompe una de las dos suites.
- **La causa de «personaje sin color» (AR-10) no se ve en el código.** Se espera a la captura de la ola 5, sin hacer suposiciones.
- **Lo que se descarta:**
  - una tabla de nombres de modelo (se retiran demasiado rápido);
  - una capa nueva de *toasts* en Ajustes;
  - enseñar en vivo las puntuaciones de «Dayana» (es del carril aa);
  - modelos de serie por tipo;
  - rehacer la ventana entera frente al boceto: solo se cambia lo que dice D2;
  - nuevas opciones de configuración.

## Criterios de éxito

- [ ] Un `config.toml` ilegible, tras Guardar, sale con `[apps] off` igual a lo que se ve (R-65).
- [ ] El avatar mide 32 px y el personaje 56 px, nítidos y alineados.
- [ ] Las horas en HH:MM son las correctas; sin burbujas con «gmail»; sin `**` a la vista; un solo título por página.
- [ ] Los nombres de los proveedores salen con su nombre visible en la ventana, en Ajustes y en la isla, y `config.toml` no cambia.
- [ ] El control del umbral no engaña.
- [ ] Se ve que el detalle de la tarjeta sigue.
- [ ] 0 avisos de `dayana-island` en 10 ciclos de `disable`/`enable` y en uso normal.
- [ ] La isla en reposo gasta ≤ 30 ticks en 5 min, y pensar y hablar se notan.
- [ ] G1 completa (`cargo fmt`, `clippy -D warnings`, `cargo test --workspace`, `cargo deny check` y `gjs -m` de la isla), con la G2 que indica cada unidad.

No reproduje AR-07: el camino del código parece correcto, así que su causa queda pendiente de la prueba del paso 0. Tampoco miré las capturas PNG ni medí la altura real de una línea monoespaciada para AR-21: el valor de 210 px es una estimación.

## MEDIO justificados (2026-11-27)

- **AR-10c, G2 (rust-reviewer) M1:** con P5 (Andrés: «Escuchando» en reposo, como el boceto), el texto bajo «Dayana» es el mismo en `idle` y en `listening`. El color del punto y el personaje sí los distinguen; un lector de pantalla no. Se acepta por la decisión P5 y se pregunta a Andrés en la G3 si `listening` pasa a «Te escucho». El texto de la unidad («En reposo») queda sustituido por P5.
- **AR-10c M2:** con 0 notas el contador se oculta y la fila no anuncia «0 notas», igual que Avisos (`alerts_badge_name` da `None` con 0). Se acepta por coherencia.
- **AR-10c M3:** el enlace GTK (`summary.rs` oculta el contador; `set_status` usa `sidebar_state_label`) no tiene prueba automática: en la VPS no hay escritorio. Lo cubre la captura de la G3 (`ENELPC.md`, AR-10c). Las funciones puras sí están probadas.
- **AR-10c B5:** `style.css` ya tenía la fila a 44 px y radio 14 (`style.css:28`); `.dayana-tile` de 32 px es la loseta del icono, no la fila.
