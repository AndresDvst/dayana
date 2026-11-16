use super::resolve::{find_program, kinds, parts};
use super::tables::{ESCALATE, GLOB_CHARS, GLOB_PROG, SUDO_ALONE, bad_tilde, base, listed};
use super::{PolicyEnv, Reason, Risk, UNV};
use std::path::PathBuf;

/// Riesgo de un tramo. Un `sudo` que no es su programa (`X=1 sudo ls`, `env sudo ls`, `choom -- sudo
/// ls`) no pasa por `sudo()`: si el tramo no se puede verificar o su programa no está en la tabla,
/// aunque otro riesgo lo tape, se niega como uno dentro de un comando que no se puede analizar (3d y
/// M5 de U06a).
pub(super) fn segment(argv: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> Risk {
    // Un comodín o una llave en el programa, o `~usuario`/`~+`/`~-` en cualquier palabra, los expande
    // `bash -c` a algo distinto de lo clasificado: no se ejecuta (SF H1 de U06a).
    if argv.first().is_some_and(|p| p.contains(GLOB_CHARS)) || argv.iter().any(|w| bad_tilde(w)) {
        return Risk::Deny(GLOB_PROG);
    }
    let mut risks = parts(argv, env, dirs);
    // Fuera de `sudo`, un programa que no está en la tabla y que U06b ejecutaría desde un `sbin`
    // (`mkfs.ext4`, `useradd`, `modprobe`…) administra el sistema: se pregunta, como cuando no se
    // encontraba (SF, retoque de U06a). Dentro de `sudo` manda su ventana.
    if runs_from_sbin(argv, env, dirs) && program_unknown(argv, env, dirs) {
        risks.push(UNV);
    }
    let risk = risks.iter().copied().fold(Risk::Allow, Risk::worst);
    // La palabra de orden se busca en el argv ya partido, no en el texto unido, que pierde las comillas
    // (R A1). Un riesgo propio `Deny` ya está resuelto; `Confirm(Sudo)` es el `sudo()` del propio tramo.
    let hidden = risk != Risk::Confirm(Reason::Sudo)
        && !matches!(risk, Risk::Deny(_))
        && segment_escalates(argv)
        && (risks.contains(&UNV) || program_unknown(argv, env, dirs));
    if hidden { Risk::Deny(SUDO_ALONE) } else { risk }
}

/// El tramo ya partido lleva un `sudo`/escalada que no es su programa. `su` es palabra corriente: solo
/// cuenta como orden (el primer elemento sin `=`, por su nombre base); `sudo` y el resto de `ESCALATE`,
/// en cualquier palabra.
pub(super) fn segment_escalates(argv: &[String]) -> bool {
    let su_order = argv
        .iter()
        .find(|w| !w.contains('='))
        .is_some_and(|w| base(w) == "su");
    su_order
        || argv.iter().any(|w| {
            let b = base(w);
            b == "sudo" || (b != "su" && listed(ESCALATE, b))
        })
}

/// El programa del tramo no está en la tabla (`Kind` `None`), aunque se encuentre en el `PATH`. Un
/// error al resolverlo cuenta como conocido: `parts` ya habrá puesto `UnverifiedCommand` por el fallo.
pub(super) fn program_unknown(argv: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> bool {
    argv.first().is_some_and(
        |prog| matches!(kinds(prog, env, dirs), Ok((ks, _)) if ks.iter().all(Option::is_none)),
    )
}

/// La primera ruta en la que U06b encontraría el programa del tramo está en una carpeta `sbin`. Un
/// error al resolverlo no cuenta: `parts` ya habrá puesto `UnverifiedCommand` por el fallo.
pub(super) fn runs_from_sbin(argv: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> bool {
    argv.first().is_some_and(|prog| {
        matches!(find_program(prog, env, dirs), Ok(found)
            if found.first().and_then(|p| p.parent()).is_some_and(|d| d.ends_with("sbin")))
    })
}

/// `cmd` contiene `sudo` o uno de `ESCALATE` como palabra suelta. Las palabras las separa lo que no
/// es letra, cifra, `-`, `_` ni `.`, y antes se quitan las comillas y `\`, como las junta bash
/// (`s'u'do` es `sudo`). `su` es una palabra corriente en español («arregla su config»): solo cuenta
/// como orden, la primera palabra de un tramo (al principio o tras `; & | ( `` ` `` o un salto de
/// línea, que cubren `&&`, `||` y `$(`), saltando las asignaciones (`X=1 su`) y con su ruta (`/bin/su`).
pub(super) fn escalates(cmd: &str) -> bool {
    fn words(s: &str) -> impl Iterator<Item = &str> {
        s.split(|c: char| !(c.is_alphanumeric() || "-_.".contains(c)))
            .filter(|w| !w.is_empty())
    }
    let plain = cmd.replace(['\'', '"', '\\'], "");
    let su_runs = plain.split([';', '&', '|', '(', '`', '\n']).any(|part| {
        part.split_whitespace()
            .find(|w| !w.contains('='))
            .is_some_and(|w| words(w).last() == Some("su"))
    });
    su_runs || words(&plain).any(|w| w == "sudo" || (w != "su" && listed(ESCALATE, w)))
}
