# Origen de los fixtures de errores (F1-U04)

- `gemini_400_thought_signature.json`: **real** (copia de `docs/construccion/V-R3/respuesta-2b-sin-firma-400.json`, capturado en V-R3).
- `gemini_400_api_key.json`: **mensaje real de V-R3** («Please pass a valid API key», 400 con la clave vacía; `docs/construccion/V-R3.md`). El cuerpo que lo rodea está reconstruido.
- `anthropic_400_credit.json`, `anthropic_400_usage_limits.json`: **documentación, a verificar** (Anthropic manda saldo y límite de uso con 400; el texto es reconstruido).
- `nvidia_401.json`, `nvidia_429.json`: **documentación, a verificar** (formato problem+json `{"status","title","detail"}`).
- Todos los demás: **documentación** (formatos publicados por cada proveedor y señales investigadas el 2026-11-04). Los textos están reconstruidos, no capturados. Sustituir por capturas reales cuando haya ocasión.
- Gemini llega como array `[{"error":...}]` por el endpoint compatible con OpenAI; `gemini_429_daily_object` comprueba la variante como objeto.
