//! Responder a un correo (MC-06, RF-07.16, RF-05.11). La preparación lee las cabeceras del original
//! antes de preguntar y deja en la acción un [`ReplyPlan`]: a quién va, el asunto y el hilo. El envío
//! sale de ese plan, el mismo que enseñó la aprobación, sin volver a leer el original.

use dayana_common::cut_chars;
use tokio_util::sync::CancellationToken;

use super::{
    Gmail, MAX_LIST_REPLY, MAX_RAW_HEADER_CHARS, Message, NO_SUBJECT, decode_words, log_error,
    log_problem, masked_line, subject_header, with_body,
};
use crate::google::GoogleError;
use crate::redact::hide_secrets;
use crate::tools::fs::PrepareError;
use crate::tools::mail::{MAX_REFERENCES, MAX_SUBJECT_CHARS, is_address, is_message_id, is_msg_id};
use crate::tools::{Action, CANCELLED, GmailAction, Reply, ReplyPlan};

/// Lo que dice `reply` sin `gmail.readonly` (MC-06, decisión 1).
const NO_READ: &str = "falta el permiso de leer el correo; reconecta Google en Ajustes";
/// La `operacion` del registro.
const REPLY_OP: &str = "gmail.reply";
const RE: &str = "Re: ";

impl Gmail {
    /// Preparación con red de `reply` (MC-06), antes de preguntar: lee las cabeceras del original
    /// con `gmail.readonly` y deja en la acción a quién va, el asunto y el hilo. Lo demás pasa igual.
    // shortcut: el original puede cambiar entre la preparación y el «sí» (Gmail no tiene `If-Match`); se envía lo enseñado, que es lo que importa: mirarlo si se responde a hilos que cambian a menudo
    pub async fn prepare(
        &self,
        action: Action,
        cancel: &CancellationToken,
    ) -> Result<Action, PrepareError> {
        let Action::Gmail(GmailAction::Reply(reply)) = action else {
            return Ok(action);
        };
        let plan = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(PrepareError::Failed(CANCELLED.to_owned())),
            plan = self.reply_plan(reply.id()) => plan?,
        };
        Ok(Action::Gmail(GmailAction::Reply(reply.with_plan(plan))))
    }

    /// `messages.get?format=metadata` del original y su [`ReplyPlan`]. El texto de Google no sale.
    async fn reply_plan(&self, id: &str) -> Result<ReplyPlan, PrepareError> {
        let got = async {
            let mut url = self.messages_url(Some(id))?;
            url.query_pairs_mut().append_pair("format", "metadata");
            for name in ["From", "Reply-To", "Subject", "Message-ID", "References"] {
                url.query_pairs_mut().append_pair("metadataHeaders", name);
            }
            self.get_json::<Message>(&url, MAX_LIST_REPLY).await
        };
        let e = match got.await {
            Ok(m) => return plan_of(&m, id).map_err(PrepareError::Refused),
            Err(e) => e,
        };
        log_error(REPLY_OP, Some(id), &e);
        Err(match e {
            GoogleError::Status { code: 404, .. } => PrepareError::Refused(format!(
                "No puedo responder: no existe el correo {id} en Gmail (quizá se borró); no se envió nada"
            )),
            GoogleError::MissingPermission => PrepareError::Refused(refused(NO_READ)),
            e => PrepareError::Failed(format!(
                "No pude leer el correo original de Gmail: {e}; no se envió nada"
            )),
        })
    }
}

fn refused(why: &str) -> String {
    format!("No puedo responder: {why}; no se envió nada")
}

