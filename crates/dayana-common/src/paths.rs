//! Rutas XDG de Dayana. La función es pura: no lee el entorno ni toca el disco.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// Rutas resueltas (arquitectura §9). `resolve` es la de Linux (XDG) y `resolve_windows` la de
/// Windows (ADR-68); `home` es la carpeta personal recibida.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// La carpeta personal con que se resolvió.
    pub home: PathBuf,
    /// Carpeta de temporales propia de Dayana. `None` significa que este SO no tiene una: quien la
    /// use no debe sustituirla por un valor por defecto (p. ej. `/tmp`), sino decidirlo con un
    /// `match` explícito.
    pub tmp_dir: Option<PathBuf>,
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
            home: home.to_path_buf(),
            tmp_dir: None,
            config_file: config_dir.join("config.toml"),
            secrets_file: config_dir.join("secrets.toml"),
            db_file: data_dir.join("dayana.db"),
            models_dir: data_dir.join("models"),
            config_dir,
            data_dir,
        }
    }

    /// Rutas de Windows (ADR-68): la configuración en Roaming y todo lo demás en Local, con los
    /// secretos fuera de `config_dir`. Pura: recibe las carpetas, no lee el entorno.
    pub fn resolve_windows(home: &Path, roaming_app_data: &Path, local_app_data: &Path) -> Paths {
        let config_dir = roaming_app_data.join("Dayana");
        let data_dir = local_app_data.join("Dayana");
        Paths {
            home: home.to_path_buf(),
            tmp_dir: Some(local_app_data.join("Dayana-tmp")),
            config_file: config_dir.join("config.toml"),
            secrets_file: data_dir.join("secrets.bin"),
            db_file: data_dir.join("dayana.db"),
            models_dir: local_app_data.join("Dayana-models"),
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
    #[cfg(unix)] // rutas `/x/cfg` de Linux: en Windows no son absolutas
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
    #[cfg(unix)] // rutas `/x/cfg` de Linux: en Windows no son absolutas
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

    #[test]
    fn resolve_de_linux_conserva_home_y_no_tiene_tmp_dir() {
        let p = Paths::resolve(&home(), None, None);
        assert_eq!(p.home, home());
        assert_eq!(p.tmp_dir, None);
        let p = Paths::resolve(
            &home(),
            Some(OsStr::new("/x/cfg")),
            Some(OsStr::new("/x/d")),
        );
        assert_eq!(p.home, home());
        assert_eq!(p.tmp_dir, None);
    }

    // Las de Windows son funciones puras: corren igual en Linux y en Wine. En Linux `join` usa `/`,
    // así que se compara por componentes (`parent`, `file_name`, `starts_with`), no por el texto.
    fn win() -> (PathBuf, PathBuf, PathBuf) {
        (
            PathBuf::from("/Users/Ana"),
            PathBuf::from("/Users/Ana/AppData/Roaming"),
            PathBuf::from("/Users/Ana/AppData/Local"),
        )
    }

    #[test]
    fn windows_conserva_home_y_pone_la_config_en_roaming() {
        let (home, roaming, local) = win();
        let p = Paths::resolve_windows(&home, &roaming, &local);
        assert_eq!(p.home, home);
        assert_eq!(p.config_dir.file_name(), Some(OsStr::new("Dayana")));
        assert_eq!(p.config_dir.parent(), Some(roaming.as_path()));
        assert_eq!(p.config_file.file_name(), Some(OsStr::new("config.toml")));
        assert_eq!(p.config_file.parent(), Some(p.config_dir.as_path()));
    }

    #[test]
    fn windows_los_secretos_van_en_local_y_no_en_roaming() {
        let (home, roaming, local) = win();
        let p = Paths::resolve_windows(&home, &roaming, &local);
        assert_eq!(p.secrets_file.file_name(), Some(OsStr::new("secrets.bin")));
        assert!(p.secrets_file.starts_with(&local), "dentro de Local");
        assert!(!p.secrets_file.starts_with(&roaming), "no en Roaming");
        assert!(
            !p.secrets_file.starts_with(&p.config_dir),
            "no cuelga de config_dir"
        );
        assert_eq!(p.secrets_file.parent(), Some(p.data_dir.as_path()));
    }

    #[test]
    fn windows_los_datos_y_la_base_van_en_local_dayana() {
        let (home, roaming, local) = win();
        let p = Paths::resolve_windows(&home, &roaming, &local);
        assert_eq!(p.data_dir.file_name(), Some(OsStr::new("Dayana")));
        assert_eq!(p.data_dir.parent(), Some(local.as_path()));
        assert_eq!(p.db_file.file_name(), Some(OsStr::new("dayana.db")));
        assert_eq!(p.db_file.parent(), Some(p.data_dir.as_path()));
    }

    #[test]
    fn windows_modelos_y_temporales_son_hermanas_de_data_dir_y_no_estan_dentro() {
        let (home, roaming, local) = win();
        let p = Paths::resolve_windows(&home, &roaming, &local);
        let Some(tmp) = p.tmp_dir.clone() else {
            panic!("en Windows hay tmp_dir");
        };
        assert_eq!(p.models_dir.parent(), p.data_dir.parent());
        assert_eq!(tmp.parent(), p.data_dir.parent());
        assert_eq!(p.models_dir.parent(), Some(local.as_path()));
        assert_eq!(p.models_dir.file_name(), Some(OsStr::new("Dayana-models")));
        assert_eq!(tmp.file_name(), Some(OsStr::new("Dayana-tmp")));
        assert!(!p.models_dir.starts_with(&p.data_dir));
        assert!(!tmp.starts_with(&p.data_dir));
        assert_ne!(p.models_dir, tmp);
    }

    #[test]
    fn windows_no_lee_el_entorno_ni_usa_xdg() {
        // Con otras carpetas de entrada, todo sale de ellas y de nada más.
        let p = Paths::resolve_windows(Path::new("/H"), Path::new("/R"), Path::new("/L"));
        assert!(p.config_dir.starts_with("/R"));
        for dir in [&p.data_dir, &p.secrets_file, &p.db_file, &p.models_dir] {
            assert!(dir.starts_with("/L"), "{}", dir.display());
        }
        assert!(matches!(&p.tmp_dir, Some(t) if t.starts_with("/L")));
        assert_eq!(p.home, Path::new("/H"));
    }
}
