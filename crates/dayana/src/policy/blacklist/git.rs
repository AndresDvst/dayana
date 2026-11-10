//! Git en la lista negra: local (CC-09.2), forja, red (CC-09.6) y lo que ejecuta código (CC-09.5).

use super::search::{GIT_GREP, WALK, search};
use super::{Opts, UNV, has_long, has_short, is_long, listed, on_args};
use crate::policy::paths::Access;
use crate::policy::risk::{PolicyEnv, Reason, Risk};
use std::path::{Path, PathBuf};

/// Opciones globales de `git` que llevan su valor en la palabra siguiente.
const GIT_GLOBAL_VALUE: &str = "-C --git-dir --work-tree --namespace --super-prefix --attr-source";
/// Subórdenes de `git help -a --no-external-commands --no-aliases` de git 2.47.3 (Debian 13), sin las
/// guías (`attributes`, `revisions`, `format-*`, `protocol-*`…) ni los programas aparte (`gitk`,
/// `gitweb`, `scalar`). Otro nombre es un alias (con `!`, una orden de shell) o un `git-<x>` del
/// `PATH`, como `git lfs`: puede ejecutar cualquier cosa (SEC M-D).
// shortcut: lista fija de git 2.47; un suborden nuevo de otra versión pide aprobación, revisarla al actualizar git
const GIT_SUBCOMMANDS: &str = "add am archive bisect branch bundle checkout cherry-pick citool \
    clean clone commit describe diff fetch format-patch gc grep gui init log maintenance merge mv \
    notes pull push range-diff rebase reset restore revert rm shortlog show sparse-checkout stash \
    status submodule switch tag worktree config fast-export fast-import filter-branch mergetool \
    pack-refs prune reflog refs remote repack replace annotate blame bugreport count-objects \
    diagnose difftool fsck help instaweb merge-tree rerere show-branch verify-commit verify-tag \
    version whatchanged archimport cvsexportcommit cvsimport cvsserver imap-send p4 quiltimport \
    request-pull send-email svn apply checkout-index commit-graph commit-tree hash-object \
    index-pack merge-file merge-index mktag mktree multi-pack-index pack-objects prune-packed \
    read-tree replay symbolic-ref unpack-objects update-index update-ref write-tree cat-file cherry \
    diff-files diff-index diff-tree for-each-ref for-each-repo get-tar-commit-id ls-files ls-remote \
    ls-tree merge-base name-rev pack-redundant rev-list rev-parse show-index show-ref unpack-file \
    var verify-pack daemon fetch-pack http-backend send-pack update-server-info check-attr \
    check-ignore check-mailmap check-ref-format column credential credential-cache \
    credential-store fmt-merge-msg hook interpret-trailers mailinfo mailsplit merge-one-file \
    patch-id sh-i18n sh-setup stripspace";
/// Git que va a la red (CC-09.6); `remote` y `archive --remote` tienen su regla. `send-email` y
/// `daemon` piden aprobación aparte.
const GIT_NETWORK: &str = "clone fetch pull ls-remote submodule request-pull fetch-pack send-pack \
    svn maintenance archimport cvsexportcommit cvsimport imap-send p4";
/// Opciones largas de git que ejecutan un programa o traen hooks, en cualquier suborden
/// (`--upload-pack`, `rebase --exec`, `init --template`…).
const GIT_RUNS: &str = "upload-pack receive-pack exec config template";
/// `git config` que escribe: opciones largas y subórdenes. Escribir la configuración puede ejecutar
/// código.
const GIT_CONFIG_WRITES: &str =
    "add unset unset-all replace-all rename-section remove-section edit";
const GIT_CONFIG_WRITE_VERBS: &str = "set unset rename-section remove-section edit";

