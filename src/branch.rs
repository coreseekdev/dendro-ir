//! Git-like branch statements and time travel for the Dendro dialect.
//!
//! The syntax follows the original Dendro engine, which handled these
//! statements before the SQL parser because they are not standard SQL:
//!
//! ```text
//! CREATE BRANCH [IF NOT EXISTS] <name> [FROM <branch>]
//! DROP BRANCH [IF EXISTS] <name>
//! USE BRANCH <name>
//! SHOW BRANCHES
//! MERGE BRANCH <from> INTO <into>
//! CHECKPOINT [AS '<message>']
//! REOPEN BRANCH <name>
//! SHOW CONFLICTS
//! RESOLVE <table> <key> WITH OURS|THEIRS|DELETE|(<row values>)
//! SET MERGE POLICY <table> ABORT|RECORD
//! ```
//!
//! `MERGE` records conflicting rows instead of aborting: the merge commit keeps
//! the target branch's row and lists the conflicts, and they stay active until a
//! `RESOLVE` commit on that branch clears them (`CommitGraph::conflicts`).
//!
//! and the table version clause
//! `FROM <table> FOR SYSTEM_TIME AS OF '<commit|epoch-ms|ISO8601>'`, which
//! [`rewrite_time_travel`] removes from the query text and resolves through
//! [`CommitGraph::resolve_as_of`].  The resolved commit id is the scan's
//! `as_of` snapshot (`ScanSpec::as_of`), so a plan never reads "latest"
//! implicitly.

use crate::scalar::Value;
use crate::session::Session;
use crate::txn::{CatalogResolutionAction, Change, CommitGraph, CommitId, MergePolicy, TxnError};

#[derive(Clone, Debug, PartialEq)]
pub enum BranchStatement {
    Create {
        name: String,
        from: Option<String>,
        if_not_exists: bool,
    },
    Drop {
        name: String,
        if_exists: bool,
    },
    Use {
        name: String,
    },
    Show,
    Merge {
        from: String,
        into: String,
    },
    Checkpoint {
        message: Option<String>,
    },
    Reopen {
        name: String,
    },
    ShowConflicts,
    Resolve {
        table: u32,
        key: i64,
        choice: ResolveChoice,
    },
    SetMergePolicy {
        table: u32,
        policy: MergePolicy,
    },
    ShowCatalogConflicts,
    ShowCatalogHistory {
        since: Option<u64>,
        until: Option<u64>,
        from: Option<String>,
        to: Option<String>,
    },
    ResolveCatalog {
        tables: Vec<Option<u32>>,
        choice: CatalogResolveChoice,
    },
    /// Per-entry choices: `RESOLVE CATALOG 1:THEIRS,2:OURS`.
    ResolveCatalogEach {
        entries: Vec<(Option<u32>, CatalogResolveChoice)>,
    },
    ResolveAll {
        choice: AllResolveChoice,
    },
    SetCatalogConflictPolicy {
        policy: MergePolicy,
    },
    ClearMergePolicy {
        table: u32,
    },
    ClearCatalogConflictPolicy,
    /// Wrap any statement so it runs against another branch, e.g.
    /// `ON BRANCH feature RESOLVE 1 1 WITH OURS`.
    OnBranch {
        branch: String,
        inner: Box<BranchStatement>,
    },
}

/// How `RESOLVE ALL` settles every active conflict.
#[derive(Clone, Debug, PartialEq)]
pub enum AllResolveChoice {
    Ours,
    Theirs,
    /// Write the same row image to every conflicting row.  Catalog conflicts
    /// are left untouched (a row literal cannot describe a policy).
    Row(Vec<Value>),
    /// Delete every conflicting row.  Catalog conflicts are left untouched.
    Delete,
}

/// How `RESOLVE CATALOG` settles a policy conflict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogResolveChoice {
    /// Keep the target branch's policy.
    Ours,
    /// Take the other branch's state (clears it when theirs was unset).
    Theirs,
    /// Write an explicit policy.
    Set(MergePolicy),
    /// Restore the "never set" state.
    Clear,
}

/// How `RESOLVE` settles a row.
#[derive(Clone, Debug, PartialEq)]
pub enum ResolveChoice {
    /// Keep the target branch's row (also clears the conflict).
    Ours,
    /// Take the merged branch's row.
    Theirs,
    Delete,
    /// Write an explicit row image.
    Row(Vec<Value>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchError {
    Syntax(String),
}

impl std::fmt::Display for BranchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BranchError::Syntax(message) => write!(f, "branch statement: {message}"),
        }
    }
}

impl std::error::Error for BranchError {}

/// One row of `SHOW BRANCHES`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchRow {
    pub branch: String,
    pub commit: String,
    pub parent: Option<String>,
}

/// One active conflict, rendered for `SHOW CONFLICTS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictRow {
    pub table: u32,
    pub key: i64,
    pub base: Option<String>,
    pub ours: Option<String>,
    pub theirs: Option<String>,
}

/// One active catalog conflict, rendered for `SHOW CATALOG CONFLICTS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogConflictRow {
    pub table: Option<u32>,
    pub base: String,
    pub ours: String,
    pub theirs: String,
}

