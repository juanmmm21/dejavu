//! `ptrace`: parar un hilo, mirarlo y dejarlo seguir.

use crate::check;
use std::io;
use std::mem::MaybeUninit;
use std::ptr;

pub type Registers = libc::user_regs_struct;

/// `libc` no las trae para musl.
const PTRACE_GETSIGMASK: u32 = 0x420a;
const PTRACE_GET_SYSCALL_INFO: u32 = 0x420e;
const PTRACE_EVENT_STOP: i32 = 128;
/// La añade al kernel de la máquina `guest/step-branches.patch`.
const PTRACE_STEP_BRANCHES: u32 = 0x4300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    /// Hasta que entre o salga de una llamada al sistema.
    ToSyscall,
    /// Una sola instrucción.
    Step,
    /// Una instrucción y todas las que hagan falta después para acabar tantos saltos condicionales. El kernel va paso
    /// a paso por su cuenta y no se pasa ni una. Si antes hay una llamada al sistema, para al entrar en ella.
    StepBranches(usize),
    Free,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Syscall,
    /// Le va a llegar esta señal.
    Signal(i32),
    /// Un hilo o proceso nuevo, que también queda parado.
    Clone,
    Fork,
    Vfork,
    Exec,
    /// Está acabando; aún tiene memoria.
    Exit,
    /// Parada pedida con [`interrupt`], la primera de un hilo nuevo o la de un grupo.
    Requested,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Stopped(Stop),
    Exited(i32),
    Killed(i32),
}

/// En qué lado de una llamada al sistema está parado un hilo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyscallStop {
    Entry,
    Exit,
    Neither,
}

/// # Errors
/// Los de `ptrace`; el más corriente, que el hilo ya no exista.
fn request(operation: impl Into<i64>, tid: i32, address: usize, data: usize) -> io::Result<i64> {
    // SAFETY: quien llama pasa en `data` un número o la dirección de algo suyo del tamaño que pide la operación.
    check(unsafe { libc::ptrace(operation.into() as _, tid, address, data) })
}

/// Empieza a seguir a `tid`, a sus hilos y a sus hijos. Si este proceso muere, mueren todos.
pub fn seize(tid: i32) -> io::Result<()> {
    let options = libc::PTRACE_O_TRACESYSGOOD
        | libc::PTRACE_O_TRACECLONE
        | libc::PTRACE_O_TRACEFORK
        | libc::PTRACE_O_TRACEVFORK
        | libc::PTRACE_O_TRACEEXEC
        | libc::PTRACE_O_TRACEEXIT
        | libc::PTRACE_O_EXITKILL;
    request(libc::PTRACE_SEIZE, tid, 0, options as usize).map(drop)
}

/// `signal` es la señal que se le entrega al seguir; cero, ninguna.
pub fn resume(tid: i32, how: Resume, signal: i32) -> io::Result<()> {
    let (operation, argument) = match how {
        Resume::ToSyscall => (libc::PTRACE_SYSCALL as i64, 0),
        Resume::Step => (libc::PTRACE_SINGLESTEP as i64, 0),
        Resume::StepBranches(count) => (PTRACE_STEP_BRANCHES.into(), count),
        Resume::Free => (libc::PTRACE_CONT as i64, 0),
    };
    request(operation, tid, argument, signal as usize).map(drop)
}

pub fn interrupt(tid: i32) -> io::Result<()> {
    request(libc::PTRACE_INTERRUPT, tid, 0, 0).map(drop)
}

pub fn registers(tid: i32) -> io::Result<Registers> {
    let mut registers = MaybeUninit::<Registers>::zeroed();
    request(
        libc::PTRACE_GETREGS,
        tid,
        0,
        registers.as_mut_ptr() as usize,
    )?;
    // SAFETY: solo tiene enteros, y estaba a cero antes de que el kernel escribiera.
    Ok(unsafe { registers.assume_init() })
}

pub fn set_registers(tid: i32, registers: &Registers) -> io::Result<()> {
    let address = ptr::from_ref(registers) as usize;
    request(libc::PTRACE_SETREGS, tid, 0, address).map(drop)
}

