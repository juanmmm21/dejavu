use std::time::Duration;

/// Más allá no llega ni el reloj del kernel: un temporizador puesto ahí no vence nunca.
const NEVER: Duration = Duration::from_nanos(i64::MAX as u64);

/// Un temporizador del programa. Los momentos se cuentan desde el principio de la ejecución.
///
/// Como en Linux, al vencer se queda parado hasta que el programa se entera. Las vueltas que se haya perdido mientras
/// tanto se cuentan entonces, de una vez.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timer {
    /// La última vez que tenía que vencer y aún no se ha recogido.
    next: Option<Duration>,
    /// Cero, solo vence una vez.
    interval: Duration,
    fired: bool,
}

impl Timer {
    /// `first` vacío lo apaga.
    pub fn set(&mut self, first: Option<Duration>, interval: Duration) {
        *self = Self {
            next: first,
            interval: first.map_or(Duration::ZERO, |_| interval),
            fired: false,
        };
    }

    /// Cuándo hay que volver a mirarlo, si hace falta.
    #[must_use]
    pub fn deadline(&self) -> Option<Duration> {
        self.next.filter(|next| !self.fired && *next < NEVER)
    }

    pub fn fire(&mut self) {
        self.fired = true;
    }

    /// Ha vencido y el programa aún no lo sabe.
    #[must_use]
    pub fn has_fired(&self) -> bool {
        self.fired
    }

    /// El programa se entera. Dice cuántas veces ha vencido y lo deja listo para la siguiente.
    pub fn collect(&mut self, now: Duration) -> u64 {
        let Some(next) = self.next.filter(|_| self.fired) else {
            return 0;
        };
        self.fired = false;
        if self.interval.is_zero() {
            self.next = None;
            return 1;
        }
        let missed = now.saturating_sub(next).as_nanos() / self.interval.as_nanos();
        let times = u64::try_from(missed + 1).unwrap_or(u64::MAX);
        self.next = Some(self.after(next, times.into()));
        times
    }

    fn after(&self, moment: Duration, laps: u128) -> Duration {
        let nanoseconds = self.interval.as_nanos().saturating_mul(laps);
        let ahead = u64::try_from(nanoseconds).map_or(NEVER, Duration::from_nanos);
        moment.saturating_add(ahead)
    }

    /// Lo que falta para que venza y cada cuánto lo hace. Cero es que está apagado o que ya venció del todo.
    #[must_use]
    pub fn left(&self, now: Duration) -> (Duration, Duration) {
        let Some(next) = self.next else {
            return (Duration::ZERO, self.interval);
        };
        let left = if next > now {
            next - now
        } else if !self.interval.is_zero() {
            let laps = (now - next).as_nanos() / self.interval.as_nanos() + 1;
            self.after(next, laps) - now
        } else if self.fired {
            Duration::ZERO
        } else {
            // Le toca, pero aún no ha vencido: un cero querría decir que está apagado.
            Duration::from_nanos(1)
        };
        (left, self.interval)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const fn ms(count: u64) -> Duration {
        Duration::from_millis(count)
    }

    #[test]
    fn once_is_once() {
        let mut timer = Timer::default();
        assert_eq!(timer.left(ms(3)), (Duration::ZERO, Duration::ZERO));
        timer.set(Some(ms(10)), Duration::ZERO);
        assert_eq!(timer.left(ms(4)).0, ms(6));
        assert_eq!(timer.left(ms(10)).0, Duration::from_nanos(1));
        assert_eq!(timer.collect(ms(10)), 0);
        timer.fire();
        assert_eq!(timer.deadline(), None);
        assert_eq!(timer.left(ms(12)).0, Duration::ZERO);
        assert_eq!(timer.collect(ms(12)), 1);
        assert_eq!(timer.collect(ms(12)), 0);
        assert_eq!(timer.deadline(), None);
    }

    #[test]
    fn a_late_look_counts_every_lap() {
        let mut timer = Timer::default();
        timer.set(Some(ms(10)), ms(4));
        timer.fire();
        assert_eq!(timer.left(ms(19)), (ms(3), ms(4)));
        assert_eq!(timer.collect(ms(19)), 3);
        assert_eq!(timer.deadline(), Some(ms(22)));
    }

    #[test]
    fn turning_it_off_forgets_the_interval() {
        let mut timer = Timer::default();
        timer.set(Some(ms(1)), ms(1));
        timer.fire();
        timer.set(None, ms(5));
        assert_eq!(timer, Timer::default());
    }

    #[test]
    fn the_end_of_time_never_comes() {
        let mut timer = Timer::default();
        timer.set(Some(Duration::MAX), Duration::ZERO);
        assert_eq!(timer.deadline(), None);
        assert!(!timer.left(ms(1)).0.is_zero());
    }

    proptest! {
        /// Se mire cuando se mire, no se pierde ni se inventa ninguna vuelta.
        #[test]
        fn no_lap_is_lost(first in 0..1000_u64, interval in 1..50_u64, looks in prop::collection::vec(0..200_u64, 1..20)) {
            let mut timer = Timer::default();
            timer.set(Some(ms(first)), ms(interval));
            let (mut now, mut total) = (0, 0);
            for ahead in looks {
                now += ahead;
                if timer.deadline().is_some_and(|deadline| deadline <= ms(now)) {
                    timer.fire();
                    total += timer.collect(ms(now));
                }
                prop_assert!(timer.deadline() > Some(ms(now)));
            }
            let expected = if now < first { 0 } else { (now - first) / interval + 1 };
            prop_assert_eq!(total, expected);
        }
    }
}
