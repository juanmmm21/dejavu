//! Apuntar en qué punto está cada hilo mientras se mira una ejecución de cerca.
//!
//! Aquí solo se copian registros, pila y qué hay en memoria. Los símbolos están fuera de la máquina, y es allí donde
//! se saca la línea del código.

use dj_core::{Act, Module, Path, Place, ThreadId, Trace, Turn, Visit};
use std::collections::HashMap;
use std::io;

/// Entre una llamada al sistema y el código que la pidió caben muchas funciones de biblioteca, y sin optimizar cada
/// una gasta bastante pila.
const STACK: u64 = 32 << 10;
const PAGE: u64 = 4096;
/// Instrucciones que se siguen una a una en cada turno, y entre todos. Cada una cuesta microsegundos.
const LONGEST_WALK: u64 = 20_000;
const LONGEST_WALKS: u64 = 100_000;

/// Un turno que se sigue instrucción a instrucción.
#[derive(Debug, Default)]
pub struct Walk {
    left: u64,
    visits: Vec<Visit>,
    places: HashMap<u64, usize>,
    cut_short: bool,
}

impl Walk {
    fn new(left: u64) -> Self {
        Self {
            left,
            ..Self::default()
        }
    }

    /// Apunta la siguiente instrucción, o dice que ya van demasiadas.
    pub fn visit(&mut self, address: u64) -> bool {
        if self.left == 0 {
            self.cut_short = true;
            return false;
        }
        self.left -= 1;
        let next = self.visits.len();
        let place = *self.places.entry(address).or_insert(next);
        match self.visits.get_mut(place) {
            Some(visit) => visit.times += 1,
            None => self.visits.push(Visit { address, times: 1 }),
        }
        true
    }
}

#[derive(Debug)]
pub struct Watch {
    pub trace: Trace,
    /// Turnos que quedan por apuntar.
    left: u64,
    /// Instrucciones que aún se pueden seguir una a una.
    walks: u64,
    /// El turno en marcha se está apuntando.
    active: bool,
}

impl Watch {
    pub fn new(turns: u64) -> Self {
        Self {
            trace: Trace::default(),
            left: turns,
            walks: LONGEST_WALKS,
            active: false,
        }
    }

    pub fn begin(&mut self, step: u64, thread: ThreadId) {
        self.active = self.left > 0;
        if self.active {
            self.left -= 1;
            let (acts, path, after) = (Vec::new(), None, None);
            self.trace.turns.push(Turn {
                step,
                thread,
                acts,
                path,
                after,
            });
        }
    }

    /// El turno que se está apuntando.
    pub fn turn(&mut self) -> Option<&mut Turn> {
        self.trace.turns.last_mut().filter(|_| self.active)
    }

    pub fn act(&mut self, act: Act) {
        if let Some(turn) = self.turn() {
            turn.acts.push(act);
        }
    }

    /// Para seguir de cerca el código de un hilo, si se está apuntando su turno.
    pub fn walk(&self) -> Option<Walk> {
        self.active.then(|| Walk::new(self.walks.min(LONGEST_WALK)))
    }

    /// `modules` es lo que había en memoria antes: un hilo que acaba ya no lo puede decir.
    pub fn walked(&mut self, walk: Walk, modules: usize) {
        self.walks -= walk.visits.iter().map(|visit| visit.times).sum::<u64>();
        if let Some(turn) = self.turn() {
            turn.path = Some(Path {
                visits: walk.visits,
                whole: !walk.cut_short,
                modules,
            });
        }
    }

    /// Dónde se apunta el código que tiene ese hilo en memoria.
    pub fn modules(&mut self, tid: i32, root: &str) -> io::Result<usize> {
        let maps = std::fs::read_to_string(format!("/proc/{tid}/maps"))?;
        let modules: Vec<_> = maps.lines().filter_map(|line| parse(line, root)).collect();
        let known = self.trace.modules.iter().position(|it| *it == modules);
        Ok(known.unwrap_or_else(|| {
            self.trace.modules.push(modules);
            self.trace.modules.len() - 1
        }))
    }

