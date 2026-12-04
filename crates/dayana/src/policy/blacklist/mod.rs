//! Lista negra de `run_command` (D-1, CC-07.1, ADR-09; tabla de F2.3, filas A de CC-09.5, CC-09.2 y
//! CC-09.6).
//!
//! - Lo que se clasifica es exactamente lo que se ejecuta: `split_pipeline` es la única forma de partir
//!   un comando en tramos y también la usa la ejecución (U06b). La tubería toma el peor riesgo de sus
//!   tramos (`Risk::worst`).
//! - En el texto crudo, `; & > < \` $ ( )` o un salto de línea dan `UnverifiedCommand`, aunque vayan
//!   entre comillas; también un `|` entre comillas, un tramo vacío o un `shlex` que falla. Si además
//!   aparece `sudo` (o `pkexec`, `doas`…) como palabra, o `su` como orden, `Deny`; también en un
//!   tramo analizable con algo sin verificar que no es un `sudo` (`X=1 sudo ls`, `env sudo ls`).
//! - El programa se busca solo en un `PATH` fijo (`SYSTEM_PATH`), nunca en el del proceso, y si no está
//!   da `UnverifiedCommand`: U06b ejecuta la ruta encontrada (`find_program`). Se clasifica por su
//!   nombre escrito y, si no está en la tabla, también por el `basename` de cada destino
//!   canonicalizado (`python` → `python3.13`; `vim.tiny` cuenta como `vim`). Si está, manda él: los
//!   binarios multillamada se comportan según `argv[0]` (`cargo` → `rustup`, `reboot` → `systemctl`).
//! - Un programa dado por ruta (`./x`, `/usr/bin/rm`) es como mínimo `UnverifiedCommand`, y peor si lo
//!   es su `basename`.
//! - Las rutas de los argumentos se resuelven contra `env.home` (el directorio de trabajo del ejecutor,
//!   F2.4; `~` y `~/` se expanden) y pasan por `paths::protection`: el argumento si no es una opción, el
//!   valor tras `=` (`--opt=/ruta`, `if=/ruta`), lo que sigue a cada letra de un grupo corto
//!   (`-uo/ruta`) y la ruta de una URI `file:`. El acceso es `Search` en las búsquedas que recorren
//!   carpetas (sin carpeta escrita, la de trabajo), `Read` en los lectores conocidos y en lo que ya
//!   pide aprobación, y `Write` en el resto, también en lo que no está en la tabla.
//! - Ningún error de E/S da `Allow`: al resolver el programa da `UnverifiedCommand`, y en las rutas, lo
//!   que diga `paths::protection`, que nunca es `Free` ante un error.
//! - Lo que no está en la tabla es `Allow` si sus rutas lo permiten (riesgo aceptado, CC-07.1), salvo
//!   que, fuera de `sudo`, se ejecute desde un `sbin`: entonces da `UnverifiedCommand`.

mod args;
mod git;
mod opts;
mod resolve;
mod rules;
mod search;
mod sed;
mod segment;
mod tables;
#[cfg(test)]
mod tests;

use super::paths::{self, Access};
use super::risk::{APP_OFF, APP_OFF_UNPARSED, PolicyEnv, Reason, Risk};
use args::{each_path, on_args};
use opts::{Opts, has_long, has_short, is_long, long_name, split_value};
use resolve::{kinds, parts};
use segment::{escalates, segment};
use std::path::PathBuf;
pub(crate) use tables::word_off;
use tables::{Kind, SUDO_ALONE, listed, program_off};

pub(crate) use args::expand;
pub use resolve::{find_in_dirs, find_program, install_packages};

/// `PATH` fijo con el que se resuelve el programa; no depende del entorno del demonio. Es el
/// `ENV_SUPATH` de Debian, con los `sbin` (decisión de la ronda 2 de U06a): así `reboot`, `useradd` y
/// demás de `/usr/sbin` se resuelven y, con `sudo`, dan su ventana en vez de `Deny`. Sin `sudo`, lo
/// que sale de un `sbin` y no está en la tabla pide aprobación (`segment`).
pub const SYSTEM_PATH: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