/// El plan de una respuesta al correo `id` (MC-06): `Reply-To` si está y si no `From`, sin caer a
/// `From` si `Reply-To` no vale; el asunto saneado y tapado con «Re: »; y el hilo, con `In-Reply-To` y
/// `References` solo si el `Message-ID` es un `msg-id` simple.
fn plan_of(m: &Message, id: &str) -> Result<ReplyPlan, String> {
    if m.id != id {
        return Err(refused("Gmail devolvió otro correo que el pedido"));
    }
    if !is_message_id(&m.thread_id) {
        return Err(refused("el hilo del correo tiene un id raro"));
    }
    let p = &m.payload;
    let from = match p.single("From")? {
        Some(v) => address(v, "From")?,
        None => return Err(refused("el original no trae remitente (From)")),
    };
    let to = match p.single("Reply-To")? {
        None => from.clone(),
        Some(v) => address(v, "Reply-To")?,
    };
    // shortcut: a un correo propio (de Enviados) se responde a uno mismo; se ve en «Para:». Mejorarlo respondiendo al `To` original si `From` es la cuenta del usuario
    let differs_from = (!to.eq_ignore_ascii_case(&from)).then_some(from);
    let message_id = p
        .single("Message-ID")?
        .map(str::trim)
        .filter(|v| is_msg_id(v));
    let (in_reply_to, references) = match message_id {
        // Sin un `Message-ID` simple, el hilo sigue solo por `threadId` (decisión 6) y la aprobación
        // lo avisa.
        None => {
            log_problem(REPLY_OP, None, "sin Message-ID válido", Some(id));
            (None, Vec::new())
        }
        Some(message_id) => {
            let earlier = p.single("References")?.unwrap_or("");
            let mut refs: Vec<String> = if earlier.split_whitespace().all(is_msg_id) {
                earlier.split_whitespace().map(str::to_owned).collect()
            } else {
                // Una pieza que no es `msg-id` no se adivina: el hilo queda con el original.
                log_problem(REPLY_OP, None, "References no válido; se omite", Some(id));
                Vec::new()
            };
            refs.push(message_id.to_owned());
            // La primera es la raíz del hilo; luego, las más recientes.
            if refs.len() > MAX_REFERENCES {
                refs.drain(1..refs.len() - (MAX_REFERENCES - 1));
            }
            (Some(message_id.to_owned()), refs)
        }
    };
    ReplyPlan::new(
        id,
        to,
        reply_subject(p.raw_header("Subject")),
        m.thread_id.clone(),
        in_reply_to,
        references,
        differs_from,
    )
    .ok_or_else(|| refused("las cabeceras del original no se pudieron validar"))
}

/// El asunto del original decodificado, saneado en una línea y con los secretos tapados (los de
/// `read` y los de `hide_secrets`), con «Re: » si no lo trae y dentro del tope de `send`.
fn reply_subject(raw: &str) -> String {
    let raw: String = raw.chars().take(MAX_RAW_HEADER_CHARS).collect();
    let line = hide_secrets(&masked_line(&decode_words(&raw), MAX_RAW_HEADER_CHARS));
    let line = line.trim();
    if line.is_empty() {
        return format!("{RE}{NO_SUBJECT}");
    }
    if line.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("re:")) {
        cut_chars(line.chars(), MAX_SUBJECT_CHARS)
    } else {
        let rest = cut_chars(line.chars(), MAX_SUBJECT_CHARS - RE.len());
        format!("{RE}{rest}")
    }
}

/// La dirección de `From` o `Reply-To` (`name`): lo de entre el último `<` y el `>` final (el nombre
/// visible no cuenta), o el valor entero. Una lista (coma o más de un `<` fuera de comillas) no se
/// adivina, y lo que queda tiene que pasar [`is_address`]: sin IDN ni nada que abra otra cabecera.
fn address(value: &str, name: &str) -> Result<String, String> {
    let (mut quoted, mut escaped, mut several) = (false, false, false);
    let mut opens = 0;
    for c in value.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '<' if !quoted => opens += 1,
            ',' if !quoted => several = true,
            _ => {}
        }
    }
    if several || opens > 1 {
        return Err(refused(&format!(
            "el original trae varias direcciones en {name}"
        )));
    }
    let v = value.trim();
    let inner = match v.strip_suffix('>') {
        Some(head) => head.rfind('<').map(|at| &head[at + 1..]),
        None => Some(v),
    };
    inner
        .filter(|a| is_address(a))
        .map(str::to_owned)
        .ok_or_else(|| refused(&format!("la dirección de {name} del original no es válida")))
}

/// La respuesta del plan: `To`, `Subject` y, si los hay, `In-Reply-To` y `References`, ya validados
/// por [`ReplyPlan::new`].
pub(super) fn reply_raw(reply: &Reply, plan: &ReplyPlan) -> String {
    let mut msg = format!("To: {}\r\n", plan.to());
    msg.push_str(&subject_header(plan.subject()));
    if let Some(id) = plan.in_reply_to() {
        msg.push_str(&format!("In-Reply-To: {id}\r\n"));
    }
    if !plan.references().is_empty() {
        msg.push_str(&format!(
            "References: {}\r\n",
            plan.references().join("\r\n ")
        ));
    }
    with_body(msg, reply.body())
}
