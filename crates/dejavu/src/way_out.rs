//! Buscar el último paso desde el que un programa aún se puede salvar.

use std::collections::BTreeSet;

#[derive(Debug, PartialEq, Eq)]
pub struct WayOut<T> {
    pub step: u64,
    /// Lo que enseñó `probe` en ese paso.
    pub proof: T,
}

/// El último de los pasos `0..end` en el que `probe` encuentra salida. Nada si no la hay ni en el primero.
///
/// Si desde un paso hay salida, desde los anteriores también: bastaría con hacer lo mismo hasta llegar a él. Por eso
/// se puede buscar por mitades. Pero que `probe` no encuentre salida no demuestra que no exista, y un paso mal
/// descartado taparía todos los siguientes: al acabar se mira también más allá, cada vez el doble de lejos.
pub fn last_way_out<T, E>(
    end: u64,
    mut probe: impl FnMut(u64) -> Result<Option<T>, E>,
) -> Result<Option<WayOut<T>>, E> {
    if end == 0 {
        return Ok(None);
    }
    let Some(proof) = probe(0)? else {
        return Ok(None);
    };
    let mut best = WayOut { step: 0, proof };
    let mut lost = BTreeSet::from([end]);
    while let Some(step) = next_step(best.step, end, &lost) {
        match probe(step)? {
            Some(proof) => best = WayOut { step, proof },
            None => {
                lost.insert(step);
            }
        }
    }
    Ok(Some(best))
}

/// Qué paso mirar ahora, si queda alguno por mirar.
fn next_step(best: u64, end: u64, lost: &BTreeSet<u64>) -> Option<u64> {
    let first_lost = lost.range(best + 1..).next().copied().unwrap_or(end);
    if first_lost - best > 1 {
        return Some(best + (first_lost - best) / 2);
    }
    std::iter::successors(Some(1_u64), |distance| distance.checked_mul(2))
        .map_while(|distance| first_lost.checked_add(distance))
        .take_while(|step| *step < end)
        .find(|step| !lost.contains(step))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::convert::Infallible;

    /// El paso que encuentra y los que ha mirado, si hay salida donde diga `open`.
    fn search(end: u64, open: impl Fn(u64) -> bool) -> (Option<u64>, Vec<u64>) {
        let mut seen = Vec::new();
        let found = last_way_out(end, |step| {
            seen.push(step);
            Ok::<_, Infallible>(open(step).then_some(step))
        });
        let found = found.unwrap().map(|way_out| {
            assert_eq!(way_out.step, way_out.proof);
            way_out.step
        });
        (found, seen)
    }

    #[test]
    fn finds_the_last_step_wherever_it_is() {
        for end in 1..80 {
            for last in 0..end {
                let (found, seen) = search(end, |step| step <= last);
                assert_eq!(found, Some(last), "of {end}");
                let unique: BTreeSet<_> = seen.iter().collect();
                assert_eq!(unique.len(), seen.len(), "{seen:?}");
                assert!(seen.iter().all(|step| *step < end), "{seen:?}");
            }
        }
    }

    #[test]
    fn a_long_run_needs_few_probes() {
        let (found, seen) = search(1_000_000, |step| step <= 654_321);
        assert_eq!(found, Some(654_321));
        assert!(seen.len() <= 41, "{}", seen.len());
    }

    #[test]
    fn a_step_wrongly_given_up_does_not_hide_the_rest() {
        // Las mitades caen primero en el 50, donde esta vez no se ve la salida.
        let (found, _) = search(100, |step| step <= 70 && step != 50);
        assert_eq!(found, Some(70));
    }

    #[test]
    fn without_a_way_out_at_the_start_looks_no_further() {
        assert_eq!(search(100, |_| false), (None, vec![0]));
        assert_eq!(search(0, |_| true), (None, vec![]));
    }

    #[test]
    fn an_error_ends_the_search() {
        let result = last_way_out(10, |step| if step == 0 { Ok(Some(())) } else { Err(step) });
        assert_eq!(result, Err(5));
    }
}
