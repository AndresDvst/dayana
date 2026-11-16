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

mod git;
mod search;
mod sed;

use super::paths::{self, Access, lexical};
use super::risk::{PolicyEnv, Reason, Risk, on_path};
use search::{AG_ACK, DIFF, DU, GIO_TREE, GREP, LS, RG, RGREP, Search, TREE, home_search, search};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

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

// ---- Programas por categoría (F2.3) ----
// Las listas son palabras separadas por espacios, como en la tabla de F2.3; se comparan enteras
// (`listed`), salvo los prefijos documentados.

const DAYANA: &str = "dayana dayana-ui dayana-stt";
const ESCALATE: &str = "su pkexec doas run0 sudoedit";
/// Las señales van por `system.process_kill`, que protege la lista D-3. `skill`, `snice` y `pidwait`
/// son los de procps (G2 de U06a); `killall5` señala a todos los procesos (SF, retoque de U06a).
const KILL: &str = "kill pkill killall killall5 xkill skill snice pidwait";
/// Intérpretes y envoltorios (F2.3), programas que ejecutan código (CC-09.5) y volcados del entorno
/// o desenganche del grupo (SEC M-1/M-2 de U03 y M1 de U05a). `tclsh*`, `vim*` y `emacs*` van
/// por prefijo.
const RUNNERS: &str = "sh bash dash zsh fish ksh env xargs nohup setsid timeout nice ionice stdbuf \
    chrt taskset flock watch script expect busybox deno bun awk gawk mawk make \
    vi nvim ex ed nano gdb strace ltrace valgrind sqlite3 psql mysql openssl docker podman \
    printenv export set declare disown";
/// Fuera de F2.3: más shells, envoltorios que ejecutan el programa que reciben, compiladores, los
/// proxies de `rustup` (`rustc` → `rustup`) y, de la G2 de U06a, los alias de vim, el cambio de grupo,
/// los ejecutores de paquetes, los agentes de IA y otros que ejecutan o cargan código (`ldd`, `gs`, el
/// `rename` de perl) o cambian el sistema (`mount`). De la ronda 2: `sensible-editor` (pasa sus
/// argumentos al editor), `git-shell`, más lenguajes y depuradores, `just`, `bazel` y los de
/// moreutils que ejecutan órdenes (`pee`, `ifne`, `vipe`). De la G2 de F2: `gjs` (JavaScript de GNOME).
const RUNNERS_EXTRA: &str = "csh tcsh mksh ash yash time command builtin exec eval source . \
    unshare nsenter setpriv prlimit chroot runuser dbus-run-session dbus-launch ssh-agent \
    systemd-inhibit parallel unbuffer fakeroot firejail bwrap \
    rustc rustdoc rustfmt rust-gdb rust-lldb cc c++ c89 c99 as ld go java javac jshell \
    cmake ninja meson view rview rvim gvim sg newgrp npx pnpx bunx uvx claude codex gemini aider \
    gs run-parts systemd-cat rename prename file-rename ldd coredumpctl mount umount dc m4 gnuplot \
    setarch linux32 linux64 chronic daemonize start-stop-daemon capsh rbash rake irb pytest mvn \
    gradle ant pdflatex xelatex sensible-editor git-shell pypy3 Rscript julia guile ghc runghc \
    swipl elixir erl lldb just bazel pee ifne vipe gjs gjs-console";
/// Familias dadas como prefijo (`python*`, `gcc*`…): cubren las versiones (`python3.13`, `gcc-14`).
/// `gnome-shell*`, `mutter*` y `gnome-session*` (R-36, ADR-28): uno propio podría quedarse con
/// `org.gnome.Shell` o lanzar procesos como la isla. `gnome-session-quit` sigue en `POWER`, que se
/// mira antes que los prefijos.
const RUNNER_PREFIXES: &str = "python perl ruby node lua php tclsh wish vim emacs gcc g++ clang cpp \
    x86_64-linux-gnu- gnome-shell mutter gnome-session";
/// Lanzan fuera del árbol de procesos del ejecutor (F2.3).
const LAUNCHERS: &str = "systemd-run at batch crontab tmux screen";
/// Fuera de F2.3: otros multiplexores y los que escriben teclas en otra ventana.
const LAUNCHERS_EXTRA: &str = "zellij byobu dtach abduco xdotool ydotool wtype dotool";
/// Abridores, editores con ventana, navegadores (sacan datos por la URL, como `open_url`) y
/// terminales: `run_command` no tiene pantalla, así que se niegan con el camino bueno (ADR-39).
const GUI_PROGRAMS: &str = "xdg-open gtk-launch gtk4-launch gapplication dex xdg-email run-mailcap \
    see mimeopen nautilus code gnome-text-editor gedit x-www-browser www-browser sensible-browser \
    firefox firefox-esr chromium google-chrome microsoft-edge microsoft-edge-stable gnome-terminal \
    kgx x-terminal-emulator xdg-terminal-exec ptyxis xterm konsole alacritty kitty foot wezterm \
    tilix terminator xfce4-terminal mate-terminal lxterminal urxvt rxvt st chromium-browser \
    google-chrome-stable brave-browser epiphany gvfs-open gnome-open exo-open kde-open \
    gnome-console nemo thunar dolphin eog evince vlc libreoffice";
/// Motivo del `Deny` de `GUI_PROGRAMS`, `gio open`/`launch` y `flatpak run` (ADR-39).
const GUI: &str = "run_command no tiene pantalla: usa desktop open_path (carpetas y archivos), \
    open_app (apps), open_url (webs) o claude_code (terminal con Claude)";
/// Red (F2.3), DNS (CC-09.5) y, de la G2 de U06a, `ssh-keyscan nmap yt-dlp lynx resolvectl` y los
/// de la ronda 2 (`ssh-copy-id`, `tailscale`, `rclone`…).
const NETWORK: &str = "curl wget nc ncat netcat socat ssh scp sftp rsync ftp telnet \
    ping dig host nslookup whois traceroute tracepath mtr getent ssh-keyscan nmap yt-dlp lynx \
    resolvectl ssh-copy-id tailscale rclone lftp aria2c sshfs mosh";
