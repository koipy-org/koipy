//! 订阅安全模块，对应 Python 的 `utils/safe.py`（SEC-01）。
//!
//! age X25519 解密为逐行移植；错误分类与原版一致：
//! `AgeError::Format` ≙ `AgeFormatError`，`AgeError::Decrypt` ≙ `AgeDecryptError`，
//! 两者同属 `AgeCryptoError` 家族。

use base64::Engine;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce, aead::Aead};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use x25519_dalek::{PublicKey as XPublicKey, StaticSecret as XStaticSecret};

pub const AGE_ARMOR_BEGIN: &[u8] = b"-----BEGIN AGE ENCRYPTED FILE-----";
pub const AGE_ARMOR_END: &[u8] = b"-----END AGE ENCRYPTED FILE-----";
pub const AGE_BINARY_HEADER: &[u8] = b"age-encryption.org/v1\n";
pub const AGE_X25519_SECRET_HRP: &str = "age-secret-key-";
const AGE_X25519_INFO: &[u8] = b"age-encryption.org/v1/X25519";
const AGE_HEADER_INFO: &[u8] = b"header";
const AGE_PAYLOAD_INFO: &[u8] = b"payload";
const CHUNK_SIZE: usize = 64 * 1024;
const CHUNK_TAG_SIZE: usize = 16;
const PAYLOAD_NONCE_SIZE: usize = 16;
const FILE_KEY_SIZE: usize = 16;
const WRAPPED_FILE_KEY_SIZE: usize = FILE_KEY_SIZE + CHUNK_TAG_SIZE;

const BASE64_HEADER_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const BECH32_CHARSET: &[u8] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

/// `AgeCryptoError` 家族。Python 侧调用方统一捕获 `AgeCryptoError`，
/// Rust 侧两个变体即可覆盖同一集合。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AgeError {
    #[error("{0}")]
    Format(String),
    #[error("{0}")]
    Decrypt(String),
}

impl AgeError {
    fn fmt(msg: impl Into<String>) -> Self {
        AgeError::Format(msg.into())
    }
    fn dec(msg: impl Into<String>) -> Self {
        AgeError::Decrypt(msg.into())
    }
}

pub type AgeResult<T> = Result<T, AgeError>;

#[derive(Debug, Clone)]
struct Stanza {
    args: Vec<String>,
    body: Vec<u8>,
}

#[derive(Debug)]
struct ParsedAgeFile {
    stanzas: Vec<Stanza>,
    header_mac: Vec<u8>,
    header_mac_input: Vec<u8>,
    payload: Vec<u8>,
}

pub fn is_age_armored(data: &[u8]) -> bool {
    let start = data.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(data.len());
    data[start..].starts_with(AGE_ARMOR_BEGIN)
}

pub fn is_age_binary(data: &[u8]) -> bool {
    data.starts_with(AGE_BINARY_HEADER)
}

/// 对应 `decrypt_age_if_needed`：armored 就解，binary 报格式错误，其余原样返回。
pub fn decrypt_age_if_needed(data: &[u8], secret_key: &str) -> AgeResult<Vec<u8>> {
    if is_age_armored(data) {
        if secret_key.is_empty() {
            return Err(AgeError::dec("age armored subscription requires a secretKey"));
        }
        return decrypt_age_x25519(data, secret_key, true);
    }
    if is_age_binary(data) {
        return Err(AgeError::fmt("only age X25519 ASCII armor is supported"));
    }
    Ok(data.to_vec())
}

pub fn decrypt_age_x25519(data: &[u8], secret_key: &str, armor_only: bool) -> AgeResult<Vec<u8>> {
    if secret_key.is_empty() {
        return Err(AgeError::dec("missing age X25519 secret key"));
    }

    let raw_data: Vec<u8> = if is_age_armored(data) {
        decode_ascii_armor(data)?
    } else {
        if armor_only {
            return Err(AgeError::fmt("expected age ASCII armor"));
        }
        data.to_vec()
    };

    let identity = decode_age_x25519_secret_key(secret_key)?;
    let parsed = parse_age_file(&raw_data)?;
    let file_key = unwrap_file_key(&parsed, &identity)?;
    decrypt_payload(&parsed.payload, &file_key)
}