/// One row of `SHOW CATALOG HISTORY`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogHistoryRow {
    pub commit: String,
    pub table: Option<u32>,
    /// `None` means the entry was cleared.
    pub policy: Option<String>,
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BranchOutcome {
    Command { tag: String, affected: u64 },
    Rows(Vec<BranchRow>),
    Conflicts(Vec<ConflictRow>),
    CatalogConflicts(Vec<CatalogConflictRow>),
    CatalogHistory(Vec<CatalogHistoryRow>),
}

/// Parse a branch statement.  `Ok(None)` means the text is not a branch
/// statement and should go to the SQL parser.
pub fn parse(sql: &str) -> Result<Option<BranchStatement>, BranchError> {
    let text = sql.trim().trim_end_matches(';').trim();
    if text.is_empty() {
        return Ok(None);
    }
    if let Some(rest) = keyword(text, "ON BRANCH") {
        let (branch, rest) = ident(rest, "branch name")?;
        let inner = parse(rest)?.ok_or_else(|| {
            BranchError::Syntax("ON BRANCH needs a statement after the branch name".to_string())
        })?;
        return Ok(Some(BranchStatement::OnBranch {
            branch,
            inner: Box::new(inner),
        }));
    }
    if let Some(rest) = keyword(text, "CREATE BRANCH") {
        let (rest, if_not_exists) = optional(rest, "IF NOT EXISTS");
        let (name, rest) = ident(rest, "branch name")?;
        let from = match keyword(rest, "FROM") {
            Some(rest) => {
                let (from, rest) = ident(rest, "source branch")?;
                require_end(rest)?;
                Some(from)
            }
            None => {
                require_end(rest)?;
                None
            }
        };
        return Ok(Some(BranchStatement::Create {
            name,
            from,
            if_not_exists,
        }));
    }
    if let Some(rest) = keyword(text, "DROP BRANCH") {
        let (rest, if_exists) = optional(rest, "IF EXISTS");
        let (name, rest) = ident(rest, "branch name")?;
        require_end(rest)?;
        return Ok(Some(BranchStatement::Drop { name, if_exists }));
    }
    if let Some(rest) = keyword(text, "USE BRANCH") {
        let (name, rest) = ident(rest, "branch name")?;
        require_end(rest)?;
        return Ok(Some(BranchStatement::Use { name }));
    }
    if let Some(rest) = keyword(text, "SHOW BRANCHES") {
        require_end(rest)?;
        return Ok(Some(BranchStatement::Show));
    }
    if let Some(rest) = keyword(text, "MERGE BRANCH") {
        let (from, rest) = ident(rest, "source branch")?;
        let rest = keyword(rest, "INTO")
            .ok_or_else(|| BranchError::Syntax("MERGE BRANCH needs INTO <branch>".to_string()))?;
        let (into, rest) = ident(rest, "target branch")?;
        require_end(rest)?;
        return Ok(Some(BranchStatement::Merge { from, into }));
    }
    if let Some(rest) = keyword(text, "CHECKPOINT") {
        let message = match keyword(rest, "AS") {
            Some(rest) => {
                let (message, rest) = string_literal(rest)?;
                require_end(rest)?;
                Some(message)
            }
            None => {
                require_end(rest)?;
                None
            }
        };
        return Ok(Some(BranchStatement::Checkpoint { message }));
    }
    if let Some(rest) = keyword(text, "REOPEN BRANCH") {
        let (name, rest) = ident(rest, "branch name")?;
        require_end(rest)?;
        return Ok(Some(BranchStatement::Reopen { name }));
    }
    if let Some(rest) = keyword(text, "CLEAR CATALOG CONFLICT POLICY") {
        require_end(rest)?;
        return Ok(Some(BranchStatement::ClearCatalogConflictPolicy));
    }
    if let Some(rest) = keyword(text, "CLEAR MERGE POLICY") {
        let (table, rest) = ident(rest, "table id")?;
        let table = table.parse::<u32>().map_err(|_| {
            BranchError::Syntax("CLEAR MERGE POLICY needs a numeric table id".to_string())
        })?;
        require_end(rest)?;
        return Ok(Some(BranchStatement::ClearMergePolicy { table }));
    }
    if let Some(rest) = keyword(text, "SET CATALOG CONFLICT POLICY") {
        let (name, rest) = ident(rest, "policy")?;
        let policy = parse_policy_name(&name).ok_or_else(|| {
            BranchError::Syntax("catalog conflict policy must be ABORT, RECORD or LWW".to_string())
        })?;
        require_end(rest)?;
        return Ok(Some(BranchStatement::SetCatalogConflictPolicy { policy }));
    }
    if let Some(rest) = keyword(text, "SET MERGE POLICY") {
        let (table, rest) = ident(rest, "table id")?;
        let table = table.parse::<u32>().map_err(|_| {
            BranchError::Syntax("SET MERGE POLICY needs a numeric table id".to_string())
        })?;
        let (policy, rest) = ident(rest, "policy")?;
        let policy = parse_policy_name(&policy).ok_or_else(|| {
            BranchError::Syntax("merge policy must be ABORT, RECORD or LWW".to_string())
        })?;
        require_end(rest)?;
        return Ok(Some(BranchStatement::SetMergePolicy { table, policy }));
    }
    if let Some(rest) = keyword(text, "SHOW CATALOG CONFLICTS") {
        require_end(rest)?;
        return Ok(Some(BranchStatement::ShowCatalogConflicts));
    }
    if let Some(rest) = keyword(text, "SHOW CATALOG HISTORY") {
        let mut since = None;
        let mut until = None;
        let mut from = None;
        let mut to = None;
        let mut rest = rest;
        loop {
            if let Some(after) = keyword(rest, "FROM") {
                let (value, after) = ident(after, "commit")?;
                from = Some(value);
                rest = after;
                continue;
            }
            if let Some(after) = keyword(rest, "TO") {
                let (value, after) = ident(after, "commit")?;
                to = Some(value);
                rest = after;
                continue;
            }
            if let Some(after) = keyword(rest, "SINCE") {
                let (value, after) = ident(after, "timestamp")?;
                since = Some(value.parse::<u64>().map_err(|_| {
                    BranchError::Syntax("SINCE needs an epoch-ms integer".to_string())
                })?);
                rest = after;
                continue;
            }
            if let Some(after) = keyword(rest, "UNTIL") {
                let (value, after) = ident(after, "timestamp")?;
                until = Some(value.parse::<u64>().map_err(|_| {
                    BranchError::Syntax("UNTIL needs an epoch-ms integer".to_string())
                })?);
                rest = after;
                continue;
            }
            break;
        }
        require_end(rest)?;
        return Ok(Some(BranchStatement::ShowCatalogHistory {
            since,
            until,
            from,
            to,
        }));
    }
    if let Some(rest) = keyword(text, "SHOW CONFLICTS") {
        require_end(rest)?;
        return Ok(Some(BranchStatement::ShowConflicts));
    }
    if let Some(rest) = keyword(text, "RESOLVE") {
        if let Some(rest) = keyword(rest, "ALL") {
            let rest = keyword(rest, "WITH")
                .ok_or_else(|| BranchError::Syntax("RESOLVE ALL needs WITH <choice>".to_string()))?;
            let choice = if let Some(rest) = keyword(rest, "OURS") {
                require_end(rest)?;
                AllResolveChoice::Ours
            } else if let Some(rest) = keyword(rest, "THEIRS") {
                require_end(rest)?;
                AllResolveChoice::Theirs
            } else if let Some(rest) = keyword(rest, "DELETE") {
                require_end(rest)?;
                AllResolveChoice::Delete
            } else {
                let (values, rest) = parse_row(rest)?;
                require_end(rest)?;
                AllResolveChoice::Row(values)
            };
            return Ok(Some(BranchStatement::ResolveAll { choice }));
        }
        if let Some(rest) = keyword(rest, "CATALOG") {
            let (list, rest) = ident(rest, "table id")?;
            if list.contains(':') {
                let entries = parse_catalog_choices(&list)?;
                require_end(rest)?;
                return Ok(Some(BranchStatement::ResolveCatalogEach { entries }));
            }
            let tables = parse_table_list(&list)?;
            let rest = keyword(rest, "WITH").ok_or_else(|| {
                BranchError::Syntax("RESOLVE CATALOG needs WITH <choice>".to_string())
            })?;
            let choice = if let Some(rest) = keyword(rest, "OURS") {
                require_end(rest)?;
                CatalogResolveChoice::Ours
            } else if let Some(rest) = keyword(rest, "THEIRS") {
                require_end(rest)?;
                CatalogResolveChoice::Theirs
            } else if let Some(rest) = keyword(rest, "CLEAR") {
                require_end(rest)?;
                CatalogResolveChoice::Clear
            } else {
                let (name, rest) = ident(rest, "policy")?;
                let policy = parse_policy_name(&name).ok_or_else(|| {
                    BranchError::Syntax(
                        "catalog resolve policy must be ABORT, RECORD or LWW".to_string(),
                    )
                })?;
                require_end(rest)?;
                CatalogResolveChoice::Set(policy)
            };
            return Ok(Some(BranchStatement::ResolveCatalog { tables, choice }));
        }
        let (table, rest) = ident(rest, "table id")?;
        let table = table.parse::<u32>().map_err(|_| {
            BranchError::Syntax("RESOLVE needs a numeric table id".to_string())
        })?;
        let (key, rest) = ident(rest, "row key")?;
        let key = key.parse::<i64>().map_err(|_| {
            BranchError::Syntax("RESOLVE needs a numeric row key".to_string())
        })?;
        let rest = keyword(rest, "WITH")
            .ok_or_else(|| BranchError::Syntax("RESOLVE needs WITH <choice>".to_string()))?;
        let choice = if let Some(rest) = keyword(rest, "OURS") {
            require_end(rest)?;
            ResolveChoice::Ours
        } else if let Some(rest) = keyword(rest, "THEIRS") {
            require_end(rest)?;
            ResolveChoice::Theirs
        } else if let Some(rest) = keyword(rest, "DELETE") {
            require_end(rest)?;
            ResolveChoice::Delete
        } else {
            let (values, rest) = parse_row(rest)?;
            require_end(rest)?;
            ResolveChoice::Row(values)
        };
        return Ok(Some(BranchStatement::Resolve { table, key, choice }));
    }
    Ok(None)
}

