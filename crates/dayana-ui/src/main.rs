//! `dayana-ui --send [--new] "<texto>"` (F1-U10, RF-08.4, RNF-04): comprueba que el dueño del
//! nombre del bus es el demonio hermano, le envía el texto e imprime la respuesta.

use std::ffi::OsString;
use std::future::poll_fn;
use std::io::Write;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::pin::Pin;
use std::process::ExitCode;
use std::task::Poll;

use dayana_common::dbus_api::{BUS_NAME, DayanaProxy, MessageStream, REPLY_TIMEOUT};
use dayana_common::proc::pidfd_pid;
use dayana_ui::{
    ClientError, Command, Signal, exit_code, expected_daemon, owner_is_dayana, parse_args,
    reply_to, strip_controls, usage,
};
use zbus::export::futures_core::Stream;
use zbus::fdo::{self, DBusProxy};
use zbus::names::{BusName, OwnedUniqueName};

fn main() -> ExitCode {
    // `args()` entra en pánico con un argumento que no es UTF-8; así es un error de uso.
    let args: Result<Vec<String>, OsString> = std::env::args_os()
        .skip(1)
        .map(OsString::into_string)
        .collect();
    let Ok(Ok(Command::Send { text, new_session })) = args.map(parse_args) else {
        eprintln!("{}", usage());
        return ExitCode::from(exit_code(&ClientError::Usage));
    };
    let result = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt.block_on(async {
            match tokio::time::timeout(REPLY_TIMEOUT, run(&text, new_session)).await {
                Ok(done) => done,
                Err(_elapsed) => Err(ClientError::Timeout),
            }
        }),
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
    let session = proxy
        .send_text(text, new_session)
        .await
        .map_err(dbus_error)?;
    let messages = pending(&mut signals).await;
    reply_to(&messages, owner.as_str(), session, text)
        .map(str::to_owned)
        .ok_or(ClientError::NoReply)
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
        // shortcut: sin pidfd del bus se verifica solo por PID (carrera de reutilización); exigirlo con el demonio en F2.
        None => Ok(()),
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
    fn stderr_lines_strip_controls_and_bidi_from_paths_and_errors() {
        let exe = "/tmp/\u{1b}]0;titulo\u{7}evil\u{202E}gpj.exe\u{9b}2J";
        let line = stderr_line(&format!("el dueño es {exe}"));
        assert_eq!(line, "dayana-ui: el dueño es /tmp/]0;tituloevilgpj.exe2J");
    }
}
