//! Preparar el sitio donde corre el programa.

use crate::check;
use std::ffi::{CStr, CString, c_void};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::time::Duration;

/// Aparta procesos, montajes, nombre y red. El kernel de la máquina no
/// trae la memoria compartida de System V, así que no hay más que apartar. Los números de proceso valen para los hijos
/// que se creen después.
pub fn unshare() -> io::Result<()> {
    let flags = libc::CLONE_NEWPID | libc::CLONE_NEWNS | libc::CLONE_NEWUTS | libc::CLONE_NEWNET;
    // SAFETY: no recibe punteros.
    check(unsafe { libc::unshare(flags) }.into()).map(drop)
}

/// Los próximos hijos vuelven a contarse con los de este proceso. Hasta entonces Linux no le deja crear hilos.
pub fn rejoin_own_processes() -> io::Result<()> {
    let own = std::fs::File::open("/proc/self/ns/pid")?;
    // SAFETY: solo recibe un descriptor.
    check(unsafe { libc::setns(own.as_raw_fd(), libc::CLONE_NEWPID) }.into()).map(drop)
}

/// Crea un hijo que ejecuta `child` y acaba con lo que devuelva. Hay que llamarla sin más hilos en marcha.
pub fn fork(child: impl FnOnce() -> i32) -> io::Result<i32> {
    // SAFETY: con un solo hilo, el hijo es una copia entera y puede ejecutar cualquier cosa.
    match check(unsafe { libc::fork() }.into())? {
        0 => {
            let code = child();
            // SAFETY: acaba sin pasar por lo que el padre dejó pendiente de cerrar.
            unsafe { libc::_exit(code) }
        }
        pid => Ok(pid as i32),
    }
}

fn text(path: &Path) -> io::Result<CString> {
    Ok(CString::new(path.as_os_str().as_bytes())?)
}

fn mount_raw(
    source: &CStr,
    target: &CStr,
    kind: Option<&CStr>,
    flags: libc::c_ulong,
) -> io::Result<()> {
    let kind = kind.map_or(ptr::null(), CStr::as_ptr);
    // SAFETY: son cadenas terminadas en cero que viven hasta el final.
    check(unsafe { libc::mount(source.as_ptr(), target.as_ptr(), kind, flags, ptr::null()) }.into())
        .map(drop)
}

/// Que lo que se monte aquí no se vea fuera.
pub fn make_mounts_private() -> io::Result<()> {
    mount_raw(c"none", c"/", None, libc::MS_REC | libc::MS_PRIVATE)
}

/// Monta un sistema de ficheros de los que no tienen disco, o con `kind` vacío enseña `source` en `target`.
pub fn mount(source: &Path, target: &Path, kind: Option<&CStr>) -> io::Result<()> {
    let flags = if kind.is_none() { libc::MS_BIND } else { 0 };
    mount_raw(&text(source)?, &text(target)?, kind, flags)
}

pub fn enter_root(root: &Path) -> io::Result<()> {
    std::os::unix::fs::chroot(root)?;
    std::env::set_current_dir("/")
}

pub fn set_hostname(name: &str) -> io::Result<()> {
    // SAFETY: lee `name.len()` bytes de `name`.
    check(unsafe { libc::sethostname(name.as_ptr().cast(), name.len()) }.into()).map(drop)
}

/// Una red recién creada tiene hasta el bucle local apagado.
pub fn bring_loopback_up() -> io::Result<()> {
    // SAFETY: crea un descriptor.
    let raw = check(
        unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0) }.into(),
    )?;
    // SAFETY: es nuestro y nadie más lo tiene.
    let socket = unsafe { OwnedFd::from_raw_fd(raw as i32) };
    // SAFETY: `ifreq` a cero es válida.
    let mut request: libc::ifreq = unsafe { MaybeUninit::zeroed().assume_init() };
    for (slot, byte) in request.ifr_name.iter_mut().zip(b"lo") {
        *slot = *byte as libc::c_char;
    }
    request.ifr_ifru.ifru_flags = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
    // SAFETY: lee la petición, que está entera.
    check(
        unsafe {
            libc::ioctl(
                socket.as_raw_fd(),
                libc::SIOCSIFFLAGS as _,
                &raw const request,
            )
        }
        .into(),
    )
    .map(drop)
}

