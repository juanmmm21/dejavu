//! Manejar los temporizadores de otro proceso: los que son un fichero y los que avisan con una señal.

use crate::check;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr;

/// `libc` no las trae para musl.
const PTRACE_PEEKSIGINFO: u32 = 0x4209;
const PEEK_SHARED: u32 = 1;
const PIDFD_THREAD: i32 = libc::O_EXCL;
const KCMP_FILE: i32 = 0;
const TFD_IOC_SET_TICKS: u32 = 0x4008_5400;
/// Señales que se miran de una vez.
const BATCH: usize = 16;

/// Un `siginfo_t` visto como el de un temporizador.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct Info {
    signal: i32,
    error: i32,
    code: i32,
    padding: i32,
    timer: i32,
    overrun: i32,
    value: u64,
    rest: [u64; 12],
}

const _: () = assert!(size_of::<Info>() == size_of::<libc::siginfo_t>());

impl Info {
    const EMPTY: Self = Self {
        signal: 0,
        error: 0,
        code: 0,
        padding: 0,
        timer: 0,
        overrun: 0,
        value: 0,
        rest: [0; 12],
    };
}

#[repr(C)]
struct Peek {
    skip: u64,
    flags: u32,
    count: i32,
}

/// La señal con la que avisa un temporizador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerSignal {
    pub signal: i32,
    /// El número que le conoce el programa.
    pub timer: i32,
    /// Las vueltas que se ha perdido.
    pub overrun: i32,
    /// Lo que el programa pidió que le devolvieran.
    pub value: u64,
}

/// Una señal que aún no se ha entregado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    pub signal: i32,
    /// El temporizador que la mandó, si fue uno.
    pub timer: Option<i32>,
}

/// Una copia del fichero que otro hilo tiene abierto en `fd`. Nada si no lo tiene.
pub fn borrow_file(tid: i32, fd: i32) -> io::Result<Option<OwnedFd>> {
    // SAFETY: las dos crean descriptores que nadie más tiene.
    unsafe {
        let raw = check(libc::syscall(libc::SYS_pidfd_open, tid, PIDFD_THREAD))?;
        let thread = OwnedFd::from_raw_fd(raw as i32);
        let raw = libc::syscall(libc::SYS_pidfd_getfd, thread.as_raw_fd(), fd, 0);
        Ok(check(raw).ok().map(|raw| OwnedFd::from_raw_fd(raw as i32)))
    }
}

/// Si lo que otro hilo tiene en `fd` es ese mismo fichero abierto, y no otro igual.
pub fn is_same_file(tid: i32, fd: i32, file: &OwnedFd) -> io::Result<bool> {
    let own = std::process::id();
    // SAFETY: solo recibe números.
    let order =
        check(unsafe { libc::syscall(libc::SYS_kcmp, own, tid, KCMP_FILE, file.as_raw_fd(), fd) })?;
    Ok(order == 0)
}

/// Deja un `timerfd` como si hubiera vencido `ticks` veces, que no pueden ser cero.
pub fn set_ticks(file: &OwnedFd, ticks: u64) -> io::Result<()> {
    // SAFETY: lee un entero nuestro.
    let result = unsafe { libc::ioctl(file.as_raw_fd(), TFD_IOC_SET_TICKS as _, &raw const ticks) };
    check(result.into()).map(drop)
}

/// Deja un `timerfd` apagado y sin nada que leer.
pub fn clear_ticks(file: &OwnedFd) -> io::Result<()> {
    let zero = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let off = libc::itimerspec {
        it_interval: zero,
        it_value: zero,
    };
    // SAFETY: solo lee una estructura nuestra.
    let result =
        unsafe { libc::timerfd_settime(file.as_raw_fd(), 0, &raw const off, ptr::null_mut()) };
    check(result.into()).map(drop)
}

/// A un hilo o, sin él, a su proceso entero.
pub fn send_timer_signal(process: i32, thread: Option<i32>, sent: &TimerSignal) -> io::Result<()> {
    let info = Info {
        signal: sent.signal,
        code: libc::SI_TIMER,
        timer: sent.timer,
        overrun: sent.overrun,
        value: sent.value,
        ..Info::EMPTY
    };
    let info = &raw const info;
    // SAFETY: el kernel lee un `siginfo_t` entero y nuestro.
    check(unsafe {
        match thread {
            Some(tid) => {
                libc::syscall(libc::SYS_rt_tgsigqueueinfo, process, tid, sent.signal, info)
            }
            None => libc::syscall(libc::SYS_rt_sigqueueinfo, process, sent.signal, info),
        }
    })
    .map(drop)
}

/// Las señales que esperan a un hilo parado, o con `shared` a cualquiera de su proceso.
pub fn pending_signals(tid: i32, shared: bool) -> io::Result<Vec<Pending>> {
    let mut found = Vec::new();
    loop {
        let mut batch = [Info::EMPTY; BATCH];
        let peek = Peek {
            skip: found.len() as u64,
            flags: if shared { PEEK_SHARED } else { 0 },
            count: BATCH as i32,
        };
        // SAFETY: el kernel lee la petición y escribe como mucho `BATCH` estructuras, que son las que hay.
        let count = check(unsafe {
            libc::ptrace(
                PTRACE_PEEKSIGINFO as _,
                tid,
                &raw const peek,
                batch.as_mut_ptr(),
            )
        } as libc::c_long)? as usize;
        found.extend(batch.iter().take(count).map(|info| Pending {
            signal: info.signal,
            timer: (info.code == libc::SI_TIMER).then_some(info.timer),
        }));
        if count < BATCH {
            return Ok(found);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn tells_one_open_file_from_another() {
        let null = || OwnedFd::from(std::fs::File::open("/dev/null").unwrap());
        let (one, other) = (null(), null());
        let copy = one.try_clone().unwrap();
        // SAFETY: no recibe nada.
        let own = unsafe { libc::gettid() };
        assert!(is_same_file(own, copy.as_raw_fd(), &one).unwrap());
        assert!(!is_same_file(own, other.as_raw_fd(), &one).unwrap());
    }

    #[test]
    fn a_silenced_timer_has_nothing_to_read() {
        // SAFETY: crea un descriptor, que es nuestro.
        let file = unsafe {
            let flags = libc::TFD_NONBLOCK | libc::TFD_CLOEXEC;
            let raw = check(libc::timerfd_create(libc::CLOCK_MONOTONIC, flags).into()).unwrap();
            OwnedFd::from_raw_fd(raw as i32)
        };
        clear_ticks(&file).unwrap();
        let mut file = std::fs::File::from(file);
        let error = io::Read::read(&mut file, &mut [0; 8]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    }
}
