// Copyright © 2012-2023 jrnl contributors (original Python implementation)
// This Rust reimplementation is licensed under GPL-3.0-only, like the original.
//
//! Encrypted journal formats, compatible with jrnl's
//! `jrnl/encryption/` package.
//!
//! * **v3** (read/write) — `JRNLv3` magic + big-endian u16 header length
//!   + base64-encoded JSON header (`{"salt": <base64url, 16 bytes>}`)
//!   + a Fernet token. The Fernet key is PBKDF2-HMAC-SHA256(password,
//!   salt, 100_000 iterations, 32 bytes), base64url-encoded, exactly as
//!   `Jrnlv3Encryption` does. Very early v3 files stored the JSON header
//!   unencoded; those are accepted on read, like jrnl's fallback.
//! * **v2** (read only) — the whole file is one Fernet token
//!   (`gAAAAA...`). Same KDF, but with jrnl's hard-coded salt (see
//!   GHSA-rhx6-37mm-5q9r in `Jrnlv2Encryption`).
//! * **v1** (read only) — raw AES-256-CBC: key = SHA-256(password),
//!   IV = first 16 bytes, PKCS#7 padding (ancient files used space
//!   padding), as in `Jrnlv1Encryption`.
//!
//! Format detection mirrors `detect_decryption_method` in
//! `jrnl/encryption/__init__.py`. Password prompting / keyring handling
//! live in the binary, not here.

use base64::engine::general_purpose::{STANDARD as B64, URL_SAFE as B64URL};
use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

const V3_MAGIC: &[u8] = b"JRNLv3";
const V2_PREFIX: &[u8] = b"gAAAAA";
const SALT_LENGTH: usize = 16;
const PBKDF2_ITERATIONS: u32 = 100_000;

/// jrnl v2's hard-coded salt (`Jrnlv2Encryption._salt`).
const V2_SALT: [u8; 16] = [
    0xf2, 0xd5, 0x71, 0x0e, 0xc1, 0x8d, 0x2e, 0xde, 0xdc, 0x8e, 0x36, 0x74, 0x89, 0x04, 0xce, 0xf8,
];

/// The on-disk format of a journal file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Plain,
    V3,
    V2,
    V1,
}

impl Format {
    /// jrnl's version string for the format ("v1" / "v2" / "v3"), used
    /// in the legacy-upgrade messages. `None` for plain text.
    pub fn version(self) -> Option<&'static str> {
        match self {
            Format::Plain => None,
            Format::V3 => Some("v3"),
            Format::V2 => Some("v2"),
            Format::V1 => Some("v1"),
        }
    }
}

/// The effective value of the `encrypt` config key for one journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptSetting {
    /// `encrypt: false` / absent.
    Off,
    /// `encrypt: true` (or any other truthy value).
    On,
    /// `encrypt: "jrnlv1"` — a hint that the file is in v1 format.
    JrnlV1,
}

/// Mirrors `detect_decryption_method` in `jrnl/encryption/__init__.py`:
/// an `Off` setting means plain text; then the v3 magic wins, then the
/// `"jrnlv1"` hint, then the v2 Fernet prefix, and anything else is
/// treated as v1 (untagged raw binary).
pub fn detect(data: &[u8], setting: EncryptSetting) -> Format {
    if setting == EncryptSetting::Off {
        return Format::Plain;
    }
    if data.starts_with(V3_MAGIC) {
        return Format::V3;
    }
    if setting == EncryptSetting::JrnlV1 {
        return Format::V1;
    }
    if data.starts_with(V2_PREFIX) {
        return Format::V2;
    }
    Format::V1
}

/// Decrypts `data` in the given format with `password`. Returns `None`
/// on any failure (wrong password, corrupt data, bad padding, invalid
/// UTF-8) — jrnl's `_decrypt` contract, which its password-retry loop
/// relies on. `Format::Plain` decodes the bytes as UTF-8.
pub fn decrypt(format: Format, data: &[u8], password: &str) -> Option<String> {
    match format {
        Format::Plain => String::from_utf8(data.to_vec()).ok(),
        Format::V3 => decrypt_v3(data, password),
        Format::V2 => decrypt_v2(data, password),
        Format::V1 => decrypt_v1(data, password),
    }
}

