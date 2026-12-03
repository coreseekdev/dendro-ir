# PLAN：IR 缺口收敛（lowering / 物理算子 / 类型持久化 / 校验 / 代价）

> 状态：待执行（2026-12-03 拟定）。执行证据以测试与提交为准，不以计划为准。

## 0. 基线

- 逻辑 IR：`tools/tblgen/std.td`（48 op），`src/schema_std_gen.rs` 单一源；
- 物理 IR：`src/exec_plan.rs`（ExecOp 13 类），`src/vm.rs` Value/Arrow 双执行器；
- 优化：`src/memo.rs` + `src/cascades.rs` + `src/cascades_rules.rs`；
- 编码：`src/bitcode.rs`（LLVM bitstream + abbrev + REC_SCHEMA）；
- 事务：`src/txn.rs`（分支/提交/合并冲突）；统计：`src/analyze.rs` + `src/cost.rs`；
- 现有验证：57 个测试二进制 / 260 例，clippy 零告警，allium check 零 error/warning。

## 1. 范围与非目标

**范围**：让逻辑 IR 能自动降级为可执行计划、让缺失的物理算子可用、让 bitcode 携带 schema、
让校验器检查 schema 一致性、把 join 选择性与两条消除类规则补上。

**非目标**：分布式运行体扩展、Arrow 全算子向量化、placement/coverage 建模（放在最后一段，可单独排期）。

## 2. 阶段与验收

### S1 — lowering：`std` 逻辑 IR → ExecutionPlan

目标：新增 `src/lower.rs`，把已支持的逻辑算子映射为物理算子，未支持的显式报错。

- 入口：`pub fn lower(module: &Module, options: &LowerOptions) -> Result<ExecutionPlan, LowerError>`；
- 算子映射（按 region/block 拓扑序）：
  - `std.scan` → `Source`（属性 `as_of`/`branch` → `ScanSpec`；表名 → `ScanSpec.table`）
  - `std.filter` → `Filter` + `ScalarProgram`
  - `std.project` → `Project` + 列索引 payload
  - `std.join` → `Join(Hash)` + `key` payload
  - `std.aggregate` → `Aggregate{Hash, Complete}` + agg spec payload
  - `std.sort` → `Sort` + `PhysicalProperties.ordering`
  - `std.limit` → `Limit` + payload
  - `std.window` → `Window` + 窗口 payload
  - `std.values` → `Source(Values)`；`std.return`/`std.yield` → `Sink(Result)`
  - `std.cte` / `std.subquery_scan` / `std.iterative_scan` → 先报 `Unsupported`（留 S6）
- 表达式 lowering：`std.field`（ColId）→ `ScalarStep::Column`；`std.literal` → `Const`；
  `std.compare/logic/arith/not` → 对应步骤；`std.cast` → S5 之后支持
- 诊断：`LowerError::Unsupported { op, hint }`，禁止静默丢弃
- 验收：新增 `tests/lower.rs`
  1. scan→filter→project→sink 全链 lowered 后 VM 输出与手搭计划一致；
  2. 未支持算子（如 cte）返回带 op 名的错误；
  3. lowered 计划经 bitcode 往返后 VM 结果不变；
  4. `ExecutionPlan::validate` 通过。

### S2 — 补齐 ExecOp：SemiJoin / SetOp / Distinct

目标：逻辑侧已有 `OpKind::{SemiJoin,SetOp,Distinct}` 与实现规则，物理侧要能承载。

- `ExecOp::SemiJoin { kind: JoinKind, anti: bool }`；
- `ExecOp::SetOp { kind: Union | Except | Intersect, all: bool }`；
- `ExecOp::Distinct`；
- bitcode：`Opcode` 增加 51/52/53，补 encode/decode 与 bridge 映射；
- VM：semi/anti 复用 `builtin_hash_join` 的键逻辑；setop 用哈希计数实现 UNION/EXCEPT/INTERSECT（含 ALL）；
  distinct 复用 `dedup_aggregate`；
- 验收：`tests/vm_setops.rs`（4 例）+ `tests/bitcode.rs` 增加新 opcode 往返；lowering 能把 semi_join/setop/distinct 映射过去。

### S3 — bitcode 携带列 schema

目标：解码后能恢复列名与类型，而不是只有值。

- 新增 `REC_COLUMNS`：`[fragment, operator, column_count, (name, type_tag, type_payload...)]`；
- `Type` codec：I64/I32/Bool/Text/Decimal{precision,scale}/Tuple/Other；`Rel` 嵌套递归；
- `Operator` 增加 `output: Option<RelType>`（默认 None，旧计划不受影响）；
- 兼容：无 `REC_COLUMNS` 的文件解码后 `output = None`；
- 验收：`tests/bitcode_types.rs`：I64/Text/Decimal/Tuple 往返；旧文件（无 schema）可解码；`plan_key` 不因 schema 编码顺序抖动。

### S4 — verifier：schema 一致性检查

目标：端口约束只查类别，补上按算子语义的 schema 规则。

- `src/verify.rs` 增加 `check_schema(op, inputs) -> Result<RelType, String>` 规则表：
  - filter：输出 = 输入；project：输出列数 = exprs 数；
  - join：输出 = left ++ right（按列名去重策略固定）；
  - aggregate：输出 = group keys ++ agg 结果；
  - setop：左右 schema 列数相等；
  - window：输出 = 输入 ++ 1 列；
