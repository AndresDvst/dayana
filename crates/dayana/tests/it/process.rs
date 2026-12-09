#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)]
// en pruebas, un fallo de preparación debe abortar con mensaje
// Este binario de pruebas no barre (`reaper::sweep`): lanzar sin el registro no le quita un hijo a
// nadie.
#![allow(clippy::disallowed_methods)]
//! F2-U15b: `process_list` y `process_kill`. `/proc` falso en un `TempDir`; el `/proc` real solo se
//! lee, y la única señal va a un `sleep` hijo de la propia prueba.

use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::Duration;

use dayana::exec::{Executor, RealRunner};
use dayana::policy::risk::PolicyEnv;
use dayana::policy::{Authorized, authorize};
use dayana::tools::process::{ProcInfo, ancestors_in, kill_in, list_in, read_info_in, refusal};
use dayana::tools::{Action, SystemAction};
use dayana_common::db::Outcome;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

const OWN: u32 = 1000;
const NOT_MINE: &str = "ese proceso no es tuyo; no se cerró";
const UNKNOWN: &str = "no se pudo comprobar qué proceso es; no se cerró";
const MYSELF: &str = "no puedo cerrarme a mí misma";
const NO_SUCH: &str = "no existe ningún proceso con ese número";

/// `uid` es el de los cuatro campos de `Uid:`.
fn info(exe: Option<&str>, uid: Option<u32>, pid: u32) -> ProcInfo {
    ProcInfo {
        pid,
        uids: uid.map(|u| [u; 4]),
        name: exe.unwrap_or("x").to_string(),
        exe: exe.map(str::to_string),
        rss_kb: Some(1),
    }
}

/// Crea `<root>/<pid>/status` con el mismo uid en los cuatro campos y, si `exe` es `Some`, el
/// enlace `exe`.
fn proc_entry(
    root: &Path,
    pid: u32,
    name: &str,
    uid: u32,
    ppid: u32,
    rss_kb: Option<u64>,
    exe: Option<&str>,
) {
    proc_entry_uids(root, pid, name, [uid; 4], ppid, rss_kb, exe);
}

/// Como [`proc_entry`], con los cuatro uid (real, efectivo, guardado y de archivos) a elegir.
fn proc_entry_uids(
    root: &Path,
    pid: u32,
    name: &str,
    uids: [u32; 4],
    ppid: u32,
    rss_kb: Option<u64>,
    exe: Option<&str>,
) {
    let d = root.join(pid.to_string());
    fs::create_dir_all(&d).expect("dir");
    let rss = rss_kb.map_or(String::new(), |k| format!("VmRSS:\t{k} kB\n"));
    let [r, e, s, f] = uids;
    fs::write(
        d.join("status"),
        format!("Name:\t{name}\nUid:\t{r}\t{e}\t{s}\t{f}\nPPid:\t{ppid}\n{rss}"),
    )
    .expect("status");
    if let Some(e) = exe {
        symlink(e, d.join("exe")).expect("exe");
    }
}

// ---- 1. refusal ----

