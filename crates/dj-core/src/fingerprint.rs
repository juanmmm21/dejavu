/// Resumen de todo lo que pasó en una ejecución. Dos ejecuciones iguales dan el mismo.
///
/// Es FNV-1a: basta para notar una diferencia, no para que nadie se fíe de él ante un adversario.
#[derive(Clone, Debug)]
pub struct Fingerprint(u64);

impl Default for Fingerprint {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Fingerprint {
    pub fn add(&mut self, values: &[u64]) {
        for value in values {
            self.add_bytes(&value.to_le_bytes());
        }
    }

    pub fn add_bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = (self.0 ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }

    #[must_use]
    pub fn value(&self) -> u64 {
        self.0
    }
}