/// Parse a row image literal: `(1, 'text', NULL, 1.5, true)`.
fn parse_row(text: &str) -> Result<(Vec<Value>, &str), BranchError> {
    let trimmed = text.trim_start();
    if !trimmed.starts_with('(') {
        return Err(BranchError::Syntax(
            "RESOLVE expects OURS, THEIRS, DELETE or a row literal".to_string(),
        ));
    }
    let mut values = Vec::new();
    let mut token = String::new();
    let mut quoted = false;
    let mut quote: Option<char> = None;
    let mut index = 1usize;
    while index < trimmed.len() {
        let ch = trimmed[index..]
            .chars()
            .next()
            .ok_or_else(|| BranchError::Syntax("unterminated row literal".to_string()))?;
        match quote {
            Some(active) if ch == active => {
                let next = trimmed[index + ch.len_utf8()..].chars().next();
                if next == Some(active) {
                    token.push(active);
                    index += 2 * ch.len_utf8();
                } else {
                    quote = None;
                    index += ch.len_utf8();
                }
            }
            Some(_) => {
                token.push(ch);
                index += ch.len_utf8();
            }
            None => match ch {
                '\'' | '"' => {
                    quoted = true;
                    quote = Some(ch);
                    index += ch.len_utf8();
                }
                ',' => {
                    values.push(parse_value(token.trim(), quoted)?);
                    token.clear();
                    quoted = false;
                    index += 1;
                }
                ')' => {
                    if !token.trim().is_empty() || quoted {
                        values.push(parse_value(token.trim(), quoted)?);
                    }
                    return Ok((values, &trimmed[index + 1..]));
                }
                _ => {
                    token.push(ch);
                    index += ch.len_utf8();
                }
            },
        }
    }
    Err(BranchError::Syntax("unterminated row literal".to_string()))
}

