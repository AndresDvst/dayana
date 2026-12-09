//! T9 (#117, RF-05, RF-06.7): `CallKind::ReloadConfig`, aplicar lo guardado en Ajustes reiniciando el
//! demonio desde la ventana de Windows. Paridad con `ReloadConfig` de D-Bus
//! (`platform/linux/dbus_f4_tests.rs`, «F4-U10»). Va en un módulo aparte, como `resume.rs`.
//!
//! Contrato, en este orden (el mismo que en Linux):
//! 1. Solo la clase `Window`; la isla y la ventana de `sudo` reciben «no permitido» y nada se pide.
//! 2. Con un reinicio ya pedido: [`RELOAD_ALREADY`], sea cual sea el resto.
//! 3. `config.toml` y los secretos se validan: si no valen, [`RELOAD_INVALID`], un texto FIJO que no
//!    lleva la ruta ni nada del archivo (puede haber una clave dentro).
//! 4. Si el demonio está ocupado (`daemon::may_reload` o una reunión en marcha): [`RELOAD_BUSY`]. Un
//!    rechazo por ocupado no deja la bandera puesta: al quedar libre, se puede volver a pedir.
//! 5. Solo entonces se levanta la bandera y se manda UNA petición de reinicio.

use super::*;
use crate::pipe_server::{RELOAD_ALREADY, RELOAD_BUSY, RELOAD_INVALID};

const GOOD_CONFIG: &str = "[[providers]]\nkind = \"groq\"\nmodel = \"llama-x\"\n";
/// Una clave falsa: ningún texto que llegue al cliente puede llevarla.
const FAKE_KEY: &str = "gsk_FAKEabcdef0123456789ABCDEFghijkl";
const FILE_VALUE: &str = "VALOR-DEL-ARCHIVO-QUE-NO-DEBE-SALIR";

impl Env {
    /// `config.toml` válido y secretos válidos (vacíos: valen en Linux y en Windows, donde un archivo
    /// con texto plano no sería un sobre de DPAPI).
    fn good_files(&self) {
        self.write_files(GOOD_CONFIG, b"");
    }

    fn write_files(&self, config: &str, secrets: &[u8]) {
        let paths = &self.reload.paths;
        std::fs::create_dir_all(&paths.config_dir).expect("config_dir");
        std::fs::create_dir_all(&paths.data_dir).expect("data_dir");
        std::fs::write(&paths.config_file, config).expect("config.toml");
        std::fs::write(&paths.secrets_file, secrets).expect("secretos");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&paths.secrets_file, std::fs::Permissions::from_mode(0o600))
                .expect("chmod 600");
        }
    }

    /// Cuántos reinicios se han pedido desde la última vez.
    fn requested_restarts(&self) -> usize {
        let mut rx = self.reload_rx.lock().expect("candado");
        std::iter::from_fn(|| rx.try_recv().ok()).count()
    }
}

/// Manda `ReloadConfig` como `role` y devuelve la contestación.
async fn reload_as(env: &Env, role: NonceRole) -> ServerMsg {
    let nonce = env.issue(role);
    let mut reply = None;
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(1, CallKind::ReloadConfig));
        reply = Some(peer.recv().await);
        peer.close();
    })
    .await;
    reply.expect("la contestación")
}

fn refused_with(msg: &ServerMsg, call_id: u64, text: &str) {
    assert_eq!(
        msg,
        &ServerMsg::Reply {
            id: call_id,
            ok: false,
            error: Some(text.to_owned()),
        }
    );
}

#[tokio::test(start_paused = true)]
async fn the_window_when_idle_gets_ok_and_one_restart_is_requested() {
    let env = Env::new();
    env.good_files();
    assert_eq!(reload_as(&env, NonceRole::Window).await, ok_reply(1));
    assert_eq!(env.requested_restarts(), 1);
}

/// Como `ReloadUi`: la isla y la ventana de `sudo` no reinician el demonio, y no se pide nada.
#[tokio::test(start_paused = true)]
async fn the_island_and_the_sudo_window_are_not_allowed_and_nothing_is_requested() {
    for role in [NonceRole::Island, NonceRole::SudoWindow(id(2))] {
        let env = Env::new();
        env.good_files();
        let reply = reload_as(&env, role).await;
        assert_refused(&reply, 1);
        assert!(
            matches!(&reply, ServerMsg::Reply { error: Some(e), .. } if e == "no permitido"),
            "{role:?}: {reply:?}"
        );
        assert_eq!(env.requested_restarts(), 0, "{role:?}");
        // Y no deja la bandera puesta: la ventana de verdad sí puede.
        assert_eq!(reload_as(&env, NonceRole::Window).await, ok_reply(1));
    }
}

