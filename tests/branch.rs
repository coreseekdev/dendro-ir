use dendro_ir::branch::{
    execute, parse, rewrite_time_travel, BranchError, BranchOutcome, BranchStatement,
    AllResolveChoice, CatalogResolveChoice, ResolveChoice,
};
use dendro_ir::session::Session;
use dendro_ir::scalar::Value;
use dendro_ir::txn::{Change, CommitGraph, CommitId, MergePolicy, TxnError};

fn session(branch: &str) -> Session {
    Session::new("catalog-1", branch, 4)
}

fn parse_ok(sql: &str) -> BranchStatement {
    parse(sql).unwrap().unwrap_or_else(|| panic!("not a branch statement: {sql}"))
}

#[test]
fn parses_every_branch_statement() {
    assert_eq!(
        parse_ok("CREATE BRANCH feature FROM main"),
        BranchStatement::Create {
            name: "feature".to_string(),
            from: Some("main".to_string()),
            if_not_exists: false,
        }
    );
    assert_eq!(
        parse_ok("create branch if not exists \"f 2\""),
        BranchStatement::Create {
            name: "f 2".to_string(),
            from: None,
            if_not_exists: true,
        }
    );
    assert_eq!(
        parse_ok("DROP BRANCH IF EXISTS old;"),
        BranchStatement::Drop {
            name: "old".to_string(),
            if_exists: true,
        }
    );
    assert_eq!(
        parse_ok("USE BRANCH \"feature\""),
        BranchStatement::Use {
            name: "feature".to_string(),
        }
    );
    assert_eq!(parse_ok("SHOW BRANCHES"), BranchStatement::Show);
    assert_eq!(
        parse_ok("MERGE BRANCH feature INTO main"),
        BranchStatement::Merge {
            from: "feature".to_string(),
            into: "main".to_string(),
        }
    );
    assert_eq!(
        parse_ok("CHECKPOINT AS 'before load'"),
        BranchStatement::Checkpoint {
            message: Some("before load".to_string()),
        }
    );
    assert_eq!(
        parse_ok("CHECKPOINT"),
        BranchStatement::Checkpoint { message: None }
    );
    assert_eq!(
        parse_ok("REOPEN BRANCH main"),
        BranchStatement::Reopen {
            name: "main".to_string(),
        }
    );

    assert_eq!(parse_ok("SHOW CONFLICTS"), BranchStatement::ShowConflicts);
    assert_eq!(
        parse_ok("SHOW CATALOG HISTORY SINCE 100 UNTIL 200"),
        BranchStatement::ShowCatalogHistory {
            since: Some(100),
            until: Some(200),
            from: None,
            to: None,
        }
    );
    assert_eq!(
        parse_ok("SET CATALOG CONFLICT POLICY LWW"),
        BranchStatement::SetCatalogConflictPolicy {
            policy: MergePolicy::LastWriterWins,
        }
    );
    assert_eq!(
        parse_ok("RESOLVE CATALOG 1,2 WITH OURS"),
        BranchStatement::ResolveCatalog {
            tables: vec![Some(1), Some(2)],
            choice: CatalogResolveChoice::Ours,
        }
    );
    assert!(matches!(
        parse("RESOLVE CATALOG 1, WITH OURS").unwrap_err(),
        BranchError::Syntax(_)
    ));
    assert_eq!(
        parse_ok("RESOLVE ALL WITH (1, 'x')"),
        BranchStatement::ResolveAll {
            choice: AllResolveChoice::Row(vec![
                Value::Int(1),
                Value::Text("x".to_string()),
            ]),
        }
    );
    assert_eq!(
        parse_ok("RESOLVE 3 7 WITH THEIRS"),
        BranchStatement::Resolve {
            table: 3,
            key: 7,
            choice: ResolveChoice::Theirs,
        }
    );
    assert_eq!(
        parse_ok("RESOLVE 3 7 WITH (1, 'a', NULL, 1.5, true)"),
        BranchStatement::Resolve {
            table: 3,
            key: 7,
            choice: ResolveChoice::Row(vec![
                Value::Int(1),
                Value::Text("a".to_string()),
                Value::Null,
                Value::Float(1.5),
                Value::Bool(true),
            ]),
        }
    );
    assert_eq!(
        parse_ok("RESOLVE 3 7 WITH DELETE"),
        BranchStatement::Resolve {
            table: 3,
            key: 7,
            choice: ResolveChoice::Delete,
        }
    );
    assert!(matches!(
        parse("RESOLVE 3 7 WITH nope").unwrap_err(),
        BranchError::Syntax(_)
    ));

    assert!(parse("SELECT 1").unwrap().is_none());
    assert!(matches!(
        parse("MERGE BRANCH feature").unwrap_err(),
        BranchError::Syntax(_)
    ));
    assert!(matches!(
        parse("USE BRANCH").unwrap_err(),
        BranchError::Syntax(_)
    ));
}

#[test]
fn create_use_and_drop_branches() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");

    let outcome = execute(
        &mut graph,
        &mut session,
        &parse_ok("CREATE BRANCH feature FROM main"),
    )
    .expect("bootstrap main and create feature");
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "CREATE BRANCH".to_string(),
            affected: 0
        }
    );
    assert_eq!(graph.branch_names(), vec!["feature", "main"]);
    assert_eq!(graph.head("feature"), graph.head("main"), "branch starts at the parent head");

    // IF NOT EXISTS is a no-op, a plain duplicate is an error.
    execute(
        &mut graph,
        &mut session,
        &BranchStatement::Create {
            name: "feature".to_string(),
            from: Some("main".to_string()),
            if_not_exists: true,
        },
    )
    .expect("idempotent create");
    let error = execute(
        &mut graph,
        &mut session,
        &BranchStatement::Create {
            name: "feature".to_string(),
            from: None,
            if_not_exists: false,
        },
    )
    .expect_err("duplicate branch");
    assert!(matches!(error, TxnError::BranchExists(name) if name == "feature"));

    // USE BRANCH moves the session.
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    assert_eq!(session.branch(), "feature");
    let error = execute(&mut graph, &mut session, &parse_ok("USE BRANCH nope"))
        .expect_err("unknown branch");
    assert!(matches!(error, TxnError::UnknownBranch(_)));

    // main is protected, a missing branch honours IF EXISTS.
    let error = execute(&mut graph, &mut session, &parse_ok("DROP BRANCH main"))
        .expect_err("main is protected");
    assert!(matches!(error, TxnError::ProtectedBranch(_)));
    execute(&mut graph, &mut session, &parse_ok("DROP BRANCH IF EXISTS nope")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH main")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("DROP BRANCH feature")).unwrap();
    assert_eq!(graph.branch_names(), vec!["main"]);
}

#[test]
fn show_branches_lists_heads_and_parents() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("CHECKPOINT AS 'c1'")).unwrap();

    let outcome = execute(&mut graph, &mut session, &parse_ok("SHOW BRANCHES")).unwrap();
    let BranchOutcome::Rows(rows) = outcome else {
        panic!("show returns rows");
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].branch, "feature");
    assert_eq!(rows[0].commit, graph.head("feature").unwrap().to_hex());
    assert_eq!(rows[0].parent, graph.head("main").map(|id| id.to_hex()));
    assert_eq!(rows[1].branch, "main");
    assert_eq!(rows[1].parent, None, "root commit has no parent");
}

