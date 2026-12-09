//! W-05 (#32, RNF-04, ADR-64 M1 y M11, ADR-65 y A1), fase RED: la tubería con nombre de Windows.
//! Corren en Wine (G1-Wine). Wine NO prueba la seguridad de verdad (ACL, herencia exacta de
//! *handles*): eso se comprueba en el PC (G3-E1, puntos S1 a S4).
//!
//! FIRMAS que la implementación tiene que ofrecer (todas `pub` en `dayana_win32`):
//!   pub fn random_bytes<const N: usize>() -> io::Result<[u8; N]>          // BCryptGenRandom
//!   pub fn pipe_server_sddl(user_sid: &str) -> String                     // pura
//!   pub fn create_pipe_pool(name: &str, count: usize) -> io::Result<Vec<NamedPipeServer>>
//!       // `count` instancias (>= 1), `reject_remote_clients(true)`; la primera con
//!       // `first_pipe_instance(true)` (si otro ya tiene ese nombre, `Err`). Al volver, la DACL de la tubería
//!       // es la de `pipe_server_sddl(current_user_sid()?)` y ninguna instancia más se puede crear (G2-A2).
//!   pub fn pipe_dacl_sddl(server: &NamedPipeServer) -> io::Result<String> // `GetSecurityInfo` (DACL)
//!   pub fn process_creation_time(process: impl AsHandle) -> io::Result<u64>   // `GetProcessTimes`
//!   pub fn same_image(a: &Path, b: &Path) -> bool   // `CompareStringOrdinal(…, TRUE)`; NUL o vacío -> false
//!   pub fn nonce_pipe() -> io::Result<(OwnedHandle, File)>
//!       // tubería anónima: (lectura, heredable solo si va en la lista de `spawn_child`; escritura, no
//!       // heredable). El nonce se escribe DESPUÉS de lanzar el hijo, cuando ya se sabe su PID
//!   pub struct Child { handle: OwnedHandle, pid: u32, creation_time: u64 }  // con `handle()`, `pid()` y `creation_time()`
//!   impl Child { pub fn wait(&self, timeout: Duration) -> io::Result<u32> }   // como `RestrictedChild::wait`
//!   pub fn spawn_child(exe: &Path, args: &[OsString], inherit: &[BorrowedHandle<'_>]) -> io::Result<Child>
//!       // `CreateProcessW` con `PROC_THREAD_ATTRIBUTE_HANDLE_LIST` (M11): el hijo hereda SOLO esos
//!       // *handles*; sin token restringido; `exe` absoluta (`InvalidInput` si no); los argumentos
//!       // se citan para que el hijo reciba exactamente cada uno.

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, IntoRawHandle};
use std::path::Path;
use std::time::Duration;

use tokio::net::windows::named_pipe::NamedPipeServer;
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::GetProcessId;

use crate::{
    MARKER_SID, create_pipe_pool, current_user_sid, disconnect_pipe, inherited_pipe, nonce_pipe,
    open_pipe_client, pipe_client_exe, pipe_dacl_sddl, pipe_server_pid, pipe_server_sddl,
    process_creation_time, process_id, random_bytes, same_image, spawn_child,
};

/// Un conjunto de una sola instancia.
fn one(name: &str) -> NamedPipeServer {
    create_pipe_pool(name, 1).expect("servidor").remove(0)
}

fn pipe_name(tag: &str) -> String {
    format!(r"\\.\pipe\dayana-w05-{tag}-{}", std::process::id())
}

// ---- random_bytes ----

#[test]
fn random_bytes_gives_the_requested_length_and_different_values() {
    let a = random_bytes::<32>().expect("BCryptGenRandom");
    let b = random_bytes::<32>().expect("BCryptGenRandom");
    assert_eq!(a.len(), 32);
    assert_ne!(a, b, "dos llamadas no pueden dar lo mismo");
    assert_ne!(a, [0u8; 32]);
    let short = random_bytes::<16>().expect("BCryptGenRandom");
    assert_eq!(short.len(), 16);
}

// ---- pipe_server_sddl y la DACL de la tubería ----

