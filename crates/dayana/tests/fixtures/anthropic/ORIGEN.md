# Origen de los fixtures de Anthropic

Documentación (skill `claude-api`, 2026-11-09), **a verificar con una respuesta real**.
Las firmas y los datos de `thinking` / `redacted_thinking` son inventados; solo importa que
se reenvíen sin cambios.

- `respuesta-texto-thinking.json`: `thinking` + `redacted_thinking` + `text`, `end_turn`.
- `respuesta-herramienta.json`: `thinking` + `text` + `tool_use`, `tool_use`.
- `refusal-vacio.json`: `content: []` con `stop_details` (forma de un rechazo real).
- `refusal-parcial.json`: `refusal` con texto y un `tool_use` parcial que no debe ejecutarse.
- `max-tokens.json`: `max_tokens` con texto cortado.