#[test]
fn merge_fast_forwards_or_creates_a_merge_commit() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();

    // Fast-forward: main has no commit of its own.
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    let feature_tip = graph
        .commit_on("feature", vec![graph.head("feature").unwrap()], "feature work")
        .unwrap();
    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.head("main"), Some(feature_tip));
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH (fast-forward)".to_string(),
            affected: 0
        }
    );

    // Up to date: merging the ancestor back does nothing.
    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH (up to date)".to_string(),
            affected: 0
        }
    );

    // Diverged: both sides commit, the result is a two-parent merge.
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH main")).unwrap();
    let main_change = Change::insert(1, 1, vec![Value::Int(1)]);
    let main_tip = graph
        .commit_changes_on("main", vec![graph.head("main").unwrap()], "main work", vec![main_change])
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    let feature_change = Change::insert(1, 2, vec![Value::Int(2)]);
    let feature_tip = graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "more feature work",
            vec![feature_change],
        )
        .unwrap();
    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH".to_string(),
            affected: 0
        }
    );
    let merged = graph.head("feature").unwrap();
    assert_ne!(merged, main_tip);
    assert_ne!(merged, feature_tip);
    let commit = graph.commit(merged).unwrap();
    assert_eq!(commit.parents, vec![feature_tip, main_tip]);
    assert_eq!(graph.changes_of(merged).len(), 2);
}

#[test]
fn merge_reports_row_conflicts() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "a",
            vec![Change::update(1, 7, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "b",
            vec![Change::delete(1, 7, vec![Value::Int(0)])],
        )
        .unwrap();
    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature"))
        .expect("conflicts are recorded, not fatal");
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH (1 conflicts)".to_string(),
            affected: 1
        }
    );
    let conflicts = graph.conflicts("feature");
    assert_eq!(conflicts.len(), 1);
    assert_eq!((conflicts[0].table, conflicts[0].key), (1, 7));
    // MERGE main INTO feature: ours is feature's delete, theirs main's update.
    assert_eq!(conflicts[0].ours, None);
    assert_eq!(conflicts[0].theirs, Some(vec![Value::Int(1)]));

    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    let outcome = execute(&mut graph, &mut session, &parse_ok("SHOW CONFLICTS")).unwrap();
    let BranchOutcome::Conflicts(rows) = outcome else {
        panic!("show conflicts returns rows");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].table, rows[0].key), (1, 7));
    assert_eq!(rows[0].theirs.as_deref(), Some("[Int(1)]"));

    // The conflicting key keeps ours until resolved.
    let head = graph.head("feature").unwrap();
    assert!(graph.changes_of(head).iter().all(|change| change.key != 7));
    assert_eq!(graph.row_at(head, 1, 7), None);
}

#[test]
fn resolve_theirs_applies_the_other_side() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 4, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "ours-update",
            vec![Change::update(4, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "theirs-update",
            vec![Change::update(4, 1, vec![Value::Int(0)], vec![Value::Int(3)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    assert_eq!(graph.conflicts("feature").len(), 1);
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();

    execute(&mut graph, &mut session, &parse_ok("RESOLVE 4 1 WITH THEIRS")).unwrap();
    assert!(graph.conflicts("feature").is_empty(), "resolution clears the row");
    // MERGE main INTO feature: ours is feature's 3, theirs is main's 2.
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 4, 1), Some(vec![Value::Int(2)]));
    assert!(graph
        .changes_of(head)
        .iter()
        .any(|change| change.table == 4 && change.key == 1 && change.after == Some(vec![Value::Int(2)])));
}

#[test]
fn resolve_ours_keeps_the_target_row() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 4, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "ours",
            vec![Change::update(4, 2, vec![Value::Int(0)], vec![Value::Int(7)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "theirs",
            vec![Change::update(4, 2, vec![Value::Int(0)], vec![Value::Int(8)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();

    execute(&mut graph, &mut session, &parse_ok("RESOLVE 4 2 WITH OURS")).unwrap();
    assert!(graph.conflicts("feature").is_empty());
    // MERGE main INTO feature: ours is feature's 8.
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 4, 2), Some(vec![Value::Int(8)]), "ours stays");
}

#[test]
fn resolve_delete_row_literal_and_unknown_conflict() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 5, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "ours",
            vec![Change::update(5, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "theirs",
            vec![Change::update(5, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();

    let error = execute(&mut graph, &mut session, &parse_ok("RESOLVE 5 9 WITH OURS"))
        .expect_err("no conflict on that row");
    assert!(matches!(error, TxnError::UnknownConflict { table: 5, key: 9 }));

    execute(&mut graph, &mut session, &parse_ok("RESOLVE 5 1 WITH (42)")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 5, 1), Some(vec![Value::Int(42)]));
    assert!(graph.conflicts("feature").is_empty());
}

#[test]
fn checkpoint_commits_on_the_session_branch() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    let before = graph.head("feature").unwrap();
    execute(&mut graph, &mut session, &parse_ok("CHECKPOINT AS 'after bulk load'")).unwrap();
    let after = graph.head("feature").unwrap();
    assert_ne!(before, after);
    let commit = graph.commit(after).unwrap();
    assert_eq!(commit.message, "after bulk load");
    assert_eq!(commit.parents, vec![before]);
    assert_eq!(graph.head("main"), Some(before), "other branches stay put");

    let error = execute(&mut graph, &mut session, &parse_ok("REOPEN BRANCH nope"))
        .expect_err("unknown branch");
    assert!(matches!(error, TxnError::UnknownBranch(_)));
    execute(&mut graph, &mut session, &parse_ok("REOPEN BRANCH feature")).unwrap();
}

#[test]
fn as_of_resolves_commits_and_timestamps() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let base = graph.head("main").unwrap();
    let first = graph.commit_on_at("main", vec![base], "t1", 1_000).unwrap();
    let second = graph.commit_on_at("main", vec![first], "t2", 2_000).unwrap();

    assert_eq!(graph.resolve_as_of("main", "1500").unwrap(), Some(first));
    assert_eq!(graph.resolve_as_of("main", "2500").unwrap(), Some(second));
    assert_eq!(graph.resolve_as_of("main", "500").unwrap(), None);
    assert_eq!(graph.resolve_as_of("main", &second.to_hex()).unwrap(), Some(second));
    assert_eq!(
        graph.resolve_as_of("main", "1970-01-01T00:00:01.500Z").unwrap(),
        Some(first),
        "ISO-8601 UTC timestamps are accepted"
    );
    assert!(matches!(
        graph.resolve_as_of("main", "not-a-time").unwrap_err(),
        TxnError::BadAsOf(_)
    ));
    assert!(
        matches!(
            graph.resolve_as_of("main", "ffffffffffffffff").unwrap_err(),
            TxnError::BadAsOf(_)
        ),
        "an unknown hex id is retried as a timestamp, not accepted"
    );
    assert!(matches!(
        graph.resolve_as_of("nope", "1500").unwrap_err(),
        TxnError::UnknownBranch(_)
    ));
}

#[test]
fn time_travel_clause_is_removed_from_the_query() {
    let parsed = rewrite_time_travel(
        "SELECT a FROM t FOR SYSTEM_TIME AS OF '2026-01-01T00:00:00Z' WHERE k = 1",
    )
    .unwrap()
    .expect("clause");
    assert_eq!(parsed.query, "SELECT a FROM t WHERE k = 1");
    assert_eq!(parsed.as_of, "2026-01-01T00:00:00Z");

    let parsed = rewrite_time_travel("SELECT * FROM t for system_time as of 1700000000000").unwrap().unwrap();
    assert_eq!(parsed.query, "SELECT * FROM t");
    assert_eq!(parsed.as_of, "1700000000000");

    assert!(rewrite_time_travel("SELECT 1").unwrap().is_none());
    assert!(matches!(
        rewrite_time_travel("SELECT * FROM t FOR SYSTEM_TIME").unwrap_err(),
        BranchError::Syntax(_)
    ));
}

#[test]
fn merge_policy_defaults_to_abort() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "ours",
            vec![Change::update(9, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "theirs",
            vec![Change::update(9, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    let before = graph.head("feature").unwrap();
    let error = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature"))
        .expect_err("default policy is abort");
    assert!(matches!(error, TxnError::Conflicts(_)), "{error:?}");
    assert_eq!(graph.head("feature"), Some(before), "nothing was committed");
    assert!(graph.conflicts("feature").is_empty());
}

#[test]
fn per_table_policy_mixes_abort_and_record() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    graph.set_merge_policy("feature", 2, MergePolicy::Abort).unwrap();
    let base = graph.head("main").unwrap();

    let ours = vec![
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)]),
        Change::update(2, 1, vec![Value::Int(0)], vec![Value::Int(1)]),
    ];
    let theirs = vec![
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)]),
        Change::update(2, 1, vec![Value::Int(0)], vec![Value::Int(2)]),
    ];
    graph.commit_changes_on("main", vec![base], "ours", ours).unwrap();
    graph
        .commit_changes_on("feature", vec![graph.head("feature").unwrap()], "theirs", theirs)
        .unwrap();

    let before = graph.head("feature").unwrap();
    let error = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature"))
        .expect_err("the abort table fails the whole merge");
    assert!(matches!(error, TxnError::Conflicts(_)), "{error:?}");
    assert_eq!(graph.head("feature"), Some(before));
    assert!(graph.conflicts("feature").is_empty(), "no partial recording");

    // Flip the strict table: the same merge now records both conflicts.
    graph.set_merge_policy("feature", 2, MergePolicy::Record).unwrap();
    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature"))
        .expect("both tables record now");
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH (2 conflicts)".to_string(),
            affected: 2
        }
    );
    assert_eq!(graph.conflicts("feature").len(), 2);
}

