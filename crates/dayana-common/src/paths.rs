//! Rutas XDG de Dayana. La función es pura: no lee el entorno ni toca el disco.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Rutas resueltas (arquitectura §9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// `$XDG_CONFIG_HOME/dayana` o `~/.config/dayana`.
    pub config_dir: PathBuf,
    /// `$XDG_DATA_HOME/dayana` o `~/.local/share/dayana`.
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub secrets_file: PathBuf,
    pub db_file: PathBuf,
    pub models_dir: PathBuf,
}

impl Paths {
    /// Una variable XDG ausente, vacía o relativa se trata como no definida (especificación XDG).
    pub fn resolve(
        home: &Path,
        xdg_config_home: Option<&OsStr>,
        xdg_data_home: Option<&OsStr>,
    ) -> Paths {
        let config_dir = xdg_base(home, xdg_config_home, ".config").join("dayana");
        let data_dir = xdg_base(home, xdg_data_home, ".local/share").join("dayana");
        Paths {
            config_file: config_dir.join("config.toml"),
            secrets_file: config_dir.join("secrets.toml"),
            db_file: data_dir.join("dayana.db"),
            models_dir: data_dir.join("models"),
            config_dir,
            data_dir,
        }
    }
}

fn xdg_base(home: &Path, var: Option<&OsStr>, default: &str) -> PathBuf {
    match var.map(Path::new) {
        Some(dir) if dir.is_absolute() => dir.to_path_buf(),
        _ => home.join(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/home/ana")
    }

    #[test]
    fn sin_variables_xdg_usa_los_valores_por_defecto() {
        let p = Paths::resolve(&home(), None, None);
        assert_eq!(p.config_dir, Path::new("/home/ana/.config/dayana"));
        assert_eq!(p.data_dir, Path::new("/home/ana/.local/share/dayana"));
        assert_eq!(
            p.config_file,
            Path::new("/home/ana/.config/dayana/config.toml")
        );
        assert_eq!(
            p.secrets_file,
            Path::new("/home/ana/.config/dayana/secrets.toml")
        );
        assert_eq!(
            p.db_file,
            Path::new("/home/ana/.local/share/dayana/dayana.db")
        );
        assert_eq!(
            p.models_dir,
            Path::new("/home/ana/.local/share/dayana/models")
        );
    }

    #[test]
    fn con_variables_xdg_las_usa_en_lugar_de_home() {
        let p = Paths::resolve(
            &home(),
            Some(OsStr::new("/x/cfg")),
            Some(OsStr::new("/x/data")),
        );
        assert_eq!(p.config_dir, Path::new("/x/cfg/dayana"));
        assert_eq!(p.data_dir, Path::new("/x/data/dayana"));
        assert_eq!(p.config_file, Path::new("/x/cfg/dayana/config.toml"));
        assert_eq!(p.secrets_file, Path::new("/x/cfg/dayana/secrets.toml"));
        assert_eq!(p.db_file, Path::new("/x/data/dayana/dayana.db"));
        assert_eq!(p.models_dir, Path::new("/x/data/dayana/models"));
    }

    #[test]
    fn solo_una_variable_definida_no_afecta_a_la_otra() {
        let p = Paths::resolve(&home(), Some(OsStr::new("/x/cfg")), None);
        assert_eq!(p.config_dir, Path::new("/x/cfg/dayana"));
        assert_eq!(p.data_dir, Path::new("/home/ana/.local/share/dayana"));
    }

    #[test]
    fn variable_xdg_vacia_equivale_a_no_definida() {
        let p = Paths::resolve(&home(), Some(OsStr::new("")), Some(OsStr::new("")));
        assert_eq!(p, Paths::resolve(&home(), None, None));
    }

    #[test]
    fn variable_xdg_relativa_se_ignora_en_cada_una() {
        let base = Paths::resolve(&home(), None, None);
        for rel in ["relativa/cfg", "./data"] {
            let p = Paths::resolve(&home(), Some(OsStr::new(rel)), None);
            assert_eq!(p, base, "XDG_CONFIG_HOME={rel}");
            let p = Paths::resolve(&home(), None, Some(OsStr::new(rel)));
            assert_eq!(p, base, "XDG_DATA_HOME={rel}");
        }
    }
}
