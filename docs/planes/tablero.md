# Tablero de Dayana

> Se muestra **al final de cada mensaje** al usuario. **Solo tiene lo que está abierto**, una fila por issue de GitHub (`#n`). Si no coinciden, manda el issue (CLAUDE.md §13).
> - Cuando un issue se cierra, su fila sale del tablero.
> - Lo anterior al 2026-12-04 está en [`tablero-historico.md`](tablero-historico.md).
> - Estados: ⬜ pendiente · 🔄 en curso · ⏸ esperando a Andrés · ❌ bloqueado. E1, E2 y E3 son las sesiones empleadas que lo llevan; la orquestadora fusiona en `main`.

| Issue | Qué | Prioridad | Tú | Estado |
|---|---|---|---|---|
| **WINDOWS** | **Va primero** (`docs/planes/version-windows.md`) | | | |
| #2 W-ARQ | Arquitectura de la versión de Windows, con PN-5/6/7 y el tope de RAM (`docs/arquitectura-windows.md`) | alta | — | ✅ diseño hecho y revisado (seguridad aprobada); espera al G0 |
| #3 W-PLAN | Plan de la fase W (`docs/planes/fase-W.md`) y nueva versión de REQUERIMIENTOS | alta | — | ✅ plan hecho, con los criterios de seguridad; espera al G0 |
| #4 W-G0 | Aprobación del diseño y del plan de Windows | alta | **Responder el cuestionario** | ⏸ esperando a Andrés |
| #5 PN-5 | Elegir el color de acento de la ventana y la isla | baja | — | ⬜ |
| #6 PN-6 | La carita de Dayana como icono de la app | baja | — | ⬜ |
| #7 PN-7 | Icono del tipo de archivo en la burbuja del adjunto | baja | — | ⬜ |
| **ARREGLOS DE LA G3** | **Del 2026-11-27** (`docs/guias/resultados-PC-2026-11-27.md`) | | | |
| #8 AR-24 | No se puede adjuntar un PDF desde la ventana | alta | — | ⬜ E2 |
| #9 AR-25 | Los puntos de «escribiendo» no se mueven: error en el CSS | media | — | ⬜ E2 |
| #10 AR-04 | DeepSeek pone los datos en el campo equivocado (reabierto) | alta | — | ⬜ E2 |
| #11 AR-16 | La isla deja avisos al desactivarla y activarla (resto) | media | Comprobarlo cuando haya Linux | ⬜ |
| #12 AR-18 | Medir si la RAM vuelve a reposo tras hablar | media | Medirlo cuando haya Linux | ⬜ |
| #13 AR-01 | Meet sin micrófono: aplicar el `.conf` y una llamada real | alta | Cuando haya Linux | ⏸ |
| #14 | Decisiones de la G3: «Escuchando» o «Te escucho», la isla en reposo y AR-11b | media | Decidir | ⏸ |
| #15 | G3 de Linux en el PC (en pausa) | media | Cuando haya Linux | ⏸ |
| **CÓDIGO ABIERTO** | **Reglas para contribuir** (`docs/planes/codigo-abierto.md`) | | | |
| #16 | Licencia, NOTICE, CONTRIBUTING, README en inglés, SECURITY y plantillas | media | — | ⬜ E3 |
| #21 | Quitar los datos personales de los archivos del repositorio | media | — | ⬜ E3 |
| **MULTI-SO** | **Windows → Linux → macOS** | | | |
| #17 | Documentos `PROGRESO-*.md` | media | — | ⬜ E3 |
| #18 | Rehacer el plan del instalador para multi-SO | media | — | ⬜ |
| **OTROS** | | | | |
| #19 | Limpieza a medias del carril 1 (worktree `carril1-limpieza`) | baja | Terminar o descartar | ⏸ |
