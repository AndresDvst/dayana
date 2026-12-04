//! Dónde está todo (`PiperConfig`), `pw-play` y las comprobaciones de la carpeta de voz.

use std::ffi::OsString;
use std::fs::DirBuilder;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{AtFlags, Mode, OFlags, fstat, unlinkat};
use rustix::io::Errno;

use dayana_common::config::{LENGTH_SCALE_RANGE, NOISE_SCALE_RANGE, NOISE_W_RANGE, VoiceConfig};
use dayana_common::paths::Paths;

use super::super::capture::{RecordCommand, find_program};
use super::{PLAY_TIMEOUT, TtsError};
use crate::policy::blacklist::SYSTEM_PATH;

/// Dónde está todo. En producción sale de [`PiperConfig::system`]; las pruebas ponen scripts falsos.
#[derive(Debug, Clone)]
pub struct PiperConfig {
    /// `data_dir/piper/piper`, ruta fija.
    pub piper: PathBuf,
    /// `models_dir/<voz>.onnx`.
    pub voice: PathBuf,
    /// Carpeta de trabajo (`$XDG_RUNTIME_DIR/dayana/tts`); tiene que ser absoluta.
    pub dir: PathBuf,
    /// Carpetas donde buscar `pw-play` (en producción, `SYSTEM_PATH`).
    pub play_dirs: Vec<PathBuf>,
    pub runtime_dir: OsString,
    pub home: OsString,
    /// Plazo de cada `pw-play` (en producción, [`PLAY_TIMEOUT`]).
    pub play_timeout: Duration,
    /// Parámetros de la voz de Piper; `None` = el de la voz. Ver [`PiperConfig::voice_args`].
    pub length_scale: Option<f32>,
    pub noise_scale: Option<f32>,
    pub noise_w: Option<f32>,
}

impl PiperConfig {
    /// La de producción: rutas fijas de `paths`, la voz de `[voice]` y el entorno del demonio.
    pub fn system(paths: &Paths, voice: &VoiceConfig) -> Result<PiperConfig, TtsError> {
        PiperConfig::from_vars(paths, voice, |name| std::env::var_os(name))
    }

    /// Como `pw_record_env`: sin `XDG_RUNTIME_DIR` absoluto no hay carpeta, y nunca se cae a `/tmp`.
    fn from_vars(
        paths: &Paths,
        voice: &VoiceConfig,
        var: impl Fn(&str) -> Option<OsString>,
    ) -> Result<PiperConfig, TtsError> {
        let runtime_dir = var("XDG_RUNTIME_DIR")
            .filter(|v| Path::new(v).is_absolute())
            .ok_or_else(|| {
                TtsError::Folder("XDG_RUNTIME_DIR falta, está vacía o no es absoluta".into())
            })?;
        let home = var("HOME")
            .ok_or_else(|| TtsError::Helper("falta HOME en el entorno del demonio".into()))?;
        Ok(PiperConfig {
            piper: paths.data_dir.join("piper").join("piper"),
            voice: paths
                .models_dir
                .join(format!("{}.onnx", voice.piper_voice())),
            dir: Path::new(&runtime_dir).join("dayana").join("tts"),
            play_dirs: SYSTEM_PATH.iter().map(PathBuf::from).collect(),
            runtime_dir,
            home,
            play_timeout: PLAY_TIMEOUT,
            length_scale: voice.length_scale(),
            noise_scale: voice.noise_scale(),
            noise_w: voice.noise_w(),
        })
    }

    /// Argumentos `--length_scale`, `--noise_scale` y `--noise_w` de los que estén puestos. Un valor
    /// no finito o fuera de rango se omite con un aviso: no llega a Piper.
    pub(super) fn voice_args(&self) -> Vec<OsString> {
        let params = [
            ("--length_scale", self.length_scale, &LENGTH_SCALE_RANGE),
            ("--noise_scale", self.noise_scale, &NOISE_SCALE_RANGE),
            ("--noise_w", self.noise_w, &NOISE_W_RANGE),
        ];
        let mut args = Vec::new();
        for (flag, value, range) in params {
            let Some(v) = value else { continue };
            // `contains` ya rechaza NaN; `is_finite` deja la intención explícita.
            if v.is_finite() && range.contains(&v) {
                args.push(OsString::from(flag));
                args.push(OsString::from(format!("{v}")));
            } else {
                tracing::warn!("voz: {flag} fuera de rango o no finito; no se pasa a Piper");
            }
        }
        args
    }
}