#[test]
fn set_merge_policy_parses_and_applies() {
    assert_eq!(
        parse_ok("SET MERGE POLICY 3 RECORD"),
        BranchStatement::SetMergePolicy {
            table: 3,
            policy: MergePolicy::Record,
        }
    );
    assert_eq!(
        parse_ok("set merge policy 4 abort"),
        BranchStatement::SetMergePolicy {
            table: 4,
            policy: MergePolicy::Abort,
        }
    );
    assert!(matches!(
        parse("SET MERGE POLICY 3 MAYBE").unwrap_err(),
        BranchError::Syntax(_)
    ));

    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 3 RECORD")).unwrap();
    assert_eq!(graph.merge_policy("feature", 3), MergePolicy::Record);
    assert_eq!(
        graph.merge_policy("feature", 4),
        MergePolicy::Abort,
        "unset tables stay strict"
    );
    assert_eq!(
        graph.merge_policy("main", 3),
        MergePolicy::Abort,
        "policies are branch-scoped catalog entries"
    );
}

#[test]
fn merge_policy_is_a_versioned_catalog_commit() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    let before = graph.head("feature").unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 2 RECORD")).unwrap();
    let after = graph.head("feature").unwrap();
    assert_ne!(before, after);
    let commit = graph.commit(after).unwrap();
    assert_eq!(commit.parents, vec![before]);
    assert_eq!(
        commit.catalog,
        vec![dendro_ir::txn::CatalogChange::SetMergePolicy {
            table: 2,
            policy: MergePolicy::Record,
        }]
    );
    assert_eq!(graph.merge_policy("feature", 2), MergePolicy::Record);
}

#[test]
fn catalog_snapshot_roundtrips_through_serde() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 7 RECORD")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 8 ABORT")).unwrap();
    execute(
        &mut graph,
        &mut session,
        &parse_ok("SET CATALOG CONFLICT POLICY RECORD"),
    )
    .unwrap();

    let snapshot = graph.catalog_at("feature");
    assert_eq!(snapshot.get(7), MergePolicy::Record);
    assert_eq!(snapshot.raw(7), Some(MergePolicy::Record));
    assert_eq!(
        snapshot.raw(8),
        Some(MergePolicy::Abort),
        "an explicit Abort is a stored value"
    );
    assert_eq!(snapshot.raw(9), None, "unset tables stay unset");
    assert_eq!(snapshot.conflict_policy(), MergePolicy::Record);
    assert_eq!(snapshot.conflict_policy_raw(), Some(MergePolicy::Record));
    let json = serde_json::to_string(&snapshot).expect("serialize catalog");
    let restored: dendro_ir::meta::MergePolicyCatalog =
        serde_json::from_str(&json).expect("deserialize catalog");

    let mut fresh = CommitGraph::new();
    fresh.install_catalog(restored);
    assert_eq!(fresh.merge_policy("feature", 7), MergePolicy::Record);
    assert_eq!(fresh.merge_policy("feature", 8), MergePolicy::Abort);
    assert_eq!(
        fresh.catalog_conflict_policy("feature"),
        MergePolicy::Record,
        "the catalog conflict policy round-trips too"
    );
    assert_eq!(fresh.catalog_at("feature").raw(8), Some(MergePolicy::Abort));
    assert_eq!(fresh.catalog_at("feature").raw(9), None);
    assert_eq!(fresh.merge_policy("feature", 9), MergePolicy::Abort, "default");
}


#[test]
fn catalog_changes_transfer_on_merge() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![root],
            "main row",
            vec![Change::update(9, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(
        graph.merge_policy("main", 1),
        MergePolicy::Record,
        "the source branch's catalog change rides the merge"
    );
    let head = graph.head("main").unwrap();
    assert!(graph
        .commit(head)
        .unwrap()
        .catalog
        .contains(&dendro_ir::txn::CatalogChange::SetMergePolicy {
            table: 1,
            policy: MergePolicy::Record,
        }));
}

#[test]
fn same_catalog_change_converges() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();

    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main"))
        .expect("identical catalog entries converge");
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH".to_string(),
            affected: 0
        }
    );
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::Record);
    let head = graph.head("main").unwrap();
    assert_eq!(graph.commit(head).unwrap().catalog.len(), 1);
}

#[test]
fn catalog_conflict_records_under_record_and_resolves() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();

    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main"))
        .expect("Record policy records the catalog conflict");
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH (1 catalog conflicts)".to_string(),
            affected: 1
        }
    );
    let conflicts = graph.catalog_conflicts("main");
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].table, Some(1));
    assert_eq!(conflicts[0].base, None);
    assert_eq!(conflicts[0].ours, Some(MergePolicy::Record));
    assert_eq!(conflicts[0].theirs, Some(MergePolicy::LastWriterWins));
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::Record, "ours stays");

    let BranchOutcome::CatalogConflicts(rows) =
        execute(&mut graph, &mut session, &parse_ok("SHOW CATALOG CONFLICTS")).unwrap()
    else {
        panic!("show catalog conflicts returns rows");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].table, Some(1));
    assert_eq!(rows[0].theirs, "LastWriterWins");

    execute(&mut graph, &mut session, &parse_ok("RESOLVE CATALOG 1 WITH THEIRS")).unwrap();
    assert!(graph.catalog_conflicts("main").is_empty());
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::LastWriterWins);
}