/// El número que acompaña a un suceso: el hilo nuevo, o cómo acaba el que termina.
pub fn event_message(tid: i32) -> io::Result<u64> {
    let mut message: u64 = 0;
    let address = &raw mut message as usize;
    request(libc::PTRACE_GETEVENTMSG, tid, 0, address)?;
    Ok(message)
}

pub fn syscall_stop(tid: i32) -> io::Result<SyscallStop> {
    // El primer byte de lo que contesta ya dice en qué lado está.
    let mut side = 0_u8;
    let address = &raw mut side as usize;
    request(PTRACE_GET_SYSCALL_INFO, tid, size_of::<u8>(), address)?;
    Ok(match side {
        1 => SyscallStop::Entry,
        2 => SyscallStop::Exit,
        _ => SyscallStop::Neither,
    })
}

/// Las señales que el hilo tiene tapadas, un bit por señal desde la 1.
pub fn signal_mask(tid: i32) -> io::Result<u64> {
    let mut mask: u64 = 0;
    request(
        PTRACE_GETSIGMASK,
        tid,
        size_of::<u64>(),
        &raw mut mask as usize,
    )?;
    Ok(mask)
}

/// Si la señal que tiene parado al hilo la causó una instrucción suya, y no otro proceso.
pub fn fault_address(tid: i32) -> io::Result<Option<u64>> {
    let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
    request(libc::PTRACE_GETSIGINFO, tid, 0, info.as_mut_ptr() as usize)?;
    // SAFETY: a cero es válida.
    let info = unsafe { info.assume_init() };
    // SAFETY: `si_code` positivo quiere decir que la mandó el kernel, y en una de memoria hay dirección.
    Ok((info.si_code > 0).then(|| unsafe { info.si_addr() } as u64))
}

/// Qué le ha pasado a `tid`. Sin `block`, nada si aún no le ha pasado nada.
pub fn wait(tid: i32, block: bool) -> io::Result<Option<Status>> {
    let mut raw = 0;
    let flags = libc::__WALL | if block { 0 } else { libc::WNOHANG };
    // SAFETY: escribe un entero nuestro.
    let found = check(unsafe { libc::waitpid(tid, &raw mut raw, flags) }.into())?;
    Ok((found != 0).then(|| decode(raw)))
}

fn decode(raw: i32) -> Status {
    if libc::WIFEXITED(raw) {
        return Status::Exited(libc::WEXITSTATUS(raw));
    }
    if libc::WIFSIGNALED(raw) {
        return Status::Killed(libc::WTERMSIG(raw));
    }
    let signal = libc::WSTOPSIG(raw);
    Status::Stopped(match raw >> 16 {
        0 if signal == libc::SIGTRAP | 0x80 => Stop::Syscall,
        0 => Stop::Signal(signal),
        libc::PTRACE_EVENT_CLONE => Stop::Clone,
        libc::PTRACE_EVENT_FORK => Stop::Fork,
        libc::PTRACE_EVENT_VFORK => Stop::Vfork,
        libc::PTRACE_EVENT_EXEC => Stop::Exec,
        libc::PTRACE_EVENT_EXIT => Stop::Exit,
        PTRACE_EVENT_STOP => Stop::Requested,
        _ => Stop::Signal(signal),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_what_waitpid_says() {
        let stopped = |signal: i32, event: i32| (event << 16) | (signal << 8) | 0x7f;
        let trap = libc::SIGTRAP;
        assert_eq!(decode(3 << 8), Status::Exited(3));
        assert_eq!(decode(libc::SIGKILL), Status::Killed(libc::SIGKILL));
        for (raw, stop) in [
            (stopped(trap | 0x80, 0), Stop::Syscall),
            (stopped(libc::SIGSEGV, 0), Stop::Signal(libc::SIGSEGV)),
            (stopped(trap, libc::PTRACE_EVENT_EXIT), Stop::Exit),
            (stopped(trap, PTRACE_EVENT_STOP), Stop::Requested),
        ] {
            assert_eq!(decode(raw), Status::Stopped(stop));
        }
    }
}