fn parse_value(token: &str, quoted: bool) -> Result<Value, BranchError> {
    if quoted {
        return Ok(Value::Text(token.to_string()));
    }
    if token.eq_ignore_ascii_case("null") {
        return Ok(Value::Null);
    }
    if token.eq_ignore_ascii_case("true") {
        return Ok(Value::Bool(true));
    }
    if token.eq_ignore_ascii_case("false") {
        return Ok(Value::Bool(false));
    }
    if let Ok(value) = token.parse::<i64>() {
        return Ok(Value::Int(value));
    }
    if let Ok(value) = token.parse::<f64>() {
        return Ok(Value::Float(value));
    }
    Err(BranchError::Syntax(format!(
        "cannot parse row value `{token}` (quote text)"
    )))
}

/// Run a parsed statement against the commit graph and the session.
///
/// `USE BRANCH` moves the session and drops its plan cache, so no plan pinned to
/// the old branch survives.  `REOPEN BRANCH` only validates the branch: this
/// model has no fenced writers to recover from.
pub fn execute(
    graph: &mut CommitGraph,
    session: &mut Session,
    statement: &BranchStatement,
) -> Result<BranchOutcome, TxnError> {
    if let BranchStatement::OnBranch { branch, inner } = statement {
        if graph.head(branch).is_none() {
            return Err(TxnError::UnknownBranch(branch.clone()));
        }
        let saved = session.branch().to_string();
        session.set_branch(branch.clone());
        let result = execute(graph, session, inner);
        session.set_branch(saved);
        return result;
    }
    match statement {
        BranchStatement::Create {
            name,
            from,
            if_not_exists,
        } => {
            if graph.head(name).is_some() {
                if *if_not_exists {
                    return Ok(command("CREATE BRANCH", 0));
                }
                return Err(TxnError::BranchExists(name.clone()));
            }
            // `main` is the implicit root: bootstrap it when a branch is created
            // from it on a fresh graph.
            if graph.head("main").is_none() && from.as_deref().is_none_or(|from| from == "main") {
                graph.create_branch("main", None)?;
            }
            let source = from.as_deref().unwrap_or("main");
            let base = graph
                .head(source)
                .ok_or_else(|| TxnError::UnknownBranch(source.to_string()))?;
            graph.create_branch(name.clone(), Some(base))?;
            Ok(command("CREATE BRANCH", 0))
        }
        BranchStatement::Drop { name, if_exists } => match graph.drop_branch(name) {
            Ok(()) => Ok(command("DROP BRANCH", 0)),
            Err(TxnError::UnknownBranch(_)) if *if_exists => Ok(command("DROP BRANCH", 0)),
            Err(error) => Err(error),
        },
        BranchStatement::Use { name } => {
            if graph.head(name).is_none() {
                return Err(TxnError::UnknownBranch(name.clone()));
            }
            session.set_branch(name.clone());
            Ok(command("USE BRANCH", 0))
        }
        BranchStatement::Show => {
            let rows = graph
                .branch_names()
                .into_iter()
                .map(|name| {
                    let head = graph.head(name).expect("branch has a head");
                    let parent = graph
                        .commit(head)
                        .and_then(|commit| commit.parents.first())
                        .map(|parent| parent.to_hex());
                    BranchRow {
                        branch: name.to_string(),
                        commit: head.to_hex(),
                        parent,
                    }
                })
                .collect();
            Ok(BranchOutcome::Rows(rows))
        }
        BranchStatement::Merge { from, into } => {
            let source = graph
                .head(from)
                .ok_or_else(|| TxnError::UnknownBranch(from.clone()))?;
            let target = graph
                .head(into)
                .ok_or_else(|| TxnError::UnknownBranch(into.clone()))?;
            if graph.is_ancestor(source, target) {
                return Ok(command("MERGE BRANCH (up to date)", 0));
            }
            if graph.is_ancestor(target, source) {
                graph.fast_forward(into, source)?;
                return Ok(command("MERGE BRANCH (fast-forward)", 0));
            }
            let txn = graph.begin_write(into)?;
            let outcome =
                graph.merge_write_policy(&txn, source, format!("merge {from} into {into}"))?;
            let rows = outcome.conflicts.len();
            let catalog = outcome.catalog_conflicts.len();
            let tag = match (rows, catalog) {
                (0, 0) => "MERGE BRANCH".to_string(),
                (rows, 0) => format!("MERGE BRANCH ({rows} conflicts)"),
                (0, catalog) => format!("MERGE BRANCH ({catalog} catalog conflicts)"),
                (rows, catalog) => {
                    format!("MERGE BRANCH ({rows} conflicts, {catalog} catalog conflicts)")
                }
            };
            Ok(BranchOutcome::Command {
                tag,
                affected: (rows + catalog) as u64,
            })
        }
        BranchStatement::ShowCatalogConflicts => {
            let rows = graph
                .catalog_conflicts(session.branch())
                .into_iter()
                .map(|conflict| CatalogConflictRow {
                    table: conflict.table,
                    base: show_policy(conflict.base),
                    ours: show_policy(conflict.ours),
                    theirs: show_policy(conflict.theirs),
                })
                .collect();
            Ok(BranchOutcome::CatalogConflicts(rows))
        }
        BranchStatement::ShowCatalogHistory {
            since,
            until,
            from,
            to,
        } => {
            let branch = session.branch().to_string();
            let position = |raw: &Option<String>| -> Result<Option<usize>, TxnError> {
                let Some(raw) = raw else {
                    return Ok(None);
                };
                let commit = CommitId::from_hex(raw).ok_or_else(|| TxnError::BadAsOf(raw.clone()))?;
                if graph.head(&branch).is_none() {
                    return Err(TxnError::UnknownBranch(branch.clone()));
                }
                graph
                    .first_parent_position(&branch, commit)
                    .map(Some)
                    .ok_or(TxnError::UnknownCommit(commit))
            };
            let from = position(from)?;
            let to = position(to)?;
            let rows = graph
                .catalog_history(&branch)
                .into_iter()
                .filter(|entry| since.is_none_or(|since| entry.at_ms >= since))
                .filter(|entry| until.is_none_or(|until| entry.at_ms <= until))
                .filter(|entry| {
                    from.is_none_or(|from| {
                        graph
                            .first_parent_position(&branch, entry.commit)
                            .is_some_and(|position| position >= from)
                    })
                })
                .filter(|entry| {
                    to.is_none_or(|to| {
                        graph
                            .first_parent_position(&branch, entry.commit)
                            .is_some_and(|position| position <= to)
                    })
                })
                .map(|entry| CatalogHistoryRow {
                    commit: entry.commit.to_hex(),
                    table: entry.table,
                    policy: entry.policy.map(|policy| format!("{policy:?}")),
                    at_ms: entry.at_ms,
                })
                .collect();
            Ok(BranchOutcome::CatalogHistory(rows))
        }
        BranchStatement::ResolveCatalogEach { entries } => {
            let branch = session.branch().to_string();
            let active = graph.catalog_conflicts(&branch);
            let mut resolutions = Vec::with_capacity(entries.len());
            for (table, choice) in entries {
                let conflict = active
                    .iter()
                    .find(|conflict| conflict.table == *table)
                    .ok_or(TxnError::UnknownCatalogConflict { table: *table })?;
                let action = match choice {
                    CatalogResolveChoice::Ours => CatalogResolutionAction::Keep,
                    CatalogResolveChoice::Theirs => match conflict.theirs {
                        Some(policy) => CatalogResolutionAction::Set(policy),
                        None => CatalogResolutionAction::Clear,
                    },
                    CatalogResolveChoice::Set(policy) => CatalogResolutionAction::Set(*policy),
                    CatalogResolveChoice::Clear => CatalogResolutionAction::Clear,
                };
                resolutions.push((*table, action));
            }
            let txn = graph.begin_write(&branch)?;
            graph.commit_catalog_resolutions(&txn, resolutions, "resolve catalog entries")?;
            Ok(command("RESOLVE CATALOG", entries.len() as u64))
        }
        BranchStatement::ResolveCatalog { tables, choice } => {
            let branch = session.branch().to_string();
            let active = graph.catalog_conflicts(&branch);
            let mut resolutions = Vec::with_capacity(tables.len());
            for table in tables {
                let conflict = active
                    .iter()
                    .find(|conflict| conflict.table == *table)
                    .ok_or(TxnError::UnknownCatalogConflict { table: *table })?;
                let action = match choice {
                    CatalogResolveChoice::Ours => CatalogResolutionAction::Keep,
                    CatalogResolveChoice::Theirs => match conflict.theirs {
                        Some(policy) => CatalogResolutionAction::Set(policy),
                        None => CatalogResolutionAction::Clear,
                    },
                    CatalogResolveChoice::Set(policy) => CatalogResolutionAction::Set(*policy),
                    CatalogResolveChoice::Clear => CatalogResolutionAction::Clear,
                };
                resolutions.push((*table, action));
            }
            let txn = graph.begin_write(&branch)?;
            graph.commit_catalog_resolutions(
                &txn,
                resolutions,
                format!("resolve catalog entries {tables:?}"),
            )?;
            Ok(command("RESOLVE CATALOG", tables.len() as u64))
        }
        BranchStatement::ResolveAll { choice } => {
            let branch = session.branch().to_string();
            let row_conflicts = graph.conflicts(&branch);
            let catalog_conflicts = graph.catalog_conflicts(&branch);
            if row_conflicts.is_empty() && catalog_conflicts.is_empty() {
                return Ok(command("RESOLVE ALL", 0));
            }
            let row_choice = match choice {
                AllResolveChoice::Ours => ResolveChoice::Ours,
                AllResolveChoice::Theirs => ResolveChoice::Theirs,
                AllResolveChoice::Row(values) => ResolveChoice::Row(values.clone()),
                AllResolveChoice::Delete => ResolveChoice::Delete,
            };
            let mut rows = Vec::with_capacity(row_conflicts.len());
            for conflict in &row_conflicts {
                let change = resolve_change(conflict, &row_choice)?;
                rows.push((conflict.table, conflict.key, change));
            }
            // A row literal cannot describe a catalog policy, so those stay
            // active and must be resolved with RESOLVE CATALOG / ALL THEIRS.
            let catalog_actions: Vec<_> = match choice {
                AllResolveChoice::Row(_) | AllResolveChoice::Delete => Vec::new(),
                AllResolveChoice::Ours => catalog_conflicts
                    .iter()
                    .map(|conflict| (conflict.table, CatalogResolutionAction::Keep))
                    .collect(),
                AllResolveChoice::Theirs => catalog_conflicts
                    .iter()
                    .map(|conflict| {
                        let action = match conflict.theirs {
                            Some(policy) => CatalogResolutionAction::Set(policy),
                            None => CatalogResolutionAction::Clear,
                        };
                        (conflict.table, action)
                    })
                    .collect(),
            };
            if rows.is_empty() && catalog_actions.is_empty() {
                return Ok(command("RESOLVE ALL", 0));
            }
            let affected = (rows.len() + catalog_actions.len()) as u64;
            let txn = graph.begin_write(&branch)?;
            graph.commit_resolutions(&txn, rows, catalog_actions, "resolve all conflicts")?;
            Ok(command("RESOLVE ALL", affected))
        }
        BranchStatement::SetCatalogConflictPolicy { policy } => {
            let branch = session.branch().to_string();
            graph.set_catalog_conflict_policy(&branch, *policy)?;
            Ok(command(format!("SET CATALOG CONFLICT POLICY {policy:?}"), 1))
        }
        BranchStatement::ClearMergePolicy { table } => {
            let branch = session.branch().to_string();
            graph.clear_merge_policy(&branch, *table)?;
            Ok(command(format!("CLEAR MERGE POLICY {table}"), 1))
        }
        BranchStatement::ClearCatalogConflictPolicy => {
            let branch = session.branch().to_string();
            graph.clear_catalog_conflict_policy(&branch)?;
            Ok(command("CLEAR CATALOG CONFLICT POLICY", 1))
        }
        BranchStatement::OnBranch { .. } => unreachable!("handled above"),
        BranchStatement::SetMergePolicy { table, policy } => {
            let branch = session.branch().to_string();
            graph.set_merge_policy(&branch, *table, *policy)?;
            Ok(command(format!("SET MERGE POLICY {table} {policy:?}"), 1))
        }
        BranchStatement::ShowConflicts => {
            let rows = graph
                .conflicts(session.branch())
                .into_iter()
                .map(|conflict| ConflictRow {
                    table: conflict.table,
                    key: conflict.key,
                    base: conflict.base.map(|image| format!("{image:?}")),
                    ours: conflict.ours.map(|image| format!("{image:?}")),
                    theirs: conflict.theirs.map(|image| format!("{image:?}")),
                })
                .collect();
            Ok(BranchOutcome::Conflicts(rows))
        }
        BranchStatement::Resolve { table, key, choice } => {
            let branch = session.branch().to_string();
            let conflict = graph
                .conflicts(&branch)
                .into_iter()
                .find(|conflict| conflict.table == *table && conflict.key == *key)
                .ok_or(TxnError::UnknownConflict {
                    table: *table,
                    key: *key,
                })?;
            let change = resolve_change(&conflict, choice)?;
            let txn = graph.begin_write(&branch)?;
            graph.commit_resolution(
                &txn,
                *table,
                *key,
                change,
                format!("resolve table {table} key {key}"),
            )?;
            Ok(command("RESOLVE", 1))
        }
        BranchStatement::Checkpoint { message } => {
            let branch = session.branch().to_string();
            let head = graph
                .head(&branch)
                .ok_or_else(|| TxnError::UnknownBranch(branch.clone()))?;
            let message = message.clone().unwrap_or_else(|| "checkpoint".to_string());
            graph.commit_on(&branch, vec![head], message)?;
            Ok(command("CHECKPOINT", 0))
        }
        BranchStatement::Reopen { name } => {
            if graph.head(name).is_none() {
                return Err(TxnError::UnknownBranch(name.clone()));
            }
            Ok(command("REOPEN BRANCH", 0))
        }
    }
}

