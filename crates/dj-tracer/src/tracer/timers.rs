//! Los temporizadores del programa. Vencen con el reloj virtual, y el kernel solo hace de mensajero: guarda el fichero
//! o la señal que el programa espera, pero nunca cuenta el tiempo.

use super::{Doing, Result, Tracer, Turn};
use crate::calls::{self, Call, Unit};
use crate::status::{self, Signals};
use dj_core::{AlarmId, ThreadId, Timer};
use dj_sys::TimerSignal;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::fd::OwnedFd;
use std::time::Duration;

/// Lo que enseña `/proc` en vez de una ruta.
const TIMER_FILE: &str = "anon_inode:[timerfd]";
/// El número que lleva el aviso de `setitimer`, que no tiene ninguno. Los demás empiezan en cero.
const UNNAMED: i32 = -1;
/// La primera de las señales de las que puede haber varias iguales esperando.
const FIRST_QUEUED: i32 = 32;
const LAST_SIGNAL: i32 = 64;

#[derive(Debug)]
struct FileTimer {
    /// El mismo fichero que tiene abierto el programa.
    file: OwnedFd,
    realtime: bool,
    timer: Timer,
}

#[derive(Clone, Copy, Debug)]
struct Notice {
    signal: i32,
    value: u64,
    /// A quién, si no vale cualquiera del proceso.
    thread: Option<ThreadId>,
}

/// En qué cola espera una señal ya mandada.
#[derive(Clone, Copy, Debug)]
struct Queue {
    tid: i32,
    shared: bool,
}

#[derive(Debug)]
struct SignalTimer {
    process: i32,
    /// El número que le conoce el programa. Nada si es el de `setitimer` y `alarm`.
    name: Option<i32>,
    /// Nada si solo se quiere consultar.
    notice: Option<Notice>,
    realtime: bool,
    timer: Timer,
    /// Dónde está el aviso, si se ha mandado y no ha llegado.
    sent: Option<Queue>,
    /// Vueltas perdidas antes del último aviso.
    overrun: i32,
}

#[derive(Debug, Default)]
pub(super) struct Timers {
    born: AlarmId,
    files: BTreeMap<AlarmId, FileTimer>,
    signals: BTreeMap<AlarmId, SignalTimer>,
    /// El próximo número de temporizador de cada proceso.
    names: BTreeMap<i32, i32>,
}

impl Timers {
    fn new_alarm(&mut self) -> AlarmId {
        self.born += 1;
        self.born
    }

    fn find(&self, process: i32, name: Option<i32>) -> Option<AlarmId> {
        let mut signals = self.signals.iter();
        signals
            .find(|(_, it)| it.process == process && it.name == name)
            .map(|(alarm, _)| *alarm)
    }
}

fn invalid() -> io::Error {
    io::Error::from_raw_os_error(libc::EINVAL)
}

fn overrun(times: u64) -> i32 {
    i32::try_from(times.saturating_sub(1)).unwrap_or(i32::MAX)
}

/// Si `clock` es de los que se pueden cambiar de hora. Nada si mide tiempo de procesador, que aquí nadie lleva.
fn is_realtime(clock: i32) -> io::Result<Option<bool>> {
    match clock {
        libc::CLOCK_REALTIME | libc::CLOCK_REALTIME_ALARM | libc::CLOCK_TAI => Ok(Some(true)),
        libc::CLOCK_MONOTONIC | libc::CLOCK_BOOTTIME | libc::CLOCK_BOOTTIME_ALARM => {
            Ok(Some(false))
        }
        libc::CLOCK_MONOTONIC_RAW | libc::CLOCK_REALTIME_COARSE | libc::CLOCK_MONOTONIC_COARSE => {
            Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP))
        }
        libc::CLOCK_PROCESS_CPUTIME_ID | libc::CLOCK_THREAD_CPUTIME_ID | i32::MIN..0 => Ok(None),
        _ => Err(invalid()),
    }
}

/// Los segundos enteros que dice `alarm` que faltaban.
fn rounded_seconds(left: Duration) -> i64 {
    let up = left.subsec_millis() >= 500 || (left.as_secs() == 0 && !left.is_zero());
    left.as_secs() as i64 + i64::from(up)
}

