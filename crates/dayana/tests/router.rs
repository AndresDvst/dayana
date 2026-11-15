#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! F1-U06: enrutador de 3 posiciones con enfriamiento (RF-01.2, RF-01.3, CC-03.3).
//! Tiempo pausado de tokio; sin red; proveedores simulados.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::fake_provider::{Fake, ok_turn};
use dayana::agent::session::Session;
use dayana::agent::{Channel, Part, Role};
use dayana::providers::{
    AssistantTurn, BuildError, DisableReason, Provider, ProviderError, Router, RouterError, Slot,
    SlotState, Stop, TURN_BUDGET,
};
use dayana_common::config::{Config, ProviderConfig, ProviderKind};
use dayana_common::db::Db;
use dayana_common::secrets::Secrets;
use tempfile::TempDir;
use tokio::time::{Instant, advance, timeout};
use tokio_util::sync::CancellationToken;

use ProviderError as E;
use ProviderKind::{AiStudio, Groq, Nvidia, OpenRouter, Vertex};

const T0: &str = "2026-11-04T10:00:00Z";

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn cfg(kind: ProviderKind) -> ProviderConfig {
    ProviderConfig {
        kind,
        model: format!("{}-model", kind.name()),
        images: false,
        project: None,
        location: None,
    }
}

/// Sesión vacía, o con una imagen del usuario.
fn session(with_image: bool) -> (TempDir, Session) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Db::open(&dir.path().join("dayana.db")).expect("abrir BD");
    let mut s = Session::new(
        &db,
        Channel::Text,
        "Eres Dayana.".into(),
        Vec::new().into(),
        T0,
        None,
    )
    .expect("sesión");
    if with_image {
        let img = Part::Image {
            mime: "image/png".into(),
            data: Arc::from(&[1u8, 2, 3, 4][..]),
        };
        s.push(&db, Role::User, vec![img], None, T0).expect("push");
    }
    (dir, s)
}

/// `n` respuestas correctas del proveedor `kind`.
fn oks(kind: ProviderKind, n: usize) -> Vec<Result<AssistantTurn, ProviderError>> {
    (0..n).map(|_| ok_turn(kind, Stop::EndTurn)).collect()
}

/// Un doble por posición; devuelve el enrutador y los contadores de llamadas.
fn router(fakes: Vec<Fake>) -> (Router, Vec<Arc<AtomicUsize>>) {
    let counters = fakes.iter().map(Fake::counter).collect();
    let slots = fakes
        .into_iter()
        .map(|f| (cfg(f.kind()), Ok(Box::new(f) as Box<dyn Provider>)))
        .collect();
    (Router::new(slots), counters)
}

fn calls(c: &Arc<AtomicUsize>) -> usize {
    c.load(Ordering::SeqCst)
}

/// Desactivada por `reason`, a `left` segundos de volver a probarse.
fn disabled(reason: DisableReason, left: u64) -> SlotState {
    SlotState::Disabled {
        reason,
        remaining: secs(left),
    }
}

async fn who(r: &Router, s: &Session) -> ProviderKind {
    r.complete(s, &CancellationToken::new())
        .await
        .expect("respuesta")
        .native()
        .provider
}

// 1
#[tokio::test(start_paused = true)]
async fn cada_peticion_empieza_por_la_posicion_1() {
    let (_d, s) = session(false);
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, oks(AiStudio, 2)),
        Fake::new(Groq, false, oks(Groq, 2)),
    ]);
    assert_eq!(who(&r, &s).await, AiStudio);
    assert_eq!(who(&r, &s).await, AiStudio);
    assert_eq!(calls(&c[1]), 0);
}

// 1, 2 y 3: duración del enfriamiento según el error
async fn enfria(err: ProviderError, expected: Duration) {
    let (_d, s) = session(false);
    let mut q1 = vec![Err(err)];
    q1.extend(oks(AiStudio, 2));
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, q1),
        Fake::new(Groq, false, oks(Groq, 4)),
    ]);
    assert_eq!(who(&r, &s).await, Groq, "la 1 falla y pasa a la 2");
    advance(expected - Duration::from_millis(1)).await;
    assert_eq!(
        who(&r, &s).await,
        Groq,
        "antes de {expected:?} sigue enfriada"
    );
    assert_eq!(calls(&c[0]), 1, "no se toca la posición 1 enfriada");
    advance(Duration::from_millis(1)).await;
    assert_eq!(
        r.status()[0].state,
        SlotState::Ready,
        "justo a los {expected:?} ya está lista"
    );
    assert_eq!(
        who(&r, &s).await,
        AiStudio,
        "justo a los {expected:?} vuelve la 1"
    );
}

