use crate::profile::{Profile, Spent};
use crate::{Clock, GLANCE, Reason, Rng, Slice};
use std::collections::BTreeMap;
use std::time::Duration;

/// Número de un hilo por orden de nacimiento. El del sistema no vale: no es cosa de la semilla.
pub type ThreadId = u32;
/// Número de un temporizador, por orden de estreno.
pub type AlarmId = u32;

const SCHEDULE: u64 = 1;
const TIME: u64 = 2;
const ENTROPY: u64 = 3;
/// Se suma a las de arriba, para que el futuro 6 no repita los números con los que empezó la semilla 6.
const FUTURE: u64 = 16;
/// Las prioridades de los hilos nuevos van de aquí para arriba; las de los degradados, de aquí para abajo.
const FIRST_RANK: u64 = 1 << 32;

/// Lo más que se adelanta el reloj con hilos listos para correr. En un ordenador cargado un hilo puede quedarse sin
/// CPU un rato así; un minuto no, y los fallos que salieran de ahí no serían de verdad.
const LONGEST_STALL: Duration = Duration::from_millis(100);

/// Lo que identifica a un futex.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FutexKey {
    /// Memoria de un solo proceso.
    Private { memory: u64, address: u64 },
    /// Un fichero proyectado, que pueden ver varios.
    Shared {
        device: u64,
        inode: u64,
        offset: u64,
    },
}

/// A qué espera un hilo. Los momentos se cuentan desde el principio de la ejecución.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Futex {
        key: FutexKey,
        mask: u32,
        until: Option<Duration>,
    },
    Sleep {
        until: Duration,
    },
    /// Una llamada que no puede seguir: se reintenta cuando otro haya hecho algo que pudiera desatascarla.
    Retry {
        until: Option<Duration>,
    },
    /// A que un hijo suelte la memoria prestada (`vfork`).
    Lender,
}

impl Wait {
    fn until(self) -> Option<Duration> {
        match self {
            Self::Futex { until, .. } | Self::Retry { until } => until,
            Self::Sleep { until } => Some(until),
            Self::Lender => None,
        }
    }
}

/// Por qué vuelve a correr un hilo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// No estaba esperando.
    None,
    /// Llegó lo que esperaba, o toca volver a intentarlo.
    Ready,
    TimedOut,
    Interrupted,
}

#[derive(Clone, Copy, Debug)]
enum State {
    Runnable(Wake),
    Waiting {
        wait: Wait,
        /// Orden de llegada, que es en el que despierta el kernel.
        ticket: u64,
        /// Cuántos cambios había visto al ponerse a esperar.
        seen: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Run(ThreadId, Wake),
    /// Ha vencido este temporizador. Hay que decírselo al programa y volver a preguntar.
    Ring(AlarmId),
    /// Nadie puede seguir y ningún reloj lo va a arreglar.
    Deadlock,
}

#[derive(Clone, Copy, Debug)]
struct Alarm {
    at: Duration,
    /// Avisa con una señal, así que llega aunque nadie la espere.
    breaks_in: bool,
}

/// Quién puede correr, quién espera a qué y qué hora es.
#[derive(Debug)]
pub struct World {
    threads: BTreeMap<ThreadId, State>,
    alarms: BTreeMap<AlarmId, Alarm>,
    current: Option<ThreadId>,
    born: ThreadId,
    clock: Clock,
    profile: Profile,
    schedule: Rng,
    time: Rng,
    entropy: Rng,
    tickets: u64,
    changes: u64,
    /// El último en correr perdió la CPU por estar esperando sin soltarla.
    spinning: bool,
    spent: Spent,
    /// Prioridad de cada hilo, si esta semilla las usa. Gana la más alta.
    ranks: BTreeMap<ThreadId, u64>,
    /// La próxima prioridad más baja que todas.
    lowest: u64,
}

impl World {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        let mut schedule = Rng::new(seed, SCHEDULE);
        Self {
            threads: BTreeMap::new(),
            alarms: BTreeMap::new(),
            current: None,
            born: 0,
            clock: Clock::default(),
            profile: Profile::draw(&mut schedule),
            schedule,
            time: Rng::new(seed, TIME),
            entropy: Rng::new(seed, ENTROPY),
            tickets: 0,
            changes: 0,
            spinning: false,
            spent: Spent::default(),
            ranks: BTreeMap::new(),
            lowest: FIRST_RANK,
        }
    }

