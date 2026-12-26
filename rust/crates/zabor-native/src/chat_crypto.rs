use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hmac::{Hmac, Mac};
use p256::ecdh::diffie_hellman;
use p256::ecdsa::{signature::Signer, signature::Verifier, Signature, SigningKey, VerifyingKey};
use p256::elliptic_curve::sec1::ToEncodedPoint;
use p256::elliptic_curve::rand_core::OsRng;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
#[error("invalid encrypted chat payload or key")]
pub struct CryptoError;

pub struct ChatIdentity {
    key: SecretKey,
}

#[derive(Serialize, Deserialize)]
struct StoredIdentity {
    #[serde(rename = "publicKey")]
    public_key: serde_json::Value,
    #[serde(rename = "privateKey")]
    private_key: serde_json::Value,
}

#[derive(Serialize, Deserialize)]
struct EncryptedPacket {
    iv: Vec<u8>,
    data: Vec<u8>,
}

impl ChatIdentity {
    pub fn generate() -> Self {
        Self {
            key: SecretKey::random(&mut OsRng),
        }
    }

    pub fn import(serialized: &str) -> Result<Self, CryptoError> {
        let identity: StoredIdentity = serde_json::from_str(serialized).map_err(|_| CryptoError)?;
        let key = SecretKey::from_jwk_str(&canonical_jwk(&identity.private_key, true)?)
            .map_err(|_| CryptoError)?;
        let public = PublicKey::from_jwk_str(&canonical_jwk(&identity.public_key, false)?)
            .map_err(|_| CryptoError)?;
        if key.public_key() != public {
            return Err(CryptoError);
        }
        Ok(Self { key })
    }

    pub fn export(&self) -> Result<Zeroizing<String>, CryptoError> {
        let mut private_key: serde_json::Value =
            serde_json::from_str(self.key.to_jwk_string().as_str()).map_err(|_| CryptoError)?;
        private_key["key_ops"] = serde_json::json!(["deriveKey", "deriveBits"]);
        private_key["ext"] = serde_json::Value::Bool(true);
        let serialized = serde_json::to_string(&StoredIdentity {
            public_key: self.public_key()?,
            private_key,
        })
        .map_err(|_| CryptoError)?;
        Ok(Zeroizing::new(serialized))
    }

    pub fn public_key(&self) -> Result<serde_json::Value, CryptoError> {
        let mut key: serde_json::Value =
            serde_json::from_str(&self.key.public_key().to_jwk_string())
                .map_err(|_| CryptoError)?;
        key["key_ops"] = serde_json::json!([]);
        key["ext"] = serde_json::Value::Bool(true);
        Ok(key)
    }

