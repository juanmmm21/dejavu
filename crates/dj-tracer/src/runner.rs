//! Dejar correr un hilo y enterarse de por qué ha parado.

use crate::instruction::{self, Kind, LONGEST};
use crate::status::{self, Signals};
use crate::watch::Walk;
use dj_core::{GLANCE, Reason, Slice};
use dj_sys::{Counter, Doorbell, IdleWatch, Resume, Ring, Status, Stop, SyscallStop};
use std::collections::BTreeSet;
use std::io;

/// La CPU avisa tarde, y cuánto depende del código: medido en un Ryzen 7700X, 6 saltos en un bucle con
/// instrucciones de bloqueo y 1.700 en uno vacío. En los trozos largos se para primero así de lejos, y lo que se
/// pase dice cuánto hay que dejar después.
const FAR: u64 = 2048;
/// Cuántas veces lo que se pasaron las últimas paradas se deja para la siguiente. Quedarse corto no estropea nada:
/// se nota y se repite la ejecución con más margen.
const CAUTION: u64 = 4;
/// Instrucciones que se miran la primera vez para saber si un hilo da vueltas: esos bucles suelen ser cortos.
const LOOP: usize = 128;
/// Cada mirada llega tantas veces más lejos que la anterior. Sin optimizar, la vuelta de una cola sin cerrojos no cabe
/// en las primeras, y a quien ya lleva tanto rato no le cuesta nada en comparación.
const FARTHER: usize = 4;
/// Cada mirada tarda tantas veces más que la anterior: quien no esperaba al principio seguramente calcula.
const RARER: u64 = 16;
const PAGE: u64 = 4096;
/// Lo que ocupa la instrucción `syscall`: retroceder eso es volver a hacer la llamada.
pub const SYSCALL_SIZE: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Stopped(Stop),
    Gone(Status),
    /// Duerme dentro de una llamada al sistema.
    Asleep,
    /// Ha acabado, pero no se irá hasta que lo hagan los demás hilos de su proceso.
    Zombie,
    /// Ha perdido la CPU en un punto exacto.
    Cut(Reason),
}

/// Lo que se ve al mirar qué hace un hilo que lleva mucho rato corriendo.
enum Glance {
    Spinning,
    Working,
    Stopped(Event),
}

/// Cómo acaba lo que se sigue instrucción a instrucción.
enum Walked {
    /// Lleva estos saltos y puede seguir.
    Branches(u64),
    Stopped(Event),
}

#[derive(Debug)]
pub struct Runner<'a> {
    doorbell: &'a Doorbell,
    idle: IdleWatch,
    /// Saltos antes del corte en los que se deja de contar y se va instrucción a instrucción.
    margin: u64,
    /// Lo que se han pasado las últimas paradas. Baja poco a poco, por si solo fue un bucle.
    late: u64,
    /// Cortes que se pasaron de largo.
    pub missed: u64,
    /// Cortes en los que la CPU pudo contar de más.
    pub doubtful: u64,
}

impl<'a> Runner<'a> {
    pub fn new(doorbell: &'a Doorbell, margin: u64) -> io::Result<Self> {
        let idle = IdleWatch::start()?;
        dj_sys::take_priority()?;
        Ok(Self {
            doorbell,
            idle,
            margin,
            late: 0,
            missed: 0,
            doubtful: 0,
        })
    }

    /// Empieza de nuevo en un clon: lo que quedara por avisar es de antes de congelar, y las dudas de entonces ya se
    /// resolvieron.
    pub fn start_over(&mut self, margin: u64) -> io::Result<()> {
        self.margin = margin;
        self.missed = 0;
        self.doubtful = 0;
        self.doorbell.clear()
    }

    /// Lo deja seguir y espera a que pare, acabe o se quede dormido.
    pub fn go(&self, tid: i32, how: Resume, signal: i32) -> io::Result<Event> {
        dj_sys::resume(tid, how, signal)?;
        self.watch(tid, how)
    }

