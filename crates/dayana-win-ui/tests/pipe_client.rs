#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-06b (tanda C, #34), ADR-65, RNF-04: el cliente REAL de la tubería (`PipeConnector::named`, con
//! `tokio::net::windows::named_pipe::ClientOptions` y SQOS) contra un servidor DOBLE mínimo dentro de la
//! prueba, con una tubería de verdad de `dayana-win32` (D2: sin `dayana` como dependencia). Corre en
//! Wine; lo que Wine no demuestra (SQOS efectivo, `GetNamedPipeServerProcessId` en los casos límite, la
//! DACL del arranque) lo pasa el PC con `--include-ignored`.
//!
//! CONTRATO nuevo (solo Windows, `dayana_win_ui::named_pipe`): `PipeConnector::named(name: &str)`, un
//! `PipeConnector<NamedPipeOpener>` con `with_busy_budget` y el `Connector` de siempre.

use std::future::Future;
use std::num::NonZeroU32;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL};
use dayana_common::pipe::{
    Call, CallKind, MAX_LINE, Opening, Prop, Role, ServerMsg, encode_line, parse_call,
    parse_opening,
};
use dayana_win_ui::{Connector, Event, Launch, LinkError, MessageRole, Nonce, PipeConnector};
use dayana_win32::create_pipe_pool;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::NamedPipeServer;

const NONCE: [u8; 32] = [0x42; 32];

fn pipe_name(tag: &str) -> String {
    format!(r"\\.\pipe\dayana-w06bc-{tag}-{}", std::process::id())
}

fn launch(server_pid: u32) -> Launch {
    Launch {
        nonce: Nonce::new(NONCE),
        server_pid: NonZeroU32::new(server_pid).expect("pid de prueba distinto de cero"),
    }
}

/// Crea la tubería (de `count` instancias) y ejecuta `script` con la primera ya conectada a un cliente.
/// Devuelve cuando la tubería existe, para que el cliente no llegue antes.
fn spawn_server<T, F, Fut>(name: &str, count: usize, connect: bool, script: F) -> JoinHandle<T>
where
    T: Send + 'static,
    F: FnOnce(NamedPipeServer) -> Fut + Send + 'static,
    Fut: Future<Output = T>,
{
    let name = name.to_owned();
    let (ready_tx, ready_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime del servidor doble");
        runtime.block_on(async move {
            let server = create_pipe_pool(&name, count)
                .expect("servidor doble")
                .remove(0);
            ready_tx.send(()).expect("avisar de que la tubería existe");
            if connect {
                server.connect().await.expect("conexión del cliente");
            }
            script(server).await
        })
    });
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("la tubería del servidor doble se creó");
    handle
}

/// Una línea del cliente, con plazo, sin su `\n`.
async fn line_from<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R) -> Vec<u8> {
    let mut line = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), reader.read_until(b'\n', &mut line))
        .await
        .expect("el cliente escribió a tiempo")
        .expect("leer");
    line
}

fn pending() -> ApprovalWire {
    ApprovalWire {
        id: 9,
        kind: KIND_NORMAL.to_owned(),
        title: "Borrar «niño»".to_owned(),
        detail: "Mover a la papelera: ñandú.txt".to_owned(),
        ..ApprovalWire::default()
    }
}

fn line_of(msg: &ServerMsg) -> Vec<u8> {
    encode_line(msg).expect("codificar")
}

#[test]
fn a_full_conversation_with_the_real_client() {
    let name = pipe_name("completa");
    let server = spawn_server(&name, 1, true, |server| async move {
        let (read, mut write) = tokio::io::split(server);
        let mut read = BufReader::new(read);
        let hello = line_from(&mut read).await;
        write
            .write_all(&line_of(&ServerMsg::Prop(Prop::Approval(Some(pending())))))
            .await
            .expect("Prop");
        let call = line_from(&mut read).await;
        let id = parse_call(&call[..call.len() - 1]).expect("Call").id;
        for msg in [
            ServerMsg::Reply {
                id,
                ok: true,
                error: None,
            },
            ServerMsg::Message {
                role: Role::Assistant,
                text: "Hola desde el servidor".to_owned(),
            },
        ] {
            write.write_all(&line_of(&msg)).await.expect("respuesta");
        }
        (hello, call)
    });

    let connector = PipeConnector::named(&name).with_busy_budget(Duration::from_secs(2));
    let mut link = match connector.connect(&launch(std::process::id())) {
        Ok(link) => link,
        Err(e) => panic!("la conexión debía salir: {e:?}"),
    };
    // La primera `Prop` la consume `connect`: la ventana la recoge con `take_initial_approval`.
    assert_eq!(link.take_initial_approval(), Some(pending()));
    assert_eq!(link.take_initial_approval(), None, "una sola vez");
    let id = link.send_text("hola").expect("send_text");
    assert_eq!(
        link.next_event().expect("Reply"),
        Event::Reply {
            id,
            ok: true,
            error: None
        }
    );
    assert_eq!(
        link.next_event().expect("Message"),
        Event::Message {
            role: MessageRole::Assistant,
            text: "Hola desde el servidor".to_owned()
        }
    );
    let (hello, call) = server.join().expect("el servidor doble termina");
    assert_eq!(
        parse_opening(&hello[..hello.len() - 1]).expect("Hello"),
        Opening::Hello { nonce: NONCE }
    );
    assert_eq!(
        parse_call(&call[..call.len() - 1]).expect("Call"),
        Call {
            id,
            call: CallKind::SendText {
                text: "hola".to_owned(),
                resume: None
            }
        }
    );
}