#[test]
fn refusal_table() {
    let anc = [50, 10, 1];
    let own = MYSELF;
    let not_mine = NOT_MINE;
    let unknown = UNKNOWN;
    for exe in [
        "gnome-shell",
        "gnome-session-binary",
        "pipewire-pulse",
        "wireplumber",
        "Xwayland",
        "polkit-gnome-authentication-agent-1",
        "gdm-x-session",
        "systemd",
        "dbus-daemon",
        "GNOME-SHELL",
        // Ampliación del usuario (2026-11-12).
        "gnome-keyring-daemon",
        "ssh-agent",
        "gpg-agent",
        "pkexec",
        "sudo",
        "xdg-desktop-portal",
        "at-spi-bus-launcher",
        "at-spi2-registryd",
        "ibus-daemon",
        "gsd-power",
        "gvfsd-fuse",
        "sshd-session",
        "gcr-ssh-agent",
        "gcr-prompter",
    ] {
        let r = refusal(&info(Some(exe), Some(OWN), 300), OWN, &anc);
        let msg = r.unwrap_or_else(|| panic!("{exe} debe rechazarse"));
        // <nombre> es el del exe tal como llega (en `info`, Name == exe).
        assert_eq!(
            msg,
            format!("es un proceso del sistema ({exe}); no se cierra"),
            "{exe}"
        );
    }
    assert_eq!(
        refusal(&info(Some("dayana"), Some(OWN), 300), OWN, &anc).as_deref(),
        Some(own)
    );
    assert_eq!(
        refusal(&info(Some("dayana-ui"), Some(OWN), 300), OWN, &anc).as_deref(),
        Some(own)
    );
    assert_eq!(
        refusal(&info(Some("firefox"), Some(0), 300), OWN, &anc).as_deref(),
        Some(not_mine)
    );
    assert_eq!(
        refusal(&info(Some("firefox"), None, 300), OWN, &anc).as_deref(),
        Some(not_mine)
    );
    assert_eq!(
        refusal(&info(None, Some(OWN), 300), OWN, &anc).as_deref(),
        Some(unknown)
    );
    assert_eq!(
        refusal(&info(Some("firefox"), Some(OWN), 50), OWN, &anc).as_deref(),
        Some("Dayana depende de ese proceso; no se cierra")
    );
    assert_eq!(
        refusal(&info(Some("firefox"), Some(OWN), 300), OWN, &anc),
        None
    );
}

#[test]
fn refusal_needs_all_four_uids_to_be_own() {
    // Setuid de root lanzado por el usuario (`pkexec`, `sudo`): uid real propio, efectivo de root.
    for uids in [[OWN, 0, 0, 0], [0, OWN, OWN, OWN], [OWN, OWN, OWN, 0]] {
        let p = ProcInfo {
            uids: Some(uids),
            ..info(Some("firefox"), Some(OWN), 300)
        };
        assert_eq!(refusal(&p, OWN, &[]).as_deref(), Some(NOT_MINE), "{uids:?}");
    }
}

#[test]
fn refusal_uses_exe_not_name() {
    // `Name:` lo elige el propio proceso; `exe`, no.
    let disguised = ProcInfo {
        name: "gnome-shell".to_owned(),
        ..info(Some("firefox"), Some(OWN), 300)
    };
    assert_eq!(refusal(&disguised, OWN, &[]), None);
    let renamed = ProcInfo {
        name: "firefox".to_owned(),
        ..info(Some("gnome-shell"), Some(OWN), 300)
    };
    assert_eq!(
        refusal(&renamed, OWN, &[]).as_deref(),
        Some("es un proceso del sistema (gnome-shell); no se cierra")
    );
}

#[test]
fn refusal_order() {
    let anc = [300, 1];
    // Ajeno gana a todo: a D-3, a `dayana`, a un `exe` ilegible y a ser antecesor.
    for exe in [Some("systemd"), Some("dayana"), None] {
        assert_eq!(
            refusal(&info(exe, Some(0), 300), OWN, &anc).as_deref(),
            Some(NOT_MINE),
            "{exe:?}"
        );
    }
    // Un `exe` ilegible gana a ser antecesor; `dayana` y D-3, también.
    assert_eq!(
        refusal(&info(None, Some(OWN), 300), OWN, &anc).as_deref(),
        Some(UNKNOWN)
    );
    assert_eq!(
        refusal(&info(Some("dayana"), Some(OWN), 300), OWN, &anc).as_deref(),
        Some(MYSELF)
    );
    assert_eq!(
        refusal(&info(Some("systemd"), Some(OWN), 300), OWN, &anc).as_deref(),
        Some("es un proceso del sistema (systemd); no se cierra")
    );
}

#[test]
fn refusal_prefix_not_substring() {
    for exe in [
        "gdbserver",
        "mydbus",
        "my-systemd",
        "firefox-gdm",
        "sud",
        "xdg",
    ] {
        assert_eq!(
            refusal(&info(Some(exe), Some(OWN), 300), OWN, &[]),
            None,
            "{exe}"
        );
    }
    for exe in ["Dayana", "DAYANA-UI"] {
        assert_eq!(
            refusal(&info(Some(exe), Some(OWN), 300), OWN, &[]).as_deref(),
            Some(MYSELF),
            "{exe}"
        );
    }
}