#[tokio::test(start_paused = true)]
async fn rate_limited_con_retry_after_enfria_ese_tiempo() {
    enfria(
        E::RateLimited {
            retry_after: Some(secs(20)),
        },
        secs(20),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn rate_limited_sin_retry_after_enfria_60_s() {
    enfria(E::RateLimited { retry_after: None }, secs(60)).await;
}

#[tokio::test(start_paused = true)]
async fn rate_limited_con_cero_enfria_el_minimo_de_1_s() {
    enfria(
        E::RateLimited {
            retry_after: Some(secs(0)),
        },
        secs(1),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn rate_limited_enorme_no_provoca_panico_y_enfria_24_h() {
    enfria(
        E::RateLimited {
            retry_after: Some(Duration::MAX),
        },
        secs(24 * 3600),
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn quota_exhausted_enfria_1_h_y_luego_se_reintenta() {
    enfria(E::QuotaExhausted, secs(3600)).await;
}

// 4
#[tokio::test(start_paused = true)]
async fn auth_payment_y_model_not_found_desactivan_la_posicion_30_min() {
    for (err, reason) in [
        (E::Auth, DisableReason::Auth),
        (E::Payment, DisableReason::Payment),
        (E::ModelNotFound, DisableReason::ModelNotFound),
    ] {
        let (_d, s) = session(false);
        let mut q1 = vec![Err(err.clone())];
        q1.extend(oks(AiStudio, 1));
        let (r, c) = router(vec![
            Fake::new(AiStudio, false, q1),
            Fake::new(Groq, false, oks(Groq, 2)),
        ]);
        assert_eq!(who(&r, &s).await, Groq, "{err:?}");
        assert_eq!(r.status()[0].state, disabled(reason, 30 * 60), "{err:?}");
        advance(secs(30 * 60) - Duration::from_millis(1)).await;
        assert_eq!(who(&r, &s).await, Groq, "{err:?}: desactivada, se salta");
        assert_eq!(calls(&c[0]), 1, "{err:?}");
        assert_eq!(
            r.status()[0].state,
            SlotState::Disabled {
                reason,
                remaining: Duration::from_millis(1)
            },
            "{err:?}: conserva el motivo"
        );
        advance(Duration::from_millis(1)).await;
        assert_eq!(r.status()[0].state, SlotState::Ready, "{err:?}");
        assert_eq!(
            who(&r, &s).await,
            AiStudio,
            "{err:?}: a los 30 min se vuelve a probar"
        );
        assert_eq!(calls(&c[0]), 2, "{err:?}");
        assert_eq!(reason.to_string(), err.to_string(), "mismo texto");
    }
}

#[tokio::test(start_paused = true)]
async fn desactivada_que_vuelve_y_da_429_queda_enfriada() {
    let (_d, s) = session(false);
    let rl20 = E::RateLimited {
        retry_after: Some(secs(20)),
    };
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, vec![Err(E::Auth), Err(rl20)]),
        Fake::new(Groq, false, oks(Groq, 3)),
    ]);
    assert_eq!(who(&r, &s).await, Groq);
    advance(secs(30 * 60)).await;
    assert_eq!(who(&r, &s).await, Groq, "se prueba, da 429 y responde la 2");
    assert_eq!(
        r.status()[0].state,
        SlotState::CoolingDown {
            remaining: secs(20)
        }
    );
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(calls(&c[0]), 2, "enfriada: no se prueba en cada petición");
}

// 5
#[tokio::test(start_paused = true)]
async fn request_too_large_salta_sin_enfriar() {
    let (_d, s) = session(false);
    let mut q1 = vec![Err(E::RequestTooLarge)];
    q1.extend(oks(AiStudio, 1));
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, q1),
        Fake::new(Groq, false, oks(Groq, 2)),
    ]);
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(r.status()[0].state, SlotState::Ready);
    assert_eq!(who(&r, &s).await, AiStudio);
}

// 6
#[tokio::test(start_paused = true)]
async fn transient_reintenta_una_vez_a_los_2_s_y_acierta() {
    let (_d, s) = session(false);
    let mut q1 = vec![Err(E::Transient("x".into()))];
    q1.extend(oks(AiStudio, 1));
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, q1),
        Fake::new(Groq, false, oks(Groq, 1)),
    ]);
    let cancel = CancellationToken::new();
    let mut fut = Box::pin(r.complete(&s, &cancel));
    assert!(
        timeout(Duration::from_millis(1999), &mut fut)
            .await
            .is_err()
    );
    assert_eq!(calls(&c[0]), 1, "no reintenta antes de 2 s");
    let turn = timeout(Duration::from_millis(10), &mut fut)
        .await
        .expect("a los 2 s")
        .expect("el reintento acierta");
    assert_eq!(turn.native().provider, AiStudio);
    assert_eq!(calls(&c[0]), 2);
    assert_eq!(calls(&c[1]), 0);
}