    /// Para lo que no puede quedarse dormido: ejecutar su código o llamadas que nunca esperan. Es mucho más barato
    /// que [`Runner::go`], porque no hay que vigilar si la CPU se queda libre.
    pub fn go_awake(&self, tid: i32, how: Resume, signal: i32) -> io::Result<Event> {
        dj_sys::resume(tid, how, signal)?;
        loop {
            match dj_sys::wait(tid, true)? {
                Some(Status::Stopped(Stop::Requested)) => dj_sys::resume(tid, how, 0)?,
                Some(Status::Stopped(stop)) => return Ok(Event::Stopped(stop)),
                Some(status) => return Ok(Event::Gone(status)),
                None => {}
            }
        }
    }

    pub fn watch(&self, tid: i32, how: Resume) -> io::Result<Event> {
        self.idle.arm();
        loop {
            match dj_sys::wait(tid, false)? {
                Some(Status::Stopped(Stop::Requested)) => {
                    dj_sys::resume(tid, how, 0)?;
                    self.idle.arm();
                    continue;
                }
                Some(Status::Stopped(stop)) => return Ok(Event::Stopped(stop)),
                Some(status) => return Ok(Event::Gone(status)),
                None => {}
            }
            match self.doorbell.wait()? {
                Ring::Idle | Ring::Silence => match status::state(tid)? {
                    Some(b'S') => return Ok(Event::Asleep),
                    Some(b'Z') => return Ok(Event::Zombie),
                    // Espera al disco, o ya está parado y lo dirá `wait`.
                    _ => self.idle.arm(),
                },
                Ring::Child | Ring::Counter => {}
            }
        }
    }

    /// Ejecuta otro programa desde el hilo `tid` de un proceso con más hilos, o que se ha quedado sin el primero. El
    /// kernel mata a los demás y no sigue hasta que se les recoge; después `tid` se queda con el número del primero,
    /// `pid`. Dice también con cuál de los dos ha parado.
    pub fn replace(&self, tid: i32, pid: i32, others: &[i32]) -> io::Result<(i32, Event)> {
        dj_sys::resume(tid, Resume::ToSyscall, 0)?;
        self.idle.arm();
        let mut first_is_leaving = !others.contains(&pid);
        loop {
            for number in BTreeSet::from([tid, pid]) {
                match news(number)? {
                    Some(Status::Stopped(Stop::Requested)) => {
                        dj_sys::resume(number, Resume::ToSyscall, 0)?;
                    }
                    // Este todavía es el primero, no el que ocupará su sitio.
                    Some(Status::Stopped(Stop::Exit)) if number != tid && !first_is_leaving => {
                        first_is_leaving = true;
                        dj_sys::resume(number, Resume::Free, 0)?;
                    }
                    Some(Status::Stopped(stop)) => return Ok((number, Event::Stopped(stop))),
                    Some(status) => return Ok((number, Event::Gone(status))),
                    None => {}
                }
            }
            for other in others.iter().filter(|other| **other != pid) {
                if let Some(Status::Stopped(_)) = news(*other)? {
                    // Puede morirse entre que para y que se le deja seguir.
                    let _ = dj_sys::resume(*other, Resume::Free, 0);
                }
            }
            if matches!(self.doorbell.wait()?, Ring::Idle | Ring::Silence) {
                self.idle.arm();
            }
        }
    }