const UNV: Risk = Risk::Confirm(Reason::UnverifiedCommand);

/// Un comando más largo no se analiza: `path_words` cuesta O(n²) en un grupo corto enorme (SEC B1).
const MAX_COMMAND: usize = 4096;

/// La shell los interpreta y `shlex` no: con ellos, el argv no sería lo que ejecuta `bash -c`.
const UNPARSEABLE: [char; 9] = [';', '&', '>', '<', '`', '$', '(', ')', '\n'];

// ---- Entrada ----

/// Tramos de la tubería de `cmd`, cada uno con su argv, o `None` si no se puede analizar. Es la única
/// forma de partir un comando: la usan la clasificación y la ejecución (U06b), así que se ejecuta lo
/// que se clasificó.
/// - `None` con un carácter de `UNPARSEABLE` en el texto crudo, aunque vaya entre comillas.
/// - Se parte por cada `|` del texto crudo y `shlex` analiza cada trozo: un `|` entre comillas deja
///   las comillas sin cerrar y falla (`cat '|' .env`). Por eso `grep 'a|b' f` pide aprobación.
/// - `None` también con un tramo vacío (`ls |`, `ls || x`) y con más de `MAX_COMMAND` bytes.
pub fn split_pipeline(cmd: &str) -> Option<Vec<Vec<String>>> {
    if cmd.len() > MAX_COMMAND || cmd.contains(UNPARSEABLE) {
        return None;
    }
    cmd.split('|')
        .map(|part| shlex::split(part).filter(|argv| !argv.is_empty()))
        .collect()
}

/// Riesgo de un comando de `run_command` con el `PATH` fijo del sistema.
pub fn classify_command(cmd: &str, env: &PolicyEnv) -> Risk {
    let dirs: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    classify_command_in(cmd, env, &dirs)
}

/// Igual que `classify_command`, pero con los directorios donde se busca el programa (inyectables
/// en las pruebas).
pub fn classify_command_in(cmd: &str, env: &PolicyEnv, path_dirs: &[PathBuf]) -> Risk {
    // ADR-43: lo que puede cambiar la configuración de Dayana se niega, también aprobado. Una lectura
    // analizada sigue preguntando; `worst` conserva el `Deny` previo en un empate («ruta prohibida»).
    let config = Risk::Deny(CONFIG_DIR);
    match split_pipeline(cmd) {
        Some(segments) => {
            let mut risk = Risk::Allow;
            let mut writes = false;
            // Un intermediario (`xargs`, `env`, `sh`…) puede juntar al ejecutarse la palabra `dayana`
            // con la ruta (`echo dayana | xargs -I{} touch ~/.config/{}/x`).
            let mut runner = false;
            for argv in &segments {
                // ADR-43: el programa de una app apagada se niega, también con `sudo` y en una tubería.
                if program_off(argv, env.apps_off) {
                    return Risk::Deny(APP_OFF);
                }
                runner |= argv.first().is_some_and(|prog| {
                    matches!(kinds(prog, env, path_dirs), Ok((ks, _)) if ks.contains(&Some(Kind::Runner)))
                });
                let own = segment(argv, env, path_dirs);
                risk = risk.worst(own);
                if reads_only(argv, own, env, path_dirs) {
                    continue;
                }
                writes = true;
                // Cualquier ruta, también la que el programa mira solo como lectura (`env -C`,
                // `curl -o`, `git -C`), dentro de la configuración o antepasada suya.
                if let Some((_, args)) = argv.split_first() {
                    risk = risk.worst(near_config(args, env));
                }
            }
            if writes && names_config(cmd, env, runner) {
                risk.worst(config)
            } else {
                risk
            }
        }
        None => match names_off_app(cmd, env) {
            Some(why) => Risk::Deny(why),
            None if escalates(cmd) => Risk::Deny(SUDO_ALONE),
            None if names_config(cmd, env, true) => config,
            None => UNV,
        },
    }
}

