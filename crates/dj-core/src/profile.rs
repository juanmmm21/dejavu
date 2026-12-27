use crate::Rng;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// El carácter de una semilla. Unos fallos piden cambiar de hilo a cada paso y otros dejar que uno corra mucho
/// rato: en vez de un término medio, cada semilla va a un extremo distinto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// Cambiar de hilo una de cada tantas veces que se podría.
    switch: u64,
    /// Cortar a un hilo a media cuenta una de cada tantas veces que se podría.
    preempt: u64,
    /// Potencia de dos del trozo más largo que se deja correr antes de cortar, en saltos.
    longest: u64,
    /// Que venza una espera antes de tiempo, con otros hilos aún trabajando; cero, nunca.
    hurry: u64,
    /// Correr siempre el hilo de más prioridad, y no uno al azar. A quien se corta se le deja el último: los demás
    /// llegan lejos con él parado a la mitad de algo.
    ranks: bool,
}

/// Cuánto corre un hilo antes de quitarle la CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slice {
    /// Saltos condicionales, que es lo único que la CPU cuenta sin equivocarse.
    pub branches: u64,
    /// Instrucciones sueltas después, para poder caer también entre dos saltos.
    pub steps: u64,
    /// Si no se le quería cortar. Solo pierde la CPU antes de `branches` si se ve que está esperando a otro
    /// sin soltarla.
    pub patient: bool,
}

/// Por qué se le ha quitado la CPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Spent,
    Spinning,
}

/// Saltos tras los que se mira por primera vez si un hilo espera dando vueltas.
pub const GLANCE: u64 = 1 << 16;

/// Cortes que se dan de entrada, y cuántas llamadas al sistema pagan uno más. Pasados esos son cada vez más raros:
/// cortar cuesta milisegundos, y un cálculo largo con varios hilos no acabaría nunca.
const FREE_CUTS: u64 = 32;
const CALLS_PER_CUT: u64 = 8;
/// Lo que corre un hilo cuando no se le quiere cortar, por si espera a otro de una forma que no se reconoce. Es tanto
/// porque en los trozos largos la CPU puede contar de más, y eso solo da igual si no acaban en corte.
const PATIENT: u64 = 1 << 32;
const SHORTEST: u64 = 3;

/// Lo que se puede adelantar el reloj de entrada, en total, y lo que paga cada llamada al sistema. Pasado eso los
/// adelantos son cada vez más raros. Sin este límite, un programa con muchas esperas cortas veía pasar minutos sin
/// haber podido hacer casi nada, y fallaba por tiempo como no lo haría en ningún ordenador.
const FREE_STALL: Duration = Duration::from_secs(1);
const STALL_PER_CALL: Duration = Duration::from_micros(20);

/// Lo que ha gastado un programa hasta ahora.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spent {
    calls: u64,
    cuts: u64,
    stalled: Duration,
}

impl Spent {
    pub fn call(&mut self) {
        self.calls += 1;
    }

    pub fn cut(&mut self, slice: Slice, reason: Reason) {
        self.cuts += u64::from(!slice.patient && reason == Reason::Spent);
    }

    /// El reloj se ha adelantado con hilos aún por correr.
    pub fn stall(&mut self, by: Duration) {
        self.stalled = self.stalled.saturating_add(by);
    }

    /// Cuántas veces se ha gastado ya todo lo que se podía adelantar.
    fn stall_debt(self) -> u32 {
        let earned = STALL_PER_CALL.as_nanos() * u128::from(self.calls);
        let debt = self.stalled.as_nanos() / (FREE_STALL.as_nanos() + earned);
        u32::try_from(debt).unwrap_or(u32::MAX)
    }
}

impl Profile {
    pub fn draw(rng: &mut Rng) -> Self {
        let mut pick = |options: [u64; 4]| options[rng.below(4) as usize];
        Self {
            switch: pick([2, 4, 16, 64]),
            preempt: pick([1, 2, 4, 16]),
            longest: pick([7, 9, 12, 15]),
            hurry: pick([0, 16, 64, 512]),
            ranks: rng.one_in(2),
        }
    }

    pub fn uses_ranks(&self) -> bool {
        self.ranks
    }

    pub fn wants_switch(&self, rng: &mut Rng) -> bool {
        rng.one_in(self.switch)
    }

    pub fn wants_hurry(&self, rng: &mut Rng, spent: Spent) -> bool {
        rng.one_in(self.hurry << spent.stall_debt().min(20))
    }

    pub fn slice(&self, rng: &mut Rng, spent: Spent) -> Slice {
        let debt = spent.cuts / (FREE_CUTS + spent.calls / CALLS_PER_CUT);
        if !rng.one_in(self.preempt << debt.min(20)) {
            return Slice {
                branches: PATIENT,
                steps: 0,
                patient: true,
            };
        }
        let exponent = SHORTEST + rng.below(self.longest - SHORTEST + 1);
        Slice {
            branches: rng.below(1 << exponent),
            steps: rng.below(12),
            patient: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cortes que hacen falta para que un programa que nunca llama al sistema recorra `branches` saltos.
    fn cuts_to_run(seed: u64, branches: u64) -> u64 {
        let mut rng = Rng::new(seed, 0);
        let profile = Profile::draw(&mut rng);
        let (mut spent, mut done, mut cuts) = (Spent::default(), 0, 0);
        while done < branches {
            let slice = profile.slice(&mut rng, spent);
            spent.cut(slice, Reason::Spent);
            done += slice.branches;
            cuts += 1;
        }
        cuts
    }

    #[test]
    fn long_computations_end() {
        for seed in 0..50 {
            let cuts = cuts_to_run(seed, 100_000_000_000);
            assert!(cuts < 1000, "seed {seed}: {cuts}");
        }
    }

    #[test]
    fn calls_pay_for_cuts() {
        let cuts = |calls| {
            let mut rng = Rng::new(4, 0);
            let profile = Profile::draw(&mut rng);
            let mut spent = Spent {
                calls,
                ..Spent::default()
            };
            for _ in 0..5000 {
                let slice = profile.slice(&mut rng, spent);
                spent.cut(slice, Reason::Spent);
            }
            spent.cuts
        };
        assert!(cuts(100_000) > 3 * cuts(0));
    }

    #[test]
    fn seeds_have_different_characters() {
        let profiles: Vec<_> = (0..64)
            .map(|seed| Profile::draw(&mut Rng::new(seed, 0)))
            .collect();
        let different = profiles.iter().filter(|other| **other != profiles[0]);
        assert!(different.count() > 50);
    }
}