    /// Desde aquí decide otra semilla, y lo que ya ha pasado se queda como está. Cambia todo lo que queda por decidir,
    /// también el carácter y los números aleatorios: es lo que habría podido pasar desde este momento.
    pub fn branch(&mut self, future: u64) {
        self.schedule = Rng::new(future, FUTURE + SCHEDULE);
        self.time = Rng::new(future, FUTURE + TIME);
        self.entropy = Rng::new(future, FUTURE + ENTROPY);
        self.profile = Profile::draw(&mut self.schedule);
        // Con los cortes ya gastados, los futuros de un paso avanzado apenas se distinguirían.
        self.spent = Spent::default();
        self.lowest = FIRST_RANK;
        self.ranks.clear();
        for id in self.threads.keys().copied().collect::<Vec<_>>() {
            self.rank(id);
        }
    }

    pub fn spawn(&mut self) -> ThreadId {
        let id = self.born;
        self.born += 1;
        self.threads.insert(id, State::Runnable(Wake::None));
        self.rank(id);
        id
    }

    /// Le da una prioridad, si se usan.
    fn rank(&mut self, id: ThreadId) {
        if self.profile.uses_ranks() {
            let rank = FIRST_RANK + self.schedule.below(FIRST_RANK);
            self.ranks.insert(id, rank);
        }
    }

    pub fn remove(&mut self, id: ThreadId) {
        self.threads.remove(&id);
        self.ranks.remove(&id);
        if self.current == Some(id) {
            self.current = None;
        }
    }

    /// Hilos que ha habido.
    #[must_use]
    pub fn born(&self) -> ThreadId {
        self.born
    }

    /// Lo mismo, pero empezando en esa fecha. No cambia ninguna decisión.
    #[must_use]
    pub fn starting(mut self, date: Duration) -> Self {
        self.clock = Clock::starting(date);
        self
    }

    #[must_use]
    pub fn clock(&self) -> Clock {
        self.clock
    }

    /// Mirar la hora la mueve: quien espera dando vueltas a que pase el tiempo, sale.
    pub fn read_clock(&mut self) -> Clock {
        let step = 100 + self.time.below(2000);
        self.clock.advance(Duration::from_nanos(step));
        self.clock
    }

    pub fn fill_random(&mut self, buffer: &mut [u8]) {
        self.entropy.fill(buffer);
    }

    /// Alguien ha hecho algo que quizá desatasque a los que esperan en una llamada.
    pub fn changed(&mut self) {
        self.changes += 1;
    }

    pub fn called_system(&mut self) {
        self.spent.call();
    }

    /// Le han quitado la CPU a un hilo tras `slice`.
    pub fn cut(&mut self, slice: Slice, reason: Reason) {
        self.spent.cut(slice, reason);
        self.spinning = reason == Reason::Spinning;
        let branches = match reason {
            Reason::Spinning => GLANCE,
            Reason::Spent => slice.branches,
        };
        self.clock
            .advance(Duration::from_nanos(branches + slice.steps));
    }

    /// Pone en hora un temporizador, o lo quita si no hay `at`. `breaks_in`: avisa con una señal.
    pub fn set_alarm(&mut self, id: AlarmId, at: Option<Duration>, breaks_in: bool) {
        match at {
            Some(at) => drop(self.alarms.insert(id, Alarm { at, breaks_in })),
            None => drop(self.alarms.remove(&id)),
        }
    }

    /// El primero que ya haya vencido. Solo sale una vez.
    fn take_due_alarm(&mut self) -> Option<AlarmId> {
        let now = self.clock.elapsed();
        let due = self.alarms.iter().filter(|(_, alarm)| alarm.at <= now);
        let (id, _) = due.min_by_key(|(id, alarm)| (alarm.at, **id))?;
        let id = *id;
        self.alarms.remove(&id);
        Some(id)
    }