    pub fn derive(&self, remote: &serde_json::Value) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
        let public =
            PublicKey::from_jwk_str(&canonical_jwk(remote, false)?).map_err(|_| CryptoError)?;
        let shared = diffie_hellman(self.key.to_nonzero_scalar(), public.as_affine());
        Ok(Zeroizing::new((*shared.raw_secret_bytes()).into()))
    }

    pub fn sign(&self, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let key_bytes = self.key.to_bytes();
        let signing = SigningKey::from_slice(&key_bytes).map_err(|_| CryptoError)?;
        let signature: Signature = signing.sign(data);
        Ok(signature.to_bytes().to_vec())
    }

    pub fn secret_key(&self) -> &SecretKey {
        &self.key
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StoredSignedPreKey {
    pub id: i32,
    pub epoch: String,
    #[serde(rename = "privateKey")]
    pub private_key: serde_json::Value,
    #[serde(rename = "publicKey")]
    pub public_key: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct StoredOneTimePreKey {
    pub id: i32,
    #[serde(rename = "privateKey")]
    pub private_key: serde_json::Value,
    #[serde(rename = "publicKey")]
    pub public_key: serde_json::Value,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ChatPreKeyStore {
    pub signed: Option<StoredSignedPreKey>,
    #[serde(default, rename = "previousSigned")]
    pub previous_signed: Option<StoredSignedPreKey>,
    #[serde(rename = "oneTime")]
    pub one_time: Vec<StoredOneTimePreKey>,
    #[serde(rename = "nextId")]
    pub next_id: i32,
    #[serde(skip)]
    pub unavailable: bool,
}

impl ChatPreKeyStore {
    pub fn import(serialized: &str) -> Result<Self, CryptoError> {
        serde_json::from_str(serialized).map_err(|_| CryptoError)
    }

    pub fn export(&self) -> Result<Zeroizing<String>, CryptoError> {
        serde_json::to_string(self)
            .map(Zeroizing::new)
            .map_err(|_| CryptoError)
    }

    pub fn ensure_signed(
        &mut self,
        epoch: &str,
        id: i32,
    ) -> Result<(i32, String), CryptoError> {
        let needs_new = self
            .signed
            .as_ref()
            .is_none_or(|signed| signed.epoch != epoch || signed.id != id);
        if needs_new {
            if let Some(previous) = self.signed.take() {
                self.previous_signed = Some(previous);
            }
            let key = SecretKey::random(&mut OsRng);
            let private_key = private_jwk(&key)?;
            let public_key = public_jwk(&key.public_key())?;
            self.signed = Some(StoredSignedPreKey {
                id,
                epoch: epoch.to_string(),
                private_key,
                public_key,
            });
        }
        let signed = self.signed.as_ref().ok_or(CryptoError)?;
        let canonical = canonical_jwk(&signed.public_key, false)?;
        Ok((signed.id, canonical.to_string()))
    }

    pub fn signed_private_from_jwk(&self) -> Result<Option<SecretKey>, CryptoError> {
        let Some(signed) = &self.signed else {
            return Ok(None);
        };
        SecretKey::from_jwk_str(&canonical_jwk(&signed.private_key, true)?)
            .map(Some)
            .map_err(|_| CryptoError)
    }

    pub fn signed_private_for_id(&self, id: i32) -> Result<Option<SecretKey>, CryptoError> {
        let stored = self
            .signed
            .as_ref()
            .filter(|signed| signed.id == id)
            .or_else(|| self.previous_signed.as_ref().filter(|signed| signed.id == id));
        let Some(stored) = stored else {
            return Ok(None);
        };
        SecretKey::from_jwk_str(&canonical_jwk(&stored.private_key, true)?)
            .map(Some)
            .map_err(|_| CryptoError)
    }

    pub fn replenish(&mut self, target: usize) -> Result<usize, CryptoError> {
        if target > 40 {
            return Err(CryptoError);
        }
        while self.one_time.len() < target {
            if self.next_id <= 0 {
                self.next_id = 1;
            }
            if self.one_time.iter().any(|key| key.id == self.next_id) {
                self.next_id = self.next_id.checked_add(1).ok_or(CryptoError)?;
                continue;
            }
            let key = SecretKey::random(&mut OsRng);
            self.one_time.push(StoredOneTimePreKey {
                id: self.next_id,
                private_key: private_jwk(&key)?,
                public_key: public_jwk(&key.public_key())?,
            });
            self.next_id = self.next_id.checked_add(1).ok_or(CryptoError)?;
        }
        Ok(self.one_time.len())
    }

    pub fn public_one_time_keys(&self) -> Result<Vec<(i32, String)>, CryptoError> {
        self.one_time
            .iter()
            .map(|key| {
                canonical_jwk(&key.public_key, false)
                    .map(|jwk| (key.id, jwk.to_string()))
            })
            .collect()
    }

    pub fn take_one_time_private(&mut self, id: i32) -> Result<Option<SecretKey>, CryptoError> {
        let Some(index) = self.one_time.iter().position(|key| key.id == id) else {
            return Ok(None);
        };
        let stored = self.one_time.remove(index);
        SecretKey::from_jwk_str(&canonical_jwk(&stored.private_key, true)?)
            .map(Some)
            .map_err(|_| CryptoError)
    }

    pub fn one_time_private(&self, id: i32) -> Result<Option<SecretKey>, CryptoError> {
        let Some(stored) = self.one_time.iter().find(|key| key.id == id) else {
            return Ok(None);
        };
        SecretKey::from_jwk_str(&canonical_jwk(&stored.private_key, true)?)
            .map(Some)
            .map_err(|_| CryptoError)
    }
}

fn private_jwk(key: &SecretKey) -> Result<serde_json::Value, CryptoError> {
    serde_json::from_str(key.to_jwk_string().as_str()).map_err(|_| CryptoError)
}

fn public_jwk(key: &PublicKey) -> Result<serde_json::Value, CryptoError> {
    serde_json::from_str(key.to_jwk_string().as_str()).map_err(|_| CryptoError)
}

pub fn canonical_public_jwk(value: &serde_json::Value) -> Result<Zeroizing<String>, CryptoError> {
    canonical_jwk(value, false)
}

pub fn canonical_public_jwk_string(raw: &str) -> Result<Zeroizing<String>, CryptoError> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|_| CryptoError)?;
    canonical_jwk(&value, false)
}

pub fn fingerprint_hex(raw_jwk: &str) -> Result<(String, Zeroizing<String>), CryptoError> {
    let canonical = canonical_public_jwk_string(raw_jwk)?;
    let digest = Sha256::digest(canonical.as_bytes());
    let hex = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok((hex, canonical))
}

pub fn signed_pre_key_input(canonical_signed_pre_key_jwk: &str, id: i32, epoch: &str) -> String {
    format!("{canonical_signed_pre_key_jwk}|{id}|{epoch}")
}

pub fn verify_signature(
    canonical_public_jwk: &str,
    data: &[u8],
    signature: &[u8],
) -> Result<(), CryptoError> {
    let public = PublicKey::from_jwk_str(canonical_public_jwk).map_err(|_| CryptoError)?;
    let encoded = public.to_encoded_point(false);
    let verifying = VerifyingKey::from_sec1_bytes(encoded.as_bytes()).map_err(|_| CryptoError)?;
    let signature = Signature::from_slice(signature).map_err(|_| CryptoError)?;
    verifying
        .verify(data, &signature)
        .map_err(|_| CryptoError)
}

pub fn verify_signed_pre_key(
    identity_public_jwk: &str,
    signed_pre_key_id: i32,
    signed_pre_key_jwk: &str,
    epoch: &str,
    signature: &[u8],
) -> Result<(), CryptoError> {
    let canonical_identity = canonical_public_jwk_string(identity_public_jwk)?;
    let canonical_signed = canonical_public_jwk_string(signed_pre_key_jwk)?;
    let input = signed_pre_key_input(&canonical_signed, signed_pre_key_id, epoch);
    verify_signature(&canonical_identity, input.as_bytes(), signature)
}

pub fn sign_dtls_fingerprint(identity: &ChatIdentity, fingerprint: &str) -> Result<Vec<u8>, CryptoError> {
    let data = format!("zabor-dtls-v1|{fingerprint}");
    identity.sign(data.as_bytes())
}

pub fn verify_dtls_fingerprint(
    identity_public_jwk: &serde_json::Value,
    fingerprint: &str,
    signature: &[u8],
) -> Result<(), CryptoError> {
    let canonical = canonical_jwk(identity_public_jwk, false)?;
    let data = format!("zabor-dtls-v1|{fingerprint}");
    verify_signature(&canonical, data.as_bytes(), signature)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct EncryptedEnvelope {
    pub version: u8,
    pub sender_ephemeral_jwk: String,
    pub recipient_signed_pre_key_id: i32,
    pub recipient_one_time_pre_key_id: Option<i32>,
    pub ciphertext: Vec<u8>,
}

fn hkdf_sha256(salt: &[u8], ikm: &[u8], info: &[u8]) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    type HmacSha256 = Hmac<Sha256>;
    let mut extract = <HmacSha256 as Mac>::new_from_slice(salt).map_err(|_| CryptoError)?;
    extract.update(ikm);
    let prk = extract.finalize().into_bytes();
    let mut expand = <HmacSha256 as Mac>::new_from_slice(&prk).map_err(|_| CryptoError)?;
    expand.update(info);
    expand.update(&[1_u8]);
    let okm = expand.finalize().into_bytes();
    let mut key = Zeroizing::new([0_u8; 32]);
    key.copy_from_slice(&okm[..32]);
    Ok(key)
}

fn pair_info(first_id: &str, second_id: &str) -> String {
    let (low, high) = if first_id <= second_id {
        (first_id, second_id)
    } else {
        (second_id, first_id)
    };
    format!("{low}|{high}")
}

fn envelope_aad(
    sender_id: &str,
    target_id: &str,
    epoch: &str,
    envelope_id: &str,
    ephemeral_jwk: &str,
    signed_pre_key_id: i32,
    one_time_pre_key_id: Option<i32>,
) -> String {
    let opk = one_time_pre_key_id
        .map(|value| value.to_string())
        .unwrap_or_default();
    format!(
        "2|{sender_id}|{target_id}|{epoch}|{envelope_id}|{ephemeral_jwk}|{signed_pre_key_id}|{opk}"
    )
}

fn derive_x3dh_key(
    shared_parts: &[Zeroizing<[u8; 32]>],
    sender_id: &str,
    recipient_id: &str,
) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    let mut ikm = Zeroizing::new(Vec::with_capacity(shared_parts.len() * 32));
    for part in shared_parts {
        ikm.extend_from_slice(&part[..]);
    }
    hkdf_sha256(
        b"zabor-chat-v2-x3dh",
        &ikm,
        pair_info(sender_id, recipient_id).as_bytes(),
    )
}

