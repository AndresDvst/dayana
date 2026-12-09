//! Parte común de las sesiones de Claude Code: funciones puras, sin tocar el disco (RF-07.8).
//!
//! Las usan la herramienta de Linux y la de Windows; el acceso al disco vive en cada plataforma.
//! También los textos y el formato de la lista, para que las dos digan lo mismo.

/// Sesiones que lista `list_sessions`.
pub(crate) const MAX_SESSIONS: usize = 10;
/// Bytes que se leen de cada `.jsonl`.
pub(crate) const MAX_READ: usize = 64 * 1024;
/// Entradas de la carpeta de sesiones que se miran como mucho (D7).
pub(crate) const MAX_ENTRIES: usize = 1_000;
/// Para una sesión sin ningún mensaje de usuario que mostrar.
pub(crate) const NO_TITLE: &str = "(sin título)";
pub(crate) const NO_SESSIONS: &str = "no hay sesiones de Claude Code en esa carpeta";
pub(crate) const SESSIONS_FAILED: &str = "no se pudieron leer las sesiones de Claude Code";
pub(crate) const SESSIONS_NOT_DIR: &str =
    "la carpeta de sesiones de Claude Code es un enlace o no es una carpeta; no se leyó";
const CAPPED_NONE: &str = "no se vio ninguna sesión entre las primeras 1000 entradas de la carpeta \
     de sesiones; puede haber más";
const CAPPED_LINE: &str =
    "(solo se miraron las primeras 1000 entradas de la carpeta de sesiones; puede faltar alguna)";
const UNREADABLE_TITLE: &str = "(no se pudo leer)";

use crate::tools::fs::PrepareError;
use crate::tools::validate::{clean_title, is_session_id};
use dayana_common::is_unsafe_char;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Nombre con que Claude Code guarda las sesiones de una carpeta: todo lo que no es ASCII
/// alfanumérico pasa a `-` (D3).
// shortcut: hipótesis de R-13 sin confirmar más allá de `/` y el espacio: un `-` por unidad UTF-16 (la expresión regular de JavaScript sin la bandera `u`), y Claude Code podría acortar las rutas muy largas; la regla además pierde información (`a.b` y `a-b` dan lo mismo). Comprobarlo con carpetas reales en la G3 y corregir la regla si no coincide.
pub fn encode_folder(folder: &Path) -> String {
    let mut out = String::new();
    for c in folder.to_string_lossy().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n('-', c.len_utf16()));
        }
    }
    out
}

/// El texto sin sanear del primer mensaje del usuario en el comienzo de un `.jsonl` (D7). `None` si
/// no hay ninguno. La última línea se ignora si quedó cortada; las mal formadas, también.
pub fn first_user_message(head: &[u8]) -> Option<String> {
    head.split(|b| *b == b'\n').find_map(|line| {
        // Lo que no es UTF-8 o JSON (una línea rota, o la última, cortada) se ignora por diseño (D7).
        let line = std::str::from_utf8(line).ok()?;
        let value = serde_json::from_str::<Value>(line).ok()?;
        user_text(&value)
    })
}

/// El texto de una línea que es un mensaje escrito por el usuario: ni `isMeta`, ni un resultado de
/// herramienta, ni un envoltorio de órdenes o avisos (empiezan por `<`).
fn user_text(line: &Value) -> Option<String> {
    if line["type"] != "user" || line["message"]["role"] != "user" || line["isMeta"] == true {
        return None;
    }
    let text = match &line["message"]["content"] {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            // Un `tool_result` lo pone Claude Code, aunque vaya junto a un texto.
            if blocks.iter().any(|b| b["type"] == "tool_result") {
                return None;
            }
            let texts: Vec<&str> = blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect();
            texts.join(" ")
        }
        _ => return None,
    };
    let start = text.trim_start();
    (!start.is_empty() && !start.starts_with('<')).then_some(text)
}

/// «hace un momento», «hace 5 min», «hace 3 h», «hace 2 días» (D7).
pub fn age(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    match secs {
        0..60 => "hace un momento".to_owned(),
        60..3_600 => format!("hace {} min", secs / 60),
        3_600..86_400 => format!("hace {} h", secs / 3_600),
        _ => match secs / 86_400 {
            1 => "hace 1 día".to_owned(),
            days => format!("hace {days} días"),
        },
    }
}

