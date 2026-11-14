//! `dayana-ui --send [--new] "<texto>"` (F1-U10, RF-08.4, RNF-04): comprueba que el dueño del
//! nombre del bus es el demonio hermano, le envía el texto e imprime la respuesta.
//! `dayana-ui --sudo <id>` (F2-U12, RF-05.5): la ventana de administrador, en `sudo_window`; solo
//! la lanza el demonio.

mod sudo_window;

use std::ffi::OsString;
use std::future::poll_fn;
use std::io::{IsTerminal, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::pin::Pin;
use std::process::ExitCode;
use std::task::Poll;

use dayana_common::dbus_api::{BUS_NAME, DayanaProxy, MessageStream};
use dayana_common::proc::pidfd_pid;
use dayana_ui::{
    ClientError, Command, Signal, Step, approves, exit_code, expected_daemon, next_step,
    outcome_text, owner_is_dayana, parse_args, read_line_unbuffered, reply_to, strip_controls,
    usage,
};
use rustix::termios::{QueueSelector, tcflush};
use zbus::export::futures_core::Stream;
use zbus::fdo::{self, DBusProxy};
use zbus::names::{BusName, OwnedUniqueName};

fn main() -> ExitCode {
    // `args()` entra en pánico con un argumento que no es UTF-8; así es un error de uso.
    let args: Result<Vec<String>, OsString> = std::env::args_os()
        .skip(1)
        .map(OsString::into_string)
        .collect();
    let (text, new_session) = match args.map(parse_args) {
        Ok(Ok(Command::Send { text, new_session })) => (text, new_session),
        Ok(Ok(Command::Sudo { id })) => return sudo_window::run(id),
        // shortcut: la ventana de Dayana llega en F4-U05b, que sustituye este aviso.
        Ok(Ok(Command::Window)) => {
            warn("la ventana de Dayana todavía no existe (llega en F4-U05b); usa --send");
            eprintln!("{}", usage());
            return ExitCode::FAILURE;
        }
        Ok(Err(_)) | Err(_) => {
            eprintln!("{}", usage());
            return ExitCode::from(exit_code(&ClientError::Usage));
        }
    };
    let result = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => {
            // Sin plazo propio (ADR-20): lo cancelan Ctrl+C, que desconecta al cliente, y el demonio.
            let done = rt.block_on(run(&text, new_session));
            // Una lectura de stdin de `ask` no se puede cancelar: soltar el runtime la esperaría.
            rt.shutdown_background();
            done
        }
        Err(e) => Err(ClientError::Dbus(format!("no se pudo iniciar tokio: {e}"))),
    };
    // Todo lo que llega de fuera pasa por `strip_controls` (aquí o en `warn`) antes de tocar la terminal.
    match result {
        // `println!` entraría en pánico con stdout cerrado (`| head`).
        Ok(reply) => match writeln!(std::io::stdout().lock(), "{}", strip_controls(&reply)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                warn(&format!("no se pudo escribir la respuesta: {e}"));
                ExitCode::FAILURE
            }
        },
        Err(e) => {
            warn(&e.to_string());
            ExitCode::from(exit_code(&e))
        }
    }
}

async fn run(text: &str, new_session: bool) -> Result<String, ClientError> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| ClientError::Dbus(format!("no se pudo conectar al bus de sesión: {e}")))?;
    let owner = verified_owner(&conn).await?;
    // Destino = nombre único verificado: ni la respuesta ni las señales pueden venir de otro
    // proceso aunque el nombre conocido cambie de dueño a mitad.
    let proxy = DayanaProxy::builder(&conn)
        .destination(owner.as_ref())
        .build()
        .await
        .map_err(dbus_error)?;
    // Antes de llamar, para no perder las señales del turno.
    let mut signals = proxy.receive_message().await.map_err(dbus_error)?;
    // shortcut: solo se espera la respuesta de esta llamada; la conversación interactiva llega con la ventana (F4).
    // Mientras el turno sigue, se vigilan las aprobaciones; `watch_approvals` solo termina si falla.
    let session = tokio::select! {
        sent = proxy.send_text(text, new_session) => sent.map_err(dbus_error)?,
        failed = watch_approvals(&proxy) => return Err(failed),
    };
    let messages = pending(&mut signals).await;
    reply_to(&messages, owner.as_str(), session, text)
        .map(str::to_owned)
        .ok_or(ClientError::NoReply)
}

