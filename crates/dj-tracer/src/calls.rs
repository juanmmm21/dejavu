//! Qué se hace con cada llamada al sistema: dejarla pasar, contestarla con la semilla o negarla.

use dj_sys::Registers;
use std::io;
use std::time::Duration;

/// La llamada en la que está un hilo, con los registros de cuando la hizo.
#[derive(Clone, Copy, Debug)]
pub struct Call {
    pub registers: Registers,
}

impl Call {
    pub fn number(&self) -> i64 {
        self.registers.orig_rax as i64
    }

    pub fn argument(&self, index: usize) -> u64 {
        let registers = &self.registers;
        [
            registers.rdi,
            registers.rsi,
            registers.rdx,
            registers.r10,
            registers.r8,
            registers.r9,
        ][index]
    }
}

/// Cómo se le dice a una llamada cuánto esperar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// Milisegundos en este argumento; negativo, para siempre.
    Milliseconds(usize),
    /// Dirección de un `timespec`; cero, para siempre.
    Timespec(usize),
    Timeval(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    Pass,
    /// Pasa, y quien esté esperando no se entera: no puede haber desatascado a nadie.
    PassQuietly,
    /// Pasa sin dejarla esperar; de la espera se encarga el reloj del programa.
    Poll(Limit),
    /// Cambia de programa, y se lleva por delante a los demás hilos del proceso.
    Exec,
    /// Pasa y puede haber mandado una señal.
    Signal,
    Exit,
    Futex,
    /// Crea, pone o consulta un temporizador.
    Timer,
    ClockGettime,
    Gettimeofday,
    Time,
    Sleep {
        clock: Option<usize>,
        request: usize,
    },
    Random,
    Yield,
    /// Abre el fichero cuya ruta va en ese argumento.
    Open(usize),
    Affinity,
    /// Contesta cero y no hace nada.
    Nothing,
    /// Escribe `size` ceros en ese argumento y contesta cero.
    Zeros {
        argument: usize,
        size: usize,
    },
    Cpu,
    Times,
    Sysinfo,
    Refuse,
}