// ---------- key derivation ----------

fn derive_key(password: &str, salt: &[u8]) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, PBKDF2_ITERATIONS, &mut key);
    key
}

// ---------- Fernet (cryptography.fernet) ----------
//
// Token bytes (before base64url encoding):
//   0x80 || timestamp (u64 BE, seconds) || IV (16) ||
//   AES-128-CBC/PKCS7 ciphertext || HMAC-SHA256 (32)
// The 32-byte key splits into signing key (first 16) and encryption
// key (last 16).

mod fernet {
    use super::*;

    pub fn encrypt(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
        let signing_key = &key[..16];
        let encryption_key = &key[16..];

        let mut iv = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut iv);
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let ciphertext = aes_cbc_encrypt(encryption_key, &iv, plaintext);

        let mut token = Vec::with_capacity(1 + 8 + 16 + ciphertext.len() + 32);
        token.push(0x80);
        token.extend_from_slice(&timestamp.to_be_bytes());
        token.extend_from_slice(&iv);
        token.extend_from_slice(&ciphertext);
        let mut mac = HmacSha256::new_from_slice(signing_key).expect("HMAC accepts any key length");
        mac.update(&token);
        token.extend_from_slice(&mac.finalize().into_bytes());
        // Fernet tokens are base64url-encoded (this is why they start
        // with "gAAAAA").
        B64URL.encode(token).into_bytes()
    }

    pub fn decrypt(key: &[u8; 32], token_b64: &[u8]) -> Option<Vec<u8>> {
        // Python's urlsafe_b64decode discards non-alphabet bytes (e.g. a
        // trailing newline at end of file); do the same.
        let cleaned: Vec<u8> = token_b64
            .iter()
            .copied()
            .filter(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'='))
            .collect();
        let data = B64URL.decode(&cleaned).ok()?;
        // 0x80 + timestamp + IV + at least one ciphertext block + HMAC
        if data.len() < 1 + 8 + 16 + 16 + 32 || data[0] != 0x80 {
            return None;
        }
        let (body, hmac_bytes) = data.split_at(data.len() - 32);
        let mut mac =
            HmacSha256::new_from_slice(&key[..16]).expect("HMAC accepts any key length");
        mac.update(body);
        mac.verify_slice(hmac_bytes).ok()?;
        let iv: [u8; 16] = body[9..25].try_into().ok()?;
        aes_cbc_decrypt(&key[16..], &iv, &body[25..])
    }
}

// ---------- AES-CBC over the raw block cipher ----------

fn pkcs7_pad(data: &[u8]) -> Vec<u8> {
    let pad = 16 - (data.len() % 16);
    let mut out = data.to_vec();
    out.extend(std::iter::repeat(pad as u8).take(pad));
    out
}

fn pkcs7_unpad(data: &[u8]) -> Option<Vec<u8>> {
    let pad = *data.last()? as usize;
    if pad == 0 || pad > 16 || pad > data.len() {
        return None;
    }
    if !data[data.len() - pad..].iter().all(|&b| b as usize == pad) {
        return None;
    }
    Some(data[..data.len() - pad].to_vec())
}

