//! Estado de las cuentas para la ventana (MB-10b, RF-06.7, RF-08.10, ADR-44): Google (de
//! `secrets.toml` y del estado de `GoogleAuth`) y GitHub / GitLab (de `gh` / `glab auth status`).
//! Funciones puras o genéricas en el lanzador, sin D-Bus: el `Service` las llama en cada
//! `AccountStatus`.
//!
//! RED de MB-10b: solo las firmas; el cuerpo lo escribe el GREEN.

use std::path::{Path, PathBuf};

use dayana_common::secrets::Secrets;
use tokio_util::sync::CancellationToken;

use crate::exec::CommandRunner;

/// Una fila de `AccountStatus` (`a(ssxas)`): `(id, estado, desde, concedidos)`. `id` es `google`,
/// `github` o `gitlab`; `estado`, `connected` / `disconnected` / `expired` / `partial` (Google) o
/// `connected` / `disconnected` / `unknown` / `missing_tool` (forjas); `desde`, segundos Unix de
/// `gcal_since` (0 si no hay); `concedidos`, los *scopes* conocidos (nunca uno ajeno).
pub type AccountRow = (String, String, i64, Vec<String>);

/// Las forjas cuya sesión se mira con `auth status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forge {
    GitHub,
    GitLab,
}

/// La fila de Google. `revoked` y `granted` vienen del `GoogleAuth` compartido (`granted` `None` =
/// permisos desconocidos); `fresh_login` es «hubo un `FinishGoogleLogin` bueno desde que arrancó el
/// demonio», que anula un `expired` viejo.
// RED de MB-10b: sin cuerpo.
pub fn google_row(
    _secrets: &Secrets,
    _revoked: bool,
    _granted: Option<&[String]>,
    _fresh_login: bool,
) -> AccountRow {
    todo!("MB-10b GREEN")
}

/// La fila de `forge`: busca el programa en `dirs` (sin él, `missing_tool`, sin lanzar nada) y
/// lanza `<programa> auth status` con `runner` (desde `home`, entorno limpio, plazo corto).
// RED de MB-10b: sin cuerpo.
pub async fn forge_row<R: CommandRunner>(
    _runner: &R,
    _forge: Forge,
    _dirs: &[PathBuf],
    _home: &Path,
    _cancel: &CancellationToken,
) -> AccountRow {
    todo!("MB-10b GREEN")
}