#[test]
fn a_server_with_another_pid_never_receives_a_byte() {
    let name = pipe_name("otro-pid");
    let server = spawn_server(&name, 1, true, |mut server| async move {
        // Cuenta lo que llega hasta que el cliente cierra (EOF) o pasa el plazo.
        let mut seen = 0usize;
        let mut buf = [0u8; 256];
        loop {
            match tokio::time::timeout(Duration::from_secs(5), server.read(&mut buf)).await {
                Ok(Ok(0) | Err(_)) => return (seen, false),
                Ok(Ok(n)) => seen += n,
                Err(_) => return (seen, true),
            }
        }
    });
    let connector = PipeConnector::named(&name);
    let got = connector.connect(&launch(std::process::id() + 1));
    assert!(
        matches!(got, Err(LinkError::ServerMismatch)),
        "{:?}",
        got.err()
    );
    drop(got);
    let (seen, timed_out) = server.join().expect("el servidor doble termina");
    assert!(!timed_out, "el cliente no cerró la tubería");
    assert_eq!(seen, 0, "el nonce no puede salir hacia un servidor ajeno");
}

#[test]
fn with_every_instance_busy_the_real_client_gives_busy_after_the_budget() {
    let name = pipe_name("ocupada");
    let (done_tx, done_rx) = mpsc::channel::<()>();
    // Una sola instancia, tomada por otro cliente (sin `connect`: ya está ocupada al abrirla).
    let server = spawn_server(&name, 1, false, |server| async move {
        // La instancia tiene que seguir viva: sin instancias, el nombre desaparece.
        let _keep = server;
        done_rx.recv_timeout(Duration::from_secs(30)).ok();
    });
    let blocker = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .access_mode(0x0012_0083)
            .open(&name)
            .expect("el cliente que ocupa la instancia")
    };
    let connector = PipeConnector::named(&name).with_busy_budget(Duration::from_millis(300));
    let started = Instant::now();
    let got = connector.connect(&launch(std::process::id()));
    assert!(matches!(got, Err(LinkError::Busy)), "{:?}", got.err());
    assert!(
        started.elapsed() >= Duration::from_millis(250),
        "esperó poco"
    );
    assert!(started.elapsed() < Duration::from_secs(10), "esperó de más");
    drop(blocker);
    done_tx.send(()).expect("terminar el servidor doble");
    server.join().expect("el servidor doble termina");
}

#[test]
fn open_window_writes_one_line_and_reads_nothing() {
    let name = pipe_name("inicio");
    let server = spawn_server(&name, 1, true, |server| async move {
        let mut read = BufReader::new(server);
        let first = line_from(&mut read).await;
        // Tras la línea no hay nada más: el cliente cierra sin escribir.
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), read.read_to_end(&mut rest))
            .await
            .expect("el cliente cerró")
            .expect("leer el resto");
        (first, rest)
    });
    let connector = PipeConnector::named(&name);
    connector.open_window().expect("open_window");
    let (first, rest) = server.join().expect("el servidor doble termina");
    assert_eq!(first, b"\"open_window\"\n");
    assert!(rest.is_empty(), "después de OpenWindow no se escribe nada");
}