#[test]
fn the_pipe_sddl_is_exactly_the_one_of_adr_65() {
    assert_eq!(
        pipe_server_sddl("S-1-5-21-1-2-3-1001"),
        "D:P(D;;GA;;;S-1-5-21-3258657775-2065002515-2093347753-1000)(A;;0x00120083;;;S-1-5-21-1-2-3-1001)(A;;;;;OW)"
    );
    // Y con el marcador y el SID reales, sin SYSTEM, administradores, todos ni usuarios.
    let sid = current_user_sid().expect("SID");
    let sddl = pipe_server_sddl(&sid);
    assert_eq!(
        sddl,
        format!("D:P(D;;GA;;;{MARKER_SID})(A;;0x00120083;;;{sid})(A;;;;;OW)")
    );
    for other in [";;;SY)", ";;;BA)", ";;;WD)", ";;;BU)", ";;;AU)", ";;;IU)"] {
        assert!(!sddl.contains(other), "{other}: {sddl}");
    }
    // A1: la máscara concedida no lleva FILE_CREATE_PIPE_INSTANCE (0x4): nadie más crea instancias.
    assert_eq!(0x0012_0083_u32 & 0x4, 0);
}

#[tokio::test]
#[ignore = "Wine 10 no aplica FILE_FLAG_FIRST_PIPE_INSTANCE (deja crear una segunda primera instancia); se comprueba en el PC (#32, G2-A2)"]
async fn a_second_pool_with_the_same_name_does_not_start() {
    let name = pipe_name("primera");
    let _first = create_pipe_pool(&name, 2).expect("el primer conjunto");
    assert!(
        create_pipe_pool(&name, 1).is_err(),
        "con el nombre ya cogido, la primera instancia no arranca"
    );
}

/// G2-A2: cerrada la DACL, ninguna instancia más se puede crear, ni siquiera el propio demonio: la
/// máscara concedida no lleva `FILE_CREATE_PIPE_INSTANCE`. Por eso las instancias se crean todas antes.
#[tokio::test]
#[ignore = "Wine 10 no comprueba FILE_CREATE_PIPE_INSTANCE contra la DACL; se comprueba en el PC (#32, G2-A2)"]
async fn once_sealed_nobody_can_create_another_instance() {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = pipe_name("cerrada");
    let _pool = create_pipe_pool(&name, 2).expect("conjunto");
    let err = ServerOptions::new()
        .first_pipe_instance(false)
        .create(&name)
        .expect_err("una instancia más con la DACL cerrada");
    assert_eq!(err.raw_os_error(), Some(5), "ERROR_ACCESS_DENIED: {err}");
}

/// Quien se adelanta y ocupa el nombre (suplantación): el demonio no arranca.
#[tokio::test]
#[ignore = "Wine 10 no aplica FILE_FLAG_FIRST_PIPE_INSTANCE (deja crear una segunda primera instancia); se comprueba en el PC (G3-E1, S1)"]
async fn a_name_squatted_by_someone_else_stops_the_first_instance() {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = pipe_name("ocupada");
    let _squatter = ServerOptions::new().create(&name).expect("el impostor");
    assert!(create_pipe_pool(&name, 1).is_err());
}

#[test]
fn an_empty_pool_is_refused() {
    let err = create_pipe_pool(&pipe_name("vacia"), 0).expect_err("0 instancias");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
}

/// Un cliente como el real (`std::fs`), con exactamente los derechos que concede la DACL.
fn open_client(name: &str) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .access_mode(0x0012_0083)
        .open(name)
}

/// Con las 8 instancias ocupadas, el cliente número 9 recibe `ERROR_PIPE_BUSY` (lo pone el sistema).
#[tokio::test]
async fn the_ninth_client_gets_pipe_busy_with_eight_instances() {
    let name = pipe_name("ocho");
    let _pool = create_pipe_pool(&name, 8).expect("conjunto de 8");
    let clients: Vec<File> = (0..8)
        .map(|n| open_client(&name).unwrap_or_else(|e| panic!("el cliente {}: {e}", n + 1)))
        .collect();
    let err = open_client(&name).expect_err("el noveno");
    assert_eq!(err.raw_os_error(), Some(231), "ERROR_PIPE_BUSY: {err}");
    drop(clients);
}

