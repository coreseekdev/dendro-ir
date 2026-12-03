//! H20: column masks, quota admission and audit trail.

use dendro_ir::scalar::Value;
use dendro_ir::security::{
    AuditEvent, AuditLog, ColumnMask, MaskStrategy, QuotaError, QuotaUsage, TenantQuota,
};
use dendro_ir::vm::{Chunk, FlowControl, MaskedSink, Sink, VmError};

#[test]
fn masks_transform_values_and_skip_exempt_roles() {
    let redact = ColumnMask::new(1, MaskStrategy::Redact);
    assert_eq!(redact.mask(&Value::Text("secret".into())), Value::Text("***".into()));
    assert_eq!(redact.mask(&Value::Null), Value::Null);

    let prefix = ColumnMask::new(1, MaskStrategy::KeepPrefix(2));
    assert_eq!(
        prefix.mask(&Value::Text("alice".into())),
        Value::Text("al***".into())
    );
    assert_eq!(prefix.mask(&Value::Int(42)), Value::Text("***".into()));

    let hashed = ColumnMask::new(2, MaskStrategy::Hash);
    let first = hashed.mask(&Value::Text("alice".into()));
    let second = hashed.mask(&Value::Text("alice".into()));
    assert_eq!(first, second, "hashing is deterministic");
    assert_ne!(first, Value::Text("alice".into()));

    let admin = ColumnMask::new(3, MaskStrategy::Null).exempt(["admin"]);
    assert!(!admin.applies_to(&["analyst".to_string(), "admin".to_string()]));
    assert!(admin.applies_to(&["analyst".to_string()]));
}

struct Collect(Vec<Chunk>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        self.0.push(chunk);
        Ok(FlowControl::Continue)
    }
}

#[test]
fn masked_sink_enforces_masks_during_execution() {
    let chunk = Chunk::new(vec![
        vec![Value::Int(1), Value::Int(2)],
        vec![Value::Text("alice".into()), Value::Text("bob".into())],
    ])
    .unwrap();
    let masks = [ColumnMask::new(1, MaskStrategy::Redact)];
    let roles = vec!["analyst".to_string()];
    let mut collect = Collect(Vec::new());
    {
        let mut sink = MaskedSink::new(&mut collect, &masks, &roles);
        sink.push(chunk.clone()).unwrap();
    }
    let masked = &collect.0[0];
    assert_eq!(masked.column(0).unwrap(), &[Value::Int(1), Value::Int(2)]);
    assert_eq!(
        masked.column(1).unwrap(),
        &[Value::Text("***".into()), Value::Text("***".into())]
    );

    let exempt = [ColumnMask::new(1, MaskStrategy::Redact).exempt(["admin"])];
    let admin = vec!["admin".to_string()];
    let mut collect = Collect(Vec::new());
    {
        let mut sink = MaskedSink::new(&mut collect, &exempt, &admin);
        sink.push(chunk).unwrap();
    }
    assert_eq!(
        collect.0[0].column(1).unwrap(),
        &[Value::Text("alice".into()), Value::Text("bob".into())]
    );
}

#[test]
fn tenant_quota_limits_concurrency_and_memory() {
    let quota = TenantQuota::new("acme", 100, 2);
    let mut usage = QuotaUsage::default();
    assert_eq!(quota.admit(&mut usage, 40), Ok(()));
    assert_eq!(quota.admit(&mut usage, 40), Ok(()));
    assert_eq!(quota.admit(&mut usage, 0), Err(QuotaError::Concurrency));
    quota.release(&mut usage, 40);
    assert_eq!(quota.admit(&mut usage, 80), Err(QuotaError::Memory));
    assert_eq!(quota.admit(&mut usage, 20), Ok(()));
    assert_eq!(usage.concurrency, 2);
    assert_eq!(usage.memory_bytes, 60);
}

#[test]
fn audit_log_tracks_denials() {
    let mut log = AuditLog::default();
    log.record(AuditEvent {
        actor: "alice".into(),
        action: "select".into(),
        object: "orders".into(),
        at_ms: 1,
        allowed: true,
    });
    log.record(AuditEvent {
        actor: "bob".into(),
        action: "drop".into(),
        object: "orders".into(),
        at_ms: 2,
        allowed: false,
    });
    assert_eq!(log.len(), 2);
    assert_eq!(log.denied().count(), 1);
    assert_eq!(log.denied().next().unwrap().actor, "bob");
}