#[test]
fn catalog_change_from_the_source_applies_when_only_it_changed() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![root],
            "diverge",
            vec![Change::insert(9, 1, vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(
        graph.merge_policy("main", 1),
        MergePolicy::LastWriterWins,
        "one-sided catalog change applies without a conflict"
    );
    assert!(graph.catalog_conflicts("main").is_empty());
}

#[test]
fn last_writer_wins_resolves_row_conflicts() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on_at(
            "main",
            vec![root],
            "older",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
            100,
        )
        .unwrap();
    graph
        .commit_changes_on_at(
            "feature",
            vec![root],
            "newer",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
            200,
        )
        .unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();

    // Merge into feature: feature's change is newer, so ours wins.
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    assert!(graph.conflicts("feature").is_empty(), "LWW records no conflict");
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 1, 1), Some(vec![Value::Int(2)]));

    // Merge the other way with the same policy: main's older value loses.
    graph
        .set_merge_policy("main", 1, MergePolicy::LastWriterWins)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    let head = graph.head("main").unwrap();
    assert_eq!(
        graph.row_at(head, 1, 1),
        Some(vec![Value::Int(2)]),
        "newer feature value wins on main too"
    );
    assert!(graph.conflicts("main").is_empty());
}

#[test]
fn set_merge_policy_accepts_lww() {
    assert_eq!(
        parse_ok("SET MERGE POLICY 3 LWW"),
        BranchStatement::SetMergePolicy {
            table: 3,
            policy: MergePolicy::LastWriterWins,
        }
    );
}


#[test]
fn lww_falls_back_to_commit_id_when_timestamps_are_missing_or_tied() {
    // With no timestamp (0) or identical timestamps, LAST_WRITER_WINS must
    // still be deterministic: the larger commit id wins.  Run both cases so
    // the degradation is covered explicitly.
    for at_ms in [0u64, 100u64] {
        let mut graph = CommitGraph::new();
        let mut session = session("main");
        execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
        let root = graph.head("main").unwrap();
        let main_commit = graph
            .commit_changes_on_at(
                "main",
                vec![root],
                "main side",
                vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
                at_ms,
            )
            .unwrap();
        let feature_commit = graph
            .commit_changes_on_at(
                "feature",
                vec![root],
                "feature side",
                vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
                at_ms,
            )
            .unwrap();
        assert_eq!(
            graph.commit(main_commit).unwrap().at_ms,
            at_ms,
            "precondition: timestamps are missing or tied"
        );
        graph
            .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
            .unwrap();

        execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
        assert!(graph.conflicts("feature").is_empty());

        let expected = if feature_commit > main_commit { 2 } else { 1 };
        let head = graph.head("feature").unwrap();
        assert_eq!(
            graph.row_at(head, 1, 1),
            Some(vec![Value::Int(expected)]),
            "at_ms={at_ms}: the larger commit id must win"
        );
        assert_eq!(
            graph.merge_policy("feature", 1),
            MergePolicy::LastWriterWins,
            "policy is still the one configured"
        );
    }
}


/// Commit the same change until its commit id satisfies the predicate.  Used to
/// set up cases where the timestamp ordering and the id tie-break disagree.
fn commit_with_id_where(
    graph: &mut CommitGraph,
    branch: &str,
    mut head: CommitId,
    at_ms: u64,
    change: Change,
    accept: impl Fn(CommitId) -> bool,
) -> CommitId {
    for attempt in 0..512 {
        let id = graph
            .commit_changes_on_at(
                branch,
                vec![head],
                format!("{branch}-{at_ms}-{attempt}"),
                vec![change.clone()],
                at_ms,
            )
            .unwrap();
        head = id;
        if accept(id) {
            return id;
        }
    }
    panic!("could not find a commit id satisfying the precondition");
}

#[test]
fn lww_prefers_the_newer_timestamp_even_with_a_smaller_commit_id() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    let main_commit = graph
        .commit_changes_on_at(
            "main",
            vec![root],
            "older main",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
            100,
        )
        .unwrap();
    // Feature is newer in time but must have the smaller id, so an id-only
    // comparison would pick the wrong side.
    let feature_commit = commit_with_id_where(
        &mut graph,
        "feature",
        root,
        200,
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)]),
        |id| id < main_commit,
    );
    assert!(feature_commit < main_commit, "precondition: id order is reversed");
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(
        graph.row_at(head, 1, 1),
        Some(vec![Value::Int(2)]),
        "the later timestamp wins despite the smaller id"
    );
    assert!(graph.conflicts("feature").is_empty());
}

#[test]
fn lww_prefers_the_newer_timestamp_even_with_a_larger_commit_id() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    let main_commit = graph
        .commit_changes_on_at(
            "main",
            vec![root],
            "newer main",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
            300,
        )
        .unwrap();
    // Ours (feature) is older but has the larger id: theirs (main) must win.
    let feature_commit = commit_with_id_where(
        &mut graph,
        "feature",
        root,
        100,
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)]),
        |id| id > main_commit,
    );
    assert!(feature_commit > main_commit, "precondition: id order favors ours");
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(
        graph.row_at(head, 1, 1),
        Some(vec![Value::Int(1)]),
        "the newer timestamp wins even though ours has the larger id"
    );
    assert!(graph.conflicts("feature").is_empty());
}


// ---------------------------------------------------------------------------
// Coverage matrix gaps: write modes, RESOLVE variants, catalog edge cases.
// ---------------------------------------------------------------------------

#[test]
fn checked_merge_aborts_even_when_the_table_records_conflicts() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "ours",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "theirs",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();

    let before = graph.head("feature").unwrap();
    let other = graph.head("main").unwrap();
    let txn = graph.begin_write("feature").unwrap();
    let error = graph
        .merge_write_checked(&txn, other, "merge")
        .expect_err("checked mode ignores the Record policy");
    assert!(matches!(error, TxnError::Conflicts(_)), "{error:?}");
    assert_eq!(graph.head("feature"), Some(before));
}

#[test]
fn recorded_merge_ignores_the_abort_policy() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "ours",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "theirs",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();

    let other = graph.head("main").unwrap();
    let txn = graph.begin_write("feature").unwrap();
    let outcome = graph
        .merge_write_recorded(&txn, other, "merge")
        .expect("recorded mode ignores Abort");
    assert_eq!(outcome.conflicts.len(), 1);
}

#[test]
fn resolve_theirs_can_delete_the_row() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on("main", vec![base], "delete", vec![Change::delete(1, 1, vec![Value::Int(0)])])
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "update",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();

    execute(&mut graph, &mut session, &parse_ok("RESOLVE 1 1 WITH THEIRS")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 1, 1), None, "theirs deleted the row");
    assert!(graph.conflicts("feature").is_empty());
}

#[test]
fn resolve_delete_choice_removes_the_row() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "ours",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "theirs",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();

    execute(&mut graph, &mut session, &parse_ok("RESOLVE 1 1 WITH DELETE")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 1, 1), None);
    assert!(graph.conflicts("feature").is_empty());
}

#[test]
fn resolving_one_conflict_leaves_the_others_active() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    let ours = vec![
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)]),
        Change::update(1, 2, vec![Value::Int(0)], vec![Value::Int(1)]),
    ];
    let theirs = vec![
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)]),
        Change::update(1, 2, vec![Value::Int(0)], vec![Value::Int(2)]),
    ];
    graph.commit_changes_on("main", vec![base], "ours", ours).unwrap();
    graph
        .commit_changes_on("feature", vec![graph.head("feature").unwrap()], "theirs", theirs)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    assert_eq!(graph.conflicts("feature").len(), 2);

    execute(&mut graph, &mut session, &parse_ok("RESOLVE 1 1 WITH OURS")).unwrap();
    let remaining = graph.conflicts("feature");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].key, 2);

    // MERGE main INTO feature: theirs is main's value 1.
    execute(&mut graph, &mut session, &parse_ok("RESOLVE 1 2 WITH THEIRS")).unwrap();
    assert!(graph.conflicts("feature").is_empty());
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 1, 2), Some(vec![Value::Int(1)]));
}

#[test]
fn catalog_keeps_ours_when_only_we_changed_the_policy() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![root],
            "feature row",
            vec![Change::update(9, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::Record);
    assert!(graph.conflicts("main").is_empty());
}