/// D-Bus y llaveros (F2.3); `gsettings` y `dconf` tienen su regla.
const KEYRING: &str = "gdbus busctl dbus-send qdbus secret-tool";
/// Fuera de F2.3: espiar o cambiar el bus de sesión, otros llaveros, ajustes de las aplicaciones por
/// defecto y, de la G2 de U06a, credenciales de nube, claves SSH, `nmcli` (muestra las de Wi-Fi) y
/// `systemd-analyze` (`dump` vuelca el `Environment=` de las unidades; otras órdenes cambian el gestor).
const KEYRING_EXTRA: &str = "dbus-monitor dbus-update-activation-environment gpg gpg2 pass keyctl \
    kwallet-query xdg-settings xdg-mime gcloud ssh-keygen ssh-add nmcli systemd-analyze";
/// Lectores puros: sus rutas se miran como lectura, así que leer `.bashrc` es libre.
const READERS: &str = "cat head tail wc stat file od strings nl tac cut comm cmp md5sum sha1sum \
    sha256sum sha512sum b2sum cksum base64 readlink realpath basename dirname echo printf";
const DELETE: &str = "rm rmdir unlink shred truncate wipe srm trash-put trash-rm trash-empty";
/// Sustituyen el original por el comprimido (o al revés): lo borran (G2 de U06a).
const COMPRESS: &str = "gzip gunzip xz unxz bzip2 bunzip2 lzma unlzma compress uncompress";
const WRITE: &str = "tee dd ln install patch chmod chown chgrp chattr setfacl unzip zip 7z";
/// Extractores y programas que escriben o rompen archivos (G2 de U06a); `sponge` escribe lo que lee.
const WRITE_EXTRA: &str = "7za 7zr cpio ar pax unrar dpkg-deb ffmpeg fallocate \
    desktop-file-install xdg-desktop-menu xdg-desktop-icon sponge";
/// Opciones de `tar` (y `cpio`) que ejecutan un programa (CC-09.5), más `zip --unzip-command` (SEC
/// M-F); `-I`, `-F` y `-TT` son las cortas.
const TAR_RUNS: &str = "to-command use-compress-program checkpoint-action info-script \
    new-volume-script rsh-command unzip-command";
const POWER: &str = "shutdown poweroff reboot halt init telinit gnome-session-quit";
/// Gestores de paquetes (F2.3): todo es `Install` salvo la lectura.
const INSTALL: &str =
    "apt apt-get aptitude snap pip pip3 pipx pnpm yarn gem rustup gnome-extensions";
/// En `cargo`, `npm` y `uv`, lo que no instala ejecuta código del proyecto (F2.3); igual en `poetry`
/// y `conda` (G2 de U06a, ronda 2).
const CODE_INSTALL: &str = "cargo npm uv poetry conda";
/// Además de `systemctl` y `loginctl` (F2.3), los que leen con `status`/`show` y cambian el sistema
/// con el resto (G2 de U06a).
const SERVICES: &str = "systemctl loginctl timedatectl hostnamectl localectl udisksctl";

/// Categoría de un programa: cada una tiene su regla en `rule`, con un `match` sin comodín.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dayana,
    Escalate,
    Kill,
    Fuser,
    Sudo,
    Runner,
    Launcher,
    Gui,
    Network,
    Keyring,
    Reader,
    Delete,
    Write,
    Tar,
    Zstd,
    Power,
    Install,
    CodeInstall,
    Dpkg,
    Flatpak,
    CopyMove,
    Ps,
    Jq,
    Search(&'static Search),
    Locate,
    Find,
    Sed,
    Sort,
    Split,
    Man,
    Ip,
    Git,
    Forge,
    Services,
    Journal,
    Gio,
    Gsettings,
    Dconf,
}

/// Cada programa está en una sola fila (lo comprueba una prueba).
const TABLE: &[(Kind, &str)] = &[
    (Kind::Dayana, DAYANA),
    (Kind::Escalate, ESCALATE),
    (Kind::Kill, KILL),
    (Kind::Fuser, "fuser"),
    (Kind::Sudo, "sudo"),
    (Kind::Runner, RUNNERS),
    (Kind::Runner, RUNNERS_EXTRA),
    (Kind::Launcher, LAUNCHERS),
    (Kind::Launcher, LAUNCHERS_EXTRA),
    (Kind::Gui, GUI_PROGRAMS),
    (Kind::Network, NETWORK),
    (Kind::Keyring, KEYRING),
    (Kind::Keyring, KEYRING_EXTRA),
    (Kind::Reader, READERS),
    (Kind::Delete, DELETE),
    (Kind::Delete, COMPRESS),
    (Kind::Write, WRITE),
    (Kind::Write, WRITE_EXTRA),
    (Kind::Tar, "tar bsdtar"),
    // Conservan el original salvo con `--rm`.
    (Kind::Zstd, "zstd unzstd lz4"),
    (Kind::Power, POWER),
    (Kind::Install, INSTALL),
    (Kind::CodeInstall, CODE_INSTALL),
    (Kind::Dpkg, "dpkg"),
    (Kind::Flatpak, "flatpak"),
    (Kind::CopyMove, "cp mv"),
    (Kind::Ps, "ps"),
    (Kind::Jq, "jq"),
    (Kind::Search(&GREP), "grep egrep fgrep"),
    (Kind::Search(&RGREP), "rgrep"),
    (Kind::Search(&RG), "rg"),
    (Kind::Search(&AG_ACK), "ag ack"),
    (Kind::Search(&LS), "ls dir vdir"),
    (Kind::Search(&DIFF), "diff"),
    (Kind::Search(&DU), "du"),
    (Kind::Search(&TREE), "tree"),
    (Kind::Locate, "locate plocate mlocate"),
    (Kind::Find, "find"),
    (Kind::Sed, "sed"),
    (Kind::Sort, "sort"),
    (Kind::Split, "split"),
    (Kind::Man, "man"),
    (Kind::Ip, "ip"),
    (Kind::Git, "git"),
    (Kind::Forge, "gh glab"),
    (Kind::Services, SERVICES),
    (Kind::Journal, "journalctl"),
    (Kind::Gio, "gio"),
    (Kind::Gsettings, "gsettings"),
    (Kind::Dconf, "dconf"),
];

// ---- Subórdenes y opciones ----

/// Lectura de los gestores de paquetes (F2.3).
const INSTALL_READ: &str = "list show search policy info";
const DPKG_READ: &str = "-l -L -s -S --list --listfiles --status --search";
const CODE_INSTALL_VERBS: &str = "install i add ci";
/// `find` que ejecuta o escribe (F2.3); `-fprint*` va aparte, como prefijo.
const FIND_RUNS: &str = "-exec -execdir -ok -okdir -fls";
/// `gh`/`glab <grupo> <verbo>` que solo leen (F2.3).
const FORGE_READ: &str = "list view status diff checks";
/// Grupos de `gh`/`glab` que tocan el token (§0.3 A), las variables y secretos de CI o las claves (R M3).
const FORGE_SECRETS: &str = "auth config variable secret token ssh-key deploy-key gpg-key";
/// Opciones sin valor que pueden ir antes del verbo de `systemctl`/`loginctl`.
const SERVICE_FLAGS: &str =
    "--user --system --no-pager --all -a --full -l --quiet -q --failed --no-legend --plain";
