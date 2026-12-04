//! `trash`: `gio trash` tras comprobar la ruta real (RF-05.8).

use super::guard::*;
use super::{Ctx, TRASH_TIMEOUT, off_thread};
use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner, ToolOutput};
use crate::policy::Authorized;
use crate::policy::blacklist::{SYSTEM_PATH, find_program};
use crate::policy::paths::Access;
use crate::tools::command::{clean_env, utf8};
use crate::tools::{Action, FsAction, done};
use dayana_common::db::Outcome;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

/// Manda `path` a la papelera con `gio trash` (RF-05.8): solo con aprobación, y tras comprobar la
/// ruta real. Se tira el enlace, no su destino.
pub(crate) async fn trash<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let dirs = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    trash_in(runner, a, cancel, dirs).await
}

/// [`trash`], buscando `gio` en `dirs`.
pub(super) async fn trash_in<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    dirs: Vec<PathBuf>,
) -> ToolOutput {
    let Action::Fs(FsAction::Trash { path }) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "fs.trash: la acción autorizada no es de papelera"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de papelera; no se ejecutó",
        );
    };
    let (path, ctx) = (path.clone(), Ctx::new(a, cancel));
    // Se queda aunque `Clearance` impida un `Confirm` sin aprobar: lo que mira es que haya aprobación,
    // y un fallo de `classify` que diera `Allow` a un borrado llegaría aquí como `Free`.
    if !ctx.approved {
        tracing::error!(risk = ?a.risk(), "fs.trash: llegó al ejecutor sin aprobación");
        return done(Outcome::NotExecuted, "no está aprobado; no se ejecutó");
    }
    // Solo comprueba: al cancelar no hay nada hecho que esperar.
    let spec = match off_thread(move || trash_spec(&path, &ctx, &dirs), cancel, false).await {
        Ok(Ok(spec)) => spec,
        Ok(Err(out)) | Err(out) => return out,
    };
    // shortcut: entre la comprobación y `gio` queda una ventana, porque `gio` abre por ruta; el atacante sería el mismo usuario (§10.1); cerrarla si se reimplementa la papelera sobre el descriptor
    trash_text(&runner.run(spec, cancel).await)
}

/// El `gio trash -- <carpeta real + nombre>`, con el entorno mínimo de `run_command` y el `gio` de
/// `dirs`.
fn trash_spec(path: &Path, ctx: &Ctx, dirs: &[PathBuf]) -> Result<CmdSpec, ToolOutput> {
    let (_, _, real) = parent_checked(path, &[Access::Write], ctx)?;
    // Falla cerrado: sin `gio` no hay papelera, y borrar de verdad no es lo que se aprobó.
    let gio = match find_program("gio", &ctx.env, dirs) {
        Ok(found) => found.into_iter().next().ok_or_else(|| {
            done(
                Outcome::NotExecuted,
                "no está `gio` (paquete libglib2.0-bin); no se mandó nada a la papelera",
            )
        })?,
        Err(e) => {
            tracing::warn!("fs.trash: no se pudo buscar gio: {e}");
            return Err(done(
                Outcome::NotExecuted,
                "no se pudo buscar `gio`; no se mandó nada a la papelera",
            ));
        }
    };
    let refused = |why: &str| done(Outcome::Error, format!("{why}; no se ejecutó"));
    Ok(CmdSpec {
        argv: vec![
            utf8(gio).map_err(refused)?,
            "trash".to_owned(),
            "--".to_owned(),
            utf8(real).map_err(refused)?,
        ],
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(clean_env(&ctx.env, false).map_err(refused)?),
        workdir: ctx.env.home.clone(),
        timeout: TRASH_TIMEOUT,
        mode: CmdMode::Capture,
        read_only: Vec::new(),
    })
}

/// Lo que llega al modelo de un `gio trash`, con textos fijos: lo que escribe `gio` puede llevar la
/// ruta real que hay tras un enlace, así que va solo al registro.
pub(super) fn trash_text(out: &CmdOutput) -> ToolOutput {
    if !out.stdout.is_empty() || !out.stderr.is_empty() {
        tracing::warn!(
            stdout = %String::from_utf8_lossy(&out.stdout),
            stderr = %String::from_utf8_lossy(&out.stderr),
            "fs.trash: gio escribió"
        );
    }
    let maybe = "; puede que ya esté en la papelera";
    let (outcome, content) = if let Some(e) = &out.launch_error {
        // Ya es breve y sin rutas; no llegó a lanzarse.
        (
            Outcome::Error,
            format!("{e}; no se mandó nada a la papelera"),
        )
    } else if out.cancelled {
        (Outcome::Cancelled, format!("cancelado{maybe}"))
    } else if out.timed_out {
        (Outcome::Error, format!("se agotó el tiempo límite{maybe}"))
    } else {
        match (out.signal, out.exit_code) {
            // `gio` no dice nada al acabar bien: con "" el modelo no sabría qué pasó.
            (None, Some(0)) => (Outcome::Ok, "movido a la papelera".to_owned()),
            (None, Some(code)) => (
                Outcome::Error,
                format!("no se pudo mandar a la papelera (gio salió con el código {code})"),
            ),
            _ => (Outcome::Error, format!("gio no terminó bien{maybe}")),
        }
    };
    ToolOutput {
        content,
        outcome,
        exit_code: out.exit_code,
    }
}
