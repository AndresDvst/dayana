# V-R3 · Firmas de Gemini por el endpoint compatible con OpenAI

**Fecha:** 2026-11-04 · **Fase:** 0 · **Riesgo:** R-3 · **Plan:** `docs/planes/plan-general.md`, §2.3
**Resultado: R-3 SUPERADO.** La fase 1 no cambia.

## Qué se comprobó y por qué

La arquitectura (§5.1, §6.2 y ADR-06/07) usa un único adaptador compatible con OpenAI también para AI Studio. Gemini 3
devuelve "firmas de razonamiento" en las llamadas a herramientas, y hay que reenviarlas intactas. Había que confirmar
tres cosas antes de construir F1-U05:
1. Que el endpoint compatible con OpenAI devuelve las firmas.
2. Que las acepta de vuelta.
3. Que de verdad las exige.

La prueba fue manual, sin código. La ejecutó el usuario y la clave nunca pasó por el chat.

- **Endpoint:** `https://generativelanguage.googleapis.com/v1beta/openai/chat/completions`
- **Autenticación:** `Authorization: Bearer <clave>`
- **Modelo:** `gemini-3.6-flash`, con una herramienta `get_time` sin parámetros.

## Resultados

| Llamada | Qué se envió | Resultado |
|---|---|---|
| 1 | Pregunta que obliga a usar `get_time` | **200**. `finish_reason: tool_calls`. La llamada trae `extra_content.google.thought_signature` |
| 2 | El mensaje del asistente **tal cual** + `role: "tool"` con `tool_call_id` | **200**: «Son las 15:42.» |
| 2′ | El mismo mensaje **sin** `extra_content` | **400** `INVALID_ARGUMENT`: «Function call is missing a thought_signature in functionCall parts. This is required for tools to work correctly…» |

**Pruebas previas de autenticación:**

| Prueba | Resultado |
|---|---|
| API nativa con `x-goog-api-key` | 200 |
| Compatible con OpenAI con `Bearer` | 200 |
| Compatible con OpenAI con `x-goog-api-key` | 400. **El endpoint compatible con OpenAI solo acepta `Bearer`** |

## Consecuencias para la construcción

- **F1-U05:**
  - Guardar en `Native.raw` el objeto `message` completo, incluido `extra_content`, y reenviarlo byte a byte al mismo proveedor y modelo.
  - Autenticación con `Authorization: Bearer`.
- **ADR-07:** se confirma que a Gemini **no** se le pueden mandar `tool_calls` de otro proveedor sin firma, porque da 400. Por eso esas llamadas ajenas se escriben como texto.
- **Fixtures reales**, en `docs/construccion/V-R3/`. No contienen claves. F1-U05 puede usarlos para `tests/fixtures/openai/`:
  - `peticion-1.json`
  - `respuesta-1-con-firma.json`
  - `respuesta-2-firma-devuelta-200.json`
  - `respuesta-2b-sin-firma-400.json`. Ojo: los errores de Gemini llegan como **array** JSON (`[{"error": …}]`), no como objeto. `classify_error` (F1-U04) debe tenerlo en cuenta.

## Incidencias durante la prueba

- **Nombres en mayúsculas:** en `secrets.toml` las claves estaban como `IA_STUDIO` y sin comillas, así que se enviaba una clave vacía (400 «Please pass a valid API key»). Se corrigió al formato `ai_studio = "…"`.
  - Para que no vuelva a pasar, F1-U01 rechazará nombres desconocidos y mostrará la lista de nombres válidos (plan, F1-U01).
- **Formato nuevo de clave:** las claves de AI Studio ahora empiezan por `AQ.`, ya no por `AIza`.
- **Clave expuesta:** el usuario pegó su clave en el chat por error. **La revocó y puso una nueva en `secrets.toml`** (confirmado el 2026-11-04).
