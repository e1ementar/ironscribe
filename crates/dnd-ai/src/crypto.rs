use base64::{Engine as _, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use rand::Rng;
use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;
use zeroize::Zeroize;

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("invalid master key: expected 32 bytes base64-encoded")]
    InvalidMasterKey,
    #[error("encryption failed")]
    EncryptFailed,
    #[error("decryption failed")]
    DecryptFailed,
}

/// Envelope-encrypts BYOK provider API keys at rest using XChaCha20-Poly1305
/// with explicit AAD binding (e.g. `tenant_id|provider|slot`) and versioned `v1:<kid>:<b64>` format.
pub struct KeyCipher {
    key_id: String,
    cipher: XChaCha20Poly1305,
}

impl KeyCipher {
    pub fn from_base64_master_key(
        key_id: impl Into<String>,
        master_key_b64: &SecretString,
    ) -> Result<Self, CryptoError> {
        let mut decoded = STANDARD
            .decode(master_key_b64.expose_secret().trim())
            .map_err(|_| CryptoError::InvalidMasterKey)?;
        if decoded.len() != 32 {
            decoded.zeroize();
            return Err(CryptoError::InvalidMasterKey);
        }
        let cipher = XChaCha20Poly1305::new_from_slice(&decoded)
            .map_err(|_| CryptoError::InvalidMasterKey)?;
        decoded.zeroize();
        Ok(Self {
            key_id: key_id.into(),
            cipher,
        })
    }

    pub fn encrypt(&self, plaintext: &SecretString, aad: &[u8]) -> Result<String, CryptoError> {
        let mut nonce_bytes = [0u8; 24];
        rand::rng().fill_bytes(&mut nonce_bytes);
        let nonce = XNonce::from(nonce_bytes);

        let ciphertext = self
            .cipher
            .encrypt(
                &nonce,
                Payload {
                    msg: plaintext.expose_secret().as_bytes(),
                    aad,
                },
            )
            .map_err(|_| CryptoError::EncryptFailed)?;

        let mut payload = Vec::with_capacity(24 + ciphertext.len());
        payload.extend_from_slice(&nonce_bytes);
        payload.extend_from_slice(&ciphertext);
        Ok(format!("v1:{}:{}", self.key_id, STANDARD.encode(payload)))
    }

    pub fn decrypt(&self, encoded: &str, aad: &[u8]) -> Result<SecretString, CryptoError> {
        let mut parts = encoded.splitn(3, ':');
        let version = parts.next().ok_or(CryptoError::DecryptFailed)?;
        let kid = parts.next().ok_or(CryptoError::DecryptFailed)?;
        let b64 = parts.next().ok_or(CryptoError::DecryptFailed)?;
        if version != "v1" || kid != self.key_id {
            return Err(CryptoError::DecryptFailed);
        }

        let payload = STANDARD
            .decode(b64)
            .map_err(|_| CryptoError::DecryptFailed)?;
        if payload.len() <= 24 {
            return Err(CryptoError::DecryptFailed);
        }
        let (nonce_bytes, ciphertext) = payload.split_at(24);
        let nonce = XNonce::try_from(nonce_bytes).map_err(|_| CryptoError::DecryptFailed)?;
        let plaintext = self
            .cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| CryptoError::DecryptFailed)?;
        match String::from_utf8(plaintext) {
            Ok(secret) => Ok(SecretString::from(secret)),
            Err(err) => {
                let mut bytes = err.into_bytes();
                bytes.zeroize();
                Err(CryptoError::DecryptFailed)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_byok_key_and_reject_wrong_aad() {
        let raw = [7u8; 32];
        let master = SecretString::from(format!("{}\n", STANDARD.encode(raw)));
        let cipher = KeyCipher::from_base64_master_key("k1", &master).expect("valid master key");

        let api_key = SecretString::from("sk-test-secret-value");
        let aad = b"camp-1|openai_compatible|default";
        let encrypted = cipher.encrypt(&api_key, aad).expect("encrypt");
        assert!(encrypted.starts_with("v1:k1:"));

        let decrypted = cipher.decrypt(&encrypted, aad).expect("decrypt");
        assert_eq!(decrypted.expose_secret(), "sk-test-secret-value");

        // Cross-tenant AAD mismatch must fail decryption.
        assert!(
            cipher
                .decrypt(&encrypted, b"camp-2|openai_compatible|default")
                .is_err()
        );
    }
}