    pub fn place(
        &mut self,
        tid: i32,
        root: &str,
        registers: &dj_sys::Registers,
    ) -> io::Result<Place> {
        Ok(Place {
            instruction: registers.rip,
            stack_pointer: registers.rsp,
            base_pointer: registers.rbp,
            stack: stack(tid, registers.rsp),
            modules: self.modules(tid, root)?,
        })
    }
}

/// Hasta donde se pueda leer: la de un hilo que acaba de nacer se termina enseguida.
fn stack(tid: i32, from: u64) -> Vec<u8> {
    let mut all = Vec::new();
    let end = from.saturating_add(STACK);
    let mut address = from;
    while address < end {
        let next = (address / PAGE + 1).saturating_mul(PAGE).min(end);
        let mut part = vec![0; (next - address) as usize];
        if dj_sys::read_memory(tid, address, &mut part).is_err() {
            break;
        }
        all.extend(part);
        address = next;
    }
    all
}

/// `inicio-fin permisos desplazamiento dispositivo inodo ruta`, si es código de un fichero. La ruta sale desde la raíz
/// de la máquina, y fuera se conoce desde la del programa.
fn parse(line: &str, root: &str) -> Option<Module> {
    let hexadecimal = |text| u64::from_str_radix(text, 16).ok();
    let (range, rest) = line.split_once(' ')?;
    let (start, end) = range.split_once('-')?;
    let (permissions, rest) = rest.split_once(' ')?;
    let (offset, rest) = rest.split_once(' ')?;
    if !permissions.contains('x') {
        return None;
    }
    // Puede llevar espacios.
    let path = &rest[rest.find('/')?..];
    Some(Module {
        path: path.strip_prefix(root).unwrap_or(path).to_owned(),
        start: hexadecimal(start)?,
        end: hexadecimal(end)?,
        offset: hexadecimal(offset)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_code_from_files_is_a_module() {
        let code = "555555556000-555555560000 r-xp 00002000 08:01 77                 /dejavu/root/home/a b/x";
        let expected = Module {
            path: "/home/a b/x".to_owned(),
            start: 0x5555_5555_6000,
            end: 0x5555_5556_0000,
            offset: 0x2000,
        };
        assert_eq!(parse(code, "/dejavu/root"), Some(expected));
        for other in [
            "555555556000-555555560000 r--p 00002000 08:01 77   /dejavu/root/x",
            "7f0000001000-7f0000003000 r-xp 00000000 00:00 0 ",
            "7f0000001000-7f0000003000 r-xp 00000000 00:00 0    [vdso]",
            "nonsense",
        ] {
            assert_eq!(parse(other, "/dejavu/root"), None, "{other}");
        }
    }

    #[test]
    fn a_walk_counts_each_instruction_until_it_gets_tired() {
        let mut watch = Watch::new(1);
        watch.begin(1, 0);
        let mut walk = Walk::new(4);
        let seen = [7, 8, 7, 8, 9].map(|address| walk.visit(address));
        assert_eq!(seen, [true, true, true, true, false]);
        watch.walked(walk, 0);
        let path = watch.trace.turns[0].path.clone();
        let visits = [7, 8].map(|address| Visit { address, times: 2 }).to_vec();
        let (whole, modules) = (false, 0);
        assert_eq!(
            path,
            Some(Path {
                visits,
                whole,
                modules
            })
        );
        assert_eq!(watch.walks, LONGEST_WALKS - 4);
    }

    #[test]
    fn only_the_turns_asked_for_are_written_down() {
        let mut watch = Watch::new(1);
        watch.act(Act::Create(1));
        watch.begin(5, 0);
        watch.act(Act::Create(2));
        watch.begin(6, 0);
        watch.act(Act::Create(3));
        assert_eq!(watch.trace.turns.len(), 1);
        assert_eq!(watch.trace.turns[0].acts, [Act::Create(2)]);
    }
}
