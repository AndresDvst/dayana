//! SHA-256 propio, para verificar el modelo, el PKCE de Calendar y el *digest* de lo que muestra una
//! aprobación (M10). Los vectores de FIPS 180-4 están en `tests/sha256.rs`.

/// Constantes de ronda de SHA-256 (FIPS 180-4, §4.2.2).
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// sha256 en hexadecimal minúscula.
pub fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// sha256 de `data`. A mano (FIPS 180-4): un control de integridad no justifica una dependencia
/// nueva (SEC no aprobó `sha2`); lo cubren los vectores de NIST en las pruebas. También da el
/// `code_challenge` S256 del *login* de Calendar (F5-U05a).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let (blocks, rest) = data.as_chunks::<64>();
    for block in blocks {
        sha256_block(&mut h, block);
    }
    // Relleno solo del final: el resto, 0x80, ceros hasta 56 mod 64 y la longitud en bits (big endian).
    let mut tail = [0u8; 128];
    tail[..rest.len()].copy_from_slice(rest);
    tail[rest.len()] = 0x80;
    let end = if rest.len() < 56 { 64 } else { 128 };
    tail[end - 8..end].copy_from_slice(&(data.len() as u64).wrapping_mul(8).to_be_bytes());
    for block in tail[..end].as_chunks::<64>().0 {
        sha256_block(&mut h, block);
    }
    let mut out = [0u8; 32];
    for (dst, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *dst = word.to_be_bytes();
    }
    out
}

/// SHA-256 por trozos, para verificar un archivo grande (un modelo de 190 MB) sin leerlo entero a
/// memoria (CC-01). El resultado es idéntico al de [`sha256`] sobre la concatenación de los trozos:
/// lo cubren los vectores de NIST en `tests/sha256.rs` con cortes arbitrarios.
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    /// Bytes del bloque incompleto a la espera de completar 64 (0..64).
    buf: [u8; 64],
    buflen: usize,
    /// Total de bytes ya absorbidos; hace falta para la longitud en bits del relleno.
    total: u64,
}

impl Default for Sha256 {
    fn default() -> Sha256 {
        Sha256::new()
    }
}

impl Sha256 {
    /// Estado inicial de FIPS 180-4 (constantes `H0`..`H7`).
    #[must_use]
    pub fn new() -> Sha256 {
        Sha256 {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buflen: 0,
            total: 0,
        }
    }

    /// Absorbe `data`. Se puede llamar las veces que haga falta; el orden define el mensaje.
    pub fn update(&mut self, data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        let mut rest = data;
        // Primero completar el bloque pendiente.
        if self.buflen > 0 {
            let take = (64 - self.buflen).min(rest.len());
            self.buf[self.buflen..self.buflen + take].copy_from_slice(&rest[..take]);
            self.buflen += take;
            rest = &rest[take..];
            if self.buflen == 64 {
                let block = self.buf;
                sha256_block(&mut self.h, &block);
                self.buflen = 0;
            }
        }
        // Bloques completos directamente.
        let (blocks, tail) = rest.as_chunks::<64>();
        for block in blocks {
            sha256_block(&mut self.h, block);
        }
        if !tail.is_empty() {
            self.buf[..tail.len()].copy_from_slice(tail);
            self.buflen = tail.len();
        }
    }

    /// Cierra el hash y devuelve el digest. Consume el estado: tras esto no se puede seguir.
    #[must_use]
    pub fn finish(self) -> [u8; 32] {
        let Sha256 {
            mut h,
            buf,
            buflen,
            total,
        } = self;
        // Relleno de FIPS 180-4 §5.1.1 sobre el mensaje completo. La cola puede pedir dos bloques
        // (55 o más bytes pendientes), así que se copia a un búfer de 128.
        let bits = total.wrapping_mul(8);
        let mut tail = [0u8; 128];
        tail[..buflen].copy_from_slice(&buf[..buflen]);
        tail[buflen] = 0x80;
        let end = if buflen < 56 { 64 } else { 128 };
        // Los bytes entre `buflen + 1` y `end - 8` ya son cero; solo hace falta la longitud.
        tail[end - 8..end].copy_from_slice(&bits.to_be_bytes());
        for block in tail[..end].as_chunks::<64>().0 {
            sha256_block(&mut h, block);
        }
        let mut out = [0u8; 32];
        for (dst, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
            *dst = word.to_be_bytes();
        }
        out
    }

    /// Digest en hexadecimal minúscula, como [`sha256_hex`].
    #[must_use]
    pub fn finish_hex(self) -> String {
        self.finish().iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// Compresión de un bloque de 64 bytes (FIPS 180-4, §6.2.2).
fn sha256_block(h: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (wi, b) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *wi = u32::from_be_bytes(*b);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for (k, wi) in K.iter().zip(w) {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(*k)
            .wrapping_add(wi);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        (hh, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
    }
    for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
        *x = x.wrapping_add(y);
    }
}
