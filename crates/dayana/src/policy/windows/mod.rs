//! Política de seguridad de Windows (W-07a; RF-05, CC-07.1, ADR-67, ADR-68 y ADR-70).
//!
//! Es PURA y no lleva `cfg`: no toca el disco, ni el entorno, ni `std::os::*`, así que sus pruebas
//! corren igual en Linux (G1-L) y en Wine. Trabaja sobre `&str` y no sobre `Path`, porque en Linux
//! `Path::new(r"C:\Users\x")` es un solo componente.
//!
//! - [`command`]: la clasificación de una línea de órdenes de Windows y el plan de ejecución.
//! - [`paths`]: las rutas protegidas y la normalización detrás de [`paths::PathResolver`].
//!
//! Todavía no está conectada a `risk::classify` ni a `paths::protection` (la conexión es de W-07b).

pub mod command;
pub mod paths;

/// Los componentes no vacíos de `path`, partido por `\` y por `/` (en Windows valen las dos).
pub fn components(path: &str) -> Vec<&str> {
    path.split(['\\', '/']).filter(|c| !c.is_empty()).collect()
}

/// Dobles y datos de prueba compartidos por las pruebas de `command` y de `paths`.
#[cfg(test)]
pub(crate) mod fakes {
    use super::paths::{KnownFolders, PathResolver, Resolved};
    use dayana_common::paths::Paths;
    use std::cell::Cell;
    use std::io;
    use std::path::Path;

    pub(crate) fn kf() -> KnownFolders {
        KnownFolders {
            profile: r"C:\Users\x".into(),
            roaming_app_data: r"C:\Users\x\AppData\Roaming".into(),
            local_app_data: r"C:\Users\x\AppData\Local".into(),
            program_data: r"C:\ProgramData".into(),
            program_files: r"C:\Program Files".into(),
            system32: r"C:\Windows\System32".into(),
        }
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
        map: Vec<(String, Resolved)>,
        fail: Vec<String>,
        calls: Cell<u32>,
    }

    impl FakeResolver {
        pub(crate) fn identity() -> Self {
            Self::default()
        }

        /// `from` se resuelve a `to`, con `links` enlaces (se compara sin mayúsculas).
        pub(crate) fn map(mut self, from: &str, to: &str, links: u32) -> Self {
            let r = Resolved {
                final_path: to.to_string(),
                links,
            };
            self.map.push((from.to_lowercase(), r));
            self
        }

        pub(crate) fn fail(mut self, input: &str) -> Self {
            self.fail.push(input.to_lowercase());
            self
        }

        pub(crate) fn calls(&self) -> u32 {
            self.calls.get()
        }
    }

    impl PathResolver for FakeResolver {
        fn resolve(&self, input: &str) -> io::Result<Resolved> {
            self.calls.set(self.calls.get() + 1);
            let key = input.to_lowercase();
            if self.fail.contains(&key) {
                return Err(io::Error::other("el doble falla a propósito"));
            }
            let found = self.map.iter().find(|(from, _)| *from == key);
            Ok(match found {
                Some((_, r)) => r.clone(),
                None => Resolved {
                    final_path: input.to_string(),
                    links: 1,
                },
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
