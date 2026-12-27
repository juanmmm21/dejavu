//! Lo que solo se puede saber de un hilo leyendo `/proc`.

use std::io;

/// Señales que, sin nadie que las atienda, no hacen nada: CHLD, CONT, URG y WINCH.
const HARMLESS: u64 = 1 << 16 | 1 << 17 | 1 << 22 | 1 << 27;

/// La letra con la que Linux dice qué hace un hilo. `None` si ya no existe.
pub fn state(tid: i32) -> io::Result<Option<u8>> {
    match std::fs::read(format!("/proc/{tid}/stat")) {
        Ok(text) => Ok(parse_state(&text)),
        Err(error) if is_gone(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_gone(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

/// El nombre va entre paréntesis y puede llevar dentro cualquier cosa, también paréntesis.
fn parse_state(text: &[u8]) -> Option<u8> {
    let end = text.iter().rposition(|byte| *byte == b')')?;
    text.get(end + 2).copied()
}

/// El número que tiene un hilo para el programa, que cuenta los suyos aparte. `None` si ya no existe.
pub fn own_number(tid: i32) -> io::Result<Option<i32>> {
    match std::fs::read_to_string(format!("/proc/{tid}/status")) {
        Ok(text) => Ok(text
            .lines()
            .find_map(|line| line.strip_prefix("NSpid:"))
            .and_then(|numbers| numbers.split_ascii_whitespace().last())
            .and_then(|number| number.parse().ok())),
        Err(error) if is_gone(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Signals {
    own: u64,
    shared: u64,
    blocked: u64,
    ignored: u64,
    caught: u64,
}

impl Signals {
    pub fn of(tid: i32) -> io::Result<Self> {
        match std::fs::read_to_string(format!("/proc/{tid}/status")) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(error) if is_gone(&error) => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    fn parse(text: &str) -> Self {
        let field = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name))
                .and_then(|value| u64::from_str_radix(value.trim(), 16).ok())
                .unwrap_or(0)
        };
        Self {
            own: field("SigPnd:"),
            shared: field("ShdPnd:"),
            blocked: field("SigBlk:"),
            ignored: field("SigIgn:"),
            caught: field("SigCgt:"),
        }
    }

    pub fn catches(self, signal: i32) -> bool {
        self.caught >> (signal - 1) & 1 != 0
    }

    pub fn blocks(self, signal: i32) -> bool {
        self.blocked >> (signal - 1) & 1 != 0
    }

    /// Como si en vez de las suyas tuviera tapadas las de `mask`, que es lo que hacen algunas llamadas mientras esperan.
    pub fn under(self, mask: u64) -> Self {
        Self {
            blocked: mask,
            ..self
        }
    }

    /// Si ya lo han matado y aún no lo sabe.
    pub fn is_doomed(self) -> bool {
        (self.own | self.shared) >> (libc::SIGKILL - 1) & 1 != 0
    }

    /// Si al hilo le espera una señal que lo sacaría de una llamada: suya, y si no del proceso entero.
    pub fn is_due(self) -> (bool, bool) {
        let matters = !self.blocked & (self.caught | !(self.ignored | HARMLESS));
        (self.own & matters != 0, self.shared & matters != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_state_after_any_name() {
        assert_eq!(parse_state(b"12 (sh) S 1 2"), Some(b'S'));
        assert_eq!(parse_state(b"12 (a) R (b) Z 1"), Some(b'Z'));
        assert_eq!(parse_state(b"12 (a)"), None);
        assert_eq!(parse_state(b""), None);
    }

    #[test]
    fn a_dead_child_only_interrupts_whoever_listens() {
        let child = 1_u64 << (libc::SIGCHLD - 1);
        let text = |caught: u64| {
            format!(
                "Name:\tx\nSigPnd:\t0\nShdPnd:\t{child:016x}\nSigBlk:\t0\nSigIgn:\t0\nSigCgt:\t{caught:016x}\n"
            )
        };
        assert_eq!(Signals::parse(&text(0)).is_due(), (false, false));
        let listening = Signals::parse(&text(child));
        assert_eq!(listening.is_due(), (false, true));
        assert!(listening.catches(libc::SIGCHLD));
    }

    #[test]
    fn only_a_kill_dooms() {
        let with = |signal: i32| Signals {
            own: 1 << (signal - 1),
            ..Signals::default()
        };
        assert!(with(libc::SIGKILL).is_doomed());
        assert!(!with(libc::SIGTERM).is_doomed());
    }

    #[test]
    fn a_blocked_signal_interrupts_nobody() {
        let signals = Signals {
            own: 1 << 14,
            blocked: 1 << 14,
            ..Signals::default()
        };
        assert_eq!(signals.is_due(), (false, false));
    }
}
