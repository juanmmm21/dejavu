//! Los puertos que elige el kernel cuando el programa no pide ninguno en concreto.

use std::io;

const RANGE: &str = "/proc/sys/net/ipv4/ip_local_port_range";
const FIRST: u16 = 32_768;
const LAST: u16 = 60_999;

/// El kernel los elige al azar dentro de un rango. Dejándole un solo puerto cada vez, no tiene qué elegir.
#[derive(Debug)]
pub struct Ports {
    next: u16,
}

impl Ports {
    pub fn new() -> Self {
        Self { next: FIRST }
    }

    /// Prepara el siguiente. No se repiten hasta dar la vuelta entera, para no topar con uno en uso.
    pub fn offer(&mut self) -> io::Result<()> {
        let port = self.take();
        std::fs::write(RANGE, format!("{port} {port}"))
    }

    fn take(&mut self) -> u16 {
        let port = self.next;
        self.next = if port == LAST { FIRST } else { port + 1 };
        port
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_around_the_whole_range() {
        let mut ports = Ports::new();
        let taken: Vec<_> = (0..=LAST - FIRST).map(|_| ports.take()).collect();
        assert!(taken.iter().copied().eq(FIRST..=LAST));
        assert_eq!(ports.take(), FIRST);
    }
}
