use super::rules::sudo_command;
use super::search::{AG_ACK, DIFF, DU, GREP, LS, RG, RGREP, Search, TREE};
use dayana_common::config::{App, AppsOff};

// ---- Programas por categoría (F2.3) ----
// Las listas son palabras separadas por espacios, como en la tabla de F2.3; se comparan enteras
// (`listed`), salvo los prefijos documentados.

pub(super) const DAYANA: &str = "dayana dayana-ui dayana-stt";
pub(super) const ESCALATE: &str = "su pkexec doas run0 sudoedit";
/// Las señales van por `system.process_kill`, que protege la lista D-3. `skill`, `snice` y `pidwait`
/// son los de procps (G2 de U06a); `killall5` señala a todos los procesos (SF, retoque de U06a).
pub(super) const KILL: &str = "kill pkill killall killall5 xkill skill snice pidwait";
/// Intérpretes y envoltorios (F2.3), programas que ejecutan código (CC-09.5) y volcados del entorno
/// o desenganche del grupo (SEC M-1/M-2 de U03 y M1 de U05a). `tclsh*`, `vim*` y `emacs*` van
/// por prefijo.
pub(super) const RUNNERS: &str = "sh bash dash zsh fish ksh env xargs nohup setsid timeout nice ionice stdbuf \
    chrt taskset flock watch script expect busybox deno bun awk gawk mawk make \
    vi nvim ex ed nano gdb strace ltrace valgrind sqlite3 psql mysql openssl docker podman \
    printenv export set declare disown";
/// Fuera de F2.3: más shells, envoltorios que ejecutan el programa que reciben, compiladores, los
/// proxies de `rustup` (`rustc` → `rustup`) y, de la G2 de U06a, los alias de vim, el cambio de grupo,
/// los ejecutores de paquetes, los agentes de IA y otros que ejecutan o cargan código (`ldd`, `gs`, el
/// `rename` de perl) o cambian el sistema (`mount`). De la ronda 2: `sensible-editor` (pasa sus
/// argumentos al editor), `git-shell`, más lenguajes y depuradores, `just`, `bazel` y los de
/// moreutils que ejecutan órdenes (`pee`, `ifne`, `vipe`). De la G2 de F2: `gjs` (JavaScript de GNOME).
pub(super) const RUNNERS_EXTRA: &str = "csh tcsh mksh ash yash time command builtin exec eval source . \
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
pub(super) const RUNNER_PREFIXES: &str = "python perl ruby node lua php tclsh wish vim emacs gcc g++ clang cpp \
    x86_64-linux-gnu- gnome-shell mutter gnome-session";
/// Lanzan fuera del árbol de procesos del ejecutor (F2.3).
pub(super) const LAUNCHERS: &str = "systemd-run at batch crontab tmux screen";
/// Fuera de F2.3: otros multiplexores y los que escriben teclas en otra ventana.
pub(super) const LAUNCHERS_EXTRA: &str = "zellij byobu dtach abduco xdotool ydotool wtype dotool";
/// Abridores, editores con ventana, navegadores (sacan datos por la URL, como `open_url`) y
/// terminales: `run_command` no tiene pantalla, así que se niegan con el camino bueno (ADR-39).
pub(super) const GUI_PROGRAMS: &str = "xdg-open gtk-launch gtk4-launch gapplication dex xdg-email run-mailcap \
    see mimeopen nautilus code gnome-text-editor gedit x-www-browser www-browser sensible-browser \
    firefox firefox-esr chromium google-chrome microsoft-edge microsoft-edge-stable gnome-terminal \
    kgx x-terminal-emulator xdg-terminal-exec ptyxis xterm konsole alacritty kitty foot wezterm \
    tilix terminator xfce4-terminal mate-terminal lxterminal urxvt rxvt st chromium-browser \
    google-chrome-stable brave-browser epiphany gvfs-open gnome-open exo-open kde-open \
    gnome-console nemo thunar dolphin eog evince vlc libreoffice";
/// Motivo del `Deny` de `GUI_PROGRAMS`, `gio open`/`launch` y `flatpak run` (ADR-39).
pub(super) const GUI: &str = "run_command no tiene pantalla: usa desktop open_path (carpetas y archivos), \
    open_app (apps), open_url (webs) o claude_code (terminal con Claude)";
/// Red (F2.3), DNS (CC-09.5) y, de la G2 de U06a, `ssh-keyscan nmap yt-dlp lynx resolvectl` y los
/// de la ronda 2 (`ssh-copy-id`, `tailscale`, `rclone`…).
pub(super) const NETWORK: &str = "curl wget nc ncat netcat socat ssh scp sftp rsync ftp telnet \
    ping dig host nslookup whois traceroute tracepath mtr getent ssh-keyscan nmap yt-dlp lynx \
    resolvectl ssh-copy-id tailscale rclone lftp aria2c sshfs mosh";
