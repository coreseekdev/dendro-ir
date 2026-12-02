use dendro_ir::policy::{PolicyCatalog, PolicyCommand, PolicySpec};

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
