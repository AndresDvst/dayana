# Plan de implementación: arreglos del carril ef tras la G3 en el PC (AR-04, AR-11, AR-12 y AR-13)

## Resumen

Son 5 unidades pequeñas, todas en el demonio (`crates/dayana`). Ninguna toca la ventana, la isla ni `dayana-common`. AR-04 se parte en dos. La primera, AR-04a, mejora los mensajes de error de los argumentos y no gasta tokens. La segunda, AR-04b, añade descripciones mínimas a las propiedades ambiguas y se mide contra el presupuesto. AR-11 añade una línea al *system prompt* con las apps apagadas. AR-12 añade una comprobación sin red: si el texto da algo por hecho y en el turno no se ejecutó ninguna herramienta, se avisa. AR-13 crea un error propio para la API apagada en Google Cloud, con su enlace.

El plan cuenta con `main` después de fusionar `ar-05`, que toca `specs.rs:133` y `gate.rs::denied_text`. Ninguna unidad toca esas líneas, pero AR-04b va en `specs.rs`, así que espera a esa fusión.

## Requisitos

- RF-01, por el respaldo. Un cambio de esquema tiene que valer para los 3 proveedores activos: Vertex (DeepSeek), NVIDIA (nemotron) y AI Studio (Gemini).
- RF-05, por las aprobaciones. `gmail.send` es crítico, y nada de esto puede saltarse una aprobación ni cambiar lo que se muestra al aprobar.
- RF-07.16 y RF-07.17 (Gmail y Drive), CC-11 (apps apagadas, ADR-43, R-65) y MA-01 (veracidad).
- CC-03: las pruebas van primero y sin red, con los proveedores simulados. El presupuesto R-9 de `tools/tests.rs:218` y `:239` sigue por debajo de 2000.

## Causas encontradas al leer el código

| AR | Causa | Dónde |
|---|---|---|
| 04 (1) | Cada herramienta tiene un solo esquema plano para todas sus acciones, y `required` solo pide `action`. Para el modelo, `query`, `content`, `body` y `title` valen lo mismo en cualquier acción. `fs` describe `query` y `content` solo en la descripción de la herramienta | `tools/specs.rs:143-157` (fs), `:210-225` (notes), `:239-255` (gmail) |
| 04 (2) | El error de una clave que falta dice solo «falta `body` para notes.add». No dice qué llegó en su lugar, así que el modelo repite lo mismo (hasta 9 rechazos) | `tools/parse.rs:124-129` (`Args::get`) |
| 04 (3) | `reject_unread` sí lista lo que vale, pero nunca llega a ejecutarse: el `get` de la clave que falta corta antes | `parse.rs:54-55` y `:85-121` |
| 04 (4) | `to`/`cc` son `array` y una cadena suelta da «`to` debe ser una lista», sin ejemplo | `specs.rs:246-247` y `tools/mail.rs` (análisis de `to`) |
| 11 (1) | `specs_for` quita las acciones de las apps apagadas, pero el modelo no sabe que están **apagadas**: cree que no existen y busca otro camino (`open_app` Spotify, `fs search` en `/`, `run_command mail`) | `tools/specs.rs:101-123` y `agent/turn/conversation.rs:459-466` |
| 11 (2) | El *prompt* de la sesión no menciona las apps apagadas | `conversation.rs:428-468` (`session`) y `prompts/system_text.md` / `system_voice.md` |
| 11 (3) | `offered_off` junta en un mismo `AppsOff` las apps apagadas y las de Gmail/Drive sin permiso. Si el *prompt* usara ese valor, diría «apagado» de una app que solo no tiene permiso, lo que también es falso (MA-01) | `conversation.rs:393-423` |
| 11 (4) | `mail` (el programa) no es de ninguna app en `PROGRAM_APPS`, así que la política lo trata como un comando normal y pide aprobación. Es correcto: no es la API de Gmail | `policy/blacklist/tables.rs:315-340` |
| 12 | El *prompt* ya dice «Da una acción por hecha solo si lo dice el resultado de la herramienta», pero DeepSeek no lo cumple. Si la primera respuesta del modelo no trae llamadas, se cierra el turno sin mirar nada más | `prompts/system_text.md:1` y `agent/turn/steps.rs:79-81` |
| 13 | El 403 con `accessNotConfigured` (o `SERVICE_DISABLED`) se queda como `Status { code: 403, reason }`, y el texto que le llega al modelo es «Google respondió con el estado HTTP 403 (accessNotConfigured)». El modelo lo interpretó como «la cuenta no está configurada» | `google.rs:449-465` (`get_authed`) y `:127-129` (`Status`) |