fn ecdh_secret(secret: &SecretKey, remote: &PublicKey) -> Zeroizing<[u8; 32]> {
    let shared = diffie_hellman(secret.to_nonzero_scalar(), remote.as_affine());
    Zeroizing::new((*shared.raw_secret_bytes()).into())
}

fn parse_public(raw: &str) -> Result<(PublicKey, Zeroizing<String>), CryptoError> {
    let canonical = canonical_public_jwk_string(raw)?;
    let public = PublicKey::from_jwk_str(&canonical).map_err(|_| CryptoError)?;
    Ok((public, canonical))
}

pub fn encrypt_v2_x3dh(
    sender_identity: &ChatIdentity,
    sender_id: &str,
    recipient_id: &str,
    recipient_identity_jwk: &str,
    recipient_signed_pre_key_id: i32,
    recipient_signed_pre_key_jwk: &str,
    recipient_signed_pre_key_signature: &[u8],
    recipient_one_time_pre_key_id: Option<i32>,
    recipient_one_time_pre_key_jwk: Option<&str>,
    epoch: &str,
    envelope_id: &str,
    plaintext: &str,
) -> Result<EncryptedEnvelope, CryptoError> {
    verify_signed_pre_key(
        recipient_identity_jwk,
        recipient_signed_pre_key_id,
        recipient_signed_pre_key_jwk,
        epoch,
        recipient_signed_pre_key_signature,
    )?;
    let (recipient_identity, _) = parse_public(recipient_identity_jwk)?;
    let (recipient_signed, canonical_signed) = parse_public(recipient_signed_pre_key_jwk)?;
    if recipient_signed_pre_key_id < 0 || epoch.is_empty() || envelope_id.is_empty() || envelope_id.len() > 128 {
        return Err(CryptoError);
    }
    let ephemeral = SecretKey::random(&mut OsRng);
    let ephemeral_public = ephemeral.public_key();
    let ephemeral_jwk = canonical_public_jwk(&public_jwk(&ephemeral_public)?)?;
    let mut shared = Vec::with_capacity(4);
    shared.push(ecdh_secret(sender_identity.secret_key(), &recipient_signed));
    shared.push(ecdh_secret(&ephemeral, &recipient_identity));
    shared.push(ecdh_secret(&ephemeral, &recipient_signed));
    let mut one_time_id = None;
    if let Some(one_time_jwk) = recipient_one_time_pre_key_jwk {
        let id = recipient_one_time_pre_key_id.ok_or(CryptoError)?;
        let (one_time_public, _) = parse_public(one_time_jwk)?;
        shared.push(ecdh_secret(&ephemeral, &one_time_public));
        one_time_id = Some(id);
    } else if recipient_one_time_pre_key_id.is_some() {
        return Err(CryptoError);
    }
    let key = derive_x3dh_key(&shared, sender_id, recipient_id)?;
    let aad = envelope_aad(
        sender_id,
        recipient_id,
        epoch,
        envelope_id,
        &ephemeral_jwk,
        recipient_signed_pre_key_id,
        one_time_id,
    );
    let mut nonce_bytes = [0_u8; 12];
    getrandom::fill(&mut nonce_bytes).map_err(|_| CryptoError)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| CryptoError)?;
    let encrypted = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext.as_bytes(),
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError)?;
    let mut ciphertext = Vec::with_capacity(12 + encrypted.len());
    ciphertext.extend_from_slice(&nonce_bytes);
    ciphertext.extend_from_slice(&encrypted);
    drop(ephemeral);
    drop(canonical_signed);
    Ok(EncryptedEnvelope {
        version: 2,
        sender_ephemeral_jwk: ephemeral_jwk.to_string(),
        recipient_signed_pre_key_id,
        recipient_one_time_pre_key_id: one_time_id,
        ciphertext,
    })
}