const SERVICE_POWER: &str = "poweroff reboot halt kexec soft-reboot";
/// Patrones de F2.3: `loginctl terminate-*` y `kill-*`.
const SERVICE_POWER_PREFIXES: &str = "terminate- kill-";
/// Por decisión del usuario, suspender y bloquear no piden aprobación.
const SERVICE_ALLOW: &str = "suspend lock-session";
const SERVICE_READ: &str = "status show cat";
/// Patrones de F2.3: `list-*` e `is-*`.
const SERVICE_READ_PREFIXES: &str = "list- is-";
/// Opciones largas de `journalctl` que borran o rotan el diario (F2.3).
const JOURNAL_DELETE: &str = "vacuum-size vacuum-time vacuum-files rotate flush";
/// Opciones de `sudo` que llevan valor (si no va pegado, es la palabra siguiente). `-c` es
/// `--login-class` (sudo(8) de sudo 1.9.16).
const SUDO_SHORT_VALUE: &str = "aCcDgpRrTtUu";
const SUDO_LONG_VALUE: &str = "auth-type close-from chdir group host login-class prompt chroot \
    role type command-timeout other-user user";
/// Con `sudo` piden la ventana sudo aunque solos den `UnverifiedCommand`: lo dan solo porque cambian
/// el sistema, y el cambio se ve entero en el argv (RF-05.5; decisión «`sudo` en 3b: falla cerrado»
/// de la G2 de U06a). Cualquier otro tramo interior sin verificar se niega. `nmcli` no: puede mostrar
/// las claves de Wi-Fi y no necesita `sudo` (ajuste de 3c).
const SUDO_STATE: &str = "systemctl timedatectl hostnamectl localectl mount umount";
const SUDO_ONLY: &str = "con sudo, solo programas concretos";
/// La contraseña nunca pasa por el modelo (RF-05.5): la pide el diálogo del sistema.
const SUDO_PASSWORD: &str = "la contraseña de sudo no pasa por Dayana";
/// U06b no podría esperar al proceso ni cortarlo con el tiempo límite (ajustes de 3c).
const SUDO_BACKGROUND: &str = "sudo -b deja el proceso fuera del tiempo límite";
/// Las rutas se resolvieron contra `home` (ajustes de 3c).
const SUDO_CHDIR: &str = "sudo -D cambia la carpeta contra la que se miraron las rutas";
/// El programa y sus rutas serían los de otra raíz, no los del `PATH` fijo (ajustes de 3c).
const SUDO_CHROOT: &str = "sudo -R ejecuta programas de otra raíz";
/// Opciones de `sudo` que se niegan siempre: letra, larga y motivo. Se miran antes que las que llevan
/// valor, así que `-D` y `-R` se niegan aunque estén también en `SUDO_SHORT_VALUE`.
const SUDO_DENIED: [(char, &str, &str); 8] = [
    // Abren una shell o un editor como root.
    ('i', "login", SUDO_ONLY),
    ('s', "shell", SUDO_ONLY),
    ('e', "edit", SUDO_ONLY),
    ('S', "stdin", SUDO_PASSWORD),
    ('A', "askpass", SUDO_PASSWORD),
    ('b', "background", SUDO_BACKGROUND),
    ('D', "chdir", SUDO_CHDIR),
    ('R', "chroot", SUDO_CHROOT),
];
/// Un `sudo` dentro de un comando que no se puede analizar, o en un tramo sin verificar que no es el
/// suyo (`X=1 sudo ls`), se aprobaría con la ventana normal y se ejecutaría con `bash -c` (decisión
/// de la ronda 3 de U06a).
const SUDO_ALONE: &str = "manda el sudo solo, sin ;, && ni $(…)";
/// Un `sudo` o una escalada dada por ruta (`./sudo`) no es el `/usr/bin/sudo` que resuelve y protege
/// U06b: podría ser otro binario con ese nombre (SEC ALTO-2 de U06a).
const SUDO_BY_PATH: &str = "escribe sudo sin ruta";
/// `bash -c` expande un comodín o una llave en el programa, o `~usuario`/`~+`/`~-` en cualquier
/// palabra, a algo distinto de lo clasificado (SF H1 de U06a); U06b ejecuta el resto con `bash -f +B`.
const GLOB_PROG: &str = "sin comodines ni ~usuario en el programa";

/// Caracteres que `bash -c` expande como comodín o lista en el nombre del programa.
const GLOB_CHARS: [char; 6] = ['*', '?', '[', ']', '{', '}'];

/// `word` es una de las palabras de `list`.
fn listed(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|w| w == word)
}

/// `word` empieza por una de las palabras de `list`.
fn prefixed(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|p| word.starts_with(p))
}

/// El nombre base de una palabra (`/usr/bin/su` → `su`); sin `/`, ella misma.
fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Una palabra `~x` que no es `~` ni empieza por `~/`: bash la expande a `~usuario`, `~+` o `~-`.
fn bad_tilde(word: &str) -> bool {
    word.starts_with('~') && word != "~" && !word.starts_with("~/")
}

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
        None if escalates(cmd) => Risk::Deny(SUDO_ALONE),
        None if names_config(cmd, env, true) => config,
        None => UNV,
    }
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
// `env dayana-stt`); si hace falta, una barrera en el ejecutor (Landlock)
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