// Un `Transient` rápido (conexión rechazada, 5xx inmediato) se reintenta; uno de 10 s o más (p. ej.
// el tiempo agotado de 60 s) enfría en el acto y pasa a la siguiente.
#[tokio::test(start_paused = true)]
async fn transient_solo_se_reintenta_si_el_fallo_fue_rapido() {
    for (delay, retried) in [(Duration::from_millis(9_999), true), (secs(10), false)] {
        let (_d, s) = session(false);
        let mut q1 = vec![Err(E::Transient("x".into()))];
        q1.extend(oks(AiStudio, 1));
        let (r, c) = router(vec![
            Fake::new(AiStudio, false, q1).with_delay(delay),
            Fake::new(Groq, false, oks(Groq, 1)),
        ]);
        let expected = if retried { AiStudio } else { Groq };
        assert_eq!(who(&r, &s).await, expected, "{delay:?}");
        assert_eq!(calls(&c[0]), 1 + usize::from(retried), "{delay:?}");
        let cooled = matches!(r.status()[0].state, SlotState::CoolingDown { .. });
        assert_eq!(cooled, !retried, "{delay:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn transient_que_falla_dos_veces_enfria_30_s_y_pasa_a_la_siguiente() {
    let (_d, s) = session(false);
    let mut q1 = vec![Err(E::Transient("x".into())), Err(E::Transient("y".into()))];
    q1.extend(oks(AiStudio, 1));
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, q1),
        Fake::new(Groq, false, oks(Groq, 3)),
    ]);
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(calls(&c[0]), 2, "1 intento + 1 reintento");
    let SlotState::CoolingDown { remaining } = r.status()[0].state.clone() else {
        panic!("se esperaba CoolingDown: {:?}", r.status()[0].state);
    };
    assert!(
        remaining > secs(29) && remaining <= secs(30),
        "{remaining:?}"
    );
    advance(secs(29)).await;
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(calls(&c[0]), 2);
    advance(secs(2)).await;
    assert_eq!(who(&r, &s).await, AiStudio);
}

// 7
#[tokio::test(start_paused = true)]
async fn invalid_salta_solo_en_esa_peticion() {
    let (_d, s) = session(false);
    let mut q1 = vec![Err(E::Invalid("raro".into()))];
    q1.extend(oks(AiStudio, 1));
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, q1),
        Fake::new(Groq, false, oks(Groq, 2)),
    ]);
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(r.status()[0].state, SlotState::Ready);
    assert_eq!(who(&r, &s).await, AiStudio);
}

// 8 (M1-d): con todas en ContextTooLong se devuelve, sin enfriar a nadie
#[tokio::test(start_paused = true)]
async fn context_too_long_se_devuelve_enseguida_sin_enfriar() {
    let (_d, s) = session(false);
    let mut q1 = vec![Err(E::ContextTooLong)];
    q1.extend(oks(AiStudio, 1));
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, q1),
        Fake::new(Groq, false, vec![Err(E::ContextTooLong)]),
    ]);
    let res = r.complete(&s, &CancellationToken::new()).await;
    assert_eq!(res, Err(RouterError::ContextTooLong));
    assert_eq!(calls(&c[1]), 1, "la 2 también se prueba antes de compactar");
    assert_eq!(r.status()[0].state, SlotState::Ready);
    assert_eq!(r.status()[1].state, SlotState::Ready);
    assert_eq!(who(&r, &s).await, AiStudio);
}

// 9
#[tokio::test(start_paused = true)]
async fn con_imagen_salta_los_proveedores_sin_vision() {
    let (_d, s) = session(true);
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, oks(AiStudio, 1)),
        Fake::new(Groq, true, oks(Groq, 1)),
    ]);
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(calls(&c[0]), 0);
}

#[tokio::test(start_paused = true)]
async fn con_imagen_y_ninguno_con_vision_da_no_image_provider() {
    let (_d, s) = session(true);
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, oks(AiStudio, 1)),
        Fake::new(Groq, false, oks(Groq, 1)),
    ]);
    let res = r.complete(&s, &CancellationToken::new()).await;
    assert_eq!(res, Err(RouterError::NoImageProvider));
    assert_eq!(calls(&c[0]) + calls(&c[1]), 0);
}

#[tokio::test(start_paused = true)]
async fn con_imagen_y_la_de_vision_enfriada_da_none_available_con_ella() {
    let (_d, s) = session(true);
    let rl20 = E::RateLimited {
        retry_after: Some(secs(20)),
    };
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, oks(AiStudio, 1)),
        Fake::new(Groq, true, vec![Err(rl20.clone())]),
    ]);
    let cancel = CancellationToken::new();
    assert_eq!(
        r.complete(&s, &cancel).await,
        Err(RouterError::NoneAvailable {
            next: Some((Groq, secs(20))),
            last: Some(rl20),
            down: vec![]
        })
    );
    assert_eq!(
        r.complete(&s, &cancel).await,
        Err(RouterError::NoneAvailable {
            next: Some((Groq, secs(20))),
            last: None,
            down: vec![]
        }),
        "con la de visión enfriada no es NoImageProvider"
    );
    assert_eq!((calls(&c[0]), calls(&c[1])), (0, 1));
}

#[tokio::test(start_paused = true)]
async fn con_imagen_y_la_de_vision_desactivada_da_no_image_provider() {
    let (_d, s) = session(true);
    let (r, c) = router(vec![
        Fake::new(AiStudio, true, vec![Err(E::Auth)]),
        Fake::new(Groq, false, oks(Groq, 1)),
    ]);
    let cancel = CancellationToken::new();
    assert_eq!(
        r.complete(&s, &cancel).await,
        Err(RouterError::NoneAvailable {
            next: None,
            last: Some(E::Auth),
            down: vec![(AiStudio, disabled(DisableReason::Auth, 30 * 60))]
        })
    );
    assert_eq!(
        r.complete(&s, &cancel).await,
        Err(RouterError::NoImageProvider)
    );
    assert_eq!((calls(&c[0]), calls(&c[1])), (1, 0));
}

