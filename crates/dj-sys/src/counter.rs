//! Contador de saltos condicionales de la CPU. Es el único que no se equivoca cuando llega una interrupción: el
//! de instrucciones cuenta de más.

use crate::check;
use crate::signals::COUNTER_SIGNAL;
use std::arch::x86_64::__cpuid;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const PERF_TYPE_RAW: u32 = 4;
/// `PERF_FLAG_FD_CLOEXEC`.
const CLOSE_ON_EXEC: libc::c_ulong = 8;
/// `disabled`, `exclude_kernel` y `exclude_hv`, según su sitio en `perf_event_attr`.
const FLAGS: u64 = 1 | 1 << 5 | 1 << 6;
const ENABLE: libc::c_ulong = 0x2400;
const DISABLE: libc::c_ulong = 0x2401;
const RESET: libc::c_ulong = 0x2403;
const PERIOD: libc::c_ulong = 0x4008_2404;
/// Las de `fcntl` para elegir qué señal llega y a qué hilo; `libc` no las trae para musl.
const F_SETSIG: libc::c_int = 10;
const F_SETOWN_EX: libc::c_int = 15;
const F_OWNER_TID: libc::c_int = 0;
/// Tan largo que no avisa nunca.
const NEVER: u64 = 1 << 40;

/// Los campos de `perf_event_attr` en su primera versión, que todos los kernels aceptan.
#[repr(C)]
struct Attributes {
    kind: u32,
    size: u32,
    config: u64,
    sample_period: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup_events: u32,
    breakpoint_type: u32,
    breakpoint_address: u64,
}

/// Qué contar en esta CPU: los saltos condicionales terminados y, donde los estropean, los bloqueos deshechos.
fn events() -> io::Result<(u64, Option<u64>)> {
    let vendor = __cpuid(0);
    match &vendor.ebx.to_le_bytes() {
        b"Auth" => Ok((0xd1, Some(0x0825))),
        b"Genu" => Ok((0x01c4, None)),
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "only AMD Zen and Intel processors can count branches exactly",
        )),
    }
}

/// Un contador del código de `tid`, parado.
fn open(tid: i32, event: u64) -> io::Result<File> {
    let attributes = Attributes {
        kind: PERF_TYPE_RAW,
        size: size_of::<Attributes>() as u32,
        config: event,
        sample_period: NEVER,
        sample_type: 0,
        read_format: 0,
        flags: FLAGS,
        wakeup_events: 1,
        breakpoint_type: 0,
        breakpoint_address: 0,
    };
    // SAFETY: lee la estructura, que anuncia su propio tamaño, y devuelve un descriptor.
    let raw = check(unsafe {
        libc::syscall(
            libc::SYS_perf_event_open,
            &raw const attributes,
            tid,
            -1,
            -1,
            CLOSE_ON_EXEC,
        )
    })?;
    // SAFETY: es nuestro y nadie más lo tiene.
    Ok(File::from(unsafe { OwnedFd::from_raw_fd(raw as i32) }))
}

fn control(counter: &File, operation: libc::c_ulong, argument: u64) -> io::Result<()> {
    // SAFETY: `PERIOD` lee un u64 que vive hasta el final; las demás no miran el argumento.
    let result = unsafe { libc::ioctl(counter.as_raw_fd(), operation as _, &raw const argument) };
    check(result.into()).map(drop)
}

fn read(mut counter: &File) -> io::Result<u64> {
    let mut bytes = [0; 8];
    counter.read_exact(&mut bytes)?;
    Ok(u64::from_ne_bytes(bytes))
}

/// Cuenta los saltos de un hilo.
///
/// Los Ryzen ejecutan las instrucciones de bloqueo por adelantado y, cuando tienen que deshacerlas, alguna vez
/// cuentan dos veces los saltos de en medio. Quitarlo exige ser root en el ordenador, así que se vigila: si no
/// deshizo ninguna, la cuenta es exacta.
#[derive(Debug)]
pub struct Counter {
    branches: File,
    undone_locks: Option<File>,
}

impl Counter {
    /// Sigue a `tid` esté donde esté; empieza parado. Avisa con una señal al hilo que llama, no a `tid`: un
    /// programa que tapa todas las señales se saltaría el aviso.
    pub fn new(tid: i32) -> io::Result<Self> {
        let (branches, undone_locks) = events()?;
        let branches = open(tid, branches)?;
        let undone_locks = undone_locks.map(|event| open(tid, event)).transpose()?;
        let fd = branches.as_raw_fd();
        // SAFETY: `gettid` no toca memoria; `fcntl` solo lee enteros y un `f_owner_ex` nuestro, que son dos.
        unsafe {
            let owner = [F_OWNER_TID, libc::gettid()];
            check(libc::fcntl(fd, F_SETOWN_EX, &raw const owner).into())?;
            check(libc::fcntl(fd, F_SETSIG, COUNTER_SIGNAL).into())?;
            check(libc::fcntl(fd, libc::F_SETFL, libc::O_ASYNC).into())?;
        }
        Ok(Self {
            branches,
            undone_locks,
        })
    }

    /// Vuelve a cero y avisará pasados `period` saltos, o alguno más.
    pub fn start(&self, period: u64) -> io::Result<()> {
        if let Some(locks) = &self.undone_locks {
            control(locks, RESET, 0)?;
            control(locks, ENABLE, 0)?;
        }
        control(&self.branches, RESET, 0)?;
        control(&self.branches, PERIOD, period)?;
        control(&self.branches, ENABLE, 0)
    }

    pub fn stop(&self) -> io::Result<()> {
        control(&self.branches, DISABLE, 0)?;
        self.undone_locks
            .as_ref()
            .map_or(Ok(()), |locks| control(locks, DISABLE, 0))
    }

    pub fn count(&self) -> io::Result<u64> {
        read(&self.branches)
    }

    /// Si la última cuenta puede llevar saltos de más.
    pub fn is_doubtful(&self) -> io::Result<bool> {
        let undone = self.undone_locks.as_ref().map(read).transpose()?;
        Ok(undone.is_some_and(|undone| undone > 0))
    }
}