/// Archivos que no valen: texto fijo, sin la clave ni el valor del archivo, y no se pide nada.
#[tokio::test(start_paused = true)]
async fn invalid_files_give_a_fixed_text_without_their_content_and_request_nothing() {
    let broken_config = format!("[[providers]\nmodel = \"{FILE_VALUE}\"\n");
    let broken_secrets = format!("groq = {FAKE_KEY}\n");
    let cases: [(&str, &[u8]); 2] = [
        (&broken_config, b""),
        (GOOD_CONFIG, broken_secrets.as_bytes()),
    ];
    for (config, secrets) in cases {
        let env = Env::new();
        env.write_files(config, secrets);
        let reply = reload_as(&env, NonceRole::Window).await;
        refused_with(&reply, 1, RELOAD_INVALID);
        let shown = format!("{reply:?}");
        assert!(
            !shown.contains(FAKE_KEY) && !shown.contains(FILE_VALUE),
            "{shown}"
        );
        assert_eq!(env.requested_restarts(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn missing_files_are_refused_with_the_fixed_text_and_request_nothing() {
    let env = Env::new();
    let reply = reload_as(&env, NonceRole::Window).await;
    refused_with(&reply, 1, RELOAD_INVALID);
    assert_eq!(env.requested_restarts(), 0);
}

/// Con un turno, una aprobación o la voz oyendo o hablando, reiniciar cortaría lo que está en marcha.
/// Y un rechazo por ocupado no se queda con la bandera: al quedar libre, se puede pedir.
#[tokio::test(start_paused = true)]
async fn a_busy_daemon_refuses_and_a_later_call_when_free_goes_through() {
    let busy = [
        (TurnState::Thinking, VoiceState::Idle),
        (TurnState::Approval, VoiceState::Idle),
        (TurnState::Idle, VoiceState::Listening),
        (TurnState::Idle, VoiceState::Speaking),
    ];
    for (turn, voice) in busy {
        let env = Env::new();
        env.good_files();
        env.set_state(turn, voice);
        refused_with(&reload_as(&env, NonceRole::Window).await, 1, RELOAD_BUSY);
        assert_eq!(env.requested_restarts(), 0, "{turn:?} {voice:?}");
        env.set_state(TurnState::Idle, VoiceState::Idle);
        assert_eq!(
            reload_as(&env, NonceRole::Window).await,
            ok_reply(1),
            "{turn:?} {voice:?}: tras quedar libre"
        );
        assert_eq!(env.requested_restarts(), 1, "{turn:?} {voice:?}");
    }
}

/// Una reunión en marcha o terminando también ocupa al demonio.
#[tokio::test(start_paused = true)]
async fn a_running_meeting_refuses_with_busy() {
    for state in [MeetState::Recording, MeetState::Finishing] {
        let env = Env::new();
        env.good_files();
        // La rama tiene que seguir viva: la vista es su emisor.
        let branch = env
            .meet_branch
            .lock()
            .expect("candado")
            .take()
            .expect("rama");
        branch.view_for_test().send_replace(MeetView {
            state,
            started_at: 1,
            pending: 0,
        });
        refused_with(&reload_as(&env, NonceRole::Window).await, 1, RELOAD_BUSY);
        assert_eq!(env.requested_restarts(), 0, "{state:?}");
        drop(branch);
    }
}

/// Sin audio, sin voz, en silencio o con el PC bloqueado no hay nada que cortar (`may_reload`).
#[tokio::test(start_paused = true)]
async fn muted_deaf_voice_off_and_locked_are_allowed() {
    for voice in [
        VoiceState::Idle,
        VoiceState::Muted,
        VoiceState::Deaf,
        VoiceState::Off,
        VoiceState::PausedLocked,
    ] {
        let env = Env::new();
        env.good_files();
        env.set_state(TurnState::Idle, voice);
        assert_eq!(
            reload_as(&env, NonceRole::Window).await,
            ok_reply(1),
            "{voice:?}"
        );
        assert_eq!(env.requested_restarts(), 1, "{voice:?}");
    }
}

/// La segunda llamada, aunque sea de otra conexión, da «ya hay un reinicio en marcha» y la cola solo
/// recibe uno.
#[tokio::test(start_paused = true)]
async fn a_second_call_says_a_restart_is_already_under_way_and_only_one_is_queued() {
    let env = Env::new();
    env.good_files();
    let nonce = env.issue(NonceRole::Window);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(1, CallKind::ReloadConfig));
        assert_eq!(peer.recv().await, ok_reply(1));
        peer.send(&call(2, CallKind::ReloadConfig));
        refused_with(&peer.recv().await, 2, RELOAD_ALREADY);
        peer.close();
    })
    .await;
    // Otra conexión: la bandera es del demonio, no de la conexión.
    refused_with(&reload_as(&env, NonceRole::Window).await, 1, RELOAD_ALREADY);
    assert_eq!(env.requested_restarts(), 1);
}

/// Con un reinicio ya pedido, la respuesta es la misma aunque los archivos ya no valgan: se mira
/// antes de validar.
#[tokio::test(start_paused = true)]
async fn the_already_under_way_check_comes_before_validating() {
    let env = Env::new();
    env.good_files();
    assert_eq!(reload_as(&env, NonceRole::Window).await, ok_reply(1));
    env.write_files("[[", b"");
    refused_with(&reload_as(&env, NonceRole::Window).await, 1, RELOAD_ALREADY);
    assert_eq!(env.requested_restarts(), 1);
}

/// La respuesta `Ok` sale entera ANTES de que el demonio pueda soltar la tubería: `serve` espera este
/// aviso, y sin él, al cancelar `serve_pipe` la tarea de la conexión se aborta y la ventana vería «la
/// tubería se cerró» en lugar de que Dayana se reinicia. Solo avisa una petición aceptada: un rechazo
/// dejaría un aviso suelto que adelantaría el siguiente reinicio.
#[tokio::test(start_paused = true)]
async fn the_reply_is_announced_only_when_a_restart_was_accepted_and_after_it_was_sent() {
    let announced = |env: &Env| {
        let replied = std::sync::Arc::clone(&env.reload.replied);
        async move {
            tokio::time::timeout(Duration::ZERO, replied.notified())
                .await
                .is_ok()
        }
    };
    // Rechazos (ocupado, archivos que no valen, clase que no puede): ningún aviso.
    let env = Env::new();
    env.good_files();
    env.set_state(TurnState::Thinking, VoiceState::Idle);
    refused_with(&reload_as(&env, NonceRole::Window).await, 1, RELOAD_BUSY);
    assert!(!announced(&env).await, "un rechazo por ocupado avisó");
    assert_refused(&reload_as(&env, NonceRole::Island).await, 1);
    assert!(!announced(&env).await, "una clase no permitida avisó");
    // Aceptada: el aviso llega con la respuesta ya enviada al cliente.
    env.set_state(TurnState::Idle, VoiceState::Idle);
    assert_eq!(reload_as(&env, NonceRole::Window).await, ok_reply(1));
    assert!(announced(&env).await, "la respuesta Ok no se anunció");
    // Una sola vez: la petición repetida da «ya hay un reinicio» y no deja otro aviso.
    refused_with(&reload_as(&env, NonceRole::Window).await, 1, RELOAD_ALREADY);
    assert!(!announced(&env).await, "la repetida avisó otra vez");
}

/// Con el receptor cerrado (el demonio ya se está cerrando) se dice y NO se queda la bandera puesta: si
/// no, la siguiente llamada diría «ya hay un reinicio en marcha» sin que lo haya.
#[tokio::test(start_paused = true)]
async fn a_closed_restart_queue_is_refused_and_does_not_leave_the_flag_up() {
    let env = Env::new();
    env.good_files();
    env.reload_rx.lock().expect("candado").close();
    let reply = reload_as(&env, NonceRole::Window).await;
    refused_with(&reply, 1, "Dayana se está cerrando");
    assert!(
        !env.reload
            .reloading
            .load(std::sync::atomic::Ordering::SeqCst),
        "la bandera se quedó puesta"
    );
}

/// Sin `secrets.bin` (quien nunca guardó una clave) el reinicio vale: el arranque degradado lo acepta.
#[tokio::test(start_paused = true)]
async fn missing_secrets_with_a_valid_config_are_allowed() {
    let env = Env::new();
    env.good_files();
    std::fs::remove_file(&env.reload.paths.secrets_file).expect("quitar secrets.bin");
    assert_eq!(reload_as(&env, NonceRole::Window).await, ok_reply(1));
    assert_eq!(env.requested_restarts(), 1);
}

/// Un `secrets.bin` que existe y no se puede leer (aquí, una carpeta: otro error de E/S, no `NotFound`)
/// NO se toma por «sin secretos»: el demonio nuevo no arrancaría con ellos.
#[tokio::test(start_paused = true)]
async fn secrets_that_exist_but_cannot_be_read_are_refused() {
    let env = Env::new();
    env.good_files();
    let secrets = &env.reload.paths.secrets_file;
    std::fs::remove_file(secrets).expect("quitar secrets.bin");
    std::fs::create_dir(secrets).expect("una carpeta en su lugar");
    refused_with(&reload_as(&env, NonceRole::Window).await, 1, RELOAD_INVALID);
    assert_eq!(env.requested_restarts(), 0);
}

/// Secretos de 0 bytes: valen hoy (`good_files` los usa). En Windows el real es un sobre de DPAPI, y
/// que un archivo vacío valga ahí se comprueba en el PC, no aquí.
#[tokio::test(start_paused = true)]
async fn empty_secrets_are_allowed() {
    let env = Env::new();
    env.write_files(GOOD_CONFIG, b"");
    assert_eq!(reload_as(&env, NonceRole::Window).await, ok_reply(1));
}