/// Riesgo de un tramo. Un `sudo` que no es su programa (`X=1 sudo ls`, `env sudo ls`, `choom -- sudo
/// ls`) no pasa por `sudo()`: si el tramo no se puede verificar o su programa no está en la tabla,
/// aunque otro riesgo lo tape, se niega como uno dentro de un comando que no se puede analizar (3d y
/// M5 de U06a).
fn segment(argv: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> Risk {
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
fn segment_escalates(argv: &[String]) -> bool {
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
fn program_unknown(argv: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> bool {
    argv.first().is_some_and(
        |prog| matches!(kinds(prog, env, dirs), Ok((ks, _)) if ks.iter().all(Option::is_none)),
    )
}

/// La primera ruta en la que U06b encontraría el programa del tramo está en una carpeta `sbin`. Un
/// error al resolverlo no cuenta: `parts` ya habrá puesto `UnverifiedCommand` por el fallo.
fn runs_from_sbin(argv: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> bool {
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
fn escalates(cmd: &str) -> bool {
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
fn existing(candidates: Vec<PathBuf>) -> io::Result<Vec<PathBuf>> {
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
fn parts(argv: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> Vec<Risk> {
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
fn kinds(prog: &str, env: &PolicyEnv, dirs: &[PathBuf]) -> io::Result<(Vec<Option<Kind>>, bool)> {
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

fn kind_of(name: &str) -> Option<Kind> {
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

/// Riesgo propio del programa con sus opciones y riesgo de las rutas de sus argumentos.
fn rule(kind: Option<Kind>, args: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> [Risk; 2] {
    use Access::{Read, Search, Write};
    let with = |own: Risk, access: &[Access]| [own, on_args(args, access, env)];
    let deny = |why: &'static str| [Risk::Deny(why), Risk::Allow];
    match kind {
        // `Write` también mira lo que protege `Read` (`paths::check`): así quedan protegidos
        // `.bashrc`, `autostart` o `~/.local/bin` frente a lo que no se conoce (G2 de U06a). Aquí caen
        // también los que crean o escriben archivos de sus argumentos (`mkdir`, `touch`, `iconv -o`…).
        None => with(Risk::Allow, &[Write]),
        Some(Kind::Reader) => with(Risk::Allow, &[Read]),
        Some(Kind::Dayana) => deny("Dayana no se maneja con run_command"),
        Some(Kind::Escalate) => deny("usa sudo"),
        Some(Kind::Kill) => deny("usa system.process_kill"),
        Some(Kind::Fuser) if has_short(args, 'k') || has_long(args, "kill") => {
            deny("usa system.process_kill")
        }
        Some(Kind::Fuser) => with(Risk::Allow, &[Read]),
        // Las rutas del programa interior las mira su propio tramo.
        Some(Kind::Sudo) => [sudo(args, env, dirs), Risk::Allow],
        Some(Kind::Runner | Kind::Launcher | Kind::Network | Kind::Keyring) => with(UNV, &[Read]),
        Some(Kind::Gui) => [gui_paths(args, env), Risk::Deny(GUI)],
        Some(Kind::Delete) => with(Risk::Confirm(Reason::Delete), &[Write]),
        Some(Kind::Write) => with(write(args), &[Write]),
        Some(Kind::Tar) => with(tar(args), &[Write]),
        Some(Kind::Zstd) if has_long(args, "rm") => with(Risk::Confirm(Reason::Delete), &[Write]),
        Some(Kind::Zstd) => with(Risk::Allow, &[Write]),
        Some(Kind::Power) => with(Risk::Confirm(Reason::Power), &[Read]),
        Some(Kind::Install) => with(install(args), &[Read]),
        Some(Kind::CodeInstall) => with(code_install(args), &[Read]),
        Some(Kind::Dpkg) => with(dpkg(args), &[Read]),
        Some(Kind::Flatpak) => [gui_paths(args, env), flatpak(args)],
        // El origen se mira como una búsqueda, igual que en `fs.copy` (SEC A1): se lleva lo que cuelga.
        Some(Kind::CopyMove) => with(copy_move(args), &[Search, Write]),
        Some(Kind::Ps) => with(ps(args), &[Read]),
        // `env` y `$ENV` dan el entorno; `$` ya no llega aquí.
        Some(Kind::Jq) if args.iter().any(|a| a.contains("env")) => with(UNV, &[Read]),
        Some(Kind::Jq) => with(Risk::Allow, &[Read]),
        Some(Kind::Search(s)) => [runs_with(args, s.runs, Risk::Allow), search(args, s, env)],
        // Busca en una base de datos de todo el disco: es como recorrer `home`.
        Some(Kind::Locate) => [
            Risk::Allow,
            on_args(args, &[Read], env).worst(home_search(env)),
        ],
        Some(Kind::Find) => find(args, env),
        Some(Kind::Sed) => {
            let (own, access) = sed::sed(args);
            with(own, &[access])
        }
        // `sort -o` y `split` escriben archivos.
        Some(Kind::Sort) => with(runs_with(args, "compress-program", Risk::Allow), &[Write]),
        Some(Kind::Split) => with(runs_with(args, "filter", Risk::Allow), &[Write]),
        Some(Kind::Man) => with(man(args), &[Read]),
        Some(Kind::Ip) => with(ip(args), &[Read]),
        Some(Kind::Git) => git::git(args, env),
        Some(Kind::Forge) => with(forge(args), &[Read]),
        Some(Kind::Services) => with(services(args), &[Read]),
        Some(Kind::Journal) => with(journal(args), &[Read]),
        Some(Kind::Gio) => gio(args, env),
        Some(Kind::Gsettings) => with(gsettings(args), &[Read]),
        Some(Kind::Dconf) => with(dconf(args), &[Read]),
    }
}

// ---- Rutas de los argumentos ----

/// Riesgo de las rutas que aparecen en los argumentos, con cada acceso.
fn on_args(args: &[String], access: &[Access], env: &PolicyEnv) -> Risk {
    each_path(args, env, |path| {
        access
            .iter()
            .fold(Risk::Allow, |r, a| r.worst(on_path(path, *a, env)))
    })
}

/// El peor riesgo de `check` sobre lo que puede ser una ruta en los argumentos (`path_words`), ya
/// expandida. Una URI `file:` de otra máquina da `UnverifiedCommand`, y también un `~` o `~/` tras
/// `=` o en un grupo corto (`--opt=~/x`, `-o~/x`): aquí se expande, pero la ejecución directa lo pasa
/// tal cual (bash solo lo expande en `nombre=~/x`) y el programa abriría `home/~/x`.
fn each_path(args: &[String], env: &PolicyEnv, check: impl Fn(&Path) -> Risk) -> Risk {
    let mut risk = Risk::Allow;
    let mut options = true;
    for arg in args {
        for word in path_words(arg, &mut options) {
            if word != arg && (word == "~" || word.starts_with("~/")) {
                risk = risk.worst(UNV);
            }
            risk = risk.worst(match file_uri(word) {
                Some(Ok(path)) => check(&path),
                // `file://otra-máquina/…`: no se sabe qué archivo es.
                Some(Err(())) => UNV,
                None => check(&expand(word, env)),
            });
        }
    }
    risk
}

/// Lo que puede ser una ruta en un argumento: él mismo si no es una opción, el valor tras `=` y lo
/// que sigue a cada letra de un grupo corto, que puede llevar pegado su valor (`-uo/ruta`). Tras
/// `--`, todo es una ruta.
fn path_words<'a>(arg: &'a str, options: &mut bool) -> Vec<&'a str> {
    let value = arg.split_once('=').map(|(_, v)| v);
    let words: Vec<&str> = if !*options {
        vec![arg]
    } else if arg == "--" {
        *options = false;
        Vec::new()
    } else if arg.starts_with("--") {
        value.into_iter().collect()
    } else if let Some(short) = arg.strip_prefix('-') {
        // Las letras de opción son ASCII: el valor empieza, como tarde, en el primer carácter que no lo es.
        short
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_alphanumeric())
            .map(|(i, _)| &short[i + 1..])
            .collect()
    } else {
        std::iter::once(arg).chain(value).collect()
    };
    words.into_iter().filter(|w| !w.is_empty()).collect()
}

/// La ruta de una URI `file:`, ya decodificada (`%2E` es `.`); `Err` si no es local o no se entiende.
fn file_uri(word: &str) -> Option<Result<PathBuf, ()>> {
    if !word
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
    {
        return None;
    }
    Some(
        reqwest::Url::parse(word)
            .map_err(|_| ())
            .and_then(|u| u.to_file_path()),
    )
}

/// Esquema de una URI (`trash:`, `admin:`…) como lo reconoce GIO: una letra, luego letras, cifras o
/// `+ - .`, y `:`.
fn scheme(word: &str) -> Option<&str> {
    let (s, _) = word.split_once(':')?;
    let mut chars = s.chars();
    let valid = chars.next()?.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    valid.then_some(s)
}

/// `~` y `~/…` se expanden; una ruta relativa se une a `home`, el directorio de trabajo del ejecutor.
/// U06b la usa para expandir `~` al ejecutar igual que al clasificar.
pub(crate) fn expand(word: &str, env: &PolicyEnv) -> PathBuf {
    if word == "~" {
        return env.home.clone();
    }
    match word.strip_prefix("~/") {
        // Como bash: `~//x` es `home/x`, no `/x`.
        Some(rest) => env.home.join(rest.trim_start_matches('/')),
        None => env.home.join(word),
    }
}

// ---- Opciones ----

/// Opciones de una orden leídas como getopt con permutación (GNU).
struct Opts<'a> {
    /// Letras cortas usadas como opción, con su valor (pegado o en la palabra siguiente).
    short: Vec<(char, Option<&'a str>)>,
    /// Opciones largas, sin `--`, con su valor.
    long: Vec<(&'a str, Option<&'a str>)>,
    /// Lo que no es una opción ni el valor de una.
    operands: Vec<&'a str>,
}

impl<'a> Opts<'a> {
    /// `values`: letras cortas con valor; `long_value`: si la larga sin `=` toma la palabra siguiente.
    fn parse(args: &'a [String], values: &str, long_value: impl Fn(&str) -> bool) -> Self {
        let mut o = Opts {
            short: Vec::new(),
            long: Vec::new(),
            operands: Vec::new(),
        };
        let mut it = args.iter().map(String::as_str);
        while let Some(a) = it.next() {
            if a == "--" {
                o.operands.extend(it.by_ref());
            } else if let Some(long) = a.strip_prefix("--") {
                let (name, value) = split_value(long);
                let value = if value.is_none() && long_value(name) {
                    it.next()
                } else {
                    value
                };
                o.long.push((name, value));
            } else if let Some(group) = a.strip_prefix('-').filter(|g| !g.is_empty()) {
                for (i, c) in group.char_indices() {
                    if !values.contains(c) {
                        o.short.push((c, None));
                        continue;
                    }
                    let rest = &group[i + c.len_utf8()..];
                    o.short.push((
                        c,
                        if rest.is_empty() {
                            it.next()
                        } else {
                            Some(rest)
                        },
                    ));
                    break;
                }
            } else {
                o.operands.push(a);
            }
        }
        o
    }

    fn short(&self, c: char) -> bool {
        self.short.iter().any(|(s, _)| *s == c)
    }

    /// `--full`, abreviada o no.
    fn long(&self, full: &str) -> bool {
        self.long.iter().any(|(n, _)| long_name(n, full))
    }

    /// Valores de `-c` y de `--full`.
    fn values(&self, c: char, full: &str) -> Vec<&'a str> {
        let short = self.short.iter().filter(|(s, _)| *s == c).map(|(_, v)| *v);
        let long = self.long.iter().filter(|(n, _)| long_name(n, full));
        short.chain(long.map(|(_, v)| *v)).flatten().collect()
    }
}

/// `nombre` y `valor` de una opción larga `nombre=valor`, sin los `--`.
fn split_value(long: &str) -> (&str, Option<&str>) {
    long.split_once('=')
        .map_or((long, None), |(n, v)| (n, Some(v)))
}

/// `name` (sin los `--` ni el `=valor`) es `full` o una abreviatura suya: getopt acepta prefijos únicos.
fn long_name(name: &str, full: &str) -> bool {
    !name.is_empty() && full.starts_with(name)
}

/// `arg` es la opción larga `--full`, abreviada o no, con o sin `=valor`.
fn is_long(arg: &str, full: &str) -> bool {
    arg.strip_prefix("--")
        .is_some_and(|n| long_name(split_value(n).0, full))
}

fn has_long(args: &[String], full: &str) -> bool {
    args.iter().any(|a| is_long(a, full))
}

/// Alguna opción corta, sola o agrupada (`-rf`), contiene `c`. Es laxa (también ve la letra en un
/// valor pegado): solo se usa donde verla hace la regla más estricta.
fn has_short(args: &[String], c: char) -> bool {
    args.iter()
        .any(|a| !a.starts_with("--") && a.strip_prefix('-').is_some_and(|s| s.contains(c)))
}

/// `UnverifiedCommand` si aparece alguna de las opciones largas de `options`; si no, `otherwise`.
fn runs_with(args: &[String], options: &str, otherwise: Risk) -> Risk {
    if options.split_whitespace().any(|o| has_long(args, o)) {
        UNV
    } else {
        otherwise
    }
}

/// Primera palabra que no es una opción, saltando solo las de `flags` y las que llevan el valor
/// pegado (`--x=y`). Ante otra opción, `None`: podría tomar como valor la palabra siguiente.
fn verb<'a>(args: &'a [String], flags: &str) -> Option<&'a str> {
    for a in args {
        if !a.starts_with('-') {
            return Some(a);
        }
        if !(listed(flags, a) || (a.starts_with("--") && a.contains('='))) {
            return None;
        }
    }
    None
}

// ---- Reglas por programa ----

/// `sudo [opciones] prog args…` → `Confirm(Sudo)`, o lo que dé el tramo interior si es peor. Falla
/// cerrado: se niega con una opción de `SUDO_DENIED` (shell, editor, contraseña por stdin o askpass,
/// segundo plano, otra carpeta u otra raíz), y si el tramo interior es otro `sudo` o no se puede
/// verificar (intérpretes, envoltorios, por ruta, fuera del `PATH`…, SEC M2), salvo un cambio de
/// estado que se ve entero (`seen_whole`).
fn sudo(args: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> Risk {
    let start = match sudo_command(args) {
        Ok(start) => start,
        Err(why) => return Risk::Deny(why),
    };
    let Some(inner) = args.get(start..).filter(|a| !a.is_empty()) else {
        return Risk::Confirm(Reason::Sudo);
    };
    // Git como root lee la configuración y los hooks del repositorio del usuario (SEC M3 de U06a).
    if inner.first().map(|p| base(p)).and_then(kind_of) == Some(Kind::Git) {
        return Risk::Deny(SUDO_ONLY);
    }
    let seen = seen_whole(inner, env, dirs);
    let inner_risks = parts(inner, env, dirs);
    // Un programa con pantalla da su camino bueno, no el `SUDO_ONLY` de no encontrarse (ADR-39); el
    // primer `Deny` es el de la ruta, si lo hay (`gui_paths`).
    if inner_risks.contains(&Risk::Deny(GUI)) {
        return inner_risks.into_iter().fold(Risk::Allow, Risk::worst);
    }
    let mut risk = Risk::Confirm(Reason::Sudo);
    for r in inner_risks {
        match r {
            Risk::Confirm(Reason::UnverifiedCommand) if seen => {}
            Risk::Confirm(Reason::UnverifiedCommand | Reason::Sudo) => {
                return Risk::Deny(SUDO_ONLY);
            }
            r => risk = risk.worst(r),
        }
    }
    risk
}

/// El tramo interior de `sudo` es un cambio de estado de `SUDO_STATE` que se ve entero: su programa
/// está en el `PATH` fijo, no lleva una URI `file:` de otra máquina y no ejecuta ni lee lo que no se
/// ve en el argv.
fn seen_whole(inner: &[String], env: &PolicyEnv, dirs: &[PathBuf]) -> bool {
    let Some((prog, args)) = inner.split_first() else {
        return false;
    };
    if !listed(SUDO_STATE, prog) {
        return false;
    }
    let hides = match prog.as_str() {
        // `edit` abre un editor como root; una unidad dada por ruta (`link`, `enable ~/x.service`)
        // hace servicio de root lo que diga un archivo que no se ve.
        "systemctl" => args
            .iter()
            .any(|a| a == "edit" || (!a.starts_with('-') && a.contains('/'))),
        // `-t fuse.<prog>` y `<prog>#origen` ejecutan `<prog>` (mount.fuse3); `-T`/`--fstab` toma las
        // líneas de otro archivo.
        "mount" => {
            args.iter().any(|a| a.contains("fuse"))
                || has_short(args, 'T')
                || has_long(args, "fstab")
        }
        _ => false,
    };
    // Un error al resolver el programa no es «se ve entero»: se registra y falla cerrado (SF B4').
    let found = match find_program(prog, env, dirs) {
        Ok(found) => !found.is_empty(),
        Err(e) => {
            tracing::warn!(program = ?prog, error = %e, "no se pudo resolver el programa de sudo");
            false
        }
    };
    !hides && found && each_path(args, env, |_| Risk::Allow) == Risk::Allow
}

/// Dónde empieza el programa en los argumentos de `sudo`. `Err` con el motivo si aparece una opción de
/// `SUDO_DENIED`, larga (también abreviada) o corta (también en un grupo, antes de la primera letra
/// con valor).
fn sudo_command(args: &[String]) -> Result<usize, &'static str> {
    let mut i = 0;
    while let Some(a) = args.get(i).filter(|a| a.starts_with('-')) {
        i += 1;
        if a == "--" {
            break;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (name, value) = split_value(long);
            if let Some((_, _, why)) = SUDO_DENIED.iter().find(|(_, f, _)| long_name(name, f)) {
                return Err(why);
            }
            if value.is_none()
                && SUDO_LONG_VALUE
                    .split_whitespace()
                    .any(|f| long_name(name, f))
            {
                i += 1;
            }
            continue;
        }
        for (j, c) in a.char_indices().skip(1) {
            if let Some((_, _, why)) = SUDO_DENIED.iter().find(|(s, _, _)| *s == c) {
                return Err(why);
            }
            if SUDO_SHORT_VALUE.contains(c) {
                if a[j + c.len_utf8()..].is_empty() {
                    i += 1;
                }
                break;
            }
        }
    }
    Ok(i)
}

/// Lo de `WRITE`: `WriteFile`, salvo que ejecute un programa (`tar --to-command`, `-I`, `-F`,
/// `zip -TT`…).
fn write(args: &[String]) -> Risk {
    let tt = args
        .iter()
        .any(|a| !a.starts_with("--") && a.strip_prefix('-').is_some_and(|s| s.contains("TT")));
    if tt || has_short(args, 'I') || has_short(args, 'F') {
        UNV
    } else {
        runs_with(args, TAR_RUNS, Risk::Confirm(Reason::WriteFile))
    }
}

/// Como `write`, y en la forma antigua de `tar`, sin guion, la primera palabra son letras de opción
/// (`tar xIf prog a.tar`, R M2).
fn tar(args: &[String]) -> Risk {
    match args.first() {
        Some(a) if !a.starts_with('-') && a.contains(['I', 'F']) => UNV,
        Some(_) | None => write(args),
    }
}

/// `apt`/`apt-get`/`dpkg` con una opción que ejecuta programas: `-o`/`--option` (p. ej.
/// `APT::Update::Pre-Invoke`), `-c`/`--config-file`, `--pre-invoke` y `--post-invoke` (SEC M2 de U06a).
fn apt_runs(args: &[String]) -> bool {
    has_short(args, 'o')
        || has_short(args, 'c')
        || ["option", "config-file", "pre-invoke", "post-invoke"]
            .iter()
            .any(|f| has_long(args, f))
}

fn install(args: &[String]) -> Risk {
    if apt_runs(args) {
        return UNV;
    }
    match verb(args, "") {
        Some(v) if listed(INSTALL_READ, v) => Risk::Allow,
        Some(_) | None => Risk::Confirm(Reason::Install),
    }
}

fn code_install(args: &[String]) -> Risk {
    match verb(args, "") {
        Some(v) if listed(CODE_INSTALL_VERBS, v) => Risk::Confirm(Reason::Install),
        Some(_) | None => UNV,
    }
}

fn dpkg(args: &[String]) -> Risk {
    if apt_runs(args) {
        return UNV;
    }
    match args.first() {
        Some(a) if listed(DPKG_READ, a) => Risk::Allow,
        Some(_) | None => Risk::Confirm(Reason::Install),
    }
}

fn flatpak(args: &[String]) -> Risk {
    // `run` tras opciones (`--user`, `-v`), que `verb` no salta; los demás verbos siguen con `verb`, que
    // no confunde con el verbo el valor de una opción (`--installation list`).
    if args
        .iter()
        .find(|a| !a.starts_with('-'))
        .is_some_and(|a| a == "run")
    {
        return Risk::Deny(GUI);
    }
    match verb(args, "") {
        Some(v) if listed(INSTALL_READ, v) => Risk::Allow,
        Some(_) | None => Risk::Confirm(Reason::Install),
    }
}

/// `cp`/`mv` con `-n` o `--no-clobber` no sobrescriben, salvo que otra opción lo fuerce (en `mv`
/// gana la última de `-f -i -n`; aquí basta con que aparezca). `-n` se busca como getopt, porque `-S`
/// y `-t` llevan valor (`cp -Sn`, `cp -tn`); lo que fuerza, en cualquier sitio.
fn copy_move(args: &[String]) -> Risk {
    let long_value = |n: &str| {
        ["suffix", "target-directory", "sparse", "no-preserve"]
            .iter()
            .any(|f| long_name(n, f))
    };
    let o = Opts::parse(args, "St", long_value);
    let no_clobber = o.short('n') || o.long("no-clobber");
    let forced = has_short(args, 'f')
        || has_short(args, 'u')
        || ["force", "update", "remove-destination", "exchange"]
            .iter()
            .any(|f| has_long(args, f));
    if no_clobber && !forced {
        Risk::Allow
    } else {
        Risk::Confirm(Reason::WriteFile)
    }
}

/// `ps` con `e` (formato BSD, sin guion) muestra el entorno de cada proceso, con las claves exportadas
/// (SEC H3). Los valores de `-o`, `-u`, `-C`… no cuentan.
fn ps(args: &[String]) -> Risk {
    let o = Opts::parse(args, "CGgoOpqstuU", |_| false);
    if o.operands.iter().any(|w| w.contains('e')) {
        UNV
    } else {
        Risk::Allow
    }
}

/// `find` ejecuta o escribe con `FIND_RUNS`/`-fprint*` (va antes que `-delete` para que `sudo` lo vea).
/// Recorre sus puntos de partida, que van antes de la expresión; sin ninguno, la carpeta de trabajo.
fn find(args: &[String], env: &PolicyEnv) -> [Risk; 2] {
    let own = if args
        .iter()
        .any(|a| listed(FIND_RUNS, a) || a.starts_with("-fprint"))
    {
        UNV
    } else if args.iter().any(|a| a == "-delete") {
        Risk::Confirm(Reason::Delete)
    } else {
        Risk::Allow
    };
    let mut i = 0;
    while let Some(a) = args
        .get(i)
        .filter(|a| matches!(a.as_str(), "-H" | "-L" | "-P" | "-D") || a.starts_with("-O"))
    {
        i += if a == "-D" { 2 } else { 1 };
    }
    let starts = args
        .iter()
        .skip(i)
        .take_while(|a| !a.starts_with('-') && !matches!(a.as_str(), "!" | "(" | ")" | ","))
        .count();
    let paths = on_args(args, &[Access::Search], env);
    [
        own,
        if starts == 0 {
            paths.worst(home_search(env))
        } else {
            paths
        },
    ]
}

/// `man -P`/`--pager` y `-H`/`--html` ejecutan el programa que se les da (CC-09.5).
fn man(args: &[String]) -> Risk {
    if has_short(args, 'P')
        || has_short(args, 'H')
        || has_long(args, "pager")
        || has_long(args, "html")
    {
        UNV
    } else {
        Risk::Allow
    }
}

/// `ip netns exec` e `ip vrf exec` ejecutan un programa, e `ip -batch` lee órdenes de un archivo.
/// iproute2 acepta cualquier prefijo (`ip -b f`, `ip netns e x sh`) y `--` delante de una opción.
fn ip(args: &[String]) -> Risk {
    let runs = args.iter().any(|a| match a.strip_prefix('-') {
        Some(o) => long_name(o.strip_prefix('-').unwrap_or(o), "batch"),
        None => long_name(a, "exec"),
    });
    if runs { UNV } else { Risk::Allow }
}

/// `gh`/`glab`: la lectura (`gh pr list`, `glab ci view`, `gh status`) es libre; `FORGE_SECRETS`
/// toca el token, los secretos o las claves; `api` y el resto publican en la forja.
fn forge(args: &[String]) -> Risk {
    let word = |i: usize| args.get(i).map(String::as_str);
    match (word(0), word(1)) {
        (Some(g), _) if listed(FORGE_SECRETS, g) => Risk::Confirm(Reason::ProtectedPath),
        (Some("status"), _) => Risk::Allow,
        (Some(group), Some(v))
            if !group.starts_with('-') && group != "api" && listed(FORGE_READ, v) =>
        {
            Risk::Allow
        }
        _ => Risk::Confirm(Reason::GitForge),
    }
}

fn services(args: &[String]) -> Risk {
    match verb(args, SERVICE_FLAGS) {
        Some(v) if listed(SERVICE_POWER, v) || prefixed(SERVICE_POWER_PREFIXES, v) => {
            Risk::Confirm(Reason::Power)
        }
        Some(v)
            if listed(SERVICE_ALLOW, v)
                || listed(SERVICE_READ, v)
                || prefixed(SERVICE_READ_PREFIXES, v) =>
        {
            Risk::Allow
        }
        Some(_) | None => UNV,
    }
}

fn journal(args: &[String]) -> Risk {
    if JOURNAL_DELETE.split_whitespace().any(|f| has_long(args, f)) {
        Risk::Confirm(Reason::Delete)
    } else {
        Risk::Allow
    }
}

/// `gio <orden>`: sus rutas se miran como escritura, como en `cp` y `mv`. Lo que no es lectura,
/// borrado o escritura (`launch`, `open`, `mount`, `mime`…) pide aprobación.
fn gio(args: &[String], env: &PolicyEnv) -> [Risk; 2] {
    // GLib quita los `..` como texto y `paths` sigue los enlaces, como el kernel: con `L` enlazado a
    // otra carpeta, `L/../.ssh` es `~/.ssh` para GIO. Se miran las dos y vale la peor (SEC M-B).
    // Abren una ventana, como `Kind::Gui`.
    if matches!(args.first().map(String::as_str), Some("open" | "launch")) {
        return [gui_paths(args, env), Risk::Deny(GUI)];
    }
    let paths = on_args(args, &[Access::Write], env).worst(each_path(args, env, |p| {
        on_path(&lexical(p), Access::Write, env)
    }));
    // Otros esquemas (`trash:`, `admin:`, `archive:`, `sftp:`…) llegan a archivos que `paths` no ve.
    if args
        .iter()
        .any(|a| scheme(a).is_some_and(|s| !matches!(s, "http" | "https" | "file")))
    {
        return [UNV, paths];
    }
    let Some((verb, rest)) = args.split_first() else {
        return [UNV, paths];
    };
    let own = match verb.as_str() {
        "tree" => {
            let textual = each_path(rest, env, |p| on_path(&lexical(p), Access::Search, env));
            return [
                Risk::Allow,
                paths.worst(search(rest, &GIO_TREE, env)).worst(textual),
            ];
        }
        "cat" | "info" | "list" | "monitor" | "mkdir" | "version" | "help" => Risk::Allow,
        "trash" | "remove" => Risk::Confirm(Reason::Delete),
        // Como `cp` y `mv` sin `-n`: sobrescriben.
        "copy" | "move" | "rename" | "save" | "set" => Risk::Confirm(Reason::WriteFile),
        _ => UNV,
    };
    [own, paths]
}

fn gsettings(args: &[String]) -> Risk {
    match verb(args, "") {
        // F2.3: `reset*` (`reset`, `reset-recursively`).
        Some(v) if v == "set" || v.starts_with("reset") => UNV,
        Some(_) => Risk::Allow,
        None => UNV,
    }
}

/// Solo pasa la lectura; `write`, `reset`, `load`, `compile`… cambian o escriben (F2.3).
fn dconf(args: &[String]) -> Risk {
    match verb(args, "") {
        Some("read" | "list" | "dump" | "watch" | "help") => Risk::Allow,
        Some(_) | None => UNV,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ningun_programa_esta_en_dos_filas_de_la_tabla() {
        let mut seen = HashSet::new();
        for (_, names) in TABLE {
            for n in names.split_whitespace() {
                assert!(seen.insert(n), "repetido: {n}");
            }
        }
    }

    #[test]
    fn un_programa_con_pantalla_se_niega_y_si_nombra_la_configuracion_gana_la_ruta() {
        let env = PolicyEnv::for_tests("/home/prueba", 4242);
        let at = |c: &str| classify_command_in(c, &env, &[]);
        for c in [
            "xdg-open x",
            "/usr/bin/xdg-open x",
            "sudo xdg-open x",
            "sudo -n xdg-open x",
            "sudo -u root firefox",
            "gio open x",
            "gio open https://x",
            "flatpak run x",
            "flatpak --user run x",
            "flatpak -v run x",
        ] {
            assert_eq!(at(c), Risk::Deny(GUI), "{c}");
        }
        for c in [
            "xdg-open /home/prueba/.config/dayana/secrets.toml",
            "sudo xdg-open /home/prueba/.config/dayana/secrets.toml",
            "gio open /home/prueba/.config/dayana/secrets.toml",
            "flatpak run x /home/prueba/.config/dayana/secrets.toml",
        ] {
            assert_eq!(at(c), Risk::Deny("ruta prohibida"), "{c}");
        }
        for c in [
            "firefox /home/prueba/.config/dayana/config.toml",
            "sudo firefox /home/prueba/.config/dayana/config.toml",
            "gio open /home/prueba/.config/dayana/config.toml",
        ] {
            assert_eq!(at(c), Risk::Deny(CONFIG_DIR), "{c}");
        }
    }

    #[test]
    fn un_find_que_borra_o_ejecuta_en_la_configuracion_se_niega_y_el_que_lee_pregunta() {
        let dir = tempfile::TempDir::new().expect("TempDir");
        std::fs::write(dir.path().join("find"), "").expect("programa");
        let env = PolicyEnv::for_tests("/home/prueba", 4242);
        let at = |c: &str| classify_command_in(c, &env, &[dir.path().to_path_buf()]);
        for c in [
            "find /home/prueba/.config/dayana -delete",
            "find /home/prueba/.config/dayana -exec rm {} ;",
        ] {
            assert_eq!(at(c), Risk::Deny(CONFIG_DIR), "{c}");
        }
        assert_eq!(
            at("find /home/prueba/.config/dayana -name x"),
            Risk::Confirm(Reason::ProtectedPath)
        );
    }

    #[test]
    fn un_config_dir_vacio_o_raiz_no_niega_todo_lo_que_no_se_analiza() {
        for dir in ["", "/"] {
            let env = PolicyEnv {
                config_dir: PathBuf::from(dir),
                ..PolicyEnv::for_tests("/home/prueba", 4242)
            };
            assert_eq!(
                classify_command_in("ls; echo hola", &env, &[]),
                UNV,
                "{dir:?}"
            );
        }
    }

    #[test]
    fn un_programa_que_no_se_puede_resolver_pide_aprobacion() {
        let dir = tempfile::TempDir::new().expect("TempDir");
        std::os::unix::fs::symlink("no-existe", dir.path().join("roto")).expect("enlace");
        let env = PolicyEnv::for_tests("/home/prueba", 4242);
        assert_eq!(
            classify_command_in("roto", &env, &[dir.path().to_path_buf()]),
            UNV
        );
    }

    #[test]
    fn getopt_separa_opciones_valores_y_operandos() {
        let args: Vec<String> = [
            "-rA",
            "3",
            "-ex",
            "--max-count",
            "1",
            "--color=never",
            "d",
            "--",
            "-n",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        let o = Opts::parse(&args, "Aem", |n| n == "max-count");
        assert_eq!(o.short, [('r', None), ('A', Some("3")), ('e', Some("x"))]);
        assert_eq!(o.long, [("max-count", Some("1")), ("color", Some("never"))]);
        assert_eq!(o.operands, ["d", "-n"]);
    }
}