/// Git local (CC-09.2), forja, red (CC-09.6) y lo que ejecuta código (CC-09.5). Git escribe en el
/// repositorio (`-C dir`, el destino de `clone`): sus rutas se miran como escritura.
pub(super) fn git(args: &[String], env: &PolicyEnv) -> [Risk; 2] {
    let paths = on_args(args, &[Access::Write], env);
    let mut i = 0;
    let mut chdir: Option<PathBuf> = None;
    while let Some(a) = args.get(i).filter(|a| a.starts_with('-')) {
        // Configuración o ejecutables dados en la propia orden: pueden ejecutar cualquier cosa.
        if a.starts_with("-c") || is_long(a, "config-env") || a.starts_with("--exec-path=") {
            return [UNV, paths];
        }
        if listed(GIT_GLOBAL_VALUE, a) {
            // `-C` (acumulable) cambia la carpeta contra la que git resuelve los operandos relativos.
            if a == "-C"
                && let Some(dir) = args.get(i + 1)
            {
                chdir = Some(match chdir {
                    Some(base) => base.join(dir),
                    None => PathBuf::from(dir),
                });
            }
            i += 1;
        }
        i += 1;
    }
    let Some((sub, rest)) = args.get(i..).and_then(<[String]>::split_first) else {
        return [Risk::Allow, paths];
    };
    let own = git_sub(sub, rest, env);
    // Con `-C`, los operandos relativos se resuelven contra esa carpeta, no contra home (SEC ALTO-1):
    // se reescriben antes de clasificar las rutas que recorren `grep` y `diff`.
    let rebased: Vec<String>;
    let rest: &[String] = match &chdir {
        Some(base) => {
            rebased = rebase(rest, base);
            &rebased
        }
        None => rest,
    };
    // Sin índice, `git grep` y `git diff` recorren carpetas como `grep -r` y `diff -r` (SEC H6). Fuera
    // de un repositorio, o con una ruta fuera de él, `git diff a b` ya es `--no-index` (SEC A1).
    // `grep --untracked`/`--no-exclude-standard` recorren el árbol igual que `--no-index` (SEC M5).
    let no_index = has_long(rest, "no-index");
    match sub.as_str() {
        "grep"
            if no_index || has_long(rest, "untracked") || has_long(rest, "no-exclude-standard") =>
        {
            [own, paths.worst(search(rest, &GIT_GREP, env))]
        }
        "diff" if no_index || Opts::parse(rest, "", |_| false).operands.len() >= 2 => {
            [own, paths.worst(search(rest, &WALK, env))]
        }
        _ => [own, paths],
    }
}

/// Reescribe los operandos relativos de `rest` como `<base>/<operando>`: con `git -C`, git los resuelve
/// contra esa carpeta, no contra home (SEC ALTO-1). Las rutas absolutas y las URI se dejan igual.
// shortcut: no reescribe una ruta dentro de una opción (`grep -O<archivo>`); con `-C` se miraría contra
// home. Revisar si alguna orden de git lee una ruta relativa en el valor de una opción.
fn rebase(rest: &[String], base: &Path) -> Vec<String> {
    let mut operands = false;
    rest.iter()
        .map(|a| {
            if a == "--" {
                operands = true;
                a.clone()
            } else if (!operands && a.starts_with('-'))
                || Path::new(a).is_absolute()
                || a.contains("://")
                || a.starts_with("file:")
            {
                a.clone()
            } else {
                base.join(a).to_string_lossy().into_owned()
            }
        })
        .collect()
}

