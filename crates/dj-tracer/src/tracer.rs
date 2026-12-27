//! El bucle: a quién le toca, qué pide y qué se le contesta.

mod timers;

use crate::calls::{self, Call, Limit, Plan};
use crate::instruction::Kind;
use crate::memory_map::shared_key;
use crate::ports::Ports;
use crate::proc_files::{self, Owner, Special};
use crate::runner::{Event, Runner, SYSCALL_SIZE, next_instruction};
use crate::stage::Gate;
use crate::status::{self, Signals};
use crate::watch::Watch;
use dj_core::{
    Act, AlarmId, FileTimes, Fingerprint, FutexKey, Next, Order, Outcome, Report, Settings, Sight,
    Slice, Stance, ThreadId, Wait, Wake, World,
};
use dj_sys::{Counter, Doorbell, Resume, Status, Stop, SyscallStop};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::time::Duration;
use timers::Timers;

const CLONE_VM: u64 = 0x100;
const CLONE_THREAD: u64 = 0x1_0000;
const CLONE_CHILD_CLEARTID: u64 = 0x20_0000;
/// Debajo de la pila hay 128 bytes que el programa puede estar usando.
const SCRATCH: u64 = 128 + 64;
/// Dónde está el azar que el kernel le da a cada programa al nacer.
const AT_RANDOM: u64 = 25;
/// Lo más que se contesta de una vez a `getrandom`; el programa ya cuenta con que le den menos.
const MAX_RANDOM: u64 = 1 << 20;
/// Lo que se espera a que el kernel haga algo por su cuenta antes de dar un bloqueo por bueno.
const GRACE: Duration = Duration::from_millis(50);
/// Dónde ve el programa la copia de un fichero especial de `/proc`.
const COPY: &str = "/dev/.dejavu-proc";
const LONGEST_PATH: usize = 128;
const PAGE: u64 = 4096;
/// Con lo que el kernel dice que una llamada se repite si el manejador de la señal lo pidió.
const RESTART: i64 = -512;
const MAX_LOG: usize = 200_000;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{action}: {source}")]
    Os {
        action: &'static str,
        source: io::Error,
    },
    #[error("thread {0} stopped where it should not: {1:?}")]
    Unexpected(ThreadId, Event),
    #[error("thread {0} is unknown")]
    Unknown(ThreadId),
}

type Result<T> = std::result::Result<T, Error>;

trait Doing<T> {
    fn doing(self, action: &'static str) -> Result<T>;
}

impl<T> Doing<T> for io::Result<T> {
    fn doing(self, action: &'static str) -> Result<T> {
        self.map_err(|source| Error::Os { action, source })
    }
}

/// Dónde se quedó un hilo la última vez que corrió.
#[derive(Clone, Copy, Debug)]
enum Position {
    /// En su código, con una señal por entregarle si no es cero.
    Program { signal: i32 },
    /// Ha pedido algo al sistema y aún no se ha atendido.
    Asking(Call),
    /// Espera a que se le conteste desde aquí.
    Waiting {
        call: Call,
        wait: Wait,
        /// Dónde dejar lo que faltaba si lo despiertan antes. Cero, en ningún sitio.
        rest: u64,
    },
    /// Su llamada no pudo seguir y se volverá a hacer.
    Again {
        call: Call,
        until: Option<Duration>,
        /// Lo que contesta la llamada si se acaba el tiempo.
        expired: i64,
        /// Lo que contesta si la corta una señal.
        cut: i64,
    },
    /// Ha prestado su memoria a un hijo.
    Lending(Call),
}

#[derive(Debug)]
struct Thread {
    tid: i32,
    process: i32,
    position: Position,
    /// Se crea cuando hace falta.
    counter: Option<Counter>,
    /// Donde el kernel escribe un cero cuando el hilo acaba, y avisa a quien lo mire.
    clear_on_exit: u64,
    /// El último turno que tuvo.
    ran: u64,
}

#[derive(Debug)]
struct Process {
    /// Cambia al ejecutar otro programa, y la comparte quien comparta la memoria.
    memory: u64,
    /// El hilo con el que empezó.
    first: ThreadId,
    threads: BTreeSet<ThreadId>,
    /// Quien le ha prestado la memoria.
    lender: Option<ThreadId>,
    /// Cuándo nació, desde que empezó la ejecución.
    born: Duration,
    /// Su primer hilo ha acabado antes que los demás.
    headless: bool,
}

/// Qué ha pasado en un turno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    Continue,
    Yielded,
    Finished(Outcome),
}

pub struct Tracer<'a> {
    settings: &'a Settings,
    world: World,
    runner: Runner<'a>,
    threads: BTreeMap<ThreadId, Thread>,
    processes: BTreeMap<i32, Process>,
    main: i32,
    memories: u64,
    fingerprint: Fingerprint,
    file_times: FileTimes,
    ports: Ports,
    timers: Timers,
    /// Alguna vez se ha mandado una señal.
    signaled: bool,
    steps: u64,
    cuts: u64,
    refused: BTreeSet<String>,
    absent: BTreeSet<String>,
    /// Programas que sí estaban, quizá después de buscarlos en otras carpetas.
    present: BTreeSet<String>,
    /// El de la llamada en marcha: si se ejecuta, la ruta que se pidió ya no está en memoria.
    launching: Option<String>,
    log: Vec<String>,
    watch: Option<Watch>,
    /// El último hilo que recibió una señal, y cuál, si se está mirando.
    struck: Option<(i32, Sight)>,
    /// El primer hilo aún tiene que salir del `exec` en el que se le paró.
    in_exec: bool,
    /// El último turno acabó soltando la CPU.
    yielding: bool,
    /// Ya se le ha dado tiempo al kernel y nadie ha avanzado desde entonces.
    last_chance: bool,
    /// No se pudo ni ejecutar.
    never_started: Option<Outcome>,
}

impl<'a> Tracer<'a> {
    /// Deja el programa parado en su primera instrucción.
    pub fn new(
        settings: &'a Settings,
        world: World,
        main: i32,
        doorbell: &'a Doorbell,
        gate: Gate,
    ) -> Result<Self> {
        dj_sys::seize(main).doing("following the program")?;
        let runner = Runner::new(doorbell, settings.margin).doing("watching the processor")?;
        let mut tracer = Self {
            settings,
            world,
            runner,
            threads: BTreeMap::new(),
            processes: BTreeMap::new(),
            main,
            memories: 0,
            fingerprint: Fingerprint::default(),
            file_times: FileTimes::new(Duration::from_secs(settings.date)),
            ports: Ports::new(),
            timers: Timers::default(),
            signaled: false,
            steps: 0,
            cuts: 0,
            refused: BTreeSet::new(),
            absent: BTreeSet::new(),
            present: BTreeSet::new(),
            launching: None,
            log: Vec::new(),
            watch: None,
            struck: None,
            in_exec: true,
            yielding: false,
            last_chance: false,
            never_started: None,
        };
        let first = tracer.add_thread(main, main)?;
        gate.open().doing("starting the program")?;
        // Hasta el `exec` corre código del trazador, que no tiene que repetirse.
        loop {
            match tracer.runner.watch(main, Resume::Free) {
                Ok(Event::Stopped(Stop::Exec)) => break,
                Ok(Event::Stopped(Stop::Exit)) => {
                    dj_sys::resume(main, Resume::Free, 0).doing("ending the program")?;
                }
                Ok(Event::Stopped(Stop::Signal(signal))) => {
                    dj_sys::resume(main, Resume::Free, signal).doing("starting the program")?;
                }
                // Aún espera a que se abra la puerta.
                Ok(Event::Asleep) => {}
                Ok(Event::Gone(Status::Exited(code))) => {
                    tracer.never_started = Some(Outcome::Exited(code));
                    return Ok(tracer);
                }
                Ok(event) => return Err(Error::Unexpected(first, event)),
                Err(source) => {
                    let action = "starting the program";
                    return Err(Error::Os { action, source });
                }
            }
        }
        tracer.replaced(first)?;
        Ok(tracer)
    }

    /// Sigue hasta que acabe o, con `pause_at`, hasta que lleve esos turnos. Se puede volver a llamar tras una pausa.
    pub fn run(&mut self, pause_at: Option<u64>) -> Result<Outcome> {
        if let Some(outcome) = self.never_started {
            return Ok(outcome);
        }
        let outcome = self.advance(pause_at)?;
        self.watch_the_end(outcome)?;
        Ok(outcome)
    }

