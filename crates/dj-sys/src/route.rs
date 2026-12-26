//! Cambios en la red interna que solo se pueden pedir por netlink.

use crate::check;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};

const RTAX_QUICKACK: u16 = 15;
const LOOPBACK: u32 = 1;
/// Longitud, tipo, indicadores, número y emisor.
const HEADER: usize = 16;

/// Que cada dato que llega por la red interna se confirme en el acto.
///
/// Lo normal es que Linux espere hasta 40 ms por si puede ahorrarse la confirmación, y que quien envía trozos pequeños
/// la espere para mandar el siguiente: el momento en que llegaran dependería del reloj de verdad.
pub fn acknowledge_at_once() -> io::Result<()> {
    // SAFETY: crea un descriptor.
    let raw = check(
        unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                libc::NETLINK_ROUTE,
            )
        }
        .into(),
    )?;
    // SAFETY: es nuestro y nadie más lo tiene.
    let mut socket = File::from(unsafe { OwnedFd::from_raw_fd(raw as i32) });
    // Las dos que pone el kernel al encender la red interna.
    for (address, length) in [([127, 0, 0, 0], 8), ([127, 0, 0, 1], 32)] {
        socket.write_all(&request(address, length))?;
        let mut answer = [0; 512];
        let read = socket.read(&mut answer)?;
        // Siempre es un `NLMSG_ERROR`, que empieza por el error en negativo o cero.
        let code = answer[..read]
            .get(HEADER..HEADER + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(i32::from_ne_bytes)
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        if code != 0 {
            return Err(io::Error::from_raw_os_error(-code));
        }
    }
    Ok(())
}

/// Cambiar una ruta local por la misma con confirmación inmediata.
fn request(address: [u8; 4], length: u8) -> Vec<u8> {
    let mut body = vec![
        libc::AF_INET as u8,
        length,
        0,
        0,
        libc::RT_TABLE_LOCAL,
        libc::RTPROT_KERNEL,
        libc::RT_SCOPE_HOST,
        libc::RTN_LOCAL,
    ];
    body.extend(0_u32.to_ne_bytes());
    attribute(&mut body, libc::RTA_DST, &address);
    attribute(&mut body, libc::RTA_OIF, &LOOPBACK.to_ne_bytes());
    attribute(&mut body, libc::RTA_PREFSRC, &[127, 0, 0, 1]);
    let mut metrics = Vec::new();
    attribute(&mut metrics, RTAX_QUICKACK, &1_u32.to_ne_bytes());
    attribute(&mut body, libc::RTA_METRICS, &metrics);

    let flags = libc::NLM_F_REQUEST | libc::NLM_F_ACK | libc::NLM_F_REPLACE;
    let mut message = Vec::with_capacity(HEADER + body.len());
    message.extend(((HEADER + body.len()) as u32).to_ne_bytes());
    message.extend(libc::RTM_NEWROUTE.to_ne_bytes());
    message.extend((flags as u16).to_ne_bytes());
    message.extend([0; 8]);
    message.extend(body);
    message
}

/// Todas las que se usan aquí ocupan un múltiplo de cuatro, así que no hace falta relleno.
fn attribute(body: &mut Vec<u8>, kind: u16, value: &[u8]) {
    debug_assert!(value.len().is_multiple_of(4));
    body.extend((value.len() as u16 + 4).to_ne_bytes());
    body.extend(kind.to_ne_bytes());
    body.extend(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_says_its_own_size() {
        let message = request([127, 0, 0, 1], 32);
        assert_eq!(message.len(), 28 + 8 + 8 + 8 + 12);
        assert_eq!(message[..4], (message.len() as u32).to_ne_bytes());
    }
}
