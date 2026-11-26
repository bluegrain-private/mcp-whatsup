use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, OsRng, rand_core::RngCore},
};
use sha2::{Digest, Sha256};
#[derive(Clone)]
pub struct Vault(XChaCha20Poly1305);
impl Vault {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(key.into()))
    }
    pub fn seal(&self, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
        let mut nonce = [0u8; 24];
        OsRng.fill_bytes(&mut nonce);
        let mut out = nonce.to_vec();
        out.extend(
            self.0
                .encrypt(XNonce::from_slice(&nonce), plaintext)
                .map_err(|_| anyhow::anyhow!("encryption failed"))?,
        );
        Ok(out)
    }
    pub fn open(&self, ciphertext: &[u8]) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(ciphertext.len() >= 40, "invalid ciphertext");
        self.0
            .decrypt(XNonce::from_slice(&ciphertext[..24]), &ciphertext[24..])
            .map_err(|_| anyhow::anyhow!("decryption failed"))
    }
}
pub fn digest(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes.as_ref()))
}
pub fn secret() -> String {
    let mut b = [0u8; 32];
    OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

/// Versioned domain and canonical JSON prevent cross-protocol fingerprint reuse.
pub fn send_fingerprint(
    key: &[u8; 32],
    account: uuid::Uuid,
    recipient: &str,
    kind: &str,
    payload: &serde_json::Value,
) -> Vec<u8> {
    use hmac::{Hmac, Mac};
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("fixed length HMAC key");
    mac.update(b"whatsup/outbox-request/v1\0");
    mac.update(
        &serde_json::to_vec(&(account, recipient, kind, payload)).expect("JSON values serialize"),
    );
    mac.finalize().into_bytes().to_vec()
}
