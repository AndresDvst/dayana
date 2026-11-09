# Bitácora de construcción

Índice de las unidades construidas. Cada una tiene su archivo aquí (CC-08): cómo se construyó y por qué, qué se probó, qué revisiones pasó y qué queda pendiente.

| Unidad | Fecha | Resumen | Archivo |
|---|---|---|---|
| F0-U01 | 2026-11-04 | Esqueleto del workspace + medición de RAM | [F0-U01.md](F0-U01.md) |
| V-R3 | 2026-11-04 | Firmas de Gemini por el endpoint compatible con OpenAI: R-3 superado | [V-R3.md](V-R3.md) |
| F0-U02 | 2026-11-04 | Banco del detector de activación (P-20): rustpotter como único candidato; pendiente de grabaciones | [F0-U02.md](F0-U02.md) |
| F1-U08 | 2026-11-04 | Verificación del emisor D-Bus (RNF-04): Isla, Ventana, SudoWindow y Denied; G1, G2 y G3 pasados | [F1-U08.md](F1-U08.md) |
| F1-U01 | 2026-11-04 | Configuración validada, `secrets.toml` con modo 600 y `ApiKey` enmascarada, rutas XDG [RF-01.2, RF-01.4, RF-01.5, RNF-05] | [F1-U01.md](F1-U01.md) |
| F1-U02 | 2026-11-04 | Base SQLite con WAL, esquema v1 de solo añadir (sessions, turns, notes con `about_user`, actions) y `insert_session`/`insert_turn` [RF-04.4, RF-08.3] | [F1-U02.md](F1-U02.md) |
| F1-U03 | 2026-11-04 | Tipos del agente (`Part`, `Native`, `Turn`, `ToolSpec`) y `Session` de solo añadir con `seq` consecutivo y formato dorado de `parts_json` [RF-01.3] | [F1-U03.md](F1-U03.md) |
| F1-U04 | 2026-11-04 | Trait `Provider`, `AssistantTurn` validado, `Stop`, `ProviderError` y `classify_error` pura con 37 fixtures (retry-after, respaldo por minuto/día/credenciales) [RF-01.3, CC-03.3] | [F1-U04.md](F1-U04.md) |
| F1-U05a | 2026-11-04 | Adaptador compatible con OpenAI, parte pura: `base_url`, `build_request` (historial nativo o convertido, ADR-07 endurecido) y `parse_response`; `Session::push` valida por rol. HTTP y fábrica pendientes (U05b) [RF-01.1, RF-01.3] | [F1-U05a.md](F1-U05a.md) |
| F1-U05b | 2026-11-04 | Capa HTTP del adaptador compatible con OpenAI (tiempos límite, cancelación, topes de cuerpo, errores sin URL ni clave) y fábrica `providers::build`. Fase 1 sin demonio ni conversación real hasta F1-U10 [RF-01.1, RF-01.3] | [F1-U05b.md](F1-U05b.md) |
| F1-U06 | 2026-11-04 | Enrutador de 3 posiciones con enfriamiento (`outcome()` pura, `Health` por posición, `status()` para `Providers`); 29 pruebas de integración, incluida la de respaldo (CC-03.3) [RF-01.2, RF-01.3, CC-03.3] | [F1-U06.md](F1-U06.md) |
| F1-U07 | 2026-11-04 | Turno de conversación de texto con compactación automática (umbral 4000 tokens y ContextTooLong), sin herramientas; 26 pruebas de integración y 7 de unidad; G1, G2 (2 rondas) y G3 pasados [RF-01.3, RF-08.4] | [F1-U07.md](F1-U07.md) |
| F1-U09a | 2026-11-04 | Arranque del demonio sin D-Bus: comprobaciones de arranque (no root, HOME, carpeta 0700 sin enlaces), registro con claves redactadas y hook de pánico, cola de 4 con trabajador y estado Idle/Thinking; 27 pruebas nuevas; G1, G2 (1 ronda) y G3 pasados. RAM oficial pendiente de U09b [RF-08.4, RNF-07, CC-01] | [F1-U09a.md](F1-U09a.md) |
| F1-U09b | 2026-11-07 | Servidor D-Bus del demonio: `SendText`, propiedades `State` y `Providers`, señal `Message`, verificación del emisor por pidfd, nombre sin suplantación y cierre ordenado; 21 pruebas de integración; G1, G2 (1 ronda) y G3 pasados. RAM en reposo 7,75 MB [RF-08.4, RNF-07, RNF-04, ADR-02, CC-01] | [F1-U09b.md](F1-U09b.md) |
| F1-U10 | 2026-11-09 | Cliente de terminal `dayana-ui --send [--new]`: verifica al dueño del nombre del bus (uid y exe por pidfd), correlaciona la respuesta por sesión y limpia controles ANSI/OSC; el demonio pasa a `RLIMIT_CORE=0` (opción (a)); 17 pruebas en `dayana-ui`; G1, G2 (1 ronda) y G3 pasados. RSS 11,4 MB tras la conversación [RF-08.4, RNF-04] | [F1-U10.md](F1-U10.md) |
| F1-U11 | 2026-11-09 | Adaptador de Anthropic por HTTP directo (API Messages): historial nativo sin cambios, `thinking` y `signature`, `refusal` sin partes, capa HTTP compartida con OpenAI; 483 pruebas en el workspace; G1, G2 (2 rondas) y G3 pasados. Verificado solo con pruebas, sin clave real [RF-01.1] | [F1-U11.md](F1-U11.md) |
| F1-U12 | 2026-11-09 | Vertex AI con clave API estándar (`x-goog-api-key`) por el adaptador compatible con OpenAI, en vez de ADC/`gcloud` (la sesión de Workspace caduca cada 48 h); URL por `project` y `location`; `google_adc.rs` no se creó; 504 pruebas en el workspace; G1, G2 (1 ronda) y G3 pasados. Prueba manual con el demonio pendiente [RF-01.1] | [F1-U12.md](F1-U12.md) |
| F1-U13 | 2026-11-09 | Especificación de las 7 herramientas (`tools::specs()`, una `action` enum por herramienta) y prueba del presupuesto de tokens: 1.094 estimados con factor 1,3, frente a 1500; 8 pruebas; G1, G2 (1 ronda) y G3 pasados. Aún sin usar en sesiones (F2-U06) [R-9, CLAUDE.md §9] | [F1-U13.md](F1-U13.md) |
| F1-cierre | 2026-11-09 | Cierre de la fase 1: G2 de toda la fase (rondas A y B, limpieza y re-revisión), 535 pruebas en verde, RAM en reposo 9,0 MB, nota 4,3/5 [RF-01.1 a RF-01.5, RF-04.4, RF-08.3, RF-08.4, RNF-04, RNF-05, RNF-07, CC-01, CC-03.3] | [F1-cierre.md](F1-cierre.md) |
| F2-U00 | 2026-11-09 | Preparación de la fase 2: `deny.toml` con `cargo deny check` y el banco `wake_bench` tras la feature `bench`, fuera de `cargo test --workspace`; 508 pruebas en el workspace; G2 (1 ronda, 4 revisores) y G3 pasados. Sin lógica nueva [CC-03, CC-04] | [F2-U00.md](F2-U00.md) |
| F2-U01 | 2026-11-09 | Tipos de la política (`ApprovalId`, `Decision`, `Risk`, `Authorized`), árbol `Action` y `authorize`: lo crítico sin aprobar no se autoriza y `Authorized` no se fabrica ni se clona; CC-09.8; 531 pruebas; G2 (1 ronda, 5 revisores) y G3 pasados [RF-05.1–05.4, RF-05.10, ADR-12, CC-09.1, CC-09.8] | [F2-U01.md](F2-U01.md) |
| F2-U02 | 2026-11-09 | `Action::parse` (argumentos del modelo con tipos estrictos, sin valores por defecto, `~` expandido y rutas relativas rechazadas) y rutas protegidas (`policy/paths.rs`, `resolve` al estilo de `realpath -m`, falla cerrado): credenciales, `.env`, `/proc/<pid>`, papelera y datos de Dayana piden confirmación incluso para leerse, y `secrets.toml` y `gcloud` se niegan; 605 pruebas; G2 (1 ronda, 5 revisores) y G3 pasados [RF-07.2, D-14, CC-07.2, CC-09.5, CC-03.3, RF-05] | [F2-U02.md](F2-U02.md) |
| F2-U03 | 2026-11-09 | Ejecutor (`exec.rs`): `RealRunner` con grupo de procesos, stdin cerrado, entorno sin `DAYANA_*` ni secretos, 8 KB por canal, plazo/cancelación → TERM, 2 s, KILL al grupo; un nieto con `setsid` ya no cuelga la lectura; `Executor::run` consume `Authorized`; en paralelo con U04; G2 en 2 rondas (ALTO de R y SEC cerrado) y G3 pasados; 662 pruebas tras fusionar [RF-07.1, ADR-19, R-20] | [F2-U03.md](F2-U03.md) |
| F2-U04 | 2026-11-09 | Máquina de aprobaciones (`Approvals`): una pendiente, 2 min / 5 min en `sudo`, solo la ventana `sudo` aprueba `sudo`; `describe` liga el texto a la acción y falla cerrado (`TooLong`) si no cabe entera; invisibles y bidi escapados; en un worktree, en paralelo con U03; G2 en 2 rondas (ALTO de SEC cerrado) y G3 pasados [RF-05.1, RF-05.3, RF-05.4, ADR-12] | [F2-U04.md](F2-U04.md) |
| F2-U05a | 2026-11-09 | Aprobaciones por D-Bus: `Approve`/`Reject` con `&self` (R-15), quién aprueba qué (`allowed`, `approver`; `by` desde quién llama, nunca desde el mensaje), pidfd obligatorio, propiedad `Approval (tsssx)` y `Message` solo al emisor; `dayana-ui --send` pregunta «¿Apruebas? [s/N]» (sin TTY rechaza) y descarta lo tecleado antes; G2 en 2 rondas (ALTO de PT cerrado), G3 en bus privado (busctl denegado, 8,1 MB); 702 pruebas [RF-05.4, RNF-04, ADR-16, R-15] | [F2-U05a.md](F2-U05a.md) |

