//! H47: password/trust auth, RBAC injection and audit sinks.

use dendro_ir::auth::{AuditSink, AuthStore, JsonlAudit, MemoryAudit, TlsProvider, NoTls};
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