// ---- 2. read_info_in ----

#[test]
fn read_info_reads_status_and_exe() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(
        d.path(),
        100,
        "firefox",
        1000,
        7,
        Some(524_288),
        Some("/usr/bin/firefox"),
    );
    let i = read_info_in(d.path(), 100).expect("leer");
    assert_eq!(i.pid, 100);
    assert_eq!(i.uids, Some([1000; 4]));
    assert_eq!(i.name, "firefox");
    assert_eq!(i.exe.as_deref(), Some("firefox"));
    assert_eq!(i.rss_kb, Some(524_288));
}

#[test]
fn read_info_strips_deleted_suffix() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(
        d.path(),
        101,
        "foo",
        1000,
        7,
        Some(10),
        Some("/usr/bin/foo (deleted)"),
    );
    let i = read_info_in(d.path(), 101).expect("leer");
    assert_eq!(i.exe.as_deref(), Some("foo"));
}

#[test]
fn read_info_kernel_thread_has_no_exe_nor_rss() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(d.path(), 2, "kthreadd", 0, 0, None, None);
    let i = read_info_in(d.path(), 2).expect("leer");
    assert_eq!(i.exe, None);
    assert_eq!(i.rss_kb, None);
}

#[test]
fn read_info_keeps_the_four_uids_and_rejects_malformed_ones() {
    let d = TempDir::new().expect("tempdir");
    proc_entry_uids(
        d.path(),
        70,
        "a",
        [OWN, 0, 0, 0],
        1,
        Some(1),
        Some("/bin/a"),
    );
    assert_eq!(
        read_info_in(d.path(), 70).expect("leer").uids,
        Some([OWN, 0, 0, 0])
    );
    proc_entry_uids(
        d.path(),
        71,
        "b",
        [0, OWN, OWN, OWN],
        1,
        Some(1),
        Some("/bin/b"),
    );
    assert_eq!(
        read_info_in(d.path(), 71).expect("leer").uids,
        Some([0, OWN, OWN, OWN])
    );
    for (pid, uid_line) in [
        (72, "Uid:\t1000\n"),
        (73, "Uid:\tx\tx\tx\tx\n"),
        (74, "Uid:\t1\t2\t3\t4\t5\n"),
        (75, ""),
    ] {
        let p = d.path().join(pid.to_string());
        fs::create_dir_all(&p).expect("dir");
        fs::write(p.join("status"), format!("Name:\tc\n{uid_line}PPid:\t1\n")).expect("status");
        assert_eq!(
            read_info_in(d.path(), pid).expect("leer").uids,
            None,
            "{uid_line:?}"
        );
    }
}

#[test]
fn read_info_accepts_a_name_that_is_not_utf8() {
    let d = TempDir::new().expect("tempdir");
    let p = d.path().join("60");
    fs::create_dir_all(&p).expect("dir");
    let mut status = b"Name:\tfoo\xffbar\n".to_vec();
    status.extend_from_slice(format!("Uid:\t{OWN}\t{OWN}\t{OWN}\t{OWN}\nPPid:\t1\n").as_bytes());
    fs::write(p.join("status"), status).expect("status");
    let i = read_info_in(d.path(), 60).expect("leer");
    assert_eq!(i.name, "foo\u{FFFD}bar");
    assert_eq!(i.uids, Some([OWN; 4]));
}

#[test]
fn read_info_missing_pid_is_error() {
    let d = TempDir::new().expect("tempdir");
    assert!(read_info_in(d.path(), 4242).is_err());
}

// ---- 3. ancestors_in ----

