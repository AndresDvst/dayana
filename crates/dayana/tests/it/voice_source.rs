#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! M10 (RF-02, RF-03, CC-01): la voz graba de la fuente `dayana_microfono_limpio` si PipeWire la
//! tiene (guía P-20) y, si no, de la entrada por defecto: un `info!` si PipeWire no la tiene y un
//! único `warn!` si la consulta falla. Sin PipeWire ni
//! `pw-dump` reales: `FakeRunner` y un `pw-record` falso en un tempdir.
//!
//! CONTRATO que fijan estas pruebas:
//! - `meet::capture::has_node(&[u8], &str) -> Result<bool, DumpError>` (nombre exacto, solo nodos).
//! - `meet::capture::pw_record_source(RecordCommand, &str) -> io::Result<RecordCommand>`.
//! - `voice::start::CLEAN_SOURCE`, `pick_recorder(&R, &CancellationToken, io::Result<CmdSpec>,
//!   RecordCommand) -> RecordCommand` (async; UNA consulta a `pw-dump` con esa orden; en producción,
//!   `pw_dump_spec()`, que en una máquina sin `pw-dump` falla antes de llegar al runner) y `launcher_from(RecordCommand) ->
//!   LauncherFactory` (no consulta nada).

use crate::common;

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use common::fake_runner::FakeRunner;
use common::voice_rig::capture_logs;
use dayana::exec::{CmdOutput, CmdSpec};
use dayana::meet::capture::{has_node, pw_dump_spec_in, pw_record_source};
use dayana::voice::capture::RecordCommand;
use dayana::voice::start::{CLEAN_SOURCE, launcher_from, pick_recorder};
use tokio_util::sync::CancellationToken;

const WITH: &str = include_str!("../fixtures/pw_dump_clean_source.json");
const LOOKALIKE: &str = include_str!("../fixtures/pw_dump_clean_source_lookalike.json");
const NOT_A_NODE: &str = include_str!("../fixtures/pw_dump_clean_source_not_a_node.json");
const WITHOUT: &str = include_str!("../fixtures/pw_dump_none.json");

/// La orden base de producción (argv de `argv_exacto_de_c7`), con un programa de mentira.
fn base() -> RecordCommand {
    RecordCommand {
        program: "/usr/bin/pw-record".into(),
        args: [
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "f32",
            "-",
        ]
        .map(OsString::from)
        .to_vec(),
        env: vec![("XDG_RUNTIME_DIR".into(), "/run/user/1000".into())],
    }
}

/// La orden de `pw-dump` de producción, con un programa de mentira (el `FakeRunner` no lo ejecuta).
fn dump() -> std::io::Result<CmdSpec> {
    let dir = tempfile::tempdir().expect("tempdir");
    let program = dir.path().join("pw-dump");
    std::fs::write(&program, "").expect("escribir");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    pw_dump_spec_in(
        &[dir.path().to_path_buf()],
        "/run/user/1000".as_ref(),
        "/home/u".as_ref(),
    )
}