    fn advance(&mut self, pause_at: Option<u64>) -> Result<Outcome> {
        loop {
            if pause_at.is_some_and(|step| self.steps >= step) {
                return Ok(Outcome::Paused);
            }
            self.steps += 1;
            if self.steps > self.settings.max_steps {
                return Ok(Outcome::TooLong);
            }
            self.deliver_timers()?;
            let (id, wake) = match self.world.next(self.yielding) {
                Next::Run(id, wake) => (id, wake),
                Next::Ring(alarm) => {
                    self.ring(alarm)?;
                    self.last_chance = false;
                    continue;
                }
                Next::Deadlock if self.last_chance => return Ok(Outcome::Deadlock),
                Next::Deadlock => {
                    // El kernel también hace cosas solo, como reintentar un envío.
                    self.last_chance = true;
                    std::thread::sleep(GRACE);
                    self.world.changed();
                    continue;
                }
            };
            if let Some(thread) = self.threads.get_mut(&id) {
                thread.ran = self.steps;
            }
            if let Some(watch) = &mut self.watch {
                watch.begin(self.steps, id);
            }
            let turn = self.turn(id, wake)?;
            // La señal pudo llegar cuando iba a hacer la llamada en la que ahora espera.
            if self.world.is_waiting(id) && self.is_due(id)? {
                self.world.interrupt(id);
            }
            self.watch_the_turn(id)?;
            match turn {
                Turn::Continue => self.yielding = false,
                Turn::Yielded => self.yielding = true,
                Turn::Finished(outcome) => return Ok(outcome),
            }
        }
    }

    /// Prepara lo que haga falta para seguir en un clon de la máquina en la que se paró.
    pub fn wake_up(&mut self, order: Order) -> Result<()> {
        // mitosis pone en hora a cada clon, y con esa hora las fechas de los ficheros no dirían nada.
        dj_sys::set_kernel_clock(self.file_times.current()).doing("dating files")?;
        if let Some(future) = order.future {
            self.world.branch(future);
        }
        if let Some(turns) = order.watch {
            self.watch = Some(Watch::new(turns));
            let before = self.look_at_everyone()?;
            if let Some(watch) = &mut self.watch {
                watch.trace.before = before;
            }
        }
        self.runner
            .start_over(order.margin)
            .doing("watching the processor")
    }

    /// Dónde está un hilo parado, si se está mirando y sigue vivo.
    fn look_at(&mut self, id: ThreadId) -> Result<Option<Sight>> {
        let (Some(watch), Some(thread)) = (&mut self.watch, self.threads.get(&id)) else {
            return Ok(None);
        };
        let in_a_call = |call: &Call| {
            let mut registers = call.registers;
            // Ya ha pasado de la instrucción que la hace.
            registers.rip -= SYSCALL_SIZE;
            (calls::name(call.number()), registers)
        };
        let (stance, registers) = match &thread.position {
            Position::Program { .. } => {
                let registers = dj_sys::registers(thread.tid).doing("reading registers")?;
                (Stance::Running, registers)
            }
            Position::Asking(call) => {
                let (name, registers) = in_a_call(call);
                (Stance::Asking(name), registers)
            }
            Position::Waiting { call, .. }
            | Position::Again { call, .. }
            | Position::Lending(call) => {
                let (name, registers) = in_a_call(call);
                (Stance::Waiting(name), registers)
            }
        };
        let place = watch
            .place(thread.tid, &self.settings.root, &registers)
            .doing("looking at where a thread is")?;
        let process = self.processes.get(&thread.process);
        Ok(Some(Sight {
            thread: id,
            process: process.map_or(id, |process| process.first),
            ran: thread.ran,
            stance,
            place,
        }))
    }

    fn look_at_everyone(&mut self) -> Result<Vec<Sight>> {
        let ids: Vec<_> = self.threads.keys().copied().collect();
        let sights = ids
            .into_iter()
            .filter_map(|id| self.look_at(id).transpose());
        sights.collect()
    }

    fn watch_the_turn(&mut self, id: ThreadId) -> Result<()> {
        if self.watch.as_mut().and_then(Watch::turn).is_none() {
            return Ok(());
        }
        let after = self.look_at(id)?;
        if let Some(turn) = self.watch.as_mut().and_then(Watch::turn) {
            turn.after = after;
        }
        Ok(())
    }

    /// Quien acaba por su cuenta ya no está para mirarlo, y lo que explica su final es lo de antes.
    fn watch_the_end(&mut self, outcome: Outcome) -> Result<()> {
        if self.watch.is_none() {
            return Ok(());
        }
        let ending = match outcome {
            Outcome::Deadlock | Outcome::TooLong => self.look_at_everyone()?,
            Outcome::Killed(signal) => {
                let struck = self.struck.take();
                struck
                    .filter(|(last, _)| *last == signal)
                    .map(|(_, sight)| sight)
                    .into_iter()
                    .collect()
            }
            Outcome::Exited(_) | Outcome::Paused => Vec::new(),
        };
        if let Some(watch) = &mut self.watch {
            watch.trace.ending = ending;
        }
        Ok(())
    }

    pub fn report(&self, outcome: Outcome, output: &[u8]) -> Report {
        let mut fingerprint = self.fingerprint.clone();
        fingerprint.add_bytes(output);
        let elapsed = self.world.clock().elapsed().as_nanos();
        Report {
            outcome,
            fingerprint: fingerprint.value(),
            steps: self.steps,
            cuts: self.cuts,
            threads: self.world.born().into(),
            nanoseconds: u64::try_from(elapsed).unwrap_or(u64::MAX),
            missed: self.runner.missed,
            doubtful: self.runner.doubtful,
            refused: self.refused.iter().cloned().collect(),
            absent: self.absent.difference(&self.present).cloned().collect(),
            log: self.log.clone(),
            trace: self.watch.as_ref().map(|watch| watch.trace.clone()),
        }
    }

    fn thread(&self, id: ThreadId) -> Result<&Thread> {
        self.threads.get(&id).ok_or(Error::Unknown(id))
    }

    fn put(&mut self, id: ThreadId, position: Position) -> Result<()> {
        let thread = self.threads.get_mut(&id).ok_or(Error::Unknown(id))?;
        thread.position = position;
        Ok(())
    }

    /// Todo lo que pasa entra en la huella; en el registro, solo si se pidió.
    fn note(&mut self, id: ThreadId, values: &[u64], act: impl FnOnce() -> Act) {
        self.fingerprint.add(&[id.into()]);
        self.fingerprint.add(values);
        let logs = self.settings.log && self.log.len() < MAX_LOG;
        if !logs && self.watch.is_none() {
            return;
        }
        let act = act();
        if logs {
            self.log.push(format!("{id}: {act}"));
        }
        if let Some(watch) = &mut self.watch {
            watch.act(act);
        }
    }

    /// Un temporizador no es de ningún hilo.
    fn note_ring(&mut self, alarm: AlarmId) {
        self.fingerprint.add(&[alarm.into()]);
        if self.settings.log && self.log.len() < MAX_LOG {
            self.log.push(format!("timer {alarm} expires"));
        }
    }

    fn add_thread(&mut self, tid: i32, process: i32) -> Result<ThreadId> {
        let id = self.world.spawn();
        let thread = Thread {
            tid,
            process,
            position: Position::Program { signal: 0 },
            counter: None,
            clear_on_exit: 0,
            ran: 0,
        };
        self.threads.insert(id, thread);
        let born = self.world.clock().elapsed();
        let process = self.processes.entry(process).or_insert_with(|| Process {
            born,
            memory: 0,
            first: id,
            threads: BTreeSet::new(),
            lender: None,
            headless: false,
        });
        process.threads.insert(id);
        Ok(id)
    }

    fn turn(&mut self, id: ThreadId, wake: Wake) -> Result<Turn> {
        match self.thread(id)?.position {
            Position::Program { signal } => self.run_program(id, signal),
            Position::Asking(call) => self.attend(id, call),
            Position::Waiting { call, wait, rest } => {
                let result = match (wait, wake) {
                    // Era para todo el proceso, y otro hilo se ha adelantado.
                    (_, Wake::Interrupted) if !self.is_due(id)? => {
                        self.world.wait(id, wait);
                        return Ok(Turn::Continue);
                    }
                    (Wait::Futex { until: None, .. }, Wake::Interrupted) => {
                        return self.take_back_futex(id, &call);
                    }
                    (_, Wake::Interrupted) => {
                        if let Wait::Sleep { until } = wait
                            && rest != 0
                        {
                            let left = until.saturating_sub(self.world.clock().elapsed());
                            // Si no se puede escribir, el kernel tampoco podría: da igual.
                            let _ = self.write(id, rest, &calls::timespec(left));
                        }
                        -i64::from(libc::EINTR)
                    }
                    (Wait::Futex { .. }, Wake::TimedOut) => -i64::from(libc::ETIMEDOUT),
                    _ => 0,
                };
                self.answer(id, &call, result)
            }
            Position::Again {
                call,
                until,
                expired,
                cut,
            } => {
                let last = wake == Wake::TimedOut;
                self.repeat(id, &call, until, expired, cut, last)
            }
            Position::Lending(call) => {
                let tid = self.thread(id)?.tid;
                let event = self.runner.go(tid, Resume::ToSyscall, 0);
                self.finish(id, &call, event.doing("ending a vfork")?)
            }
        }
    }