## Comparación de opciones para AR-04, en tokens

La estimación es la del presupuesto (chars/4 × 1,3). El valor de hoy no lo imprime ninguna prueba, porque solo sale si falla. El paso 0 de AR-04b lo mide.

| Opción | Tokens más | Notas |
|---|---|---|
| **A.** Mensaje de error con lo que llegó y dónde va cada cosa | **0** | Arregla el reintento, no el primer intento |
| **D.** `description` corta en 5-6 propiedades ambiguas («solo search», «texto de write», «obligatorio en add») | **~60-80** | Ayuda al primer intento y vale para los 3 proveedores |
| C. Herramientas aparte (`notes_add`, `gmail_send`, `fs_write`) | ~300 | Toca `spec_app`, `parse` y la prueba que ata `spec_app` a `app_of`, y probablemente rompe los 2000 |
| B. `oneOf` por acción | ~600-1000 | Rompe el presupuesto, y el soporte de `oneOf`/`anyOf` en las funciones de Gemini por OpenAI es parcial (riesgo para el respaldo de RF-01) |

**Recomendada: A + D.** A va siempre, en AR-04a. D va en AR-04b solo si cabe en el presupuesto.

## Decisiones de Andrés (2026-11-26, cuestionario)

| Pregunta | Decisión |
|---|---|
| P1 · AR-04, campos | a) Mensajes de error mejores + descripciones mínimas medidas (AR-04a y AR-04b) |
| P2 · AR-04, `to` como texto | a) Aceptar **una** dirección válida como lista de uno; nunca partir por comas |
| P3 · AR-11, apps apagadas | a) Seguir escondiendo sus herramientas y decirlo en el *prompt* |
| P4 · AR-12, afirmación sin herramienta | a) Aviso fijo al final del texto, sin petición extra |
| P5 · AR-13, enlace | a) Con el número de proyecto sacado del `client_id` (lo decide el orquestador por defecto: el `client_id` no es secreto) |

## Unidades

### AR-04a · Los errores de argumentos dicen qué llegó y dónde va (AR-04, RF-07.16, CC-03) · riesgo medio

- **Archivos:** `crates/dayana/src/tools/parse.rs`, `tools/mail.rs` (solo el error de `to`/`cc` y, si Andrés lo decide en P2, aceptar una sola dirección) y las pruebas en `tools/tests.rs` o `tools/mail_tests.rs`.
- **NO TOCAR:** `specs.rs` (AR-04b y `ar-05`), `agent/turn/*` y la validación de direcciones de `mail.rs`.
- **Cambio:**
  - `Args::get` (`parse.rs:124-129`), cuando falta una clave, añade al error las claves que **sí llegaron con valor** (mismo saneado y tope que `reject_unread`: `SHOWN_KEY_MAX` y sin control ni bidi). Ejemplo: «falta `content` para fs.write; llegaron: path, query. El texto va en `content`, no en otra clave».
  - Para las 3 parejas confusas de la evidencia, una pista fija de una línea, no una tabla genérica:
    - `fs.write`: `content`;
    - `notes.add`: `title` y `body`;
    - `gmail.send`/`draft`: `subject` y `body`.
  - El error de `to`/`cc` que no es lista lleva un ejemplo: «`to` debe ser una lista, p. ej. ["ana@ejemplo.com"]».
  - Con P2 = a, una cadena que sea **una sola dirección válida** se acepta como lista de uno. Nunca se parte por comas. Lo que se aprueba sale de la `GmailAction` ya analizada, así que la ventana de RF-05 enseña el destinatario real.