fn args_of(cmd: &RecordCommand) -> Vec<String> {
    cmd.args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

fn has_target(cmd: &RecordCommand) -> bool {
    cmd.args.iter().any(|a| a == "--target")
}

/// Las líneas de nivel `level` (`WARN`, `INFO`) del registro de esta prueba.
fn lines_at(log: &common::voice_rig::Log, level: &str) -> Vec<String> {
    log.text()
        .lines()
        .filter(|l| l.contains(level))
        .map(str::to_owned)
        .collect()
}

fn warns(log: &common::voice_rig::Log) -> Vec<String> {
    lines_at(log, "WARN")
}

/// Sin la fuente (PipeWire respondió bien): una línea INFO que la nombra y ningún WARN.
fn assert_one_info_naming_the_source(log: &common::voice_rig::Log) {
    assert!(warns(log).is_empty(), "sin WARN: {}", log.text());
    let info: Vec<String> = lines_at(log, "INFO")
        .into_iter()
        .filter(|l| l.contains(CLEAN_SOURCE))
        .collect();
    assert_eq!(info.len(), 1, "una sola línea INFO: {}", log.text());
}

// ---- has_node ----

#[test]
fn has_node_finds_the_clean_source() {
    assert_eq!(has_node(WITH.as_bytes(), CLEAN_SOURCE), Ok(true));
}

#[test]
fn has_node_is_false_without_it_or_with_a_lookalike_name() {
    assert_eq!(has_node(WITHOUT.as_bytes(), CLEAN_SOURCE), Ok(false));
    assert_eq!(has_node(LOOKALIKE.as_bytes(), CLEAN_SOURCE), Ok(false));
    assert_eq!(has_node(b"[]", CLEAN_SOURCE), Ok(false));
}

#[test]
fn has_node_only_counts_nodes_and_only_node_name() {
    // El nombre en un `Device` o en otra propiedad no es la fuente.
    assert_eq!(has_node(NOT_A_NODE.as_bytes(), CLEAN_SOURCE), Ok(false));
}

#[test]
fn has_node_errors_never_quote_the_dump() {
    let err = has_node(b"[ {\"secreto\": \"MARCA-PRIVADA\" ", CLEAN_SOURCE).expect_err("roto");
    let text = format!("{err} {err:?}");
    assert!(!text.contains("MARCA-PRIVADA"), "{text}");
    let not_list = has_node(b"{\"a\": \"MARCA-PRIVADA\"}", CLEAN_SOURCE).expect_err("no lista");
    assert!(!format!("{not_list} {not_list:?}").contains("MARCA-PRIVADA"));
}

// ---- pw_record_source ----

#[test]
fn pw_record_source_puts_target_before_the_final_dash_and_keeps_the_rest() {
    let cmd = pw_record_source(base(), CLEAN_SOURCE).expect("orden");
    assert_eq!(
        args_of(&cmd),
        [
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "f32",
            "--target",
            "dayana_microfono_limpio",
            "-"
        ]
    );
    assert_eq!(cmd.program, base().program);
    assert_eq!(cmd.env, base().env);
}

#[test]
fn pw_record_source_needs_the_final_dash() {
    let mut no_dash = base();
    no_dash.args.pop();
    let e = pw_record_source(no_dash, CLEAN_SOURCE).expect_err("sin «-»");
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
}

// ---- detección de punta a punta ----

#[tokio::test]
async fn with_the_source_the_command_targets_it_and_nothing_is_warned() {
    let (_guard, log) = capture_logs();
    let runner = FakeRunner::new(vec![FakeRunner::ok(WITH)]);
    let cmd = pick_recorder(&runner, &CancellationToken::new(), dump(), base()).await;
    assert_eq!(
        cmd,
        pw_record_source(base(), CLEAN_SOURCE).expect("orden"),
        "con la fuente se graba de ella"
    );
    assert_eq!(runner.argvs().len(), 1, "una sola consulta a pw-dump");
    assert!(
        runner.argvs()[0][0].ends_with("pw-dump") || runner.argvs()[0][0] == "pw-dump",
        "la consulta es pw-dump: {:?}",
        runner.argvs()
    );
    assert!(warns(&log).is_empty(), "{}", log.text());
}

#[tokio::test]
async fn without_the_source_it_records_the_default_input_with_one_info() {
    let (_guard, log) = capture_logs();
    let runner = FakeRunner::new(vec![FakeRunner::ok(WITHOUT)]);
    let cmd = pick_recorder(&runner, &CancellationToken::new(), dump(), base()).await;
    assert_eq!(cmd, base(), "sin la fuente, la orden no cambia");
    assert!(!has_target(&cmd));
    assert_one_info_naming_the_source(&log);
}

#[tokio::test]
async fn a_lookalike_source_does_not_count() {
    let (_guard, log) = capture_logs();
    let runner = FakeRunner::new(vec![FakeRunner::ok(LOOKALIKE)]);
    let cmd = pick_recorder(&runner, &CancellationToken::new(), dump(), base()).await;
    assert!(!has_target(&cmd));
    assert_one_info_naming_the_source(&log);
}

#[tokio::test]
async fn pw_dump_failures_fall_back_to_the_default_input_with_one_warn_and_no_content() {
    // Los dobles que fallan traen el volcado en stdout: el aviso no debe citarlo.
    let cases = [
        (
            "exit 1",
            CmdOutput {
                exit_code: Some(1),
                ..FakeRunner::ok("MARCA-PRIVADA")
            },
        ),
        (
            "expira",
            CmdOutput {
                timed_out: true,
                exit_code: None,
                ..FakeRunner::ok("MARCA-PRIVADA")
            },
        ),
        (
            "no se lanzó",
            CmdOutput {
                launch_error: Some("no existe".into()),
                exit_code: None,
                ..FakeRunner::ok("")
            },
        ),
        ("JSON roto", FakeRunner::ok("[ MARCA-PRIVADA ")),
    ];
    for (what, out) in cases {
        let (_guard, log) = capture_logs();
        let runner = FakeRunner::new(vec![out]);
        let cmd = tokio::time::timeout(
            Duration::from_secs(2),
            pick_recorder(&runner, &CancellationToken::new(), dump(), base()),
        )
        .await
        .unwrap_or_else(|_| panic!("{what}: se colgó"));
        assert_eq!(cmd, base(), "{what}: la entrada por defecto");
        assert_eq!(warns(&log).len(), 1, "{what}: {}", log.text());
        assert!(
            !log.text().contains("MARCA-PRIVADA"),
            "{what}: cita el volcado"
        );
    }
}

#[tokio::test]
async fn without_pw_dump_it_records_the_default_input_with_one_warn() {
    let (_guard, log) = capture_logs();
    let runner = FakeRunner::new(vec![]);
    let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "pw-dump no está");
    let cmd = pick_recorder(&runner, &CancellationToken::new(), Err(missing), base()).await;
    assert_eq!(cmd, base());
    assert!(runner.argvs().is_empty(), "sin orden no se consulta nada");
    assert_eq!(warns(&log).len(), 1, "{}", log.text());
}