pub fn plan(call: &Call) -> Plan {
    match call.number() {
        libc::SYS_mmap
        | libc::SYS_munmap
        | libc::SYS_mprotect
        | libc::SYS_mremap
        | libc::SYS_madvise
        | libc::SYS_brk
        | libc::SYS_rt_sigaction
        | libc::SYS_rt_sigprocmask
        | libc::SYS_sigaltstack
        | libc::SYS_fstat
        | libc::SYS_newfstatat
        | libc::SYS_statx
        | libc::SYS_getpid
        | libc::SYS_gettid
        // Nace apagado, y quien lo enciende es `Plan::Timer`.
        | libc::SYS_timerfd_create => Plan::PassQuietly,
        libc::SYS_poll => Plan::Poll(Limit::Milliseconds(2)),
        libc::SYS_epoll_wait | libc::SYS_epoll_pwait => Plan::Poll(Limit::Milliseconds(3)),
        libc::SYS_ppoll => Plan::Poll(Limit::Timespec(2)),
        libc::SYS_epoll_pwait2 => Plan::Poll(Limit::Timespec(3)),
        libc::SYS_select => Plan::Poll(Limit::Timeval(4)),
        libc::SYS_pselect6 => Plan::Poll(Limit::Timespec(4)),
        libc::SYS_rt_sigtimedwait => Plan::Poll(Limit::Timespec(2)),
        libc::SYS_kill
        | libc::SYS_tkill
        | libc::SYS_tgkill
        | libc::SYS_rt_sigqueueinfo
        | libc::SYS_rt_tgsigqueueinfo
        | libc::SYS_pidfd_send_signal => Plan::Signal,
        libc::SYS_execve | libc::SYS_execveat => Plan::Exec,
        libc::SYS_exit | libc::SYS_exit_group => Plan::Exit,
        libc::SYS_futex => Plan::Futex,
        libc::SYS_clock_gettime => Plan::ClockGettime,
        libc::SYS_gettimeofday => Plan::Gettimeofday,
        libc::SYS_time => Plan::Time,
        libc::SYS_nanosleep => Plan::Sleep {
            clock: None,
            request: 0,
        },
        libc::SYS_clock_nanosleep => Plan::Sleep {
            clock: Some(0),
            request: 2,
        },
        libc::SYS_getrandom => Plan::Random,
        libc::SYS_sched_yield => Plan::Yield,
        libc::SYS_sched_getaffinity => Plan::Affinity,
        libc::SYS_sched_setaffinity => Plan::Nothing,
        libc::SYS_getrusage => Plan::Zeros {
            argument: 1,
            size: size_of::<libc::rusage>(),
        },
        libc::SYS_getcpu => Plan::Cpu,
        libc::SYS_times => Plan::Times,
        libc::SYS_sysinfo => Plan::Sysinfo,
        libc::SYS_timerfd_settime
        | libc::SYS_timerfd_gettime
        | libc::SYS_timer_create
        | libc::SYS_timer_settime
        | libc::SYS_timer_gettime
        | libc::SYS_timer_getoverrun
        | libc::SYS_timer_delete
        | libc::SYS_setitimer
        | libc::SYS_getitimer
        | libc::SYS_alarm => Plan::Timer,
        libc::SYS_io_uring_setup
        | libc::SYS_perf_event_open
        | libc::SYS_ptrace
        | libc::SYS_clock_settime
        | libc::SYS_settimeofday
        | libc::SYS_futex_waitv => Plan::Refuse,
        // Las tres que parten `futex` en llamadas sueltas.
        454..=456 => Plan::Refuse,
        libc::SYS_open => Plan::Open(0),
        libc::SYS_openat => Plan::Open(1),
        _ => Plan::Pass,
    }
}

/// En qué argumento va la ruta de un programa que quizá se quiera ejecutar. Las shells miran si existe antes de lanzarlo.
pub fn program(call: &Call) -> Option<usize> {
    match call.number() {
        libc::SYS_execve | libc::SYS_stat | libc::SYS_access => Some(0),
        libc::SYS_newfstatat | libc::SYS_faccessat | libc::SYS_faccessat2 => Some(1),
        _ => None,
    }
}

/// Si el kernel puede tener que elegir un puerto para el socket.
pub fn may_take_a_port(call: &Call) -> bool {
    match call.number() {
        libc::SYS_bind | libc::SYS_connect | libc::SYS_listen => true,
        // Sin destino, el socket ya está conectado y tiene el suyo.
        libc::SYS_sendto => call.argument(4) != 0,
        libc::SYS_sendmsg | libc::SYS_sendmmsg => true,
        _ => false,
    }
}

/// Dónde deja la llamada las fechas de un fichero: la dirección de cada una, y cuántos bytes ocupan los nanosegundos.
pub fn dates(call: &Call) -> ([u64; 4], usize) {
    let (place, offsets, size) = match call.number() {
        // `struct stat`, sin fecha de creación: la última se repite.
        libc::SYS_stat | libc::SYS_lstat | libc::SYS_fstat => (1, [72, 88, 104, 104], 8),
        libc::SYS_newfstatat => (2, [72, 88, 104, 104], 8),
        libc::SYS_statx => (4, [0x40, 0x50, 0x60, 0x70], 4),
        _ => return ([0; 4], 0),
    };
    let start = call.argument(place);
    (offsets.map(|offset| start.wrapping_add(offset)), size)
}

