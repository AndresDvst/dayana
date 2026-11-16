# Exploración de PROV-200 (clave API en un error dentro de una respuesta 200)

> `code-explorer`, 2026-11-16, sobre la rama `m7d2a` (`.worktrees/M7d2a`).

## Exploración: PROV-200 (clave API en un error dentro de una respuesta 200)

Solo leí código y no ejecuté nada. Las líneas son del worktree `.worktrees/M7d2a`. No pude ver el diff de M7d2b ni el de MC-04 con git, porque aquí solo tengo lectura de archivos. Mi conclusión sobre los choques sale de comparar contenido.

### 1. Camino del cuerpo de error en un 200
- `openai_compat/http.rs:73`: `post(...)` devuelve el cuerpo 2xx como `String`. `http.rs::send` lo lee en `http.rs:176-179` y no lo toca.
- `openai_compat/http.rs:74` llama a `parse_response(self.kind, &self.model, &text)`.
- `openai_compat/response.rs:18-22` parsea el JSON y, si `v["error"]` no es null, llama a `body_error(kind, &v["error"], body)`. El tercer argumento es el cuerpo crudo.
- `response.rs:91`: `classify_error(kind, status, None, body)`. Solo ocurre con un estado 400..=599 derivado de `error.code`.
- `classify_error` (`errors.rs:52-98`) hace `from_str` del cuerpo. Desescapa `\/` y `\u…`, igual que serde en `send`.
  - Extrae `message` en `errors.rs:72-80`.
  - Ese `message` entra en `summary(message, status)` (`errors.rs:90` y `95`), recortado a 200 caracteres.
  - Ese texto va dentro de `ProviderError::Transient` o `Invalid`. Lo veo en `errors.rs:95`, y también en `errors.rs:90`.
- La otra rama, `response.rs:92-95`, usa `clean(err["message"])`, que es `summary(Some(text), 200)` (`convert.rs:17`). Es el mismo vector, y el código lo pasa también sin tapar. Es un hallazgo extra: el arreglo debe cubrirla.
- Adónde va el texto: lo ve el enrutador (`router.rs`), que lo registra con `tracing` y lo muestra como mensaje de error. No he trazado el envío al modelo ni a la ventana. Por eso la clave es un riesgo para el registro y para el mensaje.
- Hay un caso más que revisar. Un 200 con `error: null` pero con `finish_reason` raro llega a `invalid(format!(... clean(other)))` en `response.rs:43-47`. Es el mismo vector con otro campo, y se resuelve igual si se tapa el cuerpo entero antes de parsear.

### 2. Función de tapado
- No existe una función con nombre. El tapado está en línea dentro de `send`, `http.rs:153-168`:
  - `lossy = String::from_utf8_lossy(&bytes)`.
  - `text = serde_json::from_str::<Value>(&lossy).map(|v| v.to_string())`, o `lossy` si no es JSON.
  - `text.replace(key.expose(), "***")`, solo si la clave no está vacía.
- Recibe el cuerpo crudo en bytes y la clave `&ApiKey` (`send(request, kind, key)`, `http.rs:123-127`).
- `response.rs` no tiene la clave. `parse_response(kind, model, body)` no la recibe, pero `openai_compat/http.rs:74` sí la tiene como `self.key`. Hay que pasarla, o tapar antes de llamar.

### 3. Arreglo mínimo propuesto
- Extraer las líneas `http.rs:158-168` a un `pub(crate) fn redact_key(body: &str, key: &ApiKey) -> String`. `send` la usa en la rama de error, para no duplicar.
- Aplicarla al cuerpo 2xx en `openai_compat/http.rs:74`, que es el único punto de entrada de cuerpos 200. Dos opciones, ambas pequeñas:
  - **A (la mínima):** tapar el cuerpo solo si lleva `"error"`. Ahí `let text = redact_key(&text, &self.key);` antes de `parse_response`. Contra: reserializa todo el cuerpo y puede tocar el `message` guardado en `Native.raw` (`response.rs:63-67`). Eso rompería la regla de enviar el nativo sin cambios al mismo proveedor. **No tapar el cuerpo entero.**
  - **B (recomendada):** tapar solo en la ruta de error. `parse_response` queda con su firma, y `body_error` recibe la clave o el cuerpo ya tapado. Opción concreta: añadir un parámetro `key: &ApiKey` a `parse_response` y `body_error`, y en `body_error` llamar `redact_key(body, key)` para `classify_error` y `redact_key` sobre `m` en la rama `clean(m)`. Cambia la firma pública `parse_response(kind, model, body)` en `mod.rs:13`, así que hay que actualizar sus llamadas. Los dos usos que vi son `openai_compat/http.rs:74` y la prueba de `:522`.
- El cambio de firma es pequeño, pero toca una `pub fn`. Si se prefiere no cambiarla, la alternativa es tapar solo cuando `v["error"]` existe, dentro de `complete`, con un pre-chequeo barato antes de `parse_response`.
- Otros adaptadores:
  - **Vertex, AI Studio, NVIDIA, Groq, OpenRouter y OpenAI** pasan todos por `OpenAiCompat`, así que se arreglan a la vez con el cambio anterior.
  - **Anthropic** (`anthropic.rs:166-189`) no tiene camino 200-con-error. `parse_response` no llama a `classify_error`, y los `invalid(...)` llevan textos fijos o `clean(other)`. Los errores de Anthropic llegan con estado no-2xx y ya pasan por `send`. No necesita cambio. Salvo `clean(other)` en `stop_reason` desconocido (`anthropic.rs:182-187`), que sería un hallazgo aparte y de impacto improbable.