#[tokio::test(start_paused = true)]
async fn con_imagen_next_no_elige_una_posicion_sin_vision_aunque_vuelva_antes() {
    let (_d1, texto) = session(false);
    let (_d2, imagen) = session(true);
    let rl = |n| {
        Err(E::RateLimited {
            retry_after: Some(secs(n)),
        })
    };
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, vec![rl(5)]),
        Fake::new(Groq, true, vec![ok_turn(Groq, Stop::EndTurn), rl(20)]),
    ]);
    assert_eq!(who(&r, &texto).await, Groq, "enfría la 1 durante 5 s");
    let err = r
        .complete(&imagen, &CancellationToken::new())
        .await
        .expect_err("la de visión se enfría");
    assert!(
        matches!(
            err,
            RouterError::NoneAvailable {
                next: Some((Groq, d)),
                ..
            } if d == secs(20)
        ),
        "{err:?}"
    );
}

// 10
#[tokio::test(start_paused = true)]
async fn todos_caidos_da_none_available_con_el_que_vuelve_antes() {
    let (_d, s) = session(false);
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, vec![Err(E::QuotaExhausted)]),
        Fake::new(
            Groq,
            false,
            vec![Err(E::RateLimited {
                retry_after: Some(secs(20)),
            })],
        ),
        Fake::new(OpenRouter, false, vec![Err(E::Auth)]),
    ]);
    let cancel = CancellationToken::new();
    let err = r.complete(&s, &cancel).await.expect_err("todos caídos");
    assert_eq!(
        err,
        RouterError::NoneAvailable {
            next: Some((Groq, secs(20))),
            last: Some(E::Auth),
            down: vec![(OpenRouter, disabled(DisableReason::Auth, 30 * 60))]
        }
    );
    assert_eq!(
        err.to_string(),
        format!(
            "ningún proveedor disponible; vuelve {} en 1 min",
            Groq.name()
        )
    );
    advance(secs(5)).await;
    let err = r.complete(&s, &cancel).await.expect_err("siguen caídos");
    assert_eq!(
        err,
        RouterError::NoneAvailable {
            next: Some((Groq, secs(15))),
            last: None,
            down: vec![(OpenRouter, disabled(DisableReason::Auth, 30 * 60 - 5))]
        }
    );
}

#[tokio::test(start_paused = true)]
async fn none_available_dice_los_minutos_redondeando_hacia_arriba() {
    let (_d, s) = session(false);
    let (r, _c) = router(vec![Fake::new(
        AiStudio,
        false,
        vec![Err(E::QuotaExhausted)],
    )]);
    let err = r
        .complete(&s, &CancellationToken::new())
        .await
        .expect_err("caído");
    assert_eq!(
        err,
        RouterError::NoneAvailable {
            next: Some((AiStudio, secs(3600))),
            last: Some(E::QuotaExhausted),
            down: vec![]
        }
    );
    assert_eq!(
        err.to_string(),
        format!(
            "ningún proveedor disponible; vuelve {} en 60 min",
            AiStudio.name()
        )
    );
}

// Sin enfriadas ni último error, el texto dice el motivo de cada posición fuera de servicio.
#[tokio::test(start_paused = true)]
async fn todos_desactivados_o_sin_clave_da_next_none_y_lista_los_motivos() {
    let (_d, s) = session(false);
    let slots: Vec<Slot> = vec![
        (
            cfg(AiStudio),
            Ok(Box::new(Fake::new(AiStudio, false, vec![Err(E::Auth)]))),
        ),
        (cfg(Groq), Err(BuildError::MissingKey(Groq))),
        (cfg(OpenRouter), Err(BuildError::Client)),
    ];
    let r = Router::new(slots);
    let cancel = CancellationToken::new();
    let err = r.complete(&s, &cancel).await.expect_err("nada disponible");
    let down = |left| {
        vec![
            (AiStudio, disabled(DisableReason::Auth, left)),
            (Groq, SlotState::MissingKey),
            (OpenRouter, SlotState::Failed),
        ]
    };
    assert_eq!(
        err,
        RouterError::NoneAvailable {
            next: None,
            last: Some(E::Auth),
            down: down(30 * 60)
        }
    );
    assert_eq!(
        err.to_string(),
        "ningún proveedor disponible; último error: clave inválida o sin permiso"
    );
    advance(secs(61)).await;
    let err = r.complete(&s, &cancel).await.expect_err("sigue sin nada");
    assert_eq!(
        err,
        RouterError::NoneAvailable {
            next: None,
            last: None,
            down: down(30 * 60 - 61)
        }
    );
    assert_eq!(
        err.to_string(),
        "ningún proveedor disponible; ai_studio: clave inválida o sin permiso (se reintenta en \
         29 min; si cambiaste la clave, guárdala en Ajustes); groq: sin clave; openrouter: fallo interno"
    );
    // Sin posiciones no hay motivo que listar.
    let err = Router::new(vec![])
        .complete(&s, &cancel)
        .await
        .expect_err("sin posiciones");
    assert_eq!(
        err.to_string(),
        "ningún proveedor disponible; revisa las claves y la configuración"
    );
}