- **Pruebas primero:**
  - `missing_key_error_names_the_keys_that_arrived`: `fs.write` con `{path, query:"hola"}` da un error que contiene `content` y `query`, y no ejecuta nada.
  - `notes_add_with_text_in_query_says_title_and_body`.
  - `gmail_send_without_subject_says_subject_and_body`.
  - `gmail_to_as_string_error_shows_a_list_example` o, con P2 = a, `gmail_to_single_address_string_is_a_one_item_list` y `gmail_to_comma_string_is_still_an_error`.
  - `shown_keys_in_missing_error_are_sanitized_and_capped`: una clave con bidi y 60 caracteres.
- **Hecho cuando:** las pruebas pasan, G1 pasa y ningún mensaje de error repite **valores** del modelo, solo nombres de claves.
- **G2:** `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer` (herramientas, y Gmail en RF-05 si se acepta la cadena).
- **ENELPC:** con Vertex/DeepSeek de principal, «apúntame una nota: comprar pan», «manda un correo a <tu dirección> con asunto prueba que diga hola» y «escribe ~/prueba-ar04.txt con el texto hola». En `actions`, como mucho **1 rechazo** de argumentos por petición (antes, hasta 9). El correo pide aprobación y la ventana enseña el destinatario correcto.

### AR-04b · Descripciones mínimas en las propiedades ambiguas (AR-04, R-9) · riesgo bajo

- **Depende de:** la fusión de `ar-05` (mismo archivo) y de AR-04a (mismo `tools/tests.rs`).
- **Archivos:** `tools/specs.rs` y `tools/tests.rs` (solo el comentario de la medida). **NO TOCAR:** la descripción de `run_command` (`:133`, es de `ar-05`), los `enum` y `required`.
- **Paso 0:** medir el total de hoy de `el_presupuesto_de_tokens_cabe_en_2000` y del de voz, con un `eprintln!` temporal o leyendo el mensaje con un tope forzado. Anotar el número en el plan.
- **Cambio:** `description` de 2-4 palabras solo en:
  - `fs.query` («solo search»);
  - `fs.content` («texto de write»);
  - `notes.title` y `notes.body` («obligatorio en add»);
  - `gmail.subject` («obligatorio en send y draft»);
  - `gmail.to` («lista de correos»).

  Si con el margen pasa de 2000, se quedan solo `fs.content`, `notes.body` y `gmail.subject`, y se avisa.
- **Pruebas primero:**
  - Las dos de presupuesto siguen pasando.
  - `ambiguous_props_have_a_description`: las propiedades de la lista llevan `description`.
  - `app_de_spec_coincide_con_app_of` sigue pasando sin cambios.
- **Hecho cuando:** G1 pasa y la medida nueva queda anotada en el comentario de `tools/tests.rs:221`.
- **G2:** `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer` (descripciones de herramientas).
- **ENELPC:** las mismas 3 peticiones de AR-04a, también con NVIDIA de principal: **0 rechazos** en las 3 con DeepSeek, y nemotron sigue acertando a la primera.

### AR-11 · El modelo sabe qué apps están apagadas (AR-11, CC-11, ADR-43, MA-01) · riesgo medio

- **Archivos:** `agent/turn/conversation.rs` (`session`, sus 4 llamadas en `:202`, `:276`, `:308` y `:519`, y `offered_off`) y las pruebas en `agent/turn/tests.rs`. **NO TOCAR:** `tools/specs.rs` (sigue escondiendo), `policy/*` (la barrera `APP_OFF` sigue igual), `prompts/*.md` y `agent/turn/mod.rs` (lo toca AR-12).
- **Cambio:**
  - `session()` recibe también las apps **apagadas en la configuración** (`tools.apps_off`), aparte de las que no se ofrecen. Si no está vacía, añade al *prompt*, antes del bloque de notas, una línea fija (constante en `conversation.rs`): «Apagadas en Ajustes → Apps: music, calendar, gmail. Si te piden algo de ellas, responde «Eso está apagado en Ajustes → Apps» y no lo intentes con otra herramienta.» La lista sale de `App::name()`, en el orden de `App::ALL`.
  - Las apps de Gmail/Drive que solo no tienen permiso **no** entran en la línea (causa 11.3).
  - El *prompt* se congela por sesión, como manda el §9: no se edita la sesión abierta. Un cambio en Ajustes llega con la sesión nueva, como hoy con `specs_for`.