pub fn decode_age_x25519_secret_key(secret_key: &str) -> AgeResult<[u8; 32]> {
    let raw_key = secret_key.trim();
    let (hrp, data) = bech32_decode(raw_key)?;
    if hrp != AGE_X25519_SECRET_HRP {
        return Err(AgeError::fmt("unsupported age secret key type"));
    }
    if data.len() != 32 {
        return Err(AgeError::fmt("invalid age X25519 secret key length"));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&data);
    Ok(key)
}

fn decode_ascii_armor(data: &[u8]) -> AgeResult<Vec<u8>> {
    let stripped: &[u8] = {
        let s = data;
        let start = s.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(s.len());
        let end = s
            .iter()
            .rposition(|b| !b.is_ascii_whitespace())
            .map(|i| i + 1)
            .unwrap_or(start);
        &s[start..end]
    };
    let lines = splitlines(stripped);
    if lines.len() < 3 {
        return Err(AgeError::fmt("invalid age ASCII armor"));
    }
    if lines[0] != AGE_ARMOR_BEGIN || lines[lines.len() - 1] != AGE_ARMOR_END {
        return Err(AgeError::fmt("invalid age ASCII armor boundary"));
    }

    let body_lines = &lines[1..lines.len() - 1];
    if body_lines.is_empty() {
        return Err(AgeError::fmt("empty age ASCII armor body"));
    }

    for (index, line) in body_lines.iter().enumerate() {
        if line.is_empty() {
            return Err(AgeError::fmt("empty line in age ASCII armor body"));
        }
        if line.len() > 64 {
            return Err(AgeError::fmt("overlong line in age ASCII armor body"));
        }
        if index < body_lines.len() - 1 && line.len() != 64 {
            return Err(AgeError::fmt("short non-final line in age ASCII armor body"));
        }
    }

    let mut encoded = Vec::new();
    for line in body_lines {
        encoded.extend_from_slice(line);
    }
    let decoded = b64_decode_strict(&encoded).map_err(|_| AgeError::fmt("invalid age ASCII armor base64"))?;
    if base64::engine::general_purpose::STANDARD.encode(&decoded).as_bytes() != encoded.as_slice() {
        return Err(AgeError::fmt("non-canonical age ASCII armor base64"));
    }
    Ok(decoded)
}