/// Si la llamada obedece a un tope puesto en el socket con `setsockopt`, que siempre va en el primer argumento, y
/// si es el de enviar.
pub fn socket_of(call: &Call) -> Option<bool> {
    match call.number() {
        libc::SYS_read
        | libc::SYS_readv
        | libc::SYS_recvfrom
        | libc::SYS_recvmsg
        | libc::SYS_recvmmsg
        | libc::SYS_accept
        | libc::SYS_accept4 => Some(false),
        libc::SYS_write
        | libc::SYS_writev
        | libc::SYS_sendto
        | libc::SYS_sendmsg
        | libc::SYS_sendmmsg
        | libc::SYS_connect => Some(true),
        _ => None,
    }
}

pub fn name(number: i64) -> String {
    let known = match number {
        libc::SYS_read => "read",
        libc::SYS_write => "write",
        libc::SYS_open => "open",
        libc::SYS_openat => "openat",
        libc::SYS_close => "close",
        libc::SYS_poll => "poll",
        libc::SYS_mmap => "mmap",
        libc::SYS_munmap => "munmap",
        libc::SYS_mprotect => "mprotect",
        libc::SYS_madvise => "madvise",
        libc::SYS_brk => "brk",
        libc::SYS_futex => "futex",
        libc::SYS_clone => "clone",
        libc::SYS_clone3 => "clone3",
        libc::SYS_execve => "execve",
        libc::SYS_execveat => "execveat",
        libc::SYS_exit => "exit",
        libc::SYS_exit_group => "exit_group",
        libc::SYS_wait4 => "wait4",
        libc::SYS_waitid => "waitid",
        libc::SYS_kill => "kill",
        libc::SYS_tgkill => "tgkill",
        libc::SYS_nanosleep => "nanosleep",
        libc::SYS_clock_nanosleep => "clock_nanosleep",
        libc::SYS_clock_gettime => "clock_gettime",
        libc::SYS_sched_yield => "sched_yield",
        libc::SYS_getrandom => "getrandom",
        libc::SYS_epoll_wait => "epoll_wait",
        libc::SYS_epoll_pwait => "epoll_pwait",
        libc::SYS_accept4 => "accept4",
        libc::SYS_connect => "connect",
        libc::SYS_recvfrom => "recvfrom",
        libc::SYS_sendto => "sendto",
        libc::SYS_fsync => "fsync",
        libc::SYS_rename => "rename",
        libc::SYS_alarm => "alarm",
        libc::SYS_setitimer => "setitimer",
        libc::SYS_timer_create => "timer_create",
        libc::SYS_timer_settime => "timer_settime",
        libc::SYS_timer_gettime => "timer_gettime",
        libc::SYS_timer_getoverrun => "timer_getoverrun",
        libc::SYS_timer_delete => "timer_delete",
        libc::SYS_timerfd_create => "timerfd_create",
        libc::SYS_timerfd_settime => "timerfd_settime",
        libc::SYS_timerfd_gettime => "timerfd_gettime",
        libc::SYS_getitimer => "getitimer",
        libc::SYS_pause => "pause",
        libc::SYS_rt_sigsuspend => "rt_sigsuspend",
        libc::SYS_rt_sigtimedwait => "rt_sigtimedwait",
        libc::SYS_rt_sigreturn => "rt_sigreturn",
        libc::SYS_signalfd4 => "signalfd4",
        libc::SYS_io_uring_setup => "io_uring_setup",
        libc::SYS_perf_event_open => "perf_event_open",
        libc::SYS_ptrace => "ptrace",
        libc::SYS_futex_waitv => "futex_waitv",
        libc::SYS_flock => "flock",
        libc::SYS_fcntl => "fcntl",
        libc::SYS_unlink => "unlink",
        libc::SYS_unlinkat => "unlinkat",
        libc::SYS_mkdir => "mkdir",
        libc::SYS_renameat => "renameat",
        libc::SYS_renameat2 => "renameat2",
        libc::SYS_link => "link",
        libc::SYS_linkat => "linkat",
        libc::SYS_dup => "dup",
        libc::SYS_dup2 => "dup2",
        libc::SYS_dup3 => "dup3",
        libc::SYS_pipe => "pipe",
        libc::SYS_pipe2 => "pipe2",
        libc::SYS_ftruncate => "ftruncate",
        libc::SYS_lseek => "lseek",
        libc::SYS_stat => "stat",
        libc::SYS_fstat => "fstat",
        libc::SYS_lstat => "lstat",
        libc::SYS_statx => "statx",
        libc::SYS_newfstatat => "newfstatat",
        libc::SYS_getdents64 => "getdents64",
        libc::SYS_pread64 => "pread64",
        libc::SYS_pwrite64 => "pwrite64",
        libc::SYS_readv => "readv",
        libc::SYS_writev => "writev",
        libc::SYS_fdatasync => "fdatasync",
        libc::SYS_fork => "fork",
        libc::SYS_vfork => "vfork",
        libc::SYS_bind => "bind",
        libc::SYS_listen => "listen",
        libc::SYS_accept => "accept",
        libc::SYS_socket => "socket",
        libc::SYS_sendmsg => "sendmsg",
        libc::SYS_recvmsg => "recvmsg",
        libc::SYS_shutdown => "shutdown",
        libc::SYS_ppoll => "ppoll",
        libc::SYS_select => "select",
        libc::SYS_pselect6 => "pselect6",
        libc::SYS_epoll_ctl => "epoll_ctl",
        libc::SYS_epoll_create1 => "epoll_create1",
        libc::SYS_eventfd2 => "eventfd2",
        libc::SYS_rt_sigaction => "rt_sigaction",
        libc::SYS_rt_sigprocmask => "rt_sigprocmask",
        libc::SYS_sigaltstack => "sigaltstack",
        libc::SYS_pidfd_open => "pidfd_open",
        libc::SYS_ioctl => "ioctl",
        libc::SYS_access => "access",
        _ => return format!("syscall {number}"),
    };
    known.to_owned()
}