#[tokio::test(start_paused = true)]
async fn todos_saltados_sin_enfriar_dicen_el_ultimo_error() {
    let (_d, s) = session(false);
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, vec![Err(E::RequestTooLarge)]),
        Fake::new(Groq, false, vec![Err(E::Invalid("raro".into()))]),
    ]);
    let err = r
        .complete(&s, &CancellationToken::new())
        .await
        .expect_err("los dos saltan");
    assert_eq!(
        err,
        RouterError::NoneAvailable {
            next: None,
            last: Some(E::Invalid("raro".into())),
            down: vec![]
        }
    );
    // El detalle de `Invalid` puede venir del proveedor: al usuario le llega un texto fijo.
    assert_eq!(
        err.to_string(),
        "ningún proveedor disponible; último error: el proveedor rechazó la petición"
    );
}

// 11
#[tokio::test(start_paused = true)]
async fn nunca_mas_de_2_intentos_por_posicion() {
    let (_d, s) = session(false);
    // colas vacías: cada llamada da Transient
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, vec![]),
        Fake::new(Groq, false, vec![]),
        Fake::new(OpenRouter, false, vec![]),
    ]);
    let err = r
        .complete(&s, &CancellationToken::new())
        .await
        .expect_err("todos fallan");
    assert!(
        matches!(
            err,
            RouterError::NoneAvailable {
                next: Some((AiStudio, _)),
                ..
            }
        ),
        "{err:?}"
    );
    for (i, n) in c.iter().enumerate() {
        assert_eq!(calls(n), 2, "posición {}", i + 1);
    }
}

// 12
#[tokio::test(start_paused = true)]
async fn refusal_se_devuelve_tal_cual_sin_pasar_al_siguiente() {
    let (_d, s) = session(false);
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, vec![ok_turn(AiStudio, Stop::Refusal)]),
        Fake::new(Groq, false, oks(Groq, 1)),
    ]);
    let turn = r
        .complete(&s, &CancellationToken::new())
        .await
        .expect("refusal es Ok");
    assert_eq!(turn.stop(), Stop::Refusal);
    assert_eq!(turn.native().provider, AiStudio);
    assert_eq!(calls(&c[1]), 0);
}

// 13
#[tokio::test(start_paused = true)]
async fn cancelled_del_proveedor_no_toca_mas_posiciones_ni_enfria() {
    let (_d, s) = session(false);
    let mut q1 = vec![Err(E::Cancelled)];
    q1.extend(oks(AiStudio, 1));
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, q1),
        Fake::new(Groq, false, oks(Groq, 1)),
    ]);
    let res = r.complete(&s, &CancellationToken::new()).await;
    assert_eq!(res, Err(RouterError::Cancelled));
    assert_eq!(calls(&c[1]), 0);
    assert_eq!(r.status()[0].state, SlotState::Ready);
    assert_eq!(who(&r, &s).await, AiStudio);
}

// R7: cancelar a mitad de la posición 1, que además falla y se saltaría, no llama a la 2.
#[tokio::test(start_paused = true)]
async fn cancelar_durante_una_posicion_que_se_salta_no_llama_a_la_siguiente() {
    let (_d, s) = session(false);
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, vec![Err(E::Invalid("raro".into()))]).cancelling(),
        Fake::new(Groq, false, oks(Groq, 1)),
    ]);
    let res = r.complete(&s, &CancellationToken::new()).await;
    assert_eq!(res, Err(RouterError::Cancelled));
    assert_eq!((calls(&c[0]), calls(&c[1])), (1, 0));
}

#[tokio::test(start_paused = true)]
async fn cancelar_durante_la_espera_del_reintento_no_espera_los_2_s() {
    let (_d, s) = session(false);
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, vec![Err(E::Transient("x".into()))]),
        Fake::new(Groq, false, oks(Groq, 1)),
    ]);
    let cancel = CancellationToken::new();
    let start = Instant::now();
    let mut fut = Box::pin(r.complete(&s, &cancel));
    assert!(timeout(Duration::from_secs(1), &mut fut).await.is_err());
    cancel.cancel();
    let res = fut.await;
    assert_eq!(res, Err(RouterError::Cancelled));
    assert!(
        start.elapsed() < secs(2),
        "no esperó los 2 s: {:?}",
        start.elapsed()
    );
    assert_eq!(calls(&c[0]), 1);
    assert_eq!(calls(&c[1]), 0);
}

#[tokio::test(start_paused = true)]
async fn token_ya_cancelado_da_cancelled_aunque_todas_esten_enfriadas() {
    let (_d, s) = session(false);
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, vec![Err(E::QuotaExhausted)]),
        Fake::new(Groq, false, vec![Err(E::QuotaExhausted)]),
    ]);
    let cancel = CancellationToken::new();
    assert!(matches!(
        r.complete(&s, &cancel).await,
        Err(RouterError::NoneAvailable { .. })
    ));
    cancel.cancel();
    assert_eq!(r.complete(&s, &cancel).await, Err(RouterError::Cancelled));
    // Con imagen y ninguna posición con visión daría NoImageProvider: el token manda.
    let (_d2, img) = session(true);
    assert_eq!(r.complete(&img, &cancel).await, Err(RouterError::Cancelled));
}

