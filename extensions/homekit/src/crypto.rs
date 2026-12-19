//! The cryptography of HomeKit pairing and sessions, on `ring`: HKDF-SHA-512, ChaCha20-Poly1305,
//! Ed25519 (the long-term keys) and X25519 (the key agreement of each session).
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::agreement::{self, EphemeralPrivateKey, X25519};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};

struct Length(usize);

impl ring::hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

/// 32 bytes of HKDF-SHA-512.
pub fn hkdf(secret: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA512, salt)
        .extract(secret)
        .expand(&[info], Length(32))
        .and_then(|okm| okm.fill(&mut out))
        .expect("32 bytes of HKDF-SHA-512");
    out
}

/// The nonce of a pairing message: four zero bytes and its 8-byte name (`PS-Msg05`).
pub fn named_nonce(name: &[u8; 8]) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(name);
    nonce
}

/// The nonce of a session frame: four zero bytes and the frame's number, little-endian.
pub fn counter_nonce(counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_le_bytes());
    nonce
}

fn key(key: &[u8; 32]) -> LessSafeKey {
    LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, key).expect("a 32-byte key"))
}

/// `data` encrypted, with its 16-byte tag after it.
pub fn seal(secret: &[u8; 32], nonce: [u8; 12], aad: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    key(secret)
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            &mut out,
        )
        .expect("ChaCha20-Poly1305 seals");
    out
}

/// The plain text of `data` (with its tag), or none when it was not made with the key.
pub fn open(secret: &[u8; 32], nonce: [u8; 12], aad: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let mut out = data.to_vec();
    let plain = key(secret)
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            &mut out,
        )
        .ok()?
        .len();
    out.truncate(plain);
    Some(out)
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    SystemRandom::new().fill(&mut out).expect("random bytes");
    out
}

/// SHA-512 of the parts one after the other.
pub fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    let mut context = ring::digest::Context::new(&ring::digest::SHA512);
    for part in parts {
        context.update(part);
    }
    let mut out = [0u8; 64];
    out.copy_from_slice(context.finish().as_ref());
    out
}

/// An Ed25519 long-term key, kept as its 32-byte seed.
pub struct Signer(Ed25519KeyPair);

impl Signer {
    pub fn new(seed: &[u8; 32]) -> Self {
        Self(Ed25519KeyPair::from_seed_unchecked(seed).expect("a 32-byte seed"))
    }

    pub fn public(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.0.public_key().as_ref());
        out
    }

    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.0.sign(message).as_ref().to_vec()
    }
}

/// Whether `signature` is `public`'s over `message`.
pub fn verify(public: &[u8], message: &[u8], signature: &[u8]) -> bool {
    UnparsedPublicKey::new(&ED25519, public)
        .verify(message, signature)
        .is_ok()
}

/// A key of one session's X25519 agreement, and its public half.
pub fn ephemeral() -> (EphemeralPrivateKey, [u8; 32]) {
    let private =
        EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).expect("an X25519 key");
    let mut public = [0u8; 32];
    public.copy_from_slice(
        private
            .compute_public_key()
            .expect("its public key")
            .as_ref(),
    );
    (private, public)
}

/// The shared secret with `peer`'s public key.
pub fn agree(private: EphemeralPrivateKey, peer: &[u8]) -> Option<[u8; 32]> {
    agreement::agree_ephemeral(
        private,
        &agreement::UnparsedPublicKey::new(&X25519, peer),
        |secret| {
            let mut out = [0u8; 32];
            out.copy_from_slice(secret);
            out
        },
    )
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_data_opens_with_the_same_key_and_nonce_only() {
        let secret = random::<32>();
        let sealed = seal(&secret, named_nonce(b"PS-Msg05"), b"", b"hello");
        assert_eq!(sealed.len(), 5 + 16);
        assert_eq!(
            open(&secret, named_nonce(b"PS-Msg05"), b"", &sealed).unwrap(),
            b"hello"
        );
        assert!(open(&secret, named_nonce(b"PS-Msg06"), b"", &sealed).is_none());
        assert!(open(
            &secret,
            counter_nonce(0),
            b"x",
            &seal(&secret, counter_nonce(0), b"", b"a")
        )
        .is_none());
        let signer = Signer::new(&[3u8; 32]);
        let signature = signer.sign(b"message");
        assert!(verify(&signer.public(), b"message", &signature));
        assert!(!verify(&signer.public(), b"other", &signature));
        let (a, a_public) = ephemeral();
        let (b, b_public) = ephemeral();
        assert_eq!(agree(a, &b_public), agree(b, &a_public));
        // RFC 5869 has no SHA-512 vector; the same input gives the same key, another salt another.
        assert_eq!(hkdf(b"k", b"s", b"i"), hkdf(b"k", b"s", b"i"));
        assert_ne!(hkdf(b"k", b"s", b"i"), hkdf(b"k", b"t", b"i"));
    }
}
