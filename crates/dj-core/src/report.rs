use serde::{Deserialize, Serialize};
use std::fmt::{self, Display, Formatter};

/// Cómo acabó el programa.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Exited(i32),
    Killed(i32),
    /// Todos los hilos esperan a otro y ningún reloj los va a despertar.
    Deadlock,
    /// Pasó el máximo de pasos: casi siempre, un hilo que da vueltas para siempre.
    TooLong,
}

impl Outcome {
    #[must_use]
    pub fn is_success(self) -> bool {
        self == Self::Exited(0)
    }
}

impl Display for Outcome {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exited(code) => write!(formatter, "exited with code {code}"),
            Self::Killed(signal) => write!(formatter, "killed by signal {signal}"),
            Self::Deadlock => formatter.write_str("deadlock: every thread waits for another"),
            Self::TooLong => formatter.write_str("still running after the maximum number of steps"),
        }
    }
}

/// Lo que cuenta el trazador al terminar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub outcome: Outcome,
    pub fingerprint: u64,
    /// Turnos repartidos.
    pub steps: u64,
    /// Cortes a mitad de cuenta.
    pub cuts: u64,
    pub threads: u64,
    /// Tiempo que ha pasado para el programa.
    pub nanoseconds: u64,
    /// Cortes que cayeron donde no tocaba porque la CPU avisó tarde: esta ejecución no se puede repetir.
    pub missed: u64,
    /// Cortes que quizá cayeron donde no tocaba, porque la CPU pudo contar de más. Casi siempre están bien.
    pub doubtful: u64,
    /// Llamadas al sistema que se negaron porque aún no se saben repetir.
    pub refused: Vec<String>,
    /// Programas que se buscaron donde suelen estar y no aparecieron en la máquina.
    pub absent: Vec<String>,
    /// Qué hizo cada hilo, si se pidió.
    pub log: Vec<String>,
}

/// En vez de unos `Settings`, le pide al trazador que lleve al disco lo que se haya copiado.
pub const FLUSH: &str = "flush";

/// Lo que se le pide al trazador, en su primer argumento.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub seed: u64,
    /// Turnos antes de darlo por colgado.
    pub max_steps: u64,
    /// Procesadores que cree tener el programa. De verdad solo hay uno.
    pub cpus: u32,
    pub log: bool,
    /// Saltos que se dejan sin contar antes de un corte. No cambia lo que hace el programa: con más, tarda más y
    /// es más difícil que el corte se pase.
    pub margin: u64,
    /// Carpeta de la máquina que el programa ve como raíz.
    pub root: String,
    pub directory: String,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
}
