//! W-06b (tanda A): `sha256` pasa de `dayana-voice` a `dayana-common` para que lo usen
//! también la ventana de Windows y el demonio (el *digest* de lo mostrado). Mismos vectores de NIST
//! (FIPS 180-4) que tenía su prueba en `dayana-voice`.
//!
//! Contrato: `dayana_common::sha256::sha256(data: &[u8]) -> [u8; 32]`.

use dayana_common::sha256::{Sha256, sha256, sha256_hex};

fn hex(digest: [u8; 32]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn known_vectors() {
    assert_eq!(
        hex(sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex(sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // Dos bloques: el relleno cae en el segundo.
    assert_eq!(
        hex(sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    assert_eq!(
        hex(sha256(&vec![b'a'; 1_000_000])),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn padding_edges() {
    // 55 cabe en un bloque con la longitud; 56 y 63 piden un 2.º bloque; 64 es un bloque exacto.
    for (n, want) in [
        (
            55,
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318",
        ),
        (
            56,
            "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a",
        ),
        (
            63,
            "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34",
        ),
        (
            64,
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
        ),
    ] {
        assert_eq!(hex(sha256(&vec![b'a'; n])), want, "{n} bytes");
    }
}

#[test]
fn sha256_hex_is_the_lowercase_hex_of_the_digest() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

/// El hasher por trozos (W-09b, para verificar un modelo de 190 MB sin leerlo entero a memoria)
/// da el mismo digest que la pasada única, con cortes arbitrarios: corta en cada frontera de bloque
/// (64 bytes), en un byte antes y después, y con trozos de longitud variada.
#[test]
fn streaming_matches_one_shot_with_arbitrary_cuts() {
    // Mensajes de NIST y otros que cruzan varias fronteras de bloque.
    let messages: [&[u8]; 6] = [
        b"",
        b"abc",
        b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
        b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
        b"the quick brown fox jumps over the lazy dog",
        b"1234567890",
    ];
    for msg in messages {
        let want = sha256(msg);
        // Cortes: uno por cada posición de 0 a len (cubre todas las fronteras de bloque).
        for cut in 0..=msg.len() {
            let mut h = Sha256::new();
            h.update(&msg[..cut]);
            h.update(&msg[cut..]);
            assert_eq!(h.finish(), want, "msg de {} con corte {cut}", msg.len());
        }
        // Cortes de un byte, por trozos, hasta la longitud de 1 byte.
        let mut h = Sha256::new();
        for b in msg.iter().copied() {
            h.update(&[b]);
        }
        assert_eq!(h.finish(), want, "msg de {} byte a byte", msg.len());
    }
}

/// `finish_hex` en minúscula coincide con `sha256_hex` sobre el mismo mensaje, por trozos.
#[test]
fn streaming_hex_matches_direct_hex() {
    let msg: Vec<u8> = (0..200u32).map(|i| (i * 7) as u8).collect();
    let mut h = Sha256::new();
    for chunk in msg.chunks(13) {
        h.update(chunk);
    }
    assert_eq!(h.finish_hex(), sha256_hex(&msg));
}
