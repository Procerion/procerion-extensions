//! SRP-6a, the password-authenticated key exchange of HomeKit's Pair Setup: the 3072-bit group
//! of RFC 5054 (the MODP prime of RFC 3526) with generator 5, SHA-512, and the user name
//! `Pair-Setup` with the setup code as its password. The accessory is the server.
//!
//! k = H(N | PAD(g)), x = H(s | H(I ":" P)), u = H(PAD(A) | PAD(B)), S = (A · v^u)^b mod N,
//! K = H(PAD(S)), M1 = H(H(N) xor H(g) | H(I) | s | A | B | K) and M2 = H(A | M1 | K), with A
//! and B as they are sent (384 bytes).
use crate::crypto::{random, sha512};
use num_bigint_dig::BigUint;

pub const USERNAME: &[u8] = b"Pair-Setup";
const GENERATOR: u32 = 5;
/// The bytes of a number of the group.
const LENGTH: usize = 384;
const PRIME: &str = concat!(
    "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A0879",
    "8E3404DDEF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B",
    "0BFF5CB6F406B7EDEE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA4836",
    "1C55D39A69163FA8FD24CF5F83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804",
    "F1746C08CA18217C32905E462E36CE3BE39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6",
    "955817183995497CEA956AE515D2261898FA051015728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64",
    "ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7ABF5AE8CDB0933D71E8C94E04A25619DCEE3D226",
    "1AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200CBBE117577A615D6C770988C0BAD946E2",
    "08E24FA074E5AB3143DB5BFCE0FD108E4B82D120A93AD2CAFFFFFFFFFFFFFFFF"
);

fn prime() -> BigUint {
    BigUint::parse_bytes(PRIME.as_bytes(), 16).expect("the group's prime")
}

fn generator() -> BigUint {
    BigUint::from(GENERATOR)
}

fn pad(number: &BigUint) -> Vec<u8> {
    let bytes = number.to_bytes_be();
    let mut out = vec![0u8; LENGTH.saturating_sub(bytes.len())];
    out.extend(bytes);
    out
}

fn number(bytes: &[u8]) -> BigUint {
    BigUint::from_bytes_be(bytes)
}

fn multiplier() -> BigUint {
    number(&sha512(&[&pad(&prime()), &pad(&generator())]))
}

fn verifier(salt: &[u8], code: &str) -> BigUint {
    let inner = sha512(&[USERNAME, b":", code.as_bytes()]);
    let x = number(&sha512(&[salt, &inner]));
    generator().modpow(&x, &prime())
}

fn client_proof(salt: &[u8], a: &[u8], b: &[u8], key: &[u8]) -> [u8; 64] {
    let hash_n = sha512(&[&prime().to_bytes_be()]);
    let hash_g = sha512(&[&generator().to_bytes_be()]);
    let group: Vec<u8> = hash_n.iter().zip(hash_g).map(|(n, g)| n ^ g).collect();
    sha512(&[&group, &sha512(&[USERNAME]), salt, a, b, key])
}

fn equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// The accessory's side of one Pair Setup.
pub struct Server {
    salt: [u8; 16],
    secret: BigUint,
    verifier: BigUint,
    public: Vec<u8>,
}

impl Server {
    pub fn new(code: &str) -> Self {
        let salt = random::<16>();
        let secret = number(&random::<32>());
        let verifier = verifier(&salt, code);
        let n = prime();
        let b = (multiplier() * &verifier + generator().modpow(&secret, &n)) % &n;
        Self {
            salt,
            secret,
            verifier,
            public: pad(&b),
        }
    }

    pub fn salt(&self) -> &[u8] {
        &self.salt
    }

    /// B, 384 bytes.
    pub fn public(&self) -> &[u8] {
        &self.public
    }

    /// The session key K and the accessory's proof M2 when the controller's proof `m1` shows
    /// it knows the setup code; none otherwise.
    pub fn verify(&self, a: &[u8], m1: &[u8]) -> Option<([u8; 64], [u8; 64])> {
        let n = prime();
        let a_number = number(a);
        if (&a_number % &n) == BigUint::default() {
            return None;
        }
        let u = number(&sha512(&[&pad(&a_number), &self.public]));
        if u == BigUint::default() {
            return None;
        }
        let shared = ((a_number * self.verifier.modpow(&u, &n)) % &n).modpow(&self.secret, &n);
        let key = sha512(&[&pad(&shared)]);
        let expected = client_proof(&self.salt, a, &self.public, &key);
        if !equal(&expected, m1) {
            return None;
        }
        Some((key, sha512(&[a, m1, &key])))
    }
}

/// The controller's side (the Home app's), for tests.
#[cfg(test)]
pub struct Client {
    secret: BigUint,
    public: Vec<u8>,
}

#[cfg(test)]
impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl Client {
    pub fn new() -> Self {
        let secret = number(&random::<32>());
        let public = pad(&generator().modpow(&secret, &prime()));
        Self { secret, public }
    }

    pub fn public(&self) -> &[u8] {
        &self.public
    }

    /// (K, M1, the M2 the accessory must send) for the accessory's salt and B.
    pub fn proof(&self, salt: &[u8], b: &[u8], code: &str) -> ([u8; 64], [u8; 64], [u8; 64]) {
        let n = prime();
        let b_number = number(b);
        let u = number(&sha512(&[&self.public, &pad(&b_number)]));
        let inner = sha512(&[USERNAME, b":", code.as_bytes()]);
        let x = number(&sha512(&[salt, &inner]));
        let kv = (multiplier() * generator().modpow(&x, &n)) % &n;
        let base = (b_number + &n - kv) % &n;
        let shared = base.modpow(&(&self.secret + u * x), &n);
        let key = sha512(&[&pad(&shared)]);
        let m1 = client_proof(salt, &self.public, b, &key);
        let m2 = sha512(&[&self.public, &m1, &key]);
        (key, m1, m2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_right_code_gives_both_sides_one_key_and_a_wrong_code_none() {
        assert_eq!(prime().bits(), 3072);
        let server = Server::new("123-45-678");
        let client = Client::new();
        let (key, m1, m2) = client.proof(server.salt(), server.public(), "123-45-678");
        let (server_key, server_m2) = server.verify(client.public(), &m1).unwrap();
        assert_eq!(key, server_key);
        assert_eq!(m2, server_m2);
        let (_, wrong, _) = client.proof(server.salt(), server.public(), "123-45-679");
        assert!(server.verify(client.public(), &wrong).is_none());
        // A = 0 or a multiple of N is refused.
        assert!(server.verify(&[0u8; 384], &m1).is_none());
        assert!(server.verify(&pad(&prime()), &m1).is_none());
    }
}
