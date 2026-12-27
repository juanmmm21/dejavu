use crate::{Reason, Slice, ThreadId};
use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};

/// Algo que hizo un hilo, o que le pasó, en uno de sus turnos.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    /// Perdió la CPU a media cuenta.
    Cut {
        address: u64,
        rax: u64,
        slice: Option<Slice>,
        reason: Reason,
    },
    Call {
        name: String,
        arguments: [u64; 4],
        result: i64,
    },
    /// Pidió acabar, él o su proceso entero.
    Exit {
        name: String,
        code: u64,
    },
    Create(ThreadId),
    Signal {
        number: i32,
        address: u64,
    },
    /// Leyó el contador de ciclos.
    Cycles(u64),
}

/// Como sale en el registro.
impl Display for Act {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cut {
                address,
                rax,
                slice,
                reason,
            } => write!(
                formatter,
                "cut at {address:#x}, {reason:?} after {slice:?}, rax = {rax:#x}"
            ),
            Self::Call {
                name,
                arguments: [one, two, three, four],
                result,
            } => write!(
                formatter,
                "{name}({one:#x}, {two:#x}, {three:#x}, {four:#x}) = {result}"
            ),
            Self::Exit { name, code } => write!(formatter, "{name}({code})"),
            Self::Create(id) => write!(formatter, "creates thread {id}"),
            Self::Signal { number, address } => {
                write!(formatter, "signal {number} at {address:#x}")
            }
            Self::Cycles(now) => write!(formatter, "rdtsc = {now}"),
        }
    }
}

/// Código de un fichero puesto en la memoria de un proceso.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Module {
    pub path: String,
    pub start: u64,
    pub end: u64,
    /// Por dónde del fichero empieza.
    pub offset: u64,
}

/// El punto del programa en el que está parado un hilo: lo justo para sacar fuera de la máquina, donde están los
/// símbolos, en qué línea y quién la llamó.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Place {
    pub instruction: u64,
    pub stack_pointer: u64,
    pub base_pointer: u64,
    /// Lo que hay en la pila desde `stack_pointer`, quizá no entera.
    #[serde(with = "hexadecimal")]
    pub stack: Vec<u8>,
    /// Cuál de [`Trace::modules`] tenía su proceso.
    pub modules: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stance {
    /// En su código.
    Running,
    /// A punto de hacer esta llamada al sistema.
    Asking(String),
    /// Esperando en ella.
    Waiting(String),
}

/// Cómo está un hilo entre dos turnos.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sight {
    pub thread: ThreadId,
    /// El primer hilo de su proceso.
    pub process: ThreadId,
    /// El último turno que tuvo; cero, ninguno.
    pub ran: u64,
    pub stance: Stance,
    pub place: Place,
}

/// Una instrucción por la que ha pasado un hilo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visit {
    pub address: u64,
    pub times: u64,
}

/// Por dónde ha ido un hilo en un turno.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Path {
    /// Cada instrucción una vez, por orden de la primera.
    pub visits: Vec<Visit>,
    /// Si están todas: seguirlas una a una es lento, y a partir de cierto punto se deja.
    pub whole: bool,
    /// Cuál de [`Trace::modules`] tenía su proceso.
    pub modules: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub step: u64,
    pub thread: ThreadId,
    pub acts: Vec<Act>,
    /// Nada si en este turno no ha corrido su código.
    pub path: Option<Path>,
    /// Cómo quedó. Nada si acabó.
    pub after: Option<Sight>,
}

/// Lo que se vio de cerca de una ejecución, desde un paso.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    /// Los distintos repartos de código que ha habido en memoria.
    pub modules: Vec<Vec<Module>>,
    /// Todos los hilos, al empezar a mirar.
    pub before: Vec<Sight>,
    /// Los primeros turnos desde ahí.
    pub turns: Vec<Turn>,
    /// Los que explican el final: todos si se quedaron esperando, o el que recibió la señal que lo mató.
    pub ending: Vec<Sight>,
}

/// Una lista de números en JSON ocupa el doble.
mod hexadecimal {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};
    use std::fmt::Write;

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        let mut text = String::with_capacity(2 * bytes.len());
        for byte in bytes {
            write!(text, "{byte:02x}").map_err(serde::ser::Error::custom)?;
        }
        serializer.serialize_str(&text)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        let digit = |byte: u8| {
            char::from(byte)
                .to_digit(16)
                .ok_or_else(|| D::Error::custom("not a hexadecimal digit"))
        };
        let (pairs, rest) = text.as_bytes().as_chunks::<2>();
        if !rest.is_empty() {
            return Err(D::Error::custom("half a byte is missing"));
        }
        pairs
            .iter()
            .map(|[high, low]| Ok((digit(*high)? << 4 | digit(*low)?) as u8))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_place_survives_the_trip() {
        let place = Place {
            instruction: 1,
            stack_pointer: 2,
            base_pointer: 3,
            stack: (0..=255).collect(),
            modules: 0,
        };
        let text = serde_json::to_string(&place).unwrap();
        assert!(text.contains("00010203"), "{text}");
        assert_eq!(serde_json::from_str::<Place>(&text).unwrap(), place);
        for broken in [
            text.replace("fdfeff", "fdfef"),
            text.replace("fdfeff", "fdfefg"),
        ] {
            assert!(serde_json::from_str::<Place>(&broken).is_err());
        }
    }

    #[test]
    fn acts_read_like_the_log() {
        let call = Act::Call {
            name: "flock".to_owned(),
            arguments: [4, 6, 0, 0],
            result: -11,
        };
        assert_eq!(call.to_string(), "flock(0x4, 0x6, 0x0, 0x0) = -11");
        assert_eq!(Act::Create(3).to_string(), "creates thread 3");
    }
}