/// Turn a `RESOLVE` choice into the change that must be applied.  `Ours`
/// needs no data change: the merge kept ours in place.
fn resolve_change(
    conflict: &crate::txn::MergeConflict,
    choice: &ResolveChoice,
) -> Result<Option<Change>, TxnError> {
    let table = conflict.table;
    let key = conflict.key;
    let before = conflict.ours.clone().or_else(|| conflict.base.clone());
    let change = match choice {
        ResolveChoice::Ours => None,
        ResolveChoice::Theirs => match (&conflict.theirs, before) {
            (Some(after), Some(before)) => Some(Change::update(table, key, before, after.clone())),
            (Some(after), None) => Some(Change::insert(table, key, after.clone())),
            (None, Some(before)) => Some(Change::delete(table, key, before)),
            (None, None) => {
                return Err(TxnError::MissingRowImage { table, key });
            }
        },
        ResolveChoice::Delete => match before {
            Some(before) => Some(Change::delete(table, key, before)),
            None => return Err(TxnError::MissingRowImage { table, key }),
        },
        ResolveChoice::Row(values) => {
            if let Some(image) = &before {
                if image.len() != values.len() {
                    return Err(TxnError::RowImageMismatch {
                        expected: image.len(),
                        actual: values.len(),
                    });
                }
            }
            match before {
                Some(before) => Some(Change::update(table, key, before, values.clone())),
                None => Some(Change::insert(table, key, values.clone())),
            }
        }
    };
    Ok(change)
}

