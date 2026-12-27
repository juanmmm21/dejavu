use std::time::Duration;

/// 1 de enero de 2026: el día en que cree estar el programa si no se pide otro.
pub const REALTIME_START: Duration = Duration::from_secs(1_767_225_600);
/// El reloj que no se cambia no empieza en cero: hay programas que restan de él.
pub const MONOTONIC_START: Duration = Duration::from_secs(1000);

/// El tiempo del programa. No corre solo: avanza cuando el programa hace algo, y salta cuando todos duermen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    /// La fecha al empezar.
    start: Duration,
    elapsed: Duration,
}

impl Default for Clock {
    fn default() -> Self {
        Self::starting(REALTIME_START)
    }
}

impl Clock {
    #[must_use]
    pub fn starting(start: Duration) -> Self {
        Self {
            start,
            elapsed: Duration::ZERO,
        }
    }

    /// Un momento de los relojes del programa, contado desde que empezó.
    #[must_use]
    pub fn since_start(self, moment: Duration, realtime: bool) -> Duration {
        let start = if realtime {
            self.start
        } else {
            MONOTONIC_START
        };
        moment.saturating_sub(start)
    }

    /// Desde que empezó la ejecución.
    #[must_use]
    pub fn elapsed(self) -> Duration {
        self.elapsed
    }

    #[must_use]
    pub fn monotonic(self) -> Duration {
        MONOTONIC_START.saturating_add(self.elapsed)
    }

    #[must_use]
    pub fn realtime(self) -> Duration {
        self.start.saturating_add(self.elapsed)
    }

    pub fn advance(&mut self, by: Duration) {
        self.elapsed = self.elapsed.saturating_add(by);
    }

    /// Nunca va hacia atrás.
    pub fn advance_to(&mut self, moment: Duration) {
        self.elapsed = self.elapsed.max(moment);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_moments_from_the_start() {
        let minute = Duration::from_secs(60);
        for start in [REALTIME_START, REALTIME_START * 2] {
            let mut clock = Clock::starting(start);
            clock.advance(minute);
            assert_eq!(clock.realtime(), start + minute);
            assert_eq!(clock.monotonic(), MONOTONIC_START + minute);
            assert_eq!(clock.since_start(clock.realtime(), true), minute);
            assert_eq!(clock.since_start(clock.monotonic(), false), minute);
            assert_eq!(clock.since_start(Duration::ZERO, true), Duration::ZERO);
        }
    }
}
