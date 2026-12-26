//! Web Push to the phone's push service, VAPID-signed. The body, when there is one, is the
//! desktop's envelope sealed with the device key (the relay cannot read it), encrypted once
//! more for the push service (RFC 8291 `aes128gcm`). Without one the phone shows a fixed
//! "something needs you" notice.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use aes_gcm::aead::Aead;
use aes_gcm::{Aes128Gcm, KeyInit};
use base64::Engine;
use base64::alphabet;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use hkdf::Hkdf;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::{PublicKey, SecretKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

/// base64url as browsers and older versions write it: with or without padding.
const B64_ANY: GeneralPurpose = GeneralPurpose::new(
    &alphabet::URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// A browser's `PushSubscription`, as `toJSON()` writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionInfo {
    pub endpoint: String,
    pub keys: SubscriptionKeys,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

/// What the push service said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Sent,
    /// 404 / 410: the subscription is dead and should be forgotten.
    Gone,
    Failed(String),
}

pub type PushFuture = Pin<Box<dyn Future<Output = PushOutcome> + Send>>;

/// Sends one push (`payload`: the opaque bytes to deliver, if any). Behind a trait so
/// tests never reach the internet.
pub trait PushSender: Send + Sync + 'static {
    fn send(&self, subscription: SubscriptionInfo, payload: Option<Vec<u8>>) -> PushFuture;
}

/// Largest payload passed on (push services accept about 4 KiB after encryption).
pub const MAX_PAYLOAD: usize = 3000;

/// The VAPID key pair the relay signs with.
#[derive(Clone)]
pub struct VapidKeys {
    signer: SigningKey,
    /// base64url (no padding) of the uncompressed P-256 public key, as `applicationServerKey`.
    pub public_key: String,
}

impl VapidKeys {
    pub fn from_private(b64: &str) -> Result<Self, String> {
        let raw = B64_ANY
            .decode(b64.trim())
            .map_err(|e| format!("invalid VAPID private key: {e}"))?;
        let signer = SigningKey::from_slice(&raw)
            .map_err(|_| "invalid VAPID private key: not a P-256 key".to_string())?;
        let public_key = B64.encode(signer.verifying_key().to_encoded_point(false));
        Ok(Self { signer, public_key })
    }

    /// The `Authorization` header for one push service (RFC 8292): an ES256 token for its
    /// origin, good for 12 hours.
    fn authorization(&self, endpoint: &str, subject: &str) -> Result<String, String> {
        let origin = url::Url::parse(endpoint)
            .map_err(|e| e.to_string())?
            .origin()
            .ascii_serialization();
        let claims = serde_json::json!({
            "aud": origin,
            "exp": crate::store::now_secs() + 12 * 3600,
            "sub": subject,
        });
        let signed = format!(
            "{}.{}",
            B64.encode(r#"{"typ":"JWT","alg":"ES256"}"#),
            B64.encode(claims.to_string())
        );
        let signature: Signature = self.signer.sign(signed.as_bytes());
        Ok(format!(
            "vapid t={signed}.{}, k={}",
            B64.encode(signature.to_bytes()),
            self.public_key
        ))
    }

    /// Generates a fresh key: 32 random bytes are a valid P-256 scalar with overwhelming odds.
    pub fn generate() -> (Self, String) {
        loop {
            let mut raw = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut raw);
            let b64 = B64.encode(raw);
            if let Ok(keys) = Self::from_private(&b64) {
                return (keys, b64);
            }
        }
    }