fn is_timer_file(tid: i32, fd: i32) -> bool {
    std::fs::read_link(format!("/proc/{tid}/fd/{fd}")).is_ok_and(|it| it.as_os_str() == TIMER_FILE)
}

impl Tracer<'_> {
    pub(super) fn attend_timer(&mut self, id: ThreadId, call: &Call) -> Result<Turn> {
        match call.number() {
            libc::SYS_timerfd_settime | libc::SYS_timerfd_gettime => {
                let tid = self.thread(id)?.tid;
                let alarm = self
                    .file_timer(tid, call.argument(0) as i32)
                    .doing("looking for a timer")?;
                match alarm {
                    Some(alarm) => {
                        self.answer_with(id, call, |this| this.use_file_timer(id, call, alarm))
                    }
                    // Que diga el kernel qué tiene de malo.
                    None => self.pass(id, call, None),
                }
            }
            libc::SYS_timer_create => self.create_timer(id, call),
            libc::SYS_setitimer | libc::SYS_getitimer
                if call.argument(0) as i32 != libc::ITIMER_REAL =>
            {
                let tid = self.thread(id)?.tid;
                let new = call.argument(1);
                let turns_on = call.number() == libc::SYS_setitimer
                    && new != 0
                    && calls::read_times(tid, new, Unit::Microseconds)
                        .is_ok_and(|(_, first)| !first.is_zero());
                if turns_on {
                    self.refuse(id, call, "setitimer with a processor clock".to_owned())
                } else {
                    self.pass(id, call, None)
                }
            }
            _ => self.answer_with(id, call, |this| this.use_signal_timer(id, call)),
        }
    }

    fn use_file_timer(&mut self, id: ThreadId, call: &Call, alarm: AlarmId) -> io::Result<i64> {
        let now = self.world.clock().elapsed();
        let Some(found) = self.timers.files.get_mut(&alarm) else {
            return Err(invalid());
        };
        let left = found.timer.left(now);
        if call.number() == libc::SYS_timerfd_gettime {
            self.write_left(id, call.argument(1), left, Unit::Nanoseconds)?;
            return Ok(0);
        }
        let flags = call.argument(1) as i32;
        // El otro avisa si alguien cambia la hora, y aquí nadie puede.
        if flags & !(libc::TFD_TIMER_ABSTIME | libc::TFD_TIMER_CANCEL_ON_SET) != 0 {
            return Err(invalid());
        }
        let tid = self.threads.get(&id).map_or(0, |thread| thread.tid);
        let (interval, first) = calls::read_times(tid, call.argument(2), Unit::Nanoseconds)?;
        let absolute = flags & libc::TFD_TIMER_ABSTIME != 0;
        let first = moment(self.world.clock(), first, absolute, found.realtime);
        dj_sys::clear_ticks(&found.file)?;
        found.timer.set(first, interval);
        self.schedule(alarm);
        self.write_left(id, call.argument(3), left, Unit::Nanoseconds)?;
        Ok(0)
    }

    /// `setitimer`, `alarm` y los que tienen número.
    fn use_signal_timer(&mut self, id: ThreadId, call: &Call) -> io::Result<i64> {
        let Some(&super::Thread { tid, process, .. }) = self.threads.get(&id) else {
            return Err(invalid());
        };
        let itimer = matches!(
            call.number(),
            libc::SYS_setitimer | libc::SYS_getitimer | libc::SYS_alarm
        );
        let name = (!itimer).then(|| call.argument(0) as i32);
        let alarm = match self.timers.find(process, name) {
            Some(alarm) => alarm,
            None if itimer => {
                let notice = Notice {
                    signal: libc::SIGALRM,
                    value: 0,
                    thread: None,
                };
                self.add_signal_timer(process, None, Some(notice), false)
            }
            None => return Err(invalid()),
        };
        let now = self.world.clock().elapsed();
        let Some(found) = self.timers.signals.get(&alarm) else {
            return Err(invalid());
        };
        let (left, realtime) = (found.timer.left(now), found.realtime);
        let start = |first, absolute| moment(self.world.clock(), first, absolute, realtime);
        match call.number() {
            libc::SYS_timer_getoverrun => Ok(found.overrun.into()),
            libc::SYS_timer_delete => {
                self.drop_signal_timer(alarm);
                Ok(0)
            }
            libc::SYS_timer_gettime => {
                self.write_left(id, call.argument(1), left, Unit::Nanoseconds)?;
                Ok(0)
            }
            libc::SYS_getitimer => {
                self.write_left(id, call.argument(1), left, Unit::Microseconds)?;
                Ok(0)
            }
            libc::SYS_alarm => {
                let first = Duration::from_secs(call.argument(0) as u32 as u64);
                self.set_signal_timer(alarm, start(first, false), Duration::ZERO);
                Ok(rounded_seconds(left.0))
            }
            libc::SYS_setitimer => {
                // Linux entiende que sin nada que poner se quiere apagar.
                let (interval, first) = match call.argument(1) {
                    0 => (Duration::ZERO, Duration::ZERO),
                    new => calls::read_times(tid, new, Unit::Microseconds)?,
                };
                self.set_signal_timer(alarm, start(first, false), interval);
                self.write_left(id, call.argument(2), left, Unit::Microseconds)?;
                Ok(0)
            }
            _ => {
                let absolute = call.argument(1) as i32 & libc::TIMER_ABSTIME != 0;
                let new = call.argument(2);
                if new == 0 {
                    return Err(invalid());
                }
                let (interval, first) = calls::read_times(tid, new, Unit::Nanoseconds)?;
                self.set_signal_timer(alarm, start(first, absolute), interval);
                self.write_left(id, call.argument(3), left, Unit::Nanoseconds)?;
                Ok(0)
            }
        }
    }

    fn create_timer(&mut self, id: ThreadId, call: &Call) -> Result<Turn> {
        let clock = match is_realtime(call.argument(0) as i32) {
            Ok(None) => {
                let name = "timer_create with a processor clock".to_owned();
                return self.refuse(id, call, name);
            }
            Ok(Some(realtime)) => Ok(realtime),
            Err(error) => Err(error),
        };
        self.answer_with(id, call, |this| {
            let realtime = clock?;
            let Some(&super::Thread { tid, process, .. }) = this.threads.get(&id) else {
                return Err(invalid());
            };
            let name = this.timers.names.get(&process).copied().unwrap_or(0);
            let notice = match call.argument(1) {
                0 => Some(Notice {
                    signal: libc::SIGALRM,
                    value: name as u64,
                    thread: None,
                }),
                event => this.read_notice(tid, process, event)?,
            };
            this.write(id, call.argument(2), &name.to_ne_bytes())?;
            this.timers.names.insert(process, name + 1);
            this.add_signal_timer(process, Some(name), notice, realtime);
            Ok(0)
        })
    }

    /// Un `struct sigevent`: cómo quiere el programa que se le avise.
    fn read_notice(&mut self, tid: i32, process: i32, event: u64) -> io::Result<Option<Notice>> {
        let value = dj_sys::read_u64(tid, event)?;
        let signal = dj_sys::read_u32(tid, event + 8)? as i32;
        let thread = match dj_sys::read_u32(tid, event + 12)? as i32 {
            libc::SIGEV_NONE => return Ok(None),
            libc::SIGEV_SIGNAL | libc::SIGEV_THREAD => None,
            libc::SIGEV_THREAD_ID => {
                let number = dj_sys::read_u32(tid, event + 16)? as i32;
                Some(self.thread_with_number(process, number)?)
            }
            _ => return Err(invalid()),
        };
        // La que mata sin preguntar no pasa por ningún hilo, y aquí se entregan a uno.
        if signal == libc::SIGKILL {
            self.refused.insert("timer_create with SIGKILL".to_owned());
        }
        if !(1..=LAST_SIGNAL).contains(&signal) || signal == libc::SIGKILL {
            return Err(invalid());
        }
        Ok(Some(Notice {
            signal,
            value,
            thread,
        }))
    }

    /// El programa cuenta sus hilos aparte.
    fn thread_with_number(&self, process: i32, number: i32) -> io::Result<ThreadId> {
        for (id, thread) in &self.threads {
            if thread.process == process && status::own_number(thread.tid)? == Some(number) {
                return Ok(*id);
            }
        }
        Err(invalid())
    }

    fn write_left(
        &self,
        id: ThreadId,
        address: u64,
        (left, interval): (Duration, Duration),
        unit: Unit,
    ) -> io::Result<()> {
        if address == 0 {
            return Ok(());
        }
        self.write(id, address, &calls::times(interval, left, unit))
    }

    /// El temporizador que hay detrás de un descriptor. Nada si es otra cosa.
    fn file_timer(&mut self, tid: i32, fd: i32) -> io::Result<Option<AlarmId>> {
        if !is_timer_file(tid, fd) {
            return Ok(None);
        }
        for (alarm, known) in &self.timers.files {
            if dj_sys::is_same_file(tid, fd, &known.file)? {
                return Ok(Some(*alarm));
            }
        }
        let Some(file) = dj_sys::borrow_file(tid, fd)? else {
            return Ok(None);
        };
        let about = std::fs::read_to_string(format!("/proc/{tid}/fdinfo/{fd}"))?;
        let mut lines = about.lines();
        let clock = lines.find_map(|line| line.strip_prefix("clockid:")?.trim().parse().ok());
        let realtime = is_realtime(clock.ok_or_else(invalid)?)?.unwrap_or(false);
        let alarm = self.timers.new_alarm();
        let timer = Timer::default();
        let known = FileTimer {
            file,
            realtime,
            timer,
        };
        self.timers.files.insert(alarm, known);
        Ok(Some(alarm))
    }

    /// Antes de leer un `timerfd`: que diga las vueltas que lleva hasta ahora mismo, y empiece la siguiente.
    pub(super) fn count_laps(&mut self, tid: i32, call: &Call) -> io::Result<()> {
        // Con menos sitio la llamada fallará y el temporizador se queda como está.
        let reads = match call.number() {
            libc::SYS_read => call.argument(2) >= 8,
            libc::SYS_readv => true,
            _ => false,
        };
        if !reads || self.timers.files.is_empty() {
            return Ok(());
        }
        let Some(alarm) = self.file_timer(tid, call.argument(0) as i32)? else {
            return Ok(());
        };
        let now = self.world.clock().elapsed();
        if let Some(found) = self.timers.files.get_mut(&alarm)
            && found.timer.has_fired()
        {
            dj_sys::set_ticks(&found.file, found.timer.collect(now))?;
            self.schedule(alarm);
        }
        Ok(())
    }

    /// Si la llamada va a cerrar un `timerfd`.
    pub(super) fn closes_a_timer(&self, tid: i32, call: &Call) -> bool {
        if self.timers.files.is_empty() {
            return false;
        }
        match call.number() {
            libc::SYS_close => is_timer_file(tid, call.argument(0) as i32),
            libc::SYS_dup2 | libc::SYS_dup3 => is_timer_file(tid, call.argument(1) as i32),
            libc::SYS_close_range => true,
            _ => false,
        }
    }

    /// Suelta los `timerfd` que ya no tiene abiertos nadie más. Mientras se tenga una copia, el kernel los cree en uso
    /// y seguirían saliendo en el `epoll` del que los cerró.
    pub(super) fn drop_closed_timers(&mut self) -> io::Result<()> {
        if self.timers.files.is_empty() {
            return Ok(());
        }
        let mut open = BTreeSet::new();
        for process in self.processes.values() {
            // El primer hilo puede haber acabado ya, y entonces no enseña nada.
            let mut threads = process.threads.iter().filter_map(|id| self.threads.get(id));
            let Some(tid) = threads.next().map(|thread| thread.tid) else {
                continue;
            };
            let Ok(entries) = std::fs::read_dir(format!("/proc/{tid}/fd")) else {
                continue;
            };
            for entry in entries {
                let name = entry?.file_name();
                let Some(fd) = name.to_str().and_then(|name| name.parse().ok()) else {
                    continue;
                };
                if !is_timer_file(tid, fd) {
                    continue;
                }
                for (alarm, known) in &self.timers.files {
                    if dj_sys::is_same_file(tid, fd, &known.file)? {
                        open.insert(*alarm);
                    }
                }
            }
        }
        let world = &mut self.world;
        self.timers.files.retain(|alarm, _| {
            let keep = open.contains(alarm);
            if !keep {
                world.set_alarm(*alarm, None, false);
            }
            keep
        });
        Ok(())
    }

    fn add_signal_timer(
        &mut self,
        process: i32,
        name: Option<i32>,
        notice: Option<Notice>,
        realtime: bool,
    ) -> AlarmId {
        let alarm = self.timers.new_alarm();
        let timer = SignalTimer {
            process,
            name,
            notice,
            realtime,
            timer: Timer::default(),
            sent: None,
            overrun: 0,
        };
        self.timers.signals.insert(alarm, timer);
        alarm
    }

    fn set_signal_timer(&mut self, alarm: AlarmId, first: Option<Duration>, interval: Duration) {
        if let Some(found) = self.timers.signals.get_mut(&alarm) {
            found.timer.set(first, interval);
            found.sent = None;
            found.overrun = 0;
        }
        self.schedule(alarm);
    }

    fn drop_signal_timer(&mut self, alarm: AlarmId) {
        self.timers.signals.remove(&alarm);
        self.world.set_alarm(alarm, None, true);
    }

    /// Un proceso ha acabado, o con `replaced` ha pasado a ser otro programa, que solo conserva el de `setitimer`.
    pub(super) fn drop_timers_of(&mut self, process: i32, replaced: bool) {
        let signals = self.timers.signals.iter();
        let gone: Vec<_> = signals
            .filter(|(_, it)| it.process == process && !(replaced && it.name.is_none()))
            .map(|(alarm, _)| *alarm)
            .collect();
        for alarm in gone {
            self.drop_signal_timer(alarm);
        }
        if !replaced {
            self.timers.names.remove(&process);
        }
    }

    /// Le dice al reloj cuándo le toca.
    fn schedule(&mut self, alarm: AlarmId) {
        let (deadline, breaks_in) = match self.timers.signals.get(&alarm) {
            Some(found) => (
                found.notice.and_then(|_| found.timer.deadline()),
                found.notice.is_some(),
            ),
            None => {
                let found = self.timers.files.get(&alarm);
                (found.and_then(|found| found.timer.deadline()), false)
            }
        };
        self.world.set_alarm(alarm, deadline, breaks_in);
    }

    /// Un temporizador ha vencido.
    pub(super) fn ring(&mut self, alarm: AlarmId) -> Result<()> {
        self.note_ring(alarm);
        if let Some(found) = self.timers.files.get_mut(&alarm) {
            found.timer.fire();
            dj_sys::set_ticks(&found.file, 1).doing("firing a timer")?;
            self.world.changed();
        } else if let Some(found) = self.timers.signals.get_mut(&alarm) {
            found.timer.fire();
        }
        Ok(())
    }

    /// Manda los avisos que falten y vuelve a poner en marcha los temporizadores cuyo aviso ya ha llegado.
    pub(super) fn deliver_timers(&mut self) -> Result<()> {
        let fired: Vec<_> = self
            .timers
            .signals
            .iter()
            .filter(|(_, it)| it.timer.has_fired())
            .map(|(alarm, _)| *alarm)
            .collect();
        let mut sent = false;
        for alarm in fired {
            sent |= self.deliver_timer(alarm).doing("sending a timer signal")?;
        }
        if sent {
            self.world.changed();
            self.announce_signals()?;
        }
        Ok(())
    }

    /// Dice si ha mandado una señal.
    fn deliver_timer(&mut self, alarm: AlarmId) -> io::Result<bool> {
        let now = self.world.clock().elapsed();
        let Some(found) = self.timers.signals.get(&alarm) else {
            return Ok(false);
        };
        let Some(notice) = found.notice else {
            return Ok(false);
        };
        let (process, timer) = (found.process, found.name.unwrap_or(UNNAMED));
        if let Some(queue) = found.sent {
            let waiting = pending(queue)?;
            if waiting.iter().any(|it| it.timer == Some(timer)) {
                return Ok(false);
            }
            if let Some(found) = self.timers.signals.get_mut(&alarm) {
                found.sent = None;
                found.overrun = overrun(found.timer.collect(now));
            }
            self.schedule(alarm);
            return Ok(false);
        }
        let Some(queue) = self.queue_for(process, &notice)? else {
            // El hilo al que avisaba ya no está.
            self.set_signal_timer(alarm, None, Duration::ZERO);
            return Ok(false);
        };
        // De las señales corrientes solo cabe una de cada: con otra igual esperando, el kernel tiraría esta.
        let is_in_the_way = |it: &dj_sys::Pending| {
            it.signal == notice.signal && (notice.signal < FIRST_QUEUED || it.timer == Some(timer))
        };
        if pending(queue)?.iter().any(is_in_the_way) {
            return Ok(false);
        }
        let mut late = found.timer;
        let signal = TimerSignal {
            signal: notice.signal,
            timer,
            overrun: overrun(late.collect(now)),
            value: notice.value,
        };
        let thread = (!queue.shared).then_some(queue.tid);
        dj_sys::send_timer_signal(process, thread, &signal)?;
        if let Some(found) = self.timers.signals.get_mut(&alarm) {
            found.sent = Some(queue);
        }
        Ok(true)
    }

    /// A qué hilo se le manda. Si valen varios lo elige el kernel mirando cuál está corriendo, y aquí están todos
    /// parados: se le da al primero que la quiera. Si todos la tienen tapada, espera en la cola del proceso.
    fn queue_for(&self, process: i32, notice: &Notice) -> io::Result<Option<Queue>> {
        if let Some(id) = notice.thread {
            let thread = self.threads.get(&id);
            return Ok(thread.map(|it| Queue {
                tid: it.tid,
                shared: false,
            }));
        }
        let mut threads = self.threads.values().filter(|it| it.process == process);
        let Some(first) = threads.clone().next() else {
            return Ok(None);
        };
        for thread in threads.by_ref() {
            if !Signals::of(thread.tid)?.blocks(notice.signal) {
                let tid = thread.tid;
                return Ok(Some(Queue { tid, shared: false }));
            }
        }
        Ok(Some(Queue {
            tid: first.tid,
            shared: true,
        }))
    }
}

