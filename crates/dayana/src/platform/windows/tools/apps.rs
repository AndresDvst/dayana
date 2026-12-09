//! `list_apps` y `open_app` en Windows (P2-T2, #123; RF-07.9, RF-05, D1): las apps son los `.lnk` de los
//! menús Inicio (`Programs` y `CommonPrograms`), sin las de la Tienda. Todo el sistema pasa por
//! [`Os::start_menu_apps`].
//!
//! Contrato que fijan las pruebas (`tests/it/windows_tools.rs`, sección «apps»):
//! - `list_apps`: un nombre (el del `.lnk` sin extensión) por línea, saneado y por orden, 100 como
//!   mucho (`(y N más)` si hay más); `(algunas aplicaciones no se pudieron leer; puede faltar alguna)`
//!   si el recorrido no fue completo.
//! - `open_app`: coincidencia exacta sin distinguir mayúsculas y, si no hay, subcadena. Un solo candidato
//!   se abre con `ShellOp::Open` del `.lnk`; varios dan un error con 5 nombres como mucho y no abren
//!   nada; ninguno, `NO_APP` (con un recorrido incompleto, `NO_APP_UNSURE`).
//! - Un `.lnk` fuera de las raíces o con punto de reanálisis da `NotExecuted` y no se abre.
//!
//! Aún sin implementar (RED): `exec.rs` sigue dando `unavailable()` a estas acciones.
