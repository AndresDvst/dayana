# Origen de los fixtures

- `peticion-1.json`, `respuesta-1-con-firma.json`, `respuesta-2-firma-devuelta-200.json`: copias de
  `docs/construccion/V-R3/` (capturas REALES de AI Studio, `gemini-3.6-flash`, 2026-11-04).
- `respuesta-2` es la respuesta (200) a la 2.ª petición, que reenvió el `message` del asistente tal cual
  más `{"role":"tool","tool_call_id":"call_17300248139832035047",...}`. La 2.ª petición no se guardó
  como archivo: la prueba la reconstruye con esa estructura.