/// Lo que hay en una cola. Si su hilo ya no está, nada.
fn pending(queue: Queue) -> io::Result<Vec<dj_sys::Pending>> {
    match dj_sys::pending_signals(queue.tid, queue.shared) {
        Err(error) if error.raw_os_error() == Some(libc::ESRCH) => Ok(Vec::new()),
        found => found,
    }
}

fn moment(
    clock: dj_core::Clock,
    wanted: Duration,
    absolute: bool,
    realtime: bool,
) -> Option<Duration> {
    if wanted.is_zero() {
        None
    } else if absolute {
        Some(clock.since_start(wanted, realtime))
    } else {
        Some(clock.elapsed().saturating_add(wanted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_clocks_that_tick_on_their_own_are_accepted() {
        assert_eq!(is_realtime(libc::CLOCK_REALTIME).ok(), Some(Some(true)));
        assert_eq!(is_realtime(libc::CLOCK_MONOTONIC).ok(), Some(Some(false)));
        // El de otro proceso o hilo es un número negativo.
        for clock in [libc::CLOCK_THREAD_CPUTIME_ID, -6] {
            assert_eq!(is_realtime(clock).ok(), Some(None));
        }
        assert!(is_realtime(99).is_err());
    }

    #[test]
    fn alarm_never_says_zero_if_something_was_left() {
        for (left, seconds) in [(0, 0), (1, 1), (1499, 1), (1500, 2), (3000, 3)] {
            assert_eq!(rounded_seconds(Duration::from_millis(left)), seconds);
        }
    }

    #[test]
    fn a_zero_turns_a_timer_off_even_as_a_date() {
        let mut clock = dj_core::Clock::default();
        clock.advance(Duration::from_secs(5));
        let second = Duration::from_secs(1);
        assert_eq!(moment(clock, Duration::ZERO, true, true), None);
        assert_eq!(moment(clock, second, false, false), Some(second * 6));
        // Una fecha pasada vence ya.
        assert_eq!(moment(clock, second, true, true), Some(Duration::ZERO));
    }
}