- **Pruebas primero** (con un proveedor simulado que guarda el *prompt* recibido):
  - `session_prompt_lists_apps_off_in_settings`: con Music y Calendar apagadas, el *prompt* contiene la línea con `music` y `calendar`.
  - `session_prompt_without_apps_off_has_no_line`.
  - `gmail_without_permission_is_not_listed_as_off`: Gmail encendida y sin permiso no aparece en la línea y su herramienta sigue sin ofrecerse.
  - `voice_session_also_lists_apps_off`.
  - `budget_with_all_apps_off_still_fits_2000`: `SYSTEM_VOICE`, la línea con `AppsOff::ALL` y `specs_for(AppsOff::ALL)` caben, con el factor 1,3 y las notas.
  - Se mantiene la prueba existente de que `run_command gh …` con GitHub apagado da `Deny(APP_OFF)`. Es la seguridad de CC-03 y se comprueba que no cambia.
- **Hecho cuando:** las pruebas pasan, G1 pasa y la compactación (`:519`) también lleva la línea.
- **G2:** `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer` (apps apagadas, al lado de RF-05).
- **ENELPC:** apagar Música, Calendar y Gmail y abrir una conversación nueva.
  - «pon música en Spotify», «¿qué reuniones tengo hoy?» y «manda un correo a X» → las 3 contestan «Eso está apagado en Ajustes → Apps».
  - En `actions` no hay **ninguna** llamada a `desktop open_app`, `fs search` ni `run_command` en esos turnos.
  - Encender Calendar, abrir una conversación nueva, preguntar otra vez → lista los eventos.

### AR-12 · Nada se da por hecho sin una herramienta del turno (AR-12, MA-01) · riesgo medio

- **Depende de:** AR-11 (mismo `agent/turn/tests.rs`).
- **Archivos:**
  - `agent/turn/claims.rs`, nuevo: una función pura con sus pruebas en línea;
  - `agent/turn/steps.rs` (`answer`, `:79-81`);
  - `agent/turn/mod.rs` (`mod claims;` y la constante del aviso);
  - una prueba de integración en `agent/turn/tests.rs`.

  **NO TOCAR:** `gate.rs` (`ar-05`), `finish.rs` (salvo que haga falta para el texto devuelto) y los *prompts*.
- **Cambio:**
  - `fn claims_done(text: &str) -> bool`: busca palabras completas, sin distinguir mayúsculas, de una lista corta de verbos de acción en primera persona del pasado (moví, borré, eliminé, envié, mandé, guardé, creé, escribí, apagué, cerré, abrí, subí, compartí, renombré, copié, puse, activé, desactivé) y «ya está hecho».
  - Marcar con `// shortcut: lista fija de verbos en español; ampliarla si la G3 o el registro muestran afirmaciones que se cuelan`.
  - En `answer`, si `calls.is_empty()`, **`steps == 0`** (ninguna herramienta en este turno) y `claims_done(texto)`, se termina el turno como hoy, pero con el aviso fijo añadido al final del texto devuelto, igual que `INCOMPLETE`: «\n\n(Aviso: en este turno no usé ninguna herramienta, así que eso no está comprobado. Dime si lo hago ahora.)».
  - El historial guarda el turno nativo sin tocar y el aviso va como texto aparte, sin editar nada (§9: solo se añade). En voz, Piper también lo lee.
  - La línea del *prompt* ya existe y no se toca.