/// El id de un nombre `<uuid>.jsonl`.
pub fn session_of(name: &[u8]) -> Option<String> {
    // Un nombre que no es UTF-8 no es `<uuid>.jsonl`.
    let name = std::str::from_utf8(name).ok()?;
    name.strip_suffix(".jsonl")
        .filter(|id| is_session_id(id))
        .map(str::to_owned)
}

/// Tiempo desde `mtime` (segundos Unix). Un `mtime` futuro da cero, «hace un momento»; uno anterior a
/// 1970, o un reloj anterior a 1970, se cuentan desde 1970.
pub fn elapsed(now: SystemTime, mtime: i64) -> Duration {
    let now = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    Duration::from_secs(u64::try_from(mtime).map_or(now, |m| now.saturating_sub(m)))
}

/// Una línea `<id> · <antigüedad> · <título>`. `head` es el comienzo del `.jsonl`, o `None` si no se
/// pudo leer.
pub(crate) fn session_line(now: SystemTime, id: &str, mtime: i64, head: Option<&[u8]>) -> String {
    let title = match head {
        Some(bytes) => first_user_message(bytes)
            .map(|text| clean_title(&text))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| NO_TITLE.to_owned()),
        None => UNREADABLE_TITLE.to_owned(),
    };
    format!("{id} · {} · {title}", age(elapsed(now, mtime)))
}

/// Los avisos del final de la lista: cuántas quedan sin enseñar (`total` menos las `shown` líneas) y si
/// no se pudo mirar todo. Sin esto, el modelo diría que no hay más (G2 de F2, SF B1).
pub(crate) fn list_footer(total: usize, shown: usize, failed: usize, capped: bool) -> Vec<String> {
    let mut lines = Vec::new();
    if total > shown {
        lines.push(format!("(y {} más)", total - shown));
    }
    match failed {
        0 => {}
        1 => lines.push("(1 sesión no se pudo mirar; puede faltar)".to_owned()),
        n => lines.push(format!(
            "({n} sesiones no se pudieron mirar; puede faltar alguna)"
        )),
    }
    if capped {
        lines.push(CAPPED_LINE.to_owned());
    }
    lines
}

/// Por qué no se puede decir «no hay sesiones» sin haber visto ninguna: lecturas fallidas o el tope.
pub(crate) fn unsure(failed: usize, capped: bool) -> Option<&'static str> {
    if failed > 0 {
        Some(SESSIONS_FAILED)
    } else if capped {
        Some(CAPPED_NONE)
    } else {
        None
    }
}

// ---- buscar una carpeta por su nombre (#125 T7): el reparto de resultados, común a Linux y Windows ----

/// Candidatos que se enseñan cuando un nombre es ambiguo.
pub(crate) const MAX_CANDIDATES: usize = 5;
/// Profundidad máxima de la búsqueda de un nombre bajo `~` (los hijos de `~` son 1).
pub(crate) const MAX_DEPTH: usize = 4;
/// Entradas que mira la búsqueda de un nombre como mucho: `~` puede tener millones (D1).
pub(crate) const MAX_WALK: usize = 10_000;
/// Lo que puede durar la búsqueda de un nombre: el turno espera por ella.
pub(crate) const WALK_TIME: Duration = Duration::from_secs(2);
/// No se pudo ni empezar a buscar (la carpeta personal no se abre): no es «no hay ninguna».
pub(crate) const SEARCH_FAILED: &str =
    "no se pudo buscar la carpeta en tu carpeta personal; di su ruta completa";
/// Un nombre que no vale como nombre de carpeta; no se toca el disco.
pub(crate) const BAD_NAME: &str = "nombre de carpeta no válido; no se ejecutó";

/// Por qué un recorrido se paró antes de acabar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// Se miraron todas las entradas del tope.
    Cap,
    /// Se cumplió el plazo.
    Time,
}

/// Un nombre o una ruta para un texto de error: lo que no se ve o engaña (`is_unsafe_char`) pasa a
/// U+FFFD, para que se note que en la ruta hay algo raro.
pub(crate) fn marked(text: &str) -> String {
    text.chars()
        .map(|c| if is_unsafe_char(c) { '\u{FFFD}' } else { c })
        .collect()
}