#[test]
fn ancestors_follow_ppid_up_to_init() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(d.path(), 300, "a", 1000, 50, Some(1), Some("/bin/a"));
    proc_entry(d.path(), 50, "b", 1000, 10, Some(1), Some("/bin/b"));
    proc_entry(d.path(), 10, "c", 1000, 1, Some(1), Some("/bin/c"));
    proc_entry(d.path(), 1, "init", 0, 0, Some(1), Some("/sbin/init"));
    assert_eq!(ancestors_in(d.path(), 300), vec![50, 10, 1]);
}

#[test]
fn ancestors_terminate_on_cycle() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(d.path(), 10, "a", 1000, 20, Some(1), Some("/bin/a"));
    proc_entry(d.path(), 20, "b", 1000, 10, Some(1), Some("/bin/b"));
    let v = ancestors_in(d.path(), 10);
    assert!(
        v.len() <= 4096,
        "el ciclo debe cortarse: {} elementos",
        v.len()
    );
    assert_eq!(v, vec![20]);
}

#[test]
fn ancestors_stop_before_parent_zero() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(d.path(), 300, "a", 1000, 50, Some(1), Some("/bin/a"));
    proc_entry(d.path(), 50, "b", 1000, 0, Some(1), Some("/bin/b"));
    assert_eq!(ancestors_in(d.path(), 300), vec![50]);
}

#[test]
fn ancestors_are_capped_at_64() {
    let d = TempDir::new().expect("tempdir");
    // 1000 → 1001 → … → 1100, sin llegar al 1.
    for pid in 1000..1100u32 {
        proc_entry(d.path(), pid, "p", 1000, pid + 1, Some(1), Some("/bin/p"));
    }
    let expected: Vec<u32> = (1001..=1064).collect();
    assert_eq!(ancestors_in(d.path(), 1000), expected);
}

#[test]
fn ancestors_stop_on_unreadable_ppid() {
    let d = TempDir::new().expect("tempdir");
    let p = d.path().join("10");
    fs::create_dir_all(&p).expect("dir");
    fs::write(p.join("status"), "Name:\ta\nPPid:\tnope\n").expect("status");
    assert!(ancestors_in(d.path(), 10).is_empty());
    assert!(ancestors_in(d.path(), 999).is_empty());
}

// ---- 4. list_in ----

#[test]
fn list_shows_only_own_sorted_by_rss() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(
        d.path(),
        11,
        "small",
        1000,
        1,
        Some(1024),
        Some("/bin/small"),
    );
    proc_entry(
        d.path(),
        1234,
        "firefox",
        1000,
        1,
        Some(524_288),
        Some("/usr/bin/firefox"),
    );
    proc_entry(d.path(), 12, "mid", 1000, 1, Some(10_240), Some("/bin/mid"));
    proc_entry(
        d.path(),
        13,
        "otherguy",
        0,
        1,
        Some(9_999_999),
        Some("/bin/other"),
    );
    let out = list_in(d.path(), OWN);
    assert_eq!(out.outcome, Outcome::Ok);
    let lines: Vec<&str> = out.content.lines().collect();
    assert_eq!(lines.len(), 3, "{}", out.content);
    assert_eq!(lines[0], "1234 · firefox · 512 MB");
    assert!(lines[1].starts_with("12 · mid"), "{}", lines[1]);
    assert!(lines[2].starts_with("11 · small"), "{}", lines[2]);
    assert!(!out.content.contains("otherguy"));
}

#[test]
fn list_caps_at_30_lines() {
    let d = TempDir::new().expect("tempdir");
    for i in 0..35u32 {
        proc_entry(
            d.path(),
            100 + i,
            "p",
            1000,
            1,
            Some(1000 + u64::from(i)),
            Some("/bin/p"),
        );
    }
    let out = list_in(d.path(), OWN);
    assert_eq!(out.content.lines().count(), 30);
    // Los 30 con más RSS: el de menor RSS (pid 100) queda fuera.
    assert!(!out.content.lines().any(|l| l.starts_with("100 ")));
}

