//! Registro hacia stderr que cambia cada clave conocida por `***` (CLAUDE.md §3.4).

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;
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

/// Tope de tamaño del registro en producción (ADR-77): al pasar de aquí se rota a `<path>.1`.
pub const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// Archivo de registro con rotación por tamaño (ADR-77, solo Windows): cada evento se añade al
/// final. Si al añadir se pasaría de `max_bytes`, el archivo se renombra a `<path>.1` (se reemplaza
/// el anterior si lo hubiera) y el evento abre un archivo nuevo. Un evento mayor que `max_bytes`
/// se escribe igual, en un archivo recién abierto.
pub struct LogFile {
    path: PathBuf,
    max_bytes: u64,
}

impl LogFile {
    pub fn new(path: PathBuf, max_bytes: u64) -> Self {
        Self { path, max_bytes }
    }

    /// Añade `data` al final del archivo, rotando antes si hiciera falta.
    /// Si `path` es un enlace simbólico, devuelve error y no escribe nada.
    pub fn append(&self, data: &[u8]) -> io::Result<()> {
        // Un enlace simbólico podría apuntar fuera de la carpeta privada (RF-05).
        // `symlink_metadata` no sigue el enlace; `NotFound` es un archivo que aún no existe.
        match std::fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::other("el registro es un enlace simbólico"));
            }
            Ok(meta) => {
                // El evento más lo que ya hay: si pasaría del tope, se rota antes de escribir.
                if meta.len() + data.len() as u64 > self.max_bytes {
                    self.rotate()?;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(data)
    }

    /// Renombra el archivo actual a `<path>.1` (reemplaza el anterior si lo hubiera).
    fn rotate(&self) -> io::Result<()> {
        let mut backup = self.path.clone().into_os_string();
        backup.push(".1");
        std::fs::rename(&self.path, PathBuf::from(backup))
    }
}

/// Añade una línea suelta al registro de archivo (ADR-77), para avisos anteriores al registro:
/// se rota igual que los eventos, con el tope de producción.
pub fn append_file(path: &std::path::Path, data: &[u8]) -> io::Result<()> {
    LogFile::new(path.to_path_buf(), LOG_MAX_BYTES).append(data)
}

/// Sumidero de un `RedactingWriter`: la consola (stderr) o el archivo de registro (ADR-77).
pub enum Sink {
    Stderr,
    File(Arc<LogFile>),
}

impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            Sink::Stderr => io::stderr().write(data),
            Sink::File(f) => f.append(data).map(|()| data.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `MakeWriter` para `tracing_subscriber::fmt`: un `RedactingWriter` sobre stderr por evento.
#[derive(Clone)]
pub struct RedactingMakeWriter {
    keys: Arc<[String]>,
    sink: Sink,
}

impl Clone for Sink {
    fn clone(&self) -> Self {
        match self {
            Sink::Stderr => Sink::Stderr,
            Sink::File(f) => Sink::File(Arc::clone(f)),
        }
    }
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
        Self {
            keys: keys.into(),
            sink: Sink::Stderr,
        }
    }

    /// Igual que `new`, pero cada evento va entero al archivo `file` con las claves ocultas.
    pub fn to_file(keys: impl IntoIterator<Item = String>, file: LogFile) -> Self {
        let mut me = Self::new(keys);
        me.sink = Sink::File(Arc::new(file));
        me
    }
}

impl<'a> MakeWriter<'a> for RedactingMakeWriter {
    type Writer = RedactingWriter<Sink>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::new(self.keys.clone(), self.sink.clone())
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

    // --- LogFile (ADR-77) ---

    fn logfile(dir: &std::path::Path, max: u64) -> LogFile {
        LogFile::new(dir.join("dayana.log"), max)
    }

    #[test]
    fn append_creates_the_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 100);
        f.append(b"hola").expect("append");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("lee"),
            b"hola"
        );
    }

    #[test]
    fn append_adds_at_the_end() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 100);
        f.append(b"uno ").expect("a");
        f.append(b"dos").expect("b");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("lee"),
            b"uno dos"
        );
    }

    #[test]
    fn append_rotates_when_the_next_event_would_pass_the_limit() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 5);
        f.append(b"12345").expect("justo");
        // Otra igual pasaría de 5: rota y empieza archivo nuevo.
        f.append(b"abcde").expect("rota");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log.1")).expect("viejo"),
            b"12345"
        );
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("nuevo"),
            b"abcde"
        );
    }

    #[test]
    fn append_fills_exactly_to_the_limit_without_rotating() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 5);
        f.append(b"123").expect("a");
        f.append(b"45").expect("b");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("lee"),
            b"12345"
        );
        assert!(!tmp.path().join("dayana.log.1").exists());
    }

    #[test]
    fn rotation_replaces_a_previous_backup() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 3);
        f.append(b"aaa").expect("1");
        f.append(b"bbb").expect("2");
        f.append(b"ccc").expect("3");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log.1")).expect("viejo"),
            b"bbb"
        );
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("nuevo"),
            b"ccc"
        );
    }

    #[test]
    fn a_single_event_bigger_than_the_limit_is_written_anyway() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let f = logfile(tmp.path(), 3);
        f.append(b"demasiado largo").expect("escribe");
        assert_eq!(
            std::fs::read(tmp.path().join("dayana.log")).expect("lee"),
            b"demasiado largo"
        );
    }

    #[cfg(unix)]
    #[test]
    fn append_refuses_a_symlink_without_writing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let real = tmp.path().join("real.log");
        std::fs::write(&real, b"original").expect("real");
        let link = tmp.path().join("dayana.log");
        std::os::unix::fs::symlink(&real, &link).expect("enlace");
        let f = LogFile::new(link, 100);
        assert!(f.append(b"malo").is_err());
        assert_eq!(std::fs::read(&real).expect("real"), b"original");
    }

    #[test]
    fn to_file_writes_a_whole_event_with_keys_hidden() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("dayana.log");
        let m =
            RedactingMakeWriter::to_file(["sk-abc".to_owned()], LogFile::new(path.clone(), 1000));
        let mut w = m.make_writer();
        w.write_all(b"clave sk-abc aqui").expect("write");
        drop(w);
        assert_eq!(std::fs::read(&path).expect("lee"), b"clave *** aqui");
    }
}
