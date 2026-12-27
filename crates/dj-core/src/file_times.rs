use std::time::Duration;

/// Año 2200. El kernel no deja poner el reloj mucho más allá, y ningún programa pone fechas así a sus ficheros.
const ERA: Duration = Duration::from_secs(7_258_118_400);
/// Hueco para cada momento: de sobra para lo que tarde de verdad el kernel en hacer lo que se le pide.
const SLOT: Duration = Duration::from_secs(100);
/// Los que caben antes de que el kernel rechace la fecha.
const SLOTS: usize = 10_000_000;

/// Las fechas de los ficheros las pone el kernel con su reloj, que corre de verdad. El programa nunca lo ve, así que
/// se usa para apuntar: antes de cada llamada se pone en un hueco nuevo, y al leer una fecha se cambia por la hora
/// que era para el programa cuando se abrió ese hueco.
#[derive(Clone, Debug)]
pub struct FileTimes {
    opened: Vec<Duration>,
}

impl FileTimes {
    /// `start` es la fecha del programa al empezar, y la de todo lo que ya estaba.
    #[must_use]
    pub fn new(start: Duration) -> Self {
        Self {
            opened: vec![start],
        }
    }

    /// El hueco de lo que ya estaba antes de empezar.
    pub const BEFORE: Duration = ERA;

    /// Dónde hay que poner el reloj del kernel, si no vale donde está. `now` es la hora del programa.
    pub fn open(&mut self, now: Duration) -> Option<Duration> {
        if self.opened.last() == Some(&now) || self.opened.len() >= SLOTS {
            return None;
        }
        self.opened.push(now);
        Some(self.current())
    }

    /// Dónde empieza el hueco abierto, por si alguien ha movido el reloj del kernel.
    #[must_use]
    pub fn current(&self) -> Duration {
        ERA + SLOT * (self.opened.len() as u32 - 1)
    }

    /// La hora del programa que corresponde a una fecha del kernel. `None` si la puso el propio programa.
    #[must_use]
    pub fn translate(&self, date: Duration) -> Option<Duration> {
        let slot = date.checked_sub(ERA)?.as_secs() / SLOT.as_secs();
        self.opened.get(usize::try_from(slot).ok()?).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::REALTIME_START;

    #[test]
    fn a_date_is_the_moment_its_slot_was_opened() {
        let mut times = FileTimes::new(REALTIME_START);
        let (one, other) = (
            Duration::new(1_800_000_000, 5),
            Duration::new(1_800_000_001, 6),
        );
        let first = times.open(one).unwrap();
        assert_eq!(times.open(one), None);
        assert_eq!(times.current(), first);
        let second = times.open(other).unwrap();
        for late in [0, 1, 3_000_000_000] {
            let late = Duration::from_nanos(late);
            assert_eq!(
                times.translate(FileTimes::BEFORE + late),
                Some(REALTIME_START)
            );
            assert_eq!(times.translate(first + late), Some(one));
            assert_eq!(times.translate(second + late), Some(other));
        }
    }

    #[test]
    fn dates_set_by_the_program_stay() {
        let times = FileTimes::new(REALTIME_START);
        for date in [0, 1_700_000_000, 1_767_225_600, 9_000_000_000] {
            assert_eq!(times.translate(Duration::from_secs(date)), None);
        }
    }
}
