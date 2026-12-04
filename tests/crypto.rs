//! H47: SHA-256/HMAC/base64 test vectors for SCRAM.

use dendro_ir::crypto::{base64_decode, base64_encode, hmac_sha256, sha256};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn sha256_matches_known_vector() {
    assert_eq!(
        hex(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn hmac_matches_rfc4231_case_one() {
    let key = [0x0bu8; 20];
    assert_eq!(
        hex(&hmac_sha256(&key, b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
}

#[test]
fn base64_roundtrips() {
    for input in [b"".as_slice(), b"f", b"fo", b"foo", b"foobar"] {
        let encoded = base64_encode(input);
        assert_eq!(base64_decode(&encoded).expect("decode"), input.to_vec());
    }
}
