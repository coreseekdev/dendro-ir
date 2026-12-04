//! Authentication, TLS provider and audit sink contracts (H47).
//!
//! Crypto and TLS termination are host-provided; the reference store uses a
//! non-cryptographic hash only to validate wiring in tests.  Production hosts
//! must plug an `Authenticator` backed by SCRAM/MD5 and a real `TlsProvider`.

use std::collections::BTreeMap;
use std::io::Write;

use crate::plan_key::fnv1a64;
use crate::rbac::Rbac;
use crate::scram::ScramCredential;
use crate::security::AuditEvent;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMethod {
    Trust,
    Password,
    ScramSha256,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthContext {
    pub user: String,
    pub roles: Vec<String>,
}

impl AuthContext {
    pub fn can(&self, rbac: &Rbac, action: &str, object: &str) -> bool {
        self.roles
            .iter()
            .any(|role| rbac.can(role, action, object))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct UserCredential {
    method: AuthMethod,
    secret_hash: u64,
    scram: Option<ScramCredential>,
    roles: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuthStore {
    users: BTreeMap<String, UserCredential>,
}

impl AuthStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_user(
        &mut self,
        user: impl Into<String>,
        password: &str,
        roles: impl IntoIterator<Item = impl Into<String>>,
    ) {
        self.users.insert(
            user.into(),
            UserCredential {
                method: AuthMethod::Password,
                secret_hash: fnv1a64(password.as_bytes()),
                scram: None,
                roles: roles.into_iter().map(Into::into).collect(),
            },
        );
    }

    pub fn add_trusted(
        &mut self,
        user: impl Into<String>,
        roles: impl IntoIterator<Item = impl Into<String>>,
    ) {
        self.users.insert(
            user.into(),
            UserCredential {
                method: AuthMethod::Trust,
                secret_hash: 0,
                scram: None,
                roles: roles.into_iter().map(Into::into).collect(),
            },
        );
    }

    pub fn add_scram_user(
        &mut self,
        user: impl Into<String>,
        password: &str,
        salt: Vec<u8>,
        iterations: u32,
        roles: impl IntoIterator<Item = impl Into<String>>,
    ) {
        self.users.insert(
            user.into(),
            UserCredential {
                method: AuthMethod::ScramSha256,
                secret_hash: 0,
                scram: Some(ScramCredential::from_password(password, salt, iterations)),
                roles: roles.into_iter().map(Into::into).collect(),
            },
        );
    }

    pub fn scram_credential(&self, user: &str) -> Option<ScramCredential> {
        self.users.get(user).and_then(|credential| credential.scram.clone())
    }

    pub fn method(&self, user: &str) -> Option<AuthMethod> {
        self.users.get(user).map(|credential| credential.method)
    }

    pub fn verify(&self, user: &str, password: &str) -> Option<AuthContext> {
        let credential = self.users.get(user)?;
        if credential.method == AuthMethod::Password
            && credential.secret_hash != fnv1a64(password.as_bytes())
        {
            return None;
        }
        Some(AuthContext {
            user: user.to_string(),
            roles: credential.roles.clone(),
        })
    }
}

/// Host TLS adapter; the reference implementation only reports capability.
pub trait TlsProvider {
    fn is_secure(&self) -> bool;
    fn name(&self) -> &str;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NoTls;

impl TlsProvider for NoTls {
    fn is_secure(&self) -> bool {
        false
    }

    fn name(&self) -> &str {
        "none"
    }
}

pub trait AuditSink {
    fn record(&mut self, event: &AuditEvent) -> Result<(), String>;
    fn failures(&self) -> u64;
}

#[derive(Clone, Debug, Default)]
pub struct MemoryAudit {
    events: Vec<AuditEvent>,
    failures: u64,
}

impl MemoryAudit {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn events(&self) -> &[AuditEvent] {
        &self.events
    }
}

impl AuditSink for MemoryAudit {
    fn record(&mut self, event: &AuditEvent) -> Result<(), String> {
        self.events.push(event.clone());
        Ok(())
    }

    fn failures(&self) -> u64 {
        self.failures
    }
}

/// JSONL audit sink; a write failure is counted, never propagated to queries.
#[derive(Clone, Debug)]
pub struct JsonlAudit<W: Write> {
    writer: W,
    failures: u64,
}

impl<W: Write> JsonlAudit<W> {
    pub fn new(writer: W) -> Self {
        Self {
            writer,
            failures: 0,
        }
    }

    pub fn into_inner(self) -> W {
        self.writer
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OidcClaims {
    pub sub: String,
    pub roles: Vec<String>,
}

pub trait OidcValidator {
    fn validate(&self, token: &str) -> Result<OidcClaims, String>;
}

#[derive(Clone, Debug, Default)]
pub struct StaticOidc {
    tokens: BTreeMap<String, OidcClaims>,
}

impl StaticOidc {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, token: impl Into<String>, claims: OidcClaims) {
        self.tokens.insert(token.into(), claims);
    }
}

impl OidcValidator for StaticOidc {
    fn validate(&self, token: &str) -> Result<OidcClaims, String> {
        self.tokens
            .get(token)
            .cloned()
            .ok_or_else(|| "oidc: unknown token".to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsMode {
    Disabled,
    HostTerminated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TlsPolicy {
    pub mode: TlsMode,
    pub require_secure: bool,
}

impl TlsPolicy {
    pub fn allows_remote(&self) -> bool {
        !self.require_secure || self.mode == TlsMode::HostTerminated
    }
}

impl<W: Write> AuditSink for JsonlAudit<W> {
    fn record(&mut self, event: &AuditEvent) -> Result<(), String> {
        let line = format!(
            "{{\"actor\":\"{}\",\"action\":\"{}\",\"object\":\"{}\",\"at_ms\":{},\"allowed\":{}}}\n",
            event.actor, event.action, event.object, event.at_ms, event.allowed
        );
        if self.writer.write_all(line.as_bytes()).is_err() {
            self.failures += 1;
            return Err("audit: write failed".to_string());
        }
        Ok(())
    }

    fn failures(&self) -> u64 {
        self.failures
    }
}
