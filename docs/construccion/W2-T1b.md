# W2-T1b · La ventana no se abre a la 4.ª apertura (#148)

## Qué se construyó y por qué

Subtarea ALTA del #148, surgida en la G3: tras cerrar la ventana con la X, a la 4.ª apertura desde la isla ya no se abre. La unidad añadió primero diagnóstico (rondas 1 y 2) y, con él, **confirmó la causa** y la arregló (ronda 3).

## Causa confirmada

Medida en el PC con la prueba `#[ignore]` `the_window_opens_again_after_every_close_with_the_x`: con pool de 2 instancias falla en el ciclo 3 y con pool de 8 pasa los 8 ciclos.

Es la **reutilización de instancia de la tubería**. En mio 1.2.4 (`sys/windows/named_pipe.rs`), `Io.read` guarda el resultado de la lectura de la conexión anterior y `schedule_read` no programa una nueva si no es `None`. Tras `disconnect_pipe` + `connect()`, la 1.ª `read` devuelve el Eof/Err viejo antes que los bytes del cliente nuevo. En producción la isla y las aperturas gastan instancias, y por eso falla a la 4.ª apertura.

## Archivos cambiados

- `crates/dayana/src/pipe_server/os.rs`
- `crates/dayana/src/pipe_server.rs`
- `crates/dayana/src/pipe_server/tests.rs`
- `crates/dayana-win-ui/src/diag.rs`

## Rondas

1. **Rastro y ALTO:** cada rama de `WindowLauncher::open` registra `pid` y `age_ms`. El `Err(front)` ya no mata al hijo (solo avisa); ALTO de la G2 arreglado. Tope de 3 relanzados forzados por minuto, `RejectLimiter::hit_unverified` (1 aviso/s) y `dayana-ui.log` con hora UTC y pid, con saltos de línea neutralizados.
2. **Más rastro:** una línea de cierre por conexión, `client_info`, `serve_instance` con `conexion`, suscriptor global en la prueba del PC y pool configurable con `DAYANA_TEST_POOL`.
3. **Arreglo:** `PipeTransport::reused` se activa cuando `served > 1`. En `read_line`, con `buf` vacío, la 1.ª lectura `Ok(0)`/`Err` se descarta **una sola vez** (con `debug!`) y se relee.

## Decisiones

- **No se crea una instancia nueva por conexión:** exigiría `FILE_CREATE_PIPE_INSTANCE` y la DACL sellada de ADR-65 (`pipe_server_sddl`) no lo concede (mismo motivo que #32 G2-A2). Cambiarlo es una decisión de diseño de seguridad. Se intentó limpiar el estado viejo tras `disconnect` y en Wine empeoró.
- Si `terminate` falla, se conserva la ranura (no se da por libre un hijo vivo).

## Pruebas y verificación

- RED nuevas: `six_sequential_clients_on_one_instance_are_all_served` (pool 1, 6 clientes; sin el arreglo falla 5/6 en Wine, con él pasa 3/3) y `a_real_early_close_on_a_reused_instance_still_ends_and_the_next_is_served`. Mutación comprobada.
- G1 del generador: `cargo fmt`, clippy Linux y Windows (`-p dayana -p dayana-win-ui -p dayana-win32`) con `-D warnings`, y pruebas en Linux y Wine: 3826 pruebas, 0 fallos.

## Hallazgos de la revisión (G2)

Revisores: `rust-reviewer`, `silent-failure-hunter`, `pr-test-analyzer` y `security-reviewer`.

- Ronda 1: **ALTO** del `Err(front)`, arreglado y re-revisado.
- Ronda 3: sin CRÍTICO. `silent-failure-hunter` marcó un ALTO (resultado viejo de **escritura** de mio en instancia reutilizada), **reclasificado a MEDIO** con la evidencia de `rust-reviewer`: un `WriteFile` que falla de inmediato no se guarda; solo una escritura PENDIENTE que acaba en error (más de 64 KiB sin leer hasta `WRITE_LIMIT`, caso del cliente lento #84) lo dejaría. Es raro, se recupera con la reconexión y no está confirmado en Windows. Va a #157 con una prueba `#[ignore]` del PC propuesta.
- MEDIO y BAJO: a la deuda de ventana, #157.

## Atajos y riesgos aceptados

- `// shortcut`: descarte único de la primera lectura vacía; tope fijo de 3 relanzados forzados por minuto.
- Bytes sin leer de la conexión anterior pueden llegar a la siguiente (DoS local del mismo usuario; ya existía; a #157).
- Un cliente legítimo que cierra de verdad cuesta una lectura extra.

## Cómo comprobarlo a mano

Solo la orquestadora, con Dayana CERRADA (la prueba nunca abre micrófono, cámara ni altavoz). Ejecutar sola, con su nombre exacto y `--include-ignored --nocapture` (usa `set_global_default`), una vez con `DAYANA_TEST_POOL=2` y otra con `DAYANA_TEST_POOL=8`:

```
DAYANA_TEST_POOL=2 <exe de pruebas> the_window_opens_again_after_every_close_with_the_x --include-ignored --nocapture
```

Con el arreglo deben pasar los 8 ciclos con ambos pools. Los registros no llevan nonces ni rutas de usuario.