#[test]
fn catalog_merges_disjoint_tables_from_both_sides() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .set_merge_policy("feature", 2, MergePolicy::LastWriterWins)
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::Record);
    assert_eq!(graph.merge_policy("main", 2), MergePolicy::LastWriterWins);
    assert!(graph.conflicts("main").is_empty());
}

#[test]
fn installed_base_catalog_composes_with_branch_deltas() {
    use dendro_ir::meta::MergePolicyCatalog;

    let mut base = MergePolicyCatalog::new();
    base.set(1, MergePolicy::Record);
    let mut graph = CommitGraph::new();
    graph.install_catalog(base);
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph
        .set_merge_policy("feature", 2, MergePolicy::LastWriterWins)
        .unwrap();

    let catalog = graph.catalog_at("feature");
    assert_eq!(catalog.get(1), MergePolicy::Record, "installed base entry");
    assert_eq!(catalog.get(2), MergePolicy::LastWriterWins, "branch delta");
}

#[test]
fn recorded_merge_runs_the_invariant_check() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on("main", vec![root], "ours", vec![Change::insert(1, 1, vec![Value::Int(1)])])
        .unwrap();
    graph
        .commit_changes_on("feature", vec![root], "theirs", vec![Change::insert(2, 1, vec![Value::Int(1)])])
        .unwrap();

    let before = graph.head("feature").unwrap();
    let other = graph.head("main").unwrap();
    let txn = graph.begin_write("feature").unwrap();
    let check = |_graph: &CommitGraph, _merged: &[Change]| -> Result<(), TxnError> {
        Err(TxnError::InvariantViolation("rejected by test".to_string()))
    };
    let error = graph
        .merge_write_recorded_with(&txn, other, "merge", &check)
        .expect_err("recorded merges still run the validator");
    assert!(matches!(error, TxnError::InvariantViolation(_)), "{error:?}");
    assert_eq!(graph.head("feature"), Some(before));
}


#[test]
fn merged_policy_changes_later_merge_behavior() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![root],
            "main row",
            vec![Change::update(9, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::Record);

    // A later conflicting merge from another branch must now record, not abort.
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH other")).unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![graph.head("main").unwrap()],
            "main 1",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "other",
            vec![graph.head("other").unwrap()],
            "other 1",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH other INTO main"))
        .expect("the transferred Record policy applies to later merges");
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH (1 conflicts)".to_string(),
            affected: 1
        }
    );
}