/// Python `bytes.splitlines()`：按 `\r\n` / `\n` / `\r` 切，不含行尾。
fn splitlines(data: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < data.len() {
        match data[i] {
            b'\n' => {
                lines.push(&data[start..i]);
                i += 1;
                start = i;
            }
            b'\r' => {
                lines.push(&data[start..i]);
                i += 1;
                if i < data.len() && data[i] == b'\n' {
                    i += 1;
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    if start < data.len() {
        lines.push(&data[start..]);
    }
    lines
}

fn b64_decode_strict(encoded: &[u8]) -> Result<Vec<u8>, base64::DecodeError> {
    base64::engine::general_purpose::STANDARD.decode(encoded)
}

fn parse_age_file(data: &[u8]) -> AgeResult<ParsedAgeFile> {
    if !data.starts_with(AGE_BINARY_HEADER) {
        return Err(AgeError::fmt("unsupported age file header"));
    }

    let mut pos = AGE_BINARY_HEADER.len();
    let mut stanzas: Vec<Stanza> = Vec::new();

    loop {
        let line_start = pos;
        let (line, next_pos) = read_line(data, pos)?;
        pos = next_pos;
        if line.starts_with(b"-> ") {
            let args = parse_stanza_args(line)?;
            let mut body_parts = String::new();
            loop {
                let (body_line, next) = read_line(data, pos)?;
                pos = next;
                let encoded_line = &body_line[..body_line.len().saturating_sub(1)];
                if encoded_line.len() > 64 {
                    return Err(AgeError::fmt("overlong recipient stanza body line"));
                }
                let text = std::str::from_utf8(encoded_line)
                    .map_err(|_| AgeError::fmt("non-ASCII age recipient stanza body"))?;
                if !text.is_ascii() {
                    return Err(AgeError::fmt("non-ASCII age recipient stanza body"));
                }
                body_parts.push_str(text);
                if encoded_line.len() < 64 {
                    break;
                }
            }
            let body = base64_decode_unpadded(&body_parts)?;
            stanzas.push(Stanza { args, body });
            continue;
        }

        if line.starts_with(b"--- ") {
            let mac_part = &line[4..line.len().saturating_sub(1)];
            let encoded_mac = std::str::from_utf8(mac_part).map_err(|_| AgeError::fmt("non-ASCII age header MAC"))?;
            if !encoded_mac.is_ascii() {
                return Err(AgeError::fmt("non-ASCII age header MAC"));
            }
            let header_mac = base64_decode_unpadded(encoded_mac)?;
            if header_mac.len() != 32 {
                return Err(AgeError::fmt("invalid age header MAC length"));
            }
            if stanzas.is_empty() {
                return Err(AgeError::fmt("age header has no recipient stanzas"));
            }
            let header_mac_input = data[..line_start + 3].to_vec();
            return Ok(ParsedAgeFile {
                stanzas,
                header_mac,
                header_mac_input,
                payload: data[pos..].to_vec(),
            });
        }

        return Err(AgeError::fmt("invalid age header line"));
    }
}

/// 返回包含行尾 `\n` 的整行，以及下一行起始位置。
fn read_line(data: &[u8], pos: usize) -> AgeResult<(&[u8], usize)> {
    let end = data[pos..]
        .iter()
        .position(|b| *b == b'\n')
        .map(|i| pos + i)
        .ok_or_else(|| AgeError::fmt("unterminated age header"))?;
    Ok((&data[pos..end + 1], end + 1))
}

fn parse_stanza_args(line: &[u8]) -> AgeResult<Vec<String>> {
    let text_part = &line[3..line.len().saturating_sub(1)];
    let text = std::str::from_utf8(text_part).map_err(|_| AgeError::fmt("non-ASCII age recipient stanza"))?;
    if !text.is_ascii() {
        return Err(AgeError::fmt("non-ASCII age recipient stanza"));
    }
    let args: Vec<String> = text.split(' ').map(|s| s.to_string()).collect();
    if args.is_empty() || args.iter().any(|a| a.is_empty()) {
        return Err(AgeError::fmt("invalid age recipient stanza arguments"));
    }
    Ok(args)
}

fn unwrap_file_key(parsed: &ParsedAgeFile, identity: &[u8; 32]) -> AgeResult<Vec<u8>> {
    let private_key = XStaticSecret::from(*identity);
    let recipient = XPublicKey::from(&private_key).to_bytes();

    let mut saw_x25519 = false;
    let mut saw_mac_failure = false;
    for stanza in &parsed.stanzas {
        if stanza.args[0] != "X25519" {
            continue;
        }
        saw_x25519 = true;
        let file_key = match try_unwrap_x25519_stanza(stanza, &private_key, &recipient)? {
            Some(key) => key,
            None => continue,
        };
        if verify_header_mac(&file_key, &parsed.header_mac_input, &parsed.header_mac) {
            return Ok(file_key);
        }
        saw_mac_failure = true;
    }

    if saw_mac_failure {
        return Err(AgeError::dec("age header MAC verification failed"));
    }
    if saw_x25519 {
        return Err(AgeError::dec(
            "age X25519 recipient did not match the configured secretKey",
        ));
    }
    Err(AgeError::dec("no age X25519 recipient stanza found"))
}

fn try_unwrap_x25519_stanza(
    stanza: &Stanza,
    private_key: &XStaticSecret,
    recipient: &[u8; 32],
) -> AgeResult<Option<Vec<u8>>> {
    if stanza.args.len() != 2 {
        return Err(AgeError::fmt("invalid age X25519 recipient stanza arguments"));
    }
    let ephemeral_share = base64_decode_unpadded(&stanza.args[1])?;
    if ephemeral_share.len() != 32 {
        return Err(AgeError::fmt("invalid age X25519 ephemeral share length"));
    }
    if stanza.body.len() != WRAPPED_FILE_KEY_SIZE {
        return Err(AgeError::fmt("invalid age X25519 recipient body length"));
    }

    let mut ephemeral = [0u8; 32];
    ephemeral.copy_from_slice(&ephemeral_share);
    let ephemeral_public = XPublicKey::from(ephemeral);
    let shared_secret = private_key.diffie_hellman(&ephemeral_public);
    if shared_secret.as_bytes() == &[0u8; 32] {
        return Err(AgeError::dec("invalid age X25519 shared secret"));
    }

    let mut salt = Vec::with_capacity(64);
    salt.extend_from_slice(&ephemeral_share);
    salt.extend_from_slice(recipient);
    let wrap_key = hkdf_sha256(shared_secret.as_bytes(), &salt, AGE_X25519_INFO);
    let cipher = ChaCha20Poly1305::new((&wrap_key).into());
    Ok(cipher.decrypt(Nonce::from_slice(&[0u8; 12]), stanza.body.as_ref()).ok())
}

fn verify_header_mac(file_key: &[u8], header_mac_input: &[u8], expected_mac: &[u8]) -> bool {
    let hmac_key = hkdf_sha256(file_key, b"", AGE_HEADER_INFO);
    let Ok(mut mac) = <Hmac<Sha256> as Mac>::new_from_slice(&hmac_key) else {
        return false;
    };
    mac.update(header_mac_input);
    let actual = mac.finalize().into_bytes();
    use subtle::ConstantTimeEq;
    actual.as_slice().ct_eq(expected_mac).into()
}

fn decrypt_payload(payload: &[u8], file_key: &[u8]) -> AgeResult<Vec<u8>> {
    if payload.len() < PAYLOAD_NONCE_SIZE + CHUNK_TAG_SIZE {
        return Err(AgeError::dec("age payload is too short"));
    }

    let payload_nonce = &payload[..PAYLOAD_NONCE_SIZE];
    let ciphertext = &payload[PAYLOAD_NONCE_SIZE..];
    let payload_key = hkdf_sha256(file_key, payload_nonce, AGE_PAYLOAD_INFO);
    let cipher = ChaCha20Poly1305::new((&payload_key).into());

    let mut plaintext = Vec::with_capacity(ciphertext.len());
    let mut offset = 0;
    let mut counter: u64 = 0;
    while offset < ciphertext.len() {
        let remaining = ciphertext.len() - offset;
        if remaining < CHUNK_TAG_SIZE {
            return Err(AgeError::dec("truncated age payload chunk"));
        }

        let is_final = remaining <= CHUNK_SIZE + CHUNK_TAG_SIZE;
        let chunk_len = if is_final {
            remaining
        } else {
            CHUNK_SIZE + CHUNK_TAG_SIZE
        };
        let chunk = &ciphertext[offset..offset + chunk_len];
        let mut nonce = [0u8; 12];
        nonce[3..11].copy_from_slice(&counter.to_be_bytes());
        nonce[11] = if is_final { 0x01 } else { 0x00 };
        let plain = cipher
            .decrypt(Nonce::from_slice(&nonce), chunk)
            .map_err(|_| AgeError::dec("age payload authentication failed"))?;

        plaintext.extend_from_slice(&plain);
        offset += chunk_len;
        counter += 1;
    }

    Ok(plaintext)
}

fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut okm = [0u8; 32];
    if hk.expand(info, &mut okm).is_err() {
        return [0u8; 32];
    }
    okm
}

fn base64_decode_unpadded(value: &str) -> AgeResult<Vec<u8>> {
    if value.is_empty() {
        return Ok(Vec::new());
    }
    if value.contains('=') {
        return Err(AgeError::fmt("padded base64 is not allowed in age header"));
    }
    if value.len() % 4 == 1 {
        return Err(AgeError::fmt("invalid age header base64 length"));
    }
    if value.bytes().any(|b| !BASE64_HEADER_CHARS.contains(&b)) {
        return Err(AgeError::fmt("invalid age header base64 character"));
    }

    let mut padded = value.to_string();
    let rem = value.len() % 4;
    if rem != 0 {
        padded.push_str(&"=".repeat(4 - rem));
    }
    let decoded = b64_decode_strict(padded.as_bytes()).map_err(|_| AgeError::fmt("invalid age header base64"))?;

    let reencoded = base64::engine::general_purpose::STANDARD.encode(&decoded);
    if reencoded.trim_end_matches('=').as_bytes() != value.as_bytes() {
        return Err(AgeError::fmt("non-canonical age header base64"));
    }
    Ok(decoded)
}

fn bech32_decode(value: &str) -> AgeResult<(String, Vec<u8>)> {
    if value.is_empty() {
        return Err(AgeError::fmt("empty Bech32 key"));
    }
    let is_lower = value == value.to_lowercase();
    let is_upper = value == value.to_uppercase();
    if !is_lower && !is_upper {
        return Err(AgeError::fmt("mixed-case Bech32 key"));
    }

    let normalized = value.to_lowercase();
    let pos = normalized
        .rfind('1')
        .ok_or_else(|| AgeError::fmt("invalid Bech32 key separator"))?;
    if pos < 1 || pos + 7 > normalized.len() {
        return Err(AgeError::fmt("invalid Bech32 key separator"));
    }

    let hrp = normalized[..pos].to_string();
    let data_part = &normalized[pos + 1..];
    let mut values = Vec::with_capacity(data_part.len());
    for ch in data_part.chars() {
        let idx = BECH32_CHARSET
            .iter()
            .position(|c| *c as char == ch)
            .ok_or_else(|| AgeError::fmt("invalid Bech32 key character"))?;
        values.push(idx as u32);
    }

    let mut polymod_input: Vec<u32> = hrp_expand(&hrp);
    polymod_input.extend_from_slice(&values);
    if bech32_polymod(&polymod_input) != 1 {
        return Err(AgeError::fmt("invalid Bech32 key checksum"));
    }

    let decoded = convert_bits(&values[..values.len() - 6], 5, 8, false)?;
    Ok((hrp, decoded))
}

fn hrp_expand(hrp: &str) -> Vec<u32> {
    let mut out: Vec<u32> = hrp.chars().map(|c| (c as u32) >> 5).collect();
    out.push(0);
    out.extend(hrp.chars().map(|c| (c as u32) & 31));
    out
}

fn bech32_polymod(values: &[u32]) -> u32 {
    let generator: [u32; 5] = [0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3];
    let mut checksum: u32 = 1;
    for value in values {
        let top = checksum >> 25;
        checksum = ((checksum & 0x1ffffff) << 5) ^ value;
        for (i, g) in generator.iter().enumerate() {
            if (top >> i) & 1 == 1 {
                checksum ^= g;
            }
        }
    }
    checksum
}

fn convert_bits(data: &[u32], from_bits: u32, to_bits: u32, pad: bool) -> AgeResult<Vec<u8>> {
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    let mut ret: Vec<u8> = Vec::new();
    let maxv: u32 = (1 << to_bits) - 1;
    let max_acc: u32 = (1 << (from_bits + to_bits - 1)) - 1;

    for value in data {
        if *value >= (1 << from_bits) {
            return Err(AgeError::fmt("invalid Bech32 key data"));
        }
        acc = ((acc << from_bits) | value) & max_acc;
        bits += from_bits;
        while bits >= to_bits {
            bits -= to_bits;
            ret.push(((acc >> bits) & maxv) as u8);
        }
    }

    if pad {
        if bits > 0 {
            ret.push(((acc << (to_bits - bits)) & maxv) as u8);
        }
    } else if bits >= from_bits || ((acc << (to_bits - bits)) & maxv) != 0 {
        return Err(AgeError::fmt("non-canonical Bech32 key data"));
    }

    Ok(ret)
}

// ---------------------------------------------------------------------------
// 对称工具（resolve.py 依赖），对应 safe.py 的 fernet_decrypt / xor_text / sha256_32bytes
// ---------------------------------------------------------------------------

/// Fernet 解密（仅实现原版用到的 `fernet_decrypt`）。
/// key 为 32 字节 url-safe base64：前 16 字节作 HMAC-SHA256 签名密钥，后 16 字节作 AES-128-CBC 密钥。
pub fn fernet_decrypt(token: &str, key: &str) -> Result<Vec<u8>, &'static str> {
    let key_bytes = b64_url_decode(key).ok_or("invalid fernet key")?;
    if key_bytes.len() != 32 {
        return Err("fernet key must be 32 url-safe base64-encoded bytes");
    }
    let data = b64_url_decode(token).ok_or("invalid fernet token")?;
    if data.len() < 1 + 8 + 16 + 32 || data[0] != 0x80 {
        return Err("invalid fernet token");
    }
    let ct_len = data.len() - 32;
    let (payload, mac_part) = data.split_at(ct_len);
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&key_bytes[..16]).map_err(|_| "hmac key")?;
    mac.update(payload);
    use subtle::ConstantTimeEq;
    if !bool::from(mac.finalize().into_bytes().as_slice().ct_eq(mac_part)) {
        return Err("fernet HMAC mismatch");
    }

    type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
    let key: [u8; 16] = key_bytes[16..32].try_into().map_err(|_| "fernet key")?;
    let iv: [u8; 16] = payload[9..25].try_into().map_err(|_| "fernet iv")?;
    let ciphertext = &payload[25..];
    let plaintext = Aes128CbcDec::new((&key).into(), (&iv).into())
        .decrypt_padded_vec::<Pkcs7>(ciphertext)
        .map_err(|_| "fernet padding error")?;
    Ok(plaintext)
}

/// Python `base64.urlsafe_b64decode`（validate=False：丢弃非法字符，容忍缺 padding）。
fn b64_url_decode(value: &str) -> Option<Vec<u8>> {
    let filtered: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '=')
        .collect();
    let mut s = filtered.replace('-', "+").replace('_', "/");
    let rem = s.len() % 4;
    if rem == 1 {
        return None;
    }
    if rem != 0 {
        s.push_str(&"=".repeat(4 - rem));
    }
    base64::engine::general_purpose::STANDARD.decode(s.as_bytes()).ok()
}

