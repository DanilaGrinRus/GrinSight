//! The I2P key and signature use fixed-width coordinates and raw r || s.
use emissary_core::crypto::SigningPublicKey;

// RFC 6979, Appendix A.2.5, P-256, SHA-256 and the message "sample".
// The public test vector has a high s. It must still verify on this curve.
fn vector() -> (Vec<u8>, Vec<u8>) {
    fn decode(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len(), 128);
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }
    let public = decode(concat!(
        "60FED4BA255A9D31C961EB74C6356D68C049B8923B61FA6CE669622E60F29FB6",
        "7903FE1008B8BC99A41AE9E95628BC64F2F1B20C2D7E9F5177A3C294D4462299"
    ));
    let signature = decode(concat!(
        "EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716",
        "F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8"
    ));
    (public, signature)
}

#[test]
fn p256_preserves_raw_key_and_signature_format() {
    let (raw, signature) = vector();
    let key = SigningPublicKey::p256(&raw).expect("P-256 reference point");
    assert_eq!(key.as_ref(), raw.as_slice());
    assert_eq!(key.signature_len(), signature.len());
    key.verify(b"sample", &signature).unwrap();
}

#[test]
fn p256_rejects_altered_data_and_bad_lengths() {
    let (mut raw, mut signature) = vector();
    let key = SigningPublicKey::p256(&raw).unwrap();
    assert!(key.verify(b"Sample", &signature).is_err());
    assert!(key.verify(b"sample", &signature[..63]).is_err());
    signature[0] ^= 1;
    assert!(key.verify(b"sample", &signature).is_err());
    assert!(SigningPublicKey::p256(&[0; 64]).is_none());
    assert!(SigningPublicKey::p256(&raw[..63]).is_none());
    raw.insert(0, 4);
    assert!(SigningPublicKey::p256(&raw).is_none());
}