/// Un comando sin analizar y una app apagada (ADR-43): `APP_OFF` si su programa es la primera palabra
/// de una orden (tras `;`, `&`, `|`, `(`, `` ` ``, un salto de línea o una llave, mirando a través de
/// `sudo` y los envoltorios de `program_off`), y `APP_OFF_UNPARSED` si solo aparece como palabra en
/// otro sitio. Las comillas y las `\` se quitan antes, como en `escalates`.
// shortcut: textual; niega de más lo que solo nombra el programa (`echo gh && ls` con GitHub apagado),
// aunque sin analizar ya pedía aprobación, y no ve un nombre que se junta al ejecutarse (`g$x`, R-66);
// si la G3 o el registro de acciones muestran negaciones de más o un nombre partido que se cuela, analizar el comando con el mismo troceo de `split_pipeline` en vez de mirar el texto.
fn names_off_app(cmd: &str, env: &PolicyEnv) -> Option<&'static str> {
    let plain = cmd.replace(['\'', '"', '\\'], "");
    let runs = plain
        .split([';', '&', '|', '(', ')', '`', '\n', '{', '}'])
        .any(|order| {
            let argv: Vec<String> = order.split_whitespace().map(str::to_owned).collect();
            program_off(&argv, env.apps_off)
        });
    if runs {
        return Some(APP_OFF);
    }
    plain
        .split(|c: char| !(c.is_alphanumeric() || "-_.".contains(c)))
        .any(|w| word_off(w, env.apps_off))
        .then_some(APP_OFF_UNPARSED)
}

/// `open_app` con el nombre o el id `.desktop` de un programa de una app apagada (AR-11b): se mira
/// cada trozo del nombre (`com.spotify.Client` → `spotify`), sin distinguir mayúsculas; también cada
/// parte de un trozo con `-` (`spotify-launcher` → `spotify`) y sin sus cifras finales
/// (`Rhythmbox3` → `rhythmbox`), y el último trozo de un id (`org.gnome.Calendar` → `gnome-calendar`).
// shortcut: solo el texto pedido, no el `.desktop` que `pick` acabe eligiendo (un «thunder» parcial o
// un nombre traducido pasan); si la G3 lo muestra, clasificar con la entrada ya resuelta.
pub fn opens_off_app(name: &str, off: dayana_common::config::AppsOff) -> bool {
    let name = name.to_lowercase();
    let chunks: Vec<&str> = name
        .split(|c: char| !(c.is_alphanumeric() || c == '-'))
        .collect();
    // `org.gnome.Calendar`: el par vendedor-programa da el binario (`gnome-calendar`).
    let pairs = chunks.windows(2).map(|p| format!("{}-{}", p[0], p[1]));
    let words = chunks
        .iter()
        .flat_map(|c| std::iter::once(*c).chain(c.split('-')))
        .map(str::to_owned)
        .chain(pairs);
    words
        .flat_map(|w| {
            let bare = w.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned();
            [w, bare]
        })
        .any(|w| word_off(&w, off))
}

/// Motivo del `Deny` de un comando que puede cambiar la configuración de Dayana (ADR-43).
const CONFIG_DIR: &str = "la configuración de Dayana no se cambia";

/// `Deny(CONFIG_DIR)` si alguna ruta de los argumentos está dentro de la configuración o es
/// antepasada suya.
fn near_config(args: &[String], env: &PolicyEnv) -> Risk {
    each_path(args, env, |p| {
        if paths::touches_config(p, env, true) {
            Risk::Deny(CONFIG_DIR)
        } else {
            Risk::Allow
        }
    })
}