    /// El próximo momento en el que pasará algo aunque nadie haga nada.
    fn deadline(&self) -> Option<Duration> {
        let waits = self.threads.values().filter_map(|state| match state {
            State::Waiting { wait, .. } => wait.until(),
            State::Runnable(_) => None,
        });
        waits
            .chain(self.alarms.values().map(|alarm| alarm.at))
            .min()
    }

    pub fn wait(&mut self, id: ThreadId, wait: Wait) {
        self.tickets += 1;
        let state = State::Waiting {
            wait,
            ticket: self.tickets,
            seen: self.changes,
        };
        self.threads.insert(id, state);
    }

    fn wake(&mut self, id: ThreadId, wake: Wake) {
        self.threads.insert(id, State::Runnable(wake));
    }

    /// Una señal que el hilo va a atender. Quien espera a un hijo de `vfork` no se entera hasta después.
    pub fn interrupt(&mut self, id: ThreadId) {
        if let Some(State::Waiting { wait, .. }) = self.threads.get(&id)
            && *wait != Wait::Lender
        {
            self.wake(id, Wake::Interrupted);
        }
    }

    /// Le devuelven la memoria que prestó.
    pub fn repay(&mut self, id: ThreadId) {
        if let Some(State::Waiting {
            wait: Wait::Lender, ..
        }) = self.threads.get(&id)
        {
            self.wake(id, Wake::Ready);
        }
    }

    #[must_use]
    pub fn is_waiting(&self, id: ThreadId) -> bool {
        matches!(self.threads.get(&id), Some(State::Waiting { .. }))
    }