    fn run_program(&mut self, id: ThreadId, signal: i32) -> Result<Turn> {
        let slice = self.world.slice();
        let thread = self.threads.get_mut(&id).ok_or(Error::Unknown(id))?;
        let tid = thread.tid;
        if std::mem::take(&mut self.in_exec) {
            // Para ahí mismo, sin llegar a su código. Es siempre un turno entero: yendo instrucción a instrucción esa
            // salida no se ve, y habría un turno más o uno menos según cómo se le fuera a cortar. Los hilos que nacen
            // después no pasan por aquí: ya han salido de su llamada, y correrían sin límite.
            let event = self.runner.go_awake(tid, Resume::ToSyscall, signal);
            return self.after_running(id, slice, event.doing("starting the program")?);
        }
        let mut walk = None;
        if let Some(watch) = &mut self.watch
            && let Some(steps) = watch.walk()
        {
            let modules = watch.modules(tid, &self.settings.root);
            walk = Some((steps, modules.doing("looking at where a thread is")?));
        }
        let steps = walk.as_mut().map(|(walk, _)| walk);
        let event = self
            .runner
            .run(tid, &mut thread.counter, slice, signal, steps);
        if let (Some(watch), Some((walk, modules))) = (&mut self.watch, walk) {
            watch.walked(walk, modules);
        }
        self.after_running(id, slice, event.doing("running the program")?)
    }

