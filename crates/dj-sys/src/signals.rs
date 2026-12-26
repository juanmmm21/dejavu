//! Cómo se entera el trazador de que tiene algo que mirar.

use crate::check;
use std::io;
use std::mem::MaybeUninit;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// Es la 40: libre en musl y en glibc.
pub(crate) const COUNTER_SIGNAL: i32 = 40;
const IDLE_SIGNAL: i32 = 41;
/// Por si una señal se pierde: se vuelve a mirar pasado esto. No decide nada, solo evita quedarse colgado.
const RECHECK: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ring {
    /// A algún hilo seguido le ha pasado algo.
    Child,
    /// El contador ha llegado.
    Counter,
    /// La CPU se ha quedado sin nada que hacer.
    Idle,
    /// Nada, pero conviene volver a mirar.
    Silence,
}

/// Las señales que recibe el trazador, tapadas para recogerlas de una en una.
#[derive(Debug)]
pub struct Doorbell(libc::sigset_t);

impl Doorbell {
    /// Hay que llamarla antes de crear otros hilos, para que hereden las señales tapadas.
    pub fn new() -> io::Result<Self> {
        let mut set = MaybeUninit::<libc::sigset_t>::zeroed();
        // SAFETY: `sigemptyset` la deja iniciada, y las demás reciben un conjunto ya válido.
        let set = unsafe {
            libc::sigemptyset(set.as_mut_ptr());
            let mut set = set.assume_init();
            for signal in [libc::SIGCHLD, COUNTER_SIGNAL, IDLE_SIGNAL] {
                libc::sigaddset(&raw mut set, signal);
            }
            let none = std::ptr::null_mut();
            check(libc::sigprocmask(libc::SIG_BLOCK, &raw const set, none).into())?;
            set
        };
        Ok(Self(set))
    }

    /// Deja las señales como las espera un programa recién nacido.
    pub fn release(&self) -> io::Result<()> {
        let none = std::ptr::null_mut();
        // SAFETY: el conjunto es válido.
        check(unsafe { libc::sigprocmask(libc::SIG_UNBLOCK, &raw const self.0, none) }.into())
            .map(drop)
    }

    fn take(&self, limit: Duration) -> io::Result<Ring> {
        let limit = libc::timespec {
            tv_sec: limit.as_secs() as _,
            tv_nsec: limit.subsec_nanos().into(),
        };
        let none = std::ptr::null_mut();
        // SAFETY: el conjunto y el tiempo son nuestros, y no se pide la información de la señal.
        let signal = unsafe { libc::sigtimedwait(&raw const self.0, none, &raw const limit) };
        match check(signal.into()) {
            Ok(signal) if signal == COUNTER_SIGNAL.into() => Ok(Ring::Counter),
            Ok(signal) if signal == IDLE_SIGNAL.into() => Ok(Ring::Idle),
            Ok(_) => Ok(Ring::Child),
            Err(error) => match error.raw_os_error() {
                Some(libc::EAGAIN | libc::EINTR) => Ok(Ring::Silence),
                _ => Err(error),
            },
        }
    }

    pub fn wait(&self) -> io::Result<Ring> {
        self.take(RECHECK)
    }

    /// Tira los avisos de lo que ya pasó.
    pub fn clear(&self) -> io::Result<()> {
        while self.take(Duration::ZERO)? != Ring::Silence {}
        Ok(())
    }
}

/// Avisa cuando la CPU se queda libre. Es la forma de saber que un hilo se ha parado dentro de una llamada: el
/// vigilante corre solo si nadie más quiere, así que si llega a correr es que el otro duerme.
#[derive(Debug)]
pub struct IdleWatch(Arc<(Mutex<bool>, Condvar)>);

impl IdleWatch {
    /// Solo sirve en una máquina de una CPU.
    pub fn start() -> io::Result<Self> {
        let shared = Arc::new((Mutex::new(false), Condvar::new()));
        // SAFETY: no reciben punteros.
        let (process, thread) = unsafe { (libc::getpid(), libc::gettid()) };
        let theirs = Arc::clone(&shared);
        let (ready, started) = std::sync::mpsc::channel();
        thread::Builder::new().spawn(move || {
            let priority = 0_i32;
            // SAFETY: cambia solo la prioridad de este hilo.
            let result = check(unsafe {
                libc::syscall(
                    libc::SYS_sched_setscheduler,
                    0,
                    libc::SCHED_IDLE,
                    &raw const priority,
                )
            });
            let failed = result.is_err();
            // Si quien espera ya no está, no hay a quién contárselo.
            let _ = ready.send(result.map(drop));
            if failed {
                return;
            }
            let (armed, changed) = &*theirs;
            loop {
                let mut wanted = armed.lock().unwrap_or_else(PoisonError::into_inner);
                while !*wanted {
                    wanted = changed.wait(wanted).unwrap_or_else(PoisonError::into_inner);
                }
                *wanted = false;
                drop(wanted);
                // SAFETY: una señal a un hilo de este proceso, que vive tanto como él.
                unsafe { libc::syscall(libc::SYS_tgkill, process, thread, IDLE_SIGNAL) };
            }
        })?;
        started
            .recv()
            .map_err(|_| io::Error::other("the idle watcher ended"))??;
        Ok(Self(shared))
    }

    /// Pide un aviso, uno solo.
    pub fn arm(&self) {
        let (armed, changed) = &*self.0;
        *armed.lock().unwrap_or_else(PoisonError::into_inner) = true;
        changed.notify_one();
    }
}
