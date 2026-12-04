//! H47: password/trust auth, RBAC injection and audit sinks.

use dendro_ir::auth::{
    AuditSink, AuthStore, JsonlAudit, MemoryAudit, NoTls, OidcClaims, OidcValidator, StaticOidc,
    TlsMode, TlsPolicy, TlsProvider,
};
use dendro_ir::rbac::{Rbac, Role};
use dendro_ir::security::AuditEvent;

#[test]
fn password_and_trust_users_authenticate() {
    let mut store = AuthStore::new();
    store.add_user("alice", "secret", ["analyst"]);
    store.add_trusted("svc", ["admin"]);

    let alice = store.verify("alice", "secret").expect("password");
    assert_eq!(alice.user, "alice");
    assert!(store.verify("alice", "wrong").is_none());
    assert!(store.verify("missing", "secret").is_none());
    assert!(store.verify("svc", "anything").is_some());
}

#[test]
fn authenticated_roles_drive_rbac() {
    let mut store = AuthStore::new();
    store.add_user("alice", "secret", ["analyst"]);
    let mut rbac = Rbac::new();
    rbac.add(Role::new("analyst").allow("select:orders"));
    let context = store.verify("alice", "secret").expect("auth");
    assert!(context.can(&rbac, "select", "orders"));
    assert!(!context.can(&rbac, "drop", "orders"));
}

#[test]
fn scram_users_keep_a_verifier_and_oidc_tokens_validate() {
    let mut store = AuthStore::new();
    store.add_scram_user("alice", "pencil", b"salt".to_vec(), 4096, ["analyst"]);
    assert_eq!(store.method("alice"), Some(dendro_ir::auth::AuthMethod::ScramSha256));
    assert!(store.scram_credential("alice").is_some());

    let mut oidc = StaticOidc::new();
    oidc.add(
        "token",
        OidcClaims {
            sub: "app-user".into(),
            roles: vec!["viewer".into()],
        },
    );
    assert_eq!(oidc.validate("token").expect("claims").sub, "app-user");
    assert!(oidc.validate("missing").is_err());
}

#[test]
fn tls_policy_requires_termination_for_remote() {
    assert!(!TlsPolicy { mode: TlsMode::Disabled, require_secure: true }.allows_remote());
    assert!(TlsPolicy { mode: TlsMode::HostTerminated, require_secure: true }.allows_remote());
    assert!(TlsPolicy { mode: TlsMode::Disabled, require_secure: false }.allows_remote());
}

#[test]
fn tls_provider_reports_capability() {
    assert!(!NoTls.is_secure());
    assert_eq!(NoTls.name(), "none");
}

#[test]
fn memory_and_jsonl_audit_sinks_record_events() {
    let event = AuditEvent {
        actor: "alice".into(),
        action: "select".into(),
        object: "orders".into(),
        at_ms: 1,
        allowed: false,
    };
    let mut memory = MemoryAudit::new();
    memory.record(&event).expect("memory audit");
    assert_eq!(memory.events().len(), 1);
    assert_eq!(memory.failures(), 0);

    let mut jsonl = JsonlAudit::new(Vec::new());
    jsonl.record(&event).expect("jsonl audit");
    let text = String::from_utf8(jsonl.into_inner()).expect("utf8");
    assert!(text.contains("\"actor\":\"alice\""), "{text}");
    assert!(text.contains("\"allowed\":false"), "{text}");
}