#[test]
fn a_line_over_the_limit_is_a_protocol_error_and_nothing_hangs() {
    let name = pipe_name("larga");
    let server = spawn_server(&name, 1, true, |server| async move {
        let (read, mut write) = tokio::io::split(server);
        let mut read = BufReader::new(read);
        let _hello = line_from(&mut read).await;
        write
            .write_all(&line_of(&ServerMsg::Prop(Prop::Approval(None))))
            .await
            .expect("Prop");
        // Tres veces el tope y sin salto de línea; si el cliente cierra, las escrituras fallan y basta.
        let chunk = vec![b'a'; 64 * 1024];
        for _ in 0..(3 * MAX_LINE / chunk.len()) {
            if write.write_all(&chunk).await.is_err() {
                break;
            }
        }
    });
    let connector = PipeConnector::named(&name);
    let mut link = match connector.connect(&launch(std::process::id())) {
        Ok(link) => link,
        Err(e) => panic!("la conexión debía salir: {e:?}"),
    };
    let started = Instant::now();
    assert_eq!(
        link.next_event().expect_err("línea larga"),
        LinkError::Protocol
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(link.send_text("x").expect_err("cerrado"), LinkError::Closed);
    drop(link);
    server.join().expect("el servidor doble termina");
}

/// El borde del tope en la tubería real: una línea de `MAX_LINE` bytes más su `\n` se acepta; con un byte
/// de más y sin `\n` es un error de protocolo. Sin el tope, o con uno mal contado, falla una de las dos.
#[test]
fn the_line_limit_is_exact_on_the_real_pipe() {
    // Un `Message` cuya línea mide exactamente `MAX_LINE` bytes sin el `\n`.
    let message = |text: String| {
        line_of(&ServerMsg::Message {
            role: Role::Assistant,
            text,
        })
    };
    let overhead = message(String::new()).len();
    let exact = message("a".repeat(MAX_LINE + 1 - overhead));
    assert_eq!(exact.len(), MAX_LINE + 1, "MAX_LINE bytes y el `\\n`");
    let expected_text = "a".repeat(MAX_LINE + 1 - overhead);

    let name = pipe_name("borde-ok");
    let server = spawn_server(&name, 1, true, |server| async move {
        let (read, mut write) = tokio::io::split(server);
        let mut read = BufReader::new(read);
        let _hello = line_from(&mut read).await;
        write
            .write_all(&line_of(&ServerMsg::Prop(Prop::Approval(None))))
            .await
            .expect("Prop");
        write.write_all(&exact).await.expect("la línea del tope");
        // Sigue abierta hasta que el cliente cierra: no se confunde con un cierre.
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), read.read_to_end(&mut rest))
            .await
            .ok();
    });
    let connector = PipeConnector::named(&name).with_busy_budget(Duration::from_secs(2));
    let mut link = match connector.connect(&launch(std::process::id())) {
        Ok(link) => link,
        Err(e) => panic!("la conexión debía salir: {e:?}"),
    };
    assert_eq!(
        link.next_event().expect("la línea de MAX_LINE bytes cabe"),
        Event::Message {
            role: MessageRole::Assistant,
            text: expected_text
        }
    );
    drop(link);
    server.join().expect("el servidor doble termina");

    let name = pipe_name("borde-largo");
    let server = spawn_server(&name, 1, true, |server| async move {
        let (read, mut write) = tokio::io::split(server);
        let mut read = BufReader::new(read);
        let _hello = line_from(&mut read).await;
        write
            .write_all(&line_of(&ServerMsg::Prop(Prop::Approval(None))))
            .await
            .expect("Prop");
        // `MAX_LINE + 1` bytes y ningún `\n`.
        write
            .write_all(&vec![b'a'; MAX_LINE + 1])
            .await
            .expect("la línea que no cabe");
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), read.read_to_end(&mut rest))
            .await
            .ok();
    });
    let connector = PipeConnector::named(&name).with_busy_budget(Duration::from_secs(2));
    let mut link = match connector.connect(&launch(std::process::id())) {
        Ok(link) => link,
        Err(e) => panic!("la conexión debía salir: {e:?}"),
    };
    assert_eq!(
        link.next_event().expect_err("un byte de más"),
        LinkError::Protocol
    );
    drop(link);
    server.join().expect("el servidor doble termina");
}

