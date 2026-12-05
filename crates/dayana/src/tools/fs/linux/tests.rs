#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use super::*;
use super::{guard::*, trash::*, write::*};
use crate::exec::{CmdOutput, CmdSpec, CommandRunner};
use crate::policy::approval::{ApprovalId, ApprovedBy, Decision, Granted};
use crate::policy::authorize;
use crate::policy::paths::Protection;
use crate::policy::risk::PolicyEnv;
use crate::tools::fs::text::tail;
use rustix::fs::{CWD, FileType, Mode, mknodat, openat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs;
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

/// Un `home` de mentira. Nada fuera del `TempDir`.
struct Fx {
    _tmp: TempDir,
    env: PolicyEnv,
}

fn fx() -> Fx {
    let tmp = TempDir::new().expect("TempDir");
    let env = PolicyEnv::for_tests(tmp.path(), 4242);
    Fx { _tmp: tmp, env }
}

impl Fx {
    fn h(&self, rel: &str) -> PathBuf {
        self.env.home.join(rel)
    }

    fn dir(&self, rel: &str) -> PathBuf {
        let p = self.h(rel);
        fs::create_dir_all(&p).expect("crear carpeta");
        p
    }

    fn file(&self, rel: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let p = self.h(rel);
        fs::create_dir_all(p.parent().expect("padre")).expect("crear padre");
        fs::write(&p, content).expect("crear archivo");
        p
    }
}

fn approval() -> Option<Decision> {
    let id = ApprovalId::new(1).expect("1 no es 0");
    Some(Decision::Approved(Granted::for_tests(
        id,
        ApprovedBy::Window,
    )))
}

/// Autoriza sin aprobación (riesgo `Allow`).
fn allow(fx: &Fx, action: FsAction) -> Authorized {
    authorize(Action::Fs(action), &fx.env, None).expect("debía ser Allow")
}

/// Autoriza con una aprobación (riesgo `Confirm`).
fn confirmed(fx: &Fx, action: FsAction) -> Authorized {
    authorize(Action::Fs(action), &fx.env, approval()).expect("debía autorizarse")
}

async fn go(a: Authorized) -> ToolOutput {
    run(&a, &CancellationToken::new()).await
}

fn search(path: &Path, query: &str) -> FsAction {
    FsAction::Search {
        path: path.to_path_buf(),
        query: query.to_owned(),
    }
}

fn read(path: &Path) -> FsAction {
    FsAction::Read {
        path: path.to_path_buf(),
    }
}

fn list(path: &Path) -> FsAction {
    FsAction::List {
        path: path.to_path_buf(),
    }
}

/// Las líneas de resultado de `search`: rutas absolutas.
fn hits(out: &ToolOutput) -> Vec<&str> {
    out.content.lines().filter(|l| l.starts_with('/')).collect()
}

/// La última línea que no es una ruta (el aviso de tope), si hay.
fn notice(out: &ToolOutput) -> Option<&str> {
    out.content.lines().rfind(|l| !l.starts_with('/'))
}

// ---- search ----

#[tokio::test]
async fn search_matches_without_case_and_returns_absolute_paths() {
    let fx = fx();
    let root = fx.dir("docs");
    let hit = fx.file("docs/sub/Informe-Final.TXT", "x");
    fx.file("docs/otro.txt", "x");
    let out = go(allow(&fx, search(&root, "informe"))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(hits(&out), [hit.to_str().expect("utf8")]);
    assert_eq!(notice(&out), None, "sin tope no hay aviso: {}", out.content);
}

#[tokio::test]
async fn search_matches_unicode_case_insensitively() {
    let fx = fx();
    let root = fx.dir("docs");
    fx.file("docs/ÁRBOL.txt", "x");
    let out = go(allow(&fx, search(&root, "árbol"))).await;
    assert_eq!(hits(&out).len(), 1, "{}", out.content);
}

#[tokio::test]
async fn search_goes_down_five_levels_and_no_further() {
    let fx = fx();
    let root = fx.dir("docs");
    // Lo que está directamente en la raíz es el nivel 1.
    for (level, rel) in [
        (1, "hit1"),
        (2, "a/hit2"),
        (3, "a/b/hit3"),
        (4, "a/b/c/hit4"),
        (5, "a/b/c/d/hit5"),
        (6, "a/b/c/d/e/hit6"),
    ] {
        fx.file(&format!("docs/{rel}"), format!("n{level}"));
    }
    let out = go(allow(&fx, search(&root, "hit"))).await;
    let found = hits(&out);
    for n in 1..=5 {
        assert!(found.iter().any(|l| l.ends_with(&format!("hit{n}"))), "{n}");
    }
    assert!(!found.iter().any(|l| l.ends_with("hit6")), "{found:?}");
    assert_eq!(
        notice(&out),
        Some("(no se bajó de 5 niveles)"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn search_stops_at_50_results_and_says_so() {
    let fx = fx();
    let root = fx.dir("docs");
    for i in 0..60 {
        fx.file(&format!("docs/m{i:02}.txt"), "x");
    }
    let out = go(allow(&fx, search(&root, "m"))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(hits(&out).len(), 50, "{}", out.content);
    let last = notice(&out).expect("línea final de tope");
    assert!(last.contains("50"), "{last}");
    assert_eq!(out.content.lines().last(), Some(last), "va al final");
}

#[tokio::test]
async fn search_stops_after_10000_visited_entries_and_says_so() {
    let fx = fx();
    let root = fx.dir("docs");
    for i in 0..10_050 {
        fx.file(&format!("docs/n{i}"), "");
    }
    let out = go(allow(&fx, search(&root, "zzz-no-existe"))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(hits(&out).is_empty());
    let last = notice(&out).expect("línea final de tope");
    assert!(
        last.contains("10000") || last.contains("10.000"),
        "el aviso nombra el tope de entradas: {last}"
    );
}

#[tokio::test]
async fn search_survives_a_symlink_loop() {
    let fx = fx();
    let root = fx.dir("docs");
    fx.file("docs/sub/objetivo.txt", "x");
    symlink(&root, fx.h("docs/sub/vuelta")).expect("symlink");
    symlink(fx.h("docs/sub"), fx.h("docs/otra")).expect("symlink");
    let out = tokio::time::timeout(
        Duration::from_secs(10),
        go(allow(&fx, search(&root, "objetivo"))),
    )
    .await
    .expect("el ciclo de enlaces colgó la búsqueda");
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        hits(&out).len(),
        1,
        "no entra por los enlaces: {}",
        out.content
    );
}

#[tokio::test]
async fn search_does_not_follow_a_link_to_a_protected_folder() {
    let fx = fx();
    fx.file(".ssh/clave-privada", "SECRETO-SSH");
    let root = fx.dir("trabajo");
    fx.file("trabajo/clave-normal", "x");
    symlink(fx.h(".ssh"), fx.h("trabajo/clave-enlace")).expect("symlink");
    let out = go(allow(&fx, search(&root, "clave"))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let found = hits(&out);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("clave-normal"));
    assert!(!out.content.contains(".ssh"), "{}", out.content);
    assert!(!out.content.contains("clave-privada"), "{}", out.content);
    assert!(!out.content.contains("clave-enlace"), "{}", out.content);
}

#[tokio::test]
async fn search_from_the_approved_home_skips_protected_entries() {
    let fx = fx();
    fx.file(".ssh/token-ssh", "SECRETO");
    fx.file(".env", "SECRETO");
    fx.file(".config/dayana/token-dayana", "SECRETO");
    fx.file("docs/token-docs", "x");
    // Buscar desde el `home` es `Confirm`: contiene raíces protegidas.
    for query in ["token", "ssh", "env", "dayana"] {
        let out = go(confirmed(&fx, search(&fx.env.home, query))).await;
        assert_eq!(out.outcome, Outcome::Ok, "{query}: {}", out.content);
        for l in hits(&out) {
            assert!(
                !l.contains(".ssh") && !l.contains(".env") && !l.contains(".config/dayana"),
                "{query}: {l}"
            );
        }
        assert_eq!(hits(&out).len(), usize::from(query == "token"), "{query}");
    }
}

#[tokio::test]
async fn search_on_a_missing_path_is_an_error() {
    let fx = fx();
    let out = go(allow(&fx, search(&fx.h("no-existe"), "x"))).await;
    assert_eq!(out.outcome, Outcome::Error);
    assert!(out.is_error());
}

#[tokio::test]
async fn search_with_a_cancelled_token_is_cancelled() {
    let fx = fx();
    let root = fx.dir("docs");
    fx.file("docs/a", "x");
    fx.file("docs/b", "x");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = run(&allow(&fx, search(&root, "a")), &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
}

// ---- read ----

#[tokio::test]
async fn read_returns_utf8_text() {
    let fx = fx();
    let f = fx.file("docs/a.txt", "hola ñandú 🙂\nsegunda línea\n");
    let out = go(allow(&fx, read(&f))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "hola ñandú 🙂\nsegunda línea\n");
    assert_eq!(out.exit_code, None);
}

#[tokio::test]
async fn read_of_an_empty_file_says_so() {
    let fx = fx();
    let f = fx.file("docs/vacio.txt", "");
    let out = go(allow(&fx, read(&f))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "(archivo vacío)");
}

#[tokio::test]
async fn read_of_a_procfs_file_trusts_the_bytes_not_fstat() {
    let fx = fx();
    // `/proc/self/status` pide confirmación (`in_proc_pid`); `/proc/version` es libre.
    let f = Path::new("/proc/version");
    let size = fs::metadata(f).expect("stat de /proc/version").len();
    assert_eq!(size, 0, "la prueba necesita un archivo que diga 0 bytes");
    let out = go(allow(&fx, read(f))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_ne!(out.content, "(archivo vacío)");
    assert!(out.content.contains("Linux"), "{}", out.content);
}

#[tokio::test]
async fn read_gives_the_first_8_kb_and_counts_the_rest() {
    let fx = fx();
    let f = fx.file("docs/grande.txt", "Q".repeat(10_000));
    let out = go(allow(&fx, read(&f))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let (text, tail) = out.content.split_at(8192);
    assert!(text.bytes().all(|b| b == b'Q'));
    assert!(!tail.contains('Q'), "solo 8 KB de contenido");
    assert!(tail.contains("1808"), "bytes sin leer: {tail}");
}

#[tokio::test]
async fn read_of_exactly_8_kb_has_no_tail() {
    let fx = fx();
    let f = fx.file("docs/justo.txt", "Q".repeat(8192));
    let out = go(allow(&fx, read(&f))).await;
    assert_eq!(out.content, "Q".repeat(8192));
}

#[tokio::test]
async fn read_cut_inside_a_multibyte_char_is_not_an_error() {
    let fx = fx();
    // 8191 bytes y luego 'é' (2 bytes): el byte 8192 cae a mitad del carácter.
    let f = fx.file(
        "docs/utf8.txt",
        format!("{}{}", "Q".repeat(8191), "é".repeat(100)),
    );
    let out = go(allow(&fx, read(&f))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.starts_with(&"Q".repeat(8191)));
    assert!(
        !out.content.contains('é'),
        "el carácter cortado se descarta"
    );
    assert!(!out.content.contains('\u{FFFD}'));
    assert!(
        out.content.contains("200"),
        "8391 - 8191 sin leer: {}",
        out.content
    );
}

#[tokio::test]
async fn read_of_binary_or_invalid_utf8_is_not_text() {
    let fx = fx();
    for (name, bytes) in [
        ("nul.bin", b"abc\0def".to_vec()),
        ("latin1.txt", vec![b'a', 0xE9, b'b']),
    ] {
        let f = fx.file(&format!("docs/{name}"), bytes);
        let out = go(allow(&fx, read(&f))).await;
        assert_eq!(out.outcome, Outcome::Error, "{name}");
        assert!(
            out.content.contains("no es texto"),
            "{name}: {}",
            out.content
        );
    }
}

#[tokio::test]
async fn read_of_a_folder_is_an_error() {
    let fx = fx();
    let d = fx.dir("docs");
    let out = go(allow(&fx, read(&d))).await;
    assert_eq!(out.outcome, Outcome::Error);
}

#[tokio::test]
async fn read_of_a_fifo_is_an_error_and_does_not_hang() {
    let fx = fx();
    let fifo = fx.h("docs/tuberia");
    fx.dir("docs");
    mknodat(CWD, &fifo, FileType::Fifo, Mode::from_raw_mode(0o600), 0).expect("mkfifo");
    let out = tokio::time::timeout(Duration::from_secs(10), go(allow(&fx, read(&fifo))))
        .await
        .expect("abrir una FIFO colgó la lectura");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
}

#[tokio::test]
async fn read_of_a_missing_file_is_an_error() {
    let fx = fx();
    let out = go(allow(&fx, read(&fx.h("docs/no-existe")))).await;
    assert_eq!(out.outcome, Outcome::Error);
}

#[tokio::test]
async fn read_of_a_protected_file_works_once_approved() {
    let fx = fx();
    let f = fx.file(".ssh/config", "Host ejemplo\n");
    let out = go(confirmed(&fx, read(&f))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "Host ejemplo\n");
}

#[tokio::test]
async fn read_with_a_cancelled_token_is_cancelled() {
    let fx = fx();
    let f = fx.file("docs/a.txt", "x");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = run(&allow(&fx, read(&f)), &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
}

// ---- list ----

#[tokio::test]
async fn list_gives_name_kind_and_size_sorted_by_name() {
    let fx = fx();
    let d = fx.dir("docs");
    fx.file("docs/b.txt", "x".repeat(1234));
    fx.file("docs/a.txt", "x");
    fx.dir("docs/c-carpeta");
    symlink(fx.h("docs/a.txt"), fx.h("docs/d-enlace")).expect("symlink");
    let out = go(allow(&fx, list(&d))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let lines: Vec<&str> = out.content.lines().collect();
    assert_eq!(lines.len(), 4, "{}", out.content);
    for (line, name) in lines
        .iter()
        .zip(["a.txt", "b.txt", "c-carpeta", "d-enlace"])
    {
        assert!(line.contains(name), "{line} debía llevar {name}");
    }
    assert!(lines[0].ends_with("\t1 byte"), "singular: {}", lines[0]);
    assert!(
        lines[1].contains("1234"),
        "tamaño del archivo: {}",
        lines[1]
    );
    assert!(lines[2].contains("carpeta"), "{}", lines[2]);
    assert!(lines[3].contains("enlace"), "{}", lines[3]);
    assert!(
        !lines[2].chars().any(|c| c.is_ascii_digit()),
        "una carpeta no lleva tamaño"
    );
}

#[tokio::test]
async fn list_stops_at_200_entries_and_counts_the_rest() {
    let fx = fx();
    let d = fx.dir("docs");
    for i in 0..205 {
        fx.file(&format!("docs/f{i:03}"), "");
    }
    let out = go(allow(&fx, list(&d))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.contains("f199"));
    assert!(!out.content.contains("f200"), "va ordenado y corta en 200");
    assert!(
        out.content.contains("(+5 más)"),
        "{}",
        out.content.lines().last().unwrap_or("")
    );
}

#[tokio::test]
async fn list_shows_protected_names_too() {
    let fx = fx();
    fx.file(".ssh/id", "x");
    fx.file(".env", "x");
    let out = go(allow(&fx, list(&fx.env.home))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.contains(".ssh") && out.content.contains(".env"));
    assert_eq!(
        out.content.lines().count(),
        2,
        "no entra en .ssh: {}",
        out.content
    );
}

#[tokio::test]
async fn list_of_a_file_is_an_error() {
    let fx = fx();
    let f = fx.file("docs/a.txt", "x");
    let out = go(allow(&fx, list(&f))).await;
    assert_eq!(out.outcome, Outcome::Error);
}

#[tokio::test]
async fn list_replaces_control_characters_in_names() {
    let fx = fx();
    let d = fx.dir("docs");
    fx.file("docs/a\u{7}b\u{202E}c", "x");
    let out = go(allow(&fx, list(&d))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.contains("a\u{FFFD}b\u{FFFD}c"),
        "{:?}",
        out.content
    );
    assert!(!out.content.contains('\u{7}') && !out.content.contains('\u{202E}'));
}

// ---- errores ----

#[tokio::test]
async fn error_texts_do_not_leak_errno_or_system_paths() {
    let fx = fx();
    let d = fx.dir("docs");
    let f = fx.file("docs/a.txt", "x");
    let missing = fx.h("docs/no-existe");
    let outs = [
        go(allow(&fx, read(&missing))).await,
        go(allow(&fx, list(&missing))).await,
        go(allow(&fx, search(&missing, "x"))).await,
        go(allow(&fx, read(&d))).await,
        go(allow(&fx, list(&f))).await,
        // U09: los errores de escritura tampoco llevan errno ni rutas.
        go(allow(&fx, mkdir(&f))).await,
        go(allow(&fx, move_to(&f, &f))).await,
        go(allow(&fx, copy_to(&f, &f))).await,
        go(allow(&fx, copy_to(&d, &fx.h("docs/dentro")))).await,
    ];
    for out in outs {
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        let text = out.content.to_lowercase();
        assert!(
            !text.contains("errno") && !text.contains("os error"),
            "{text}"
        );
        assert!(
            !out.content.contains(fx.env.home.to_str().expect("utf8")),
            "{text}"
        );
    }
}

// ---- G2 de U08, ronda 1 ----

#[tokio::test]
async fn search_matches_a_query_in_capitals() {
    let fx = fx();
    let root = fx.dir("docs");
    fx.file("docs/informe-final.txt", "x");
    let out = go(allow(&fx, search(&root, "INFORME"))).await;
    assert_eq!(hits(&out).len(), 1, "{}", out.content);
}

#[tokio::test]
async fn search_says_how_many_folders_it_could_not_read() {
    use std::os::unix::fs::PermissionsExt;
    // root se salta los permisos: la carpeta se leería igual.
    if rustix::process::geteuid().is_root() {
        return;
    }
    let fx = fx();
    let root = fx.dir("docs");
    fx.file("docs/abierta/dentro.txt", "x");
    fx.file("docs/cerrada/dentro.txt", "x");
    let closed = fx.h("docs/cerrada");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("chmod 000");
    let out = go(allow(&fx, search(&root, "dentro"))).await;
    // Antes de comprobar nada: si una aserción falla, el `TempDir` aún se puede borrar.
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).expect("restaurar");
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(hits(&out).len(), 1, "{}", out.content);
    assert_eq!(
        notice(&out),
        Some("1 carpeta no se pudo leer; el resultado puede estar incompleto"),
        "{}",
        out.content
    );
}

#[tokio::test]
async fn list_and_search_look_at_the_token_on_every_entry() {
    let fx = fx();
    let d = fx.dir("docs");
    fx.file("docs/a", "x");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = run(&allow(&fx, list(&d)), &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    // Sin pasar por `run`, que ya lo mira antes de empezar: queda la comprobación de cada entrada.
    let ctx = Ctx {
        env: fx.env.clone(),
        approved: false,
        cancel,
    };
    for action in [list(&d), search(&d, "a")] {
        let out = work(action.clone(), &ctx);
        assert_eq!(
            out.outcome,
            Outcome::Cancelled,
            "{action:?}: {}",
            out.content
        );
    }
}

#[tokio::test]
async fn list_stops_counting_after_10000_entries_and_says_so() {
    let fx = fx();
    let d = fx.dir("docs");
    for i in 0..10_005 {
        fx.file(&format!("docs/n{i:05}"), "");
    }
    let out = go(allow(&fx, list(&d))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let last = out.content.lines().last().expect("líneas");
    assert!(last.contains("10000") && last.contains("más"), "{last}");
    assert_eq!(out.content.lines().count(), 201, "200 entradas y el aviso");
}

#[tokio::test]
async fn read_of_a_file_ending_in_a_cut_char_without_more_data_is_not_text() {
    let fx = fx();
    // Lo cortado no lo cortó el tope: el archivo acaba así (también si mide justo 8 KB).
    let mut exact = b"Q".repeat(8191);
    exact.push(0xC3);
    for (name, bytes) in [("corto.txt", b"abc\xC3".to_vec()), ("justo.txt", exact)] {
        let f = fx.file(&format!("docs/{name}"), bytes);
        let out = go(allow(&fx, read(&f))).await;
        assert_eq!(out.outcome, Outcome::Error, "{name}: {}", out.content);
        assert!(
            out.content.contains("no es texto"),
            "{name}: {}",
            out.content
        );
    }
}

#[test]
fn the_tail_of_a_cut_read_trusts_fstat_only_when_it_fits() {
    assert_eq!(tail(10_000, 8192), "\n(quedan 1808 bytes sin leer)");
    assert_eq!(tail(8193, 8192), "\n(queda 1 byte sin leer)");
    // procfs dice 0; un log que creció después del `fstat` dice menos de lo que se leyó.
    assert_eq!(tail(0, 8192), "\n(quedan más datos sin leer)");
    assert_eq!(tail(8192, 8191), "\n(quedan más datos sin leer)");
}

#[tokio::test]
async fn list_of_a_broken_link_says_it_is_a_link() {
    let fx = fx();
    let d = fx.dir("docs");
    symlink(fx.h("docs/no-existe"), fx.h("docs/roto")).expect("symlink");
    let out = go(allow(&fx, list(&d))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "roto\tenlace");
}

#[test]
fn real_path_check_lets_through_only_what_was_authorized() {
    use Protection::{Confirm, Free, Never};
    let asked = Path::new("/h/.ssh/x");
    let other = Path::new("/h/.ssh/y");
    let deleted = Path::new("/h/docs/x (deleted)");
    for (real, p, approved, ok) in [
        (asked, Free, false, true),
        // Un enlace hacia algo libre vale.
        (other, Free, false, true),
        (asked, Confirm, true, true),
        (asked, Confirm, false, false),
        // Aprobado para `x`, no para lo que haya al otro lado de un enlace.
        (other, Confirm, true, false),
        (asked, Never, true, false),
        (deleted, Free, true, false),
    ] {
        assert_eq!(
            real_allowed(asked, real, p, approved),
            ok,
            "{real:?} {p:?} aprobado={approved}"
        );
    }
}

// ---- F2-U09: mkdir, move y copy ----

fn mkdir(path: &Path) -> FsAction {
    FsAction::Mkdir {
        path: path.to_path_buf(),
    }
}

fn move_to(path: &Path, dest: &Path) -> FsAction {
    FsAction::Move {
        path: path.to_path_buf(),
        dest: dest.to_path_buf(),
    }
}

fn copy_to(path: &Path, dest: &Path) -> FsAction {
    FsAction::Copy {
        path: path.to_path_buf(),
        dest: dest.to_path_buf(),
    }
}

fn is_link(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
}

#[tokio::test]
async fn mkdir_creates_a_nested_path() {
    let fx = fx();
    let d = fx.h("a/b/c");
    let out = go(allow(&fx, mkdir(&d))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(d.is_dir());
}

#[tokio::test]
async fn mkdir_of_an_existing_folder_is_a_success() {
    let fx = fx();
    let d = fx.dir("a/b");
    fx.file("a/b/x", "intacto");
    let out = go(allow(&fx, mkdir(&d))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(out.content.contains("ya existía"), "{}", out.content);
    assert_eq!(fs::read_to_string(d.join("x")).expect("leer"), "intacto");
}

#[tokio::test]
async fn mkdir_over_a_file_is_an_error() {
    let fx = fx();
    let f = fx.file("a.txt", "x");
    let out = go(allow(&fx, mkdir(&f))).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(f.is_file());
    // También si el archivo está a mitad de la ruta.
    // `a.txt/sub` no se resuelve (ENOTDIR): la política falla cerrado y pide aprobación.
    let out = go(confirmed(&fx, mkdir(&f.join("sub")))).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
}

#[tokio::test]
async fn mkdir_through_a_link_to_a_free_folder_lands_in_the_real_one() {
    let fx = fx();
    fx.dir("real");
    fx.dir("docs");
    symlink(fx.h("real"), fx.h("docs/enlace")).expect("symlink");
    let out = go(allow(&fx, mkdir(&fx.h("docs/enlace/sub/x")))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(fx.h("real/sub/x").is_dir());
    assert!(is_link(&fx.h("docs/enlace")), "el enlace no se toca");
}

#[tokio::test]
async fn mkdir_through_a_link_to_ssh_is_refused_without_approval() {
    let fx = fx();
    fx.dir(".ssh");
    fx.dir("docs/enlace");
    let target = fx.h("docs/enlace/sub");
    // Se autoriza como `Allow` mientras `enlace` es una carpeta; luego pasa a llevar a `.ssh`.
    let auth = allow(&fx, mkdir(&target));
    fs::remove_dir(fx.h("docs/enlace")).expect("quitar");
    symlink(fx.h(".ssh"), fx.h("docs/enlace")).expect("symlink");
    assert!(authorize(Action::Fs(mkdir(&target)), &fx.env, None).is_err());
    let out = go(auth).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(fs::read_dir(fx.h(".ssh")).expect(".ssh").count(), 0);
}

#[tokio::test]
async fn mkdir_does_not_follow_a_link_found_on_the_way_down() {
    let fx = fx();
    fx.dir("docs");
    // Roto: al subir no abre (NOENT), y al bajar `mkdirat` da EEXIST y `SUBDIR` no lo sigue.
    symlink(fx.h("destino"), fx.h("docs/roto")).expect("symlink");
    let out = go(allow(&fx, mkdir(&fx.h("docs/roto/x")))).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        fs::symlink_metadata(fx.h("destino")).is_err(),
        "se creó al otro lado del enlace"
    );
}

#[tokio::test]
async fn move_renames_a_file() {
    let fx = fx();
    let src = fx.file("a.txt", "contenido");
    let dest = fx.h("b.txt");
    let out = go(allow(&fx, move_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(!src.exists());
    assert_eq!(fs::read_to_string(&dest).expect("leer"), "contenido");
}

#[tokio::test]
async fn move_carries_a_whole_folder() {
    let fx = fx();
    let src = fx.dir("carpeta");
    fx.file("carpeta/uno.txt", "1");
    fx.file("carpeta/sub/dos.txt", "2");
    let dest = fx.h("nueva");
    let out = go(allow(&fx, move_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(!src.exists());
    assert_eq!(fs::read_to_string(dest.join("uno.txt")).expect("1"), "1");
    assert_eq!(
        fs::read_to_string(dest.join("sub/dos.txt")).expect("2"),
        "2"
    );
}

#[tokio::test]
async fn move_onto_an_existing_destination_is_an_error_and_changes_nothing() {
    let fx = fx();
    let src = fx.file("a.txt", "origen");
    let dest_file = fx.file("b.txt", "destino");
    let dest_dir = fx.dir("carpeta");
    for dest in [&dest_file, &dest_dir] {
        let out = go(allow(&fx, move_to(&src, dest))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
        assert!(out.content.contains("ya existe"), "{}", out.content);
    }
    assert_eq!(fs::read_to_string(&src).expect("origen"), "origen");
    assert_eq!(fs::read_to_string(&dest_file).expect("destino"), "destino");
    assert_eq!(fs::read_dir(&dest_dir).expect("carpeta").count(), 0);
}

#[tokio::test]
async fn move_of_a_link_moves_the_link_not_its_target() {
    let fx = fx();
    let target = fx.file("objetivo.txt", "x");
    let link = fx.h("enlace");
    symlink(&target, &link).expect("symlink");
    let dest = fx.h("movido");
    let out = go(allow(&fx, move_to(&link, &dest))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(!is_link(&link), "el enlace sigue en su sitio");
    assert!(is_link(&dest), "en el destino debía llegar el enlace");
    assert_eq!(fs::read_link(&dest).expect("destino del enlace"), target);
    assert!(target.is_file(), "el objetivo no se toca");
}

#[tokio::test]
async fn move_into_a_folder_that_is_a_link_to_a_free_folder_lands_in_the_real_one() {
    let fx = fx();
    let src = fx.file("a.txt", "x");
    fx.dir("real");
    symlink(fx.h("real"), fx.h("atajo")).expect("symlink");
    let out = go(allow(&fx, move_to(&src, &fx.h("atajo/a.txt")))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(fx.h("real/a.txt").is_file());
}

#[tokio::test]
async fn copy_keeps_the_content_of_a_file() {
    let fx = fx();
    let src = fx.file("a.txt", "hola ñandú 🙂");
    let dest = fx.h("copia/b.txt");
    fx.dir("copia");
    let out = go(allow(&fx, copy_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fs::read_to_string(&dest).expect("leer"), "hola ñandú 🙂");
    assert_eq!(fs::read_to_string(&src).expect("origen"), "hola ñandú 🙂");
}

#[tokio::test]
async fn copy_of_a_folder_is_recursive() {
    let fx = fx();
    let src = fx.dir("carpeta");
    fx.file("carpeta/uno.txt", "1");
    fx.file("carpeta/sub/hondo/dos.txt", "2");
    fx.dir("carpeta/vacia");
    let dest = fx.h("copia");
    let out = go(allow(&fx, copy_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content.starts_with("carpeta copiada: "),
        "{}",
        out.content
    );
    assert_eq!(fs::read_to_string(dest.join("uno.txt")).expect("1"), "1");
    let deep = dest.join("sub/hondo/dos.txt");
    assert_eq!(fs::read_to_string(deep).expect("2"), "2");
    assert!(dest.join("vacia").is_dir());
    assert!(src.join("uno.txt").is_file(), "el origen sigue");
}

#[tokio::test]
async fn copy_onto_an_existing_destination_is_an_error_and_changes_nothing() {
    let fx = fx();
    let src = fx.file("a.txt", "origen");
    let dest_file = fx.file("b.txt", "destino");
    let folder = fx.file("carpeta/x", "dentro");
    let dest_dir = fx.dir("otra");
    fx.file("otra/y", "previo");
    for (from, to) in [(&src, &dest_file), (&fx.h("carpeta"), &dest_dir)] {
        let out = go(allow(&fx, copy_to(from, to))).await;
        assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    }
    assert_eq!(fs::read_to_string(&dest_file).expect("destino"), "destino");
    assert_eq!(fs::read_dir(&dest_dir).expect("otra").count(), 1);
    assert!(!dest_dir.join("x").exists(), "no se mezcló nada");
    assert_eq!(fs::read_to_string(folder).expect("origen"), "dentro");
}

#[tokio::test]
async fn copy_of_a_folder_skips_and_counts_links() {
    let fx = fx();
    let src = fx.dir("carpeta");
    let secret_like = fx.file("fuera/dato.txt", "NO-DEBE-COPIARSE");
    fx.file("carpeta/a.txt", "a");
    symlink(&secret_like, fx.h("carpeta/enlace-archivo")).expect("symlink");
    symlink(fx.h("fuera"), fx.h("carpeta/enlace-carpeta")).expect("symlink");
    let dest = fx.h("copia");
    let out = go(allow(&fx, copy_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(dest.join("a.txt").is_file());
    for name in ["enlace-archivo", "enlace-carpeta"] {
        assert!(fs::symlink_metadata(dest.join(name)).is_err(), "{name}");
    }
    assert!(
        out.content.starts_with("carpeta copiada en parte: "),
        "{}",
        out.content
    );
    assert!(out.content.contains("enlace"), "{}", out.content);
    assert!(
        out.content.contains('2'),
        "cuenta los saltados: {}",
        out.content
    );
}

#[tokio::test]
async fn copy_of_a_folder_skips_and_counts_protected_files_inside() {
    let fx = fx();
    let src = fx.dir("proyecto");
    fx.file("proyecto/a.txt", "a");
    fx.file("proyecto/.env", "TOKEN=SECRETO");
    let dest = fx.h("copia");
    let out = go(allow(&fx, copy_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(dest.join("a.txt").is_file());
    assert!(!dest.join(".env").exists(), "el protegido se copió");
    assert!(out.content.contains("protegid"), "{}", out.content);
    assert!(out.content.contains('1'), "{}", out.content);
    assert!(!out.content.contains("SECRETO"), "{}", out.content);
}

#[tokio::test]
async fn copy_into_itself_is_an_error_before_copying_anything() {
    let fx = fx();
    let src = fx.dir("carpeta");
    fx.file("carpeta/a.txt", "a");
    let dest = fx.h("carpeta/dentro");
    let out = go(allow(&fx, copy_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(!dest.exists(), "no se empezó a copiar");
    // Lo mismo si el destino llega a la carpeta por un enlace.
    symlink(&src, fx.h("atajo")).expect("symlink");
    let out = go(allow(&fx, copy_to(&src, &fx.h("atajo/otra")))).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(!src.join("otra").exists());
}

#[tokio::test]
async fn copy_drops_setuid_and_sticky_and_keeps_the_other_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fx();
    let src = fx.file("a.sh", "#!/bin/sh\n");
    fs::set_permissions(&src, fs::Permissions::from_mode(0o4755)).expect("chmod");
    let dest = fx.h("b.sh");
    let out = go(allow(&fx, copy_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let mode = fs::metadata(&dest).expect("stat").permissions().mode();
    assert_eq!(mode & 0o7000, 0, "setuid/setgid/sticky: {mode:o}");
    assert_eq!(
        mode & 0o700,
        0o700,
        "se conserva el modo del dueño: {mode:o}"
    );
}

#[tokio::test]
async fn copy_into_a_folder_that_is_a_link_to_a_free_folder_lands_in_the_real_one() {
    let fx = fx();
    let src = fx.file("a.txt", "x");
    fx.dir("real");
    symlink(fx.h("real"), fx.h("atajo")).expect("symlink");
    let out = go(allow(&fx, copy_to(&src, &fx.h("atajo/a.txt")))).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(fx.h("real/a.txt").is_file());
}

// ---- F2-U09: las del GREEN ----

#[test]
fn rename_errors_get_fixed_texts_without_errno() {
    assert_eq!(move_text(Errno::XDEV), "no se puede mover a otro disco");
    assert_eq!(
        move_text(Errno::INVAL),
        "no se pudo mover: ¿dentro de sí misma, o el disco no lo admite?"
    );
    assert_eq!(move_text(Errno::EXIST), EXISTS);
    assert_eq!(move_text(Errno::IO), "no se pudo mover");
}

#[tokio::test]
async fn a_final_name_that_is_dotdot_or_empty_is_an_error_and_changes_nothing() {
    for bad in ["", "/", "/a/..", ".."] {
        assert!(split(Path::new(bad)).is_err(), "{bad:?}");
    }
    assert!(split(Path::new("/a/b")).is_ok_and(|(p, n)| p == Path::new("/a") && n == "b"));
    let fx = fx();
    let src = fx.file("docs/a.txt", "x");
    // Dentro de `docs`: `home` es antepasado de la configuración y ya se niega al clasificar (MB-02).
    let up = fx.h("docs/sub/..");
    let before = fs::read_dir(&fx.env.home).expect("home").count();
    for action in [
        move_to(&src, &up),
        copy_to(&src, &up),
        mkdir(&fx.h("docs/nueva/..")),
    ] {
        let out = go(allow(&fx, action.clone())).await;
        assert_eq!(out.outcome, Outcome::Error, "{action:?}: {}", out.content);
    }
    assert_eq!(fs::read_to_string(&src).expect("origen"), "x");
    assert_eq!(fs::read_dir(&fx.env.home).expect("home").count(), before);
}

#[tokio::test]
async fn copy_of_a_folder_stops_at_the_entry_cap_and_says_so() {
    let fx = fx();
    let src = fx.dir("grande");
    for i in 0..=MAX_VISITED {
        fx.file(&format!("grande/n{i:05}"), "");
    }
    let dest = fx.h("copia");
    let out = go(allow(&fx, copy_to(&src, &dest))).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.starts_with("copia incompleta"),
        "{}",
        out.content
    );
    assert!(out.content.contains("10000"), "{}", out.content);
    assert_eq!(fs::read_dir(&dest).expect("copia").count(), MAX_VISITED);
}

#[tokio::test]
async fn copy_of_a_folder_stops_at_32_levels_and_says_so() {
    let fx = fx();
    let src = fx.dir("hondo");
    fx.dir(&format!("hondo/{}", "d/".repeat(COPY_DEPTH)));
    let out = go(allow(&fx, copy_to(&src, &fx.h("copia")))).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.starts_with("copia incompleta"),
        "{}",
        out.content
    );
    assert!(out.content.contains("32 niveles"), "{}", out.content);
}

// ---- F2-U09: G2, ronda 1 ----

#[test]
fn only_search_read_and_list_are_read_only_when_cancelled() {
    let p = Path::new("/h/a");
    for action in [search(p, "x"), read(p), list(p)] {
        assert!(!changes_disk(&action), "{action:?}");
    }
    for action in [
        mkdir(p),
        move_to(p, p),
        copy_to(p, p),
        FsAction::write(p, ""),
        FsAction::Trash {
            path: p.to_path_buf(),
        },
    ] {
        assert!(changes_disk(&action), "{action:?}");
    }
}

#[tokio::test]
async fn a_cancelled_write_waits_for_what_its_thread_did() {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let cancel = CancellationToken::new();
    let job = off_thread(move || rx.recv().map(|()| "hecho"), &cancel, true);
    let release = async {
        // Primero arranca el hilo; luego se cancela con él aún ocupado, y después acaba.
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
        tokio::time::sleep(Duration::from_millis(50)).await;
        tx.send(()).expect("soltar el hilo");
    };
    let (out, ()) = tokio::join!(job, release);
    assert!(matches!(out, Ok(Ok("hecho"))), "{out:?}");
}

#[tokio::test]
async fn a_cancelled_write_that_does_not_answer_in_time_says_it_may_be_half_done() {
    // Una lectura no espera; una escritura, hasta `WRITE_GRACE` (2 s).
    for (writes, text) in [(false, CANCELLED), (true, HALF_DONE)] {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let cancel = CancellationToken::new();
        let job = off_thread(move || rx.recv(), &cancel, writes);
        let (out, ()) = tokio::join!(job, async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel.cancel();
        });
        // El runtime no acaba con el hilo ocupado.
        tx.send(()).expect("soltar el hilo");
        let out = out.expect_err("debía responder sin el hilo");
        assert_eq!(
            (out.outcome, out.content.as_str()),
            (Outcome::Cancelled, text)
        );
    }
}

#[test]
fn a_copy_with_a_cancelled_token_stops_at_once_and_says_so() {
    let fx = fx();
    let file = fx.file("a.txt", "contenido");
    let folder = fx.dir("carpeta");
    // Solo carpetas: sin mirar `cancel` en cada entrada, se copiarían todas.
    fx.dir("carpeta/uno");
    fx.dir("carpeta/dos");
    let cancel = CancellationToken::new();
    cancel.cancel();
    // Sin pasar por `run`, que ya lo mira antes de empezar.
    let ctx = Ctx {
        env: fx.env.clone(),
        approved: false,
        cancel,
    };
    let out = work(copy_to(&file, &fx.h("b.txt")), &ctx);
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(out.content, "copia cancelada; se quitó el archivo a medias");
    assert!(
        fs::symlink_metadata(fx.h("b.txt")).is_err(),
        "quedó a medias"
    );
    let out = work(copy_to(&folder, &fx.h("copia")), &ctx);
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    assert_eq!(
        out.content,
        "copia cancelada: 0 entradas copiadas; el destino quedó a medias"
    );
    assert_eq!(fs::read_dir(fx.h("copia")).expect("copia").count(), 0);
}

#[test]
fn a_file_copy_that_fails_midway_removes_what_it_created() {
    let fx = fx();
    let src = fx.file("a.txt", "x");
    let dest = fx.dir("destino");
    // Un descriptor `O_PATH` no se deja leer: falla al copiar, con el destino ya creado.
    let unreadable =
        openat(CWD, &src, OFlags::PATH | OFlags::CLOEXEC, Mode::empty()).expect("O_PATH");
    let dir = openat(CWD, &dest, SUBDIR, Mode::empty()).expect("destino");
    let out = copy_file(
        unreadable,
        0o644,
        dir.as_fd(),
        OsStr::new("b.txt"),
        &dest.join("b.txt"),
        &CancellationToken::new(),
    )
    .expect_err("debía fallar");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(
        out.content,
        "no se pudo copiar el contenido; se quitó el archivo a medias"
    );
    assert_eq!(fs::read_dir(&dest).expect("destino").count(), 0);
}

#[test]
fn a_folder_copy_that_skipped_something_says_in_part_and_why() {
    let fx = fx();
    let ctx = Ctx {
        env: fx.env.clone(),
        approved: false,
        cancel: CancellationToken::new(),
    };
    let copier = |links, protected, vanished| Copier {
        ctx: &ctx,
        copied: 3,
        visited: 0,
        links,
        protected,
        vanished,
    };
    assert_eq!(copier(0, 0, 0).summary(), "carpeta copiada: 3 entradas");
    for (c, why) in [
        (copier(1, 0, 0), "enlaces"),
        (copier(0, 1, 0), "protegidos"),
        (copier(0, 0, 1), "desaparecieron"),
    ] {
        let text = c.summary();
        assert!(
            text.starts_with("carpeta copiada en parte: 3 entradas\n"),
            "{text}"
        );
        assert!(text.contains(why), "{text}");
    }
}

#[tokio::test]
async fn copy_of_a_folder_keeps_it_private_and_can_fill_a_read_only_one() {
    use std::os::unix::fs::PermissionsExt;
    // root se salta los permisos: la carpeta de solo lectura se llenaría igual.
    if rustix::process::geteuid().is_root() {
        return;
    }
    let fx = fx();
    let src = fx.dir("privada");
    fx.file("privada/solo-lectura/dentro.txt", "x");
    let read_only = fx.h("privada/solo-lectura");
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o500)).expect("chmod 500");
    fs::set_permissions(&src, fs::Permissions::from_mode(0o700)).expect("chmod 700");
    let dest = fx.h("copia");
    let out = go(allow(&fx, copy_to(&src, &dest))).await;
    // Antes de comprobar nada: si una aserción falla, el `TempDir` aún se puede borrar.
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).expect("restaurar");
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    let mode = |p: &Path| fs::metadata(p).expect("stat").permissions().mode() & 0o777;
    for d in [dest.clone(), dest.join("solo-lectura")] {
        assert_eq!(
            mode(&d) & 0o077,
            0,
            "{d:?} se abrió a otros: {:o}",
            mode(&d)
        );
    }
    let inside = dest.join("solo-lectura/dentro.txt");
    assert_eq!(fs::read_to_string(inside).expect("dentro"), "x");
}

#[test]
fn mkdir_does_not_follow_a_live_link_that_appears_on_the_way_down() {
    let fx = fx();
    let docs = fx.dir("docs");
    let alive = fx.dir("vivo");
    // Al subir, un enlace se abre siguiéndolo y se comprueba; al bajar solo aparece por una
    // carrera, que aquí se simula entrando por `descend`.
    symlink(&alive, docs.join("l")).expect("symlink");
    let dir = openat(CWD, &docs, SUBDIR, Mode::empty()).expect("docs");
    let names = [OsStr::new("l"), OsStr::new("x")];
    let out = descend(dir, names.into_iter(), &docs.join("l/x")).expect_err("debía fallar");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(
        fs::read_dir(&alive).expect("vivo").count(),
        0,
        "se creó allí"
    );
}

/// Si `trash` llegara a lanzar algo, la prueba falla aquí.
struct NoRunner;

impl CommandRunner for NoRunner {
    async fn run(&self, _spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
        panic!("no debía lanzarse nada");
    }
}

#[tokio::test]
async fn trash_without_gio_or_unable_to_look_for_it_launches_nothing() {
    let fx = fx();
    let f = fx.file("docs/a.txt", "x");
    let empty = fx.dir("bin-vacio");
    let broken = fx.dir("bin-roto");
    // Un enlace roto hace fallar la búsqueda: no es lo mismo que no estar.
    symlink(fx.h("no-existe"), broken.join("gio")).expect("symlink");
    for (dir, text) in [
        (
            empty,
            "no está `gio` (paquete libglib2.0-bin); no se mandó nada a la papelera",
        ),
        (
            broken,
            "no se pudo buscar `gio`; no se mandó nada a la papelera",
        ),
    ] {
        let auth = confirmed(&fx, FsAction::Trash { path: f.clone() });
        let out = trash_in(&NoRunner, &auth, &CancellationToken::new(), vec![dir]).await;
        assert_eq!(
            (out.outcome, out.content.as_str()),
            (Outcome::NotExecuted, text)
        );
    }
    assert_eq!(fs::read_to_string(&f).expect("intacto"), "x");
}

#[test]
fn trash_texts_are_fixed_and_never_carry_what_gio_wrote() {
    let gio = |exit_code| CmdOutput {
        stdout: b"/home/x/.ssh/id_ed25519".to_vec(),
        stderr: b"gio: /home/x/.ssh/id_ed25519: error".to_vec(),
        discarded_bytes: 0,
        launch_error: None,
        signal: None,
        exit_code,
        timed_out: false,
        cancelled: false,
        left_running: false,
    };
    let maybe = "; puede que ya esté en la papelera";
    for (out, outcome, text) in [
        (gio(Some(0)), Outcome::Ok, "movido a la papelera".to_owned()),
        (
            gio(Some(2)),
            Outcome::Error,
            "no se pudo mandar a la papelera (gio salió con el código 2)".to_owned(),
        ),
        (
            CmdOutput {
                cancelled: true,
                ..gio(None)
            },
            Outcome::Cancelled,
            format!("cancelado{maybe}"),
        ),
        (
            CmdOutput {
                timed_out: true,
                ..gio(None)
            },
            Outcome::Error,
            format!("se agotó el tiempo límite{maybe}"),
        ),
        (
            CmdOutput {
                signal: Some(9),
                ..gio(None)
            },
            Outcome::Error,
            format!("gio no terminó bien{maybe}"),
        ),
        (
            CmdOutput {
                launch_error: Some("no se pudo lanzar".to_owned()),
                ..gio(None)
            },
            Outcome::Error,
            "no se pudo lanzar; no se mandó nada a la papelera".to_owned(),
        ),
    ] {
        let got = trash_text(&out);
        assert_eq!((got.outcome, got.content), (outcome, text));
        assert_eq!(got.exit_code, out.exit_code);
    }
}

// ---- F2-U09: G2, ronda 2 ----

#[tokio::test]
async fn a_write_cancelled_through_run_waits_for_what_its_thread_did() {
    // Si `run` no pasara `changes_disk`, respondería «[cancelado]» sin esperar a la copia.
    let fx = fx();
    let src = fx.file("grande.bin", vec![0u8; 4 * CHUNK as usize]);
    let a = allow(&fx, copy_to(&src, &fx.h("copia.bin")));
    let cancel = CancellationToken::new();
    // `run` lanza el hilo y espera; luego se cancela, con la copia aún en marcha.
    let (out, ()) = tokio::join!(run(&a, &cancel), async {
        tokio::task::yield_now().await;
        cancel.cancel();
    });
    assert_ne!(out.content, CANCELLED, "no esperó al hilo");
}

#[test]
fn a_cancelled_copy_does_not_remove_what_took_the_place_of_its_half_file() {
    use std::io::Write;
    let fx = fx();
    let dest = fx.h("b.txt");
    let other = fx.file("otro.txt", "del usuario");
    // El hilo crea `b.txt` y se queda leyendo de la tubería; mientras, otro inodo ocupa el nombre.
    let (rx, mut tx) = std::io::pipe().expect("tubería");
    let dir = File::open(&fx.env.home).expect("abrir el home");
    let cancel = CancellationToken::new();
    let copy = std::thread::spawn({
        let (dest, cancel) = (dest.clone(), cancel.clone());
        move || copy_file(rx.into(), 0o644, dir.as_fd(), "b.txt", &dest, &cancel)
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while fs::symlink_metadata(&dest).is_err() {
        assert!(std::time::Instant::now() < deadline, "no se creó b.txt");
        std::thread::sleep(Duration::from_millis(5));
    }
    fs::rename(&other, &dest).expect("sustituir b.txt");
    cancel.cancel();
    // Un byte y el fin de la tubería: la lectura acaba y el bucle ve `cancel`.
    tx.write_all(b"x").expect("escribir en la tubería");
    drop(tx);
    let out = copy
        .join()
        .expect("el hilo de la copia")
        .expect_err("debía cancelarse");
    assert_eq!(
        (out.outcome, out.content.as_str()),
        (
            Outcome::Cancelled,
            "copia cancelada; quedó un archivo a medias en el destino"
        )
    );
    assert_eq!(fs::read_to_string(&dest).expect("sigue ahí"), "del usuario");
}

#[tokio::test]
async fn a_write_whose_thread_panics_says_to_check_the_destination() {
    for (writes, text) in [
        (false, "no se pudo completar"),
        (
            true,
            "no se pudo completar; puede haber quedado hecho a medias: comprueba el destino",
        ),
    ] {
        let cancel = CancellationToken::new();
        let job = off_thread(|| -> u8 { panic!("pánico de prueba") }, &cancel, writes);
        let out = job.await.expect_err("debía fallar");
        assert_eq!((out.outcome, out.content.as_str()), (Outcome::Error, text));
    }
}

// ---- F2-U10: `write` con diff (RED: `prepare` y `Write` aún no existen de verdad) ----

/// Nombres de una carpeta, ordenados: sirve para ver que no sobra ningún temporal.
/// Una prueba que depende del entorno se salta a la vista; con `DAYANA_REQUIRE_ENV_TESTS=1`, falla.
fn skip(test: &str, why: &str) {
    assert!(
        std::env::var("DAYANA_REQUIRE_ENV_TESTS").as_deref() != Ok("1"),
        "{test}: {why}; con DAYANA_REQUIRE_ENV_TESTS=1 no se salta"
    );
    eprintln!("SALTADA: {test}: {why}");
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .expect("leer carpeta")
        .map(|e| {
            e.expect("entrada")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    v.sort();
    v
}

fn prepared(fx: &Fx, path: &Path, content: &str) -> Result<Action, PrepareError> {
    prepare(Action::Fs(FsAction::write(path, content)), &fx.env)
}

/// La escritura ya preparada, lista para autorizar.
fn ready(fx: &Fx, path: &Path, content: &str) -> FsAction {
    match prepared(fx, path, content).expect("debía prepararse") {
        Action::Fs(a) => a,
        other => panic!("no es de archivos: {other:?}"),
    }
}

fn plan_of(action: &FsAction) -> &crate::tools::WritePlan {
    match action {
        FsAction::Write { plan: Some(p), .. } => p,
        other => panic!("sin plan: {other:?}"),
    }
}

#[test]
fn prepare_of_an_existing_file_gives_the_plus_minus_diff() {
    let fx = fx();
    let f = fx.file("a.txt", "a\nb\nc\n");
    let w = ready(&fx, &f, "a\nB\nc\n");
    let plan = plan_of(&w);
    assert_eq!((plan.added(), plan.removed()), (1, 1));
    let lines: Vec<&str> = plan.diff().lines().collect();
    assert!(lines.contains(&"-b"), "{}", plan.diff());
    assert!(lines.contains(&"+B"), "{}", plan.diff());
    assert!(lines.contains(&" a"), "contexto: {}", plan.diff());
    assert_eq!(fs::read_to_string(&f).expect("leer"), "a\nb\nc\n");
}

#[test]
fn prepare_of_a_new_file_is_all_additions_and_creates_nothing() {
    let fx = fx();
    let f = fx.h("nuevo.txt");
    let w = ready(&fx, &f, "x\ny\n");
    let plan = plan_of(&w);
    assert_eq!((plan.added(), plan.removed()), (2, 0));
    let lines: Vec<&str> = plan.diff().lines().collect();
    assert!(
        lines.contains(&"+x") && lines.contains(&"+y"),
        "{}",
        plan.diff()
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.starts_with('-') && !l.starts_with("---")),
        "{}",
        plan.diff()
    );
    assert!(names(&fx.env.home).is_empty(), "preparar no escribe");
}

#[test]
fn prepare_accepts_an_original_of_exactly_the_cap() {
    let fx = fx();
    let f = fx.file("a.txt", vec![b'a'; WRITE_CAP]);
    assert!(prepared(&fx, &f, "b\n").is_ok());
}

#[test]
fn prepare_rejects_an_original_over_the_cap() {
    let fx = fx();
    // Control positivo: lo normal sí se prepara, así el rechazo no es un fallo general.
    assert!(prepared(&fx, &fx.file("ok.txt", "a\n"), "b\n").is_ok());
    let f = fx.file("a.txt", vec![b'a'; WRITE_CAP + 1]);
    assert_eq!(
        prepared(&fx, &f, "b\n"),
        Err(PrepareError::Refused(
            "el archivo pasa de 256 KiB; no se escribió".into()
        ))
    );
}

// PT B: el tope del contenido nuevo en `prepare`, que también recibe acciones hechas a mano.
#[test]
fn prepare_takes_new_content_of_exactly_the_cap_and_refuses_one_byte_more() {
    let fx = fx();
    let f = fx.h("nuevo.txt");
    assert!(prepared(&fx, &f, &"a".repeat(WRITE_CAP)).is_ok());
    assert_eq!(
        prepared(&fx, &f, &"a".repeat(WRITE_CAP + 1)),
        Err(PrepareError::Refused(
            "el contenido nuevo pasa de 256 KiB; no se escribió".into()
        ))
    );
    assert!(names(&fx.env.home).is_empty());
}

#[test]
fn prepare_rejects_an_original_that_is_not_utf8_or_has_nul() {
    let fx = fx();
    // Control positivo: lo normal sí se prepara, así el rechazo no es un fallo general.
    assert!(prepared(&fx, &fx.file("ok.txt", "a\n"), "b\n").is_ok());
    for (name, bytes) in [("bin", vec![0xff, 0xfe, 0x41]), ("nul", b"a\0b".to_vec())] {
        let f = fx.file(name, &bytes);
        assert!(prepared(&fx, &f, "x\n").is_err(), "{name}");
        assert_eq!(fs::read(&f).expect("leer"), bytes, "{name}: intacto");
    }
}

#[test]
fn prepare_rejects_new_content_with_nul() {
    let fx = fx();
    // Control positivo: lo normal sí se prepara, así el rechazo no es un fallo general.
    assert!(prepared(&fx, &fx.file("ok.txt", "a\n"), "b\n").is_ok());
    let f = fx.h("nuevo.txt");
    assert!(prepared(&fx, &f, "a\0b").is_err());
    assert!(!f.exists());
}

#[test]
fn prepare_rejects_a_final_name_that_is_a_link() {
    let fx = fx();
    let real = fx.file("real.txt", "x\n");
    let link = fx.h("enlace.txt");
    symlink(&real, &link).expect("symlink");
    let err = prepared(&fx, &link, "y\n").expect_err("un enlace no se escribe");
    assert!(err.to_string().contains("enlace"), "{err}");
    // También un enlace roto.
    let dangling = fx.h("roto.txt");
    symlink(fx.h("no-existe"), &dangling).expect("symlink");
    assert!(prepared(&fx, &dangling, "y\n").is_err());
    assert_eq!(fs::read_to_string(&real).expect("leer"), "x\n");
}

#[test]
fn prepare_leaves_other_actions_untouched() {
    let fx = fx();
    let a = Action::Fs(read(&fx.h("a")));
    assert_eq!(prepare(a.clone(), &fx.env), Ok(a));
}

#[tokio::test]
async fn an_unapproved_write_changes_nothing() {
    let fx = fx();
    let f = fx.file("a.txt", "viejo\n");
    let n = fx.h("nuevo.txt");
    for (path, content) in [(&f, "nuevo\n"), (&n, "x\n")] {
        let w = ready(&fx, path, content);
        assert!(authorize(Action::Fs(w), &fx.env, None).is_err());
    }
    assert_eq!(names(&fx.env.home), ["a.txt"]);
    assert_eq!(fs::read_to_string(&f).expect("leer"), "viejo\n");
}

#[tokio::test]
async fn an_approved_write_replaces_the_content_and_reports_the_diff() {
    let fx = fx();
    let f = fx.file("a.txt", "a\nb\n");
    let w = ready(&fx, &f, "a\nc\n");
    let out = go(confirmed(&fx, w)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "archivo escrito: +1/\u{2212}1");
    assert_eq!(fs::read_to_string(&f).expect("leer"), "a\nc\n");
    assert_eq!(names(&fx.env.home), ["a.txt"], "sin temporales");
}

#[tokio::test]
async fn an_approved_write_creates_a_new_file() {
    let fx = fx();
    let f = fx.h("nuevo.txt");
    let w = ready(&fx, &f, "x\n");
    let out = go(confirmed(&fx, w)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "archivo escrito: +1/\u{2212}0");
    assert_eq!(fs::read_to_string(&f).expect("leer"), "x\n");
    assert_eq!(names(&fx.env.home), ["nuevo.txt"]);
}

#[tokio::test]
async fn a_file_changed_after_preparing_is_not_overwritten() {
    let fx = fx();
    let f = fx.file("a.txt", "a\nb\n");
    let w = ready(&fx, &f, "a\nc\n");
    let auth = confirmed(&fx, w);
    // Otro proceso lo cambia entre la preparación y la escritura (R-19).
    fs::write(&f, "cambiado por otro\n").expect("cambiar");
    let out = go(auth).await;
    assert_ne!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content
            .contains("el archivo cambió desde que lo aprobaste"),
        "{}",
        out.content
    );
    assert_eq!(fs::read_to_string(&f).expect("leer"), "cambiado por otro\n");
    // Un error no deja el temporal.
    assert_eq!(names(&fx.env.home), ["a.txt"]);
}

#[tokio::test]
async fn a_new_file_that_appears_after_preparing_is_not_overwritten() {
    let fx = fx();
    let f = fx.h("nuevo.txt");
    let w = ready(&fx, &f, "x\n");
    let auth = confirmed(&fx, w);
    fs::write(&f, "llegó antes\n").expect("crear");
    let out = go(auth).await;
    assert_ne!(out.outcome, Outcome::Ok, "{}", out.content);
    assert!(
        out.content
            .contains("el archivo cambió desde que lo aprobaste"),
        "{}",
        out.content
    );
    assert_eq!(fs::read_to_string(&f).expect("leer"), "llegó antes\n");
    assert_eq!(names(&fx.env.home), ["nuevo.txt"]);
}

#[tokio::test]
async fn a_write_keeps_the_mode_of_the_original_and_uses_0644_for_a_new_file() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fx();
    let f = fx.file("a.txt", "a\n");
    fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).expect("chmod");
    let w = ready(&fx, &f, "b\n");
    assert_eq!(go(confirmed(&fx, w)).await.outcome, Outcome::Ok);
    let mode = |p: &Path| fs::metadata(p).expect("stat").permissions().mode() & 0o777;
    assert_eq!(mode(&f), 0o600);

    let n = fx.h("nuevo.txt");
    let w = ready(&fx, &n, "b\n");
    assert_eq!(go(confirmed(&fx, w)).await.outcome, Outcome::Ok);
    assert_eq!(mode(&n), 0o644);
}

#[tokio::test]
async fn an_unprepared_write_is_not_executed() {
    let fx = fx();
    let f = fx.file("a.txt", "viejo\n");
    let out = go(confirmed(&fx, FsAction::write(&f, "nuevo\n"))).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert!(out.content.contains("no preparado"), "{}", out.content);
    assert_eq!(fs::read_to_string(&f).expect("leer"), "viejo\n");
    assert_eq!(names(&fx.env.home), ["a.txt"]);
}

// ---- G2 de U10, ronda 1 ----

// TD M1 y SEC M1: el plan solo vale para la ruta y el contenido con que se preparó.
#[tokio::test]
async fn a_plan_for_another_content_or_path_is_not_executed() {
    let fx = fx();
    let f = fx.file("a.txt", "viejo\n");
    let g = fx.file("b.txt", "otro\n");
    let swapped = |mut w: FsAction, to: &Path, text: &str| {
        if let FsAction::Write { path, content, .. } = &mut w {
            *path = to.to_path_buf();
            *content = text.to_owned();
        }
        w
    };
    for w in [
        swapped(ready(&fx, &f, "nuevo\n"), &f, "cambiado\n"),
        swapped(ready(&fx, &f, "nuevo\n"), &g, "nuevo\n"),
    ] {
        let out = go(confirmed(&fx, w)).await;
        assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
        assert!(out.content.contains("no corresponde"), "{}", out.content);
    }
    assert_eq!(fs::read_to_string(&f).expect("leer"), "viejo\n");
    assert_eq!(fs::read_to_string(&g).expect("leer"), "otro\n");
    assert_eq!(names(&fx.env.home), ["a.txt", "b.txt"], "sin temporales");
}

// TD M2: un `{:?}` del plan o de la acción no vuelca el original.
#[test]
fn the_debug_of_a_prepared_write_does_not_carry_the_original() {
    let fx = fx();
    let f = fx.file("a.txt", "VIEJO-SECRETO\n");
    let w = ready(&fx, &f, "nuevo\n");
    assert!(plan_of(&w).diff().contains("VIEJO-SECRETO"), "control");
    let shown = format!("{w:?}");
    assert!(!shown.contains("VIEJO-SECRETO"), "{shown}");
    assert!(
        shown.contains("added: 1") && shown.contains("removed: 1"),
        "{shown}"
    );
}

// SEC M2: de una ruta protegida, el modelo no sabe por qué no se preparó; de una libre, sí.
#[test]
fn a_protected_path_that_cannot_be_prepared_gives_one_fixed_text() {
    let fx = fx();
    let hidden = PrepareError::Refused("no se pudo preparar el cambio".into());
    let free = fx.file("docs/a.bin", [0xff, 0xfe]);
    assert_eq!(
        prepared(&fx, &free, "x\n"),
        Err(PrepareError::Refused(NOT_TEXT.into()))
    );
    let binary = fx.file(".ssh/known_hosts", [0xff, 0xfe]);
    let same = fx.file(".bashrc", "alias x=y\n");
    let big = fx.file(".ssh/config", vec![b'a'; WRITE_CAP + 1]);
    // Un enlace libre hacia lo protegido es protegido.
    let link = fx.h("docs/enlace");
    symlink(&binary, &link).expect("symlink");
    for (path, content) in [
        (&binary, "x\n"),
        (&same, "alias x=y\n"),
        (&big, "x\n"),
        (&link, "x\n"),
    ] {
        assert_eq!(
            prepared(&fx, path, content),
            Err(hidden.clone()),
            "{path:?}"
        );
    }
    // Un fallo de disco también se oculta, pero sigue siendo `Failed`. Root lee el `0o000`: ahí
    // no hay fallo que probar (G2 de F2, PT M-3).
    if rustix::process::geteuid().is_root() {
        eprintln!("se salta el fallo de disco: root lee los archivos en modo 0o000");
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let closed = fx.file(".ssh/cerrado", "x\n");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("chmod 000");
    assert_eq!(
        prepared(&fx, &closed, "y\n"),
        Err(PrepareError::Failed("no se pudo preparar el cambio".into()))
    );
}

// SF M1: el motivo llega con su tipo, para que `gate` haga la fila que toca.
#[test]
fn prepare_tells_forbidden_refused_and_failed_apart() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fx();
    fx.file(".ssh/authorized_keys", "CLAVE\n");
    symlink(fx.h(".ssh"), fx.h("atajo")).expect("symlink");
    assert!(matches!(
        prepared(&fx, &fx.h("atajo/authorized_keys"), "x\n"),
        Err(PrepareError::Forbidden(_))
    ));
    let bin = fx.file("a.bin", [0xff]);
    assert!(matches!(
        prepared(&fx, &bin, "x\n"),
        Err(PrepareError::Refused(_))
    ));
    assert_eq!(
        fs::read_to_string(fx.h(".ssh/authorized_keys")).expect("leer"),
        "CLAVE\n"
    );
    // Root lee el `0o000`: ahí no hay fallo que probar (G2 de F2, PT M-3).
    if rustix::process::geteuid().is_root() {
        eprintln!("se salta el fallo de disco: root lee los archivos en modo 0o000");
        return;
    }
    let closed = fx.file("cerrado.txt", "x\n");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("chmod 000");
    assert_eq!(
        prepared(&fx, &closed, "y\n"),
        Err(PrepareError::Failed("no hay permiso para abrirlo".into()))
    );
}

// SF M3: tras el `rename` el archivo ya cambió: un `fsync` fallido de la carpeta no es un error.
#[test]
fn a_failed_folder_fsync_after_the_rename_is_still_a_success_with_a_warning() {
    let fx = fx();
    let f = fx.file("a.txt", "a\n");
    let w = ready(&fx, &f, "b\n");
    let plan = plan_of(&w);
    assert_eq!(written(plan, Ok(()), &f), "archivo escrito: +1/\u{2212}1");
    assert_eq!(
        written(plan, Err(Errno::IO), &f),
        "archivo escrito: +1/\u{2212}1; no se pudo confirmar en disco"
    );
}

// SF B6: escribir lo mismo que ya hay no pide aprobación; un archivo nuevo vacío sí se prepara.
#[test]
fn writing_the_same_content_is_refused_without_asking() {
    let fx = fx();
    let f = fx.file("a.txt", "igual\n");
    assert_eq!(
        prepared(&fx, &f, "igual\n"),
        Err(PrepareError::Refused(
            "no hay cambios; no se escribió".into()
        ))
    );
    assert!(prepared(&fx, &fx.h("vacio.txt"), "").is_ok());
    assert_eq!(names(&fx.env.home), ["a.txt"]);
}

// PT M: el mismo tamaño y el mismo `mtime` no bastan; cuenta el inodo.
#[tokio::test]
async fn a_replacement_with_the_same_size_and_mtime_but_another_inode_is_stale() {
    let fx = fx();
    let f = fx.file("a.txt", "abc\n");
    let auth = confirmed(&fx, ready(&fx, &f, "xyz\n"));
    let mtime = fs::metadata(&f).expect("stat").modified().expect("mtime");
    let other = fx.file("otro.txt", "ABC\n");
    fs::File::options()
        .write(true)
        .open(&other)
        .expect("abrir")
        .set_modified(mtime)
        .expect("mtime");
    fs::rename(&other, &f).expect("sustituir");
    let out = go(auth).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("cambió desde que lo aprobaste"),
        "{}",
        out.content
    );
    assert_eq!(fs::read_to_string(&f).expect("leer"), "ABC\n");
    assert_eq!(names(&fx.env.home), ["a.txt"]);
}

// PT M: un cambio que solo toca `ctime` (chmod y vuelta) también invalida el sello.
#[tokio::test]
async fn a_change_of_only_the_ctime_is_stale() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fx();
    let f = fx.file("a.txt", "abc\n");
    let auth = confirmed(&fx, ready(&fx, &f, "xyz\n"));
    let mode = fs::metadata(&f).expect("stat").permissions().mode();
    // `ctime` va por ticks del reloj del núcleo (hasta 10 ms): sin esperar, podría no cambiar.
    std::thread::sleep(Duration::from_millis(30));
    fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).expect("chmod");
    fs::set_permissions(&f, fs::Permissions::from_mode(mode)).expect("chmod de vuelta");
    let out = go(auth).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.contains("cambió desde que lo aprobaste"),
        "{}",
        out.content
    );
    assert_eq!(fs::read_to_string(&f).expect("leer"), "abc\n");
}

// M7d-2b P2: si el origen no cabe en el destino, se rechaza antes de crear nada. El origen es
// disperso (no ocupa disco) y el token llega ya cancelado: sin la comprobación, el bucle sale por
// la cancelación («copia cancelada») en vez de por falta de espacio.
#[test]
fn copy_file_refuses_before_creating_anything_when_it_does_not_fit() {
    let fx = fx();
    let src = fx.h("grande.bin");
    let dest = fx.dir("destino");
    let st = rustix::fs::statvfs(&dest).expect("statvfs");
    let size = st.f_bavail * st.f_frsize + (1 << 30);
    let file = File::create(&src).expect("crear origen");
    if let Err(e) = file.set_len(size) {
        return skip(
            "copy_file_refuses_before_creating_anything_when_it_does_not_fit",
            &format!("el sistema de archivos no admite {size} bytes dispersos: {e}"),
        );
    }
    let dir = openat(CWD, &dest, SUBDIR, Mode::empty()).expect("destino");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = copy_file(
        File::open(&src).expect("abrir origen").into(),
        0o644,
        dir.as_fd(),
        OsStr::new("b.bin"),
        &dest.join("b.bin"),
        &cancel,
    )
    .expect_err("no cabe: debía rechazarse");
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(out.content.contains("no hay espacio"), "{}", out.content);
    assert!(!dest.join("b.bin").exists(), "se creó el destino");
}

// M7d-2b P3: el archivo nuevo debe quedar en el grupo del original, no en el egid del proceso.
#[tokio::test]
async fn write_keeps_the_group_of_the_original() {
    use std::os::unix::fs::MetadataExt;
    let egid = rustix::process::getegid();
    let Some(other) = rustix::process::getgroups()
        .expect("getgroups")
        .into_iter()
        .find(|g| *g != egid)
    else {
        return skip(
            "write_keeps_the_group_of_the_original",
            "el usuario no tiene un grupo suplementario distinto del egid",
        );
    };
    let fx = fx();
    let f = fx.file("a.txt", "abc\n");
    rustix::fs::chown(&f, None, Some(other)).expect("chown del grupo");
    let auth = confirmed(&fx, ready(&fx, &f, "xyz\n"));
    let out = go(auth).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(fs::read_to_string(&f).expect("leer"), "xyz\n");
    assert_eq!(fs::metadata(&f).expect("stat").gid(), other.as_raw());
}

// M7d-2b P2: copiar deja al menos `MIN_FREE` libre, sin desbordar con tamaños enormes.
#[test]
fn room_keeps_min_free() {
    assert!(room(0, MIN_FREE));
    assert!(!room(1, MIN_FREE));
    assert!(!room(u64::MAX, u64::MAX));
}

// G2 de M7d-2b (R M1): sin ser del grupo del original, `fchown` da `EPERM`; no se escribe, y el texto
// dice por qué.
#[tokio::test]
async fn write_to_a_file_of_a_foreign_group_fails_closed_and_says_why() {
    let test = "write_to_a_file_of_a_foreign_group_fails_closed_and_says_why";
    if rustix::process::geteuid().is_root() {
        return skip(test, "root puede cambiar el grupo a cualquiera");
    }
    let egid = rustix::process::getegid();
    let groups = rustix::process::getgroups().expect("getgroups");
    let Some(foreign) = (0..u16::MAX.into())
        .map(rustix::fs::Gid::from_raw)
        .find(|g| *g != egid && !groups.contains(g))
    else {
        return skip(test, "el usuario está en todos los grupos");
    };
    let fx = fx();
    let f = fx.file("a.txt", "abc\n");
    let mut action = ready(&fx, &f, "xyz\n");
    match &mut action {
        FsAction::Write {
            plan: Some(crate::tools::WritePlan {
                seal: Some(seal), ..
            }),
            ..
        } => seal.gid = foreign.as_raw(),
        other => panic!("sin sello: {other:?}"),
    }
    let out = go(confirmed(&fx, action)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(
        out.content,
        "el original es de un grupo al que Dayana no pertenece; no se escribió para no cambiarle el grupo"
    );
    assert_eq!(fs::read_to_string(&f).expect("leer"), "abc\n");
    assert_eq!(names(&fx.env.home), ["a.txt"], "quedó el temporal");
}

// G2 de M7d-2b (PT M3): la copia de una carpeta se para en el archivo que no cabe y dice cuánto
// copió. El orden de lectura decide si el pequeño se copió antes: no se mira.
#[test]
fn copy_of_a_folder_with_a_file_that_does_not_fit_stops_with_no_space() {
    let test = "copy_of_a_folder_with_a_file_that_does_not_fit_stops_with_no_space";
    let fx = fx();
    let src = fx.dir("carpeta");
    fx.file("carpeta/poco.txt", "x");
    let st = rustix::fs::statvfs(&fx.env.home).expect("statvfs");
    let size = st.f_bavail * st.f_frsize + (1 << 30);
    let big = File::create(src.join("grande.bin")).expect("crear el disperso");
    if let Err(e) = big.set_len(size) {
        return skip(
            test,
            &format!("el sistema de archivos no admite {size} bytes dispersos: {e}"),
        );
    }
    let dest = fx.h("copia");
    let ctx = Ctx {
        env: fx.env.clone(),
        approved: false,
        cancel: CancellationToken::new(),
    };
    // Red de seguridad: sin la comprobación, el disperso se copiaría entero (en /tmp, a la RAM);
    // se cancela al pasar de 64 MiB y la prueba falla por «copia cancelada».
    let finished = std::sync::atomic::AtomicBool::new(false);
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            while !finished.load(std::sync::atomic::Ordering::Relaxed) {
                if fs::metadata(dest.join("grande.bin")).is_ok_and(|m| m.len() > 64 << 20) {
                    ctx.cancel.cancel();
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let out = work(copy_to(&src, &dest), &ctx);
        finished.store(true, std::sync::atomic::Ordering::Relaxed);
        out
    });
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert!(
        out.content.starts_with("copia incompleta: ") && out.content.contains(" copiada"),
        "{}",
        out.content
    );
    assert!(out.content.contains("no hay espacio"), "{}", out.content);
    assert!(!dest.join("grande.bin").exists(), "se creó el que no cabe");
}

// G2 de M7d-2b (PT M4, SF B2): si `bavail * frsize` desborda, no se sabe cuánto hay: 0 libres.
#[test]
fn free_space_fails_closed_when_it_overflows() {
    let mut st = rustix::fs::statvfs(Path::new("/")).expect("statvfs");
    (st.f_bavail, st.f_frsize) = (3, 4096);
    assert_eq!(free_space(&st), 3 * 4096);
    st.f_bavail = u64::MAX;
    assert_eq!(free_space(&st), 0);
}
