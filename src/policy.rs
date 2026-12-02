//! Row-level security policy descriptions carried by the logical and execution
//! IR.  Policy definitions live in catalog; plans carry stable ids and compiled
//! scalar programs, never policy SQL text.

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

    pub fn applies_to(&self, table: &str, command: PolicyCommand, role: &str) -> bool {
        self.table == table
            && (self.command == PolicyCommand::All || self.command == command)
            && (self.roles.is_empty() || self.roles.iter().any(|candidate| candidate == role))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyCatalog {
    policies: Vec<PolicySpec>,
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