    /// Corre el programa hasta que pase algo o, con `slice`, hasta que se le acabe.
    pub fn run(
        &mut self,
        tid: i32,
        counter: &mut Option<Counter>,
        slice: Option<Slice>,
        signal: i32,
        mut walk: Option<&mut Walk>,
    ) -> io::Result<Event> {
        if signal != 0
            && slice.is_some()
            && let Some(event) = self.hand_over(tid, signal)?
        {
            return Ok(event);
        }
        let mut signal = if slice.is_some() { 0 } else { signal };
        // Lo que se siga una a una se descuenta: el corte cae en el mismo sitio.
        let mut walked = 0;
        if let Some(walk) = &mut walk {
            let most = slice.map_or(u64::MAX, |slice| slice.branches);
            match self.walk(tid, walk, most, &mut signal)? {
                Walked::Branches(branches) => walked = branches,
                Walked::Stopped(event) => return Ok(event),
            }
        }
        let Some(slice) = slice else {
            return self.go_awake(tid, Resume::ToSyscall, signal);
        };
        // Lo que haya contado de más la CPU solo importa si se acaba cortando.
        let mut doubtful = false;
        let mut left = slice.branches;
        let (mut next, mut most) = (GLANCE, LOOP);
        while slice.patient && left > next {
            let ahead = next.saturating_sub(std::mem::take(&mut walked));
            let stop = self.advance(tid, counter, ahead, &mut signal, &mut doubtful)?;
            if let Some(event) = stop {
                return Ok(event);
            }
            // Aunque no se le corte: mirando un poco más allá quizá se habría visto otra cosa.
            self.doubtful += u64::from(std::mem::take(&mut doubtful));
            match self.look_for_a_wait(tid, most)? {
                Glance::Spinning => return Ok(Event::Cut(Reason::Spinning)),
                Glance::Working => {}
                Glance::Stopped(event) => return Ok(event),
            }
            left -= next;
            next *= RARER;
            most *= FARTHER;
        }
        left = left.saturating_sub(walked);
        let stop = self.advance(tid, counter, left, &mut signal, &mut doubtful)?;
        if let Some(event) = stop {
            return Ok(event);
        }
        for _ in 0..slice.steps {
            let address = dj_sys::registers(tid)?.rip;
            if let Some(walk) = &mut walk {
                walk.visit(address);
            }
            if let Some(event) = self.step(tid, instruction_at(tid, address), signal)? {
                return Ok(event);
            }
            signal = 0;
        }
        self.doubtful += u64::from(doubtful);
        Ok(Event::Cut(Reason::Spent))
    }

    /// Le entrega una señal y lo deja al principio de su manejador, si lo tiene. Va aparte de lo que corra después: al ir
    /// paso a paso el kernel para ahí y contando no, y el corte caería en un sitio o en otro según cómo se llegara.
    /// Además, con un trozo vacío la señal se perdería.
    fn hand_over(&self, tid: i32, signal: i32) -> io::Result<Option<Event>> {
        let kind = if Signals::of(tid)?.catches(signal) {
            Kind::Other
        } else {
            next_instruction(tid)?
        };
        self.step(tid, kind, signal)
    }

    /// Una a una, hasta que acabe `most` saltos o `walk` se canse. Llega justo hasta el último salto, como `advance`.
    fn walk(&self, tid: i32, walk: &mut Walk, most: u64, signal: &mut i32) -> io::Result<Walked> {
        let mut branches = 0;
        while branches < most {
            let address = dj_sys::registers(tid)?.rip;
            if !walk.visit(address) {
                break;
            }
            let kind = instruction_at(tid, address);
            if let Some(event) = self.step(tid, kind, std::mem::take(signal))? {
                return Ok(Walked::Stopped(event));
            }
            branches += u64::from(kind == Kind::ConditionalBranch);
        }
        Ok(Walked::Branches(branches))
    }

