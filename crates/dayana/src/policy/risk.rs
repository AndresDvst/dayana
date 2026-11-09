//! Riesgo de cada acción (RF-05). `classify` es pura y se calcula siempre sobre la `Action` ya analizada.

use crate::tools::{
    Action, CalendarAction, ClaudeAction, DesktopAction, FsAction, NoteAction, SystemAction,
};
use std::path::PathBuf;

/// Motivo por el que una acción pide aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Sudo,
    Install,
    Delete,
    WriteFile,
    GitForge,
    Power,
    ProtectedPath,
    External,
    UnverifiedCommand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Allow,
    Confirm(Reason),
    /// Prohibida siempre; el texto se le muestra al modelo.
    Deny(&'static str),
}

impl Risk {
    /// El más grave de dos riesgos: Deny > Sudo > Install > Delete > WriteFile > GitForge >
    /// Power > ProtectedPath > External > UnverifiedCommand > Allow. En empate devuelve `self`.
    pub fn worst(self, other: Risk) -> Risk {
        if other.severity() > self.severity() {
            other
        } else {
            self
        }
    }

    /// Mayor es más grave. Sin comodín: un `Reason` nuevo no compila sin colocarlo en el orden.
    fn severity(self) -> u8 {
        match self {
            Risk::Allow => 0,
            Risk::Confirm(Reason::UnverifiedCommand) => 1,
            Risk::Confirm(Reason::External) => 2,
            Risk::Confirm(Reason::ProtectedPath) => 3,
            Risk::Confirm(Reason::Power) => 4,
            Risk::Confirm(Reason::GitForge) => 5,
            Risk::Confirm(Reason::WriteFile) => 6,
            Risk::Confirm(Reason::Delete) => 7,
            Risk::Confirm(Reason::Install) => 8,
            Risk::Confirm(Reason::Sudo) => 9,
            Risk::Deny(_) => 10,
        }
    }
}

/// Entorno del que depende la clasificación.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyEnv {
    pub home: PathBuf,
    pub uid: u32,
    pub daemon_pid: u32,
    /// La conversación ya contiene texto ajeno (resultado de herramientas), ADR-18.
    pub tainted: bool,
}