pub fn decrypt_v2_x3dh(
    recipient_identity: &ChatIdentity,
    sender_identity_jwk: &str,
    sender_id: &str,
    recipient_id: &str,
    epoch: &str,
    envelope_id: &str,
    sender_ephemeral_jwk: &str,
    signed_pre_key_id: i32,
    signed_pre_key_private: &SecretKey,
    one_time_pre_key_id: Option<i32>,
    one_time_pre_key_private: Option<&SecretKey>,
    ciphertext: &[u8],
) -> Result<Zeroizing<String>, CryptoError> {
    if ciphertext.len() < 28 || ciphertext.len() > 64 * 1024 + 12 + 16 {
        return Err(CryptoError);
    }
    let (sender_identity, _) = parse_public(sender_identity_jwk)?;
    let (ephemeral_public, canonical_ephemeral) = parse_public(sender_ephemeral_jwk)?;
    let signed_public = signed_pre_key_private.public_key();
    let mut shared = Vec::with_capacity(4);
    shared.push(ecdh_secret(signed_pre_key_private, &sender_identity));
    shared.push(ecdh_secret(recipient_identity.secret_key(), &ephemeral_public));
    shared.push(ecdh_secret(signed_pre_key_private, &ephemeral_public));
    if let Some(one_time_private) = one_time_pre_key_private {
        if one_time_pre_key_id.is_none() {
            return Err(CryptoError);
        }
        shared.push(ecdh_secret(one_time_private, &ephemeral_public));
    } else if one_time_pre_key_id.is_some() {
        return Err(CryptoError);
    }
    let _ = signed_public;
    let key = derive_x3dh_key(&shared, sender_id, recipient_id)?;
    let aad = envelope_aad(
        sender_id,
        recipient_id,
        epoch,
        envelope_id,
        canonical_ephemeral.as_str(),
        signed_pre_key_id,
        one_time_pre_key_id,
    );
    let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| CryptoError)?;
    let decrypted = cipher
        .decrypt(
            Nonce::from_slice(&ciphertext[..12]),
            Payload {
                msg: &ciphertext[12..],
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| CryptoError)?;
    String::from_utf8(decrypted)
        .map(Zeroizing::new)
        .map_err(|_| CryptoError)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyFigure {
    pub contour: u8,
    pub wall: u8,
    pub fill: u8,
    pub center: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyVisual {
    pub short_code: String,
    pub fingerprint: String,
    pub figures: Vec<KeyFigure>,
}

fn read_bits(bytes: &[u8], offset: usize, count: usize) -> u8 {
    let mut value = 0_u16;
    for step in 0..count {
        let bit_index = offset + step;
        let byte = bytes[bit_index / 8];
        let bit = (byte >> (7 - (bit_index % 8))) & 1;
        value = (value << 1) | u16::from(bit);
    }
    value as u8
}

pub fn key_visual_from_canonical(canonical_public_jwk: &str) -> KeyVisual {
    let digest = Sha256::digest(canonical_public_jwk.as_bytes());
    let fingerprint: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let short_code = fingerprint[..12].to_uppercase();
    let mut figures = Vec::with_capacity(3);
    for index in 0..3 {
        let base = index * 13;
        figures.push(KeyFigure {
            contour: read_bits(&digest, base, 3),
            wall: read_bits(&digest, base + 3, 3),
            fill: read_bits(&digest, base + 6, 3),
            center: read_bits(&digest, base + 9, 4),
        });
    }
    KeyVisual {
        short_code,
        fingerprint,
        figures,
    }
}

pub fn key_visual(raw_public_jwk: &str) -> Result<KeyVisual, CryptoError> {
    let canonical = canonical_public_jwk_string(raw_public_jwk)?;
    Ok(key_visual_from_canonical(&canonical))
}

fn canonical_jwk(
    value: &serde_json::Value,
    private: bool,
) -> Result<Zeroizing<String>, CryptoError> {
    #[derive(Serialize)]
    struct Key<'a> {
        kty: &'a str,
        crv: &'a str,
        x: &'a str,
        y: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        d: Option<&'a str>,
    }
    let key = Key {
        kty: value["kty"].as_str().ok_or(CryptoError)?,
        crv: value["crv"].as_str().ok_or(CryptoError)?,
        x: value["x"].as_str().ok_or(CryptoError)?,
        y: value["y"].as_str().ok_or(CryptoError)?,
        d: if private {
            Some(value["d"].as_str().ok_or(CryptoError)?)
        } else {
            None
        },
    };
    if key.kty != "EC" || key.crv != "P-256" {
        return Err(CryptoError);
    }
    serde_json::to_string(&key)
        .map(Zeroizing::new)
        .map_err(|_| CryptoError)
}

pub fn encrypt(key: &[u8; 32], plaintext: &str) -> Result<String, CryptoError> {
    let mut iv = [0_u8; 12];
    getrandom::fill(&mut iv).map_err(|_| CryptoError)?;
    encrypt_with_iv(key, plaintext, iv)
}

fn encrypt_with_iv(key: &[u8; 32], plaintext: &str, iv: [u8; 12]) -> Result<String, CryptoError> {
    if plaintext.len() > 64 * 1024 {
        return Err(CryptoError);
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError)?;
    let data = cipher
        .encrypt(Nonce::from_slice(&iv), plaintext.as_bytes())
        .map_err(|_| CryptoError)?;
    serde_json::to_string(&EncryptedPacket {
        iv: iv.to_vec(),
        data,
    })
    .map_err(|_| CryptoError)
}

pub fn decrypt(key: &[u8; 32], serialized: &str) -> Result<Zeroizing<String>, CryptoError> {
    if serialized.len() > 320 * 1024 {
        return Err(CryptoError);
    }
    let packet: EncryptedPacket = serde_json::from_str(serialized).map_err(|_| CryptoError)?;
    if packet.iv.len() != 12 || packet.data.len() < 16 || packet.data.len() > 64 * 1024 + 16 {
        return Err(CryptoError);
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError)?;
    let data = cipher
        .decrypt(Nonce::from_slice(&packet.iv), packet.data.as_slice())
        .map_err(|_| CryptoError)?;
    String::from_utf8(data)
        .map(Zeroizing::new)
        .map_err(|_| CryptoError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identities_roundtrip_without_changing_peer_shared_key() {
        let alice = ChatIdentity::generate();
        let bob = ChatIdentity::generate();
        let restored = ChatIdentity::import(&alice.export().unwrap()).unwrap();
        let alice_key = restored.derive(&bob.public_key().unwrap()).unwrap();
        let bob_key = bob.derive(&alice.public_key().unwrap()).unwrap();
        assert_eq!(*alice_key, *bob_key);
        let packet = encrypt(&alice_key, "привет 👋").unwrap();
        assert_eq!(decrypt(&bob_key, &packet).unwrap().as_str(), "привет 👋");
        let mut changed: serde_json::Value = serde_json::from_str(&packet).unwrap();
        changed["data"][0] = serde_json::json!((changed["data"][0].as_u64().unwrap() + 1) % 256);
        assert!(decrypt(&bob_key, &changed.to_string()).is_err());
    }

    #[test]
    fn unauthenticated_and_invalid_iv_packets_are_rejected() {
        assert!(decrypt(&[0; 32], "{\"iv\":[],\"data\":[]}").is_err());
        assert!(decrypt(&[0; 32], "{\"iv\":[256],\"data\":[]}").is_err());
        assert!(decrypt(&[0; 32], "not JSON").is_err());
    }

    #[test]
    fn x3dh_v2_roundtrip_with_and_without_one_time_prekey_deletes_consumed_private_key() {
        let alice = ChatIdentity::generate();
        let bob = ChatIdentity::generate();
        let alice_jwk = canonical_public_jwk(&alice.public_key().unwrap()).unwrap().to_string();
        let bob_jwk = canonical_public_jwk(&bob.public_key().unwrap()).unwrap().to_string();
        let mut store = ChatPreKeyStore::default();
        let epoch = "2026-12";
        let (spk_id, spk_jwk) = store.ensure_signed(epoch, 7).unwrap();
        store.replenish(20).unwrap();
        assert_eq!(store.public_one_time_keys().unwrap().len(), 20);
        let signature = bob
            .sign(signed_pre_key_input(&spk_jwk, spk_id, epoch).as_bytes())
            .unwrap();
        verify_signed_pre_key(&bob_jwk, spk_id, &spk_jwk, epoch, &signature).unwrap();
        let spk_private = store.signed_private_from_jwk().unwrap().unwrap();
        let keys = store.public_one_time_keys().unwrap();
        let (opk_id, opk_jwk) = keys[0].clone();
        let encrypted = encrypt_v2_x3dh(
            &alice,
            "alice",
            "bob",
            &bob_jwk,
            spk_id,
            &spk_jwk,
            &signature,
            Some(opk_id),
            Some(&opk_jwk),
            epoch,
            "envelope-1",
            "hello offline",
        )
        .unwrap();
        assert_eq!(encrypted.version, 2);
        assert_eq!(encrypted.ciphertext.len(), 12 + "hello offline".len() + 16);
        let opk_private = store.take_one_time_private(opk_id).unwrap().unwrap();
        assert!(store.one_time_private(opk_id).unwrap().is_none());
        let decrypted = decrypt_v2_x3dh(
            &bob,
            &alice_jwk,
            "alice",
            "bob",
            epoch,
            "envelope-1",
            &encrypted.sender_ephemeral_jwk,
            spk_id,
            &spk_private,
            Some(opk_id),
            Some(&opk_private),
            &encrypted.ciphertext,
        )
        .unwrap();
        assert_eq!(decrypted.as_str(), "hello offline");

        let fallback = encrypt_v2_x3dh(
            &alice,
            "alice",
            "bob",
            &bob_jwk,
            spk_id,
            &spk_jwk,
            &signature,
            None,
            None,
            epoch,
            "envelope-2",
            "fallback",
        )
        .unwrap();
        let decrypted_fallback = decrypt_v2_x3dh(
            &bob,
            &alice_jwk,
            "alice",
            "bob",
            epoch,
            "envelope-2",
            &fallback.sender_ephemeral_jwk,
            spk_id,
            &spk_private,
            None,
            None,
            &fallback.ciphertext,
        )
        .unwrap();
        assert_eq!(decrypted_fallback.as_str(), "fallback");
    }

    #[test]
    fn x3dh_v2_rejects_tampered_aad_fields_signature_and_dtls_fingerprint() {
        let alice = ChatIdentity::generate();
        let bob = ChatIdentity::generate();
        let alice_jwk = canonical_public_jwk(&alice.public_key().unwrap()).unwrap().to_string();
        let bob_jwk = canonical_public_jwk(&bob.public_key().unwrap()).unwrap().to_string();
        let mut store = ChatPreKeyStore::default();
        let epoch = "2026-12";
        let (spk_id, spk_jwk) = store.ensure_signed(epoch, 9).unwrap();
        let signature = bob
            .sign(signed_pre_key_input(&spk_jwk, spk_id, epoch).as_bytes())
            .unwrap();
        let spk_private = store.signed_private_from_jwk().unwrap().unwrap();
        let encrypted = encrypt_v2_x3dh(
            &alice,
            "alice",
            "bob",
            &bob_jwk,
            spk_id,
            &spk_jwk,
            &signature,
            None,
            None,
            epoch,
            "envelope-3",
            "secret",
        )
        .unwrap();
        let decrypt_with = |sender: &str,
                            target: &str,
                            packet_epoch: &str,
                            envelope: &str,
                            ephemeral: &str| {
            decrypt_v2_x3dh(
                &bob,
                &alice_jwk,
                sender,
                target,
                packet_epoch,
                envelope,
                ephemeral,
                spk_id,
                &spk_private,
                None,
                None,
                &encrypted.ciphertext,
            )
        };
        assert!(decrypt_with("alice", "bob", epoch, "envelope-3", &encrypted.sender_ephemeral_jwk).is_ok());
        assert!(decrypt_with("alice", "bob", "2027-01", "envelope-3", &encrypted.sender_ephemeral_jwk).is_err());
        assert!(decrypt_with("mallory", "bob", epoch, "envelope-3", &encrypted.sender_ephemeral_jwk).is_err());
        assert!(decrypt_with("alice", "carol", epoch, "envelope-3", &encrypted.sender_ephemeral_jwk).is_err());
        assert!(decrypt_with("alice", "bob", epoch, "envelope-4", &encrypted.sender_ephemeral_jwk).is_err());
        let attacker = ChatIdentity::generate();
        let attacker_jwk = canonical_public_jwk(&attacker.public_key().unwrap()).unwrap().to_string();
        assert!(decrypt_with("alice", "bob", epoch, "envelope-3", &attacker_jwk).is_err());
        let bad_signature = encrypt_v2_x3dh(
            &alice,
            "alice",
            "bob",
            &bob_jwk,
            spk_id,
            &spk_jwk,
            &vec![0_u8; 64],
            None,
            None,
            epoch,
            "envelope-5",
            "secret",
        );
        assert!(bad_signature.is_err());
        let dtls = sign_dtls_fingerprint(&alice, "AA:BB:CC").unwrap();
        verify_dtls_fingerprint(&alice.public_key().unwrap(), "AA:BB:CC", &dtls).unwrap();
        assert!(verify_dtls_fingerprint(&bob.public_key().unwrap(), "AA:BB:CC", &dtls).is_err());
        assert!(verify_dtls_fingerprint(&alice.public_key().unwrap(), "AA:BB:CD", &dtls).is_err());
    }

    #[test]
    fn key_visual_uses_39_deterministic_bits_for_three_figures_and_hex_code() {
        let identity = ChatIdentity::generate();
        let canonical = canonical_public_jwk(&identity.public_key().unwrap()).unwrap().to_string();
        let first = key_visual_from_canonical(&canonical);
        let second = key_visual_from_canonical(&canonical);
        assert_eq!(first, second);
        assert_eq!(first.fingerprint.len(), 64);
        assert_eq!(first.short_code.len(), 12);
        assert!(first.short_code.bytes().all(|byte| byte.is_ascii_hexdigit() || byte.is_ascii_uppercase()));
        assert_eq!(first.figures.len(), 3);
        for figure in &first.figures {
            assert!(figure.contour < 8);
            assert!(figure.wall < 8);
            assert!(figure.fill < 8);
            assert!(figure.center < 16);
        }
        let other = ChatIdentity::generate();
        let other_canonical = canonical_public_jwk(&other.public_key().unwrap()).unwrap().to_string();
        assert_ne!(key_visual_from_canonical(&other_canonical).fingerprint, first.fingerprint);
    }
}