/// Las instancias se reutilizan: tras `disconnect` y un nuevo `connect`, las 8 aceptan a otros 8 clientes,
/// y el 9.º sigue recibiendo `ERROR_PIPE_BUSY`. (Una instancia desconectada no escucha hasta el `connect`.)
#[tokio::test]
async fn the_instances_are_reused_after_disconnect() {
    let name = pipe_name("reuso");
    let mut pool = create_pipe_pool(&name, 8).expect("conjunto de 8");
    for round in 0..2 {
        let accepting: Vec<_> = pool
            .drain(..)
            .map(|server| {
                tokio::spawn(async move {
                    server.connect().await.expect("connect");
                    server
                })
            })
            .collect();
        // Que cada tarea llegue a su `connect` antes de abrir los clientes.
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        let clients: Vec<File> = (0..8)
            .map(|n| {
                open_client(&name)
                    .unwrap_or_else(|e| panic!("ronda {round}, cliente {}: {e}", n + 1))
            })
            .collect();
        let err = open_client(&name).expect_err("el noveno");
        assert_eq!(err.raw_os_error(), Some(231), "ERROR_PIPE_BUSY: {err}");
        for task in accepting {
            pool.push(task.await.expect("la tarea de connect"));
        }
        drop(clients);
        for server in &pool {
            server.disconnect().expect("disconnect");
        }
    }
}

/// G2-A2: la DACL final es protegida (`SetSecurityInfo` con `PROTECTED_DACL_SECURITY_INFORMATION`).
#[tokio::test]
#[ignore = "Wine 10 no guarda el bit de DACL protegida con SetSecurityInfo; se comprueba en el PC (#32, G2-A2)"]
async fn the_sealed_dacl_is_protected() {
    let name = pipe_name("protegida");
    let pool = create_pipe_pool(&name, 2).expect("conjunto");
    let sddl = pipe_dacl_sddl(&pool[0]).expect("leer la DACL");
    assert!(sddl.starts_with("D:P"), "DACL protegida: {sddl}");
}

#[tokio::test]
async fn a_client_that_connects_is_seen_as_this_executable() {
    use std::os::windows::fs::OpenOptionsExt;
    let name = pipe_name("cliente");
    let server = one(&name);
    // Exactamente los derechos que concede la DACL (A1): leer y escribir datos, atributos y esperar.
    let _client = std::fs::OpenOptions::new()
        .access_mode(0x0012_0083)
        .open(&name)
        .expect("el cliente con los derechos de la DACL");
    let (_process, exe) = pipe_client_exe(&server).expect("pipe_client_exe");
    let me = crate::final_path(&std::env::current_exe().expect("current_exe")).expect("final_path");
    assert!(same_image(&exe, &me), "{exe:?} no es esta imagen: {me:?}");
}

/// Nota «De W-03» (SEC): la DACL de la tubería se lee de vuelta. Si Wine no guarda las DACL de las
/// tuberías, `gan-generator` la marca con `#[ignore = "Wine no guarda DACL; se comprueba en el PC
/// (G3-E1)"]` y dice por qué en el informe; no se quita la prueba.
#[tokio::test]
async fn the_pipe_dacl_read_back_denies_the_marker_and_grants_only_the_user() {
    let name = pipe_name("dacl");
    let pool = create_pipe_pool(&name, 3).expect("conjunto");
    let sid = current_user_sid().expect("SID");
    // La DACL es de la tubería: la ven igual la primera y la última instancia, ya cerrada (G2-A2).
    for server in [&pool[0], &pool[2]] {
        let sddl = pipe_dacl_sddl(server).expect("leer la DACL");
        // `GA` puede volver traducido a `FA` (FILE_ALL_ACCESS): lo que importa es la denegación del marcador.
        assert!(
            sddl.contains(&format!("(D;;GA;;;{MARKER_SID})"))
                || sddl.contains(&format!("(D;;FA;;;{MARKER_SID})")),
            "falta la denegación del marcador: {sddl}"
        );
        assert!(
            sddl.contains(&format!("(A;;0x120083;;;{sid})")),
            "falta la concesión exacta al usuario: {sddl}"
        );
        // La DACL de arranque (todo al usuario, con `FILE_CREATE_PIPE_INSTANCE`) ya no está.
        for boot in ["GA", "FA"] {
            assert!(
                !sddl.contains(&format!("(A;;{boot};;;{sid})")),
                "sigue la DACL de arranque: {sddl}"
            );
        }
        for other in [";;;SY)", ";;;BA)", ";;;WD)", ";;;BU)"] {
            assert!(!sddl.contains(other), "{other}: {sddl}");
        }
    }
}

// ---- process_creation_time y same_image ----

