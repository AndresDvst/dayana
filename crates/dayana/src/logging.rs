//! Registro hacia stderr que cambia cada clave conocida por `***` (CLAUDE.md §3.4).

use std::io::{self, Write};
use std::sync::Arc;

use tracing_subscriber::fmt::MakeWriter;

/// Junta la salida de un evento y, al soltarse, escribe en `inner` el texto con las claves
/// sustituidas por `***`. Las claves vacías se ignoran. Juntar todo el evento evita que una
/// clave partida entre dos `write` se escape.
pub struct RedactingWriter<W: Write> {
    keys: Arc<[String]>,
    inner: W,
    buf: Vec<u8>,
}

impl<W: Write> RedactingWriter<W> {
    pub(crate) fn new(keys: Arc<[String]>, inner: W) -> Self {
        Self {
            keys,
            inner,
            buf: Vec::new(),
        }
    }
}

/// Sustituye cada aparición de cada clave no vacía por `***`. Es correcta por construcción:
/// `Secrets::load` solo admite claves de `[A-Za-z0-9._~+/=-]`, que `fmt` escribe tal cual
/// también con `Debug`; la forma escapada de `new` solo cubre claves que no vengan de ahí.
fn redact(keys: &[String], text: &[u8]) -> Vec<u8> {
    // `fmt` solo escribe UTF-8, y una clave (UTF-8 válido) sobrevive intacta a `lossy`.
    let mut out = String::from_utf8_lossy(text).into_owned();
    for key in keys.iter().filter(|k| !k.is_empty()) {
        out = out.replace(key.as_str(), "***");
    }
    out.into_bytes()
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        // Nada: el evento se emite entero al soltar el writer.
        Ok(())
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        let out = redact(&self.keys, &self.buf);
        // Se descarta a propósito (CLAUDE.md §4): si stderr falla, el que falla es el propio
        // registro y no queda otro canal donde avisar; y un pánico en `drop` puede abortar.
        if self.inner.write_all(&out).is_err() {}
    }
}

/// `MakeWriter` para `tracing_subscriber::fmt`: un `RedactingWriter` sobre stderr por evento.
#[derive(Clone)]
pub struct RedactingMakeWriter {
    keys: Arc<[String]>,
}

impl RedactingMakeWriter {
    pub fn new(keys: impl IntoIterator<Item = String>) -> Self {
        let mut all = Vec::new();
        for key in keys.into_iter().filter(|k| !k.is_empty()) {
            // Un campo `?valor` sale como lo da `Debug` (`\"`, `\\`): esa forma también se oculta.
            let debug = format!("{key:?}");
            if let Some(escaped) = debug.strip_prefix('"').and_then(|d| d.strip_suffix('"'))
                && escaped != key
            {
                all.push(escaped.to_owned());
            }
            all.push(key);
        }
        let mut keys = all;
        // La más larga primero: si una clave contiene a otra, no queda un trozo a la vista.
        keys.sort_by_key(|k| std::cmp::Reverse(k.len()));
        Self { keys: keys.into() }
    }
}

impl<'a> MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter<io::Stderr>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::new(self.keys.clone(), io::stderr())
    }
}

/// stderr con las claves ocultas para lo que se escribe fuera del registro (el modo texto de
/// Windows): cada `write` es un evento, como en el registro. Si stderr falla se descarta, igual que
/// allí. Quien escribe debe hacerlo de una sola vez (`write_all`): una clave partida entre dos
/// `write` no se ve.
pub struct RedactedStderr(RedactingMakeWriter);

impl RedactedStderr {
    pub fn new(keys: impl IntoIterator<Item = String>) -> Self {
        Self(RedactingMakeWriter::new(keys))
    }
}

impl Write for RedactedStderr {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // El evento sale entero al soltar el writer; `RedactingWriter::write` no falla.
        let mut writer = self.0.make_writer();
        writer.write_all(data)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[&str]) -> Arc<[String]> {
        list.iter().map(|k| (*k).to_owned()).collect()
    }

    /// Escribe `chunks` en un solo evento y devuelve lo que llegó a `inner`.
    fn run(list: &[&str], chunks: &[&str]) -> String {
        let mut out = Vec::new();
        {
            let mut w = RedactingWriter::new(keys(list), &mut out);
            for c in chunks {
                w.write_all(c.as_bytes()).expect("write");
            }
        }
        String::from_utf8(out).expect("utf8")
    }

    #[test]
    fn replaces_a_known_key() {
        assert_eq!(run(&["sk-abc123"], &["token sk-abc123 ok"]), "token *** ok");
    }

    #[test]
    fn replaces_several_keys_and_repeats() {
        assert_eq!(
            run(&["aaa", "bbb"], &["aaa-bbb-aaa y bbb"]),
            "***-***-*** y ***"
        );
    }

    #[test]
    fn ignores_empty_keys() {
        assert_eq!(run(&["", "sk-1"], &["a sk-1 b"]), "a *** b");
        assert_eq!(run(&[""], &["texto"]), "texto");
    }

    #[test]
    fn without_keys_text_is_intact() {
        assert_eq!(run(&[], &["nada que ocultar\n"]), "nada que ocultar\n");
    }

    #[test]
    fn key_split_across_writes_is_still_replaced() {
        assert_eq!(
            run(&["sk-abc123"], &["token sk-a", "bc1", "23 ok"]),
            "token *** ok"
        );
    }

    #[test]
    fn longer_key_wins_when_one_contains_another() {
        let m = RedactingMakeWriter::new(["abc".to_owned(), "abcdef".to_owned()]);
        assert_eq!(redact(&m.keys, b"x abcdef y"), b"x *** y");
    }

    #[test]
    fn a_key_with_underscores_is_replaced_raw_and_in_debug() {
        // O-1 (G0 de F5): `_` es válido en las claves; ni `Debug` ni JSON lo escapan.
        let key = "gsk_abc_DEF-123";
        let m = RedactingMakeWriter::new([key.to_owned()]);
        let text = format!("raw={key} dbg={key:?} json={{\"k\":\"{key}\"}}");
        assert_eq!(
            redact(&m.keys, text.as_bytes()),
            br#"raw=*** dbg="***" json={"k":"***"}"#
        );
    }

    #[test]
    fn key_printed_with_debug_escapes_is_still_replaced() {
        let key = r#"ab"c\d"#;
        let m = RedactingMakeWriter::new([key.to_owned()]);
        let text = format!("raw={key} dbg={key:?}");
        assert_eq!(redact(&m.keys, text.as_bytes()), br#"raw=*** dbg="***""#);
    }

    #[test]
    fn make_writer_hands_its_keys_to_every_writer() {
        let m = RedactingMakeWriter::new(["sk-1".to_owned()]);
        assert_eq!(&*m.make_writer().keys, &*m.keys);
    }

    #[test]
    fn make_writer_drops_empty_keys() {
        let m = RedactingMakeWriter::new(["".to_owned(), "k".to_owned()]);
        assert_eq!(m.keys.len(), 1);
    }
}
