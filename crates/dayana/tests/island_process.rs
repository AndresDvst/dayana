#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje
#![allow(clippy::disallowed_methods)] // `tasklist` solo mira el PID: lectura, sin reaper ni efectos

//! W-10a, tanda B1 (#43, RF-06.2, RF-05, ADR-65): la isla REAL de Windows, lanzada con `IslandSpawner`.
//! Es el camino de producción que la G2 de la tanda A dejó sin probar; solo se ejecuta en el PC, con
//! `--include-ignored`. `DAYANA_WIN_UI_EXE` es la ruta absoluta de `dayana-win-ui.exe`; si falta, las
//! pruebas fallan con un mensaje claro (no se saltan en silencio).
//!
//! Ninguna abre la tubería del demonio ni toca nada del equipo más allá de lanzar y esperar a su hijo. Cada
//! prueba se repite 3 veces seguidas en el mismo hilo y 3 veces cada una en un hilo nuevo (lección de
//! W-12b: lo que va bien una sola vez puede romper la segunda).

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use dayana::island::{IslandChild, IslandLauncher};
use dayana::pipe_server::os::IslandSpawner;

/// Como mucho se espera esto a que la isla salga sola (su espera del *nonce* y de la tubería son de 5 s).
const EXIT_WITHIN: Duration = Duration::from_secs(20);
/// Sin *nonce* la isla ve el final de su tubería anónima al instante: sale en menos de esto.
const EOF_WITHIN: Duration = Duration::from_secs(5);

fn ui_exe() -> PathBuf {
    let exe = std::env::var_os("DAYANA_WIN_UI_EXE").expect(
        "falta DAYANA_WIN_UI_EXE: la ruta absoluta de dayana-win-ui.exe (cargo build -p dayana-win-ui)",
    );
    let exe = PathBuf::from(exe);
    assert!(
        exe.is_absolute(),
        "DAYANA_WIN_UI_EXE tiene que ser una ruta absoluta: {exe:?}"
    );
    assert!(exe.is_file(), "DAYANA_WIN_UI_EXE no es un archivo: {exe:?}");
    exe
}

/// ¿Sigue vivo el proceso `pid` de `dayana-win-ui.exe`? `tasklist` filtra por PID y, si hay uno, su salida
/// nombra la imagen (el mensaje de «no hay tareas» cambia con el idioma, el nombre no).
fn is_running(pid: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .expect("tasklist");
    String::from_utf8_lossy(&out.stdout)
        .to_lowercase()
        .contains("dayana-win-ui")
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

/// (a) Se lanza y se da el *nonce*. No hay demonio escuchando (o, si lo hay, no es el PID que dice el
/// argumento), así que la isla no llega a conectar: sale sola con 1, el código de «no se pudo conectar» de
/// `main.rs` (2 sería un argumento mal puesto), y `exited()` lo devuelve.
fn launch_with_nonce_exits_on_its_own(exe: PathBuf) {
    let mut island = IslandSpawner::new(exe).launch().expect("lanzar la isla");
    island.give_nonce(&[7; 32]).expect("dar el nonce");
    let started = Instant::now();
    let code = runtime()
        .block_on(async { tokio::time::timeout(EXIT_WITHIN, island.exited()).await })
        .expect("la isla no salió sola a tiempo")
        .expect("esperar a la isla");
    assert_eq!(
        code,
        1,
        "sin demonio la isla sale con 1 (tardó {:?})",
        started.elapsed()
    );
    // Repetir el nonce no es posible: ya se dio.
    assert!(island.give_nonce(&[7; 32]).is_err());
}

/// (b) Se lanza y se suelta el `IslandProcess` sin dar el *nonce*: al cerrarse la escritura de su tubería
/// anónima la isla lee el final y sale sola, en menos de 5 s.
fn dropped_without_nonce_exits_by_eof(exe: PathBuf) {
    let island = IslandSpawner::new(exe).launch().expect("lanzar la isla");
    let pid = island.pid();
    drop(island);
    let started = Instant::now();
    while is_running(pid) {
        assert!(
            started.elapsed() < EOF_WITHIN,
            "la isla {pid} seguía viva {EOF_WITHIN:?} después de soltarla sin nonce"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 3 veces en este hilo y 3 veces cada una en un hilo nuevo.
fn repeated(scenario: fn(PathBuf)) {
    let exe = ui_exe();
    for _ in 0..3 {
        scenario(exe.clone());
    }
    for _ in 0..3 {
        let exe = exe.clone();
        std::thread::spawn(move || scenario(exe))
            .join()
            .expect("el hilo de la prueba entró en pánico");
    }
}

#[test]
#[ignore = "PC: lanza dayana-win-ui.exe; necesita DAYANA_WIN_UI_EXE"]
fn the_real_island_with_a_nonce_and_no_daemon_exits_by_itself_with_1() {
    repeated(launch_with_nonce_exits_on_its_own);
}

#[test]
#[ignore = "PC: lanza dayana-win-ui.exe; necesita DAYANA_WIN_UI_EXE"]
fn the_real_island_dropped_without_a_nonce_exits_by_eof_within_5s() {
    repeated(dropped_without_nonce_exits_by_eof);
}