/// Vigila la propiedad `Approval` y contesta según `next_step`: pregunta en una terminal, rechaza
/// sin TTY y en `sudo` solo avisa. Termina solo si se corta la vigilancia o si una respuesta no
/// llega a Dayana tras un reintento; en los dos casos `--send` acaba con error.
// shortcut: se contesta cualquier aprobación pendiente, también la del turno de otro cliente (la vista no dice de qué turno es); atarla al turno cuando haya varios clientes a la vez (F4).
async fn watch_approvals(proxy: &DayanaProxy<'_>) -> ClientError {
    // Da primero el valor actual y después cada cambio; si llegan dos seguidos, solo el último.
    let mut changes = proxy.receive_approval_changed().await;
    let mut last_id = 0;
    while let Some(change) = poll_fn(|cx| Pin::new(&mut changes).poll_next(cx)).await {
        let view = match change.get().await {
            Ok(view) => view,
            // Un valor ilegible no corta la vigilancia: el cambio siguiente puede leerse bien.
            Err(e) => {
                warn(&format!(
                    "no se pudo leer un cambio de la aprobación pendiente ({}); si había una, caducará sin respuesta",
                    dbus_error(e)
                ));
                continue;
            }
        };
        let approve = match next_step(&view, last_id, std::io::stdin().is_terminal()) {
            Step::Ignore => continue,
            Step::WaitForSudoWindow(text) => {
                warn(&text);
                None
            }
            Step::Reject(why) => {
                warn(&why);
                Some(false)
            }
            Step::Ask(prompt) => Some(ask(prompt).await),
        };
        last_id = view.id;
        let Some(approve) = approve else {
            continue;
        };
        let mut sent = respond(proxy, view.id, approve).await;
        if sent.is_err() {
            // Un fallo pasajero del bus no debe dejar la pendiente sin respuesta hasta que caduque.
            sent = respond(proxy, view.id, approve).await;
        }
        match (outcome_text(&sent), sent.is_err()) {
            (Some(text), true) => return ClientError::Dbus(text),
            (Some(text), false) => warn(&text),
            (None, _) => {}
        }
    }
    ClientError::Dbus(
        "se cortó la vigilancia de las aprobaciones; el turno puede seguir en el demonio".into(),
    )
}

/// `Approve` o `Reject` de la aprobación `id`; `true` si esta respuesta la resolvió.
async fn respond(proxy: &DayanaProxy<'_>, id: u64, approve: bool) -> Result<bool, ClientError> {
    let sent = if approve {
        proxy.approve(id).await
    } else {
        proxy.reject(id).await
    };
    sent.map_err(dbus_error)
}

/// Muestra `prompt` en stderr (stdout es para la respuesta) y lee una línea del fd 0 en un hilo
/// aparte. Un fallo de lectura, o el fin de stdin, es «no».
async fn ask(prompt: String) -> bool {
    let read = tokio::task::spawn_blocking(move || -> std::io::Result<Option<String>> {
        let stdin = std::io::stdin();
        eprint!("{prompt}");
        // Después de mostrar el texto: lo tecleado antes, o mientras se escribía, no contesta
        // este aviso (SEC M3). Sin poder vaciarlo no se pregunta.
        tcflush(stdin.as_fd(), QueueSelector::IFlush)?;
        read_line_unbuffered(stdin.as_fd())
    });
    match read.await {
        Ok(Ok(Some(line))) => approves(&line),
        Ok(Ok(None)) => {
            // La pregunta no acaba en salto de línea.
            eprintln!();
            warn("stdin se cerró: se rechaza");
            false
        }
        Ok(Err(e)) => {
            warn(&format!("no se pudo leer la respuesta ({e}): se rechaza"));
            false
        }
        Err(e) => {
            warn(&format!(
                "falló la lectura de la respuesta ({e}): se rechaza"
            ));
            false
        }
    }
}