/// Orden de `pw-play` para `wav`: programa buscado SOLO en `dirs`, argv `[wav]`, entorno solo
/// `XDG_RUNTIME_DIR` y `HOME`. `NotFound` si no está.
pub fn pw_play(
    dirs: &[PathBuf],
    runtime_dir: &std::ffi::OsStr,
    home: &std::ffi::OsStr,
    wav: &Path,
) -> io::Result<RecordCommand> {
    let program = find_program(dirs, "pw-play")?;
    // HOME por lo mismo que en `pw_record` (y con su mismo atajo pendiente de la G3 del PC).
    let env = vec![
        (OsString::from("XDG_RUNTIME_DIR"), runtime_dir.to_owned()),
        (OsString::from("HOME"), home.to_owned()),
    ];
    Ok(RecordCommand {
        program,
        args: vec![wav.as_os_str().to_owned()],
        env,
    })
}

/// `uid` es el del usuario y el modo no deja escribir al grupo ni a otros.
pub(crate) fn check_owner(uid: u32, mode: u32) -> Result<(), &'static str> {
    if uid != rustix::process::getuid().as_raw() {
        Err("no es del usuario")
    } else if mode & 0o022 != 0 {
        Err("lo pueden escribir el grupo u otros")
    } else {
        Ok(())
    }
}

/// Como [`check_owner`], pero también vale root: los binarios pueden ir en una carpeta de root (P-21).
pub(crate) fn check_owner_or_root(uid: u32, mode: u32) -> Result<(), &'static str> {
    if uid != 0 {
        check_owner(uid, mode)
    } else if mode & 0o022 != 0 {
        Err("lo pueden escribir el grupo u otros")
    } else {
        Ok(())
    }
}

/// SEC M2: piper y su carpeta, del usuario y sin escritura ajena. No prueba su integridad (eso lo
/// hace el instalador con el sha256), solo que nadie más lo ha podido cambiar.
pub(super) fn check_piper(piper: &Path) -> Result<(), String> {
    let folder = piper.parent().ok_or("sin carpeta")?;
    for (what, path) in [("el programa", piper), ("su carpeta", folder)] {
        let st = rustix::fs::stat(path).map_err(|e| format!("{what}: {e}"))?;
        check_owner(st.st_uid, st.st_mode).map_err(|e| format!("{what} {e}"))?;
    }
    Ok(())
}

/// Crea la carpeta si falta (0700) y la abre sin seguir enlaces; `fstat` sobre el descriptor
/// comprueba que es una carpeta del usuario con modo 0700. Si no, no se toca. Los mensajes no
/// llevan la ruta.
pub(super) fn open_folder(dir: &Path) -> Result<OwnedFd, String> {
    if !dir.is_absolute() {
        return Err("la ruta no es absoluta".into());
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("no se pudo crear: {e}"))?;
    let fd = rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| format!("no se pudo abrir (¿es un enlace?): {e}"))?;
    let st = fstat(&fd).map_err(|e| format!("no se pudo leer: {e}"))?;
    if st.st_uid != rustix::process::getuid().as_raw() {
        return Err("no es del usuario".into());
    }
    let mode = st.st_mode & 0o7777;
    if mode != 0o700 {
        return Err(format!("modo {mode:o}, debe ser 700"));
    }
    Ok(fd)
}