// ---- el lanzador no vuelve a consultar ----

/// Un `pw-record` falso que escribe sus argumentos en `out` y sale.
fn fake_recorder(dir: &Path, out: &Path) -> RecordCommand {
    let program = dir.join("pw-record");
    std::fs::write(
        &program,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n", out.display()),
    )
    .expect("escribir");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    RecordCommand { program, ..base() }
}

#[tokio::test]
async fn relaunches_reuse_the_detection_and_never_call_pw_dump_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("args.txt");
    let runner = FakeRunner::new(vec![FakeRunner::ok(WITH)]);
    let cmd = pick_recorder(
        &runner,
        &CancellationToken::new(),
        dump(),
        fake_recorder(dir.path(), &out),
    )
    .await;
    let mut factory = launcher_from(cmd);
    // Dos aperturas del micrófono (dos `Launcher`) y varios relanzamientos de cada uno. Las fuentes
    // se guardan hasta leer `out`: soltar una mata al hijo, quizá antes de que escriba.
    let mut sources = Vec::new();
    for _ in 0..2 {
        let mut launcher = factory();
        for _ in 0..3 {
            sources.push(launcher().expect("lanzar"));
        }
    }
    assert_eq!(runner.argvs().len(), 1, "pw-dump solo se llamó al detectar");
    // Cada lanzamiento llevó el --target (el script añade sus argumentos a `out`).
    let end = std::time::Instant::now() + Duration::from_secs(5);
    let count = loop {
        let n = std::fs::read_to_string(&out)
            .map(|t| t.lines().filter(|l| *l == CLEAN_SOURCE).count())
            .unwrap_or(0);
        if n == 6 || std::time::Instant::now() > end {
            break n;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        count, 6,
        "los seis lanzamientos grabaron de la fuente limpia"
    );
    drop(sources);
}