/// Nombre único del dueño de `BUS_NAME`, solo si es el `dayana` hermano y del mismo usuario.
/// Cada rechazo deja su causa en stderr; siempre se cierra por el lado seguro.
async fn verified_owner(conn: &zbus::Connection) -> Result<OwnedUniqueName, ClientError> {
    let dbus = DBusProxy::new(conn).await.map_err(dbus_error)?;
    let name = BusName::from_static_str(BUS_NAME).map_err(dbus_error)?;
    let owner = dbus.get_name_owner(name).await.map_err(fdo_error)?;
    let creds = dbus
        .get_connection_credentials(owner.as_ref().into())
        .await
        .map_err(fdo_error)?;
    let pid = creds
        .process_id()
        .ok_or(ClientError::IncompleteCredentials)?;
    let fd = creds.process_fd().map(AsFd::as_fd);
    // El pidfd fija el proceso: si su PID cambia mientras se lee `exe`, el proceso ya es otro.
    same_process(fd, pid).map_err(impostor)?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
        .map_err(|e| impostor(format!("no se pudo leer el ejecutable del PID {pid}: {e}")))?;
    same_process(fd, pid).map_err(impostor)?;
    let me = std::env::current_exe()
        .map_err(|e| ClientError::Dbus(format!("no se pudo leer el ejecutable propio: {e}")))?;
    let expected = expected_daemon(&me).ok_or_else(|| {
        impostor(format!(
            "no se deduce la ruta del demonio desde {}",
            me.display()
        ))
    })?;
    let my_uid = std::fs::metadata("/proc/self")
        .map_err(|e| ClientError::Dbus(format!("no se pudo leer el usuario propio: {e}")))?
        .uid();
    owner_is_dayana(creds.unix_user_id(), my_uid, &exe, &expected).inspect_err(|e| {
        if *e == ClientError::Impostor {
            warn(&format!(
                "el dueño es {} (uid {:?}); se esperaba {} (uid {my_uid})",
                exe.display(),
                creds.unix_user_id(),
                expected.display()
            ));
            if exe.as_os_str().as_bytes().ends_with(b" (deleted)") {
                eprintln!("dayana-ui: ¿se actualizó el binario? reinicia el demonio");
            }
        }
    })?;
    Ok(owner)
}

/// Deja la causa en stderr; el error para el usuario es siempre `Impostor`.
fn impostor(why: String) -> ClientError {
    warn(&why);
    ClientError::Impostor
}

/// Escribe en stderr una línea que puede llevar texto de fuera: rutas, errores de E/S o de zbus.
fn warn(msg: &str) {
    eprintln!("{}", stderr_line(msg));
}

/// Una ruta o un error pueden traer secuencias ANSI o marcas bidi: pasan por `strip_controls`.
fn stderr_line(msg: &str) -> String {
    format!("dayana-ui: {}", strip_controls(msg))
}

/// El `Pid:` del pidfd debe ser el PID del bus (-1 si el proceso ya terminó).
fn same_process(fd: Option<BorrowedFd<'_>>, pid: u32) -> Result<(), String> {
    match fd {
        // El pidfd es obligatorio (F2.6): sin él no se puede fijar el proceso.
        None => Err("el bus no dio el pidfd del dueño: no se puede verificar".into()),
        Some(fd) => match pidfd_pid(fd) {
            Ok(p) if u32::try_from(p) == Ok(pid) => Ok(()),
            Ok(p) => Err(format!("el pidfd del dueño apunta al PID {p}, no al {pid}")),
            Err(e) => Err(format!("no se pudo leer el pidfd del dueño: {e}")),
        },
    }
}

