//! Security and multi-tenancy contract (H20): column masks, tenant quotas and
//! audit events.

use std::sync::{Arc, Mutex};

use crate::plan_key::fnv1a64;
use crate::scalar::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MaskStrategy {
    Null,
    Hash,
    Redact,
    /// Keep the first n characters of text, mask the rest.
    KeepPrefix(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnMask {
    pub column: u32,
    pub strategy: MaskStrategy,
    /// Roles exempt from masking; empty means everyone is masked.
    pub exempt_roles: Vec<String>,
}

impl ColumnMask {
    pub fn new(column: u32, strategy: MaskStrategy) -> Self {
        Self {
            column,
            strategy,
            exempt_roles: Vec::new(),
        }
    }

    pub fn exempt(mut self, roles: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.exempt_roles = roles.into_iter().map(Into::into).collect();
        self
    }

    pub fn applies_to(&self, roles: &[String]) -> bool {
        !roles
            .iter()
            .any(|role| self.exempt_roles.iter().any(|exempt| exempt == role))
    }

    pub fn mask(&self, value: &Value) -> Value {
        if value.is_null() {
            return Value::Null;
        }
        match self.strategy {
            MaskStrategy::Null => Value::Null,
            MaskStrategy::Hash => {
                let material = format!("{value:?}");
                Value::Text(format!("{:016x}", fnv1a64(material.as_bytes())))
            }
            MaskStrategy::Redact => Value::Text("***".to_string()),
            MaskStrategy::KeepPrefix(keep) => match value {
                Value::Text(text) => {
                    let prefix: String = text.chars().take(keep).collect();
                    Value::Text(format!("{prefix}***"))
                }
                _ => Value::Text("***".to_string()),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TenantQuota {
    pub tenant: String,
    pub max_memory_bytes: u64,
    pub max_concurrency: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuotaUsage {
    pub memory_bytes: u64,
    pub concurrency: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaError {
    Memory,
    Concurrency,
}

impl TenantQuota {
    pub fn new(tenant: impl Into<String>, max_memory_bytes: u64, max_concurrency: u32) -> Self {
        Self {
            tenant: tenant.into(),
            max_memory_bytes,
            max_concurrency,
        }
    }

    pub fn admit(&self, usage: &mut QuotaUsage, memory_bytes: u64) -> Result<(), QuotaError> {
        if usage.concurrency >= self.max_concurrency {
            return Err(QuotaError::Concurrency);
        }
        if usage.memory_bytes.saturating_add(memory_bytes) > self.max_memory_bytes {
            return Err(QuotaError::Memory);
        }
        usage.concurrency += 1;
        usage.memory_bytes += memory_bytes;
        Ok(())
    }

    pub fn release(&self, usage: &mut QuotaUsage, memory_bytes: u64) {
        usage.concurrency = usage.concurrency.saturating_sub(1);
        usage.memory_bytes = usage.memory_bytes.saturating_sub(memory_bytes);
    }
}

/// Shared tenant admission: all sessions of a tenant point at the same usage,
/// so the quota is enforced across queries, not per runner.
#[derive(Clone, Debug)]
pub struct TenantAdmission {
    quota: TenantQuota,
    usage: Arc<Mutex<QuotaUsage>>,
}

impl TenantAdmission {
    pub fn new(quota: TenantQuota) -> Self {
        Self {
            quota,
            usage: Arc::new(Mutex::new(QuotaUsage::default())),
        }
    }

    pub fn quota(&self) -> &TenantQuota {
        &self.quota
    }

    pub fn usage(&self) -> QuotaUsage {
        *self
            .usage
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Admit one query holding `memory_bytes` until the guard is dropped.
    pub fn admit(&self, memory_bytes: u64) -> Result<QuotaGuard, QuotaError> {
        let mut usage = self
            .usage
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.quota.admit(&mut usage, memory_bytes)?;
        Ok(QuotaGuard {
            admission: self.clone(),
            memory_bytes,
        })
    }
}

/// RAII admission slot: dropping it returns the concurrency and memory.
#[derive(Debug)]
pub struct QuotaGuard {
    admission: TenantAdmission,
    memory_bytes: u64,
}

impl QuotaGuard {
    pub fn memory_bytes(&self) -> u64 {
        self.memory_bytes
    }
}

impl Drop for QuotaGuard {
    fn drop(&mut self) {
        let mut usage = self
            .admission
            .usage
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.admission
            .quota
            .release(&mut usage, self.memory_bytes);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEvent {
    pub actor: String,
    pub action: String,
    pub object: String,
    pub at_ms: u64,
    pub allowed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuditLog {
    events: Vec<AuditEvent>,
}

impl AuditLog {
    pub fn record(&mut self, event: AuditEvent) {
        self.events.push(event);
    }

    pub fn denied(&self) -> impl Iterator<Item = &AuditEvent> {
        self.events.iter().filter(|event| !event.allowed)
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}