#[test]
fn same_image_compares_paths_ignoring_case_and_nothing_else() {
    let same = |a: &str, b: &str| same_image(Path::new(a), Path::new(b));
    assert!(same("C:\\A\\x.exe", "c:\\a\\X.EXE"));
    assert!(same("C:\\Ñandú\\x.exe", "c:\\ñandú\\X.EXE"));
    assert!(!same("C:\\A\\x.exe", "C:\\B\\x.exe"));
    assert!(!same("C:\\A\\x.exe", "C:\\A\\x.exe.bak"));
    assert!(!same("C:\\A\\x.exe", "C:\\A\\y.exe"));
    // Falla cerrado: un NUL o una ruta vacía nunca es «la misma imagen».
    assert!(!same("C:\\A\\x.exe\0", "C:\\A\\x.exe"));
    assert!(!same("C:\\A\\x\0.exe", "C:\\A\\x\0.exe"));
    assert!(!same("", ""));
}

// ---- nonce_pipe y spawn_child (M11) ----

const CHILD_TEST: &str = "pipe_tests::child_probe_inherited_nonce";
// Sin `--` delante: libtest rechazaría una opción que no conoce; así es un filtro más.
const CHILD_MARK: &str = "w05-child-probe";
const CHILD_NONCE: [u8; 32] = [0x5A; 32];
const QUOTED_ARG: &str = r#"espacio y "comillas" dentro"#;
const BACKSLASH_ARG: &str = r"termina en barra\";

