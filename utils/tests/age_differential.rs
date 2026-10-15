//! SEC-01 差分测试：用官方 `age` crate 加密，用移植实现解密，
//! 验证 against 参考实现（等价于 Python oracle，但更强：直接对齐 age 规范）。
#![cfg_attr(test, allow(clippy::panic))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use age::secrecy::ExposeSecret;

use koipy_core::safe::{AgeError, decrypt_age_if_needed, decrypt_age_x25519};

fn encrypt_armored(plaintext: &[u8]) -> (Vec<u8>, String) {
    let identity = age::x25519::Identity::generate();
    let recipient = identity.to_public();
    let armored = age::encrypt_and_armor(&recipient, plaintext).unwrap();
    let sk = identity.to_string().expose_secret().to_string();
    (armored.into_bytes(), sk)
}

fn encrypt_binary(plaintext: &[u8]) -> (Vec<u8>, String) {
    let identity = age::x25519::Identity::generate();
    let recipient = identity.to_public();
    let binary = age::encrypt(&recipient, plaintext).unwrap();
    let sk = identity.to_string().expose_secret().to_string();
    (binary, sk)
}

#[test]
fn roundtrip_armored_empty() {
    let (armored, sk) = encrypt_armored(b"");
    let decrypted = decrypt_age_if_needed(&armored, &sk).unwrap();
    assert!(decrypted.is_empty());
}

#[test]
fn roundtrip_armored_small() {
    let plaintext = b"hello koipy subscription \xe4\xbd\xa0\xe5\xa5\xbd".repeat(10);
    let (armored, sk) = encrypt_armored(&plaintext);
    assert_eq!(decrypt_age_if_needed(&armored, &sk).unwrap(), plaintext);
}

#[test]
fn roundtrip_armored_exact_chunk() {
    let plaintext = vec![0x42u8; 64 * 1024];
    let (armored, sk) = encrypt_armored(&plaintext);
    assert_eq!(decrypt_age_if_needed(&armored, &sk).unwrap(), plaintext);
}

#[test]
fn roundtrip_armored_multi_chunk() {
    let plaintext = vec![0x77u8; 64 * 1024 * 3 + 12345];
    let (armored, sk) = encrypt_armored(&plaintext);
    assert_eq!(decrypt_age_if_needed(&armored, &sk).unwrap(), plaintext);
}

#[test]
fn roundtrip_binary_with_armor_only_false() {
    let plaintext = b"binary age payload".to_vec();
    let (binary, sk) = encrypt_binary(&plaintext);

    assert_eq!(
        decrypt_age_if_needed(&binary, &sk).unwrap_err(),
        AgeError::Format("only age X25519 ASCII armor is supported".into())
    );
    assert_eq!(decrypt_age_x25519(&binary, &sk, false).unwrap(), plaintext);
}

#[test]
fn wrong_key_is_decrypt_error() {
    let (armored, _sk) = encrypt_armored(b"secret");
    let (_other_armored, wrong_sk) = encrypt_armored(b"other");
    let err = decrypt_age_if_needed(&armored, &wrong_sk).unwrap_err();
    assert_eq!(
        err,
        AgeError::Decrypt("age X25519 recipient did not match the configured secretKey".into())
    );
}

#[test]
fn tampered_payload_is_rejected() {
    let (mut armored, sk) = encrypt_armored(b"secret payload");
    let mid = armored.len() / 2;
    armored[mid] ^= 0x01;
    assert!(decrypt_age_if_needed(&armored, &sk).is_err());
}

#[test]
fn malformed_armor_is_format_error() {
    let sk = "AGE-SECRET-KEY-1QQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQQZ9MVPQ";
    let bad = b"-----BEGIN AGE ENCRYPTED FILE-----\nnot base64!!!\n-----END AGE ENCRYPTED FILE-----\n";
    let err = decrypt_age_if_needed(bad, sk).unwrap_err();
    assert!(matches!(err, AgeError::Format(_)), "got {:?}", err);
}