/// Parse `<id>[,<id>...]` for batch `RESOLVE CATALOG`.
fn parse_catalog_choices(
    text: &str,
) -> Result<Vec<(Option<u32>, CatalogResolveChoice)>, BranchError> {
    let mut out = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        let (key, choice) = part.split_once(':').ok_or_else(|| {
            BranchError::Syntax("RESOLVE CATALOG entry needs table:choice".to_string())
        })?;
        let key = if key.trim().eq_ignore_ascii_case("policy") {
            None
        } else {
            Some(key.trim().parse::<u32>().map_err(|_| {
                BranchError::Syntax("invalid catalog entry key".to_string())
            })?)
        };
        let choice = match choice.trim().to_ascii_uppercase().as_str() {
            "OURS" => CatalogResolveChoice::Ours,
            "THEIRS" => CatalogResolveChoice::Theirs,
            "CLEAR" => CatalogResolveChoice::Clear,
            other => CatalogResolveChoice::Set(parse_policy_name(other).ok_or_else(|| {
                BranchError::Syntax("catalog choice must be OURS/THEIRS/CLEAR/policy".to_string())
            })?),
        };
        out.push((key, choice));
    }
    Ok(out)
}

fn parse_table_list(text: &str) -> Result<Vec<Option<u32>>, BranchError> {
    let mut tables = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(BranchError::Syntax(
                "RESOLVE CATALOG needs table ids or POLICY".to_string(),
            ));
        }
        if part.eq_ignore_ascii_case("policy") {
            tables.push(None);
            continue;
        }
        tables.push(Some(part.parse::<u32>().map_err(|_| {
            BranchError::Syntax("RESOLVE CATALOG needs table ids or POLICY".to_string())
        })?));
    }
    if tables.is_empty() {
        return Err(BranchError::Syntax(
            "RESOLVE CATALOG needs at least one table id".to_string(),
        ));
    }
    Ok(tables)
}