/// El otro lado de `spawn_child_hands_the_nonce_only_through_the_listed_handle`: el binario de
/// pruebas se relanza a sí mismo con este test, el marcador y dos números de *handle*. Lanzado a
/// secas (sin marcador) no hace nada.
#[test]
fn child_probe_inherited_nonce() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a == CHILD_MARK) {
        return;
    }
    let numbers: Vec<usize> = args.iter().filter_map(|a| a.parse().ok()).collect();
    let [listed, unlisted] = numbers[..] else {
        panic!("se esperaban dos números de handle: {args:?}");
    };
    // Cada argumento llega entero, con sus espacios, comillas y barras.
    assert!(args.iter().any(|a| a == QUOTED_ARG), "{args:?}");
    assert!(args.iter().any(|a| a == BACKSLASH_ARG), "{args:?}");

    // SAFETY: el padre dejó heredar este handle (está en su lista) y pasó su número; aquí es el único
    // dueño y `File` lo cierra al soltarse.
    let mut file = unsafe { File::from_raw_handle(listed as *mut c_void) };
    let mut got = [0u8; 32];
    file.read_exact(&mut got)
        .expect("el hijo lee el nonce por el handle heredado");
    assert_eq!(got, CHILD_NONCE);
    let mut rest = Vec::new();
    file.read_to_end(&mut rest).expect("EOF");
    assert!(rest.is_empty(), "el padre cerró el extremo de escritura");

    // El otro handle (heredable en el padre, pero fuera de la lista) no llegó: ni es una tubería con
    // los 32 bytes sin leer del padre.
    let raw = unlisted as *mut c_void;
    // SAFETY: `GetFileType` solo consulta el número de handle; con uno no válido da `FILE_TYPE_UNKNOWN`.
    let kind = unsafe { GetFileType(raw) };
    let mut available = 0u32;
    // SAFETY: `available` es de salida; los demás punteros son opcionales (nulos); con un handle que no
    // es una tubería la llamada falla sin tocar memoria.
    let peeked = unsafe {
        PeekNamedPipe(
            raw,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    assert!(
        !(kind == FILE_TYPE_PIPE && peeked != 0 && available == 32),
        "el nonce de otro hijo se heredó: la lista de handles no se aplicó (M11)"
    );
}

#[test]
fn nonce_pipe_holds_exactly_the_nonce_and_then_ends() {
    let (read, mut write) = nonce_pipe().expect("nonce_pipe");
    write.write_all(&CHILD_NONCE).expect("escribir el nonce");
    drop(write);
    let mut file = File::from(read);
    let mut got = [0u8; 32];
    file.read_exact(&mut got).expect("32 bytes");
    assert_eq!(got, CHILD_NONCE);
    let mut rest = Vec::new();
    file.read_to_end(&mut rest).expect("EOF");
    assert!(rest.is_empty());
}

#[test]
fn spawn_child_hands_the_nonce_only_through_the_listed_handle() {
    let exe = std::env::current_exe().expect("current_exe");
    let (listed, mut listed_write) = nonce_pipe().expect("nonce_pipe");
    // Heredable y con sus 32 bytes, pero fuera de la lista: el hijo no puede recibirlo (M11).
    let (unlisted, mut unlisted_write) = nonce_pipe().expect("otro nonce_pipe");
    unlisted_write.write_all(&[0x77; 32]).expect("nonce ajeno");
    let args: Vec<OsString> = [
        CHILD_TEST,
        "--exact",
        CHILD_MARK,
        &(listed.as_raw_handle() as usize).to_string(),
        &(unlisted.as_raw_handle() as usize).to_string(),
        QUOTED_ARG,
        BACKSLASH_ARG,
    ]
    .iter()
    .map(OsString::from)
    .collect();
    let child = spawn_child(&exe, &args, &[listed.as_handle()]).expect("spawn_child");
    // El flujo real: el padre suelta su lectura y escribe el nonce ya con el hijo lanzado.
    drop(listed);
    listed_write
        .write_all(&CHILD_NONCE)
        .expect("escribir el nonce");
    drop(listed_write);
    let code = child
        .wait(Duration::from_secs(60))
        .expect("el hijo termina");
    assert_eq!(
        code, 0,
        "el hijo no leyó el nonce por el handle (código {code})"
    );
    drop((unlisted, unlisted_write));
}

#[test]
fn the_child_reports_its_pid_and_creation_time() {
    let exe = std::env::current_exe().expect("current_exe");
    // `--list` imprime los tests y sale: un hijo corto y sin efectos.
    let args = [OsString::from("--list")];
    let child = spawn_child(&exe, &args, &[]).expect("spawn_child");
    assert_ne!(child.pid(), 0);
    assert_ne!(child.pid(), std::process::id());
    // SAFETY: `handle` es el handle del proceso hijo, abierto por `spawn_child` y vivo mientras `child` exista.
    let pid = unsafe { GetProcessId(child.handle().as_raw_handle()) };
    assert_eq!(child.pid(), pid, "el PID es el del handle");
    let first = process_creation_time(child.handle()).expect("hora de creación");
    assert_ne!(first, 0);
    assert_eq!(
        child.creation_time(),
        first,
        "lo que da spawn_child es lo del handle"
    );
    assert_eq!(child.wait(Duration::from_secs(60)).expect("termina"), 0);
    // Estable también con el proceso ya terminado.
    assert_eq!(
        process_creation_time(child.handle()).expect("de nuevo"),
        first
    );
}

#[test]
fn spawn_child_refuses_a_relative_or_missing_exe() {
    let args: [OsString; 0] = [];
    let relative = spawn_child(Path::new("dayana-win-ui.exe"), &args, &[]);
    assert_eq!(
        relative.expect_err("ruta relativa").kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert!(spawn_child(Path::new(r"C:\no\existe\nada.exe"), &args, &[]).is_err());
}

#[test]
fn process_id_is_the_one_of_the_handle_and_matches_what_spawn_child_reports() {
    let exe = std::env::current_exe().expect("current_exe");
    let args = [OsString::from("--list")];
    let child = spawn_child(&exe, &args, &[]).expect("spawn_child");
    assert_eq!(
        process_id(child.handle()).expect("GetProcessId"),
        child.pid()
    );
    assert_eq!(child.wait(Duration::from_secs(60)).expect("termina"), 0);
}

// ---- #84: tope de instancias y desconexión ----

/// #84: `.max_instances(count)` cierra la ventana del arranque. Con el conjunto de 2 hecho, ninguna
/// instancia más cabe, tenga la DACL que tenga. (Wine no mira la DACL, así que aquí solo habla el tope;
/// en el PC la DACL cerrada ya da 5 antes, y el tope vale para la ventana del arranque.)
#[tokio::test]
async fn once_the_pool_is_full_no_third_instance_fits() {
    use tokio::net::windows::named_pipe::ServerOptions;
    let name = pipe_name("tope");
    let _pool = create_pipe_pool(&name, 2).expect("conjunto de 2");
    let err = ServerOptions::new()
        .first_pipe_instance(false)
        .max_instances(2)
        .create(&name)
        .expect_err("una tercera instancia con el conjunto lleno");
    // Comprobado: Wine da 231 (tope) y en el PC con Windows real da 5 (la DACL cerrada corta antes).
    assert!(
        matches!(err.raw_os_error(), Some(231 | 5)),
        "max_instances(2) con el conjunto lleno: {err}"
    );
    let err254 = ServerOptions::new()
        .first_pipe_instance(false)
        .max_instances(254)
        .create(&name)
        .expect_err("otra instancia con el conjunto lleno");
    assert!(
        matches!(err254.raw_os_error(), Some(231 | 5)),
        "max_instances(254): {err254}"
    );
}

/// `tokio` entra en pánico con más de 254 instancias: un conjunto así es un error, no un pánico.
#[tokio::test]
async fn a_pool_over_the_system_limit_is_refused_instead_of_panicking() {
    // (Sin `expect_err`: si saliera `Ok`, imprimiría 255 instancias.)
    let Err(err) = create_pipe_pool(&pipe_name("grande"), 255) else {
        panic!("255 instancias: tokio solo admite 254 y entra en pánico");
    };
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{err}");
}

/// #84: una instancia en escucha, sin cliente, se desconecta sin error (233 = éxito). Una instancia
/// recién creada ya escucha, sin `connect`.
#[tokio::test]
async fn disconnecting_a_listening_instance_without_a_client_is_ok() {
    let name = pipe_name("sin-cliente");
    let pool = create_pipe_pool(&name, 1).expect("conjunto");
    disconnect_pipe(&pool[0]).expect("sin cliente no es un error");
}

/// Con cliente, `disconnect_pipe` hace lo de siempre y la instancia se puede volver a conectar.
#[tokio::test]
async fn disconnecting_a_connected_instance_lets_it_accept_again() {
    let name = pipe_name("con-cliente");
    let pool = create_pipe_pool(&name, 1).expect("conjunto");
    let first = open_client(&name).expect("cliente 1");
    pool[0].connect().await.expect("connect");
    disconnect_pipe(&pool[0]).expect("desconectar");
    drop(first);
    // Una desconexión repetida sobre la misma instancia ya sin cliente tampoco falla.
    disconnect_pipe(&pool[0]).expect("sin cliente no es un error");
}

/// `disconnect` crudo sobre una instancia en escucha, sin cliente: en Windows real da éxito (visto en el
/// PC); Wine da 536 (`ERROR_PIPE_LISTENING`) y una segunda desconexión da 233. Cualquiera de los tres
/// vale en crudo, y `disconnect_pipe` tiene que dar siempre `Ok`.
#[tokio::test]
async fn a_listening_instance_disconnects_ok_raw_or_wrapped() {
    let name = pipe_name("raw-escucha");
    let pool = create_pipe_pool(&name, 1).expect("conjunto");
    match pool[0].disconnect() {
        Ok(()) => {}
        Err(e) => assert!(
            matches!(e.raw_os_error(), Some(233 | 536)),
            "en crudo: éxito, 233 o 536; salió {e}"
        ),
    }
    disconnect_pipe(&pool[0]).expect("el envoltorio da Ok");
}

// ---- W-06b C (#34): pipe_server_pid y inherited_pipe ----
//
// FIRMAS que la implementación ofrece (todo el `unsafe` va en `lib.rs`, ADR-72):
//   pub fn pipe_server_pid(pipe: &impl AsRawHandle) -> io::Result<u32>   // GetNamedPipeServerProcessId
//   pub fn inherited_pipe(handle: usize) -> io::Result<File>
//       // GetFileType == FILE_TYPE_PIPE; el handle se cierra al soltar el File, o ya si no es una tubería.
//       // Los 32 bytes exactos y el plazo los pone `dayana_win_ui::read_nonce`.
// Las dos siguen la documentación de Microsoft: `GetNamedPipeServerProcessId` no pide tamaños. Wine no
// demuestra los casos límite (lección del 2026-12-04): se pasan en el PC con `--include-ignored`.

#[tokio::test]
#[ignore = "los casos límite de GetNamedPipeServerProcessId se comprueban en el PC (#34)"]
async fn pipe_server_pid_is_the_real_server_pid_and_refuses_what_is_not_a_pipe() {
    let name = pipe_name("pidserver");
    let _server = one(&name);
    let client = open_client(&name).expect("cliente");
    // El servidor es este mismo proceso.
    assert_eq!(pipe_server_pid(&client).expect("PID"), std::process::id());
    // Un archivo corriente no es una tubería: error, no 0 ni pánico.
    let file = File::open(std::env::current_exe().expect("current_exe")).expect("abrir el exe");
    assert!(pipe_server_pid(&file).is_err());
}

const NONCE_CHILD_TEST: &str = "pipe_tests::child_probe_inherited_pipe";
const NONCE_CHILD_MARK: &str = "w06bc-child-probe";

/// El otro lado de `inherited_pipe_gives_the_nonce_to_a_real_child`: el binario de pruebas se
/// relanza con este test, el marcador y el número del *handle*. Lanzado a secas no hace nada.
#[test]
fn child_probe_inherited_pipe() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|a| a == NONCE_CHILD_MARK) {
        return;
    }
    let handle: usize = args
        .iter()
        .find_map(|a| a.parse().ok())
        .expect("el número del handle");
    let mut file = inherited_pipe(handle).expect("el hijo toma el handle heredado");
    let mut got = Vec::new();
    file.read_to_end(&mut got)
        .expect("el hijo lee hasta el final");
    assert_eq!(got, CHILD_NONCE);
}