#[test]
fn lww_resolves_delete_versus_update() {
    // Newer side deletes: the row must be gone.
    let mut graph = CommitGraph::new();
    let mut first = session("main");
    execute(&mut graph, &mut first, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on_at(
            "main",
            vec![root],
            "update",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
            100,
        )
        .unwrap();
    graph
        .commit_changes_on_at(
            "feature",
            vec![root],
            "delete",
            vec![Change::delete(1, 1, vec![Value::Int(0)])],
            200,
        )
        .unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    execute(&mut graph, &mut first, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 1, 1), None, "the newer delete wins");
    assert!(graph.conflicts("feature").is_empty());

    // Newer side updates over an older delete: the row must exist.
    let mut graph = CommitGraph::new();
    let mut context = session("main");
    execute(&mut graph, &mut context, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on_at(
            "main",
            vec![root],
            "delete",
            vec![Change::delete(2, 1, vec![Value::Int(0)])],
            100,
        )
        .unwrap();
    graph
        .commit_changes_on_at(
            "feature",
            vec![root],
            "update",
            vec![Change::update(2, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
            200,
        )
        .unwrap();
    graph
        .set_merge_policy("feature", 2, MergePolicy::LastWriterWins)
        .unwrap();
    execute(&mut graph, &mut context, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 2, 1), Some(vec![Value::Int(2)]));
    assert!(graph.conflicts("feature").is_empty());
}

#[test]
fn show_conflicts_includes_the_base_image() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    let root = graph.create_branch("main", None).unwrap();
    let seeded = graph
        .commit_changes_on("main", vec![root], "seed", vec![Change::insert(2, 5, vec![Value::Int(5)])])
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 2, MergePolicy::Record).unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![seeded],
            "main update",
            vec![Change::update(2, 5, vec![Value::Int(5)], vec![Value::Int(6)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "feature update",
            vec![Change::update(2, 5, vec![Value::Int(5)], vec![Value::Int(7)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();

    let BranchOutcome::Conflicts(rows) = execute(&mut graph, &mut session, &parse_ok("SHOW CONFLICTS"))
        .unwrap()
    else {
        panic!("show conflicts returns rows");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].base.as_deref(), Some("[Int(5)]"));
    assert_eq!(rows[0].ours.as_deref(), Some("[Int(7)]"));
    assert_eq!(rows[0].theirs.as_deref(), Some("[Int(6)]"));
}


#[test]
fn catalog_lww_picks_the_newer_policy_change() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let main_change = graph
        .set_merge_policy("main", 1, MergePolicy::Record)
        .unwrap();
    let feature_change = graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_catalog_conflict_policy("feature", MergePolicy::LastWriterWins)
        .unwrap();
    // The target (feature) uses LWW for catalog conflicts, so the newer policy wins.
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    assert!(graph.catalog_conflicts("feature").is_empty());

    let expected = if feature_change > main_change {
        MergePolicy::LastWriterWins
    } else {
        MergePolicy::Record
    };
    assert_eq!(graph.merge_policy("feature", 1), expected);
}

#[test]
fn catalog_resolve_can_set_an_explicit_policy() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.catalog_conflicts("main").len(), 1);

    execute(&mut graph, &mut session, &parse_ok("RESOLVE CATALOG 1 WITH ABORT")).unwrap();
    assert!(graph.catalog_conflicts("main").is_empty());
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::Abort);

    let error = execute(&mut graph, &mut session, &parse_ok("RESOLVE CATALOG 1 WITH THEIRS"))
        .expect_err("already resolved");
    assert!(matches!(error, TxnError::UnknownCatalogConflict { table: Some(1) }));
}

#[test]
fn lww_resolves_insert_versus_insert_and_delete() {
    // insert vs insert on a fresh key: the newer row wins.
    let mut graph = CommitGraph::new();
    let mut first = session("main");
    execute(&mut graph, &mut first, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on_at(
            "main",
            vec![root],
            "older insert",
            vec![Change::insert(1, 42, vec![Value::Int(1)])],
            100,
        )
        .unwrap();
    graph
        .commit_changes_on_at(
            "feature",
            vec![root],
            "newer insert",
            vec![Change::insert(1, 42, vec![Value::Int(2)])],
            200,
        )
        .unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    execute(&mut graph, &mut first, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 1, 42), Some(vec![Value::Int(2)]));
    assert!(graph.conflicts("feature").is_empty());

    // insert vs delete on a fresh key: the newer delete wins.
    let mut graph = CommitGraph::new();
    let mut context = session("main");
    execute(&mut graph, &mut context, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on_at(
            "main",
            vec![root],
            "older insert",
            vec![Change::insert(2, 7, vec![Value::Int(1)])],
            100,
        )
        .unwrap();
    graph
        .commit_changes_on_at(
            "feature",
            vec![root],
            "newer delete",
            vec![Change::delete(2, 7, vec![Value::Int(0)])],
            200,
        )
        .unwrap();
    graph
        .set_merge_policy("feature", 2, MergePolicy::LastWriterWins)
        .unwrap();
    execute(&mut graph, &mut context, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 2, 7), None);
    assert!(graph.conflicts("feature").is_empty());
}

#[test]
fn a_resolved_conflict_can_conflict_again() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![base],
            "main",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "feature",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("RESOLVE 1 1 WITH OURS")).unwrap();
    assert!(graph.conflicts("feature").is_empty());

    // A second branch changes the same row from the post-merge head.
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH other")).unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "feature again",
            vec![Change::update(1, 1, vec![Value::Int(2)], vec![Value::Int(3)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "other",
            vec![graph.head("other").unwrap()],
            "other",
            vec![Change::update(1, 1, vec![Value::Int(2)], vec![Value::Int(4)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH other INTO feature")).unwrap();
    let conflicts = graph.conflicts("feature");
    assert_eq!(conflicts.len(), 1, "the new divergence is a fresh conflict");
    assert_eq!(conflicts[0].ours, Some(vec![Value::Int(3)]));
    assert_eq!(conflicts[0].theirs, Some(vec![Value::Int(4)]));
}

#[test]
fn show_conflicts_is_ordered_by_table_and_key() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    graph.set_merge_policy("feature", 2, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    let ours = vec![
        Change::update(2, 5, vec![Value::Int(0)], vec![Value::Int(1)]),
        Change::update(1, 9, vec![Value::Int(0)], vec![Value::Int(1)]),
        Change::update(2, 1, vec![Value::Int(0)], vec![Value::Int(1)]),
    ];
    let theirs = vec![
        Change::update(2, 5, vec![Value::Int(0)], vec![Value::Int(2)]),
        Change::update(1, 9, vec![Value::Int(0)], vec![Value::Int(2)]),
        Change::update(2, 1, vec![Value::Int(0)], vec![Value::Int(2)]),
    ];
    graph.commit_changes_on("main", vec![base], "ours", ours).unwrap();
    graph
        .commit_changes_on("feature", vec![graph.head("feature").unwrap()], "theirs", theirs)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();

    let BranchOutcome::Conflicts(rows) =
        execute(&mut graph, &mut session, &parse_ok("SHOW CONFLICTS")).unwrap()
    else {
        panic!("show conflicts returns rows");
    };
    let keys: Vec<(u32, i64)> = rows.iter().map(|row| (row.table, row.key)).collect();
    assert_eq!(keys, vec![(1, 9), (2, 1), (2, 5)]);
}

#[test]
fn as_of_reads_pre_merge_rows_and_policies() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    let main_old = graph
        .commit_changes_on(
            "main",
            vec![root],
            "old value",
            vec![Change::insert(1, 1, vec![Value::Int(10)])],
        )
        .unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![main_old],
            "new value",
            vec![Change::update(1, 1, vec![Value::Int(10)], vec![Value::Int(20)])],
        )
        .unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();

    // Snapshot before the merge: old row, default policy.
    assert_eq!(graph.row_at(main_old, 1, 1), Some(vec![Value::Int(10)]));
    assert_eq!(
        graph.catalog_at_commit(main_old).get(1),
        MergePolicy::Abort
    );

    // Diverged heads are needed for a real merge; add a feature-side change.
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "feature value",
            vec![Change::insert(1, 2, vec![Value::Int(30)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(
        graph.merge_policy("main", 1),
        MergePolicy::Record,
        "the policy arrives with the merge"
    );
    let head = graph.head("main").unwrap();
    assert_eq!(graph.row_at(head, 1, 1), Some(vec![Value::Int(20)]));
    assert_eq!(graph.row_at(head, 1, 2), Some(vec![Value::Int(30)]));
    // The pre-merge snapshot is unchanged and still reachable.
    assert_eq!(graph.row_at(main_old, 1, 1), Some(vec![Value::Int(10)]));
    assert_eq!(
        graph.catalog_at_commit(main_old).get(1),
        MergePolicy::Abort
    );
}


#[test]
fn catalog_conflict_aborts_under_the_default_abort_policy() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();

    let before = graph.head("main").unwrap();
    let error = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main"))
        .expect_err("default catalog conflict policy is Abort");
    match error {
        TxnError::CatalogConflicts(conflicts) => {
            assert_eq!(conflicts.len(), 1);
            assert_eq!(conflicts[0].base, None);
            assert_eq!(conflicts[0].ours, Some(MergePolicy::Record));
            assert_eq!(conflicts[0].theirs, Some(MergePolicy::LastWriterWins));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(graph.head("main"), Some(before));
    assert!(graph.catalog_conflicts("main").is_empty());
}

#[test]
fn batch_resolve_catalog_clears_several_tables_in_one_commit() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph.set_merge_policy("main", 2, MergePolicy::Record).unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_merge_policy("feature", 2, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    let outcome = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main"))
        .expect("both conflicts are recorded");
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "MERGE BRANCH (2 catalog conflicts)".to_string(),
            affected: 2
        }
    );

    let outcome = execute(
        &mut graph,
        &mut session,
        &parse_ok("RESOLVE CATALOG 1,2 WITH THEIRS"),
    )
    .expect("batch resolve");
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "RESOLVE CATALOG".to_string(),
            affected: 2
        }
    );
    assert!(graph.catalog_conflicts("main").is_empty());
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::LastWriterWins);
    assert_eq!(graph.merge_policy("main", 2), MergePolicy::LastWriterWins);
}

#[test]
fn show_catalog_history_lists_changes_in_order() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 1 RECORD")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 2 LWW")).unwrap();
    execute(
        &mut graph,
        &mut session,
        &parse_ok("SET CATALOG CONFLICT POLICY RECORD"),
    )
    .unwrap();

    let BranchOutcome::CatalogHistory(rows) =
        execute(&mut graph, &mut session, &parse_ok("SHOW CATALOG HISTORY")).unwrap()
    else {
        panic!("show catalog history returns rows");
    };
    assert_eq!(rows.len(), 3);
    let tables: Vec<Option<u32>> = rows.iter().map(|row| row.table).collect();
    assert_eq!(tables, vec![Some(1), Some(2), None]);
    let policies: Vec<String> = rows
        .iter()
        .map(|row| row.policy.clone().unwrap_or_else(|| "unset".to_string()))
        .collect();
    assert_eq!(policies, vec!["Record", "LastWriterWins", "Record"]);
    assert!(rows.iter().all(|row| row.commit.len() == 16));
    assert!(rows.iter().all(|row| row.at_ms == 0));
}


#[test]
fn global_conflict_policy_transfers_from_the_source() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph
        .commit_changes_on("main", vec![root], "diverge", vec![Change::insert(9, 1, vec![Value::Int(1)])])
        .unwrap();
    graph
        .set_catalog_conflict_policy("feature", MergePolicy::Record)
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(
        graph.catalog_conflict_policy("main"),
        MergePolicy::Record,
        "one-sided global policy change applies"
    );
    assert!(graph.catalog_conflicts("main").is_empty());
}

#[test]
fn global_conflict_policy_same_change_converges() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    graph
        .set_catalog_conflict_policy("feature", MergePolicy::Record)
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.catalog_conflict_policy("main"), MergePolicy::Record);
    assert!(graph.catalog_conflicts("main").is_empty());
}

#[test]
fn global_conflict_policy_conflict_records_and_resolves() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    graph
        .set_catalog_conflict_policy("feature", MergePolicy::LastWriterWins)
        .unwrap();

    // Target's pre-merge policy is Record, so the global conflict is recorded.
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    let conflicts = graph.catalog_conflicts("main");
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].table, None, "global policy entry");
    assert_eq!(conflicts[0].base, None);
    assert_eq!(conflicts[0].ours, Some(MergePolicy::Record));
    assert_eq!(conflicts[0].theirs, Some(MergePolicy::LastWriterWins));

    let BranchOutcome::CatalogConflicts(rows) =
        execute(&mut graph, &mut session, &parse_ok("SHOW CATALOG CONFLICTS")).unwrap()
    else {
        panic!("show catalog conflicts returns rows");
    };
    assert_eq!(rows[0].table, None);
    assert_eq!(rows[0].theirs, "LastWriterWins");

    execute(&mut graph, &mut session, &parse_ok("RESOLVE CATALOG POLICY WITH THEIRS")).unwrap();
    assert!(graph.catalog_conflicts("main").is_empty());
    assert_eq!(
        graph.catalog_conflict_policy("main"),
        MergePolicy::LastWriterWins
    );
}