/// Por qué la búsqueda no fue completa; vacío si lo fue.
pub(crate) fn incomplete(
    unreadable: usize,
    stopped: Option<Stop>,
    cap: usize,
    time: Duration,
) -> Vec<String> {
    let mut why = Vec::new();
    match unreadable {
        0 => {}
        1 => why.push("1 carpeta no se pudo leer".to_owned()),
        n => why.push(format!("{n} carpetas no se pudieron leer")),
    }
    match stopped {
        Some(Stop::Cap) => why.push(format!("se dejó de buscar tras mirar {cap} entradas")),
        Some(Stop::Time) => why.push(format!(
            "se dejó de buscar al cumplirse el plazo de {} s",
            time.as_secs()
        )),
        None => {}
    }
    why
}

/// El resultado de buscar `name`: la carpeta si hay una sola y la búsqueda acabó entera (`why` vacío); si
/// no, el rechazo con el texto que corresponda (una incompleta, ninguna o varias).
pub(crate) fn folder_outcome(
    name: &str,
    hits: &[PathBuf],
    why: &[String],
) -> Result<PathBuf, PrepareError> {
    let shown = marked(name);
    match (hits, why.is_empty()) {
        ([one], true) => Ok(one.clone()),
        ([one], false) => Err(PrepareError::Refused(format!(
            "encontré «{shown}» en {}, pero la búsqueda quedó incompleta ({}) y puede haber otra \
             con el mismo nombre; di la ruta completa",
            marked(&one.to_string_lossy()),
            why.join("; ")
        ))),
        ([], _) => {
            let mut text = format!(
                "no encontré ninguna carpeta llamada «{shown}» en tu carpeta personal (hasta \
                 {MAX_DEPTH} niveles, sin las ocultas)"
            );
            for reason in why {
                text.push_str("; ");
                text.push_str(reason);
            }
            text.push_str("; di su ruta completa");
            Err(PrepareError::Refused(text))
        }
        (many, _) => {
            let mut text = format!("hay varias carpetas llamadas «{shown}»");
            if !why.is_empty() {
                text.push_str(&format!(
                    " (y la búsqueda quedó incompleta: {})",
                    why.join("; ")
                ));
            }
            text.push_str("; pregunta cuál y usa su ruta:");
            for hit in many.iter().take(MAX_CANDIDATES) {
                text.push('\n');
                text.push_str(&marked(&hit.to_string_lossy()));
            }
            if many.len() > MAX_CANDIDATES {
                text.push_str(&format!("\n(y {} más)", many.len() - MAX_CANDIDATES));
            }
            Err(PrepareError::Refused(text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE: &[u8] = include_bytes!("../../tests/fixtures/claude/simple_text.jsonl");
    const BLOCKS: &[u8] = include_bytes!("../../tests/fixtures/claude/content_blocks.jsonl");
    const WRAPPERS: &[u8] = include_bytes!("../../tests/fixtures/claude/meta_and_wrappers.jsonl");
    const TOOL_RESULT: &[u8] =
        include_bytes!("../../tests/fixtures/claude/tool_result_first.jsonl");
    const MALFORMED: &[u8] = include_bytes!("../../tests/fixtures/claude/malformed_line.jsonl");
    const NO_NEWLINE: &[u8] =
        include_bytes!("../../tests/fixtures/claude/no_trailing_newline.jsonl");
    const TRUNCATED: &[u8] = include_bytes!("../../tests/fixtures/claude/truncated_tail.jsonl");
    const NO_USER: &[u8] = include_bytes!("../../tests/fixtures/claude/no_user.jsonl");
    const SECRETS: &[u8] =
        include_bytes!("../../tests/fixtures/claude/hidden_token_and_control.jsonl");

    // ---- codificación de la carpeta (D3) ----

    #[test]
    fn la_carpeta_del_proyecto_se_codifica_como_la_que_hay_en_el_equipo() {
        // Observada con `ls ~/.claude/projects` (R-13): `/` y el espacio pasan a `-`.
        assert_eq!(
            encode_folder(Path::new("/home/user/Documentos/Proyecto Dayana")),
            "-home-user-Documentos-Proyecto-Dayana"
        );
    }

    #[test]
    fn todo_lo_que_no_es_ascii_alfanumerico_pasa_a_guion() {
        // Hipótesis de D3 para lo que `ls` no confirmó; la G3 la comprueba con carpetas reales.
        for (folder, expected) in [
            ("/home/a/.config/x", "-home-a--config-x"),
            ("/home/a/my_proj", "-home-a-my-proj"),
            ("/home/a/a-b", "-home-a-a-b"),
            ("/home/a/v1.2", "-home-a-v1-2"),
            ("/home/a/Descripción", "-home-a-Descripci-n"),
            ("/home/a/~x", "-home-a--x"),
            ("/home/a/ab12", "-home-a-ab12"),
            // Un `-` por unidad UTF-16: fuera del plano básico, un carácter son dos.
            ("/home/a/🦜", "-home-a---"),
            ("/home/a/x🦜y", "-home-a-x--y"),
            ("/", "-"),
        ] {
            assert_eq!(encode_folder(Path::new(folder)), expected, "{folder}");
        }
    }

    #[test]
    fn la_codificacion_pierde_informacion_y_lo_dice_el_propio_test() {
        // shortcut conocido de D3: `a.b` y `a-b` dan lo mismo.
        assert_eq!(
            encode_folder(Path::new("/h/a.b")),
            encode_folder(Path::new("/h/a-b"))
        );
    }

    // ---- primer mensaje (D7, D9) ----

    #[test]
    fn el_primer_mensaje_es_el_primero_del_usuario() {
        assert_eq!(
            first_user_message(SIMPLE).as_deref(),
            Some("Arregla el fallo del login en la API")
        );
    }

    #[test]
    fn un_content_en_bloques_de_texto_tambien_vale() {
        let first = first_user_message(BLOCKS).expect("hay mensaje");
        // Cómo se unen los bloques no importa: queda en una línea tras sanear.
        assert_eq!(clean_title(&first), "Revisa el README y la licencia");
    }

    #[test]
    fn se_saltan_los_meta_y_los_envoltorios_que_empiezan_por_menor_que() {
        assert_eq!(
            first_user_message(WRAPPERS).as_deref(),
            Some("Esta es la pregunta real")
        );
    }

    #[test]
    fn se_saltan_los_mensajes_con_tool_result() {
        assert_eq!(
            first_user_message(TOOL_RESULT).as_deref(),
            Some("Después del resultado")
        );
    }

    #[test]
    fn las_lineas_mal_formadas_se_ignoran() {
        assert_eq!(
            first_user_message(MALFORMED).as_deref(),
            Some("Tras las líneas rotas")
        );
    }

    #[test]
    fn la_ultima_linea_completa_cuenta_aunque_no_acabe_en_salto() {
        assert_eq!(
            first_user_message(NO_NEWLINE).as_deref(),
            Some("Sin salto final")
        );
    }

    #[test]
    fn la_ultima_linea_cortada_se_ignora() {
        assert_eq!(first_user_message(TRUNCATED), None);
    }

    #[test]
    fn sin_mensaje_de_usuario_valido_no_hay_primer_mensaje() {
        assert_eq!(first_user_message(NO_USER), None);
        assert_eq!(first_user_message(b""), None);
        assert_eq!(first_user_message(b"\n\n"), None);
        // Bytes que no son UTF-8: no hay pánico ni mensaje.
        assert_eq!(first_user_message(&[0xff, 0xfe, b'\n', 0x80]), None);
    }

    #[test]
    fn el_primer_mensaje_conserva_el_texto_sin_sanear() {
        // El saneado es de `clean_title`: aquí el secreto y el control siguen en el texto.
        let raw = first_user_message(SECRETS).expect("hay mensaje");
        assert!(raw.contains("token=abc123"), "{raw:?}");
    }

    // ---- saneado del título (D6) ----

    #[test]
    fn el_titulo_no_lleva_secretos_control_bidi_ni_saltos_de_linea() {
        let raw = first_user_message(SECRETS).expect("hay mensaje");
        let title = clean_title(&raw);
        assert!(title.contains("token=***"), "{title:?}");
        assert!(!title.contains("abc123"), "{title:?}");
        assert!(!title.contains('\n'), "{title:?}");
        assert!(!title.contains('\u{1b}'), "{title:?}");
        assert!(
            !title.contains('\u{202E}') && !title.contains('\u{202C}'),
            "{title:?}"
        );
        assert!(!title.chars().any(char::is_control), "{title:?}");
        // Los saltos de línea pasan a espacios: las dos líneas siguen separadas.
        assert!(title.contains("entrar segunda"), "{title:?}");
    }

    // ---- antigüedad (D7) ----

    #[test]
    fn la_antiguedad_se_dice_en_minutos_horas_y_dias() {
        let s = Duration::from_secs;
        for (elapsed, expected) in [
            (s(0), "hace un momento"),
            (s(59), "hace un momento"),
            (s(60), "hace 1 min"),
            (s(5 * 60), "hace 5 min"),
            (s(59 * 60 + 59), "hace 59 min"),
            (s(3600), "hace 1 h"),
            (s(3 * 3600 + 1800), "hace 3 h"),
            (s(23 * 3600 + 3599), "hace 23 h"),
            (s(86_400), "hace 1 día"),
            (s(2 * 86_400), "hace 2 días"),
            (s(2 * 86_400 + 86_399), "hace 2 días"),
            (s(30 * 86_400), "hace 30 días"),
        ] {
            assert_eq!(age(elapsed), expected, "{elapsed:?}");
        }
    }

    // ---- rutas de Windows (#125) ----

    #[test]
    fn una_ruta_de_windows_se_codifica_igual_que_una_de_unix() {
        for (folder, expected) in [
            (r"C:\Users\x\mi proyecto", "C--Users-x-mi-proyecto"),
            ("D:/a/b", "D--a-b"),
            (r"\\srv\sh", "--srv-sh"),
            (r"C:\Users\x\Descripción", "C--Users-x-Descripci-n"),
            (r"C:\Users\x\", "C--Users-x-"),
        ] {
            assert_eq!(encode_folder(Path::new(folder)), expected, "{folder}");
        }
    }

    // ---- buscar una carpeta por su nombre: reparto de resultados (#125 T7) ----

    fn path(text: &str) -> PathBuf {
        PathBuf::from(text)
    }

    fn refused_with(r: Result<PathBuf, PrepareError>) -> String {
        match r {
            Err(PrepareError::Refused(text)) => text,
            other => panic!("debía ser un rechazo y fue {other:?}"),
        }
    }

    #[test]
    fn los_topes_de_la_busqueda_son_los_acordados() {
        assert_eq!(MAX_WALK, 10_000);
        assert_eq!(WALK_TIME, Duration::from_secs(2));
        assert_eq!(MAX_DEPTH, 4);
        assert_eq!(MAX_CANDIDATES, 5);
    }

    #[test]
    fn marked_cambia_lo_que_no_se_ve_o_engana_por_el_caracter_de_reemplazo() {
        // Bidi, control y ancho cero: nada de eso puede pasar al texto que lee el modelo.
        for (raw, expected) in [
            ("a\u{202E}b", "a\u{FFFD}b"),
            ("a\u{1b}[31mb", "a\u{FFFD}[31mb"),
            ("a\u{200B}b", "a\u{FFFD}b"),
            ("\u{202E}\u{202E}", "\u{FFFD}\u{FFFD}"),
        ] {
            assert_eq!(marked(raw), expected, "{raw:?}");
        }
    }

    #[test]
    fn marked_deja_pasar_lo_normal_incluidas_las_rutas_de_windows_y_los_acentos() {
        for text in [
            "proyecto",
            r"C:\Users\ana\Descripción 🦜",
            "/home/ana/mi proyecto",
            "",
        ] {
            assert_eq!(marked(text), text);
        }
    }

    #[test]
    fn una_busqueda_entera_sin_motivos_da_el_motivo_vacio() {
        assert!(incomplete(0, None, 10, Duration::from_secs(2)).is_empty());
    }

    #[test]
    fn los_motivos_de_una_busqueda_incompleta_se_dicen_uno_por_uno_y_en_orden() {
        let t = Duration::from_secs(2);
        assert_eq!(
            incomplete(1, None, 10, t),
            ["1 carpeta no se pudo leer".to_owned()]
        );
        assert_eq!(
            incomplete(3, None, 10, t),
            ["3 carpetas no se pudieron leer".to_owned()]
        );
        assert_eq!(
            incomplete(0, Some(Stop::Cap), 3, t),
            ["se dejó de buscar tras mirar 3 entradas".to_owned()]
        );
        assert_eq!(
            incomplete(0, Some(Stop::Time), 3, t),
            ["se dejó de buscar al cumplirse el plazo de 2 s".to_owned()]
        );
        // Con las dos cosas, primero las ilegibles.
        assert_eq!(
            incomplete(2, Some(Stop::Cap), 7, t),
            [
                "2 carpetas no se pudieron leer".to_owned(),
                "se dejó de buscar tras mirar 7 entradas".to_owned()
            ]
        );
    }

    #[test]
    fn una_sola_carpeta_con_la_busqueda_entera_es_la_carpeta() {
        let one = path(r"C:\Users\ana\proj");
        assert_eq!(
            folder_outcome("proj", std::slice::from_ref(&one), &[]),
            Ok(one)
        );
    }

    #[test]
    fn una_sola_carpeta_con_la_busqueda_incompleta_se_rechaza_con_la_candidata() {
        let one = path(r"C:\Users\ana\proj");
        let why = ["se dejó de buscar tras mirar 3 entradas".to_owned()];
        let text = refused_with(folder_outcome("proj", &[one], &why));
        assert_eq!(
            text,
            "encontré «proj» en C:\\Users\\ana\\proj, pero la búsqueda quedó incompleta (se dejó de \
             buscar tras mirar 3 entradas) y puede haber otra con el mismo nombre; di la ruta completa"
        );
    }

    #[test]
    fn varios_motivos_de_una_incompleta_van_separados_por_punto_y_coma() {
        let why = ["1 carpeta no se pudo leer".to_owned(), "otro".to_owned()];
        let text = refused_with(folder_outcome("p", &[path(r"C:\p")], &why));
        assert!(text.contains("(1 carpeta no se pudo leer; otro)"), "{text}");
    }

    #[test]
    fn ninguna_carpeta_con_la_busqueda_entera_lo_dice_sin_motivos() {
        let text = refused_with(folder_outcome("proj", &[], &[]));
        assert_eq!(
            text,
            "no encontré ninguna carpeta llamada «proj» en tu carpeta personal (hasta 4 niveles, \
             sin las ocultas); di su ruta completa"
        );
    }

    #[test]
    fn ninguna_carpeta_con_la_busqueda_incompleta_anade_cada_motivo() {
        let why = [
            "2 carpetas no se pudieron leer".to_owned(),
            "se dejó de buscar al cumplirse el plazo de 2 s".to_owned(),
        ];
        let text = refused_with(folder_outcome("proj", &[], &why));
        assert_eq!(
            text,
            "no encontré ninguna carpeta llamada «proj» en tu carpeta personal (hasta 4 niveles, \
             sin las ocultas); 2 carpetas no se pudieron leer; se dejó de buscar al cumplirse el \
             plazo de 2 s; di su ruta completa"
        );
    }

    #[test]
    fn varias_carpetas_se_ensenan_una_por_linea() {
        let hits = [path(r"C:\u\a\proj"), path(r"C:\u\b\proj")];
        let text = refused_with(folder_outcome("proj", &hits, &[]));
        assert_eq!(
            text,
            "hay varias carpetas llamadas «proj»; pregunta cuál y usa su ruta:\nC:\\u\\a\\proj\nC:\\u\\b\\proj"
        );
    }

    #[test]
    fn varias_carpetas_con_la_busqueda_incompleta_lo_dicen_antes_de_los_candidatos() {
        let hits = [path(r"C:\u\a\proj"), path(r"C:\u\b\proj")];
        let why = ["se dejó de buscar tras mirar 9 entradas".to_owned()];
        let text = refused_with(folder_outcome("proj", &hits, &why));
        assert!(
            text.starts_with(
                "hay varias carpetas llamadas «proj» (y la búsqueda quedó incompleta: se dejó de \
                 buscar tras mirar 9 entradas); pregunta cuál y usa su ruta:\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn con_cinco_candidatas_no_hay_resto_y_con_seis_se_cuenta_la_que_falta() {
        let many = |n: usize| -> Vec<PathBuf> {
            (0..n).map(|i| path(&format!(r"C:\u\d{i}\proj"))).collect()
        };
        let five = refused_with(folder_outcome("proj", &many(5), &[]));
        assert_eq!(five.lines().count(), 1 + 5, "{five}");
        assert!(!five.contains("más)"), "{five}");
        let six = refused_with(folder_outcome("proj", &many(6), &[]));
        // La cabecera, 5 candidatas y el resto; la sexta no se enseña.
        assert_eq!(six.lines().count(), 1 + 5 + 1, "{six}");
        assert!(six.ends_with("\n(y 1 más)"), "{six}");
        assert!(!six.contains(r"d5\proj"), "{six}");
        let nine = refused_with(folder_outcome("proj", &many(9), &[]));
        assert!(nine.ends_with("\n(y 4 más)"), "{nine}");
    }

    #[test]
    fn un_nombre_o_una_ruta_con_caracteres_peligrosos_sale_marcado_en_todos_los_textos() {
        let name = "p\u{202E}j";
        let hit = path("C:\\u\\a\u{202E}\\p\u{202E}j");
        let why = ["m".to_owned()];
        let texts = [
            refused_with(folder_outcome(name, std::slice::from_ref(&hit), &why)),
            refused_with(folder_outcome(name, &[], &[])),
            refused_with(folder_outcome(name, &[hit.clone(), hit], &[])),
        ];
        for text in texts {
            assert!(!text.contains('\u{202E}'), "{text:?}");
            assert!(text.contains("p\u{FFFD}j"), "{text:?}");
        }
    }

    // ---- nombre de un `.jsonl` (D8) ----

    const ID: &str = "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b";

    #[test]
    fn solo_un_uuid_punto_jsonl_es_una_sesion() {
        assert_eq!(
            session_of(format!("{ID}.jsonl").as_bytes()).as_deref(),
            Some(ID)
        );
        // Mayúsculas: sigue siendo hexadecimal.
        let upper = ID.to_uppercase();
        assert_eq!(session_of(format!("{upper}.jsonl").as_bytes()), Some(upper));
        for bad in [
            ID.to_owned(),
            format!("{ID}.json"),
            format!("{ID}.jsonl.bak"),
            format!("{ID}.JSONL"),
            format!(" {ID}.jsonl"),
            format!("../{ID}.jsonl"),
            format!(r"..\{ID}.jsonl"),
            format!("-{}.jsonl", &ID[1..]),
            "agent-0b9e5a52.jsonl".to_owned(),
            ".jsonl".to_owned(),
            String::new(),
        ] {
            assert_eq!(session_of(bad.as_bytes()), None, "{bad:?}");
        }
        // Un nombre que no es UTF-8 no es una sesión, y no hay pánico.
        assert_eq!(session_of(&[0xff, 0xfe, b'.', b'j']), None);
    }

    // ---- tiempo desde el `mtime` (D7) ----

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn el_tiempo_transcurrido_es_ahora_menos_mtime() {
        assert_eq!(elapsed(at(1_000), 400), Duration::from_secs(600));
        assert_eq!(elapsed(at(1_000), 1_000), Duration::ZERO);
    }

    #[test]
    fn un_mtime_futuro_da_cero_y_no_pasa_a_hace_siglos() {
        assert_eq!(elapsed(at(1_000), 1_001), Duration::ZERO);
        assert_eq!(elapsed(at(1_000), i64::MAX), Duration::ZERO);
        assert_eq!(age(elapsed(at(1_000), 5_000)), "hace un momento");
    }

    #[test]
    fn un_mtime_negativo_se_cuenta_desde_1970() {
        assert_eq!(elapsed(at(1_000), -1), Duration::from_secs(1_000));
        assert_eq!(elapsed(at(1_000), i64::MIN), Duration::from_secs(1_000));
    }

    #[test]
    fn un_reloj_anterior_a_1970_no_hace_panico() {
        let before = UNIX_EPOCH - Duration::from_secs(10);
        assert_eq!(elapsed(before, 500), Duration::ZERO);
        assert_eq!(elapsed(before, -5), Duration::ZERO);
    }
}