    /// Lo corre justo `left` saltos, si no pasa nada antes.
    fn advance(
        &mut self,
        tid: i32,
        counter: &mut Option<Counter>,
        mut left: u64,
        signal: &mut i32,
        doubtful: &mut bool,
    ) -> io::Result<Option<Event>> {
        let near =
            |runner: &Self| (CAUTION * runner.late).clamp(runner.margin, FAR.max(runner.margin));
        if left > near(self) {
            let active = match counter.take() {
                Some(active) => active,
                None => Counter::new(tid)?,
            };
            while left > near(self) {
                // A mitades: cada parada dice cuánto se retrasa la CPU en este código, y cuesta mucho menos que
                // llegar desde lejos instrucción a instrucción.
                let margin = (left / 2).min(FAR).max(near(self));
                let event = self.run_counting(tid, &active, left - margin, *signal)?;
                active.stop()?;
                if let Some(event) = event {
                    *counter = Some(active);
                    return Ok(Some(event));
                }
                *signal = 0;
                *doubtful |= active.is_doubtful()?;
                let count = active.count()?;
                // Justo en el último también es pasarse: pueden haber corrido ya unas instrucciones más.
                if count >= left {
                    self.missed += 1;
                    return Ok(Some(Event::Cut(Reason::Spent)));
                }
                let late = count.saturating_sub(left - margin);
                self.late = late.max(self.late * 3 / 4);
                left -= count;
            }
            // Con un contador, aunque esté parado, cada cambio de hilo sale de la máquina virtual para tocar los
            // registros de la CPU, y ahora vienen cientos de pasos sueltos: cuestan la mitad sin él.
            drop(active);
        }
        if left == 0 {
            return Ok(None);
        }
        let kind = next_instruction(tid)?;
        left -= u64::from(kind == Kind::ConditionalBranch);
        if left == 0 || kind == Kind::Syscall {
            return self.step(tid, kind, std::mem::take(signal));
        }
        let signal = std::mem::take(signal);
        dj_sys::resume(tid, Resume::StepBranches(left as usize), signal)?;
        Ok(match dj_sys::wait(tid, true)? {
            Some(Status::Stopped(Stop::Signal(libc::SIGTRAP))) => None,
            Some(Status::Stopped(Stop::Requested)) | None => {
                // Alguien lo ha parado a medias, y no se sabe cuántos llevaba.
                self.missed += 1;
                Some(Event::Cut(Reason::Spent))
            }
            Some(Status::Stopped(stop)) => Some(Event::Stopped(stop)),
            Some(status) => Some(Event::Gone(status)),
        })
    }

    /// Una instrucción. Si es una llamada al sistema, para al entrar en ella, como corriendo seguido.
    fn step(&self, tid: i32, kind: Kind, signal: i32) -> io::Result<Option<Event>> {
        if kind == Kind::Syscall {
            return self.go_awake(tid, Resume::ToSyscall, signal).map(Some);
        }
        let event = self.go_awake(tid, Resume::Step, signal)?;
        Ok((event != Event::Stopped(Stop::Signal(libc::SIGTRAP))).then_some(event))
    }

    /// Un hilo que espera sin soltar la CPU lo dice con `pause`, o da dos vueltas seguidas idénticas.
    fn look_for_a_wait(&self, tid: i32, most: usize) -> io::Result<Glance> {
        let mut seen = Vec::with_capacity(most);
        for _ in 0..most {
            let registers = dj_sys::registers(tid)?;
            let place = general(&registers);
            let kind = instruction_at(tid, registers.rip);
            seen.push(place);
            if kind == Kind::Pause || ends_in_two_equal_laps(&seen) {
                return Ok(Glance::Spinning);
            }
            if let Some(event) = self.step(tid, kind, 0)? {
                return Ok(Glance::Stopped(event));
            }
        }
        Ok(Glance::Working)
    }

    /// Como `watch`, pero lo para cuando el contador avisa. `None` si fue eso.
    fn run_counting(
        &self,
        tid: i32,
        counter: &Counter,
        period: u64,
        signal: i32,
    ) -> io::Result<Option<Event>> {
        self.doorbell.clear()?;
        counter.start(period)?;
        dj_sys::resume(tid, Resume::ToSyscall, signal)?;
        let mut asked = false;
        loop {
            match dj_sys::wait(tid, false)? {
                Some(Status::Stopped(Stop::Requested)) if asked => return Ok(None),
                Some(Status::Stopped(Stop::Requested)) => {
                    dj_sys::resume(tid, Resume::ToSyscall, 0)?;
                    continue;
                }
                Some(Status::Stopped(Stop::Syscall)) if asked => {
                    return self.absorb_request(tid).map(Some);
                }
                Some(Status::Stopped(stop)) => return Ok(Some(Event::Stopped(stop))),
                Some(status) => return Ok(Some(Event::Gone(status))),
                None => {}
            }
            let ring = self.doorbell.wait()?;
            if !asked && matches!(ring, Ring::Counter | Ring::Silence) && counter.count()? >= period
            {
                dj_sys::interrupt(tid)?;
                asked = true;
            }
        }
    }