- 只在值类型为 `Type::Rel` 时检查；`Type::Other("plan")` 保持现状（迁移期）
- 验收：`tests/verify_schema.rs`：5 类不匹配各报一错，合法计划通过。

### S5 — 代价：join 选择性与标量 cast

- `CostModel::join_selectivity(left_rows, right_rows, left_ndv, right_ndv)`：默认 1/max(ndv)，无 NDV 用 0.1；
- `Implement::join` 用 `left*right*selectivity` 估行；
- 若时间允许：`ScalarStep::Cast { to: u8 }` + VM 实现（Int↔Float↔Text 的窄集），支撑 `std.cast` lowering；
- 验收：`tests/cost_model.rs` 增加 join 选择性用例；cast 用例（如放开）。

### S6 — 规则与文本（可拆分）

- `SortElimination`：child provided ordering 已满足 required 时，用 child 替代 Sort；
- `AggregatePushdown`（可选）：filter 下推到 aggregate 的 group key；
- `text`：pretty/sexp 打印 `txn` 与 `flow` 注解（当前只在 bitcode 中）；
- 验收：`tests/sort_elimination.rs`；文本 round-trip 含 txn。

### S7 — placement / coverage（延后）

- 物理 IR 增加 locality/coverage 字段，交接给调度层；只做字段与校验，不做调度策略。

## 3. 依赖顺序

```text
S1 lowering ──┬─> S2 exec ops ──> S1 补映射（semi/setop/distinct）
              ├─> S4 verifier schema（依赖 S3 的 schema 字段）
              └─> S6 规则
S3 bitcode types ──> S4
S5 代价/cast 独立
S7 最后
```

## 4. 每阶段的完成定义（DoD）

1. 新增/修改的测试全部通过；`cargo test --workspace` 全绿；
2. `cargo clippy --workspace --all-targets -D warnings` 零告警；
3. `allium check` 零 error/warning（若 spec 有改动）；
4. 不静默降级：未支持路径必须返回带上下文的错误；
5. 提交信息按阶段拆分，推送前 `git status` 干净；
6. 文档同步：`docs/ALIGNMENT-gap-closure.md` 增补对应小节。

## 5. 开工前需要确认的 3 个决策（默认值已给出）

| 决策 | 选项 | 默认 |
|---|---|---|
| D1 lowering 入口 | A. 纯函数 `lower(&Module)`；B. `exec.Factory` trait 抽象 | **A**（先直连，等 DistSQL 运行体再做 trait） |
| D2 schema 存放 | A. `Operator.output`；B. fragment 级表 | **A**（与算子同生命周期，便于校验） |
| D3 SetOp 语义 | A. UNION/EXCEPT/INTERSECT × ALL；B. 仅 UNION | **A**（一次做全，VM 成本不高） |

## 6. 执行记录

状态：**S1–S5 全部完成**（S6/S7 不在本次 goal 范围）。

- S5（完成）：`CostModel::estimate_join_rows/join_selectivity`（NDV 已知用 1/max(ndv)，否则 10% 笛卡尔积），
  `Implement` 的 join 输出改用该估计；`ScalarStep::Cast` + `CastKind`（int↔float、int→text、text→int），
  VM 求值、bitcode STEP_CAST、lowering 的 `std.cast` 映射。测试 `tests/join_cost_cast.rs`（6 例）。
- S4（完成）：`verify::check_schema` 按算子校验 schema（filter/semi/distinct 保持列数、project 列数=表达式数、
  join=左+右、setop 左右相等、window=输入+1、aggregate≥group keys）；`!plan` 迁移期跳过。
  测试 `tests/verify_schema.rs`（5 例）。
- S3（完成）：`REC_COLUMNS` + `Type` codec（I64/I32/Bool/Text/Decimal/Other/Tuple/Rel），
  `Operator.output: Option<RelType>`；桥接层编解码列 schema，旧文件（无 REC_COLUMNS）解码为 None。
  测试 `tests/bitcode_types.rs`（3 例）。
- S2（完成）：`ExecOp::{SemiJoin,SetOp,Distinct}`，bitcode opcode 51–55；VM 实现 semi/anti、
  UNION/EXCEPT/INTERSECT（含 ALL 的多重集语义）、DISTINCT；lowering 映射 `std.semi_join/setop/distinct`。
  测试 `tests/vm_setops.rs`（6 例）+ `tests/lower.rs` setop 用例。
- S1（完成，commit 见下）：`src/lower.rs` 支持 scan/values/filter/project/join/aggregate/sort/limit/return；
  表达式 lowering 覆盖 field/literal/compare/logic/arith/not；未支持算子返回 `Unsupported{op,hint}`。
  `tests/lower.rs` 4 例（端到端、bitcode 往返、未支持报错、列未映射报错）。

## 7. 风险

- **lowering 的表达式映射**容易低估：`std.compare` 的操作数顺序、布尔常量、NULL 语义需要逐条测试；
- **schema 编码**会改 bitcode 格式：必须保证旧文件仍可解码（缺 REC_COLUMNS 即视为无 schema），golden 文件需同步；
- **verifier 加严**可能打到既有测试：迁移期允许 `!plan`（`Type::Other`）跳过 schema 检查，避免一次性重写所有用例。
