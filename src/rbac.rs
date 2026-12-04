//! Role-based access control (H28): role inheritance and permission checks.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Role {
    pub name: String,
    pub inherits: Vec<String>,
    pub permissions: BTreeSet<String>,
}

impl Role {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            inherits: Vec::new(),
            permissions: BTreeSet::new(),
        }
    }

    pub fn inherits(mut self, roles: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.inherits = roles.into_iter().map(Into::into).collect();
        self
    }

    pub fn allow(mut self, permission: impl Into<String>) -> Self {
        self.permissions.insert(permission.into());
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rbac {
    roles: BTreeMap<String, Role>,
}

impl Rbac {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, role: Role) {
        self.roles.insert(role.name.clone(), role);
    }

    /// All roles reachable from `role`, including itself.
    pub fn closure(&self, role: &str) -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut stack = vec![role.to_string()];
        while let Some(current) = stack.pop() {
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some(role) = self.roles.get(&current) {
                stack.extend(role.inherits.iter().cloned());
            }
        }
        seen
    }

    /// Permission format is `action:object` (e.g. `select:orders`) or `*`.
    pub fn can(&self, role: &str, action: &str, object: &str) -> bool {
        let wanted = format!("{action}:{object}");
        self.closure(role).iter().any(|name| {
            self.roles.get(name).is_some_and(|role| {
                role.permissions.contains("*")
                    || role.permissions.contains(&wanted)
                    || role.permissions.contains(&format!("{action}:*"))
            })
        })
    }

    pub fn unknown_role(&self, role: &str) -> bool {
        !self.roles.contains_key(role)
    }
}
