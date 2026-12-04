//! Session-level entry: binds a plan to a catalog/branch snapshot and caches
//! the encoded plan keyed by `PlanKey`.

use crate::bitcode::BitcodeProgram;
use crate::exec_plan::ExecutionPlan;
use crate::plan_cache::PlanCache;
use crate::plan_key::PlanKey;
use crate::security::{QuotaGuard, QuotaUsage, TenantAdmission};

#[derive(Clone, Debug)]
pub struct Session {
    catalog_version: String,
    branch: String,
    snapshot: Option<u64>,
    stats_version: u64,
    cache: PlanCache,
    admission: Option<TenantAdmission>,
}

impl Session {
    pub fn new(
        catalog_version: impl Into<String>,
        branch: impl Into<String>,
        capacity: usize,
    ) -> Self {
        Self {
            catalog_version: catalog_version.into(),
            branch: branch.into(),
            snapshot: None,
            stats_version: 0,
            cache: PlanCache::new(capacity),
            admission: None,
        }
    }

    /// Attach a tenant admission; queries running through this session are
    /// admitted before planning/execution.
    pub fn with_admission(mut self, admission: TenantAdmission) -> Self {
        self.admission = Some(admission);
        self
    }

    pub fn admit_query(&self, memory_bytes: u64) -> Result<Option<QuotaGuard>, String> {
        match &self.admission {
            Some(admission) => admission
                .admit(memory_bytes)
                .map(Some)
                .map_err(|error| format!("session: quota rejected the query: {error:?}")),
            None => Ok(None),
        }
    }

    pub fn quota_usage(&self) -> Option<QuotaUsage> {
        self.admission.as_ref().map(|admission| admission.usage())
    }

    /// Pin plans to a specific commit; the snapshot becomes part of the key.
    pub fn with_snapshot(mut self, snapshot: u64) -> Self {
        self.snapshot = Some(snapshot);
        self
    }

    pub fn catalog_version(&self) -> &str {
        &self.catalog_version
    }

    pub fn branch(&self) -> &str {
        &self.branch
    }

    pub fn snapshot(&self) -> Option<u64> {
        self.snapshot
    }

    pub fn cache(&self) -> &PlanCache {
        &self.cache
    }

    pub fn cache_mut(&mut self) -> &mut PlanCache {
        &mut self.cache
    }

    pub fn stats_version(&self) -> u64 {
        self.stats_version
    }

    /// Point the session at a statistics version; cached plans are costed
    /// against the old stats, so they are dropped.
    pub fn set_stats_version(&mut self, stats_version: u64) {
        if self.stats_version != stats_version {
            self.stats_version = stats_version;
            self.cache.clear();
        }
    }

    /// Key for a plan under this session's catalog/branch/snapshot/stats.
    pub fn plan_key(&self, plan: &ExecutionPlan) -> Result<PlanKey, String> {
        let mut key = plan
            .plan_key(self.catalog_version.clone(), self.branch.clone())?
            .with_stats_version(self.stats_version);
        if let Some(snapshot) = self.snapshot {
            key = key.with_snapshot(snapshot);
        }
        Ok(key)
    }

    /// Return the cached encoding, encoding and storing it on a miss.
    pub fn cached(&mut self, plan: &ExecutionPlan) -> Result<&BitcodeProgram, String> {
        let key = self.plan_key(plan)?;
        self.cache.fetch(key, || plan.to_bitcode())
    }

    /// Switch the session to another branch.  Cached plans belong to the old
    /// branch, so the cache is dropped.
    pub fn set_branch(&mut self, branch: impl Into<String>) {
        self.branch = branch.into();
        self.snapshot = None;
        self.cache.clear();
    }

    /// Builder form of [`Self::set_stats_version`] for a fresh session.
    pub fn with_stats_version(mut self, stats_version: u64) -> Self {
        self.stats_version = stats_version;
        self
    }

    /// Drop every cached plan (catalog or branch changed).
    pub fn invalidate(&mut self) {
        self.cache.clear();
    }
}
