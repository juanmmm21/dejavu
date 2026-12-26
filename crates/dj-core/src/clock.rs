use std::time::Duration;

/// 1 de enero de 2026: lo que ve el programa al empezar, siempre lo mismo.
pub const REALTIME_START: Duration = Duration::from_secs(1_767_225_600);
/// El reloj que no se cambia no empieza en cero: hay programas que restan de él.
pub const MONOTONIC_START: Duration = Duration::from_secs(1000);

/// El tiempo del programa. No corre solo: avanza cuando el programa hace algo, y salta cuando todos duermen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Clock(Duration);

impl Clock {
    /// Desde que empezó la ejecución.
    #[must_use]
    pub fn elapsed(self) -> Duration {
        self.0
    }

    #[must_use]
    pub fn monotonic(self) -> Duration {
        MONOTONIC_START.saturating_add(self.0)
    }

    #[must_use]
    pub fn realtime(self) -> Duration {
        REALTIME_START.saturating_add(self.0)
    }

    pub fn advance(&mut self, by: Duration) {
        self.0 = self.0.saturating_add(by);
    }

    /// Nunca va hacia atrás.
    pub fn advance_to(&mut self, moment: Duration) {
        self.0 = self.0.max(moment);
    }
}