// 14
#[tokio::test(start_paused = true)]
async fn posiciones_sin_clave_se_saltan_y_status_conserva_orden_y_longitud() {
    let (_d, s) = session(false);
    let slots: Vec<Slot> = vec![
        (cfg(AiStudio), Err(BuildError::MissingKey(AiStudio))),
        (cfg(Groq), Err(BuildError::MissingKey(Groq))),
        (cfg(OpenRouter), Err(BuildError::Client)),
        (
            cfg(Nvidia),
            Ok(Box::new(Fake::new(Nvidia, false, oks(Nvidia, 1)))),
        ),
    ];
    let r = Router::new(slots);
    assert_eq!(who(&r, &s).await, Nvidia);
    let st = r.status();
    let got: Vec<_> = st
        .iter()
        .map(|x| (x.kind, x.model.clone(), x.state.clone()))
        .collect();
    let model = |k: ProviderKind| format!("{}-model", k.name());
    assert_eq!(
        got,
        vec![
            (AiStudio, model(AiStudio), SlotState::MissingKey),
            (Groq, model(Groq), SlotState::MissingKey),
            (OpenRouter, model(OpenRouter), SlotState::Failed),
            (Nvidia, model(Nvidia), SlotState::Ready),
        ]
    );
}

// 15
#[tokio::test(start_paused = true)]
async fn status_de_una_posicion_enfriada_da_el_tiempo_restante() {
    let (_d, s) = session(false);
    let (r, _c) = router(vec![
        Fake::new(
            AiStudio,
            false,
            vec![Err(E::RateLimited {
                retry_after: Some(secs(20)),
            })],
        ),
        Fake::new(Groq, false, oks(Groq, 1)),
    ]);
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(
        r.status()[0].state,
        SlotState::CoolingDown {
            remaining: secs(20)
        }
    );
    advance(secs(5)).await;
    assert_eq!(
        r.status()[0].state,
        SlotState::CoolingDown {
            remaining: secs(15)
        }
    );
    assert_eq!(r.status()[1].state, SlotState::Ready);
}

// M6: `from_config` empareja `build` con `config.providers()` por posición.
#[test]
fn from_config_da_una_posicion_por_proveedor_en_orden() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("secrets.toml");
    std::fs::write(&path, "").expect("escribir");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
    let secrets = Secrets::load(&path).expect("secretos vacíos");
    let config = Config::parse(
        r#"
[[providers]]
kind = "ai_studio"
model = "gemini-x"

[[providers]]
kind = "vertex"
model = "gemini-v"
project = "mi-proyecto"
location = "global"

[[providers]]
kind = "groq"
model = "llama-x"
"#,
    )
    .expect("config");
    let got: Vec<_> = Router::from_config(&config, &secrets)
        .status()
        .into_iter()
        .map(|x| (x.kind, x.model, x.state))
        .collect();
    assert_eq!(
        got,
        vec![
            (AiStudio, "gemini-x".to_string(), SlotState::MissingKey),
            (Vertex, "gemini-v".to_string(), SlotState::MissingKey),
            (Groq, "llama-x".to_string(), SlotState::MissingKey),
        ]
    );
}

// M1-a: enfriamiento escalonado de Transient (30 s, 2 min, 10 min) que un éxito reinicia
#[tokio::test(start_paused = true)]
async fn transient_seguidos_enfrian_30_s_2_min_y_10_min_y_un_exito_reinicia() {
    let (_d, s) = session(false);
    let t = || Err(E::Transient("x".into()));
    // 4 fallos seguidos (2 intentos cada uno), un éxito y otro fallo.
    let mut q1 = vec![t(), t(), t(), t(), t(), t(), t(), t()];
    q1.extend(oks(AiStudio, 1));
    q1.extend([t(), t()]);
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, q1),
        Fake::new(Groq, false, oks(Groq, 5)),
    ]);
    let left = |r: &Router| match r.status()[0].state.clone() {
        SlotState::CoolingDown { remaining } => remaining,
        other => panic!("se esperaba CoolingDown: {other:?}"),
    };
    // El 4.º se queda en el tope de 10 min.
    for (min, max) in [(29, 30), (119, 120), (599, 600), (599, 600)] {
        assert_eq!(who(&r, &s).await, Groq);
        let remaining = left(&r);
        assert!(
            remaining > secs(min) && remaining <= secs(max),
            "se esperaba ~{max} s y hay {remaining:?}"
        );
        advance(secs(max)).await;
    }
    assert_eq!(who(&r, &s).await, AiStudio, "el éxito reinicia la escala");
    assert_eq!(who(&r, &s).await, Groq);
    let remaining = left(&r);
    assert!(
        remaining > secs(29) && remaining <= secs(30),
        "tras un éxito vuelve a 30 s: {remaining:?}"
    );
}