#[test]
#[ignore = "la herencia estricta de handles se comprueba en el PC (#34)"]
fn inherited_pipe_gives_the_nonce_to_a_real_child() {
    let exe = std::env::current_exe().expect("current_exe");
    let (listed, mut write) = nonce_pipe().expect("nonce_pipe");
    let args: Vec<OsString> = [
        NONCE_CHILD_TEST,
        "--exact",
        NONCE_CHILD_MARK,
        &(listed.as_raw_handle() as usize).to_string(),
    ]
    .iter()
    .map(OsString::from)
    .collect();
    let child = spawn_child(&exe, &args, &[listed.as_handle()]).expect("spawn_child");
    // El flujo real del demonio: suelta su lectura y escribe el nonce con el hijo ya lanzado.
    drop(listed);
    write.write_all(&CHILD_NONCE).expect("escribir el nonce");
    drop(write);
    let code = child
        .wait(Duration::from_secs(60))
        .expect("el hijo termina");
    assert_eq!(code, 0, "el hijo no leyó el nonce (código {code})");
}

#[test]
#[ignore = "los casos límite de los handles se comprueban en el PC (#34)"]
fn inherited_pipe_takes_a_pipe_and_closes_what_is_not_one_without_panicking() {
    // Una tubería: se toma, y soltar el File cierra el handle (la escritura ya no tiene lector).
    let (read, mut write) = nonce_pipe().expect("nonce_pipe");
    let file = inherited_pipe(read.into_raw_handle() as usize).expect("una tubería");
    drop(file);
    assert!(write.write_all(&[0]).is_err(), "el handle no se cerró");
    // Un archivo corriente no es una tubería: Err, y el handle se cierra.
    let file = File::open(std::env::current_exe().expect("current_exe")).expect("abrir el exe");
    assert!(inherited_pipe(file.into_raw_handle() as usize).is_err());
    // Un número que no es ningún handle.
    assert!(inherited_pipe(usize::MAX).is_err());
    assert!(inherited_pipe(0).is_err());
}

/// El cliente real (`open_pipe_client`) abre con los derechos de la DACL, ve al servidor y habla por la
/// tubería. En el PC, además, demuestra que `GENERIC_READ | GENERIC_WRITE` no era necesario.
#[tokio::test]
async fn the_real_client_opens_with_the_dacl_rights_and_talks_to_the_server() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let name = pipe_name("clientereal");
    let mut pool = create_pipe_pool(&name, 1).expect("conjunto de 1");
    let mut server = pool.remove(0);
    let accepting = tokio::spawn(async move {
        server.connect().await.expect("connect");
        server.write_all(b"hola").await.expect("escribir");
        let mut got = [0u8; 4];
        server.read_exact(&mut got).await.expect("leer");
        got
    });
    let mut client = open_pipe_client(&name).expect("el cliente con los derechos de la DACL");
    assert_eq!(pipe_server_pid(&client).expect("PID"), std::process::id());
    let mut got = [0u8; 4];
    client
        .read_exact(&mut got)
        .await
        .expect("leer del servidor");
    assert_eq!(&got, b"hola");
    client
        .write_all(b"ecos")
        .await
        .expect("escribir al servidor");
    assert_eq!(&accepting.await.expect("tarea"), b"ecos");
}