#[test]
fn global_conflict_policy_lww_picks_the_newer_change() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let main_change = graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    let feature_change = graph
        .set_catalog_conflict_policy("feature", MergePolicy::LastWriterWins)
        .unwrap();
    // Target is LWW, so both policy changes compete and the newer one wins.
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    assert!(graph.catalog_conflicts("feature").is_empty());
    let expected = if feature_change > main_change {
        MergePolicy::LastWriterWins
    } else {
        MergePolicy::Record
    };
    assert_eq!(graph.catalog_conflict_policy("feature"), expected);
}

#[test]
fn batch_resolve_catalog_can_include_the_global_policy() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    graph
        .set_catalog_conflict_policy("feature", MergePolicy::LastWriterWins)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.catalog_conflicts("main").len(), 2, "table + global");

    execute(
        &mut graph,
        &mut session,
        &parse_ok("RESOLVE CATALOG POLICY,1 WITH THEIRS"),
    )
    .unwrap();
    assert!(graph.catalog_conflicts("main").is_empty());
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::LastWriterWins);
    assert_eq!(
        graph.catalog_conflict_policy("main"),
        MergePolicy::LastWriterWins
    );
}


#[test]
fn explicit_abort_is_a_catalog_change_and_can_conflict() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    // Unset is the default Abort; setting Abort explicitly is still a change.
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 1 ABORT")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();

    let before = graph.head("main").unwrap();
    let error = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main"))
        .expect_err("explicit Abort vs Record is a catalog conflict");
    match error {
        TxnError::CatalogConflicts(conflicts) => {
            assert_eq!(conflicts.len(), 1);
            assert_eq!(conflicts[0].table, Some(1));
            assert_eq!(conflicts[0].base, None);
            assert_eq!(conflicts[0].ours, Some(MergePolicy::Abort));
            assert_eq!(conflicts[0].theirs, Some(MergePolicy::Record));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert_eq!(graph.head("main"), Some(before));
}

#[test]
fn explicit_abort_global_policy_aborts_the_merge() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(
        &mut graph,
        &mut session,
        &parse_ok("SET CATALOG CONFLICT POLICY ABORT"),
    )
    .unwrap();
    graph
        .set_catalog_conflict_policy("feature", MergePolicy::Record)
        .unwrap();

    let error = execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main"))
        .expect_err("explicit Abort arbitrates the global conflict");
    match error {
        TxnError::CatalogConflicts(conflicts) => {
            assert_eq!(conflicts[0].table, None);
            assert_eq!(conflicts[0].ours, Some(MergePolicy::Abort));
            assert_eq!(conflicts[0].theirs, Some(MergePolicy::Record));
        }
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(graph.catalog_conflicts("main").is_empty());
}

#[test]
fn unset_and_explicit_abort_are_distinct_states() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 2 ABORT")).unwrap();
    let _ = root;
    let catalog = graph.catalog_at("main");
    assert_eq!(catalog.raw(2), Some(MergePolicy::Abort), "explicit entry");
    assert_eq!(catalog.raw(3), None, "never set");
    assert_eq!(catalog.get(2), MergePolicy::Abort);
    assert_eq!(catalog.get(3), MergePolicy::Abort);

    // Only theirs changes: an unset entry on the target takes theirs.
    graph
        .set_merge_policy("feature", 3, MergePolicy::Record)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.merge_policy("main", 3), MergePolicy::Record);
}


#[test]
fn clear_merge_policy_restores_unset() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET MERGE POLICY 1 RECORD")).unwrap();
    assert_eq!(graph.catalog_at("feature").raw(1), Some(MergePolicy::Record));
    execute(&mut graph, &mut session, &parse_ok("CLEAR MERGE POLICY 1")).unwrap();
    assert_eq!(graph.catalog_at("feature").raw(1), None);
    assert_eq!(graph.merge_policy("feature", 1), MergePolicy::Abort);

    let BranchOutcome::CatalogHistory(rows) =
        execute(&mut graph, &mut session, &parse_ok("SHOW CATALOG HISTORY")).unwrap()
    else {
        panic!("history rows");
    };
    assert_eq!(rows.last().unwrap().policy, None, "clear is recorded");
}

#[test]
fn clear_transfers_when_the_base_had_an_explicit_policy() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    let root = graph.create_branch("main", None).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph
        .commit_changes_on("main", vec![base], "diverge", vec![Change::insert(9, 1, vec![Value::Int(1)])])
        .unwrap();
    graph.clear_merge_policy("feature", 1).unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(
        graph.catalog_at("main").raw(1),
        None,
        "the merge carried the clear"
    );
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::Abort);
    let _ = root;
}

#[test]
fn clear_catalog_conflict_policy_restores_default() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("SET CATALOG CONFLICT POLICY RECORD")).unwrap();
    assert_eq!(
        graph.catalog_at("feature").conflict_policy_raw(),
        Some(MergePolicy::Record)
    );
    execute(&mut graph, &mut session, &parse_ok("CLEAR CATALOG CONFLICT POLICY")).unwrap();
    assert_eq!(graph.catalog_at("feature").conflict_policy_raw(), None);
    assert_eq!(graph.catalog_conflict_policy("feature"), MergePolicy::Abort);
}

#[test]
fn resolve_catalog_with_clear_restores_unset() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.catalog_conflicts("main").len(), 1);

    execute(&mut graph, &mut session, &parse_ok("RESOLVE CATALOG 1 WITH CLEAR")).unwrap();
    assert!(graph.catalog_conflicts("main").is_empty());
    assert_eq!(graph.catalog_at("main").raw(1), None);
}

#[test]
fn catalog_history_filters_by_time() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    graph.set_merge_policy_at("feature", 1, MergePolicy::Record, 100).unwrap();
    graph
        .set_merge_policy_at("feature", 2, MergePolicy::LastWriterWins, 200)
        .unwrap();
    graph
        .set_catalog_conflict_policy_at("feature", MergePolicy::Record, 300)
        .unwrap();

    let mut history = |sql: &str| -> Vec<Option<u32>> {
        let BranchOutcome::CatalogHistory(rows) =
            execute(&mut graph, &mut session, &parse_ok(sql)).unwrap()
        else {
            panic!("history rows");
        };
        rows.into_iter().map(|row| row.table).collect()
    };
    assert_eq!(
        history("SHOW CATALOG HISTORY SINCE 150 UNTIL 250"),
        vec![Some(2)]
    );
    assert_eq!(history("SHOW CATALOG HISTORY SINCE 250"), vec![None]);
    assert_eq!(history("SHOW CATALOG HISTORY UNTIL 150"), vec![Some(1)]);
    assert_eq!(history("SHOW CATALOG HISTORY"), vec![Some(1), Some(2), None]);
}