// M12: un plazo agotado (respuesta lenta) enfría 30 s sin subir la escala; un 502 rápido sí la sube
#[tokio::test(start_paused = true)]
async fn tres_plazos_agotados_enfrian_30_s_y_no_suben_la_escala() {
    let (_d, s) = session(false);
    // El texto fijo de `http::network` para un plazo agotado.
    let slow = || Err(E::Transient("tiempo de espera agotado".into()));
    let fast = || Err(E::Transient("HTTP 502".into()));
    // 3 plazos agotados (sin reintento) y después 2 peticiones con 502 (2 intentos cada una).
    let q1 = vec![slow(), slow(), slow(), fast(), fast(), fast(), fast()];
    let delays = vec![secs(25), secs(25), secs(25)];
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, q1).with_delays(delays),
        Fake::new(Groq, false, oks(Groq, 5)),
    ]);
    for n in 1..=3 {
        assert_eq!(who(&r, &s).await, Groq);
        assert_eq!(calls(&c[0]), n, "un plazo agotado no se reintenta");
        assert_eq!(cooling(&r, 0), secs(30), "plazo agotado n.º {n}");
        advance(secs(30)).await;
    }
    // La escala sigue a cero: el 1.er 502 enfría 30 s y el 2.º, 2 min.
    for max in [30, 120] {
        assert_eq!(who(&r, &s).await, Groq);
        let remaining = cooling(&r, 0);
        assert!(
            remaining > secs(max - 1) && remaining <= secs(max),
            "se esperaba ~{max} s y hay {remaining:?}"
        );
        advance(secs(max)).await;
    }
    assert_eq!(calls(&c[0]), 7);
}

// M12: si todas las posiciones agotan el plazo de la respuesta, el texto dice que tardó
#[tokio::test(start_paused = true)]
async fn todas_con_plazo_agotado_dan_none_available_que_tardo_demasiado() {
    let (_d, s) = session(false);
    let slow = |kind| {
        Fake::new(
            kind,
            false,
            vec![Err(E::Transient("tiempo de espera agotado".into()))],
        )
        .with_delays(vec![secs(25)])
    };
    let (r, c) = router(vec![slow(AiStudio), slow(Groq), slow(OpenRouter)]);
    let err = timeout(TURN_BUDGET, r.complete(&s, &CancellationToken::new()))
        .await
        .expect("cabe en el plazo del turno")
        .expect_err("todas agotan el plazo");
    assert!(matches!(err, RouterError::NoneAvailable { .. }), "{err:?}");
    assert_eq!(
        err.to_string(),
        "ningún proveedor disponible; el último tardó demasiado en contestar (más de 25 s)"
    );
    assert!(c.iter().all(|n| calls(n) == 1), "sin reintentos");
}

// M1-b: el tercer proveedor se prueba dentro del presupuesto del turno

#[tokio::test(start_paused = true)]
async fn el_tercer_proveedor_se_prueba_aunque_los_anteriores_se_cuelguen() {
    let (_d, s) = session(false);
    // Falla lento (9,9 s) y el reintento se cuelga hasta el plazo del proveedor (25 s).
    let slow = |kind| {
        Fake::new(
            kind,
            false,
            vec![Err(E::Transient("a".into())), Err(E::Transient("b".into()))],
        )
        .with_delays(vec![Duration::from_millis(9_900), secs(25)])
    };
    let (r, c) = router(vec![slow(AiStudio), slow(Groq), slow(OpenRouter)]);
    let res = timeout(TURN_BUDGET, r.complete(&s, &CancellationToken::new()))
        .await
        .expect("el turno no debe quedarse sin tiempo antes de acabar las 3 posiciones");
    assert!(
        matches!(res, Err(RouterError::NoneAvailable { .. })),
        "{res:?}"
    );
    assert!(calls(&c[2]) >= 1, "la 3 recibe al menos una petición");
}

// M1-c: sin nadie por volver que explique el fallo, NoneAvailable da el último error real
#[tokio::test(start_paused = true)]
async fn none_available_con_una_enfriada_y_un_skip_dice_el_ultimo_error() {
    let (_d, s) = session(false);
    let (r, _c) = router(vec![
        Fake::new(
            AiStudio,
            false,
            vec![Err(E::RateLimited {
                retry_after: Some(secs(600)),
            })],
        ),
        Fake::new(
            Groq,
            false,
            vec![Err(E::Invalid("raro".into())), Err(E::RequestTooLarge)],
        ),
    ]);
    // La 1.ª petición enfría la 1; la 2.ª solo llama a la 2, que salta sin enfriar.
    r.complete(&s, &CancellationToken::new())
        .await
        .expect_err("la 1.ª petición también falla");
    let err = r
        .complete(&s, &CancellationToken::new())
        .await
        .expect_err("ninguna responde");
    let text = err.to_string();
    assert!(!text.contains("vuelve"), "no es la causa: {text}");
    assert!(text.contains("último error"), "{text}");
    assert!(text.contains("petición demasiado grande"), "{text}");
}

// M1-d: ContextTooLong prueba la siguiente posición antes de compactar
#[tokio::test(start_paused = true)]
async fn context_too_long_prueba_la_siguiente_posicion_con_sitio() {
    let (_d, s) = session(false);
    let (r, c) = router(vec![
        Fake::new(AiStudio, false, vec![Err(E::ContextTooLong)]),
        Fake::new(Groq, false, oks(Groq, 2)),
    ]);
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(calls(&c[0]), 1);
    // Otra respondió: la 1 se enfría para no reenviarle el historial completo en cada turno.
    let remaining = cooling(&r, 0);
    assert!(
        remaining > secs(599) && remaining <= secs(600),
        "{remaining:?}"
    );
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(calls(&c[0]), 1, "enfriada, no se le vuelve a enviar");
}