### 4. Pruebas RED
- Pruebas actuales del tapado en `providers/http.rs`, módulo `tests` (línea 248 en adelante):
  - `post_hides_a_key_written_with_an_escaped_slash` (315)
  - `post_hides_a_key_written_with_unicode_escapes` (327)
  - `post_hides_an_escaped_key_in_json_with_invalid_utf8` (341)
  - `post_never_shows_a_body_that_is_not_json` (355)
  - `post_never_shows_a_json_cut_at_max_error_body` (368)
  - `post_shows_the_message_of_a_json_without_the_key` (380)
  - `post_hides_the_key_at_the_200_char_cut` (388)
- Auxiliar `post_error_text(key, body)` (298): monta un servidor 400 con `serve(reply(400, vec![], body))`. Para el 200 hay que copiar esa función con `reply(200, …)`, o parametrizar el estado.
- Mejor sitio para las RED nuevas: `openai_compat/http.rs`, junto a `complete_2xx_*` (496-530), con el auxiliar `fail(kind, reply(200, vec![], body))` (131). Ahí `provider_with` usa `KEY = "sk-test-clave-123"` (103) y pasa por `complete` entero. Sin red real.
- Casos propuestos, con `"code":400` para que llegue a `classify_error`:
  1. `{"error":{"code":400,"message":"la clave sk-test-clave-123 no vale"}}`.
  2. El mismo con la clave escapada: `sk-test\/clave-123` (clave de prueba con `/`) y `sk-te\u0073t-clave-123`.
  3. Sin `code` (rama `response.rs:92-95`, `clean(m)`): `{"error":{"message":"… sk-test-clave-123 …"}}`.
  4. JSON con un byte no UTF-8 en una respuesta 200: ahí `send` ya devuelve `invalid("la respuesta no es UTF-8")`, así que no hace falta caso.
  5. Control: un 200 con error sin la clave conserva su mensaje.
  6. Control: una respuesta 200 correcta (`RESP1`) sigue intacta, incluido `Native.raw`.
- Aserciones: `!format!("{err} {err:?}").contains("clave-123")`, y que contenga `***` cuando se tapa.
- Hay un riesgo en la RED 2: `Secrets::load` solo admite `[A-Za-z0-9._~+/=-]`. Una clave con `/` es válida y es la que se usa en las pruebas del 400.

### 5. Archivos y choques
- Archivos a tocar:
  - `crates/dayana/src/providers/http.rs` (extraer `redact_key`)
  - `crates/dayana/src/providers/openai_compat/response.rs`
  - `crates/dayana/src/providers/openai_compat/http.rs` (llamada y pruebas)
  - `openai_compat/mod.rs`, solo si cambia la reexportación.
- Prerrequisito: M7d2a debe estar en `main` antes de empezar, porque el desescapado con serde solo existe allí.
- M7d2b: su exploración dice que toca `tools/fs/{write,mod,prepare}.rs`, `tools/actions.rs` y `policy/approval.rs`. No hay choque con `providers/`. Solo hay un choque textual en `docs/planes/exploraciones/M7d-2.md`, donde está anotado el pendiente de PROV-200.
- MC-04: el worktree tiene los mismos archivos de `providers/`, y no vi `let lossy` ni `fn body_error` en ninguno (mi Grep sobre `.worktrees` no devolvió nada, por el patrón de glob). No pude comprobar si MC-04 modifica estos archivos. Lo veo improbable, porque sus exploraciones son de otras zonas (MC-02, MC-03, MB-10a…). Queda por confirmar con `git diff main...MC-04 --stat -- crates/dayana/src/providers`.

### 6. Dudas para el orquestador
1. ¿Opción B (nueva firma de `parse_response` con la clave) u opción de pre-chequeo en `complete` sin tocar la firma? Recomiendo B, que es más limpia y tapa también la rama `clean(m)`.
2. ¿Se incluye `clean(other)` de `finish_reason` (`response.rs:43-47`) y de `stop_reason` en Anthropic (`anthropic.rs:182-187`)? Es un campo que difícilmente trae la clave. Lo dejaría fuera y lo anotaría como `shortcut:`.
3. ¿Se acepta que `redact_key` reserialice con serde (`to_string`) en la ruta de error? Es lo que ya hace `send`. No toca `Native.raw`.
4. Esperar a que M7d2a esté en `main` o hacer PROV-200 sobre su rama. Recomiendo esperar.

Qué no comprobé: la ruta exacta del mensaje en `router.rs`, hacia el registro y la ventana, ni el diff de MC-04 y M7d2b. El riesgo principal es la opción A, que corrompería `Native.raw` si se tapara el cuerpo entero.

## Decisiones del orquestador (c4, 2026-11-16)

1. **Opción B:** `parse_response` y `body_error` reciben la clave; `redact_key` sale de `providers/http.rs::send` como `pub(crate)` y se usa en los dos sitios (sin duplicar). Se tapan las dos ramas de `body_error` (`classify_error` y `clean(m)`). **Nunca** se tapa el cuerpo entero: `Native.raw` debe llegar intacto al mismo proveedor (CLAUDE.md §9).
2. `clean(other)` de `finish_reason` (`response.rs:43-47`) y de `stop_reason` en Anthropic quedan fuera, con `// shortcut:` (campo que no trae la clave; revisar si un proveedor la refleja ahí).
3. Se acepta reserializar con serde en la ruta de error, como ya hace `send`.
4. **Se espera a que M7d-2a esté en `main`.** Comprobado: MC-04 y M7d-2b no tocan `crates/dayana/src/providers` (`git diff --stat` vacío).