/// Las señales ya recibidas, sin esperar a las que no han llegado. D-Bus entrega en orden los
/// mensajes de un mismo emisor, así que las señales del turno llegan antes que la respuesta.
async fn pending(signals: &mut MessageStream) -> Vec<Signal> {
    let mut out = Vec::new();
    while let Some(signal) = poll_fn(|cx| match Pin::new(&mut *signals).poll_next(cx) {
        Poll::Ready(item) => Poll::Ready(item),
        Poll::Pending => Poll::Ready(None),
    })
    .await
    {
        let sender = signal.message().header().sender().map(|s| s.to_string());
        match (sender, signal.args()) {
            (Some(sender), Ok(args)) => out.push(Signal {
                sender,
                session: args.session,
                role: args.role.to_owned(),
                text: args.text.to_owned(),
            }),
            (None, _) => eprintln!("dayana-ui: se ignora una señal Message sin emisor"),
            (_, Err(e)) => warn(&format!("se ignora una señal Message ilegible: {e}")),
        }
    }
    out
}

fn dbus_error(e: zbus::Error) -> ClientError {
    fdo_error(fdo::Error::from(e))
}

/// Errores del demonio y del bus en español; los de `Failed` ya vienen en español del demonio.
fn fdo_error(e: fdo::Error) -> ClientError {
    match e {
        fdo::Error::NameHasNoOwner(_) | fdo::Error::ServiceUnknown(_) => ClientError::NotRunning,
        fdo::Error::AccessDenied(_) => ClientError::Dbus("Dayana rechazó la petición".into()),
        // `TimedOut`: el turno pasó de su plazo en el demonio.
        fdo::Error::Failed(msg)
        | fdo::Error::LimitsExceeded(msg)
        | fdo::Error::InvalidArgs(msg)
        | fdo::Error::TimedOut(msg) => ClientError::Dbus(msg),
        // El bus lo da si el demonio no contesta a tiempo o si se cierra antes de contestar.
        fdo::Error::NoReply(_) => ClientError::Dbus("Dayana no respondió a tiempo".into()),
        other => ClientError::Dbus(format!("error de D-Bus: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(e: ClientError) -> String {
        e.to_string()
    }

    #[test]
    fn dbus_errors_become_spanish_messages_or_not_running() {
        assert_eq!(
            fdo_error(fdo::Error::NameHasNoOwner("x".into())),
            ClientError::NotRunning
        );
        assert_eq!(
            fdo_error(fdo::Error::ServiceUnknown("x".into())),
            ClientError::NotRunning
        );
        // Así llega del proxy: `zbus::Error::FDO`.
        let denied = zbus::Error::FDO(Box::new(fdo::Error::AccessDenied("x".into())));
        assert_eq!(text(dbus_error(denied)), "Dayana rechazó la petición");
        for e in [
            fdo::Error::Failed("ningún proveedor".into()),
            fdo::Error::LimitsExceeded("ningún proveedor".into()),
            fdo::Error::InvalidArgs("ningún proveedor".into()),
            fdo::Error::TimedOut("ningún proveedor".into()),
        ] {
            assert_eq!(text(fdo_error(e)), "ningún proveedor");
        }
        assert_eq!(
            text(fdo_error(fdo::Error::NoReply("x".into()))),
            "Dayana no respondió a tiempo"
        );
        let other = text(fdo_error(fdo::Error::Timeout("tarda".into())));
        assert!(other.starts_with("error de D-Bus: "), "{other}");
        assert!(other.contains("tarda"), "{other}");
    }

    #[test]
    fn same_process_without_pidfd_is_denied() {
        assert!(same_process(None, 4242).is_err());
    }

    #[test]
    fn stderr_lines_strip_controls_and_bidi_from_paths_and_errors() {
        let exe = "/tmp/\u{1b}]0;titulo\u{7}evil\u{202E}gpj.exe\u{9b}2J";
        let line = stderr_line(&format!("el dueño es {exe}"));
        assert_eq!(line, "dayana-ui: el dueño es /tmp/]0;tituloevilgpj.exe2J");
    }
}