fn cbc_encrypt_with<C>(key: &[u8], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8>
where
    C: aes::cipher::BlockEncrypt + aes::cipher::KeyInit,
{
    use aes::cipher::generic_array::GenericArray;
    let cipher = C::new(key.into());
    let mut out = pkcs7_pad(plaintext);
    let mut prev = *iv;
    for chunk in out.chunks_mut(16) {
        for (b, p) in chunk.iter_mut().zip(prev.iter()) {
            *b ^= p;
        }
        cipher.encrypt_block(GenericArray::from_mut_slice(chunk));
        prev.copy_from_slice(chunk);
    }
    out
}

fn cbc_decrypt_raw_with<C>(key: &[u8], iv: &[u8; 16], ciphertext: &[u8]) -> Option<Vec<u8>>
where
    C: aes::cipher::BlockDecrypt + aes::cipher::KeyInit,
{
    use aes::cipher::generic_array::GenericArray;
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return None;
    }
    let cipher = C::new(key.into());
    let mut out = ciphertext.to_vec();
    let mut prev = *iv;
    for chunk in out.chunks_mut(16) {
        let cur: [u8; 16] = chunk.try_into().ok()?;
        cipher.decrypt_block(GenericArray::from_mut_slice(chunk));
        for (b, p) in chunk.iter_mut().zip(prev.iter()) {
            *b ^= p;
        }
        prev = cur;
    }
    Some(out)
}

/// AES-CBC encrypt with PKCS#7 padding (128- or 256-bit key).
fn aes_cbc_encrypt(key: &[u8], iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    match key.len() {
        16 => cbc_encrypt_with::<aes::Aes128>(key, iv, plaintext),
        32 => cbc_encrypt_with::<aes::Aes256>(key, iv, plaintext),
        _ => unreachable!("AES keys are 16 or 32 bytes"),
    }
}

/// AES-CBC decrypt with PKCS#7 unpadding (128- or 256-bit key).
fn aes_cbc_decrypt(key: &[u8], iv: &[u8; 16], ciphertext: &[u8]) -> Option<Vec<u8>> {
    let raw = aes_cbc_decrypt_raw(key, iv, ciphertext)?;
    pkcs7_unpad(&raw)
}

/// AES-CBC decrypt without unpadding.
fn aes_cbc_decrypt_raw(key: &[u8], iv: &[u8; 16], ciphertext: &[u8]) -> Option<Vec<u8>> {
    match key.len() {
        16 => cbc_decrypt_raw_with::<aes::Aes128>(key, iv, ciphertext),
        32 => cbc_decrypt_raw_with::<aes::Aes256>(key, iv, ciphertext),
        _ => None,
    }
}

// ---------- v3 ----------

