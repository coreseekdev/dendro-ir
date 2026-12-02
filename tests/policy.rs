use dendro_ir::policy::{PolicyCatalog, PolicyCommand, PolicySession, PolicySpec, RlsDecision};

#[test]
fn resolves_permissive_and_restrictive_by_command_and_role() {
    let mut catalog = PolicyCatalog::new();
    catalog.add(
        PolicySpec::new(1, "orders", PolicyCommand::Select)
            .with_roles(["tenant"])
            .with_catalog_version("c1"),
    );
    catalog.add(
        PolicySpec::new(2, "orders", PolicyCommand::All)
            .with_roles(["admin"])
            .with_catalog_version("c1"),
    );
    catalog.add(PolicySpec::new(3, "orders", PolicyCommand::Select).with_catalog_version("c1"));

    let select = catalog.resolve("orders", PolicyCommand::Select, "tenant");
    assert_eq!(select.policy_ids(), vec![1, 3]);
    assert_eq!(select.restrictive.len(), 0);

    let update = catalog.resolve("orders", PolicyCommand::Update, "tenant");
    assert!(update.is_empty());

    let admin = catalog.resolve("orders", PolicyCommand::Select, "admin");
    assert_eq!(admin.policy_ids(), vec![2, 3]);
}

#[test]
fn restrictive_policies_are_separated() {
    let mut catalog = PolicyCatalog::new();
    let mut policy = PolicySpec::new(9, "orders", PolicyCommand::Select);
    policy.permissive = false;
    catalog.add(policy);

    let resolved = catalog.resolve("orders", PolicyCommand::Select, "anyone");
    assert!(resolved.permissive.is_empty());
    assert_eq!(resolved.restrictive.len(), 1);
}

#[test]
fn owner_force_bypass_and_row_security_decisions() {
    let mut catalog = PolicyCatalog::new();
    catalog.set_table_security("orders", true, false);
    let session = PolicySession {
        role: "tenant".to_string(),
        is_owner: false,
        has_bypass: false,
        row_security_enabled: true,
    };
    assert_eq!(catalog.decide("orders", &session), RlsDecision::Apply);

    let owner = PolicySession {
        is_owner: true,
        ..session.clone()
    };
    assert_eq!(catalog.decide("orders", &owner), RlsDecision::Exempt);

    catalog.set_table_security("orders", true, true);
    assert_eq!(catalog.decide("orders", &owner), RlsDecision::Apply);

    let bypass = PolicySession {
        has_bypass: true,
        ..session.clone()
    };
    assert_eq!(catalog.decide("orders", &bypass), RlsDecision::Exempt);

    let disabled = PolicySession {
        row_security_enabled: false,
        ..session
    };
    assert_eq!(catalog.decide("orders", &disabled), RlsDecision::Error);

    catalog.set_table_security("plain", false, false);
    assert_eq!(catalog.decide("plain", &disabled), RlsDecision::Exempt);
}

#[test]
fn resolve_for_respects_exemption_and_error() {
    let mut catalog = PolicyCatalog::new();
    catalog.add(
        PolicySpec::new(1, "orders", PolicyCommand::Select)
            .with_catalog_version("c1"),
    );
    catalog.set_table_security("orders", true, false);
    let session = PolicySession {
        role: "tenant".to_string(),
        is_owner: false,
        has_bypass: false,
        row_security_enabled: true,
    };
    assert_eq!(
        catalog
            .resolve_for("orders", PolicyCommand::Select, &session)
            .unwrap()
            .policy_ids(),
        vec![1]
    );

    let owner = PolicySession {
        is_owner: true,
        ..session.clone()
    };
    assert!(catalog
        .resolve_for("orders", PolicyCommand::Select, &owner)
        .unwrap()
        .is_empty());

    let disabled = PolicySession {
        row_security_enabled: false,
        ..session
    };
    assert!(catalog
        .resolve_for("orders", PolicyCommand::Select, &disabled)
        .is_err());
}