/// Lo que le falta a la posición `i` para volver; falla si no está enfriada.
fn cooling(r: &Router, i: usize) -> Duration {
    match r.status()[i].state.clone() {
        SlotState::CoolingDown { remaining } => remaining,
        other => panic!("se esperaba CoolingDown en la {}: {other:?}", i + 1),
    }
}

// M1 (PT B1): ContextTooLong en la 1 y Transient en la 2 dan ContextTooLong, y solo la 2 se enfría
#[tokio::test(start_paused = true)]
async fn context_too_long_y_transient_dan_context_too_long() {
    let (_d, s) = session(false);
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, vec![Err(E::ContextTooLong)]),
        Fake::new(
            Groq,
            false,
            vec![Err(E::Transient("a".into())), Err(E::Transient("b".into()))],
        ),
    ]);
    let res = r.complete(&s, &CancellationToken::new()).await;
    assert_eq!(res, Err(RouterError::ContextTooLong));
    assert_eq!(
        r.status()[0].state,
        SlotState::Ready,
        "nadie respondió: se compacta"
    );
    assert!(cooling(&r, 1) <= secs(30));
}

// M1 (PT M1): el reintento se omite si no caben las posiciones que faltan
#[tokio::test(start_paused = true)]
async fn el_reintento_se_omite_si_no_caben_las_dos_posiciones_que_faltan() {
    let (_d, s) = session(false);
    // 9 s: no llega a `SLOW_FAILURE` (10 s), pero 9 + 2 + 3 × 25 > 80.
    let failing = |kind| {
        let mut q = vec![Err(E::Transient("a".into()))];
        q.extend(oks(kind, 1));
        Fake::new(kind, false, q).with_delays(vec![secs(9)])
    };
    let (r, c) = router(vec![
        failing(AiStudio),
        Fake::new(Groq, false, oks(Groq, 1)),
        Fake::new(OpenRouter, false, oks(OpenRouter, 1)),
    ]);
    assert_eq!(who(&r, &s).await, Groq);
    assert_eq!(calls(&c[0]), 1, "sin reintento");

    // Sola, la misma posición sí se reintenta: con `later = 0` cabría (9 + 2 + 25 ≤ 80).
    let (r, c) = router(vec![failing(AiStudio)]);
    assert_eq!(who(&r, &s).await, AiStudio);
    assert_eq!(calls(&c[0]), 2);
}

// M1 (PT M1): una posición sin clave entre medias no cuenta para el plazo
#[tokio::test(start_paused = true)]
async fn una_posicion_sin_clave_no_cuenta_para_el_reintento() {
    let (_d, s) = session(false);
    let mut q1 = vec![Err(E::Transient("a".into()))];
    q1.extend(oks(AiStudio, 1));
    let f1 = Fake::new(AiStudio, false, q1).with_delays(vec![secs(9)]);
    let f3 = Fake::new(OpenRouter, false, oks(OpenRouter, 1));
    let c1 = f1.counter();
    let r = Router::new(vec![
        (cfg(AiStudio), Ok(Box::new(f1) as Box<dyn Provider>)),
        (cfg(Groq), Err(BuildError::MissingKey(Groq))),
        (cfg(OpenRouter), Ok(Box::new(f3) as Box<dyn Provider>)),
    ]);
    // Queda 1 posición utilizable: 9 + 2 + 2 × 25 ≤ 80, así que se reintenta.
    assert_eq!(who(&r, &s).await, AiStudio);
    assert_eq!(calls(&c1), 2);
}

// M1 (PT M2): cada posición lleva su propia escala; el éxito de una no reinicia a la otra
#[tokio::test(start_paused = true)]
async fn la_escala_es_por_posicion() {
    let (_d, s) = session(false);
    let t = || Err(E::Transient("x".into()));
    let mut groq = oks(Groq, 1);
    groq.extend([t(), t()]);
    groq.extend(oks(Groq, 2));
    let (r, _c) = router(vec![
        Fake::new(AiStudio, false, vec![t(), t(), t(), t(), t(), t()]),
        Fake::new(Groq, false, groq),
        Fake::new(OpenRouter, false, oks(OpenRouter, 1)),
    ]);
    // 1.ª: la 1 falla (30 s) y responde la 2.
    assert_eq!(who(&r, &s).await, Groq);
    advance(secs(30)).await;
    // 2.ª: la 1 sube a 2 min; la 2 empieza en 30 s.
    assert_eq!(who(&r, &s).await, OpenRouter);
    let (one, two) = (cooling(&r, 0), cooling(&r, 1));
    assert!(one > secs(115) && one <= secs(120), "{one:?}");
    assert!(two > secs(29) && two <= secs(30), "{two:?}");
    advance(secs(30)).await;
    // 3.ª: responde la 2; su éxito no reinicia la escala de la 1.
    assert_eq!(who(&r, &s).await, Groq);
    advance(secs(90)).await;
    assert_eq!(r.status()[0].state, SlotState::Ready);
    assert_eq!(who(&r, &s).await, Groq);
    let one = cooling(&r, 0);
    assert!(
        one > secs(595) && one <= secs(600),
        "la 1 sigue su escala: {one:?}"
    );
}