/// Un `timespec` de otro proceso. Un tiempo imposible es un error suyo: `EINVAL`.
pub fn read_timespec(pid: i32, address: u64) -> io::Result<Duration> {
    let (seconds, rest) = read_pair(pid, address)?;
    duration(seconds, rest, 1)
}

fn read_pair(pid: i32, address: u64) -> io::Result<(i64, i64)> {
    let mut bytes = [0; 16];
    dj_sys::read_memory(pid, address, &mut bytes)?;
    let half = |range: std::ops::Range<usize>| {
        let mut half = [0; 8];
        half.copy_from_slice(&bytes[range]);
        i64::from_ne_bytes(half)
    };
    Ok((half(0..8), half(8..16)))
}

fn duration(seconds: i64, rest: i64, scale: u32) -> io::Result<Duration> {
    let invalid = || io::Error::from_raw_os_error(libc::EINVAL);
    let seconds = u64::try_from(seconds).map_err(|_| invalid())?;
    let nanoseconds = u32::try_from(rest)
        .ok()
        .and_then(|rest| rest.checked_mul(scale))
        .filter(|nanoseconds| *nanoseconds < 1_000_000_000)
        .ok_or_else(invalid)?;
    Ok(Duration::new(seconds, nanoseconds))
}

/// Dos enteros de 64 bits, como los guarda el kernel.
pub fn pair(first: u64, second: u64) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..8].copy_from_slice(&first.to_ne_bytes());
    bytes[8..].copy_from_slice(&second.to_ne_bytes());
    bytes
}

pub fn timespec(time: Duration) -> [u8; 16] {
    pair(time.as_secs(), time.subsec_nanos().into())
}

/// En qué cuentan las fracciones de segundo las dos familias de llamadas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Nanoseconds,
    Microseconds,
}

