use crate::check;
use std::io;

fn vectors(ours: *mut libc::c_void, address: u64, length: usize) -> (libc::iovec, libc::iovec) {
    let local = libc::iovec {
        iov_base: ours,
        iov_len: length,
    };
    let remote = libc::iovec {
        iov_base: address as *mut libc::c_void,
        iov_len: length,
    };
    (local, remote)
}

fn whole(moved: libc::c_long, length: usize) -> io::Result<()> {
    if moved as usize == length {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(libc::EFAULT))
    }
}

/// Llena `buffer` con la memoria de otro proceso, o falla si no está toda.
pub fn read_memory(pid: i32, address: u64, buffer: &mut [u8]) -> io::Result<()> {
    let (local, remote) = vectors(buffer.as_mut_ptr().cast(), address, buffer.len());
    // SAFETY: el kernel escribe solo en `buffer`; la otra dirección es de otro proceso y la comprueba él.
    let moved =
        unsafe { libc::process_vm_readv(pid, &raw const local, 1, &raw const remote, 1, 0) };
    whole(check(moved as libc::c_long)?, buffer.len())
}

pub fn write_memory(pid: i32, address: u64, data: &[u8]) -> io::Result<()> {
    let (local, remote) = vectors(data.as_ptr().cast_mut().cast(), address, data.len());
    // SAFETY: el kernel solo lee de `data`.
    let moved =
        unsafe { libc::process_vm_writev(pid, &raw const local, 1, &raw const remote, 1, 0) };
    whole(check(moved as libc::c_long)?, data.len())
}

pub fn read_u32(pid: i32, address: u64) -> io::Result<u32> {
    let mut bytes = [0; 4];
    read_memory(pid, address, &mut bytes)?;
    Ok(u32::from_ne_bytes(bytes))
}

pub fn read_u64(pid: i32, address: u64) -> io::Result<u64> {
    let mut bytes = [0; 8];
    read_memory(pid, address, &mut bytes)?;
    Ok(u64::from_ne_bytes(bytes))
}