    /// Quien espera en `key` con algún bit de `mask`, por orden de llegada.
    fn waiting_on(&self, key: FutexKey, mask: u32) -> Vec<ThreadId> {
        let mut found: Vec<_> = self
            .threads
            .iter()
            .filter_map(|(id, state)| match state {
                State::Waiting {
                    wait:
                        Wait::Futex {
                            key: other,
                            mask: bits,
                            ..
                        },
                    ticket,
                    ..
                } if *other == key && bits & mask != 0 => Some((*ticket, *id)),
                _ => None,
            })
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, id)| id).collect()
    }

    /// Despierta como mucho a `count` y dice a cuántos.
    pub fn wake_futex(&mut self, key: FutexKey, mask: u32, count: u32) -> u32 {
        let mut woken = 0;
        for id in self.waiting_on(key, mask).into_iter().take(count as usize) {
            self.wake(id, Wake::Ready);
            woken += 1;
        }
        woken
    }

    /// Pasa a esperar en `to` como mucho a `count` de los que esperan en `from`.
    pub fn move_futex(&mut self, from: FutexKey, to: FutexKey, count: u32) -> u32 {
        let mut moved = 0;
        for id in self
            .waiting_on(from, u32::MAX)
            .into_iter()
            .take(count as usize)
        {
            if let Some(State::Waiting {
                wait: Wait::Futex { key, .. },
                ..
            }) = self.threads.get_mut(&id)
            {
                *key = to;
                moved += 1;
            }
        }
        moved
    }

    /// Lo que correrá el hilo elegido, o nada si puede ir sin límite porque nadie más podría aprovechar la CPU.
    pub fn slice(&mut self) -> Option<Slice> {
        let someone_else = self.threads.iter().any(|(id, state)| {
            Some(*id) != self.current
                && match state {
                    State::Runnable(_) => true,
                    State::Waiting { wait, seen, .. } => {
                        wait.until().is_some() || is_worth_retrying(*wait, *seen, self.changes)
                    }
                }
        });
        let signals = self.alarms.values().filter(|alarm| alarm.breaks_in);
        let signal = signals.map(|alarm| alarm.at).min();
        if !someone_else && signal.is_none() {
            return None;
        }
        let mut slice = self.profile.slice(&mut self.schedule, self.spent);
        if let Some(at) = signal {
            // Quien calcula hasta que le llegue la señal no hace nada más que mueva el reloj. Cada salto cuenta como
            // un nanosegundo, igual que en `cut`.
            let left = at.saturating_sub(self.clock.elapsed()).as_nanos();
            let left = u64::try_from(left).unwrap_or(u64::MAX).max(1);
            slice.branches = slice.branches.min(left);
        }
        Some(slice)
    }

    /// Elige a quién le toca. `yielding`: el que corría ha pedido ceder la CPU.
    pub fn next(&mut self, yielding: bool) -> Next {
        if let Some(moment) = self.deadline() {
            let stall = moment.saturating_sub(self.clock.elapsed());
            if stall <= LONGEST_STALL && self.profile.wants_hurry(&mut self.schedule, self.spent) {
                // Si nadie podía correr, el reloj habría saltado igual.
                if !self.ready().is_empty() {
                    self.spent.stall(stall);
                }
                self.clock.advance_to(moment);
            }
        }
        if let Some(alarm) = self.take_due_alarm() {
            return Next::Ring(alarm);
        }
        let mut ready = self.ready();
        let only_spins = std::mem::take(&mut self.spinning)
            && matches!(ready[..], [(id, _)] if Some(id) == self.current);
        if (ready.is_empty() || only_spins)
            && let Some(moment) = self.deadline()
        {
            // A quien espera dando vueltas a que pase el tiempo se le da a trozos: quizá esperaba otra cosa.
            let limit = self.clock.elapsed().saturating_add(LONGEST_STALL);
            self.clock.advance_to(if only_spins {
                moment.min(limit)
            } else {
                moment
            });
            if let Some(alarm) = self.take_due_alarm() {
                return Next::Ring(alarm);
            }
            ready = self.ready();
        }
        if ready.is_empty() {
            return Next::Deadlock;
        }
        let chosen = if self.profile.uses_ranks() {
            self.highest(&ready, yielding)
        } else {
            self.any(&ready, yielding)
        };
        let Some((id, wake)) = chosen else {
            return Next::Deadlock;
        };
        self.current = Some(id);
        self.threads.insert(id, State::Runnable(Wake::None));
        Next::Run(id, wake)
    }

    /// El que ya corría, salvo que ceda o que toque cambiar a otro cualquiera.
    fn any(&mut self, ready: &[(ThreadId, Wake)], yielding: bool) -> Option<(ThreadId, Wake)> {
        let is_current = |(id, _): &&(ThreadId, Wake)| Some(*id) == self.current;
        let current = ready.iter().find(is_current).copied();
        if current.is_some() && !yielding && !self.profile.wants_switch(&mut self.schedule) {
            return current;
        }
        let others: Vec<_> = ready
            .iter()
            .filter(|(id, _)| Some(*id) != self.current)
            .collect();
        let index = self.schedule.below(others.len() as u64) as usize;
        others.get(index).map(|found| **found).or(current)
    }

    /// El de más prioridad. El que corría baja al último puesto si cede o si toca cambiar.
    fn highest(&mut self, ready: &[(ThreadId, Wake)], yielding: bool) -> Option<(ThreadId, Wake)> {
        if let Some(current) = self.current
            && (yielding || self.profile.wants_switch(&mut self.schedule))
        {
            self.lowest -= 1;
            self.ranks.insert(current, self.lowest);
        }
        ready
            .iter()
            .max_by_key(|(id, _)| self.ranks.get(id))
            .copied()
    }

    fn ready(&self) -> Vec<(ThreadId, Wake)> {
        let now = self.clock.elapsed();
        let mut ready = Vec::new();
        for (id, state) in &self.threads {
            match state {
                State::Runnable(wake) => ready.push((*id, *wake)),
                State::Waiting { wait, seen, .. } => {
                    if wait.until().is_some_and(|until| until <= now) {
                        ready.push((*id, Wake::TimedOut));
                    } else if is_worth_retrying(*wait, *seen, self.changes) {
                        ready.push((*id, Wake::Ready));
                    }
                }
            }
        }
        ready
    }
}

