//! T8 (#117, RF-06.1, RF-05): `SendText { resume }`, retomar una conversación del Historial desde la
//! ventana de Windows. Paridad con `Send(text, new_session, resume, …)` de D-Bus. Va en un módulo
//! aparte para no mezclarse con `tests.rs` (D1 trabaja en él).
//!
//! Contrato:
//! - Con `resume: Some(id)`, `id > 0` y la clase `Window`, la petición llega a la cola con
//!   `Request::resume == Some(SessionId(id))` (`daemon::enqueue_with`); el resto, como `SendText`.
//! - `resume <= 0` se rechaza (`Reply { ok: false }`) y no encola nada.
//! - Un texto vacío con `resume` se rechaza, como en Linux (`Empty`).
//! - Quien no puede `Method::Send` (la isla, la ventana de `sudo`) no retoma nada: rechazo sin cola.

use super::*;

/// Manda `SendText { text, resume }` como `role` y devuelve la contestación (sin esperar al turno).
async fn send(
    env: &Env,
    role: NonceRole,
    text: &str,
    resume: Option<i64>,
    check: impl AsyncFnOnce(ServerMsg),
) {
    let nonce = env.issue(role);
    env.run(async |peer| {
        peer.send(&hello(nonce));
        assert_eq!(peer.recv().await, no_approval());
        peer.send(&call(
            1,
            CallKind::SendText {
                text: text.to_owned(),
                resume,
            },
        ));
        check(peer.recv().await).await;
        peer.close();
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_window_resumes_a_session_and_the_request_carries_its_id() {
    let env = Env::new();
    send(&env, NonceRole::Window, "sigue", Some(5), async |reply| {
        assert_eq!(reply, ok_reply(1));
    })
    .await;
    let request = env.queued().expect("la petición está en la cola");
    assert_eq!(request.text, "sigue");
    assert_eq!(request.resume, Some(SessionId(5)));
    assert_eq!(request.channel, TurnChannel::Text);
    assert!(!request.new_session && request.attachment.is_none());
}

#[tokio::test(start_paused = true)]
async fn a_session_id_that_is_not_positive_is_refused_and_queues_nothing() {
    for bad in [0, -1, i64::MIN] {
        let env = Env::new();
        send(&env, NonceRole::Window, "sigue", Some(bad), async |reply| {
            assert_refused(&reply, 1);
        })
        .await;
        assert!(env.queued().is_none(), "resume {bad}: no debía encolarse");
    }
}

#[tokio::test(start_paused = true)]
async fn an_empty_text_with_resume_is_refused_and_queues_nothing() {
    for text in ["", "   "] {
        let env = Env::new();
        send(&env, NonceRole::Window, text, Some(5), async |reply| {
            assert_refused(&reply, 1);
        })
        .await;
        assert!(env.queued().is_none());
    }
}

/// Quien no puede `Method::Send` no retoma, aunque mande un id válido; y no deja nada en la cola.
#[tokio::test(start_paused = true)]
async fn only_the_window_can_resume() {
    for role in [NonceRole::Island, NonceRole::SudoWindow(id(2))] {
        let env = Env::new();
        send(&env, role, "sigue", Some(5), async |reply| {
            assert_refused(&reply, 1);
        })
        .await;
        assert!(env.queued().is_none(), "{role:?}: no debía encolarse");
    }
}

/// Sin `resume` todo sigue igual: nada de sesión pendiente en la petición.
#[tokio::test(start_paused = true)]
async fn without_resume_the_request_has_no_session() {
    let env = Env::new();
    send(&env, NonceRole::Window, "hola", None, async |reply| {
        assert_eq!(reply, ok_reply(1));
    })
    .await;
    assert!(env.queued().expect("en la cola").resume.is_none());
}
