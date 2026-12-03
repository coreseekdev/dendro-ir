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
//! ```
//!
//! and the table version clause
//! `FROM <table> FOR SYSTEM_TIME AS OF '<commit|epoch-ms|ISO8601>'`, which
//! [`rewrite_time_travel`] removes from the query text and resolves through
//! [`CommitGraph::resolve_as_of`].  The resolved commit id is the scan's
//! `as_of` snapshot (`ScanSpec::as_of`), so a plan never reads "latest"
//! implicitly.

use crate::session::Session;
use crate::txn::{CommitGraph, CommitId, TxnError};

#[derive(Clone, Debug, PartialEq, Eq)]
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchOutcome {
    Command { tag: String, affected: u64 },
    Rows(Vec<BranchRow>),
}

/// Parse a branch statement.  `Ok(None)` means the text is not a branch
/// statement and should go to the SQL parser.
pub fn parse(sql: &str) -> Result<Option<BranchStatement>, BranchError> {
    let text = sql.trim().trim_end_matches(';').trim();
    if text.is_empty() {
        return Ok(None);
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
    Ok(None)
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
            graph.merge_write_checked(&txn, source, format!("merge {from} into {into}"))?;
            Ok(command("MERGE BRANCH", 0))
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
