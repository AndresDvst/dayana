# PROV-200 · Un error dentro de una respuesta 200 ya no lleva la clave API

**Fecha:** 2026-11-16 · **Fase:** unidad de arreglo de la G2 de M7d-2a (pendiente BAJO, cedido por `aa`) · **Sesión:** c4 · **Riesgo:** medio (RF-01, CC-03) · **Exploración:** `docs/planes/exploraciones/PROV-200.md` (opción B) · **Rama:** `prov-200` (worktree `.worktrees/PROV-200`). Commits: `73b12d0` (RED), `32e6c30` (GREEN), `9687890` (arreglos de la G2), fusiones de `main` `c40460b` y `122cf13`.

**Estado:** ✅ en `main` y en GitHub (`980a6d6`). G1 ×3 en `main`: 4 235 ×3, 0 fallos · banco 227 · isla ✅ · deny ✅ · `Cargo.lock` sin cambios.

## Qué se construyó y por qué

Un proveedor compatible con OpenAI puede contestar con HTTP 200 y un objeto `error` que repite la clave API. Ese texto llegaba sin tapar hasta el `ProviderError` y de ahí al registro y a los mensajes. Ahora la clave se tapa también en esa ruta.

- **RF-01 y CC-03:** la clave no sale por el registro ni por los mensajes, ni en claro ni escapada (`\/`, `\u…`).
- **§9 (invariante):** el turno correcto se guarda intacto. `Native.raw` no se reserializa, así que el nativo sigue llegando sin cambios al mismo proveedor.
- Afecta a todos los proveedores que pasan por `OpenAiCompat` (Vertex, AI Studio, NVIDIA, Groq, OpenRouter y OpenAI). Anthropic no tiene camino 200 con error y no cambia.

## Archivos

- `crates/dayana/src/providers/http.rs`: el tapado de `send` pasa a `pub(crate) fn redact_key`. Serde reescribe el JSON para destapar `\/` y `\u…`, y luego se hace el `replace`. Nuevo ayudante `replace_key` (`replace` literal; clave vacía no hace nada).
- `crates/dayana/src/providers/openai_compat/response.rs`: `parse_response` y `body_error` reciben la clave. Con `code`: `classify_error(.., &redact_key(body, key))`. Sin `code`: `clean(&replace_key(m, key))`, sin reserializar el mensaje, que ya viene decodificado.
- `crates/dayana/src/providers/openai_compat/http.rs`: `complete` pasa `&self.key`. Ocho pruebas nuevas `complete_2xx_*`.
- `crates/dayana/src/providers/anthropic.rs`: solo un `shortcut:`.
- `crates/dayana/tests/history.rs`: envoltorio local de `parse_response` con clave vacía (esas pruebas no miran el tapado).
- Cambio de firma de una `pub fn` (`parse_response`), solo dentro del workspace.

## Decisiones y desvíos respecto al plan

- **Opción B de la exploración:** tapar solo en la ruta de error. No se tapa el cuerpo entero antes de parsear, porque reserializarlo rompería `Native.raw`.
- **Desvío en el RED:** la prueba del escape `s` no llevaba el escape. En un literal Rust normal el compilador lo convierte en `s`, así que la prueba no probaba nada. Se arregló con un raw string y una comprobación previa de los 6 bytes. Ahora muerde.

## Pruebas y verificación

- **RED (`73b12d0`):** 5 pruebas fallan y 6 pasan. Verificado por la sesión c4.
- **GREEN (`32e6c30`):** 4 137 pruebas en verde.
- **G1 final en la rama, tras traer `main`:** `cargo fmt --all -- --check` ✅; `cargo clippy --all-targets --all-features -- -D warnings` sin avisos; `cargo test --workspace`: 4 235 pruebas, 0 fallos; `cargo deny check` ✅; `grep allow(unsafe_code)`: 3 excepciones (ADR-22 y las pruebas con `set_var`); `Cargo.lock` sin cambios.
- **Lección:** una G1 intermedia dio 7 fallos falsos, porque `pr-test-analyzer` aplicaba mutaciones en el mismo worktree a la vez. Regla anotada: la G1 nunca se ejecuta a la vez que la PT.

## Hallazgos de la revisión y cómo se resolvieron

**G2 (R, SF, PT y SEC), solo informe.** Los cuatro APTO, 0 CRÍTICO y 0 ALTO.

- **MEDIO de PT, arreglado (`9687890`):** la prueba de `Native.raw` no mordía. Una mutación que tapaba y reserializaba `raw` pasaba. Ahora usa un cuerpo propio con la clave en `content` y `\/`, y con esa mutación falla.
- **MEDIO de SEC, anotado:** el `replace` literal no tapa la clave en base64, en `%2F`, en mayúsculas ni partida. Queda en el `shortcut:` de `replace_key`.
- **BAJO, arreglados:** la rama sin `code` pasa a no reserializar (prueba nueva con un `message` JSON); `assert!(contains("***"))`; `shortcut:` en el nombre de herramienta de `tool_call`.
- **BAJO, aceptados:** `finish_reason`, `stop_reason` de Anthropic y el nombre de herramienta sin tapar (son `shortcut:`). Faltan una prueba directa de `redact_key` y una prueba con `code` como cadena.

## Atajos (`shortcut:`) y pendientes

Cuatro atajos con marca en el diff:

- **`replace` literal / clave corta:** no cubre la clave en base64, `%2F`, mayúsculas ni partida. Si una clave corta tapa también texto ajeno, se acepta: la seguridad va antes. Mejorar si el proveedor refleja la clave de otra forma.
- **`finish_reason`:** no se tapa, porque ningún proveedor conocido refleja la clave ahí. Pasarle `redact_key` si alguno lo hace.
- **`stop_reason` de Anthropic:** sin tapar, mismo criterio. Anotado en `anthropic.rs`.
- **Nombre de herramienta:** no se tapa, mismo criterio. Pasarle `replace_key` si alguno lo hace.

Pendientes:
- Fusión en `main` (`980a6d6`), G1 ×3 en `main` (4 235 ×3, 0 fallos · banco 227 · isla ✅) y `push`: hechos.

## Cómo comprobarlo a mano

No hace falta prueba manual en el PC. Basta con las pruebas de la unidad, dentro del worktree:

```
CARGO_BUILD_JOBS=3 cargo test -p dayana --lib providers::openai_compat::http::tests::complete_2xx
```

Deben pasar todas.
