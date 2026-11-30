//! Web Push to the phone's push service, VAPID-signed. The body, when there is one, is the
//! desktop's envelope sealed with the device key (the relay cannot read it), encrypted once
//! more for the push service (RFC 8291 `aes128gcm`). Without one the phone shows a fixed
//! "something needs you" notice.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use rand::RngCore;
use web_push::{PartialVapidSignatureBuilder, SubscriptionInfo, VapidSignatureBuilder};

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
    builder: PartialVapidSignatureBuilder,
    /// base64url (no padding) of the uncompressed P-256 public key, as `applicationServerKey`.
    pub public_key: String,
}

impl VapidKeys {
    pub fn from_private(b64: &str) -> Result<Self, String> {
        let builder = VapidSignatureBuilder::from_base64_no_sub(b64.trim())
            .map_err(|e| format!("invalid VAPID private key: {e}"))?;
        let public_key = B64.encode(builder.get_public_key());
        Ok(Self {
            builder,
            public_key,
        })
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

/// The real sender: `TTL: 600`, `Urgency: high`, empty body, `Authorization: vapid t=…, k=…`.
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
        let body = payload.filter(|p| p.len() <= MAX_PAYLOAD).and_then(|p| {
            let mut b = web_push::WebPushMessageBuilder::new(&subscription);
            b.set_payload(web_push::ContentEncoding::Aes128Gcm, &p);
            b.build().ok().and_then(|m| m.payload).map(|p| p.content)
        });
        let signed = {
            let mut b = self.keys.builder.clone().add_sub_info(&subscription);
            b.add_claim("sub", self.subject.as_str());
            b.build()
        };
        let http = self.http.clone();
        Box::pin(async move {
            let sig = match signed {
                Ok(s) => s,
                Err(e) => return PushOutcome::Failed(format!("vapid: {e}")),
            };
            let auth = format!("vapid t={}, k={}", sig.auth_t, B64.encode(&sig.auth_k));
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
    fn vapid_signature_builds_for_a_subscription() {
        let (keys, _) = VapidKeys::generate();
        let sub = SubscriptionInfo::new("https://push.example.com/send/x", "k", "a");
        let mut b = keys.builder.clone().add_sub_info(&sub);
        b.add_claim("sub", "mailto:admin@example.com");
        let sig = b.build().unwrap();
        assert_eq!(sig.auth_t.split('.').count(), 3, "a JWT");
        assert_eq!(B64.encode(&sig.auth_k), keys.public_key);
    }
}
