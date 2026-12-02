# 分析：Row-Level Security（RLS）支持现状与 dendro 设计建议

> 目的：回答“现有数据库对 RLS 的支持情况”，并给出 dendro 在
> 单逻辑 IR + Delta/Main placement + OSS/branch 下的 RLS 设计建议。
>
> 结论：**PostgreSQL / CockroachDB / SQL Server / Oracle / Snowflake / BigQuery
> 有原生或准原生 RLS；MySQL / MariaDB / SQLite / DuckDB / TiDB / Turso 没有
> 原生 CREATE POLICY 级 RLS**，通常靠视图/应用层过滤。
> dendro 最值得抄的是 PostgreSQL 的 rewrite 语义 + CockroachDB 的
> Barrier 实现。

## 1. RLS 是什么

RLS 允许 DBA 给表挂策略，让不同用户/角色自动只看到（或只能修改）允许的行：

```sql
ALTER TABLE orders ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON orders
  USING (tenant_id = current_user);
```

用户执行 `SELECT * FROM orders` 时，系统自动变成：

```sql
SELECT * FROM orders WHERE tenant_id = current_user;
```

关键点：

- 用户 SQL 里没有这个谓词；
- 不能被优化掉/绕过（子查询、join、view、prepared 都要覆盖）；
- 写操作还有 `WITH CHECK`（插入/更新后的行必须满足策略）；
- 支持 permissive（OR 组合）和 restrictive（AND 组合）；
- 有 owner/force/bypass 语义；
- 多租户/分支/OSS 场景下，策略必须随 catalog/branch 版本化。

## 2. 支持矩阵

| 系统 | 原生 RLS | 机制 | 备注 |
|---|---|---|---|
| PostgreSQL | **是** | `CREATE POLICY`、`ALTER TABLE ENABLE/FORCE ROW LEVEL SECURITY`、`USING` / `WITH CHECK`、permissive/restrictive、角色、`BYPASSRLS`、`row_security` GUC | **语义最完整**；rewrite 阶段注入 securityQuals |
| CockroachDB | **是** | `CREATE POLICY`、命令范围、角色、`USING/WITH CHECK`；optbuilder 里构造 Select + Barrier | 最接近分布式实现；有 `PlanFlagUsesRLS` |
| SQL Server | **是** | `CREATE SECURITY POLICY` + predicate function；`FILTER` / `BLOCK` | 谓词函数需 schema-bound |
| Oracle | **是（VPD）** | `DBMS_RLS` / Fine-Grained Access Control；策略函数返回 predicate；列掩码用 Data Redaction | 不是 `CREATE POLICY` 语法 |
| Snowflake | **是** | `CREATE ROW ACCESS POLICY`；`GRANT TO` + `FILTER USING` | 企业版；列掩码用 masking policy |
| BigQuery | **是** | `CREATE ROW ACCESS POLICY`；`GRANT TO` + `FILTER USING` | 列级用 policy tags |
| Databricks / Delta | **是（Unity Catalog）** | row filters + column masks | 与 OSS/lakehouse 最接近 |
| MySQL 8.x | **否** | 无 `CREATE POLICY`；用 `SQL SECURITY DEFINER` 视图或应用层过滤 | 角色只控制表/列权限，不控制行 |
| MariaDB | **否（标准语法）** | 视图/应用层；没有 PostgreSQL 式 policy | 不要把“角色”误当 RLS |
| SQLite | **否** | 视图/触发器/应用层 | Turso 同源，同样没有原生 RLS |
| DuckDB | **否** | 无原生 RLS；MotherDuck 用 secure view | 单机分析库通常靠视图 |
| TiDB | **否** | 无原生 RLS；`PLACEMENT POLICY` 是放置策略，不是行安全 | 不要混淆 |
| Turso | **否** | SQLite 兼容；视图/应用层 | 同上 |
| FoundationDB Record Layer | **否（内建）** | 需在 relational/API 层实现 | KV 层不感知行安全 |

### 2.1 PostgreSQL

源码：`src/backend/rewrite/rowsecurity.c`、`src/backend/commands/policy.c`。

- rewrite 阶段对每个 RTE 调 `get_row_security_policies()`；
- 返回的表达式 **prepend 到 securityQuals**（在用户谓词之前）；
- permissive 策略 OR 组合，restrictive 策略 AND 组合；
- DML 的 `WITH CHECK` 进入 `WithCheckOptions`；
- `check_enable_rls()` 决定 enabled / none / none_env；
- owner 默认绕过，`FORCE ROW LEVEL SECURITY` 可强制；
- `BYPASSRLS` 角色绕过；`row_security` GUC 可拒绝/允许。

### 2.2 CockroachDB

源码：`pkg/sql/opt/optbuilder/row_level_security.go`、
`pkg/sql/opt/cat/policy.go`、`pkg/sql/opt/row_level_security.go`。

- `addRowLevelSecurityFilter` 在 optbuild 时对表加 `Select`；
- 然后包一层 **`Barrier(leakproofPermeable = true)`**：
  - 阻止非 leakproof 表达式跨过 RLS 过滤；
  - 防止通过错误/行存在性泄漏信息；
  - 允许 leakproof 谓词继续下推。
- 命令范围：SELECT / INSERT / UPDATE / DELETE / UPSERT；
- `USING` 用于读过滤，`WITH CHECK` 用于写检查；
- `isExemptFromRLSPolicies`：admin / owner（未 FORCE）/ `BYPASSRLS`；
- `RowLevelSecurityMeta` 记录某个 plan 应用了哪些 policy，供 EXPLAIN/telemetry。