/// Encrypts journal text in jrnl v3 format with `password`
/// (`Jrnlv3Encryption._encrypt`).
pub fn encrypt_v3(text: &str, password: &str) -> Vec<u8> {
    let mut salt = [0u8; SALT_LENGTH];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut salt);

    let header_json = format!("{{\"salt\":\"{}\"}}", B64URL.encode(salt));
    let header_bytes = B64.encode(header_json.as_bytes());
    assert!(header_bytes.len() <= u16::MAX as usize);

    let key = derive_key(password, &salt);
    let token = fernet::encrypt(&key, text.as_bytes());

    let mut out = Vec::with_capacity(6 + 2 + header_bytes.len() + token.len());
    out.extend_from_slice(V3_MAGIC);
    out.extend_from_slice(&(header_bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(header_bytes.as_bytes());
    out.extend_from_slice(&token);
    out
}

/// Decrypts a jrnl v3 file. Returns `None` on any failure, like
/// `Jrnlv3Encryption._decrypt`.
pub fn decrypt_v3(data: &[u8], password: &str) -> Option<String> {
    if !data.starts_with(V3_MAGIC) {
        return None;
    }
    let offset = V3_MAGIC.len();
    let header_len = u16::from_be_bytes([*data.get(offset)?, *data.get(offset + 1)?]) as usize;
    let header_field = data.get(offset + 2..offset + 2 + header_len)?;
    let ciphertext = &data[offset + 2 + header_len..];

    // jrnl first tries base64-decoding the header field; journals from
    // before that change stored the JSON directly, which is the
    // fallback when base64 decoding fails.
    let header_json: serde_json::Value = match B64.decode(header_field) {
        Ok(raw) => serde_json::from_slice(&raw).ok()?,
        Err(_) => serde_json::from_slice(header_field).ok()?,
    };
    let salt_b64 = header_json.get("salt")?.as_str()?;
    let salt = B64URL.decode(salt_b64).ok()?;
    let key = derive_key(password, &salt);
    let plain = fernet::decrypt(&key, ciphertext)?;
    String::from_utf8(plain).ok()
}

// ---------- v2 ----------

/// Decrypts a jrnl v2 file (a bare Fernet token) with `password`.
/// Read-only, like jrnl: v2's salt is hard-coded and known to be weak.
pub fn decrypt_v2(data: &[u8], password: &str) -> Option<String> {
    if !data.starts_with(V2_PREFIX) {
        return None;
    }
    let key = derive_key(password, &V2_SALT);
    let plain = fernet::decrypt(&key, data)?;
    String::from_utf8(plain).ok()
}

// ---------- v1 ----------

/// Decrypts a jrnl v1 file (raw AES-256-CBC, IV prepended) with
/// `password`. Read-only, like jrnl.
pub fn decrypt_v1(data: &[u8], password: &str) -> Option<String> {
    if data.len() <= 16 {
        return None;
    }
    let (iv, cipher) = data.split_at(16);
    let iv: [u8; 16] = iv.try_into().ok()?;
    let key = Sha256::digest(password.as_bytes());
    // Raw CBC decryption without unpadding: jrnl's v1 has two padding
    // variants, distinguished by the last decrypted byte.
    let plain_padded = aes_cbc_decrypt_raw(&key, &iv, cipher)?;
    if plain_padded.last() == Some(&b' ') {
        // Ancient jrnl padded with spaces instead of PKCS#7.
        let text = String::from_utf8(plain_padded).ok()?;
        return Some(text.trim_end_matches(' ').to_string());
    }
    let plain = pkcs7_unpad(&plain_padded)?;
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "[2013-06-09 15:39] My first entry.\nEverything is alright\n";

    #[test]
    fn detect_order() {
        assert_eq!(detect(b"hello", EncryptSetting::Off), Format::Plain);
        assert_eq!(detect(b"JRNLv3xyz", EncryptSetting::On), Format::V3);
        // v3 magic wins over the jrnlv1 hint
        assert_eq!(detect(b"JRNLv3xyz", EncryptSetting::JrnlV1), Format::V3);
        assert_eq!(detect(b"\x00\x01\x02", EncryptSetting::JrnlV1), Format::V1);
        assert_eq!(detect(b"gAAAAAxyz", EncryptSetting::On), Format::V2);
        // untagged binary falls back to v1
        assert_eq!(detect(b"\x00\x01\x02", EncryptSetting::On), Format::V1);
    }

    #[test]
    fn v3_roundtrip() {
        let blob = encrypt_v3(TEXT, "secret");
        assert!(blob.starts_with(V3_MAGIC));
        assert_eq!(decrypt_v3(&blob, "secret").as_deref(), Some(TEXT));
        assert_eq!(decrypt_v3(&blob, "wrong"), None);
    }

    #[test]
    fn v3_header_layout() {
        let blob = encrypt_v3(TEXT, "pw");
        let header_len = u16::from_be_bytes([blob[6], blob[7]]) as usize;
        let header_field = &blob[8..8 + header_len];
        let header_json: serde_json::Value =
            serde_json::from_slice(&B64.decode(header_field).unwrap()).unwrap();
        let salt = B64URL
            .decode(header_json["salt"].as_str().unwrap())
            .unwrap();
        assert_eq!(salt.len(), 16);
        // token follows the header immediately
        assert!(blob[8 + header_len..].starts_with(b"gAAAAA"));
    }

    #[test]
    fn fernet_token_layout() {
        let key = derive_key("pw", b"0123456789abcdef");
        let token_b64 = fernet::encrypt(&key, b"hello world");
        assert!(token_b64.starts_with(b"gAAAAA"));
        let token = B64URL.decode(&token_b64).unwrap();
        assert_eq!(token[0], 0x80);
        assert_eq!(
            fernet::decrypt(&key, &token_b64).as_deref(),
            Some(b"hello world".as_slice())
        );
        let other = derive_key("nope", b"0123456789abcdef");
        assert_eq!(fernet::decrypt(&other, &token_b64), None);
    }
}
