//! SCRAM-SHA-256 server reference (H47).

use crate::crypto::{base64_decode, base64_encode, hmac_sha256, pbkdf2_sha256, sha256};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScramCredential {
    pub salt: Vec<u8>,
    pub iterations: u32,
    pub stored_key: [u8; 32],
    pub server_key: [u8; 32],
}

impl ScramCredential {
    pub fn from_password(password: &str, salt: Vec<u8>, iterations: u32) -> Self {
        let salted = pbkdf2_sha256(password.as_bytes(), &salt, iterations, 32);
        let client_key = hmac_sha256(&salted, b"Client Key");
        let server_key = hmac_sha256(&salted, b"Server Key");
        Self {
            salt,
            iterations,
            stored_key: sha256(&client_key),
            server_key,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ScramServer {
    credential: ScramCredential,
    client_first_bare: String,
    server_first: String,
    nonce: String,
}

fn attribute(input: &str, name: &str) -> Option<String> {
    input.split(',').find_map(|part| {
        let (key, value) = part.split_once('=')?;
        (key == name).then(|| value.to_string())
    })
}

impl ScramServer {
    pub fn new(credential: ScramCredential) -> Self {
        Self {
            credential,
            client_first_bare: String::new(),
            server_first: String::new(),
            nonce: String::new(),
        }
    }

    /// Parse `n,,n=user,r=nonce` and return the server-first message.
    pub fn client_first(&mut self, message: &str) -> Result<String, String> {
        let bare = message
            .strip_prefix("n,,")
            .ok_or("scram: missing GS2 header")?;
        let client_nonce = attribute(bare, "r").ok_or("scram: missing nonce")?;
        self.client_first_bare = bare.to_string();
        self.nonce = format!("{client_nonce}servernonce");
        self.server_first = format!(
            "r={},s={},i={}",
            self.nonce,
            base64_encode(&self.credential.salt),
            self.credential.iterations
        );
        Ok(self.server_first.clone())
    }

    /// Verify `c=biws,r=...,p=proof` and return `v=signature`.
    pub fn client_final(&mut self, message: &str) -> Result<String, String> {
        let nonce = attribute(message, "r").ok_or("scram: missing nonce")?;
        if nonce != self.nonce {
            return Err("scram: nonce mismatch".to_string());
        }
        let proof = attribute(message, "p").ok_or("scram: missing proof")?;
        let proof = base64_decode(&proof).ok_or("scram: bad proof encoding")?;
        if proof.len() != 32 {
            return Err("scram: bad proof length".to_string());
        }
        let without_proof = message
            .rsplit_once(",p=")
            .map(|(head, _)| head)
            .ok_or("scram: malformed final")?;
        let auth_message = format!(
            "{},{},{}",
            self.client_first_bare, self.server_first, without_proof
        );
        let client_signature = hmac_sha256(&self.credential.stored_key, auth_message.as_bytes());
        let mut client_key = [0u8; 32];
        for index in 0..32 {
            client_key[index] = proof[index] ^ client_signature[index];
        }
        if sha256(&client_key) != self.credential.stored_key {
            return Err("scram: invalid proof".to_string());
        }
        let server_signature = hmac_sha256(&self.credential.server_key, auth_message.as_bytes());
        Ok(format!("v={}", base64_encode(&server_signature)))
    }
}