    fn after_running(&mut self, id: ThreadId, slice: Option<Slice>, event: Event) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        let position = match event {
            Event::Cut(reason) => {
                if let Some(slice) = slice {
                    self.world.cut(slice, reason);
                }
                self.cuts += 1;
                let registers = dj_sys::registers(tid).doing("reading registers")?;
                let place = [registers.rip, registers.rsp, registers.rax];
                self.note(id, &place, || Act::Cut {
                    address: registers.rip,
                    rax: registers.rax,
                    slice,
                    reason,
                });
                self.put(id, Position::Program { signal: 0 })?;
                // Cortarlo para devolverle la CPU no serviría de nada.
                return Ok(Turn::Yielded);
            }
            Event::Stopped(Stop::Syscall) => {
                let side = dj_sys::syscall_stop(tid).doing("looking at a call")?;
                if side == SyscallStop::Entry {
                    let registers = dj_sys::registers(tid).doing("reading registers")?;
                    Position::Asking(Call { registers })
                } else {
                    // El programa empieza saliendo del `exec`.
                    Position::Program { signal: 0 }
                }
            }
            Event::Stopped(Stop::Signal(signal)) => {
                let cycles = signal == libc::SIGSEGV && self.read_cycles(id, tid)?;
                if !cycles {
                    let registers = dj_sys::registers(tid).doing("reading registers")?;
                    self.note(id, &[signal as u64, registers.rip], || Act::Signal {
                        number: signal,
                        address: registers.rip,
                    });
                    self.struck = self.look_at(id)?.map(|sight| (signal, sight));
                }
                Position::Program {
                    signal: if cycles { 0 } else { signal },
                }
            }
            Event::Stopped(Stop::Exit) => return self.end(id),
            event => return Err(Error::Unexpected(id, event)),
        };
        self.put(id, position)?;
        Ok(Turn::Continue)
    }

    /// El contador de ciclos está prohibido, así que leerlo llega aquí como un fallo de memoria.
    fn read_cycles(&mut self, id: ThreadId, tid: i32) -> Result<bool> {
        let kind = next_instruction(tid).doing("reading the program")?;
        let Kind::ReadCycles(with_processor) = kind else {
            return Ok(false);
        };
        let now = self.world.read_clock().monotonic().as_nanos() as u64;
        let mut registers = dj_sys::registers(tid).doing("reading registers")?;
        registers.rax = now & 0xffff_ffff;
        registers.rdx = now >> 32;
        registers.rip += 2;
        if with_processor {
            registers.rcx = 0;
            registers.rip += 1;
        }
        dj_sys::set_registers(tid, &registers).doing("answering a clock")?;
        self.note(id, &[now], || Act::Cycles(now));
        Ok(true)
    }

    fn write(&self, id: ThreadId, address: u64, data: &[u8]) -> io::Result<()> {
        let tid = self.threads.get(&id).map_or(0, |thread| thread.tid);
        dj_sys::write_memory(tid, address, data)
    }

    /// Contesta sin que la llamada llegue al kernel.
    fn answer(&mut self, id: ThreadId, call: &Call, result: i64) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        let mut registers = call.registers;
        // Con un número que no existe el kernel no toca la respuesta.
        registers.orig_rax = u64::MAX;
        registers.rax = result as u64;
        dj_sys::set_registers(tid, &registers).doing("answering a call")?;
        match self.runner.go_awake(tid, Resume::ToSyscall, 0) {
            Ok(Event::Stopped(Stop::Syscall)) => {}
            Ok(Event::Stopped(Stop::Exit)) => return self.end(id),
            Ok(event) => return Err(Error::Unexpected(id, event)),
            Err(source) => {
                let action = "answering a call";
                return Err(Error::Os { action, source });
            }
        }
        self.note_result(id, call, result);
        self.last_chance = false;
        self.put(id, Position::Program { signal: 0 })?;
        Ok(Turn::Continue)
    }

    fn note_result(&mut self, id: ThreadId, call: &Call, result: i64) {
        let number = call.number();
        self.note(id, &[number as u64, result as u64], || Act::Call {
            name: calls::name(number),
            arguments: [0, 1, 2, 3].map(|index| call.argument(index)),
            result,
        });
    }

    /// Como `answer` con lo que devuelva `write`, o con su error si la memoria que dio el programa no vale.
    fn answer_with(
        &mut self,
        id: ThreadId,
        call: &Call,
        write: impl FnOnce(&mut Self) -> io::Result<i64>,
    ) -> Result<Turn> {
        let result = write(self)
            .unwrap_or_else(|error| -i64::from(error.raw_os_error().unwrap_or(libc::EFAULT)));
        self.answer(id, call, result)
    }

    fn attend(&mut self, id: ThreadId, call: Call) -> Result<Turn> {
        self.world.called_system();
        match calls::plan(&call) {
            Plan::Pass => {
                if call.number() == libc::SYS_set_tid_address {
                    let thread = self.threads.get_mut(&id).ok_or(Error::Unknown(id))?;
                    thread.clear_on_exit = call.argument(0);
                }
                let closes = self.closes_a_timer(self.thread(id)?.tid, &call);
                let turn = self.pass(id, &call, None)?;
                if closes {
                    self.drop_closed_timers().doing("closing a timer")?;
                }
                self.world.changed();
                Ok(turn)
            }
            Plan::Open(argument) => self.open(id, &call, argument),
            Plan::Exec => {
                let turn = self.execute(id, &call)?;
                self.world.changed();
                Ok(turn)
            }
            Plan::PassQuietly => {
                let tid = self.thread(id)?.tid;
                let event = self.runner.go_awake(tid, Resume::ToSyscall, 0);
                self.finish(id, &call, event.doing("passing a call")?)
            }
            Plan::Signal => {
                let turn = self.pass(id, &call, None)?;
                if turn != Turn::Continue {
                    return Ok(turn);
                }
                // Hay quien espera señales sin que lo corten, como `sigwait`.
                self.world.changed();
                self.announce_signals()?;
                self.collect_killed(id)
            }
            Plan::Poll(limit) => {
                let tid = self.thread(id)?.tid;
                match limit.read(tid, &call) {
                    Ok(wanted) => {
                        let now = self.world.clock().elapsed();
                        let until = wanted.map(|wanted| now.saturating_add(wanted));
                        let last = wanted.is_some_and(|wanted| wanted.is_zero());
                        self.poll(id, &call, limit, until, last)
                    }
                    // Que se lo diga el kernel, que sabe qué error toca.
                    Err(_) => self.pass(id, &call, None),
                }
            }
            Plan::Exit => {
                let tid = self.thread(id)?.tid;
                self.note(id, &[call.number() as u64, call.argument(0)], || {
                    Act::Exit {
                        name: calls::name(call.number()),
                        code: call.argument(0),
                    }
                });
                match self.runner.go(tid, Resume::ToSyscall, 0) {
                    Ok(Event::Stopped(Stop::Exit)) => self.end(id),
                    Ok(event) => Err(Error::Unexpected(id, event)),
                    Err(source) => {
                        let action = "ending a thread";
                        Err(Error::Os { action, source })
                    }
                }
            }
            Plan::Futex => self.futex(id, &call),
            Plan::Timer => self.attend_timer(id, &call),
            Plan::ClockGettime => self.answer_with(id, &call, |this| {
                let clock = this.world.read_clock();
                let time = match call.argument(0) as i32 {
                    libc::CLOCK_REALTIME | libc::CLOCK_REALTIME_COARSE | libc::CLOCK_TAI => {
                        clock.realtime()
                    }
                    libc::CLOCK_MONOTONIC
                    | libc::CLOCK_MONOTONIC_RAW
                    | libc::CLOCK_MONOTONIC_COARSE
                    | libc::CLOCK_BOOTTIME => clock.monotonic(),
                    _ => clock.elapsed(),
                };
                this.write(id, call.argument(1), &calls::timespec(time))?;
                Ok(0)
            }),
            Plan::Gettimeofday => self.answer_with(id, &call, |this| {
                let time = this.world.read_clock().realtime();
                if call.argument(0) != 0 {
                    let bytes = calls::pair(time.as_secs(), time.subsec_micros().into());
                    this.write(id, call.argument(0), &bytes)?;
                }
                Ok(0)
            }),
            Plan::Time => self.answer_with(id, &call, |this| {
                let seconds = this.world.read_clock().realtime().as_secs();
                if call.argument(0) != 0 {
                    this.write(id, call.argument(0), &seconds.to_ne_bytes())?;
                }
                Ok(seconds as i64)
            }),
            Plan::Sleep { clock, request } => self.sleep(id, call, clock, request),
            Plan::Random => self.answer_with(id, &call, |this| {
                let mut bytes = vec![0; call.argument(1).min(MAX_RANDOM) as usize];
                this.world.fill_random(&mut bytes);
                this.write(id, call.argument(0), &bytes)?;
                Ok(bytes.len() as i64)
            }),
            Plan::Yield => {
                self.answer(id, &call, 0)?;
                Ok(Turn::Yielded)
            }
            Plan::Affinity => self.answer_with(id, &call, |this| {
                let cpus = this.settings.cpus.clamp(1, 63);
                this.write(id, call.argument(2), &((1_u64 << cpus) - 1).to_ne_bytes())?;
                Ok(8)
            }),
            Plan::Nothing => self.answer(id, &call, 0),
            Plan::Zeros { argument, size } => self.answer_with(id, &call, |this| {
                this.write(id, call.argument(argument), &vec![0; size])?;
                Ok(0)
            }),
            Plan::Cpu => self.answer_with(id, &call, |this| {
                for argument in [0, 1] {
                    if call.argument(argument) != 0 {
                        this.write(id, call.argument(argument), &[0; 4])?;
                    }
                }
                Ok(0)
            }),
            Plan::Times => self.answer_with(id, &call, |this| {
                if call.argument(0) != 0 {
                    this.write(id, call.argument(0), &[0; 32])?;
                }
                let elapsed = this.world.read_clock().monotonic();
                Ok((elapsed.as_millis() / 10) as i64)
            }),
            Plan::Sysinfo => self.answer_with(id, &call, |this| {
                let mut words = [0_u64; 14];
                words[0] = this.world.clock().monotonic().as_secs();
                (words[4], words[5]) = (proc_files::MEMORY, proc_files::FREE_MEMORY);
                let mut bytes: Vec<u8> = words.iter().flat_map(|word| word.to_ne_bytes()).collect();
                // Unidad de las cifras de memoria, en bytes.
                bytes[104..108].copy_from_slice(&1_u32.to_ne_bytes());
                this.write(id, call.argument(0), &bytes)?;
                Ok(0)
            }),
            Plan::Refuse => self.refuse(id, &call, calls::name(call.number())),
        }
    }

    fn refuse(&mut self, id: ThreadId, call: &Call, name: String) -> Result<Turn> {
        self.refused.insert(name);
        self.answer(id, call, -i64::from(libc::ENOSYS))
    }

    fn sleep(
        &mut self,
        id: ThreadId,
        call: Call,
        clock: Option<usize>,
        request: usize,
    ) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        let wanted = match calls::read_timespec(tid, call.argument(request)) {
            Ok(wanted) => wanted,
            Err(error) => {
                let code = error.raw_os_error().unwrap_or(libc::EFAULT);
                // `clock_nanosleep` devuelve el error igual que las demás: es glibc quien le cambia el signo.
                return self.answer(id, &call, -i64::from(code));
            }
        };
        let absolute = clock.is_some() && call.argument(1) & 1 != 0;
        let until = if absolute {
            let realtime = clock.is_some_and(|index| call.argument(index) == 0);
            self.world.clock().since_start(wanted, realtime)
        } else {
            self.world.clock().elapsed().saturating_add(wanted)
        };
        let rest = if absolute {
            0
        } else {
            call.argument(request + 1)
        };
        let wait = Wait::Sleep { until };
        self.world.wait(id, wait);
        self.put(id, Position::Waiting { call, wait, rest })?;
        Ok(Turn::Continue)
    }

    fn key(&self, id: ThreadId, address: u64, private: bool) -> io::Result<FutexKey> {
        let thread = self.threads.get(&id);
        let (tid, process) = thread.map_or((0, 0), |thread| (thread.tid, thread.process));
        if !private && let Some(key) = shared_key(tid, address)? {
            return Ok(key);
        }
        let memory = self.processes.get(&process).map_or(0, |found| found.memory);
        Ok(FutexKey::Private { memory, address })
    }

    /// Los futex los lleva `World`: el kernel despertaría a los hilos en un orden que no decide la semilla.
    fn futex(&mut self, id: ThreadId, call: &Call) -> Result<Turn> {
        let operation = call.argument(1) as i32;
        let command = operation & !(libc::FUTEX_PRIVATE_FLAG | libc::FUTEX_CLOCK_REALTIME);
        let private = operation & libc::FUTEX_PRIVATE_FLAG != 0;
        let (address, value) = (call.argument(0), call.argument(2) as u32);
        let count = value.min(i32::MAX as u32);
        match command {
            libc::FUTEX_WAIT | libc::FUTEX_WAIT_BITSET => {
                let with_mask = command == libc::FUTEX_WAIT_BITSET;
                let realtime = operation & libc::FUTEX_CLOCK_REALTIME != 0;
                let mask = if with_mask {
                    call.argument(5) as u32
                } else {
                    u32::MAX
                };
                match self.prepare_wait(id, call, private, with_mask, realtime) {
                    Ok(Some((key, until))) => {
                        let wait = Wait::Futex { key, mask, until };
                        self.world.wait(id, wait);
                        let (call, rest) = (*call, 0);
                        self.put(id, Position::Waiting { call, wait, rest })?;
                        Ok(Turn::Continue)
                    }
                    Ok(None) => self.answer(id, call, -i64::from(libc::EAGAIN)),
                    Err(error) => {
                        let code = error.raw_os_error().unwrap_or(libc::EFAULT);
                        self.answer(id, call, -i64::from(code))
                    }
                }
            }
            libc::FUTEX_WAKE | libc::FUTEX_WAKE_BITSET => {
                let mask = if command == libc::FUTEX_WAKE_BITSET {
                    call.argument(5) as u32
                } else {
                    u32::MAX
                };
                self.answer_with(id, call, |this| {
                    let key = this.key(id, address, private)?;
                    Ok(this.world.wake_futex(key, mask, count).into())
                })
            }
            libc::FUTEX_REQUEUE | libc::FUTEX_CMP_REQUEUE => self.answer_with(id, call, |this| {
                let tid = this.threads.get(&id).map_or(0, |thread| thread.tid);
                let expected = call.argument(5) as u32;
                if command == libc::FUTEX_CMP_REQUEUE && dj_sys::read_u32(tid, address)? != expected
                {
                    return Err(io::Error::from_raw_os_error(libc::EAGAIN));
                }
                let from = this.key(id, address, private)?;
                let to = this.key(id, call.argument(4), private)?;
                let woken = this.world.wake_futex(from, u32::MAX, count);
                let limit = (call.argument(3) as u32).min(i32::MAX as u32);
                let moved = this.world.move_futex(from, to, limit);
                Ok(i64::from(woken) + i64::from(moved))
            }),
            libc::FUTEX_WAKE_OP => self.answer_with(id, call, |this| {
                let tid = this.threads.get(&id).map_or(0, |thread| thread.tid);
                let second = call.argument(4);
                let old = dj_sys::read_u32(tid, second)?;
                let (new, wakes) = wake_op(call.argument(5) as u32, old);
                this.write(id, second, &new.to_ne_bytes())?;
                let first = this.key(id, address, private)?;
                let mut woken = this.world.wake_futex(first, u32::MAX, count);
                if wakes {
                    let second = this.key(id, second, private)?;
                    let limit = (call.argument(3) as u32).min(i32::MAX as u32);
                    woken += this.world.wake_futex(second, u32::MAX, limit);
                }
                Ok(woken.into())
            }),
            _ => self.refuse(id, call, format!("futex operation {command}")),
        }
    }

    /// Nada si el valor ya ha cambiado y no hay que esperar.
    fn prepare_wait(
        &self,
        id: ThreadId,
        call: &Call,
        private: bool,
        absolute: bool,
        realtime: bool,
    ) -> io::Result<Option<(FutexKey, Option<Duration>)>> {
        let tid = self.threads.get(&id).map_or(0, |thread| thread.tid);
        let address = call.argument(0);
        if dj_sys::read_u32(tid, address)? != call.argument(2) as u32 {
            return Ok(None);
        }
        let until = if call.argument(3) == 0 {
            None
        } else {
            let wanted = calls::read_timespec(tid, call.argument(3))?;
            Some(if absolute {
                self.world.clock().since_start(wanted, realtime)
            } else {
                self.world.clock().elapsed().saturating_add(wanted)
            })
        };
        Ok(Some((self.key(id, address, private)?, until)))
    }

    /// Pone el reloj del kernel en un hueco nuevo, para saber después de cuándo es lo que se escriba.
    fn date_files(&mut self) -> Result<()> {
        let now = self.world.clock().realtime();
        if let Some(date) = self.file_times.open(now) {
            dj_sys::set_kernel_clock(date).doing("dating files")?;
        }
        Ok(())
    }

    /// Cambia de programa. Si no lo consigue, todo sigue como estaba.
    fn execute(&mut self, id: ThreadId, call: &Call) -> Result<Turn> {
        let Thread { tid, process, .. } = *self.thread(id)?;
        if call.number() == libc::SYS_execve {
            self.launching = self.program_name(tid, call.argument(0));
        }
        let siblings = self.threads.values().filter(|it| it.process == process);
        let others: Vec<_> = siblings.map(|it| it.tid).filter(|it| *it != tid).collect();
        if others.is_empty() && tid == process {
            return self.pass(id, call, None);
        }
        self.date_files()?;
        let (number, event) = self
            .runner
            .replace(tid, process, &others)
            .doing("running another program")?;
        if number != tid || event == Event::Stopped(Stop::Exec) {
            self.take_over(id)?;
        }
        self.finish(id, call, event)
    }

    /// De su proceso solo queda este hilo, que pasa a ser el primero.
    fn take_over(&mut self, id: ThreadId) -> Result<()> {
        let thread = self.threads.get_mut(&id).ok_or(Error::Unknown(id))?;
        let pid = thread.process;
        thread.tid = pid;
        let process = self.processes.get_mut(&pid).ok_or(Error::Unknown(id))?;
        process.headless = false;
        let mut others = process.threads.clone();
        others.remove(&id);
        for other in others {
            self.forget(other);
        }
        Ok(())
    }

    /// La deja llegar al kernel. Si se queda esperando, la saca y la repetirá más tarde: así ningún hilo queda
    /// dentro del kernel, donde el orden de los que despiertan no lo decide la semilla.
    fn pass(
        &mut self,
        id: ThreadId,
        call: &Call,
        expiry: Option<(Duration, bool)>,
    ) -> Result<Turn> {
        let Thread { tid, process, .. } = *self.thread(id)?;
        self.date_files()?;
        if calls::may_take_a_port(call) {
            self.ports.offer().doing("choosing a port")?;
        }
        self.count_laps(tid, call).doing("reading a timer")?;
        let mut event = self
            .runner
            .go(tid, Resume::ToSyscall, 0)
            .doing("passing a call")?;
        if event != Event::Asleep {
            return self.finish(id, call, event);
        }
        dj_sys::interrupt(tid).doing("taking back a call")?;
        while event == Event::Asleep {
            event = self
                .runner
                .watch(tid, Resume::ToSyscall)
                .doing("taking back a call")?;
        }
        if event != Event::Stopped(Stop::Syscall) {
            return self.finish(id, call, event);
        }
        let result = dj_sys::registers(tid).doing("reading registers")?.rax as i64;
        if !is_interruption(result) {
            return self.finish(id, call, event);
        }
        let expired = -i64::from(libc::EAGAIN);
        let until = match expiry {
            Some((_, true)) => return self.settle(id, call, expired),
            Some((until, false)) => Some(until),
            None => {
                let limit = calls::socket_of(call).map(|sending| {
                    dj_sys::socket_timeout(process, call.argument(0) as i32, sending)
                });
                let limit = limit.transpose().doing("asking a socket for its limit")?;
                let now = self.world.clock().elapsed();
                limit.flatten().map(|limit| now.saturating_add(limit))
            }
        };
        self.park(id, call, until, expired, result)
    }

    /// Deja al hilo a punto de repetir la llamada. `cut` es lo que dijo el kernel al cortarla.
    fn rewind(
        &mut self,
        id: ThreadId,
        call: &Call,
        until: Option<Duration>,
        expired: i64,
        cut: i64,
    ) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        let mut registers = call.registers;
        registers.rax = registers.orig_rax;
        registers.rip -= SYSCALL_SIZE;
        dj_sys::set_registers(tid, &registers).doing("taking back a call")?;
        let position = Position::Again {
            call: *call,
            until,
            expired,
            cut: if is_repeatable(cut) {
                cut
            } else {
                -i64::from(libc::EINTR)
            },
        };
        self.put(id, position)?;
        Ok(Turn::Continue)
    }

    /// Como `rewind`, pero no la repetirá hasta que otro haga algo.
    fn park(
        &mut self,
        id: ThreadId,
        call: &Call,
        until: Option<Duration>,
        expired: i64,
        cut: i64,
    ) -> Result<Turn> {
        self.world.wait(id, Wait::Retry { until });
        self.rewind(id, call, until, expired, cut)
    }

    /// Una señal corta un `futex` sin límite. Si su manejador lo pidió, el kernel lo repetirá después.
    fn take_back_futex(&mut self, id: ThreadId, call: &Call) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        let mut registers = call.registers;
        registers.orig_rax = u64::MAX;
        dj_sys::set_registers(tid, &registers).doing("taking back a call")?;
        let event = self.runner.go_awake(tid, Resume::ToSyscall, 0);
        match event.doing("taking back a call")? {
            Event::Stopped(Stop::Syscall) => {}
            Event::Stopped(Stop::Exit) => return self.end(id),
            event => return Err(Error::Unexpected(id, event)),
        }
        self.rewind(id, call, None, 0, RESTART)?;
        self.repeat(id, call, None, 0, RESTART, false)
    }

    /// Vuelve a hacer una llamada que se quedó a medias.
    fn repeat(
        &mut self,
        id: ThreadId,
        call: &Call,
        until: Option<Duration>,
        expired: i64,
        cut: i64,
        last: bool,
    ) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        let mut signal = 0;
        loop {
            let event = self.runner.go(tid, Resume::ToSyscall, signal);
            match event.doing("repeating a call")? {
                Event::Stopped(Stop::Syscall) => {
                    let side = dj_sys::syscall_stop(tid).doing("looking at a call")?;
                    if side == SyscallStop::Entry {
                        break;
                    }
                    signal = 0;
                }
                Event::Stopped(Stop::Signal(arrived)) => {
                    let signals = Signals::of(tid).doing("looking at signals")?;
                    if signals.catches(arrived) && creates(call) {
                        // Estas no las corta una señal: se hacen después de atenderla.
                        self.put(id, Position::Program { signal: arrived })?;
                        return Ok(Turn::Continue);
                    }
                    if signals.catches(arrived) {
                        // La llamada acaba aquí. Si `cut` es de las que se repiten, el kernel mira si el manejador
                        // lo pidió, y si no le dice al programa que la cortó una señal.
                        let mut registers = call.registers;
                        registers.rax = cut as u64;
                        dj_sys::set_registers(tid, &registers).doing("ending a call")?;
                        self.note_result(id, call, cut);
                        self.put(id, Position::Program { signal: arrived })?;
                        return Ok(Turn::Continue);
                    }
                    signal = arrived;
                }
                Event::Stopped(Stop::Exit) => return self.end(id),
                event => return Err(Error::Unexpected(id, event)),
            }
        }
        match calls::plan(call) {
            Plan::Poll(limit) => return self.poll(id, call, limit, until, last),
            Plan::Futex => return self.futex(id, call),
            Plan::Exec => return self.execute(id, call),
            _ => {}
        }
        debug_assert!(expired != 0);
        let turn = self.pass(id, call, until.map(|until| (until, last)))?;
        if !self.world.is_waiting(id) {
            self.world.changed();
        }
        Ok(turn)
    }

    /// `last`: si no hay nada, no se espera más.
    fn poll(
        &mut self,
        id: ThreadId,
        call: &Call,
        limit: Limit,
        until: Option<Duration>,
        last: bool,
    ) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        if self.signaled && self.is_due_in(tid, call).doing("looking at signals")? {
            // Se corta en el acto, así que puede ir como la pidió el programa.
            return self.pass(id, call, None);
        }
        let scratch = call.registers.rsp.wrapping_sub(SCRATCH);
        self.write(id, scratch, &[0; 16])
            .doing("borrowing some of the stack")?;
        let sets = self.save_sets(tid, call);
        let registers = limit.without_waiting(call, scratch);
        dj_sys::set_registers(tid, &registers).doing("shortening a wait")?;
        let event = self
            .runner
            .go_awake(tid, Resume::ToSyscall, 0)
            .doing("passing a call")?;
        if event != Event::Stopped(Stop::Syscall) {
            return self.finish(id, call, event);
        }
        let result = dj_sys::registers(tid).doing("reading registers")?.rax as i64;
        if is_restart(result) {
            return self.rewind(id, call, until, 0, result);
        }
        let nothing = calls::nothing(call);
        if result != nothing || last {
            return self.settle(id, call, result);
        }
        for (address, bytes) in sets {
            self.write(id, address, &bytes)
                .doing("restoring what a wait asked for")?;
        }
        self.park(id, call, until, nothing, -i64::from(libc::EINTR))
    }

    /// `select` borra lo que le preguntan al contestar que no hay nada.
    fn save_sets(&self, tid: i32, call: &Call) -> Vec<(u64, Vec<u8>)> {
        if !matches!(call.number(), libc::SYS_select | libc::SYS_pselect6) {
            return Vec::new();
        }
        let size = (call.argument(0).min(1 << 20) as usize).div_ceil(64) * 8;
        (1..=3)
            .map(|index| (call.argument(index), vec![0; size]))
            .filter(|(address, _)| *address != 0)
            .filter_map(|(address, mut bytes)| {
                // Si no se puede leer, el kernel contestará con un error y no hará falta.
                let read = dj_sys::read_memory(tid, address, &mut bytes);
                read.is_ok().then_some((address, bytes))
            })
            .collect()
    }

    /// Deja la llamada acabada con `result` y los demás registros como estaban.
    fn settle(&mut self, id: ThreadId, call: &Call, result: i64) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        let mut registers = call.registers;
        registers.rax = result as u64;
        dj_sys::set_registers(tid, &registers).doing("ending a call")?;
        self.note_result(id, call, result);
        self.last_chance = false;
        self.put(id, Position::Program { signal: 0 })?;
        Ok(Turn::Continue)
    }

    /// Sigue una llamada que está dentro del kernel hasta que salga.
    fn finish(&mut self, id: ThreadId, call: &Call, mut event: Event) -> Result<Turn> {
        let tid = self.thread(id)?.tid;
        loop {
            match event {
                Event::Stopped(Stop::Syscall) => {
                    let result = dj_sys::registers(tid).doing("reading registers")?.rax as i64;
                    if is_restart(result) {
                        // Ha llegado una señal: el kernel iba a repetirla él, pero así se ve venir.
                        return self.rewind(id, call, None, -i64::from(libc::EAGAIN), result);
                    }
                    if result == 0 {
                        self.replace_dates(tid, call)
                            .doing("replacing the dates of a file")?;
                    }
                    self.look_up_program(tid, call, result);
                    self.note_result(id, call, result);
                    self.last_chance = false;
                    self.put(id, Position::Program { signal: 0 })?;
                    return Ok(Turn::Continue);
                }
                Event::Stopped(Stop::Clone | Stop::Fork) => self.born(id, call, false)?,
                Event::Stopped(Stop::Vfork) => {
                    self.born(id, call, true)?;
                    self.world.wait(id, Wait::Lender);
                    self.put(id, Position::Lending(*call))?;
                    return Ok(Turn::Continue);
                }
                Event::Stopped(Stop::Exec) => {
                    self.present.extend(self.launching.take());
                    self.replaced(id)?;
                }
                Event::Stopped(Stop::Exit) => return self.end(id),
                event => return Err(Error::Unexpected(id, event)),
            }
            event = self
                .runner
                .go(tid, Resume::ToSyscall, 0)
                .doing("passing a call")?;
        }
    }

    fn replace_dates(&self, tid: i32, call: &Call) -> io::Result<()> {
        let (places, size) = calls::dates(call);
        if size == 0 {
            return Ok(());
        }
        for place in places {
            let seconds = dj_sys::read_u64(tid, place)?;
            if let Some(date) = self.file_times.translate(Duration::from_secs(seconds)) {
                dj_sys::write_memory(tid, place, &date.as_secs().to_ne_bytes())?;
                let nanoseconds = u64::from(date.subsec_nanos()).to_ne_bytes();
                dj_sys::write_memory(tid, place + 8, &nanoseconds[..size])?;
            }
        }
        Ok(())
    }

    /// Algunos ficheros de `/proc` llevan cosas medidas por el kernel o al azar. A quien los abre se le da una copia.
    fn open(&mut self, id: ThreadId, call: &Call, argument: usize) -> Result<Turn> {
        let copied = self
            .copy_special(id, call, argument)
            .doing("copying what a process says of itself")?;
        if !copied {
            let turn = self.pass(id, call, None)?;
            self.world.changed();
            return Ok(turn);
        }
        let tid = self.thread(id)?.tid;
        let scratch = call.registers.rsp.wrapping_sub(SCRATCH);
        self.write(id, scratch, format!("{COPY}\0").as_bytes())
            .doing("borrowing some of the stack")?;
        let mut registers = call.registers;
        registers.rax = registers.orig_rax;
        match argument {
            0 => registers.rdi = scratch,
            _ => registers.rsi = scratch,
        }
        dj_sys::set_registers(tid, &registers).doing("changing the file to open")?;
        let event = self
            .runner
            .go_awake(tid, Resume::ToSyscall, 0)
            .doing("passing a call")?;
        if event != Event::Stopped(Stop::Syscall) {
            return self.finish(id, call, event);
        }
        let result = dj_sys::registers(tid).doing("reading registers")?.rax as i64;
        self.settle(id, call, result)
    }

    /// Apunta si un programa que se ha buscado estaba donde se buscó.
    fn look_up_program(&mut self, tid: i32, call: &Call, result: i64) {
        self.launching = None;
        let missing = result == -i64::from(libc::ENOENT);
        let Some(argument) = calls::program(call).filter(|_| missing || result == 0) else {
            return;
        };
        let name = self.program_name(tid, call.argument(argument));
        if missing {
            self.absent.extend(name);
        } else {
            self.present.extend(name);
        }
    }

    /// El nombre de un programa, si esa ruta es de una de las carpetas donde se buscan.
    fn program_name(&self, tid: i32, address: u64) -> Option<String> {
        let path = read_path(tid, address)?;
        let (folder, name) = path.rsplit_once('/')?;
        let mut variables = self.settings.environment.iter();
        let (_, folders) = variables.rfind(|(name, _)| name == "PATH")?;
        (!name.is_empty() && folders.split(':').any(|it| it == folder)).then(|| name.to_owned())
    }

    /// La ruta que se quiere abrir. Las relativas a una carpeta se completan, que es como las piden algunas bibliotecas.
    fn path_to_open(&self, tid: i32, call: &Call, argument: usize) -> Option<String> {
        let path = read_path(tid, call.argument(argument))?;
        if path.starts_with('/') {
            return Some(path);
        }
        let folder = call.argument(0) as i32;
        let link = if argument == 0 || folder == libc::AT_FDCWD {
            format!("/proc/{tid}/cwd")
        } else {
            format!("/proc/{tid}/fd/{folder}")
        };
        let folder = std::fs::read_link(link).ok()?;
        let inside = folder.to_str()?.strip_prefix(&self.settings.root)?;
        Some(format!("{inside}/{path}"))
    }

    /// Si esa ruta es la de un fichero especial que existe, deja la copia hecha.
    fn copy_special(&mut self, id: ThreadId, call: &Call, argument: usize) -> io::Result<bool> {
        let Some(&Thread { tid, process, .. }) = self.threads.get(&id) else {
            return Ok(false);
        };
        let Some(special) = self
            .path_to_open(tid, call, argument)
            .as_deref()
            .and_then(proc_files::special)
        else {
            return Ok(false);
        };
        let text = match special {
            Special::Uuid => {
                let mut bytes = [0; 16];
                self.world.fill_random(&mut bytes);
                Some(proc_files::uuid(bytes).into_bytes())
            }
            Special::Stat(owner) => self.describe(tid, process, owner, "stat")?,
            Special::Status(owner) => self.describe(tid, process, owner, "status")?,
            Special::Statm(owner) => self.describe(tid, process, owner, "statm")?,
        };
        // Si no existe, que se lo diga el kernel.
        let Some(text) = text else {
            return Ok(false);
        };
        let copy = format!("{}{COPY}", self.settings.root);
        // Un fichero nuevo cada vez: quien tenga abierto el anterior lo sigue leyendo igual.
        match std::fs::remove_file(&copy) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        std::fs::write(copy, text)?;
        Ok(true)
    }

    /// Lo que cuenta de `owner` su fichero `name`, sin lo que mide el kernel. Pregunta el hilo `tid`.
    fn describe(
        &self,
        tid: i32,
        process: i32,
        owner: Owner,
        name: &str,
    ) -> io::Result<Option<Vec<u8>>> {
        let number = |tid| status::own_number(tid).map(Option::unwrap_or_default);
        let (pid, thread) = match owner {
            Owner::Caller => (number(process)?, None),
            Owner::CallingThread => (number(process)?, Some(number(tid)?)),
            Owner::Process(pid) => (pid, None),
            Owner::Thread(pid, thread) => (pid, Some(thread)),
            Owner::Sibling(thread) => (number(process)?, Some(thread)),
        };
        let proc = format!("{}/proc/{pid}", self.settings.root);
        let file = match thread {
            Some(thread) => format!("{proc}/task/{thread}/{name}"),
            None => format!("{proc}/{name}"),
        };
        let Ok(text) = std::fs::read(file) else {
            return Ok(None);
        };
        let running = thread.map_or(pid == number(process)?, |it| {
            number(tid).is_ok_and(|own| own == it)
        });
        if name != "stat" {
            let text = String::from_utf8_lossy(&text);
            let clean = if name == "status" {
                let cpus = self.settings.cpus.clamp(1, 63);
                proc_files::status_without_measures(&text, cpus, running)
            } else {
                proc_files::statm_without_measures(&text)
            };
            return Ok(Some(clean.into_bytes()));
        }
        let mut born = Duration::ZERO;
        for (tid, process) in &self.processes {
            if number(*tid)? == pid {
                born = process.born;
            }
        }
        Ok(proc_files::without_measures(&text, born, running))
    }

    fn born(&mut self, parent: ThreadId, call: &Call, lending: bool) -> Result<()> {
        let (parent_tid, parent_process) = {
            let thread = self.thread(parent)?;
            (thread.tid, thread.process)
        };
        let tid = dj_sys::event_message(parent_tid).doing("meeting a new thread")? as i32;
        dj_sys::wait(tid, true).doing("meeting a new thread")?;
        let (flags, clear) = match call.number() {
            libc::SYS_clone => (call.argument(0), call.argument(3)),
            libc::SYS_clone3 => {
                let read = |offset| dj_sys::read_u64(parent_tid, call.argument(0) + offset);
                let action = "reading how a thread was created";
                (read(0).doing(action)?, read(16).doing(action)?)
            }
            libc::SYS_vfork => (CLONE_VM, 0),
            _ => (0, 0),
        };
        let process = if flags & CLONE_THREAD != 0 {
            parent_process
        } else {
            tid
        };
        let id = self.add_thread(tid, process)?;
        if process == tid {
            let shared = self.processes.get(&parent_process).map(|it| it.memory);
            let memory = match shared {
                Some(memory) if flags & CLONE_VM != 0 => memory,
                _ => self.new_memory(),
            };
            if let Some(process) = self.processes.get_mut(&process) {
                process.memory = memory;
                process.lender = lending.then_some(parent);
            }
        }
        if flags & CLONE_CHILD_CLEARTID != 0
            && let Some(thread) = self.threads.get_mut(&id)
        {
            thread.clear_on_exit = clear;
        }
        self.note(parent, &[id.into()], || Act::Create(id));
        Ok(())
    }

    fn new_memory(&mut self) -> u64 {
        self.memories += 1;
        self.memories
    }

    /// Un proceso acaba de cambiar de programa.
    fn replaced(&mut self, id: ThreadId) -> Result<()> {
        let memory = self.new_memory();
        let thread = self.threads.get_mut(&id).ok_or(Error::Unknown(id))?;
        thread.clear_on_exit = 0;
        let tid = thread.tid;
        let process = self
            .processes
            .get_mut(&thread.process)
            .ok_or(Error::Unknown(id))?;
        process.memory = memory;
        if let Some(lender) = process.lender.take() {
            self.world.repay(lender);
        }
        let process = self.thread(id)?.process;
        self.drop_timers_of(process, true);
        self.drop_closed_timers().doing("closing a timer")?;
        self.replace_random(tid)
            .doing("replacing the random bytes of a new program")
    }

    /// De ahí saca glibc el valor que protege la pila, y hay programas que lo usan como semilla.
    fn replace_random(&mut self, tid: i32) -> io::Result<()> {
        let mut address = dj_sys::registers(tid)?.rsp;
        let mut next = || -> io::Result<u64> {
            let word = dj_sys::read_u64(tid, address)?;
            address += 8;
            Ok(word)
        };
        // Número de argumentos, argumentos, cero, entorno, cero y pares hasta uno de ceros.
        next()?;
        for _ in 0..2 {
            while next()? != 0 {}
        }
        loop {
            let (kind, value) = (next()?, next()?);
            if kind == 0 {
                return Ok(());
            }
            if kind == AT_RANDOM {
                let mut bytes = [0; 16];
                self.world.fill_random(&mut bytes);
                return dj_sys::write_memory(tid, value, &bytes);
            }
        }
    }

    /// El hilo está parado al borde de acabar. Si se lleva por delante a su proceso, acaban todos.
    fn end(&mut self, id: ThreadId) -> Result<Turn> {
        let thread = self.thread(id)?;
        let (tid, pid, clear) = (thread.tid, thread.process, thread.clear_on_exit);
        let leaving = match thread.position {
            Position::Asking(call) => call.number() == libc::SYS_exit,
            _ => false,
        };
        let key = if clear == 0 {
            None
        } else {
            self.key(id, clear, false).ok()
        };
        let event = self
            .runner
            .go(tid, Resume::Free, 0)
            .doing("ending a thread")?;
        if leaving {
            self.forget(id);
            if let Some(key) = key {
                self.world.wake_futex(key, u32::MAX, 1);
            }
            self.world.changed();
        }
        let process = self.processes.get_mut(&pid).ok_or(Error::Unknown(id))?;
        let status = match event {
            Event::Gone(status) if tid == pid => status,
            Event::Zombie if leaving && !process.threads.is_empty() => {
                process.headless = true;
                return Ok(Turn::Continue);
            }
            Event::Gone(_) | Event::Zombie => {
                if leaving && !process.threads.is_empty() {
                    return Ok(Turn::Continue);
                }
                self.collect(pid)?
            }
            event => return Err(Error::Unexpected(id, event)),
        };
        self.bury(pid, status)
    }

    /// Espera a que acaben todos los hilos de un proceso que se muere y dice cómo acabó.
    fn collect(&mut self, pid: i32) -> Result<Status> {
        let others: Vec<_> = self
            .threads
            .values()
            .filter(|thread| thread.process == pid && thread.tid != pid)
            .map(|thread| thread.tid)
            .collect();
        // El primero no se puede recoger hasta que no quede ninguno más.
        for tid in others.into_iter().chain([pid]) {
            loop {
                match dj_sys::wait(tid, true) {
                    Ok(Some(Status::Stopped(_)) | None) => {
                        // Puede morirse entre que para y que se le deja seguir.
                        let _ = dj_sys::resume(tid, Resume::Free, 0);
                    }
                    Ok(Some(status)) if tid == pid => return Ok(status),
                    Ok(Some(_)) => break,
                    // Ya se había recogido.
                    Err(error) if error.raw_os_error() == Some(libc::ECHILD) && tid != pid => break,
                    Err(source) => {
                        let action = "collecting a process";
                        return Err(Error::Os { action, source });
                    }
                }
            }
        }
        Err(Error::Os {
            action: "collecting a process",
            source: io::ErrorKind::NotFound.into(),
        })
    }

    fn forget(&mut self, id: ThreadId) {
        self.world.remove(id);
        if let Some(thread) = self.threads.remove(&id)
            && let Some(process) = self.processes.get_mut(&thread.process)
        {
            process.threads.remove(&id);
        }
    }

    fn bury(&mut self, pid: i32, status: Status) -> Result<Turn> {
        let (threads, lender) = match self.processes.get(&pid) {
            Some(process) => (process.threads.clone(), process.lender),
            None => (BTreeSet::new(), None),
        };
        for id in threads {
            self.forget(id);
        }
        self.processes.remove(&pid);
        self.drop_timers_of(pid, false);
        self.drop_closed_timers().doing("closing a timer")?;
        if let Some(lender) = lender {
            self.world.repay(lender);
        }
        let outcome = match status {
            Status::Killed(signal) => Outcome::Killed(signal),
            Status::Exited(code) => Outcome::Exited(code),
            Status::Stopped(stop) => {
                return Err(Error::Unexpected(0, Event::Stopped(stop)));
            }
        };
        if pid == self.main {
            return Ok(Turn::Finished(outcome));
        }
        self.world.changed();
        self.announce_signals()?;
        Ok(Turn::Continue)
    }

    /// `SIGKILL` no espera a que le toque el turno a su víctima: el kernel la empieza a matar en el acto. Se la
    /// recoge antes de seguir, para que muera siempre en el mismo punto.
    fn collect_killed(&mut self, killer: ThreadId) -> Result<Turn> {
        let own = self.threads.get(&killer).map(|thread| thread.process);
        let candidates: Vec<_> = self
            .processes
            .keys()
            .copied()
            .filter(|pid| Some(*pid) != own)
            .collect();
        for pid in candidates {
            // Al enterrar a uno, el kernel puede haberse llevado a otros por delante.
            if !self.processes.contains_key(&pid) || !self.is_dying(pid)? {
                continue;
            }
            let status = self.collect(pid)?;
            let turn = self.bury(pid, status)?;
            if turn != Turn::Continue {
                return Ok(turn);
            }
        }
        Ok(Turn::Continue)
    }

    fn is_dying(&self, pid: i32) -> Result<bool> {
        let threads = self.threads.values().filter(|it| it.process == pid);
        for thread in threads {
            let doomed = Signals::of(thread.tid)
                .doing("looking at signals")?
                .is_doomed();
            // O ya lo sabe, y ha parado al borde de acabar.
            let leaving = || dj_sys::wait(thread.tid, false).doing("looking for the dead");
            if doomed || matches!(leaving()?, Some(Status::Stopped(Stop::Exit))) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Saca de su espera a quien le haya llegado una señal que le importe.
    fn announce_signals(&mut self) -> Result<()> {
        self.signaled = true;
        let mut served = BTreeSet::new();
        let waiting: Vec<_> = self
            .threads
            .iter()
            .filter(|(id, _)| self.world.is_waiting(**id))
            .map(|(id, thread)| (*id, thread.tid, thread.process))
            .collect();
        for (id, tid, process) in waiting {
            let signals = Signals::of(tid).doing("looking at signals")?;
            let (own, shared) = signals.is_due();
            // La que va a un proceso entero la recibe un solo hilo.
            if own || (shared && served.insert(process)) {
                self.world.interrupt(id);
            }
        }
        Ok(())
    }

    /// Si a un hilo le espera una señal que lo sacaría de una llamada.
    fn is_due(&self, id: ThreadId) -> Result<bool> {
        if !self.signaled {
            return Ok(false);
        }
        let tid = self.thread(id)?.tid;
        // Casi nunca hay ninguna, y saberlo así cuesta mucho menos que leer `/proc`.
        let some = |shared| dj_sys::pending_signals(tid, shared).map(|found| !found.is_empty());
        if !some(false).doing("looking at signals")? && !some(true).doing("looking at signals")? {
            return Ok(false);
        }
        let (own, shared) = Signals::of(tid).doing("looking at signals")?.is_due();
        Ok(own || shared)
    }

    /// Lo mismo, con las señales que destapa la llamada mientras espera.
    fn is_due_in(&self, tid: i32, call: &Call) -> io::Result<bool> {
        let Some(address) = calls::mask(call) else {
            return Ok(false);
        };
        let mask = dj_sys::read_u64(tid, address)?;
        let (own, shared) = Signals::of(tid)?.under(mask).is_due();
        Ok(own || shared)
    }
}

/// Una ruta corta del programa. `None` si no se entiende: con las demás no hay nada que hacer.
fn read_path(tid: i32, address: u64) -> Option<String> {
    let mut path = vec![0; ((PAGE - address % PAGE) as usize).min(LONGEST_PATH)];
    dj_sys::read_memory(tid, address, &mut path).ok()?;
    if path.iter().all(|byte| *byte != 0) && path.len() < LONGEST_PATH {
        // Sigue en la página de al lado.
        let mut rest = vec![0; LONGEST_PATH - path.len()];
        dj_sys::read_memory(tid, address + path.len() as u64, &mut rest).ok()?;
        path.extend(rest);
    }
    path.truncate(path.iter().position(|byte| *byte == 0)?);
    String::from_utf8(path).ok()
}

/// Lo que devuelve el kernel por dentro para que una llamada se repita. El programa nunca lo ve.
fn is_restart(result: i64) -> bool {
    matches!(-result, 512..=514 | 516)
}

/// Si la llamada se puede repetir después de atender la señal que la cortó. Las otras acaban con `EINTR`.
fn is_repeatable(result: i64) -> bool {
    matches!(-result, 512 | 513)
}

fn is_interruption(result: i64) -> bool {
    is_restart(result) || result == -i64::from(libc::EINTR)
}

fn creates(call: &Call) -> bool {
    matches!(
        call.number(),
        libc::SYS_clone | libc::SYS_clone3 | libc::SYS_fork | libc::SYS_vfork
    )
}

/// `FUTEX_WAKE_OP`: el valor nuevo de la segunda dirección y si hay que despertar también allí.
fn wake_op(encoded: u32, old: u32) -> (u32, bool) {
    // Los dos operandos son de 12 bits con signo.
    let signed = |bits: u32| ((bits << 20) as i32 >> 20) as u32;
    let operand = match encoded >> 28 & 8 {
        0 => signed(encoded >> 12 & 0xfff),
        _ => 1 << (encoded >> 12 & 31),
    };
    let new = match encoded >> 28 & 7 {
        0 => operand,
        1 => old.wrapping_add(operand),
        2 => old | operand,
        3 => old & !operand,
        _ => old ^ operand,
    };
    let (old, limit) = (old as i32, signed(encoded & 0xfff) as i32);
    let wakes = match encoded >> 24 & 15 {
        0 => old == limit,
        1 => old != limit,
        2 => old < limit,
        3 => old <= limit,
        4 => old > limit,
        _ => old >= limit,
    };
    (new, wakes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_wake_op_like_the_kernel() {
        let encode = |op: u32, compare: u32, operand: u32, limit: u32| {
            op << 28 | compare << 24 | (operand & 0xfff) << 12 | (limit & 0xfff)
        };
        // El que usa glibc: poner a cero y despertar si había más de uno.
        assert_eq!(wake_op(encode(0, 4, 0, 1), 2), (0, true));
        assert_eq!(wake_op(encode(0, 4, 0, 1), 1), (0, false));
        assert_eq!(wake_op(encode(1, 0, u32::MAX, 5), 5), (4, true));
        assert_eq!(wake_op(encode(8 | 2, 1, 3, 0), 1), (9, true));
    }
}