fn show_policy(policy: Option<MergePolicy>) -> String {
    policy.map_or_else(|| "unset".to_string(), |policy| format!("{policy:?}"))
}

fn parse_policy_name(name: &str) -> Option<MergePolicy> {
    match name.to_ascii_uppercase().as_str() {
        "ABORT" => Some(MergePolicy::Abort),
        "RECORD" => Some(MergePolicy::Record),
        "LAST_WRITER_WINS" | "LWW" => Some(MergePolicy::LastWriterWins),
        _ => None,
    }
}

fn command(tag: impl Into<String>, affected: u64) -> BranchOutcome {
    BranchOutcome::Command {
        tag: tag.into(),
        affected,
    }
}

/// A query with its time-travel clause removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeTravel {
    pub query: String,
    pub as_of: String,
}

/// Remove `FOR SYSTEM_TIME AS OF <literal>` from a query.  `Ok(None)` when the
/// query carries no version clause.
pub fn rewrite_time_travel(sql: &str) -> Result<Option<TimeTravel>, BranchError> {
    let spans = tokens(sql);
    let mut found = None;
    for window in spans.windows(4) {
        let words: Vec<&str> = window.iter().map(|(start, end)| &sql[*start..*end]).collect();
        if words[0].eq_ignore_ascii_case("FOR")
            && words[1].eq_ignore_ascii_case("SYSTEM_TIME")
            && words[2].eq_ignore_ascii_case("AS")
            && words[3].eq_ignore_ascii_case("OF")
        {
            found = Some((window[0].0, window[3].1));
            break;
        }
    }
    let Some((clause_start, clause_end)) = found else {
        if sql.to_ascii_uppercase().contains("FOR SYSTEM_TIME") {
            return Err(BranchError::Syntax(
                "expected FOR SYSTEM_TIME AS OF '<snapshot>'".to_string(),
            ));
        }
        return Ok(None);
    };
    let rest = sql[clause_end..].trim_start();
    let (as_of, consumed) = literal_prefix(rest)?;
    let after = &rest[consumed..];
    let query = format!("{} {}", sql[..clause_start].trim_end(), after.trim_start())
        .trim()
        .to_string();
    Ok(Some(TimeTravel { query, as_of }))
}