    /// The configured key, else `vapid.json` in `data_dir`, else a new one (saved when possible).
    pub fn load_or_create(
        configured: Option<&str>,
        data_dir: Option<&Path>,
    ) -> Result<Self, String> {
        if let Some(k) = configured.filter(|k| !k.trim().is_empty()) {
            return Self::from_private(k);
        }
        let Some(dir) = data_dir else {
            tracing::warn!(
                "no --data-dir and no VAPID key: using a temporary key, push subscriptions break on restart"
            );
            return Ok(Self::generate().0);
        };
        let path = dir.join("vapid.json");
        match std::fs::read(&path) {
            Ok(bytes) => {
                let v: serde_json::Value =
                    serde_json::from_slice(&bytes).map_err(|e| format!("vapid.json: {e}"))?;
                let k = v["private_key"]
                    .as_str()
                    .ok_or("vapid.json: missing private_key")?;
                Self::from_private(k)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let (keys, private) = Self::generate();
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                crate::store::write_atomic(&path, &serde_json::json!({ "private_key": private }))
                    .map_err(|e| format!("could not save vapid.json: {e}"))?;
                tracing::info!("generated a new VAPID key in vapid.json");
                Ok(keys)
            }
            Err(e) => Err(format!("vapid.json: {e}")),
        }
    }
}

/// `payload` for the browser behind `keys` (RFC 8291, one `aes128gcm` record).
fn encrypt(keys: &SubscriptionKeys, payload: &[u8]) -> Option<Vec<u8>> {
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let ephemeral = SecretKey::random(&mut rand::thread_rng());
    encrypt_with(keys, payload, &salt, &ephemeral)
}

fn encrypt_with(
    keys: &SubscriptionKeys,
    payload: &[u8],
    salt: &[u8; 16],
    ephemeral: &SecretKey,
) -> Option<Vec<u8>> {
    const RECORD_SIZE: u32 = 4096;
    let browser = PublicKey::from_sec1_bytes(&B64_ANY.decode(&keys.p256dh).ok()?).ok()?;
    let auth = B64_ANY.decode(&keys.auth).ok()?;
    let browser_point = browser.to_encoded_point(false);
    let own_point = ephemeral.public_key().to_encoded_point(false);
    let shared = p256::ecdh::diffie_hellman(ephemeral.to_nonzero_scalar(), browser.as_affine());

    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(browser_point.as_bytes());
    info.extend_from_slice(own_point.as_bytes());
    let mut ikm = [0u8; 32];
    Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes())
        .expand(&info, &mut ikm)
        .ok()?;
    let prk = Hkdf::<Sha256>::new(Some(salt), &ikm);
    let (mut key, mut nonce) = ([0u8; 16], [0u8; 12]);
    prk.expand(b"Content-Encoding: aes128gcm\0", &mut key)
        .ok()?;
    prk.expand(b"Content-Encoding: nonce\0", &mut nonce).ok()?;

    // 2: the last (and only) record.
    let plain = [payload, &[2]].concat();
    let sealed = Aes128Gcm::new(&key.into())
        .encrypt(&nonce.into(), plain.as_slice())
        .ok()?;
    let mut out = salt.to_vec();
    out.extend_from_slice(&RECORD_SIZE.to_be_bytes());
    out.push(own_point.len() as u8);
    out.extend_from_slice(own_point.as_bytes());
    out.extend_from_slice(&sealed);
    Some(out)
}

/// The real sender: `TTL: 600`, `Urgency: high`, `Authorization: vapid t=…, k=…`.
pub struct WebPushSender {
    keys: VapidKeys,
    subject: String,
    http: reqwest::Client,
}

impl WebPushSender {
    pub fn new(keys: VapidKeys, subject: String) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client");
        Self {
            keys,
            subject,
            http,
        }
    }
}