/// `match` exhaustivo, sin `_ =>`: una variante nueva de `Action` no compila sin clasificarla.
pub fn classify(a: &Action, env: &PolicyEnv) -> Risk {
    // Con texto ajeno en la conversación, estas acciones pueden sacar datos o cumplir órdenes dictadas
    // por él (CC-09.1, ADR-18); sin ese texto, lo pidió el usuario.
    let external = if env.tainted {
        Risk::Confirm(Reason::External)
    } else {
        Risk::Allow
    };
    match a {
        // shortcut: todo comando pide aprobación (falla cerrado), hasta la lista negra de F2-U06
        Action::Command(_) => Risk::Confirm(Reason::UnverifiedCommand),
        Action::Fs(f) => match f {
            FsAction::Write { .. } => Risk::Confirm(Reason::WriteFile),
            FsAction::Trash { .. } => Risk::Confirm(Reason::Delete),
            // `mkdir/move/copy` nunca sobrescriben (§7).
            // shortcut: sin rutas protegidas hasta F2-U02 (paths.rs); copy/move mirarán también el origen
            FsAction::Search { .. }
            | FsAction::Read { .. }
            | FsAction::List { .. }
            | FsAction::Mkdir { .. }
            | FsAction::Move { .. }
            | FsAction::Copy { .. } => Risk::Allow,
        },
        Action::Desktop(d) => match d {
            // Un texto inyectado como `curl …|sh` acabaría pegado en una terminal.
            DesktopAction::OpenUrl { .. }
            | DesktopAction::WebSearch { .. }
            | DesktopAction::ClipboardWrite { .. } => external,
            DesktopAction::Wallpaper { .. }
            | DesktopAction::MediaPlay
            | DesktopAction::MediaPause
            | DesktopAction::MediaNext
            | DesktopAction::MediaPrev
            | DesktopAction::MediaStatus
            | DesktopAction::OpenApp { .. }
            | DesktopAction::CloseApp { .. }
            | DesktopAction::ListApps
            | DesktopAction::ClipboardRead
            | DesktopAction::Screenshot => Risk::Allow,
        },
        Action::System(s) => match s {
            SystemAction::Poweroff | SystemAction::Reboot | SystemAction::Logout => {
                Risk::Confirm(Reason::Power)
            }
            // Falla cerrado: 0 es el propio grupo y, como `pid_t`, más de `i32::MAX` es negativo
            // (-1 son todos los procesos).
            SystemAction::ProcessKill { pid }
                if *pid <= 1 || *pid == env.daemon_pid || *pid > i32::MAX as u32 =>
            {
                Risk::Deny("proceso protegido")
            }
            // shortcut: el uid propio, los antecesores del demonio y la lista D-3 se validan al ejecutar con pidfd, en F2-U15
            SystemAction::ProcessKill { .. } => Risk::Allow,
            // Bloquear y suspender no piden aprobación por decisión del usuario.
            SystemAction::VolumeUp
            | SystemAction::VolumeDown
            | SystemAction::VolumeSet { .. }
            | SystemAction::Mute
            | SystemAction::MicMute
            | SystemAction::MicUnmute
            | SystemAction::WifiList
            | SystemAction::WifiConnect { .. }
            | SystemAction::WifiOn
            | SystemAction::WifiOff
            | SystemAction::BtList
            | SystemAction::BtConnect { .. }
            | SystemAction::BtDisconnect { .. }
            | SystemAction::Lock
            | SystemAction::Suspend
            | SystemAction::ProcessList
            | SystemAction::Battery => Risk::Allow,
        },
        Action::ClaudeCode(c) => match c {
            // Un repositorio traído con `git pull` puede tener hooks que Claude Code ejecuta al abrirse.
            ClaudeAction::New { .. }
            | ClaudeAction::Continue { .. }
            | ClaudeAction::Resume { .. } => external,
            ClaudeAction::ListSessions => Risk::Allow,
        },
        Action::Notes(n) => match n {
            // `about_user` lo declara el modelo, y un recordatorio se lee en voz alta.
            NoteAction::Add { .. } => external,
            NoteAction::List | NoteAction::Search { .. } => Risk::Allow,
        },
        Action::Calendar(c) => match c {
            CalendarAction::Today | CalendarAction::Range { .. } => Risk::Allow,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// De más a menos grave. `slot` está ligada a un `match` sin `_ =>`.
    const ORDER: [Risk; 11] = [
        Risk::Deny("x"),
        Risk::Confirm(Reason::Sudo),
        Risk::Confirm(Reason::Install),
        Risk::Confirm(Reason::Delete),
        Risk::Confirm(Reason::WriteFile),
        Risk::Confirm(Reason::GitForge),
        Risk::Confirm(Reason::Power),
        Risk::Confirm(Reason::ProtectedPath),
        Risk::Confirm(Reason::External),
        Risk::Confirm(Reason::UnverifiedCommand),
        Risk::Allow,
    ];

    fn slot(r: Risk) -> usize {
        match r {
            Risk::Deny(_) => 0,
            Risk::Confirm(Reason::Sudo) => 1,
            Risk::Confirm(Reason::Install) => 2,
            Risk::Confirm(Reason::Delete) => 3,
            Risk::Confirm(Reason::WriteFile) => 4,
            Risk::Confirm(Reason::GitForge) => 5,
            Risk::Confirm(Reason::Power) => 6,
            Risk::Confirm(Reason::ProtectedPath) => 7,
            Risk::Confirm(Reason::External) => 8,
            Risk::Confirm(Reason::UnverifiedCommand) => 9,
            Risk::Allow => 10,
        }
    }

    #[test]
    fn el_orden_esta_completo() {
        for (i, r) in ORDER.iter().enumerate() {
            assert_eq!(slot(*r), i);
        }
    }

    #[test]
    fn worst_cumple_el_orden_en_todos_los_pares() {
        for (i, a) in ORDER.iter().enumerate() {
            for (j, b) in ORDER.iter().enumerate() {
                let w = a.worst(*b);
                assert_eq!(slot(w), i.min(j), "{a:?} con {b:?}");
                assert_eq!(slot(b.worst(*a)), i.min(j), "conmutativa: {a:?} con {b:?}");
            }
        }
    }

    #[test]
    fn worst_con_dos_deny_devuelve_uno_de_los_dos() {
        let (a, b) = (Risk::Deny("a"), Risk::Deny("b"));
        assert!([a, b].contains(&a.worst(b)));
    }
}
