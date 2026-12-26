//! Repartir semillas entre varias máquinas.

use crate::lab::LabError;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Lo que se espera a que otra máquina deje sitio.
const ROOM: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub struct Sweep<T> {
    pub tried: u64,
    /// Por orden de semilla.
    pub found: Vec<(u64, T)>,
}

struct Shared<F> {
    next: AtomicU64,
    end: u64,
    stop: AtomicBool,
    /// Los que tienen una máquina en marcha.
    busy: AtomicUsize,
    all: bool,
    deadline: Option<Instant>,
    visit: F,
}

/// Pasa por todas las semillas y se queda con lo que devuelva `visit`. Sin `all`, para en cuanto encuentra algo,
/// pero termina las que estén a medias: así la primera que devuelve es la más baja de verdad. Pasado `deadline`
/// tampoco empieza ninguna más.
pub fn sweep<T: Send>(
    seeds: Range<u64>,
    jobs: usize,
    all: bool,
    deadline: Option<Instant>,
    visit: impl Fn(u64) -> Result<Option<T>, LabError> + Sync,
) -> Result<Sweep<T>, LabError> {
    let shared = Shared {
        next: AtomicU64::new(seeds.start),
        end: seeds.end,
        stop: AtomicBool::new(false),
        busy: AtomicUsize::new(0),
        all,
        deadline,
        visit,
    };
    let results = thread::scope(|scope| {
        let workers: Vec<_> = (0..jobs).map(|_| scope.spawn(|| shared.work())).collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap_or(Err(LabError::Worker)))
            .collect::<Result<Vec<_>, _>>()
    })?;
    let mut sweep = Sweep {
        tried: 0,
        found: Vec::new(),
    };
    for (tried, found) in results {
        sweep.tried += tried;
        sweep.found.extend(found);
    }
    sweep.found.sort_unstable_by_key(|(seed, _)| *seed);
    Ok(sweep)
}

impl<F> Shared<F> {
    fn work<T>(&self) -> Result<(u64, Vec<(u64, T)>), LabError>
    where
        F: Fn(u64) -> Result<Option<T>, LabError>,
    {
        let mut tried = 0;
        let mut found = Vec::new();
        while !self.stop.load(Ordering::SeqCst) && !self.is_late() {
            let seed = self.next.fetch_add(1, Ordering::SeqCst);
            if seed >= self.end {
                break;
            }
            let result = self.visit(seed);
            if result.is_err() {
                self.stop.store(true, Ordering::SeqCst);
            }
            tried += 1;
            if let Some(value) = result? {
                found.push((seed, value));
                if !self.all {
                    self.stop.store(true, Ordering::SeqCst);
                }
            }
        }
        Ok((tried, found))
    }

    fn is_late(&self) -> bool {
        self.deadline.is_some_and(|end| Instant::now() >= end)
    }

    /// Si no cabe otra máquina, espera a que acabe alguna de las que hay.
    fn visit<T>(&self, seed: u64) -> Result<Option<T>, LabError>
    where
        F: Fn(u64) -> Result<Option<T>, LabError>,
    {
        loop {
            self.busy.fetch_add(1, Ordering::SeqCst);
            let result = (self.visit)(seed);
            let others = self.busy.fetch_sub(1, Ordering::SeqCst) - 1;
            match result {
                Err(LabError::Machine(mitosis::Error::NoRoom { .. })) if others > 0 => {
                    thread::sleep(ROOM);
                }
                result => return result,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_at_the_lowest_seed_found() {
        for _ in 0..50 {
            let seen = sweep(0..1000, 8, false, None, |seed| {
                Ok((seed % 100 >= 40).then_some(seed))
            });
            let seen = seen.unwrap();
            assert_eq!(seen.found.first(), Some(&(40, 40)));
            assert!(seen.tried < 1000);
        }
    }

    #[test]
    fn visits_every_seed_once() {
        let seen = sweep(5..505, 8, true, None, |seed| Ok(Some(seed))).unwrap();
        let expected: Vec<_> = (5..505).map(|seed| (seed, seed)).collect();
        assert_eq!(seen.found, expected);
        assert_eq!(seen.tried, 500);
    }

    #[test]
    fn starts_nothing_after_the_deadline() {
        let deadline = Instant::now() + Duration::from_millis(50);
        let seen = sweep(0..u64::MAX, 4, false, Some(deadline), |_| {
            thread::sleep(Duration::from_millis(5));
            Ok(None::<()>)
        });
        let tried = seen.unwrap().tried;
        assert!((1..=44).contains(&tried), "{tried}");
    }

    #[test]
    fn waits_for_room_only_while_others_run() {
        let full = || -> Result<Option<()>, LabError> {
            Err(LabError::Machine(mitosis::Error::NoRoom {
                missing: 1,
                place: mitosis::Place::Family,
            }))
        };
        let alone = sweep(0..1, 1, true, None, |_| full());
        assert!(alone.is_err());
        let first = AtomicBool::new(true);
        let shared = sweep(0..2, 2, true, None, |seed| {
            if seed == 0 {
                thread::sleep(Duration::from_millis(100));
            } else if first.swap(false, Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(20));
                return full();
            }
            Ok(Some(()))
        });
        assert_eq!(shared.unwrap().found.len(), 2);
    }
}