impl PushSender for WebPushSender {
    fn send(&self, subscription: SubscriptionInfo, payload: Option<Vec<u8>>) -> PushFuture {
        // RFC 8291 encryption for the push service; the VAPID header is added below.
        let body = payload
            .filter(|p| p.len() <= MAX_PAYLOAD)
            .and_then(|p| encrypt(&subscription.keys, &p));
        let auth = self
            .keys
            .authorization(&subscription.endpoint, &self.subject);
        let http = self.http.clone();
        Box::pin(async move {
            let auth = match auth {
                Ok(auth) => auth,
                Err(e) => return PushOutcome::Failed(format!("vapid: {e}")),
            };
            let req = http
                .post(&subscription.endpoint)
                .header("TTL", "600")
                .header("Urgency", "high")
                .header("Authorization", auth);
            let req = match body {
                Some(bytes) => req
                    .header("Content-Encoding", "aes128gcm")
                    .header("Content-Type", "application/octet-stream")
                    .body(bytes),
                None => req.header("Content-Length", "0"),
            };
            let res = req.send().await;
            match res {
                Ok(r) if r.status().is_success() => PushOutcome::Sent,
                Ok(r) if r.status().as_u16() == 404 || r.status().as_u16() == 410 => {
                    PushOutcome::Gone
                }
                Ok(r) => PushOutcome::Failed(format!("push service answered {}", r.status())),
                Err(e) => PushOutcome::Failed(format!("push request failed: {}", e.without_url())),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vapid_key_is_generated_saved_and_reloaded() {
        let dir = tempfile::tempdir().unwrap();
        let a = VapidKeys::load_or_create(None, Some(dir.path())).unwrap();
        let b = VapidKeys::load_or_create(None, Some(dir.path())).unwrap();
        assert_eq!(a.public_key, b.public_key);
        assert_eq!(B64.decode(&a.public_key).unwrap().len(), 65);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("vapid.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let (c, private) = VapidKeys::generate();
        let d = VapidKeys::load_or_create(Some(&private), Some(dir.path())).unwrap();
        assert_eq!(
            c.public_key, d.public_key,
            "a configured key wins over vapid.json"
        );
    }

    #[test]
    fn vapid_header_is_signed_for_the_push_service() {
        use p256::ecdsa::signature::Verifier;
        let (keys, _) = VapidKeys::generate();
        let header = keys
            .authorization(
                "https://push.example.com/send/x",
                "mailto:admin@example.com",
            )
            .unwrap();
        let (token, key) = header
            .strip_prefix("vapid t=")
            .and_then(|rest| rest.split_once(", k="))
            .unwrap();
        assert_eq!(key, keys.public_key);
        let (signed, signature) = token.rsplit_once('.').unwrap();
        let signature = Signature::from_slice(&B64.decode(signature).unwrap()).unwrap();
        keys.signer
            .verifying_key()
            .verify(signed.as_bytes(), &signature)
            .unwrap();
        let claims: serde_json::Value =
            serde_json::from_slice(&B64.decode(signed.split_once('.').unwrap().1).unwrap())
                .unwrap();
        assert_eq!(claims["aud"], "https://push.example.com");
        assert_eq!(claims["sub"], "mailto:admin@example.com");
        let left = claims["exp"].as_u64().unwrap() - crate::store::now_secs();
        assert!((60..=24 * 3600).contains(&left));
    }

    /// The worked example of RFC 8291, appendix A.
    #[test]
    fn payload_encryption_matches_the_rfc() {
        let keys = SubscriptionKeys {
            p256dh: "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4".into(),
            auth: "BTBZMqHH6r4Tts7J_aSIgg".into(),
        };
        let salt = B64.decode("DGv6ra1nlYgDCS1FRnbzlw").unwrap();
        let ephemeral = SecretKey::from_slice(
            &B64.decode("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw")
                .unwrap(),
        )
        .unwrap();
        let out = encrypt_with(
            &keys,
            b"When I grow up, I want to be a watermelon",
            &salt.try_into().unwrap(),
            &ephemeral,
        )
        .unwrap();
        assert_eq!(
            B64.encode(out),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn a_broken_subscription_key_sends_no_text() {
        let keys = SubscriptionKeys {
            p256dh: "k".into(),
            auth: "a".into(),
        };
        assert!(encrypt(&keys, b"hello").is_none());
    }
}
