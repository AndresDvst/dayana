# W2-T1b · La ventana no se abre a la 4.ª apertura (#148)

## Qué se construyó y por qué

Subtarea ALTA del #148, surgida en la G3: tras cerrar la ventana con la X, a la 4.ª apertura desde la isla ya no se abre. **La causa no está confirmada.** Esta unidad no la arregla a ciegas: añade diagnóstico para verla en el PC y endurece el lanzador para que un fallo no empeore las cosas.

## Archivos cambiados

- `crates/dayana/src/pipe_server/os.rs`
- `crates/dayana/src/pipe_server.rs`
- `crates/dayana/src/pipe_server/tests.rs`
- `crates/dayana-win-ui/src/diag.rs`

## Decisiones

- Cada rama de `WindowLauncher::open` registra `pid` y `age_ms` del hijo, para saber qué decide en cada apertura.
- Si la comprobación de primer plano da `Err`, ya no se mata al hijo: solo se avisa. Antes, un error de lectura mataba una ventana sana y permitía un DoS local (ALTO de la G2).
- Tope de 3 relanzados forzados por minuto. `// shortcut`: tope fijo, mejorarlo si la causa real pide otra política.
- Si `terminate` falla, se conserva la ranura (no se da por libre un hijo que sigue vivo).
- `RejectLimiter::hit_unverified`: 1 aviso por segundo para clientes de la tubería sin verificar, para no inundar el registro.
- `dayana-ui.log` se escribe siempre, con hora UTC y pid; `format_line` neutraliza los saltos de línea para que nada inyecte líneas falsas.

## Pruebas y verificación

- RED con `tdd-guide`, GREEN con `gan-generator`.
- G1 ligera: `cargo fmt`, clippy Linux y Windows con `-D warnings`, y `cargo test -p dayana -p dayana-win-ui` en Linux y en Wine (paquetes enteros): 3364 pruebas, 0 fallos. Mutación comprobada (las pruebas fallan al quitar el cambio).

## Hallazgos de la revisión (G2)

Revisores: `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer`.

- **ALTO (1):** el `Err(front)` mataba una ventana sana y permitía un DoS local. Arreglado en la ronda 1 y re-revisado sin CRÍTICO ni ALTO.
- **MEDIO y BAJO:** a la lista de deuda de ventana, #157.

## Atajos y riesgo abierto

- `shortcut`: tope fijo de 3 relanzados forzados por minuto.
- **Riesgo abierto:** si la X deja el proceso vivo, cada reapertura cuenta como relanzado forzado y el tope de 3/min haría fallar la 4.ª con un aviso. Sería el mismo síntoma. Se distingue en el PC con los registros nuevos.

## Cómo comprobarlo a mano

Solo la orquestadora, con Dayana CERRADA (la prueba nunca abre micrófono, cámara ni altavoz):

```
DAYANA_WIN_UI_EXE=<exe> cargo test … -- pipe_server::os::tests::the_window_opens_again --include-ignored
```

Después, abrir y cerrar la ventana al menos 6 veces desde la isla y leer:

- en `dayana.log`, las líneas con `pid=` y `age_ms=`;
- en `dayana-ui.log`, las líneas con hora y pid.