/// D-Bus y llaveros (F2.3); `gsettings` y `dconf` tienen su regla.
pub(super) const KEYRING: &str = "gdbus busctl dbus-send qdbus secret-tool";
/// Fuera de F2.3: espiar o cambiar el bus de sesión, otros llaveros, ajustes de las aplicaciones por
/// defecto y, de la G2 de U06a, credenciales de nube, claves SSH, `nmcli` (muestra las de Wi-Fi) y
/// `systemd-analyze` (`dump` vuelca el `Environment=` de las unidades; otras órdenes cambian el gestor).
pub(super) const KEYRING_EXTRA: &str = "dbus-monitor dbus-update-activation-environment gpg gpg2 pass keyctl \
    kwallet-query xdg-settings xdg-mime gcloud ssh-keygen ssh-add nmcli systemd-analyze";
/// Lectores puros: sus rutas se miran como lectura, así que leer `.bashrc` es libre.
pub(super) const READERS: &str = "cat head tail wc stat file od strings nl tac cut comm cmp md5sum sha1sum \
    sha256sum sha512sum b2sum cksum base64 readlink realpath basename dirname echo printf";
pub(super) const DELETE: &str =
    "rm rmdir unlink shred truncate wipe srm trash-put trash-rm trash-empty";
/// Sustituyen el original por el comprimido (o al revés): lo borran (G2 de U06a).
pub(super) const COMPRESS: &str =
    "gzip gunzip xz unxz bzip2 bunzip2 lzma unlzma compress uncompress";
pub(super) const WRITE: &str =
    "tee dd ln install patch chmod chown chgrp chattr setfacl unzip zip 7z";
/// Extractores y programas que escriben o rompen archivos (G2 de U06a); `sponge` escribe lo que lee.
pub(super) const WRITE_EXTRA: &str = "7za 7zr cpio ar pax unrar dpkg-deb ffmpeg fallocate \
    desktop-file-install xdg-desktop-menu xdg-desktop-icon sponge";
/// Opciones de `tar` (y `cpio`) que ejecutan un programa (CC-09.5), más `zip --unzip-command` (SEC
/// M-F); `-I`, `-F` y `-TT` son las cortas.
pub(super) const TAR_RUNS: &str = "to-command use-compress-program checkpoint-action info-script \
    new-volume-script rsh-command unzip-command";
pub(super) const POWER: &str = "shutdown poweroff reboot halt init telinit gnome-session-quit";
/// Gestores de paquetes (F2.3): todo es `Install` salvo la lectura.
pub(super) const INSTALL: &str =
    "apt apt-get aptitude pip pip3 pipx pnpm yarn gem rustup gnome-extensions";
/// En `cargo`, `npm` y `uv`, lo que no instala ejecuta código del proyecto (F2.3); igual en `poetry`
/// y `conda` (G2 de U06a, ronda 2).
pub(super) const CODE_INSTALL: &str = "cargo npm uv poetry conda";
/// Además de `systemctl` y `loginctl` (F2.3), los que leen con `status`/`show` y cambian el sistema
/// con el resto (G2 de U06a).
pub(super) const SERVICES: &str = "systemctl loginctl timedatectl hostnamectl localectl udisksctl";

