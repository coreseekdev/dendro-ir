//! Row-level security policy descriptions carried by the logical and execution
//! IR.  Policy definitions live in catalog; plans carry stable ids and compiled
//! scalar programs, never policy SQL text.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyCommand {
    Select,
    Insert,
    Update,
    Delete,
    All,
}

impl PolicyCommand {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Select => 0,
            Self::Insert => 1,
            Self::Update => 2,
            Self::Delete => 3,
            Self::All => 4,
        }
    }

    pub fn from_u32(value: u32) -> Result<Self, String> {
        match value {
            0 => Ok(Self::Select),
            1 => Ok(Self::Insert),
            2 => Ok(Self::Update),
            3 => Ok(Self::Delete),
            4 => Ok(Self::All),
            other => Err(format!("unknown policy command {other}")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicySpec {
    pub policy_id: u32,
    pub table: String,
    pub command: PolicyCommand,
    pub permissive: bool,
    pub uses_barrier: bool,
    pub catalog_version: String,
    pub using_scalar: Option<u32>,
    pub check_scalar: Option<u32>,
    pub roles: Vec<String>,
    /// Policy ids folded into this entry when it is a combined RLS predicate.
    /// Empty for catalog-defined policies.
    pub members: Vec<u32>,
}

impl PolicySpec {
    pub fn new(policy_id: u32, table: impl Into<String>, command: PolicyCommand) -> Self {
        Self {
            policy_id,
            table: table.into(),
            command,
            permissive: true,
            uses_barrier: true,
            catalog_version: String::new(),
            using_scalar: None,
            check_scalar: None,
            roles: Vec::new(),
            members: Vec::new(),
        }
    }

    pub fn with_catalog_version(mut self, version: impl Into<String>) -> Self {
        self.catalog_version = version.into();
        self
    }

    pub fn with_using(mut self, scalar: u32) -> Self {
        self.using_scalar = Some(scalar);
        self
    }

    pub fn with_check(mut self, scalar: u32) -> Self {
        self.check_scalar = Some(scalar);
        self
    }

    pub fn with_roles(mut self, roles: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.roles = roles.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_members(mut self, members: impl IntoIterator<Item = u32>) -> Self {
        self.members = members.into_iter().collect();
        self
    }

    /// Scalar program carrying the predicate this policy enforces for a
    /// command.  INSERT and UPDATE are checked against the new row, everything
    /// else against the existing row.
    pub fn predicate_scalar(&self, command: PolicyCommand) -> Option<u32> {
        match command {
            PolicyCommand::Insert | PolicyCommand::Update => {
                self.check_scalar.or(self.using_scalar)
            }
            _ => self.using_scalar.or(self.check_scalar),
        }
    }

    pub fn applies_to(&self, table: &str, command: PolicyCommand, role: &str) -> bool {
        self.table == table
            && (self.command == PolicyCommand::All || self.command == command)
            && (self.roles.is_empty() || self.roles.iter().any(|candidate| candidate == role))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableSecurity {
    pub enabled: bool,
    pub forced: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyCatalog {
    policies: Vec<PolicySpec>,
    tables: BTreeMap<String, TableSecurity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicySession {
    pub role: String,
    pub is_owner: bool,
    pub has_bypass: bool,
    pub row_security_enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RlsDecision {
    Exempt,
    Apply,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedPolicies<'a> {
    pub permissive: Vec<&'a PolicySpec>,
    pub restrictive: Vec<&'a PolicySpec>,
}

impl<'a> ResolvedPolicies<'a> {
    pub fn is_empty(&self) -> bool {
        self.permissive.is_empty() && self.restrictive.is_empty()
    }

    pub fn policy_ids(&self) -> Vec<u32> {
        self.permissive
            .iter()
            .chain(self.restrictive.iter())
            .map(|policy| policy.policy_id)
            .collect()
    }
}

impl PolicyCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, policy: PolicySpec) -> u32 {
        let id = self.policies.len() as u32;
        self.policies.push(policy);
        id
    }

    pub fn set_table_security(&mut self, table: impl Into<String>, enabled: bool, forced: bool) {
        self.tables
            .insert(table.into(), TableSecurity { enabled, forced });
    }

    pub fn table_security(&self, table: &str) -> Option<&TableSecurity> {
        self.tables.get(table)
    }

    /// PostgreSQL-style eligibility: disabled RLS is exempt; owner is exempt
    /// unless FORCE; BYPASSRLS is exempt; row_security=off is an error when RLS
    /// would otherwise apply.
    pub fn resolve_for(
        &self,
        table: &str,
        command: PolicyCommand,
        session: &PolicySession,
    ) -> Result<ResolvedPolicies<'_>, String> {
        match self.decide(table, session) {
            RlsDecision::Exempt => Ok(ResolvedPolicies::default()),
            RlsDecision::Error => Err(format!(
                "row-level security is enforced but row_security is off for {table}"
            )),
            RlsDecision::Apply => Ok(self.resolve(table, command, &session.role)),
        }
    }

    pub fn decide(&self, table: &str, session: &PolicySession) -> RlsDecision {
        let Some(security) = self.tables.get(table) else {
            return RlsDecision::Exempt;
        };
        if !security.enabled {
            return RlsDecision::Exempt;
        }
        if session.is_owner && !security.forced {
            return RlsDecision::Exempt;
        }
        if session.has_bypass {
            return RlsDecision::Exempt;
        }
        if !session.row_security_enabled {
            return RlsDecision::Error;
        }
        RlsDecision::Apply
    }

    pub fn policies(&self) -> &[PolicySpec] {
        &self.policies
    }

    /// PostgreSQL semantics: permissive policies combine with OR, restrictive
    /// policies combine with AND.  No applicable policy means the caller must
    /// decide default-deny based on the table's RLS-enabled flag.
    pub fn resolve(&self, table: &str, command: PolicyCommand, role: &str) -> ResolvedPolicies<'_> {
        let mut resolved = ResolvedPolicies::default();
        for policy in &self.policies {
            if !policy.applies_to(table, command, role) {
                continue;
            }
            if policy.permissive {
                resolved.permissive.push(policy);
            } else {
                resolved.restrictive.push(policy);
            }
        }
        resolved
    }
}