### 2.3 其他

- SQL Server：`CREATE SECURITY POLICY` + inline table-valued predicate function；
  `FILTER` 静默过滤，`BLOCK` 报错；需要 schema binding。
- Oracle：VPD 通过 `DBMS_RLS.ADD_POLICY` 把 predicate 附加到 SQL；
  `Data Redaction` 做列掩码；策略函数在策略 owner 权限下执行。
- Snowflake/BigQuery：row access policy 绑定到表，按角色/用户 grant；
  策略表达式在策略 owner 权限下求值，避免用户读策略表。

## 3. 对 dendro 的设计建议

### 3.1 逻辑 IR 必须显式有 PolicyFilter

不要把 RLS 藏在 catalog 或执行器里，否则 bitcode/EXPLAIN/跨引擎会丢。
建议新增逻辑节点：

```text
PolicyFilter {
  policy_id
  table_id
  command: select | insert | update | delete | all
  permissive: bool
  using_expr: ScalarProgram
  check_expr: ScalarProgram?     // WITH CHECK
  catalog_version
}
```

并在其外层加 `Barrier`（或 `PolicyFilter` 自带 barrier 标记）：

```text
Barrier(leakproof_permeable = true) {
  PolicyFilter(...)
}
```

理由：CockroachDB 的实现证明，只有 Filter 不够；必须阻止非 leakproof
谓词跨过 RLS 边界，否则可以侧信道推断行存在性。

### 3.2 注入点：绑定/rewrite 阶段

- 在 AST → 逻辑 IR 的绑定阶段，对每个受保护表的 Scan 注入；
- 在用户谓词之前（securityQuals 语义）；
- 视图/子查询/CTE 展开后仍要注入（按基表）；
- prepared 模板编译时就注入，不能等执行期；
- 分支切换后重新绑定/重校验（policy 随 branch/catalog 版本）。

### 3.3 与 placement/Delta/Main 的关系

RLS 是**逻辑语义**，不是 placement：

- 无论 Scan 走 CurrentPoint/CurrentRange/MainColumnar/History/RowFallback，
  PolicyFilter 都必须先于用户谓词生效；
- 不能因为 Main 列存没有某列就跳过策略；缺列要补 NULL/报错（按策略语义）；
- 策略过滤后的行才能进入 join/aggregate；
- 下推：只有 leakproof 策略谓词可以下推到 Source；否则停在 Barrier 之上。

### 3.4 写路径

- INSERT：`WITH CHECK` 必须检查新行；
- UPDATE：SELECT 策略（旧行可见）+ UPDATE 策略（新行 WITH CHECK）；
- DELETE：SELECT 策略 + DELETE 策略；
- 只写/append-only 存储不改变这些语义；tombstone/append 只是物理实现；
- affected-rows 语义：被 RLS 过滤掉的行不算更新/删除；
- 错误 vs 静默：SQL Server 有 FILTER/BLOCK 两种；dendro 建议默认
  “静默过滤读，写检查失败报错”。

### 3.5 编码与缓存

- `PolicyFilter` 必须进文本 `dendro.ir` 和 `dendro.bc`；
- bitcode 里存 `policy_id + catalog_version + command + permissive`，
  不存策略 SQL 文本；
- plan cache key 加 `policy_version`（或复用 `catalog_version`）；
- branch 入 key；prepared 重校验 `(schema_version, branch, policy_version)`；
- EXPLAIN 显示 `rls: policy(p1,p2)`，便于审计。

### 3.6 分布式/多引擎

- 策略必须在每个执行节点/引擎生效，不能只在网关；
- 如果 Scan 下推到 TiFlash/列存/远程节点，PolicyFilter 必须一起下发；
- policy 表达式要可序列化（ScalarProgram + 参数），不能引用网关本地函数；
- 跨 branch/tenant 的 policy 解析用 catalog_version + branch。

### 3.7 测试清单

1. owner 默认绕过 / `FORCE` 后不绕过；
2. `BYPASSRLS` 角色绕过；
3. permissive OR / restrictive AND 组合；
4. 无 policy 的 default-deny；
5. SELECT / INSERT / UPDATE / DELETE / UPSERT 各自命令范围；
6. `WITH CHECK` 失败报错，读过滤静默；
7. 子查询/join/view/CTE 不泄漏；
8. prepared 后 DDL/policy 变更重编译；
9. branch 切换后 policy 不串；
10. Delta/Main/History/RowFallback 全路径结果一致；
11. EXPLAIN 显示 policy；
12. leakproof barrier 不被非 leakproof 谓词穿透。

## 4. 结论

- RLS 在 PostgreSQL/CockroachDB 有成熟语义，CockroachDB 的
  `Barrier(leakproofPermeable)` 是最适合 dendro 的实现参考；
- MySQL/SQLite/DuckDB/TiDB/Turso 没有原生 RLS，不能假设“兼容 MySQL 就有”；
- dendro 应把 RLS 作为**逻辑 IR 一等节点**（PolicyFilter + Barrier），
  而不是执行器/catalog 隐式行为；
- 在单逻辑 IR + placement 模型下，PolicyFilter 先于用户谓词，覆盖所有
  placement，并进入 bitcode/cache key/EXPLAIN。