#[test]
fn list_sanitizes_control_chars_in_name() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(
        d.path(),
        20,
        "foo\x07bar",
        1000,
        1,
        Some(2048),
        Some("/bin/foo"),
    );
    let out = list_in(d.path(), OWN);
    assert!(out.content.contains("foo\u{FFFD}bar"), "{:?}", out.content);
    assert!(!out.content.contains('\x07'));
}

#[test]
fn list_none_of_mine() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(d.path(), 13, "other", 0, 1, Some(100), Some("/bin/other"));
    let out = list_in(d.path(), OWN);
    assert_eq!(out.content, "no hay procesos tuyos");
}

#[test]
fn list_ignores_kernel_threads() {
    let d = TempDir::new().expect("tempdir");
    // Los hilos del núcleo son de root, sin `exe` ni `VmRSS`.
    proc_entry(d.path(), 2, "kthreadd", 0, 0, None, None);
    proc_entry(d.path(), 30, "real", 1000, 1, Some(2048), Some("/bin/real"));
    let out = list_in(d.path(), OWN);
    assert!(!out.content.contains("kthreadd"), "{}", out.content);
    assert_eq!(out.content.lines().count(), 1, "{}", out.content);
}

// G2 de F2, SF B4: uno propio sin `VmRSS` legible no desaparece en silencio.
#[test]
fn list_counts_an_own_process_without_vmrss_as_unreadable() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(d.path(), 31, "sinrss", 1000, 1, None, Some("/bin/sinrss"));
    proc_entry(d.path(), 30, "real", 1000, 1, Some(2048), Some("/bin/real"));
    let out = list_in(d.path(), OWN);
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content.lines().collect::<Vec<_>>(),
        ["30 · real · 2 MB", "(1 proceso no se pudo leer)"]
    );
    // Si es el único, «no hay procesos tuyos» sería falso.
    let d = TempDir::new().expect("tempdir");
    proc_entry(d.path(), 31, "sinrss", 1000, 1, None, Some("/bin/sinrss"));
    assert_eq!(list_in(d.path(), OWN).outcome, Outcome::Error);
}

#[test]
fn list_with_every_process_unreadable_is_an_error() {
    let d = TempDir::new().expect("tempdir");
    // El `status` existe, pero sin `Name:` no se puede interpretar.
    for pid in [40, 41] {
        let p = d.path().join(pid.to_string());
        fs::create_dir_all(&p).expect("dir");
        fs::write(p.join("status"), "Uid:\t1000\t1000\t1000\t1000\n").expect("status");
    }
    // «no hay procesos tuyos» sería falso: no se sabe.
    let out = list_in(d.path(), OWN);
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, "no se pudo leer la lista de procesos");
    // Con uno legible, la lista vale con ese, y dice cuántos faltan.
    proc_entry(d.path(), 42, "real", OWN, 1, Some(2048), Some("/bin/real"));
    let out = list_in(d.path(), OWN);
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        "42 · real · 2 MB\n(2 procesos no se pudieron leer)"
    );
    // Sin `/proc` que leer, también es un error.
    let out = list_in(&d.path().join("no-existe"), OWN);
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
}

#[test]
fn list_skips_processes_that_ended_mid_read() {
    // Carpeta sin `status`: el proceso terminó entre `read_dir` y la lectura, no es un fallo.
    let d = TempDir::new().expect("tempdir");
    fs::create_dir_all(d.path().join("50")).expect("dir");
    let out = list_in(d.path(), OWN);
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "no hay procesos tuyos");
}

#[test]
fn list_leaves_out_setuid_and_counts_a_malformed_uid() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(d.path(), 30, "real", OWN, 1, Some(2048), Some("/bin/real"));
    // Setuid de root lanzados por el usuario: no son suyos, y tampoco faltan.
    proc_entry_uids(
        d.path(),
        31,
        "setuid",
        [OWN, 0, 0, 0],
        1,
        Some(4096),
        Some("/usr/bin/x"),
    );
    proc_entry_uids(
        d.path(),
        32,
        "raro",
        [0, OWN, OWN, OWN],
        1,
        Some(4096),
        Some("/usr/bin/y"),
    );
    let out = list_in(d.path(), OWN);
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "30 · real · 2 MB");
    // Un `Uid:` mal formado no se sabe de quién es: cuenta como ilegible.
    let p = d.path().join("33");
    fs::create_dir_all(&p).expect("dir");
    fs::write(
        p.join("status"),
        "Name:\tmal\nUid:\t1000\nPPid:\t1\nVmRSS:\t8192 kB\n",
    )
    .expect("status");
    let out = list_in(d.path(), OWN);
    assert_eq!(out.content, "30 · real · 2 MB\n(1 proceso no se pudo leer)");
}

