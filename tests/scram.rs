//! H47: SCRAM-SHA-256 client/server proof exchange.

use dendro_ir::crypto::{base64_decode, base64_encode, hmac_sha256, pbkdf2_sha256, sha256};
use dendro_ir::scram::{ScramCredential, ScramServer};

fn attribute(message: &str, name: &str) -> String {
    message
        .split(',')
        .find_map(|part| {
            let (key, value) = part.split_once('=')?;
            (key == name).then(|| value.to_string())
        })
        .expect("attribute")
}

#[test]
fn a_valid_client_proof_is_accepted() {
    let credential = ScramCredential::from_password("pencil", b"salt".to_vec(), 4096);
    let client_first_bare = "n=alice,r=clientnonce";
    let mut server = ScramServer::new(credential.clone());
    let server_first = server
        .client_first(&format!("n,,{client_first_bare}"))
        .expect("server first");
    let nonce = attribute(&server_first, "r");
    let salt = base64_decode(&attribute(&server_first, "s")).expect("salt");
    let iterations: u32 = attribute(&server_first, "i").parse().expect("iterations");

    let salted = pbkdf2_sha256(b"pencil", &salt, iterations, 32);
    let client_key = hmac_sha256(&salted, b"Client Key");
    let stored_key = sha256(&client_key);
    let without_proof = format!("c=biws,r={nonce}");
    let auth_message = format!("{client_first_bare},{server_first},{without_proof}");
    let signature = hmac_sha256(&stored_key, auth_message.as_bytes());
    let mut proof = [0u8; 32];
    for index in 0..32 {
        proof[index] = client_key[index] ^ signature[index];
    }
    let final_message = format!("{without_proof},p={}", base64_encode(&proof));
    let server_final = server.client_final(&final_message).expect("server final");
    assert!(server_final.starts_with("v="));

    let mut bad = ScramServer::new(credential);
    bad.client_first(&format!("n,,{client_first_bare}")).expect("first");
    let bad_final = format!("c=biws,r={nonce},p={}", base64_encode(&[0u8; 32]));
    assert!(bad.client_final(&bad_final).is_err());
}
