//! Lo que el trazador le pide a Linux, detrás de funciones seguras. Es el único crate con `unsafe`.

mod counter;
mod memory;
mod process;
mod route;
mod signals;
mod timers;
mod trace;

pub use counter::Counter;
pub use memory::{read_memory, read_u32, read_u64, write_memory};
pub use process::{
    bring_loopback_up, enter_root, flush_disks, forbid_cycle_counter, fork, make_mounts_private,
    mount, prepare_to_be_traced, rejoin_own_processes, set_hostname, set_kernel_clock,
    socket_timeout, take_priority, unshare,
};
pub use route::acknowledge_at_once;
pub use signals::{Doorbell, IdleWatch, Ring};
pub use timers::{
    Pending, TimerSignal, borrow_file, clear_ticks, is_same_file, pending_signals,
    send_timer_signal, set_ticks,
};
pub use trace::{
    Registers, Resume, Status, Stop, SyscallStop, event_message, fault_address, interrupt,
    registers, resume, seize, set_registers, signal_mask, syscall_stop, wait,
};

use std::io;

/// Convierte el `-1` de libc en un error.
fn check(result: libc::c_long) -> io::Result<libc::c_long> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}