#[test]
fn list_marks_protected_processes() {
    let d = TempDir::new().expect("tempdir");
    proc_entry(
        d.path(),
        40,
        "gnome-shell",
        OWN,
        1,
        Some(300 * 1024),
        Some("/usr/bin/gnome-shell"),
    );
    proc_entry(
        d.path(),
        41,
        "dayana",
        OWN,
        1,
        Some(200 * 1024),
        Some("/usr/bin/dayana"),
    );
    // No volcable (como `ssh-agent`): sin `exe` legible, `kill_in` tampoco lo cierra.
    proc_entry(d.path(), 42, "ssh-agent", OWN, 1, Some(100 * 1024), None);
    // El nombre no cuenta: solo el `exe`.
    proc_entry(
        d.path(),
        43,
        "gnome-shell",
        OWN,
        1,
        Some(50 * 1024),
        Some("/usr/lib/firefox/firefox"),
    );
    let out = list_in(d.path(), OWN);
    assert_eq!(
        out.content,
        "40 · gnome-shell · 300 MB (protegido)\n\
         41 · dayana · 200 MB (protegido)\n\
         42 · ssh-agent · 100 MB (protegido)\n\
         43 · gnome-shell · 50 MB"
    );
}

#[test]
fn list_ignores_non_numeric_entries() {
    let d = TempDir::new().expect("tempdir");
    for dir in ["self", "sys", "thread-self"] {
        fs::create_dir_all(d.path().join(dir)).expect("dir");
    }
    fs::write(d.path().join("uptime"), "1.0 2.0\n").expect("uptime");
    let out = list_in(d.path(), OWN);
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(out.content, "no hay procesos tuyos");
    proc_entry(d.path(), 30, "real", OWN, 1, Some(2048), Some("/bin/real"));
    assert_eq!(list_in(d.path(), OWN).content, "30 · real · 2 MB");
}

// ---- 5-7. kill_in con el /proc real ----

/// Hijo `sleep` que se mata y se recoge al soltarlo, aunque la prueba falle.
struct Sleeper(Child);