#[test]
fn resolve_all_clears_rows_and_catalog_together() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    let root = graph.head("main").unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    graph
        .commit_changes_on(
            "main",
            vec![graph.head("main").unwrap()],
            "main row",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])],
        )
        .unwrap();
    let _ = root;
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_catalog_conflict_policy("feature", MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "feature row",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.conflicts("main").len(), 1);
    assert_eq!(graph.catalog_conflicts("main").len(), 2);

    let outcome = execute(&mut graph, &mut session, &parse_ok("RESOLVE ALL WITH THEIRS")).unwrap();
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "RESOLVE ALL".to_string(),
            affected: 3
        }
    );
    assert!(graph.conflicts("main").is_empty());
    assert!(graph.catalog_conflicts("main").is_empty());
    let head = graph.head("main").unwrap();
    assert_eq!(graph.row_at(head, 1, 1), Some(vec![Value::Int(2)]));
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::LastWriterWins);
    assert_eq!(
        graph.catalog_conflict_policy("main"),
        MergePolicy::LastWriterWins
    );
}


#[test]
fn resolve_all_with_a_row_literal_writes_every_conflicting_row() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    let base = graph.head("main").unwrap();
    let ours = vec![
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)]),
        Change::update(1, 2, vec![Value::Int(0)], vec![Value::Int(1)]),
    ];
    let theirs = vec![
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)]),
        Change::update(1, 2, vec![Value::Int(0)], vec![Value::Int(2)]),
    ];
    graph.commit_changes_on("main", vec![base], "ours", ours).unwrap();
    graph
        .set_merge_policy("feature", 1, MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .set_catalog_conflict_policy("feature", MergePolicy::LastWriterWins)
        .unwrap();
    graph
        .commit_changes_on("feature", vec![graph.head("feature").unwrap()], "theirs", theirs)
        .unwrap();

    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.conflicts("main").len(), 2);
    let catalog_before = graph.catalog_conflicts("main").len();
    assert!(catalog_before > 0);

    let outcome = execute(
        &mut graph,
        &mut session,
        &parse_ok("RESOLVE ALL WITH (42)"),
    )
    .unwrap();
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "RESOLVE ALL".to_string(),
            affected: 2
        }
    );
    assert!(graph.conflicts("main").is_empty());
    let head = graph.head("main").unwrap();
    for key in [1, 2] {
        assert_eq!(
            graph.row_at(head, 1, key),
            Some(vec![Value::Int(42)])
        );
    }
    assert_eq!(
        graph.catalog_conflicts("main").len(),
        catalog_before,
        "a row literal does not settle catalog conflicts"
    );
}

#[test]
fn resolve_all_literal_inserts_when_ours_deleted_the_row() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on("main", vec![base], "delete", vec![Change::delete(1, 1, vec![Value::Int(0)])])
        .unwrap();
    graph
        .commit_changes_on(
            "feature",
            vec![graph.head("feature").unwrap()],
            "update",
            vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])],
        )
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    assert_eq!(graph.conflicts("feature").len(), 1);

    execute(&mut graph, &mut session, &parse_ok("RESOLVE ALL WITH (7)")).unwrap();
    let head = graph.head("feature").unwrap();
    assert_eq!(
        graph.row_at(head, 1, 1),
        Some(vec![Value::Int(7)]),
        "ours was a delete, so the literal inserts"
    );
    assert!(graph.conflicts("feature").is_empty());
}


#[test]
fn resolve_all_with_delete_removes_conflicting_rows() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    let ours = vec![
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)]),
        Change::update(1, 2, vec![Value::Int(0)], vec![Value::Int(1)]),
    ];
    let theirs = vec![
        Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)]),
        Change::update(1, 2, vec![Value::Int(0)], vec![Value::Int(2)]),
    ];
    graph.commit_changes_on("main", vec![base], "ours", ours).unwrap();
    graph
        .commit_changes_on("feature", vec![graph.head("feature").unwrap()], "theirs", theirs)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();

    let outcome = execute(&mut graph, &mut session, &parse_ok("RESOLVE ALL WITH DELETE")).unwrap();
    assert_eq!(
        outcome,
        BranchOutcome::Command {
            tag: "RESOLVE ALL".to_string(),
            affected: 2
        }
    );
    assert!(graph.conflicts("feature").is_empty());
    let head = graph.head("feature").unwrap();
    assert_eq!(graph.row_at(head, 1, 1), None);
    assert_eq!(graph.row_at(head, 1, 2), None);
}


#[test]
fn on_branch_runs_resolve_against_another_branch() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on("main", vec![base], "ours", vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])])
        .unwrap();
    graph
        .commit_changes_on("feature", vec![graph.head("feature").unwrap()], "theirs", vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])])
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    assert_eq!(graph.conflicts("feature").len(), 1);

    // Session stays on main; the wrapped statement resolves on feature.
    execute(&mut graph, &mut session, &parse_ok("ON BRANCH feature RESOLVE 1 1 WITH OURS")).unwrap();
    assert_eq!(session.branch(), "main");
    assert!(graph.conflicts("feature").is_empty());
    assert_eq!(graph.row_at(graph.head("feature").unwrap(), 1, 1), Some(vec![Value::Int(2)]));
}


#[test]
fn catalog_batch_supports_per_entry_choices() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("main", 1, MergePolicy::Record).unwrap();
    graph.set_merge_policy("main", 2, MergePolicy::Record).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::LastWriterWins).unwrap();
    graph.set_merge_policy("feature", 2, MergePolicy::LastWriterWins).unwrap();
    graph
        .set_catalog_conflict_policy("main", MergePolicy::Record)
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH feature INTO main")).unwrap();
    assert_eq!(graph.catalog_conflicts("main").len(), 2);

    execute(&mut graph, &mut session, &parse_ok("RESOLVE CATALOG 1:THEIRS,2:OURS")).unwrap();
    assert!(graph.catalog_conflicts("main").is_empty());
    assert_eq!(graph.merge_policy("main", 1), MergePolicy::LastWriterWins);
    assert_eq!(graph.merge_policy("main", 2), MergePolicy::Record);
}

#[test]
fn resolve_row_literal_must_match_the_existing_width() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let base = graph.head("main").unwrap();
    graph
        .commit_changes_on("main", vec![base], "ours", vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(1)])])
        .unwrap();
    graph
        .commit_changes_on("feature", vec![graph.head("feature").unwrap()], "theirs", vec![Change::update(1, 1, vec![Value::Int(0)], vec![Value::Int(2)])])
        .unwrap();
    execute(&mut graph, &mut session, &parse_ok("MERGE BRANCH main INTO feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    let error = execute(&mut graph, &mut session, &parse_ok("RESOLVE 1 1 WITH (1, 2)")).expect_err("width mismatch");
    assert!(matches!(error, TxnError::RowImageMismatch { expected: 1, actual: 2 }), "{error:?}");
}


#[test]
fn catalog_history_filters_by_commit_interval() {
    let mut graph = CommitGraph::new();
    let mut session = session("main");
    execute(&mut graph, &mut session, &parse_ok("CREATE BRANCH feature")).unwrap();
    execute(&mut graph, &mut session, &parse_ok("USE BRANCH feature")).unwrap();
    let first = graph.set_merge_policy("feature", 1, MergePolicy::Record).unwrap();
    let second = graph
        .set_merge_policy("feature", 2, MergePolicy::LastWriterWins)
        .unwrap();
    let only_first = format!("SHOW CATALOG HISTORY FROM {} TO {}", first.to_hex(), first.to_hex());
    let BranchOutcome::CatalogHistory(rows) =
        execute(&mut graph, &mut session, &parse_ok(&only_first)).unwrap()
    else {
        panic!("history rows");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].table, Some(1));

    let last = format!("SHOW CATALOG HISTORY FROM {}", second.to_hex());
    let BranchOutcome::CatalogHistory(rows) =
        execute(&mut graph, &mut session, &parse_ok(&last)).unwrap()
    else {
        panic!("history rows");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].table, Some(2));
}