/// Riesgo propio de `git <sub> <rest>`. Lo que ejecuta código va primero, para que otro riesgo no lo
/// tape (`sudo` lo necesita).
fn git_sub(sub: &str, rest: &[String], env: &PolicyEnv) -> Risk {
    let has = |o: &str| rest.iter().any(|a| a == o);
    let first = rest.first().map(String::as_str);
    // `remote`, `stash`, `reflog` y `worktree` aceptan opciones antes de su orden (`remote -v add`, SEC A2).
    let verb = rest
        .iter()
        .map(String::as_str)
        .find(|a| !a.starts_with('-'));
    let forced = has_short(rest, 'f') || has_long(rest, "force");
    let delete = Risk::Confirm(Reason::Delete);
    // El remoto configurado también es un canal, no solo una URL escrita (decisión de U06a).
    let network = if env.tainted {
        Risk::Confirm(Reason::External)
    } else {
        Risk::Allow
    };
    if rest
        .iter()
        .any(|a| a.starts_with("ext::") || GIT_RUNS.split_whitespace().any(|f| is_long(a, f)))
        || (sub == "rebase" && has_short(rest, 'x'))
    {
        return UNV;
    }
    if !listed(GIT_SUBCOMMANDS, sub) {
        return UNV;
    }
    match sub {
        // Abren una ventana o un servidor (`daemon --detach` se suelta del grupo). `send-email`
        // manda correo como el usuario y ejecuta `--sendmail-cmd`, `--to-cmd`…
        "filter-branch" | "difftool" | "mergetool" | "instaweb" | "gui" | "citool" | "daemon"
        | "send-email" => UNV,
        "help" if has_short(rest, 'w') || has_long(rest, "web") => UNV, // abre el navegador
        "push" => Risk::Confirm(Reason::GitForge),
        "reset" if has_long(rest, "hard") || has_long(rest, "merge") => delete,
        "clean" | "rebase" | "restore" | "rm" | "prune" | "update-ref" => delete,
        // Para cambiar de rama está `switch`; `checkout` también pisa archivos.
        "checkout" if !(first == Some("-b") && !has("--") && !forced) => delete,
        "switch"
            if forced
                || has_short(rest, 'C')
                || has_long(rest, "discard-changes")
                || has_long(rest, "force-create") =>
        {
            delete
        }
        "branch"
            if has_short(rest, 'D')
                || ((has_short(rest, 'd') || has_long(rest, "delete")) && forced) =>
        {
            delete
        }
        "stash" if matches!(verb, Some("drop" | "clear")) => delete,
        "reflog" if matches!(verb, Some("expire" | "delete")) => delete,
        "gc" if has_long(rest, "prune") => delete,
        "worktree" if verb == Some("remove") && forced => delete,
        "pull" if has_short(rest, 'r') || has_long(rest, "rebase") => delete,
        // Pisan archivos del árbol de trabajo o descartan los cambios de una fusión (SEC M-D).
        "checkout-index" | "mv" if forced => delete,
        "read-tree" if has_long(rest, "reset") => delete,
        "merge" | "cherry-pick" | "revert" if has_long(rest, "abort") => delete,
        // `apply` y `am` escriben donde diga el parche, que no se ve en el comando (SF N1, CC-09.9).
        "format-patch" | "bundle" | "apply" | "am" => Risk::Confirm(Reason::WriteFile),
        "archive" if has_short(rest, 'o') || has_long(rest, "output") => {
            Risk::Confirm(Reason::WriteFile)
        }
        _ if has_long(rest, "output") => Risk::Confirm(Reason::WriteFile),
        "config" if !config_reads(rest) => UNV,
        // `credential fill` saca las contraseñas guardadas.
        s if s.starts_with("credential") => UNV,
        // Escriben un remoto nuevo en la configuración.
        "remote" if matches!(verb, Some("add" | "set-url")) => UNV,
        "bisect" if has("run") => UNV,
        "grep" if has_short(rest, 'O') || has_long(rest, "open-files-in-pager") => UNV,
        "submodule" if has("foreach") => UNV,
        "remote" if matches!(verb, Some("update" | "show" | "prune")) => network,
        "archive" if has_long(rest, "remote") => network,
        // Ejecutan hooks o configuran persistencia (timers de systemd/cron) que luego ejecuta código
        // (SF M2, B1' y SEC M4 de U06a).
        "hook" | "for-each-repo" => UNV,
        "maintenance"
            if matches!(
                verb,
                Some("start" | "register" | "unregister" | "stop" | "run")
            ) =>
        {
            UNV
        }
        s if listed(GIT_NETWORK, s) => {
            if rest
                .iter()
                .any(|a| a.starts_with("-u") || a.starts_with("-c"))
            {
                UNV
            } else {
                network
            }
        }
        _ => Risk::Allow,
    }
}

/// `git config` que solo lee. Escribir la configuración puede ejecutar código (alias con `!`,
/// `core.hooksPath`, `core.pager`, `include.path`, filtros…), así que solo pasa la lectura.
fn config_reads(rest: &[String]) -> bool {
    let words: Vec<&str> = rest
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let writes = has_short(rest, 'e')
        || GIT_CONFIG_WRITES
            .split_whitespace()
            .any(|f| has_long(rest, f));
    !writes
        && match words.as_slice() {
            [] | ["get" | "list", ..] => true,
            [key] => !listed(GIT_CONFIG_WRITE_VERBS, key),
            _ => false,
        }
}