/// Por `reader()` llegan todos los eventos a la ventana: el clon comparte `pending` y `closed` con el
/// enlace original, y escribir nunca espera a una lectura bloqueada en el otro hilo (si no, la interfaz
/// se congelaría). Varias vueltas en la misma conexión: las lecturas reales se repiten.
#[test]
fn the_reader_shares_state_and_calls_never_wait_for_events() {
    const ROUNDS: usize = 3;
    let name = pipe_name("lector");
    let server = spawn_server(&name, 1, true, |server| async move {
        let (read, mut write) = tokio::io::split(server);
        let mut read = BufReader::new(read);
        let _hello = line_from(&mut read).await;
        write
            .write_all(&line_of(&ServerMsg::Prop(Prop::Approval(None))))
            .await
            .expect("Prop");
        for _ in 0..ROUNDS {
            let call = line_from(&mut read).await;
            let id = parse_call(&call[..call.len() - 1]).expect("Call").id;
            write
                .write_all(&line_of(&ServerMsg::Reply {
                    id,
                    ok: true,
                    error: None,
                }))
                .await
                .expect("Reply");
        }
        // Al terminar se sueltan las dos mitades: el servidor cierra la tubería.
    });

    let connector = PipeConnector::named(&name).with_busy_budget(Duration::from_secs(2));
    let mut link = match connector.connect(&launch(std::process::id())) {
        Ok(link) => link,
        Err(e) => panic!("la conexión debía salir: {e:?}"),
    };
    let mut reader = link.reader().expect("la tubería real se puede clonar");
    let (events_tx, events_rx) = mpsc::channel();
    // Bloqueado en `next_event` desde antes de la primera llamada y hasta el cierre.
    let reading = std::thread::spawn(move || {
        loop {
            let got = reader.next_event();
            let stop = got.is_err();
            if events_tx.send(got).is_err() || stop {
                break;
            }
        }
    });

    for round in 0..ROUNDS {
        let started = Instant::now();
        let id = link.send_text("hola").expect("send_text");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "la ronda {round}: escribir esperó a la lectura"
        );
        let event = events_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("el lector recibió el Reply a tiempo");
        assert_eq!(
            event.expect("evento"),
            Event::Reply {
                id,
                ok: true,
                error: None
            },
            "la ronda {round}: el lector no conoce el id del enlace original"
        );
    }
    // El servidor cierra: el lector da cierre y el enlace original también (`closed` compartido).
    let end = events_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("el lector vio el cierre a tiempo");
    assert_eq!(end.expect_err("cierre"), LinkError::Closed);
    assert_eq!(link.send_text("x").expect_err("cerrado"), LinkError::Closed);
    reading.join().expect("el hilo del lector termina");
    server.join().expect("el servidor doble termina");
}

/// El punto de ADR-65 que ni Wine ni un doble pueden dar: el demonio de verdad, la ventana de verdad, el
/// *nonce* por el *handle* y el PID por argv. Se pasa en el PC: `DAYANA_E2E_DIR` es la carpeta con
/// `dayana.exe` y `dayana-win-ui.exe` compilados con la tanda C.
///
/// Alcance (shortcut: sin mirar la ventana, que es de la tanda B): el demonio arranca, el acceso directo
/// de Inicio (`--window` a secas) termina bien y el demonio sigue vivo. Quien prueba comprueba a mano que
/// el hijo que lanzó el demonio se conectó (`tasklist`) y lo cierra.
#[test]
// Prueba manual del PC: el demonio que lanza se cierra aquí mismo con `kill`; no hay `reaper` en este crate.
#[allow(clippy::disallowed_methods)]
#[ignore = "necesita el demonio y la ventana reales: se pasa en el PC con DAYANA_E2E_DIR (#34)"]
fn the_start_menu_launch_reaches_the_real_daemon() {
    let dir = std::path::PathBuf::from(std::env::var("DAYANA_E2E_DIR").expect("DAYANA_E2E_DIR"));
    let mut daemon = std::process::Command::new(dir.join("dayana.exe"))
        .arg("--pipe")
        .stdin(std::process::Stdio::null())
        .spawn()
        .expect("lanzar el demonio");
    // Espera a que exista la tubería: el cliente real con `Busy`/`Closed` no sirve de sonda, se
    // reintenta la apertura con el nombre real del usuario.
    let sid = dayana_win32::current_user_sid().expect("SID");
    let name = dayana_common::pipe::pipe_name(&sid);
    let deadline = Instant::now() + Duration::from_secs(15);
    while std::fs::metadata(&name).is_err() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    let status = std::process::Command::new(dir.join("dayana-win-ui.exe"))
        .arg("--window")
        .status()
        .expect("lanzar la ventana desde Inicio");
    let alive = daemon.try_wait().expect("estado del demonio").is_none();
    daemon
        .kill()
        .expect("cerrar el demonio que lanzó la prueba");
    assert!(
        status.success(),
        "el acceso directo de Inicio falló: {status:?}"
    );
    assert!(alive, "el demonio murió");
}
