//! De quién es una dirección de memoria: un futex compartido se conoce por su fichero, no por dónde lo ve cada
//! proceso.

use dj_core::FutexKey;
use std::io;

pub fn shared_key(pid: i32, address: u64) -> io::Result<Option<FutexKey>> {
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps"))?;
    Ok(maps.lines().find_map(|line| parse(line, address)))
}

/// `inicio-fin permisos desplazamiento dispositivo inodo [ruta]`
fn parse(line: &str, address: u64) -> Option<FutexKey> {
    let hexadecimal = |text| u64::from_str_radix(text, 16).ok();
    let mut fields = line.split_ascii_whitespace();
    let (start, end) = fields.next()?.split_once('-')?;
    let (start, end) = (hexadecimal(start)?, hexadecimal(end)?);
    if !(start..end).contains(&address) || !fields.next()?.ends_with('s') {
        return None;
    }
    let offset = hexadecimal(fields.next()?)?;
    let (major, minor) = fields.next()?.split_once(':')?;
    Some(FutexKey::Shared {
        device: hexadecimal(major)? << 32 | hexadecimal(minor)?,
        inode: fields.next()?.parse().ok()?,
        offset: offset + (address - start),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shared_memory_has_a_shared_key() {
        let shared = "7f0000001000-7f0000003000 rw-s 00002000 00:01 77 /dev/shm/x";
        let expected = FutexKey::Shared {
            device: 1,
            inode: 77,
            offset: 0x3010,
        };
        assert_eq!(parse(shared, 0x7f00_0000_2010), Some(expected));
        assert_eq!(parse(shared, 0x7f00_0000_3000), None);
        let private = "7f0000001000-7f0000003000 rw-p 00000000 00:00 0";
        assert_eq!(parse(private, 0x7f00_0000_2010), None);
        assert_eq!(parse("nonsense", 0), None);
    }
}