    /// Se le pidió parar justo cuando entraba en una llamada: la petición sigue pendiente, y la llamada creería
    /// que la ha cortado una señal. Se le hace entrar otra vez, y por el camino la petición se gasta.
    fn absorb_request(&self, tid: i32) -> io::Result<Event> {
        if dj_sys::syscall_stop(tid)? == SyscallStop::Entry {
            let mut registers = dj_sys::registers(tid)?;
            registers.rax = registers.orig_rax;
            registers.orig_rax = u64::MAX;
            registers.rip -= SYSCALL_SIZE;
            dj_sys::set_registers(tid, &registers)?;
            let event = self.go_awake(tid, Resume::ToSyscall, 0)?;
            if event != Event::Stopped(Stop::Syscall) {
                return Ok(event);
            }
        }
        self.go_awake(tid, Resume::ToSyscall, 0)
    }
}

/// Lo que le haya pasado a un hilo que quizá ya no exista.
fn news(tid: i32) -> io::Result<Option<Status>> {
    match dj_sys::wait(tid, false) {
        Err(error) if error.raw_os_error() == Some(libc::ECHILD) => Ok(None),
        other => other,
    }
}

/// Volver una vez al mismo sitio con los mismos registros no basta: sin optimizar, los contadores están en memoria, y
/// solo se les ve cambiar en mitad de la vuelta.
fn ends_in_two_equal_laps<T: PartialEq>(seen: &[T]) -> bool {
    let Some((last, before)) = seen.split_last() else {
        return false;
    };
    let Some(lap) = before.iter().rev().position(|place| place == last) else {
        return false;
    };
    let lap = lap + 1;
    let length = seen.len();
    length >= 2 * lap && seen[length - lap..] == seen[length - 2 * lap..length - lap]
}

/// Lo que tiene que repetirse para que un bucle no esté haciendo nada.
fn general(registers: &libc::user_regs_struct) -> [u64; 18] {
    let it = registers;
    [
        it.rip, it.eflags, it.rax, it.rbx, it.rcx, it.rdx, it.rsi, it.rdi, it.rbp, it.rsp, it.r8,
        it.r9, it.r10, it.r11, it.r12, it.r13, it.r14, it.r15,
    ]
}

pub fn next_instruction(tid: i32) -> io::Result<Kind> {
    Ok(instruction_at(tid, dj_sys::registers(tid)?.rip))
}

fn instruction_at(tid: i32, address: u64) -> Kind {
    let mut code = [0; LONGEST];
    // Puede estar al final de una página sin nada detrás.
    let here = ((PAGE - address % PAGE) as usize).min(LONGEST);
    let read = dj_sys::read_memory(tid, address, &mut code)
        .map(|()| LONGEST)
        .or_else(|_| dj_sys::read_memory(tid, address, &mut code[..here]).map(|()| here));
    // Si no se puede leer, el programa tampoco podrá ejecutarla: que falle él.
    read.map_or(Kind::Other, |length| instruction::kind(&code[..length]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_two_equal_laps_are_a_wait() {
        for (seen, waits) in [
            (&[][..], false),
            (&[1], false),
            (&[1, 1], true),
            (&[1, 2, 3, 1], false),
            (&[1, 2, 3, 1, 2], false),
            (&[9, 1, 2, 3, 1, 2, 3], true),
            // El contador solo asoma a mitad de la vuelta.
            (&[1, 70, 3, 1, 71, 3, 1, 72, 3], false),
        ] {
            assert_eq!(ends_in_two_equal_laps(seen), waits, "{seen:?}");
        }
    }
}