/// Rutas de un programa con pantalla (`Kind::Gui`, `gio open`, `flatpak run`), que va detrás de ellas:
/// en un empate de `Deny` gana el texto de la ruta («ruta prohibida», `CONFIG_DIR`).
fn gui_paths(args: &[String], env: &PolicyEnv) -> Risk {
    on_args(args, &[Access::Read], env).worst(near_config(args, env))
}

/// El texto, sin comillas ni `\` (como en `escalates`), nombra la configuración de Dayana:
/// `.config/dayana` (con `//` y `/./` juntados), `XDG_CONFIG_HOME` o la ruta de `config_dir`. Con
/// `bare` (comando sin analizar, o analizado con un tramo `Runner`), también la palabra `dayana` en
/// minúsculas («Proyecto Dayana» no cuenta): ahí la shell o el intermediario pueden construir la ruta
/// (`cd ~/.config && touch dayana/x`, `$a`, `$(…)`, `xargs`). En el resto de los analizados no hay
/// `cd` y las rutas ya las mira `touches_config`.
// shortcut: textual (R-66); no ve la palabra partida que se junta al ejecutarse (`day$a`, `python3 -c
// "'day'+'ana'"`, que da Confirm por ser un Runner); y niega de más lo que solo menciona `dayana` sin
// analizar o junto a un Runner (`cd ~/Documentos/Proyecto\ Dayana && cargo test -p dayana`,
// `env dayana-stt`); si hace falta, una barrera en el ejecutor (Landlock); si la G3 o el registro de acciones muestran negaciones de más o un nombre partido que se cuela, analizar el comando con el mismo troceo de `split_pipeline` en vez de mirar el texto.
fn names_config(cmd: &str, env: &PolicyEnv, bare: bool) -> bool {
    let mut plain = cmd.replace(['\'', '"', '\\'], "");
    while plain.contains("//") || plain.contains("/./") {
        plain = plain.replace("//", "/").replace("/./", "/");
    }
    let dir = env.config_dir.to_string_lossy();
    // Un `config_dir` vacío o `/` casaría con todo.
    let dir_named = !dir.trim_end_matches('/').is_empty() && plain.contains(&*dir);
    (bare && plain.contains("dayana"))
        || plain.contains(".config/dayana")
        || plain.contains("XDG_CONFIG_HOME")
        || dir_named
}

/// Todas las categorías del programa del tramo son de lectura y ni su riesgo ni ninguno de los
/// sueltos dice que ejecute ni borre (`find -delete`, `find -exec`, `rg --pre`): uno más grave, como
/// el de una ruta protegida, no los tapa. Un error al resolverlo no es una lectura.
fn reads_only(argv: &[String], risk: Risk, env: &PolicyEnv, dirs: &[PathBuf]) -> bool {
    let harmless = |r: &Risk| {
        matches!(
            r,
            Risk::Allow | Risk::Confirm(Reason::ProtectedPath | Reason::External)
        )
    };
    harmless(&risk)
        && parts(argv, env, dirs).iter().all(harmless)
        && argv.first().is_some_and(|prog| {
            matches!(kinds(prog, env, dirs), Ok((ks, _)) if ks.iter().all(|k| matches!(
                k,
                Some(Kind::Reader | Kind::Search(_) | Kind::Locate | Kind::Find)
            )))
        })
}

/// Riesgos de cada tramo por separado, con el `PATH` fijo de `classify_command`: el de `segment` y
/// cada uno de sus `parts`, para que otro más grave no tape un `UnverifiedCommand` (CC-09.10). Sin
/// tramos que analizar, la clasificación entera.
pub(crate) fn segment_risks(cmd: &str, env: &PolicyEnv) -> Vec<Risk> {
    let dirs: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    let Some(segments) = split_pipeline(cmd) else {
        return vec![classify_command_in(cmd, env, &dirs)];
    };
    segments
        .iter()
        .flat_map(|argv| {
            let mut risks = parts(argv, env, &dirs);
            risks.push(segment(argv, env, &dirs));
            risks
        })
        .collect()
}
