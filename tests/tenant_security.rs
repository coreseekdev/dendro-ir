//! H28: session admission, execution-side masks, RBAC and audit.

use dendro_ir::exec_plan::{ExecOp, ExecutionPlan, Fragment, FragmentId, PortRef, SinkKind, SourceKind};
use dendro_ir::rbac::{Rbac, Role};
use dendro_ir::scalar::Value;
use dendro_ir::security::{AuditEvent, AuditLog, ColumnMask, MaskStrategy, TenantAdmission, TenantQuota};
use dendro_ir::session::Session;
use dendro_ir::vm::{Chunk, ChunkSource, FlowControl, Runtime, Sink, Vm, VmError};

struct One(Vec<Chunk>);

impl ChunkSource for One {
    fn next(&mut self) -> Result<Option<Chunk>, VmError> {
        Ok(if self.0.is_empty() { None } else { Some(self.0.remove(0)) })
    }
}

struct Rows(Vec<Chunk>);

impl Runtime for Rows {
    fn open_source(&mut self, _operator: &dendro_ir::exec_plan::Operator) -> Result<Box<dyn ChunkSource>, VmError> {
        Ok(Box::new(One(self.0.clone())))
    }
    fn filter(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
    fn project(&mut self, _operator: &dendro_ir::exec_plan::Operator, chunk: Chunk) -> Result<Chunk, VmError> {
        Ok(chunk)
    }
}

#[derive(Default)]
struct Collect(Vec<Chunk>);

impl Sink for Collect {
    fn push(&mut self, chunk: Chunk) -> Result<FlowControl, VmError> {
        self.0.push(chunk);
        Ok(FlowControl::Continue)
    }
}

fn plan() -> ExecutionPlan {
    let mut fragment = Fragment::new(FragmentId(0));
    let source = fragment.add_operator(ExecOp::Source(SourceKind::Values));
    let sink = fragment.add_operator(ExecOp::Sink(SinkKind::Result));
    fragment.operator_mut(sink).inputs = vec![PortRef::new(source, 0)];
    fragment.sources.push(source);
    fragment.sinks.push(sink);
    let mut plan = ExecutionPlan::new(FragmentId(0));
    plan.add_fragment(fragment);
    plan
}

fn chunk() -> Chunk {
    Chunk::new(vec![vec![Value::Text("alice".into()), Value::Text("bob".into())]]).unwrap()
}

#[test]
fn session_admission_gates_queries() {
    let admission = TenantAdmission::new(TenantQuota::new("acme", 100, 1));
    let session = Session::new("catalog", "main", 4).with_admission(admission);
    let guard = session.admit_query(20).expect("first query").expect("guard");
    assert!(session.admit_query(20).is_err(), "second query is rejected");
    assert_eq!(session.quota_usage().map(|usage| usage.concurrency), Some(1));
    drop(guard);
    assert!(session.admit_query(20).is_ok());
}

#[test]
fn vm_executes_with_masks_applied() {
    let masks = [ColumnMask::new(0, MaskStrategy::Redact)];
    let roles = vec!["analyst".to_string()];
    let mut runtime = Rows(vec![chunk()]);
    let mut sink = Collect::default();
    Vm::new()
        .execute_masked(&plan(), FragmentId(0), &mut runtime, &mut sink, &masks, &roles)
        .expect("masked run");
    assert_eq!(
        sink.0[0].column(0).unwrap(),
        &[Value::Text("***".into()), Value::Text("***".into())]
    );

    let mut runtime = Rows(vec![chunk()]);
    let mut sink = Collect::default();
    Vm::new()
        .execute(&plan(), FragmentId(0), &mut runtime, &mut sink)
        .expect("raw run");
    assert_eq!(sink.0[0].column(0).unwrap()[0], Value::Text("alice".into()));
}

#[test]
fn rbac_resolves_inherited_permissions() {
    let mut rbac = Rbac::new();
    rbac.add(Role::new("analyst").allow("select:orders"));
    rbac.add(Role::new("admin").inherits(["analyst"]).allow("drop:orders"));
    assert!(rbac.can("admin", "select", "orders"));
    assert!(rbac.can("admin", "drop", "orders"));
    assert!(!rbac.can("analyst", "drop", "orders"));
    assert!(rbac.can("analyst", "select", "orders"));
    assert!(rbac.unknown_role("guest"));
}

#[test]
fn audit_sink_records_denied_access() {
    let mut log = AuditLog::default();
    log.record(AuditEvent {
        actor: "bob".into(),
        action: "select".into(),
        object: "orders".into(),
        at_ms: 10,
        allowed: false,
    });
    assert_eq!(log.denied().count(), 1);
}
