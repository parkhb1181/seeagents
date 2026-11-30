//! Envelope crypto for the phone protocol (docs/REMOTE-PROTOCOL.md): NaCl `secretbox`
//! (XSalsa20-Poly1305) with a random 24-byte nonce, base64url without padding.
//! The web app uses tweetnacl's `secretbox`, which is byte-compatible.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use crypto_secretbox::{
    KeyInit, XSalsa20Poly1305,
    aead::{Aead, generic_array::GenericArray},
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub type Key = [u8; 32];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Envelope {
    pub n: String,
    pub c: String,
}

pub fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn unb64(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text.trim()).ok()
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut out = [0u8; N];
    rand::thread_rng().fill_bytes(&mut out);
    out
}

pub fn key_from_b64(text: &str) -> Option<Key> {
    unb64(text)?.try_into().ok()
}

/// Encrypt `plain` for `key`.
pub fn seal(key: &Key, plain: &[u8]) -> Envelope {
    let cipher = XSalsa20Poly1305::new(GenericArray::from_slice(key));
    let nonce: [u8; 24] = random_bytes();
    let c = cipher
        .encrypt(GenericArray::from_slice(&nonce), plain)
        .expect("secretbox encryption cannot fail");
    Envelope {
        n: b64(&nonce),
        c: b64(&c),
    }
}

/// Decrypt; `None` when the nonce is malformed or the box was not made with `key`.
pub fn open(key: &Key, env: &Envelope) -> Option<Vec<u8>> {
    let nonce = unb64(&env.n)?;
    if nonce.len() != 24 {
        return None;
    }
    let c = unb64(&env.c)?;
    let cipher = XSalsa20Poly1305::new(GenericArray::from_slice(key));
    cipher
        .decrypt(GenericArray::from_slice(&nonce), c.as_slice())
        .ok()
}

pub fn seal_json<T: Serialize>(key: &Key, value: &T) -> Envelope {
    seal(key, &serde_json::to_vec(value).unwrap_or_default())
}

pub fn open_json<T: for<'de> Deserialize<'de>>(key: &Key, env: &Envelope) -> Option<T> {
    serde_json::from_slice(&open(key, env)?).ok()
}

fn tagged(tag: &str, secret: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(tag.as_bytes());
    h.update(secret);
    h.finalize().into()
}

/// What the phone sends to prove it read the QR (single use).
pub fn pair_proof(pair_secret: &[u8]) -> String {
    b64(&tagged("seeagents-pair-proof", pair_secret))
}

/// Key that wraps the new device key in the pairing answer.
pub fn pair_wrap(pair_secret: &[u8]) -> Key {
    tagged("seeagents-pair-wrap", pair_secret)
}

/// What a phone shows the relay to prove it holds `device_key` (the relay only keeps
/// `sha256(token)`, so it never learns the key or the token).
pub fn relay_token(device_key: &Key) -> String {
    b64(&tagged("seeagents-relay-auth", device_key))
}

/// `hex(sha256(token))`, as the desktop tells the relay in its `devices` frame.
pub fn relay_auth(device_key: &Key) -> String {
    Sha256::digest(relay_token(device_key).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Constant-time equality for secrets.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_tamper() {
        let key: Key = random_bytes();
        let env = seal(&key, b"hello");
        assert_eq!(open(&key, &env).unwrap(), b"hello");
        let other: Key = random_bytes();
        assert!(open(&other, &env).is_none());
        let mut bad = env.clone();
        let mut c = unb64(&bad.c).unwrap();
        c[0] ^= 1;
        bad.c = b64(&c);
        assert!(open(&key, &bad).is_none());
        assert!(
            open(
                &key,
                &Envelope {
                    n: "x".into(),
                    c: env.c
                }
            )
            .is_none()
        );
    }

    /// Fixed vector from tweetnacl (`nacl.secretbox`): key 0..32, nonce 0..24, "hi".
    #[test]
    fn matches_tweetnacl_secretbox() {
        let key: Key = std::array::from_fn(|i| i as u8);
        let nonce: [u8; 24] = std::array::from_fn(|i| i as u8);
        let cipher = XSalsa20Poly1305::new(GenericArray::from_slice(&key));
        let c = cipher
            .encrypt(GenericArray::from_slice(&nonce), b"hi".as_slice())
            .unwrap();
        // Poly1305 tag (16 bytes) + 2 bytes of ciphertext, byte for byte what
        // tweetnacl's `nacl.secretbox` gives in the web app (computed with it).
        assert_eq!(c.len(), 18);
        assert_eq!(b64(&c), "LS1SbUIJnLVirmCjwkkHsjaW");
        let env = Envelope {
            n: b64(&nonce),
            c: b64(&c),
        };
        assert_eq!(open(&key, &env).unwrap(), b"hi");
    }

    #[test]
    fn proof_and_wrap_differ_and_are_stable() {
        let s = [7u8; 32];
        // Same values as web/src/lib/phone.ts (computed with @noble/hashes).
        assert_eq!(
            pair_proof(&s),
            "GT1MLUbD5LkhKTZ2MbI3SXZmTa5pLuVjvQgugSYetZQ"
        );
        assert_eq!(
            b64(&pair_wrap(&s)),
            "0bZVKJMwZKzjT4ZF5HIO2w2R75Aw-QNEPb-QZeRmEQU"
        );
        assert_eq!(pair_proof(&s), pair_proof(&s));
        assert_ne!(b64(&pair_wrap(&s)), pair_proof(&s));
        assert!(same(b"abc", b"abc") && !same(b"abc", b"abd") && !same(b"a", b"ab"));
        // Relay token and its hash, same as web/src/lib/phone.ts.
        assert_eq!(
            relay_token(&s),
            "kBJNEa0B8sFLsxBF9S4qC2qTBIJZEnOLqRefjMBqSCI"
        );
        assert_eq!(
            relay_auth(&s),
            "4fbad23ff5cc42838629542a38120e92fdde669f708a4765dfbf20bea3d70492"
        );
    }
}