- **Pruebas primero:**
  - `claims_done_detects_past_actions` («Ya los moví a la papelera») y `claims_done_ignores_questions_and_plans` («¿Quieres que los mueva?», «Voy a moverlos»).
  - `claims_done_needs_whole_words` («abrigo» no cuenta como «abrí»).
  - Integración con el proveedor simulado:
    - `reply_claiming_an_action_without_tools_gets_the_notice`: el texto simulado sin llamadas trae el aviso y el historial no cambia el nativo;
    - `reply_after_a_tool_call_gets_no_notice`: con una llamada en el mismo turno, no hay aviso;
    - `plain_answer_without_claims_gets_no_notice`.
- **Hecho cuando:** las pruebas pasan, G1 pasa y no se añade ninguna petición de más al proveedor.
- **G2:** `rust-reviewer`, `silent-failure-hunter` y `pr-test-analyzer`.
- **ENELPC:** repetir E6 con DeepSeek: mover a la papelera 2 archivos, crearlos otra vez con el mismo nombre y repetir la orden.
  - Si contesta sin llamar a nada, sale el aviso.
  - Si llama a `fs trash`, se ve la aprobación y los archivos acaban en la papelera.

### AR-13 · La API apagada en Google Cloud se explica con su enlace (AR-13, RF-07.16, RF-07.17) · riesgo medio

- **Archivos:** `crates/dayana/src/google.rs`, `google_tests.rs` y `calendar_tests.rs`. Este último hay que tocarlo porque `:746-755` y `:1311` esperan el texto con `accessNotConfigured`.
- **NO TOCAR:** los `match` de `Status { code: 403, reason }` de `drive.rs:659-667` y `:747-755`. Usan otros motivos y siguen igual.
- **Cambio:**
  - Variante nueva `GoogleError::ApiOff { service: &'static str, project: Option<String> }`. `get_authed` (`:453-465`) la devuelve con un 403 cuyo `reason` sea `accessNotConfigured` o `SERVICE_DISABLED`.
  - `service` sale de la URL:
    - `gmail.googleapis.com` → `gmail.googleapis.com`;
    - una ruta que empieza por `/drive` o `/upload/drive` → `drive.googleapis.com`;
    - `/calendar` → `calendar-json.googleapis.com`.
  - `project` es el número inicial del `client_id`, si son solo cifras antes del primer `-`. Si no, `None`.
  - El texto es fijo: «La API de <Gmail|Drive|Calendar> no está activada en tu proyecto de Google Cloud: actívala en https://console.cloud.google.com/apis/library/<service>?project=<n> y vuelve a probar». Sin `project`, el enlace va sin el parámetro.
  - `is_transient` da `false` para `ApiOff`.
- **Pruebas primero:**
  - `a_403_access_not_configured_is_api_off_with_the_link`: viejo estilo y nuevo (`SERVICE_DISABLED` en `details`), para Gmail y Drive.
  - `api_off_text_never_echoes_google_body_or_secrets`: el cuerpo lleva `ECHOMARKER` y el texto no lo contiene, ni el *token* ni el `client_secret`.
  - `api_off_without_numeric_client_id_has_a_link_without_project`.
  - `api_off_is_not_transient`.
  - Se actualizan `api_errors_carry_only_the_filtered_google_reason` y la de `:1311` al texto nuevo.
- **Docs (no es código; lo hace `doc-updater` o el orquestador):** en `docs/guias/google-produccion-MC-P.md`, un paso «Activar Gmail API, Google Drive API y Google Calendar API en APIs y servicios → Biblioteca». Para F6, una nota en el plan del instalador: tiene que decir lo mismo y, si puede, comprobarlo.
- **Hecho cuando:** las pruebas pasan y G1 pasa.
- **G2:** `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer`, `security-reviewer` (Google y el texto que va al proveedor) y `type-design-analyzer` (variante pública nueva).
- **ENELPC:** desactivar un momento la Gmail API en la consola del proyecto, pedir «lista mis correos», y Dayana dice que la active, con el enlace de la Gmail API. Volver a activarla y repetir: lista los correos.

## Orden y paralelismo