impl Sleeper {
    /// `spawn` vuelve en cuanto el hijo llama a `execve`, antes de que el núcleo le cambie el `mm` y
    /// el nombre: hasta entonces `/proc` da el `exe` y el `Name:` de la prueba. El nombre se pone el
    /// último, así que se espera a él.
    fn spawn() -> Self {
        let s = Self(
            Command::new("sleep")
                .arg("1000")
                .spawn()
                .expect("lanzar sleep"),
        );
        let status = format!("/proc/{}/status", s.0.id());
        for _ in 0..5000 {
            if fs::read_to_string(&status).is_ok_and(|st| st.starts_with("Name:\tsleep\n")) {
                return s;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("sleep no terminó su execve en 5 s");
    }

    /// Espera acotada (cada 10 ms, como mucho 2 s): si la señal no llegó, falla en vez de colgarse.
    fn wait_exit(&mut self) -> ExitStatus {
        wait_exit(&mut self.0)
    }

    /// Sigue vivo tras 100 ms: una señal enviada por error ya lo habría terminado.
    fn assert_alive(&mut self) {
        for _ in 0..10 {
            let state = self.0.try_wait().expect("try_wait");
            assert!(state.is_none(), "no debía recibir ninguna señal: {state:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn wait_exit(child: &mut Child) -> ExitStatus {
    for _ in 0..200 {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return status;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("el proceso no terminó en 2 s");
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        // Si ya terminó, `kill` falla y no importa; `wait` lo recoge siempre.
        if self.0.kill().is_err() {
            // ya estaba muerto
        }
        if self.0.wait().is_err() {
            // ya recogido
        }
    }
}

/// `process_kill` de `pid` autorizada: es `Allow` mientras no sea el demonio, 0, 1 ni pase de `i32`.
fn kill_auth(env: &PolicyEnv, pid: u32) -> Authorized {
    authorize(Action::System(SystemAction::ProcessKill { pid }), env, None)
        .expect("`process_kill` es Allow")
}

fn real_env() -> PolicyEnv {
    PolicyEnv {
        home: std::env::temp_dir(),
        config_dir: std::env::temp_dir().join(".config/dayana"),
        data_dir: std::env::temp_dir().join(".local/share/dayana"),
        uid: rustix::process::getuid().as_raw(),
        daemon_pid: std::process::id(),
        tainted: false,
        apps_off: dayana_common::config::AppsOff::default(),
        recent: dayana::policy::risk::Recent::default(),
        claude_sig: dayana::policy::risk::ClaudeSig::Trusted,
    }
}

#[tokio::test]
async fn kill_sends_sigterm_to_own_child() {
    let mut s = Sleeper::spawn();
    let pid = s.0.id();
    let out = kill_in(Path::new("/proc"), &kill_auth(&real_env(), pid)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(
        out.content,
        format!("enviada la orden de cerrar a {pid} (sleep)")
    );
    let status = s.wait_exit();
    assert_eq!(
        status.signal(),
        Some(15),
        "debe morir por SIGTERM: {status:?}"
    );
}

#[tokio::test]
async fn kill_nonexistent_pid_is_error() {
    let mut c = Command::new("true").spawn().expect("lanzar true");
    let pid = c.id();
    assert!(wait_exit(&mut c).success());
    let out = kill_in(Path::new("/proc"), &kill_auth(&real_env(), pid)).await;
    assert_eq!(out.outcome, Outcome::Error);
    assert_eq!(out.content, "no existe ningún proceso con ese número");
}

// 0, 2^31 y el propio demonio ya no llegan a `kill_in`: `authorize` los niega
// (`matar_un_proceso_protegido_esta_prohibido` en `tests/security.rs`), y la defensa de dentro se
// prueba en las pruebas de unidad de `tools::process` (G2 de F2, TD M2).

#[tokio::test]
async fn kill_precancelled_does_not_signal() {
    let mut s = Sleeper::spawn();
    let pid = s.0.id();
    let auth = authorize(
        Action::System(SystemAction::ProcessKill { pid }),
        &real_env(),
        None,
    )
    .expect("`process_kill` es Allow");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let out = Executor::new(RealRunner).run(auth, &cancel).await;
    assert_eq!(out.outcome, Outcome::Cancelled, "{}", out.content);
    s.assert_alive();
}

// ---- 8. kill_in con la cadena de padres del demonio incompleta ----

/// PID del demonio ficticio: mayor que `pid_max` (4 194 304), así que no es ningún proceso real.
const FAKE_DAEMON: u32 = 9_000_000;

/// `/proc` falso con el `sleep` real (el pidfd sí es de verdad, y es lo único que puede recibir la
/// señal) y un demonio ficticio cuyo padre es `daemon_ppid`: con 1, la cadena llega al 1.
fn fake_proc(
    sleep_pid: u32,
    uids: [u32; 4],
    exe: &str,
    sleep_ppid: u32,
    daemon_ppid: u32,
) -> TempDir {
    let d = TempDir::new().expect("tempdir");
    proc_entry_uids(
        d.path(),
        sleep_pid,
        "sleep",
        uids,
        sleep_ppid,
        Some(100),
        Some(exe),
    );
    proc_entry_uids(
        d.path(),
        FAKE_DAEMON,
        "dayana",
        [uids[0]; 4],
        daemon_ppid,
        Some(100),
        Some("/usr/bin/dayana"),
    );
    d
}

fn fake_env() -> PolicyEnv {
    PolicyEnv {
        daemon_pid: FAKE_DAEMON,
        ..real_env()
    }
}

#[tokio::test]
async fn kill_refuses_when_daemon_chain_does_not_reach_init() {
    let mut s = Sleeper::spawn();
    let pid = s.0.id();
    let env = fake_env();
    let own = [env.uid; 4];
    // El padre del demonio (777) no está en este `/proc`: no se sabe qué hay por encima.
    let broken = fake_proc(pid, own, "/usr/bin/sleep", FAKE_DAEMON, 777);
    let out = kill_in(broken.path(), &kill_auth(&env, pid)).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(
        out.content,
        "no se pudo comprobar de qué procesos depende Dayana; no se cerró"
    );
    s.assert_alive();
    // Control: con la cadena entera, el mismo `sleep` sí se cierra.
    let whole = fake_proc(pid, own, "/usr/bin/sleep", FAKE_DAEMON, 1);
    let out = kill_in(whole.path(), &kill_auth(&env, pid)).await;
    assert_eq!(out.outcome, Outcome::Ok, "{}", out.content);
    assert_eq!(s.wait_exit().signal(), Some(15));
}

#[tokio::test]
async fn kill_refuses_protected_exe_and_leaves_process_alive() {
    let mut s = Sleeper::spawn();
    let pid = s.0.id();
    let env = fake_env();
    // La cadena del demonio está entera: lo único que frena es `refusal`.
    let d = fake_proc(
        pid,
        [env.uid; 4],
        "/usr/lib/systemd/systemd",
        FAKE_DAEMON,
        1,
    );
    let out = kill_in(d.path(), &kill_auth(&env, pid)).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(
        out.content,
        "es un proceso del sistema (systemd); no se cierra"
    );
    s.assert_alive();
    // Uid real propio y los otros ajenos (un setuid), con un `exe` que no está protegido.
    let other = env.uid.wrapping_add(1);
    let d = fake_proc(
        pid,
        [env.uid, other, other, other],
        "/usr/bin/sleep",
        FAKE_DAEMON,
        1,
    );
    let out = kill_in(d.path(), &kill_auth(&env, pid)).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, NOT_MINE);
    s.assert_alive();
}

#[tokio::test]
async fn kill_refuses_an_ancestor_of_the_daemon() {
    let mut s = Sleeper::spawn();
    let pid = s.0.id();
    let env = fake_env();
    // demonio → sleep → 1: los antecesores salen de `env.daemon_pid`, no del proceso que se cierra.
    let d = fake_proc(pid, [env.uid; 4], "/usr/bin/sleep", 1, pid);
    let out = kill_in(d.path(), &kill_auth(&env, pid)).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, "Dayana depende de ese proceso; no se cierra");
    s.assert_alive();
}

#[tokio::test]
async fn kill_with_unreadable_status_or_missing_entry_does_not_signal() {
    let mut s = Sleeper::spawn();
    let pid = s.0.id();
    let env = fake_env();
    // `status` sin `Name:`: no se sabe qué es.
    let d = fake_proc(pid, [env.uid; 4], "/usr/bin/sleep", FAKE_DAEMON, 1);
    let u = env.uid;
    fs::write(
        d.path().join(pid.to_string()).join("status"),
        format!("Uid:\t{u}\t{u}\t{u}\t{u}\nPPid:\t1\n"),
    )
    .expect("status");
    let out = kill_in(d.path(), &kill_auth(&env, pid)).await;
    assert_eq!(out.outcome, Outcome::NotExecuted, "{}", out.content);
    assert_eq!(out.content, UNKNOWN);
    s.assert_alive();
    // Sin su carpeta: para `/proc`, ya no está.
    let empty = TempDir::new().expect("tempdir");
    let out = kill_in(empty.path(), &kill_auth(&env, pid)).await;
    assert_eq!(out.outcome, Outcome::Error, "{}", out.content);
    assert_eq!(out.content, NO_SUCH);
    s.assert_alive();
}
