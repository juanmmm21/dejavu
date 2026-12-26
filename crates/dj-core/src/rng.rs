/// SplitMix64, escrito aquí para que una semilla signifique lo mismo aunque se actualice cualquier dependencia.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    /// Cada `stream` es una secuencia aparte: pedir más bytes aleatorios no cambia el orden de los hilos.
    #[must_use]
    pub fn new(seed: u64, stream: u64) -> Self {
        let mut mixer = Self(seed);
        let start = mixer.next_u64();
        let mut rng = Self(start ^ stream.wrapping_mul(0xd6e8_feb8_6659_fd93));
        rng.next_u64();
        rng
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// De 0 a `limit`, sin incluirlo. Con cero devuelve cero.
    pub fn below(&mut self, limit: u64) -> u64 {
        // El sesgo es de `limit` entre 2^64, y aquí nunca pasa de unos millones.
        self.next_u64().checked_rem(limit).unwrap_or(0)
    }

    /// Sale una de cada `n` veces; con cero, nunca.
    pub fn one_in(&mut self, n: u64) -> bool {
        n != 0 && self.below(n) == 0
    }

    pub fn fill(&mut self, buffer: &mut [u8]) {
        for chunk in buffer.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Si esto cambia, las semillas que alguien haya apuntado dejan de servir.
    #[test]
    fn a_seed_means_the_same_forever() {
        let mut rng = Rng(0);
        assert_eq!(rng.next_u64(), 0xe220_a839_7b1d_cdaf);
        assert_eq!(rng.next_u64(), 0x6e78_9e6a_a1b9_65f4);
    }

    #[test]
    fn streams_and_seeds_differ() {
        let first = |seed, stream| Rng::new(seed, stream).next_u64();
        assert_ne!(first(1, 0), first(1, 1));
        assert_ne!(first(1, 0), first(2, 0));
        assert_eq!(first(7, 3), first(7, 3));
    }

    #[test]
    fn fills_buffers_of_any_length() {
        for length in 0..20 {
            let mut buffer = vec![0; length];
            Rng::new(1, 2).fill(&mut buffer);
            let mut longer = vec![0; length + 5];
            Rng::new(1, 2).fill(&mut longer);
            assert_eq!(buffer, longer[..length]);
        }
    }
}
