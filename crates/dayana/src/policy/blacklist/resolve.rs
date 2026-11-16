use super::args::expand;
use super::rules::rule;
use super::tables::{Kind, RUNNER_PREFIXES, SUDO_BY_PATH, TABLE, base, listed, prefixed};
use super::{PolicyEnv, Reason, Risk, UNV};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Dónde está `prog`, en el orden de `dirs` (como lo buscaría `execvp`), o la propia ruta si se dio
/// por ruta; vacío si no está. U06b ejecuta la primera. Un enlace roto o cualquier error que no sea
/// «no existe» es un `Err`; una carpeta no cuenta.
pub fn find_program(prog: &str, env: &PolicyEnv, dirs: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    if prog.contains('/') {
        existing(vec![expand(prog, env)])
    } else {
        find_in_dirs(prog, dirs)
    }
}

/// [`find_program`] de un nombre sin `/`, que no necesita el `PolicyEnv`: los programas fijos del
/// demonio (`gh` / `glab` de los avisos, F5-U04).
pub fn find_in_dirs(prog: &str, dirs: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    existing(dirs.iter().map(|d| d.join(prog)).collect())
}

/// Los candidatos que existen y no son carpetas, en orden.
pub(super) fn existing(candidates: Vec<PathBuf>) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for c in candidates {
        match fs::symlink_metadata(&c) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
            Ok(_) => {}
        }
        // Sigue los enlaces: uno roto es un error, no un programa que falta.
        if !fs::metadata(&c)?.is_dir() {
            found.push(c);
        }
    }
    Ok(found)
}

/// Paquetes de un comando de instalación (`apt install x y` da `["x", "y"]`): los argumentos tras
/// el verbo, sin las opciones. Vacío si no hay ninguno.
pub fn install_packages(argv: &[String]) -> Vec<String> {
    argv.iter()
        .skip(1)
        .skip_while(|a| *a != "install")
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .cloned()
        .collect()
}

/// Riesgos de un tramo por separado: el del programa con sus opciones, el de sus rutas, el de la
/// URL… `sudo` los necesita sueltos: un `UnverifiedCommand` no puede quedar tapado por otro más grave.
pub(super) fn parts(argv: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> Vec<Risk> {
    let Some((prog, args)) = argv.split_first() else {
        return vec![UNV];
    };
    let mut out = Vec::new();
    // `/`: dado por ruta. `=`: para bash, `VAR=x prog` es una asignación; en el argv sería el programa.
    if prog.is_empty() || prog.contains(['/', '=']) {
        out.push(UNV);
    }
    let (kinds, found) = match kinds(prog, env, dirs) {
        Ok(k) => k,
        // Sin saber qué programa es, se pregunta.
        Err(e) => {
            tracing::warn!(program = ?prog, error = %e, "no se pudo resolver el programa");
            (vec![None], false)
        }
    };
    // Un `sudo` o una escalada dada por ruta no es el `/usr/bin/sudo` que resuelve U06b (SEC ALTO-2):
    // por su nombre (`./sudo`, `./sudo.real`, aunque no se resuelva) o por el de su destino (un enlace).
    let escalation = |k: &Option<Kind>| matches!(k, Some(Kind::Sudo | Kind::Escalate));
    if prog.contains('/') && (escalation(&kind_of(base(prog))) || kinds.iter().any(escalation)) {
        out.push(Risk::Deny(SUDO_BY_PATH));
    }
    // U06b ejecuta la ruta encontrada en el `PATH` fijo: si no hay ninguna, no se sabe qué se ejecuta.
    if !found {
        out.push(UNV);
    }
    for k in kinds {
        out.extend(rule(k, args, env, dirs));
    }
    // Con texto ajeno en la conversación, una URL puede sacar datos (CC-09.1), como `open_url`.
    if env.tainted && args.iter().any(|a| a.contains("://")) {
        out.push(Risk::Confirm(Reason::External));
    }
    out
}

/// Categorías del programa y si está en `dirs`. Manda la del nombre escrito; si no está en la tabla,
/// se añaden las de cada destino.
pub(super) fn kinds(
    prog: &str,
    env: &PolicyEnv,
    dirs: &[PathBuf],
) -> io::Result<(Vec<Option<Kind>>, bool)> {
    let found = find_program(prog, env, dirs)?;
    let written = if prog.contains('/') {
        Path::new(prog).file_name().and_then(OsStr::to_str)
    } else {
        Some(prog)
    };
    if let Some(k) = written.and_then(kind_of) {
        return Ok((vec![Some(k)], !found.is_empty()));
    }
    let mut kinds = vec![None];
    for path in &found {
        let real = fs::canonicalize(path)?;
        let name = real
            .file_name()
            .ok_or_else(|| io::Error::other("el destino no tiene nombre"))?;
        kinds.push(kind_of(&name.to_string_lossy()));
    }
    Ok((kinds, !found.is_empty()))
}

pub(super) fn kind_of(name: &str) -> Option<Kind> {
    let find = |n: &str| {
        TABLE
            .iter()
            .find(|(_, names)| listed(names, n))
            .map(|(kind, _)| *kind)
            .or_else(|| prefixed(RUNNER_PREFIXES, n).then_some(Kind::Runner))
    };
    // `vim.tiny` o `rm.real` son el mismo programa con otro sufijo.
    find(name).or_else(|| name.split_once('.').and_then(|(base, _)| find(base)))
}