/// Leer el contador de ciclos falla desde ahora en este proceso y en los que nazcan de él, también tras un `exec`:
/// así puede contestarlo el trazador.
///
/// El trazador se lo prohíbe también a sí mismo. Si no, el kernel cambiaría el permiso cada vez que pasa de uno a
/// otro, y dentro de una máquina virtual eso cuesta varios microsegundos.
pub fn forbid_cycle_counter() -> io::Result<()> {
    // SAFETY: no recibe punteros.
    check(unsafe { libc::prctl(libc::PR_SET_TSC, libc::PR_TSC_SIGSEGV, 0, 0, 0) }.into()).map(drop)
}

/// En el hijo, justo antes de ejecutar el programa: que sus direcciones sean siempre las mismas.
pub fn prepare_to_be_traced() -> io::Result<()> {
    // SAFETY: ninguna recibe punteros.
    unsafe {
        check(libc::personality(libc::ADDR_NO_RANDOMIZE as libc::c_ulong).into())?;
        check(libc::setsid().into())?;
    }
    Ok(())
}

/// Este hilo pasa por delante de los demás en cuanto tiene algo que hacer: así corta al otro a tiempo.
pub fn take_priority() -> io::Result<()> {
    let priority = 1_i32;
    // Los programas y el vigilante que nazcan de aquí no la heredan.
    let policy = libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK;
    // SAFETY: lee la prioridad, que es un entero. Va directa al kernel porque en musl la función no está hecha.
    check(unsafe { libc::syscall(libc::SYS_sched_setscheduler, 0, policy, &raw const priority) })
        .map(drop)
}

/// El tope que le puso otro proceso a leer o a escribir en su socket `fd`. Nada si no lo tiene o no es un
/// socket.
pub fn socket_timeout(pid: i32, fd: i32, sending: bool) -> io::Result<Option<Duration>> {
    let option = if sending {
        libc::SO_SNDTIMEO
    } else {
        libc::SO_RCVTIMEO
    };
    // SAFETY: crean descriptores, y `getsockopt` escribe en un `timeval` nuestro de ese tamaño.
    unsafe {
        let raw = check(libc::syscall(libc::SYS_pidfd_open, pid, 0))?;
        let process = OwnedFd::from_raw_fd(raw as i32);
        let raw = libc::syscall(libc::SYS_pidfd_getfd, process.as_raw_fd(), fd, 0);
        let Ok(raw) = check(raw) else { return Ok(None) };
        let socket = OwnedFd::from_raw_fd(raw as i32);
        let mut limit = libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        };
        let mut size = size_of::<libc::timeval>() as libc::socklen_t;
        let result = libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            option,
            (&raw mut limit).cast::<c_void>(),
            &raw mut size,
        );
        if result != 0 {
            return Ok(None);
        }
        let limit = Duration::new(limit.tv_sec as u64, limit.tv_usec as u32 * 1000);
        Ok((!limit.is_zero()).then_some(limit))
    }
}

/// Lleva al disco todo lo que se haya escrito, y vuelve cuando ya está.
pub fn flush_disks() {
    // SAFETY: no recibe nada ni puede fallar.
    unsafe { libc::sync() }
}

/// Pone en hora el reloj del kernel, que pasa a ser el de las fechas de los ficheros.
pub fn set_kernel_clock(date: Duration) -> io::Result<()> {
    let date = libc::timespec {
        tv_sec: date.as_secs() as _,
        tv_nsec: date.subsec_nanos().into(),
    };
    // SAFETY: solo lee una estructura nuestra.
    check(unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &raw const date) }.into()).map(drop)
}