## Resumen de la fase 1

- **Qué hace ya Dayana:** conversación de texto con el demonio por D-Bus o con `dayana-ui --send [--new]`, con 3 posiciones de proveedores, respaldo y enfriamiento.
- **Proveedores:** compatibles con OpenAI, Vertex por clave API y Anthropic (este último, solo con pruebas, sin clave real).
- **Memoria:** sesión diaria (ADR-08), compactación automática y base SQLite de solo añadir.
- **Seguridad:** secretos en modo 600 con claves enmascaradas; quién llama se verifica por pidfd y `/proc`.
- **Todavía no hay** herramientas del PC, voz, isla ni ventana. Ninguna acción se ejecuta.
- **Cifras:** 535 pruebas en verde (3 veces seguidas); RAM en reposo del demonio 9,0 MB (límite 100 MB); 30 marcas `shortcut:`, todas con disparador.
- **Nota del agente de evaluación:** 4,3/5 (corrección 4,5 · completitud 4,5 · código 4 · pruebas 4,5 · proceso 4).
- **Riesgos:** Anthropic sin verificación real; un 401/403/404 desactiva una posición 30 min; al cambiar de día se pierde la conversación anterior; plazo peor caso de 216 s.
- **Seguridad abierta:** M-3, L-4, L-6 y `LD_PRELOAD`, para decidir en F2.
- **Para F2:** cerrar "quién aprueba qué" (TD ALTO-1 y ALTO-2), `Cancel` de punta a punta y las herramientas con aprobación.
- **Para F3 y F6:** `cargo-audit`/`cargo-deny` (hecho en F2-U00 con `cargo-deny`), sacar `wake_bench` de `cargo test` (hecho en F2-U00), medición de RAM reproducible.
- **Pendiente:** `push` a GitHub, con aprobación del usuario.
