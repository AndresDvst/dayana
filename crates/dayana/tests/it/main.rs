//! Todas las pruebas de integración de `dayana` en UN solo ejecutable (#152): enlazar `dayana` entero
//! una vez por archivo era el pico de RAM y de disco de la G1. Cada archivo es un módulo; el nombre de la
//! prueba empieza por él, por ejemplo `cargo test -p dayana --test it -- alerts::`.
//!
//! Siguen en ejecutables aparte (`tests/*.rs`) los que tocan estado de TODO el proceso:
//! - `command`: pone variables de entorno con `set_var`.
//! - `voice_capture`: instala el registro global de `tracing` (`set_global_default`) y se reejecuta por su nombre.
//! - `reaper`: es *subreaper* y barre `/proc` (`sweep`, `watch` de SIGCHLD); mataría hijos de otras pruebas.
//! - `cloexec_edge`: necesita el descriptor 3 libre.
//! - `barrier`: cuenta los hilos `dayana-barrera` del proceso.
//! - `win_policy` y `win_path_actions`: instalan cada una su propia política de Windows (global, una sola vez);
//!   la de `it` es la real (`common::real_policy`).

// En pruebas, un fallo de preparación debe abortar con mensaje (lo que antes ponía cada archivo en su cabecera, para `common`).
#![allow(clippy::expect_used)]

#[path = "../common/mod.rs"]
mod common;
// Solo lo usan `desktop` y `turn`: fuera de `common/mod.rs` para no dejar código muerto en los demás ejecutables.
#[cfg(target_os = "linux")]
#[path = "../common/fake_portal.rs"]
mod fake_portal;

mod accounts;
mod alerts;
mod approval;
mod attach;
mod calendar;
mod claude_code;
mod claude_signature;
mod daemon;
mod dbus;
mod desktop;
mod detect;
mod exec;
mod get_ps1_contract;
mod history;
mod icon;
mod installer_contract;
mod island_process;
mod launcher;
mod meet;
mod net;
mod next_meeting;
mod pipe_mode;
mod process;
mod router;
mod security;
mod security_callers;
mod security_recent;
mod setup_cli;
mod sudo;
mod system;
mod text_mode;
mod turn;
mod voice;
mod voice_approval;
mod voice_chain;
mod voice_channel;
mod voice_cue;
mod voice_loop;
mod voice_self_name;
mod voice_source;
mod voice_stt;
mod voice_tts;
mod voice_win;
mod voices;
mod win_dispatch;
mod win_real;
mod win_shell;
mod win_short_names;
mod win_sudo;
mod windows_tools;
mod windows_tools_gaps;