fn is_worth_retrying(wait: Wait, seen: u64, changes: u64) -> bool {
    matches!(wait, Wait::Retry { .. }) && seen < changes
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use proptest::prelude::*;

    const DOOR: FutexKey = FutexKey::Private {
        memory: 1,
        address: 0x1000,
    };
    const LOBBY: FutexKey = FutexKey::Private {
        memory: 1,
        address: 0x2000,
    };

    fn on(key: FutexKey, mask: u32) -> Wait {
        Wait::Futex {
            key,
            mask,
            until: None,
        }
    }

    /// Un mundo donde todos los hilos menos el primero esperan en la puerta.
    fn queue(seed: u64, waiting: u32) -> World {
        let mut world = World::new(seed);
        for _ in 0..=waiting {
            world.spawn();
        }
        for id in 1..=waiting {
            world.wait(id, on(DOOR, u32::MAX));
        }
        world
    }

    #[test]
    fn wakes_in_order_of_arrival() {
        let mut world = queue(1, 3);
        assert_eq!(world.wake_futex(DOOR, u32::MAX, 2), 2);
        assert!(!world.is_waiting(1) && !world.is_waiting(2));
        assert!(world.is_waiting(3));
        assert_eq!(world.wake_futex(DOOR, u32::MAX, 9), 1);
    }

    #[test]
    fn respects_the_mask_and_the_key() {
        let mut world = queue(1, 1);
        world.wait(1, on(DOOR, 0b10));
        assert_eq!(world.wake_futex(DOOR, 0b01, 1), 0);
        assert_eq!(world.wake_futex(LOBBY, u32::MAX, 1), 0);
        assert_eq!(world.wake_futex(DOOR, 0b11, 1), 1);
    }

    #[test]
    fn moves_waiters_without_waking_them() {
        let mut world = queue(1, 3);
        assert_eq!(world.move_futex(DOOR, LOBBY, 2), 2);
        assert_eq!(world.wake_futex(DOOR, u32::MAX, 9), 1);
        assert_eq!(world.wake_futex(LOBBY, u32::MAX, 9), 2);
    }

    #[test]
    fn everyone_waiting_is_a_deadlock() {
        let mut world = queue(1, 2);
        world.wait(0, Wait::Retry { until: None });
        assert_eq!(world.next(false), Next::Deadlock);
    }

    #[test]
    fn the_clock_jumps_when_everyone_sleeps() {
        for seed in 0..50 {
            let mut world = queue(seed, 1);
            let hour = Duration::from_secs(3600);
            world.wait(0, Wait::Sleep { until: hour });
            assert_eq!(world.next(false), Next::Run(0, Wake::TimedOut));
            assert_eq!(world.clock().elapsed(), hour);
        }
    }

    #[test]
    fn an_alarm_rings_once_and_at_its_time() {
        for seed in 0..50 {
            let mut world = queue(seed, 1);
            let minute = Duration::from_secs(60);
            world.wait(0, Wait::Retry { until: None });
            world.set_alarm(1, Some(minute * 2), false);
            world.set_alarm(0, Some(minute), true);
            assert_eq!(world.next(false), Next::Ring(0));
            assert_eq!(world.clock().elapsed(), minute);
            assert_eq!(world.next(false), Next::Ring(1));
            assert_eq!(world.next(false), Next::Deadlock);
            world.set_alarm(0, Some(minute * 3), true);
            world.set_alarm(0, None, true);
            assert_eq!(world.next(false), Next::Deadlock);
        }
    }

    /// Un solo hilo que nunca llama al sistema: si no se le cortara, la señal no llegaría.
    #[test]
    fn a_signal_reaches_whoever_only_computes() {
        for seed in 0..50 {
            let mut world = World::new(seed);
            world.spawn();
            let at = Duration::from_millis(500);
            world.set_alarm(7, Some(at), false);
            world.next(false);
            assert_eq!(world.slice(), None);
            world.set_alarm(7, Some(at), true);
            let mut turns = 0;
            while world.next(false) != Next::Ring(7) {
                let slice = world.slice().unwrap();
                world.cut(slice, Reason::Spent);
                turns += 1;
                assert!(turns < 5000, "{seed}");
            }
            assert!(world.clock().elapsed() < at + Duration::from_micros(1));
        }
    }

    #[test]
    fn whoever_spins_alone_makes_time_pass() {
        for seed in 0..50 {
            let mut world = queue(seed, 1);
            world.next(false);
            let until = Duration::from_secs(1);
            world.wait(1, Wait::Sleep { until });
            let spins = (0..).take_while(|_| {
                if let Some(slice) = world.slice() {
                    world.cut(slice, Reason::Spinning);
                }
                world.next(false);
                world.clock().elapsed() < until
            });
            assert!(spins.take(100).count() < 40, "{seed}");
        }
    }

    #[test]
    fn retries_only_after_something_changed() {
        let mut world = World::new(1);
        world.spawn();
        world.changed();
        world.wait(0, Wait::Retry { until: None });
        assert_eq!(world.next(false), Next::Deadlock);
        world.changed();
        assert_eq!(world.next(false), Next::Run(0, Wake::Ready));
    }

    #[test]
    fn a_lender_only_wakes_when_repaid() {
        let mut world = World::new(1);
        world.spawn();
        world.wait(0, Wait::Lender);
        world.changed();
        world.interrupt(0);
        assert_eq!(world.next(false), Next::Deadlock);
        world.repay(0);
        assert_eq!(world.next(false), Next::Run(0, Wake::Ready));
    }

    #[test]
    fn alone_a_thread_is_never_cut() {
        let mut world = queue(3, 2);
        world.next(false);
        assert_eq!(world.slice(), None);
        world.wake_futex(DOOR, u32::MAX, 1);
        assert!(world.slice().is_some());
    }

    /// Lo que decide un mundo ante la misma secuencia de sucesos.
    fn play(seed: u64, moves: &[u8]) -> Vec<(Next, Option<Slice>, Duration)> {
        let mut world = World::new(seed);
        for _ in 0..4 {
            world.spawn();
        }
        go_on(&mut world, moves)
    }

    fn go_on(world: &mut World, moves: &[u8]) -> Vec<(Next, Option<Slice>, Duration)> {
        let mut seen = Vec::new();
        for action in moves {
            let next = world.next(action & 0x80 != 0);
            let id = match next {
                Next::Run(id, _) => id,
                Next::Ring(_) => {
                    seen.push((next, None, world.clock().elapsed()));
                    continue;
                }
                Next::Deadlock => {
                    seen.push((next, None, world.clock().elapsed()));
                    break;
                }
            };
            let slice = world.slice();
            seen.push((next, slice, world.clock().elapsed()));
            let until = world.clock().elapsed() + Duration::from_micros(u64::from(*action));
            match action % 8 {
                0 => world.wait(id, on(DOOR, u32::MAX)),
                1 => drop(world.wake_futex(DOOR, u32::MAX, 1)),
                2 => world.wait(id, Wait::Sleep { until }),
                3 => world.wait(id, Wait::Retry { until: Some(until) }),
                4 => world.changed(),
                5 => drop(world.read_clock()),
                6 => slice
                    .into_iter()
                    .for_each(|slice| world.cut(slice, Reason::Spent)),
                7 if action & 0x40 != 0 => world.set_alarm(u32::from(*action), Some(until), true),
                _ => world.interrupt(u32::from(action / 8) % 4),
            }
        }
        seen
    }

    proptest! {
        #[test]
        fn the_same_seed_decides_the_same(seed: u64, moves: Vec<u8>) {
            prop_assert_eq!(play(seed, &moves), play(seed, &moves));
        }

        #[test]
        fn the_same_future_decides_the_same(seed: u64, future: u64, past: Vec<u8>, moves: Vec<u8>) {
            let live = || {
                let mut world = queue(seed, 3);
                go_on(&mut world, &past);
                let now = world.clock().elapsed();
                world.branch(future);
                assert_eq!(world.clock().elapsed(), now);
                go_on(&mut world, &moves)
            };
            prop_assert_eq!(live(), live());
        }

        #[test]
        fn time_never_goes_back(seed: u64, moves: Vec<u8>) {
            let mut last = Duration::ZERO;
            for (_, _, now) in play(seed, &moves) {
                prop_assert!(now >= last);
                last = now;
            }
        }
    }

    #[test]
    fn nobody_starves() {
        for seed in 0..100 {
            let mut world = World::new(seed);
            for _ in 0..4 {
                world.spawn();
            }
            let mut turns = [0; 4];
            for _ in 0..2000 {
                if let Next::Run(id, _) = world.next(true) {
                    turns[id as usize] += 1;
                }
            }
            assert!(turns.iter().all(|turns| *turns > 300), "{seed}: {turns:?}");
        }
    }

    #[test]
    fn seeds_reach_different_orders() {
        let moves = [6; 40];
        let first = play(0, &moves);
        assert!((1..20).any(|seed| play(seed, &moves) != first));
    }

    #[test]
    fn one_past_has_many_futures() {
        let future = |future| {
            let mut world = World::new(7);
            for _ in 0..4 {
                world.spawn();
            }
            go_on(&mut world, &[6; 40]);
            world.branch(future);
            let mut bytes = [0; 8];
            world.fill_random(&mut bytes);
            (go_on(&mut world, &[6; 40]), bytes)
        };
        let (moves, bytes) = future(0);
        assert!((1..20).any(|other| future(other).0 != moves));
        assert!((1..20).all(|other| future(other).1 != bytes));
    }

    /// Los hilos que ya había tienen que entrar en las prioridades nuevas, vengan de una semilla que las usaba o no.
    #[test]
    fn nobody_starves_in_a_future() {
        for seed in 0..100 {
            let mut world = World::new(seed / 10);
            for _ in 0..4 {
                world.spawn();
            }
            world.next(true);
            world.branch(seed);
            assert_eq!(
                world.ranks.len(),
                if world.profile.uses_ranks() { 4 } else { 0 }
            );
            let mut turns = [0; 4];
            for _ in 0..2000 {
                if let Next::Run(id, _) = world.next(true) {
                    turns[id as usize] += 1;
                }
            }
            assert!(turns.iter().all(|turns| *turns > 300), "{seed}: {turns:?}");
        }
    }

    /// Un hilo que trabaja sin parar y otro que solo hace esperas de 5 ms, como los de Python con su cerrojo.
    #[test]
    fn many_short_timeouts_do_not_run_the_clock_away() {
        const CALLS: u32 = 60_000;
        let mut hurried = 0;
        for seed in 0..100 {
            let mut world = World::new(seed);
            let (sleeper, _busy) = (world.spawn(), world.spawn());
            for _ in 0..CALLS {
                if !world.is_waiting(sleeper) {
                    let until = world.clock().elapsed() + Duration::from_millis(5);
                    world.wait(sleeper, Wait::Sleep { until });
                }
                world.next(false);
                world.called_system();
            }
            let elapsed = world.clock().elapsed();
            assert!(elapsed < Duration::from_secs(15), "{seed}: {elapsed:?}");
            hurried += u32::from(elapsed > Duration::from_secs(1));
        }
        assert!(hurried > 20, "{hurried}");
    }

    #[test]
    fn a_far_timeout_never_comes_before_its_time() {
        for (wait, comes) in [(50, true), (60_000, false)] {
            let hurried = (0..200).any(|seed| {
                let mut world = World::new(seed);
                let (sleeper, _busy) = (world.spawn(), world.spawn());
                let until = Some(Duration::from_millis(wait));
                world.wait(sleeper, Wait::Retry { until });
                (0..200).any(|_| {
                    world.next(false);
                    world.clock().elapsed() >= Duration::from_millis(wait)
                })
            });
            assert_eq!(hurried, comes, "{wait} ms");
        }
    }
}