| Ola | Unidades (cada una en su *worktree*) | Por qué |
|---|---|---|
| 1 | AR-04a, AR-11 y AR-13 | No comparten archivos (`parse.rs`/`mail.rs`, `conversation.rs`/`turn/tests.rs`, `google.rs`) y no tocan `specs.rs` ni `gate.rs` (`ar-05`) |
| 2 | AR-04b, después de `ar-05` y AR-04a; AR-12, después de AR-11 | `specs.rs` y `tools/tests.rs` en serie, y `turn/tests.rs` en serie |

Con 2 `cargo` por sesión como mucho, en la ola 1 compilan 2 unidades a la vez y la tercera espera. Los revisores van siempre en paralelo.

## Preguntas para Andrés

1. **AR-04, cómo arreglar los campos.**
   - a) Mensajes de error mejores + descripciones mínimas medidas (**recomendada**, ~60-80 tokens).
   - b) Solo los mensajes de error (0 tokens).
   - c) Herramientas aparte para `notes add`, `gmail send` y `fs write` (~300 tokens, probablemente rompe los 2000).
2. **AR-04, `to` como texto suelto.**
   - a) Aceptar **una** dirección como lista de uno, sin partir nunca por comas (**recomendada**: la aprobación enseña el destinatario real).
   - b) Solo un error con ejemplo.
3. **AR-11, las apps apagadas.**
   - a) Seguir escondiendo sus herramientas y decirlo en el *prompt* (**recomendada**, sin tokens si no hay ninguna apagada).
   - b) Ofrecerlas y que la política las niegue con «Eso está apagado» (más tokens y una llamada perdida).
4. **AR-12, una respuesta que da algo por hecho sin herramientas.**
   - a) Añadir el aviso fijo al final (**recomendada**: sin petición extra y siempre veraz).
   - b) Volver a preguntar al modelo una vez, diciéndole que no llamó a nada (una petición más y puede mentir otra vez).
   - c) Solo el *prompt*, que ya existe y DeepSeek no cumple.
5. **AR-13, el enlace.**
   - a) Con el número de proyecto, sacado del `client_id` (**recomendada**: el `client_id` no es secreto, y el texto llega al proveedor de IA).
   - b) Sin proyecto: la consola abre el último proyecto usado.

## Riesgos y lo descartado

- **Riesgo:** la estimación chars/4 × 1,3 no está contrastada con `usage.prompt_tokens`, y AR-04b puede quedarse sin sitio. Por eso existe el paso 0 y el recorte a 3 descripciones.
- **Riesgo:** `claims_done` tendrá falsos negativos (verbos fuera de la lista) y algún positivo inofensivo. Va con `shortcut:` y se ajusta con el registro.
- **Riesgo:** el orden de proveedores está en dos sitios que no coinciden. `arreglos-G3` pone NVIDIA primero desde el 2026-11-17 por AR-04, y CLAUDE.md §1 pone Vertex primero. La G3 de AR-04 tiene que hacerse con DeepSeek de principal.
- **Riesgo:** con AR-11, una app que se apaga a mitad de una sesión no aparece en la línea hasta la sesión siguiente. La barrera `APP_OFF` la sigue negando.
- **Descartado:** el `oneOf` por acción, por los tokens y por el soporte parcial en Gemini.
- **Descartado:** volver a escribir las descripciones de las herramientas cuando hay apps apagadas (el `shortcut` de `specs.rs:102`). El *prompt* de AR-11 ya lo cubre.
- **Descartado:** que `notes.add` acepte `body` vacío. Nadie lo ha pedido.
- **Descartado:** partir `to` por comas, porque abre la puerta a destinatarios ocultos.
- **Descartado:** que AR-12 compruebe lo dicho contra los turnos anteriores.
- **Descartado:** que el instalador compruebe las API, porque es de F6. Solo queda la nota.

No he medido los tokens de hoy, y los números de las opciones son estimaciones. Tampoco he leído cómo `mail.rs` analiza `to`, ni todas las vías por las que Gmail y Drive convierten un `GoogleError` en texto: el implementador tiene que comprobar que `ApiOff` llega como texto a la herramienta. La única pieza de seguridad que cambia es aceptar una cadena en `to` (P2 = a), y la aprobación la sigue cubriendo.