fn tokens(sql: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    for (index, ch) in sql.char_indices() {
        if ch.is_whitespace() {
            if let Some(start) = start.take() {
                spans.push((start, index));
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(start) = start {
        spans.push((start, sql.len()));
    }
    spans
}

/// Read one literal (quoted string or bare token) and return it with the number
/// of bytes consumed.
fn literal_prefix(text: &str) -> Result<(String, usize), BranchError> {
    let bytes = text.as_bytes();
    match bytes.first() {
        Some(quote @ (b'\'' | b'"')) => {
            let mut value = String::new();
            let mut index = 1;
            while index < bytes.len() {
                if bytes[index] == *quote {
                    if bytes.get(index + 1) == Some(quote) {
                        value.push(*quote as char);
                        index += 2;
                        continue;
                    }
                    return Ok((value, index + 1));
                }
                let ch = text[index..]
                    .chars()
                    .next()
                    .ok_or_else(|| BranchError::Syntax("unterminated literal".to_string()))?;
                value.push(ch);
                index += ch.len_utf8();
            }
            Err(BranchError::Syntax("unterminated AS OF literal".to_string()))
        }
        Some(_) => {
            let end = text.find(char::is_whitespace).unwrap_or(text.len());
            Ok((text[..end].to_string(), end))
        }
        None => Err(BranchError::Syntax("missing AS OF literal".to_string())),
    }
}

fn keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let text = text.trim_start();
    let head = text.get(..keyword.len())?;
    if !head.eq_ignore_ascii_case(keyword) {
        return None;
    }
    let rest = &text[keyword.len()..];
    if rest.is_empty() {
        return Some(rest);
    }
    if rest.starts_with(char::is_whitespace) {
        return Some(rest.trim_start());
    }
    None
}

fn optional<'a>(text: &'a str, keyword: &str) -> (&'a str, bool) {
    match self::keyword(text, keyword) {
        Some(rest) => (rest, true),
        None => (text, false),
    }
}

fn ident<'a>(text: &'a str, what: &str) -> Result<(String, &'a str), BranchError> {
    let trimmed = text.trim_start();
    let (raw, rest) = match trimmed.as_bytes().first() {
        Some(quote @ (b'"' | b'`' | b'\'')) => {
            let mut value = String::new();
            let bytes = trimmed.as_bytes();
            let mut index = 1;
            loop {
                if index >= bytes.len() {
                    return Err(BranchError::Syntax(format!("unterminated {what}")));
                }
                if bytes[index] == *quote {
                    break;
                }
                let ch = trimmed[index..]
                    .chars()
                    .next()
                    .ok_or_else(|| BranchError::Syntax(format!("unterminated {what}")))?;
                value.push(ch);
                index += ch.len_utf8();
            }
            (value, &trimmed[index + 1..])
        }
        Some(_) => {
            let end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
            (trimmed[..end].to_string(), &trimmed[end..])
        }
        None => return Err(BranchError::Syntax(format!("missing {what}"))),
    };
    if raw.is_empty() {
        return Err(BranchError::Syntax(format!("empty {what}")));
    }
    Ok((raw, rest))
}

fn string_literal(text: &str) -> Result<(String, &str), BranchError> {
    let (value, consumed) = literal_prefix(text.trim_start())?;
    Ok((value, &text.trim_start()[consumed..]))
}

fn require_end(rest: &str) -> Result<(), BranchError> {
    if rest.trim().is_empty() {
        Ok(())
    } else {
        Err(BranchError::Syntax(format!(
            "unexpected trailing text `{}`",
            rest.trim()
        )))
    }
}

/// The scan snapshot for a resolved commit (`ScanSpec::as_of`).
pub fn snapshot_id(id: CommitId) -> i64 {
    id.0 as i64
}
