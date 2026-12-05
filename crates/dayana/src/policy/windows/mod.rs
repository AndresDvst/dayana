//! Política de seguridad de Windows (W-07a; RF-05, CC-07.1, ADR-67, ADR-68 y ADR-70).
//!
//! Es PURA y no lleva `cfg`: no toca el disco, ni el entorno, ni `std::os::*`, así que sus pruebas
//! corren igual en Linux (G1-L) y en Wine. Trabaja sobre `&str` y no sobre `Path`, porque en Linux
//! `Path::new(r"C:\Users\x")` es un solo componente.
//!
//! - [`command`]: la clasificación de una línea de órdenes de Windows y el plan de ejecución.
//! - [`elevate`]: `sudo` con UAC, `open` y la papelera: las decisiones puras de W-08a.
//! - [`paths`]: las rutas protegidas y la normalización detrás de [`paths::PathResolver`].
//! - [`process`]: a quién nunca cierra `process_kill` (W-10c, M6).
//! - [`wiring`]: la conexión con `risk::classify` y con `run_command` (W-07b T3): la política instalada
//!   una vez, el plan de ejecución y el `CmdSpec` que se lanza con la barrera.

pub mod command;
pub mod elevate;
pub mod paths;
pub mod process;
pub mod wiring;

/// Los componentes no vacíos de `path`, partido por `\` y por `/` (en Windows valen las dos).
pub(crate) fn components(path: &str) -> Vec<&str> {
    path.split(['\\', '/']).filter(|c| !c.is_empty()).collect()
}

/// Dobles y datos de prueba compartidos por las pruebas de `command` y de `paths`.
#[cfg(test)]
pub(crate) mod fakes {
    use super::paths::{KnownFolders, PathResolver, Resolved};
    use dayana_common::paths::Paths;
    use std::io;
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub(crate) fn kf() -> KnownFolders {
        KnownFolders::new(
            r"C:\Users\x",
            r"C:\Users\x\AppData\Roaming",
            r"C:\Users\x\AppData\Local",
            r"C:\ProgramData",
            r"C:\Program Files",
            r"C:\Windows\System32",
        )
        .expect("carpetas de prueba válidas")
    }

    /// Las rutas de Dayana en Windows. En Linux `join` pone `/`: las rutas que salen llevan barras
    /// mezcladas (`…\Roaming/Dayana`), y la política tiene que tratarlas igual que con `\`.
    pub(crate) fn paths() -> Paths {
        Paths::resolve_windows(
            Path::new(r"C:\Users\x"),
            Path::new(r"C:\Users\x\AppData\Roaming"),
            Path::new(r"C:\Users\x\AppData\Local"),
        )
    }

    /// Resolutor de mentira: por defecto, la identidad con un solo enlace. Cuenta las llamadas,
    /// porque una UNC no se puede resolver (fuga de NTLM).
    #[derive(Default)]
    pub(crate) struct FakeResolver {
        map: Vec<(String, (String, u32))>,
        fail: Vec<String>,
        missing: Vec<String>,
        calls: AtomicU32,
    }

    impl FakeResolver {
        pub(crate) fn identity() -> Self {
            Self::default()
        }

        /// `from` se resuelve a `to`, con `links` enlaces (se compara sin mayúsculas).
        pub(crate) fn map(mut self, from: &str, to: &str, links: u32) -> Self {
            self.map
                .push((from.to_lowercase(), (to.to_string(), links)));
            self
        }

        pub(crate) fn fail(mut self, input: &str) -> Self {
            self.fail.push(input.to_lowercase());
            self
        }

        /// `input` no existe: el resolutor da `NotFound` (un archivo que se va a crear).
        pub(crate) fn missing(mut self, input: &str) -> Self {
            self.missing.push(input.to_lowercase());
            self
        }

        pub(crate) fn calls(&self) -> u32 {
            self.calls.load(Ordering::Relaxed)
        }
    }

    impl PathResolver for FakeResolver {
        fn resolve(&self, input: &str) -> io::Result<Resolved> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            let key = input.to_lowercase();
            if self.fail.contains(&key) {
                return Err(io::Error::other("el doble falla a propósito"));
            }
            if self.missing.contains(&key) {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            let found = self.map.iter().find(|(from, _)| *from == key);
            let (final_path, links) = match found {
                Some((_, (to, links))) => (to.clone(), *links),
                None => (input.to_string(), 1),
            };
            Ok(Resolved {
                final_path,
                links,
                handle: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::components;

    #[test]
    fn components_parte_por_las_dos_barras_y_quita_los_vacios() {
        assert_eq!(components(r"C:\Users\x"), ["C:", "Users", "x"]);
        assert_eq!(components("C:/Users//x/"), ["C:", "Users", "x"]);
        assert_eq!(components(r"\\srv\share\a"), ["srv", "share", "a"]);
        assert_eq!(components(r"C:\a/b\c"), ["C:", "a", "b", "c"]);
        assert!(components("").is_empty());
        assert!(components(r"\/\").is_empty());
    }
}