pub fn xor_text(text: &[u8], key: &str) -> Vec<u8> {
    if key.is_empty() {
        return Vec::new();
    }
    let kb = key.as_bytes();
    text.iter().enumerate().map(|(i, c)| c ^ kb[i % kb.len()]).collect()
}

/// 对应 `gen_xor_key`：解出内置混淆 key（实测为 `1234567890123456`）。
pub fn gen_xor_key() -> String {
    const K: &str = "gAAAAABm_4FjusqGHkkjViQHFa10GJ2zMI36zQPyc_pgJPAeeZDfn95m0sVq1-GwghAS4G9MYg2oVO8UAOB96j7lMW7pguZYn8SOFcx4lGmPzmmQzCsjV9g=";
    const BASE_KEY: &str = "mRNnwgqSP6l7DZKzOGjJyOsWX6___NhNGgu6YWgWPKM=";
    match fernet_decrypt(K, BASE_KEY) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).to_string(),
        Err(_) => String::new(),
    }
}

/// 对应 `sha256_32bytes`：SHA-256 十六进制摘要的前 32 个 ASCII 字符。
pub fn sha256_32bytes(data: &str) -> Vec<u8> {
    let digest = Sha256::digest(data.as_bytes());
    let mut hex: Vec<u8> = digest.iter().flat_map(|b| format!("{:02x}", b).into_bytes()).collect();
    hex.truncate(32);
    hex
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn xor_text_matches_python_semantics() {
        assert_eq!(xor_text(b"abc", "xyz"), vec![b'a' ^ b'x', b'b' ^ b'y', b'c' ^ b'z']);
        assert_eq!(xor_text(b"abcabc", "abc"), vec![0u8; 6]);
    }

    #[test]
    fn gen_xor_key_is_the_documented_constant() {
        assert_eq!(gen_xor_key(), "1234567890123456");
    }

    #[test]
    fn sha256_32bytes_known_value() {
        assert_eq!(
            String::from_utf8(sha256_32bytes("12345678")).unwrap(),
            "ef797c8118f02dfb649607dd5d3f8c76"
        );
    }

    #[test]
    fn age_detection() {
        assert!(is_age_armored(b"  -----BEGIN AGE ENCRYPTED FILE-----\n"));
        assert!(!is_age_armored(b"-----BEGIN OTHER-----"));
        assert!(is_age_binary(b"age-encryption.org/v1\n"));
        assert!(!is_age_binary(b"age-encryption.org/v1X"));
    }

    #[test]
    fn decrypt_age_if_needed_passthrough() {
        assert_eq!(decrypt_age_if_needed(b"plain data", "").unwrap(), b"plain data");
        let err = decrypt_age_if_needed(b"-----BEGIN AGE ENCRYPTED FILE-----", "").unwrap_err();
        assert_eq!(
            err,
            AgeError::Decrypt("age armored subscription requires a secretKey".into())
        );
        let err = decrypt_age_if_needed(b"age-encryption.org/v1\nxx", "sk").unwrap_err();
        assert_eq!(err, AgeError::Format("only age X25519 ASCII armor is supported".into()));
    }

    #[test]
    fn bech32_rejects_bad_keys() {
        assert!(decode_age_x25519_secret_key("").is_err());
        assert!(decode_age_x25519_secret_key("AbC1defghij").is_err());
        assert!(
            decode_age_x25519_secret_key("AGE1aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
                .is_err()
        );
    }
}
