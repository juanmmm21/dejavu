//! Lo justo para saber qué va a hacer la siguiente instrucción.

/// La instrucción más larga ocupa 15 bytes.
pub const LONGEST: usize = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Syscall,
    /// La que cuenta el contador, salte o no.
    ConditionalBranch,
    /// Leer el contador de ciclos; con el número de procesador si es `true`.
    ReadCycles(bool),
    /// Lo que se pone en los bucles que esperan a otro hilo sin soltar la CPU.
    Pause,
    Other,
}

#[must_use]
pub fn kind(code: &[u8]) -> Kind {
    let start = code.iter().take_while(|byte| is_prefix(**byte)).count();
    match code[start..] {
        [0x0f, 0x05, ..] => Kind::Syscall,
        [0x0f, 0x31, ..] => Kind::ReadCycles(false),
        [0x0f, 0x01, 0xf9, ..] => Kind::ReadCycles(true),
        [0x90, ..] if code[..start].contains(&0xf3) => Kind::Pause,
        [0x70..=0x7f | 0xe0..=0xe3, ..] | [0x0f, 0x80..=0x8f, ..] => Kind::ConditionalBranch,
        _ => Kind::Other,
    }
}

fn is_prefix(byte: u8) -> bool {
    matches!(byte, 0x26 | 0x2e | 0x36 | 0x3e | 0x40..=0x4f | 0x64..=0x67 | 0xf0 | 0xf2 | 0xf3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_what_matters() {
        for (code, expected) in [
            (&[0x0f, 0x05][..], Kind::Syscall),
            (&[0x74, 0x10], Kind::ConditionalBranch),
            (&[0x0f, 0x84, 0, 0, 0, 0], Kind::ConditionalBranch),
            (&[0x3e, 0x75, 0x10], Kind::ConditionalBranch),
            (&[0xe3, 0x02], Kind::ConditionalBranch),
            (&[0xeb, 0x10], Kind::Other),
            (&[0xe8, 0, 0, 0, 0], Kind::Other),
            (&[0x0f, 0x31], Kind::ReadCycles(false)),
            (&[0x0f, 0x01, 0xf9], Kind::ReadCycles(true)),
            (&[0xf0, 0x48, 0x0f, 0xb1, 0x0f], Kind::Other),
            (&[0xf3, 0x90], Kind::Pause),
            (&[0x90], Kind::Other),
            (&[0x48], Kind::Other),
            (&[], Kind::Other),
        ] {
            assert_eq!(kind(code), expected, "{code:x?}");
        }
    }
}