/// Un `itimerspec` o un `itimerval` de otro proceso: cada cuánto vence y cuánto falta para la primera vez.
pub fn read_times(pid: i32, address: u64, unit: Unit) -> io::Result<(Duration, Duration)> {
    let scale = match unit {
        Unit::Nanoseconds => 1,
        Unit::Microseconds => 1000,
    };
    let read = |address| {
        let (seconds, rest) = read_pair(pid, address)?;
        duration(seconds, rest, scale)
    };
    Ok((read(address)?, read(address.wrapping_add(16))?))
}

/// Lo contrario de [`read_times`].
pub fn times(interval: Duration, left: Duration, unit: Unit) -> [u8; 32] {
    let one = |time: Duration| match unit {
        Unit::Nanoseconds => timespec(time),
        // Redondeado hacia arriba: un cero querría decir que está apagado.
        Unit::Microseconds => {
            let time = time.saturating_add(Duration::from_nanos(999));
            pair(time.as_secs(), time.subsec_micros().into())
        }
    };
    let mut bytes = [0; 32];
    bytes[..16].copy_from_slice(&one(interval));
    bytes[16..].copy_from_slice(&one(left));
    bytes
}

/// Lo que contesta una llamada de [`Plan::Poll`] cuando no hay nada.
pub fn nothing(call: &Call) -> i64 {
    match call.number() {
        libc::SYS_rt_sigtimedwait => -i64::from(libc::EAGAIN),
        _ => 0,
    }
}

/// Dónde están las señales que tapa la llamada mientras espera, si el kernel no mira por su cuenta si ha llegado
/// alguna cuando se le pide que no espere nada.
pub fn mask(call: &Call) -> Option<u64> {
    let waits = matches!(
        call.number(),
        libc::SYS_epoll_pwait | libc::SYS_epoll_pwait2
    );
    Some(call.argument(4)).filter(|address| waits && *address != 0)
}

impl Limit {
    /// Cuánto pide esperar; nada, para siempre.
    pub fn read(self, pid: i32, call: &Call) -> io::Result<Option<Duration>> {
        match self {
            Self::Milliseconds(index) => {
                let milliseconds = call.argument(index) as i32;
                Ok(u64::try_from(milliseconds).ok().map(Duration::from_millis))
            }
            Self::Timespec(index) | Self::Timeval(index) if call.argument(index) == 0 => Ok(None),
            Self::Timespec(index) => read_timespec(pid, call.argument(index)).map(Some),
            Self::Timeval(index) => {
                let (seconds, rest) = read_pair(pid, call.argument(index))?;
                duration(seconds, rest, 1000).map(Some)
            }
        }
    }

    /// Los registros para la misma llamada sin esperar nada. `scratch` es memoria del programa con ceros.
    pub fn without_waiting(self, call: &Call, scratch: u64) -> Registers {
        let mut registers = call.registers;
        let (index, value) = match self {
            Self::Milliseconds(index) => (index, 0),
            Self::Timespec(index) | Self::Timeval(index) => (index, scratch),
        };
        match index {
            2 => registers.rdx = value,
            3 => registers.r10 = value,
            _ => registers.r8 = value,
        }
        registers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_impossible_times() {
        assert_eq!(duration(1, 5, 1000).unwrap(), Duration::new(1, 5000));
        for (seconds, rest) in [(-1, 0), (0, -1), (0, 1_000_000_000)] {
            let error = duration(seconds, rest, 1).unwrap_err();
            assert_eq!(error.raw_os_error(), Some(libc::EINVAL));
        }
        assert!(duration(0, 1_000_000, 1000).is_err());
    }

    #[test]
    fn a_little_time_left_is_never_nothing() {
        let little = Duration::from_nanos(1);
        let last = |unit| {
            i64::from_ne_bytes(
                times(Duration::ZERO, little, unit)[24..]
                    .try_into()
                    .unwrap(),
            )
        };
        assert_eq!(last(Unit::Nanoseconds), 1);
        assert_eq!(last(Unit::Microseconds), 1);
    }
}