/// Categoría de un programa: cada una tiene su regla en `rule`, con un `match` sin comodín.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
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
    /// `snap run` lanza un programa como `flatpak run` (G2 de AR-11b); el resto, como un gestor.
    Snap,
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
pub(super) const TABLE: &[(Kind, &str)] = &[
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
    (Kind::Snap, "snap"),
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
pub(super) const INSTALL_READ: &str = "list show search policy info";
pub(super) const DPKG_READ: &str = "-l -L -s -S --list --listfiles --status --search";
pub(super) const CODE_INSTALL_VERBS: &str = "install i add ci";
/// `find` que ejecuta o escribe (F2.3); `-fprint*` va aparte, como prefijo.
pub(super) const FIND_RUNS: &str = "-exec -execdir -ok -okdir -fls";
/// `gh`/`glab <grupo> <verbo>` que solo leen (F2.3).
pub(super) const FORGE_READ: &str = "list view status diff checks";
/// Grupos de `gh`/`glab` que tocan el token (§0.3 A), las variables y secretos de CI o las claves (R M3).
pub(super) const FORGE_SECRETS: &str =
    "auth config variable secret token ssh-key deploy-key gpg-key";
/// Opciones sin valor que pueden ir antes del verbo de `systemctl`/`loginctl`.
pub(super) const SERVICE_FLAGS: &str =
    "--user --system --no-pager --all -a --full -l --quiet -q --failed --no-legend --plain";
pub(super) const SERVICE_POWER: &str = "poweroff reboot halt kexec soft-reboot";
/// Patrones de F2.3: `loginctl terminate-*` y `kill-*`.
pub(super) const SERVICE_POWER_PREFIXES: &str = "terminate- kill-";
/// Por decisión del usuario, suspender y bloquear no piden aprobación.
pub(super) const SERVICE_ALLOW: &str = "suspend lock-session";
pub(super) const SERVICE_READ: &str = "status show cat";
/// Patrones de F2.3: `list-*` e `is-*`.
pub(super) const SERVICE_READ_PREFIXES: &str = "list- is-";
/// Opciones largas de `journalctl` que borran o rotan el diario (F2.3).
pub(super) const JOURNAL_DELETE: &str = "vacuum-size vacuum-time vacuum-files rotate flush";
/// Opciones de `sudo` que llevan valor (si no va pegado, es la palabra siguiente). `-c` es
/// `--login-class` (sudo(8) de sudo 1.9.16).
pub(super) const SUDO_SHORT_VALUE: &str = "aCcDgpRrTtUu";
pub(super) const SUDO_LONG_VALUE: &str = "auth-type close-from chdir group host login-class prompt chroot \
    role type command-timeout other-user user";
/// Con `sudo` piden la ventana sudo aunque solos den `UnverifiedCommand`: lo dan solo porque cambian
/// el sistema, y el cambio se ve entero en el argv (RF-05.5; decisión «`sudo` en 3b: falla cerrado»
/// de la G2 de U06a). Cualquier otro tramo interior sin verificar se niega. `nmcli` no: puede mostrar
/// las claves de Wi-Fi y no necesita `sudo` (ajuste de 3c).
pub(super) const SUDO_STATE: &str = "systemctl timedatectl hostnamectl localectl mount umount";
pub(super) const SUDO_ONLY: &str = "con sudo, solo programas concretos";
/// La contraseña nunca pasa por el modelo (RF-05.5): la pide el diálogo del sistema.
pub(super) const SUDO_PASSWORD: &str = "la contraseña de sudo no pasa por Dayana";
/// U06b no podría esperar al proceso ni cortarlo con el tiempo límite (ajustes de 3c).
pub(super) const SUDO_BACKGROUND: &str = "sudo -b deja el proceso fuera del tiempo límite";
/// Las rutas se resolvieron contra `home` (ajustes de 3c).
pub(super) const SUDO_CHDIR: &str = "sudo -D cambia la carpeta contra la que se miraron las rutas";
/// El programa y sus rutas serían los de otra raíz, no los del `PATH` fijo (ajustes de 3c).
pub(super) const SUDO_CHROOT: &str = "sudo -R ejecuta programas de otra raíz";
/// Opciones de `sudo` que se niegan siempre: letra, larga y motivo. Se miran antes que las que llevan
/// valor, así que `-D` y `-R` se niegan aunque estén también en `SUDO_SHORT_VALUE`.
pub(super) const SUDO_DENIED: [(char, &str, &str); 8] = [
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
pub(super) const SUDO_ALONE: &str = "manda el sudo solo, sin ;, && ni $(…)";
/// Un `sudo` o una escalada dada por ruta (`./sudo`) no es el `/usr/bin/sudo` que resuelve y protege
/// U06b: podría ser otro binario con ese nombre (SEC ALTO-2 de U06a).
pub(super) const SUDO_BY_PATH: &str = "escribe sudo sin ruta";
/// `bash -c` expande un comodín o una llave en el programa, o `~usuario`/`~+`/`~-` en cualquier
/// palabra, a algo distinto de lo clasificado (SF H1 de U06a); U06b ejecuta el resto con `bash -f +B`.
pub(super) const GLOB_PROG: &str = "sin comodines ni ~usuario en el programa";

/// Caracteres que `bash -c` expande como comodín o lista en el nombre del programa.
pub(super) const GLOB_CHARS: [char; 6] = ['*', '?', '[', ']', '{', '}'];

/// `word` es una de las palabras de `list`.
pub(super) fn listed(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|w| w == word)
}

/// `word` empieza por una de las palabras de `list`.
pub(super) fn prefixed(list: &str, word: &str) -> bool {
    list.split_whitespace().any(|p| word.starts_with(p))
}

/// El nombre base de una palabra (`/usr/bin/su` → `su`); sin `/`, ella misma.
pub(super) fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// Una palabra `~x` que no es `~` ni empieza por `~/`: bash la expande a `~usuario`, `~+` o `~-`.
pub(super) fn bad_tilde(word: &str) -> bool {
    word.starts_with('~') && word != "~" && !word.starts_with("~/")
}

// ---- Programas de las apps de Ajustes → Apps (ADR-43) ----

/// Los programas de `run_command` que hacen lo mismo que una app; apagada, se niegan. Terminal es
/// todo `run_command` y Meet solo va por D-Bus: no tienen programa (lo vigila una prueba).
pub(super) const PROGRAM_APPS: &[(App, &str)] = &[
    (
        App::Music,
        "playerctl mpc cmus-remote spotify mpv vlc rhythmbox audacious clementine strawberry lollypop \
         cvlc mplayer ffplay cmus mocp ncmpcpp totem celluloid spotify-launcher",
    ),
    (App::Apps, "gtk-launch"),
    (
        App::WifiBluetooth,
        "nmcli nmtui bluetoothctl rfkill iw iwctl wpa_cli hcitool btmgmt",
    ),
    (App::ClaudeCode, "claude"),
    (
        App::Screen,
        "gnome-screenshot scrot import grim spectacle flameshot",
    ),
    // Thunderbird y Evolution son correo y calendario: están en las dos y basta con una apagada.
    (
        App::Calendar,
        "gcalcli khal gnome-calendar thunderbird evolution korganizer calcurse",
    ),
    (App::Github, "gh"),
    (App::Gitlab, "glab"),
    (
        App::Gmail,
        "mutt neomutt msmtp mailx sendmail mail s-nail swaks xdg-email thunderbird evolution \
         geary claws-mail alpine ssmtp sendemail",
    ),
    (App::Drive, "rclone gdrive"),
];

/// Envoltorios que ejecutan el programa que les sigue tras sus opciones; `program_app` mira a través.
// shortcut: `ionice -c 2`, `chrt -r 10`, `taskset 0x3`, `systemd-run --unit x` y `flatpak-spawn
// --host` llevan valores que no son cifras o un nombre por delante (`taskset -c 0 mpv` sí, `chrt -r 10
// mpv` también, pero `systemd-run -p X=y`, `ionice -c idle` o `taskset f mpv` no): saltarlos a ciegas
// podría tomar un valor por el programa; siguen en Confirm/UNV por `RUNNERS`/`LAUNCHERS` (R-66). Si la
// G3 los ve, añadir un salto de opciones con valor por envoltorio.
const APP_WRAPPERS: &str = "env nohup timeout nice command exec time setsid stdbuf";

/// ¿Es `word` (por su `base`, `/usr/bin/gh` → `gh`) programa de alguna app de la tabla?
fn is_program(word: &str) -> bool {
    PROGRAM_APPS
        .iter()
        .any(|(_, list)| listed(list, base(word)))
}

/// ¿Es `word` (por su `base`) programa de una app apagada en `off`?
pub(crate) fn word_off(word: &str, off: AppsOff) -> bool {
    PROGRAM_APPS
        .iter()
        .any(|(app, list)| off.is_off(*app) && listed(list, base(word)))
}

/// `NOMBRE=valor`: una asignación de variable delante de la orden (o tras `env`).
fn assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// La app del programa de un tramo, por su nombre escrito. Mira a través de las asignaciones
/// delanteras, de `sudo` (con sus opciones) y de `APP_WRAPPERS`, saltando sus opciones (`-…`) y los
/// valores que empiezan por cifra (`timeout 5`, `nice -n 5`).
// shortcut: no resuelve enlaces ni sigue a `bash -c`, `xargs` o un valor de opción que no sea una cifra
// (`timeout -s KILL 5 gh`): esos siguen en Confirm (R-66); si hace falta, mirar también `kinds()`.
pub(super) fn program_off(argv: &[String], off: AppsOff) -> bool {
    let mut i = 0;
    let mut wrapped = false;
    loop {
        let Some(word) = argv.get(i) else {
            return false;
        };
        let skip = assignment(word)
            || (wrapped
                && (word.starts_with('-') || word.starts_with(|c: char| c.is_ascii_digit())));
        if skip {
            i += 1;
            continue;
        }
        if is_program(word) {
            return word_off(word, off);
        }
        if base(word) == "sudo" {
            // Un `sudo` con una opción prohibida ya da `Deny` en `rules::sudo`: no hay app que mirar.
            match argv.get(i + 1..).map(sudo_command) {
                Some(Ok(n)) => i += 1 + n,
                _ => return false,
            }
            wrapped = false;
        } else if listed(APP_WRAPPERS, base(word)) {
            i += 1;
            wrapped = true;
        } else {
            return false;
        }
    }
}