/// Borra lo que haya en la carpeta, sin borrarla, y devuelve cuántas entradas no pudo quitar (una
/// carpeta ilegible cuenta como 1). Cada fallo se avisa.
pub(super) fn empty(fd: &OwnedFd) -> usize {
    let mut dir = match rustix::fs::Dir::read_from(fd) {
        Ok(dir) => dir,
        Err(e) => {
            tracing::warn!("voz: no se pudo leer la carpeta de voz para vaciarla: {e}");
            return 1;
        }
    };
    let mut left = 0;
    while let Some(entry) = dir.read() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                tracing::warn!("voz: no se pudo leer la carpeta de voz para vaciarla: {e}");
                return left + 1;
            }
        };
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        // `unlinkat` no sigue enlaces: borra el enlace, nunca su destino.
        // shortcut: una subcarpeta solo se quita si está vacía (Piper no las crea); hacerlo recursivo si aparecen.
        let removed = match unlinkat(fd, name, AtFlags::empty()) {
            Err(Errno::ISDIR) => unlinkat(fd, name, AtFlags::REMOVEDIR),
            r => r,
        };
        if let Err(e) = removed {
            tracing::warn!("voz: no se pudo vaciar una entrada de la carpeta de voz: {e}");
            left += 1;
        }
    }
    left
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn paths() -> Paths {
        let p = PathBuf::from;
        Paths {
            home: p("/h"),
            tmp_dir: None,
            config_dir: p("/c"),
            data_dir: p("/d"),
            config_file: p("/c/config.toml"),
            secrets_file: p("/c/secrets.toml"),
            db_file: p("/d/db"),
            models_dir: p("/d/models"),
        }
    }

    fn vars<'a>(list: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            list.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn la_config_de_produccion_sale_de_las_rutas_fijas_y_de_xdg_runtime_dir() {
        let cfg = PiperConfig::from_vars(
            &paths(),
            &VoiceConfig::default(),
            vars(&[("XDG_RUNTIME_DIR", "/run/user/7"), ("HOME", "/home/u")]),
        )
        .expect("config");
        assert_eq!(cfg.piper, Path::new("/d/piper/piper"));
        assert_eq!(cfg.voice, Path::new("/d/models/es_AR-daniela-high.onnx"));
        assert_eq!(cfg.dir, Path::new("/run/user/7/dayana/tts"));
        assert_eq!(
            cfg.play_dirs,
            SYSTEM_PATH.iter().map(PathBuf::from).collect::<Vec<_>>()
        );
        assert_eq!(
            (cfg.runtime_dir.as_os_str(), cfg.home.as_os_str()),
            (OsStr::new("/run/user/7"), OsStr::new("/home/u"))
        );
        assert_eq!(cfg.play_timeout, PLAY_TIMEOUT);
        assert_eq!(PLAY_TIMEOUT, Duration::from_secs(60));
    }

    #[test]
    fn sin_xdg_runtime_dir_absoluto_no_hay_config_ni_alternativa_en_tmp() {
        for rt in [None, Some(""), Some("run/user/7"), Some("./x")] {
            let mut list = vec![("HOME", "/home/u")];
            if let Some(rt) = rt {
                list.push(("XDG_RUNTIME_DIR", rt));
            }
            let r = PiperConfig::from_vars(&paths(), &VoiceConfig::default(), vars(&list));
            assert!(matches!(r, Err(TtsError::Folder(_))), "{rt:?}: {r:?}");
        }
        let r = PiperConfig::from_vars(
            &paths(),
            &VoiceConfig::default(),
            vars(&[("XDG_RUNTIME_DIR", "/run/user/7")]),
        );
        assert!(matches!(r, Err(TtsError::Helper(_))), "sin HOME: {r:?}");
    }

    fn base_cfg() -> PiperConfig {
        PiperConfig::from_vars(
            &paths(),
            &VoiceConfig::default(),
            vars(&[("XDG_RUNTIME_DIR", "/run/user/7"), ("HOME", "/home/u")]),
        )
        .expect("config")
    }

    /// MB-07b (SF): la muestra cambia solo el nombre del archivo de `voice` y `PreviewVoice` comprueba
    /// la voz en `models_dir`: las dos miran la misma carpeta mientras `voice` viva en `models_dir`.
    #[test]
    fn la_voz_de_piper_vive_en_models_dir() {
        assert_eq!(
            base_cfg().voice.parent(),
            Some(paths().models_dir.as_path())
        );
    }

    /// MB-07a MEDIO: `from_vars` copia cada parámetro a su campo, sin cruzarlos (valores distintos).
    #[test]
    fn from_vars_copia_los_tres_parametros_de_piper_sin_cruzarlos() {
        let voice = VoiceConfig::default()
            .with_speech(Some(1.25), Some(0.3), Some(0.7))
            .expect("valores en rango");
        let cfg = PiperConfig::from_vars(
            &paths(),
            &voice,
            vars(&[("XDG_RUNTIME_DIR", "/run/user/7"), ("HOME", "/home/u")]),
        )
        .expect("config");
        assert_eq!(cfg.length_scale, Some(1.25));
        assert_eq!(cfg.noise_scale, Some(0.3));
        assert_eq!(cfg.noise_w, Some(0.7));
    }

    /// MB-07a MEDIO: los bordes de cada rango, por separado. Los valores salen de las constantes.
    #[test]
    fn voice_args_acepta_los_bordes_de_cada_rango_y_rechaza_lo_de_justo_fuera() {
        type Set = fn(&mut PiperConfig, Option<f32>);
        let casos: [(&str, &std::ops::RangeInclusive<f32>, Set); 3] = [
            ("--length_scale", &LENGTH_SCALE_RANGE, |c, v| {
                c.length_scale = v
            }),
            ("--noise_scale", &NOISE_SCALE_RANGE, |c, v| {
                c.noise_scale = v
            }),
            ("--noise_w", &NOISE_W_RANGE, |c, v| c.noise_w = v),
        ];
        for (flag, range, set) in casos {
            let (min, max) = (*range.start(), *range.end());
            for dentro in [min, max] {
                let mut cfg = base_cfg();
                set(&mut cfg, Some(dentro));
                assert_eq!(
                    cfg.voice_args(),
                    [OsString::from(flag), OsString::from(format!("{dentro}"))],
                    "{flag} = {dentro} debe llegar"
                );
            }
            for fuera in [min - 0.01, max + 0.01] {
                let mut cfg = base_cfg();
                set(&mut cfg, Some(fuera));
                assert!(
                    cfg.voice_args().is_empty(),
                    "{flag} = {fuera} no debe llegar"
                );
            }
        }
    }

    /// PT MEDIO M9: el ayudante puede ser de root (P-21), pero nunca escribible por el grupo u otros.
    #[test]
    fn check_owner_or_root_acepta_el_usuario_o_root_sin_escritura_ajena() {
        let me = rustix::process::getuid().as_raw();
        assert_eq!(check_owner_or_root(me, 0o100755), Ok(()), "uid propio");
        assert_eq!(check_owner_or_root(0, 0o100755), Ok(()), "root con 755");
        assert_eq!(check_owner_or_root(0, 0o040755), Ok(()), "carpeta de root");
        // Ni el propio ni root: un uid ajeno distinto de 0.
        let other = (1..).find(|u| *u != me).unwrap_or(1);
        assert!(check_owner_or_root(other, 0o100755).is_err(), "uid ajeno");
        for mode in [0o100775, 0o100757, 0o100777, 0o040770, 0o100722] {
            assert!(check_owner_or_root(0, mode).is_err(), "root, modo {mode:o}");
            assert!(
                check_owner_or_root(me, mode).is_err(),
                "propio, modo {mode:o}"
            );
        }
    }

    #[test]
    fn check_owner_exige_el_usuario_y_nada_de_escritura_ajena() {
        let me = rustix::process::getuid().as_raw();
        assert_eq!(check_owner(me, 0o100755), Ok(()));
        assert_eq!(check_owner(me, 0o040700), Ok(()));
        assert_eq!(check_owner(me, 0o100555), Ok(()));
        assert!(
            check_owner(me.wrapping_add(1), 0o100755).is_err(),
            "uid ajeno"
        );
        if me != 0 {
            assert!(check_owner(0, 0o100755).is_err(), "de root");
        }
        for mode in [0o100775, 0o100757, 0o100777, 0o040770, 0o100722] {
            assert!(check_owner(me, mode).is_err(), "modo {mode:o}");
        }
    }

    #[test]
    fn open_folder_exige_una_ruta_absoluta_y_no_crea_nada_si_no_lo_es() {
        let top = Path::new("dayana-u05-relativa-no-crear");
        let failed = open_folder(&top.join("tts")).is_err();
        let created = top.exists();
        if created {
            std::fs::remove_dir_all(top).expect("limpiar");
        }
        assert!(failed && !created, "falló: {failed}, creó: {created}");
    }
}
