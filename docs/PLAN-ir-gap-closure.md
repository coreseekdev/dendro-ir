# PLAN：IR 缺口收敛（lowering / 物理算子 / 类型持久化 / 校验 / 代价）

> 状态：S1–S5 已完成（2026-12-03）；S6–S10 待执行。执行证据以测试与提交为准，不以计划为准。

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

### S6 — lowering 完整性（window / aggregate 函数 / 多键 join / LIMIT 生效）

背景：S1 的 lowering 只覆盖“能跑通”的最小子集，以下四处在测试里被规避，必须补齐。

- **LIMIT 语义**：`ExecOp::Limit` 当前在 VM 里是直通（payload 不生效）。实现 `[limit, offset]`，
  Value 与 Arrow 两条路径都要裁剪；lowering 写 payload；`tests/vm_limit.rs`。
- **聚合函数**：`std.aggregate` 的 `aggs` 属性目前无法表达（`Attr` 只有 Str/Int/Bool），lowering 产出的
  payload 是 `agg_count=0`。先按字符串约定 `"sum:0,count:*"` 解析为 `(func, arg_index)`，再写 payload；
  若约定不够用，再评估给 `Attr` 增加 `List`（见决策 D4）。验收 sum/count/min/max 各一例。
- **WINDOW lowering**：`std.window` 仍报 `Unsupported`。按 VM 的 payload 约定
  `[分区数, 分区列.., 排序列数, (列,升序).., 函数]` 生成 payload，分区/排序列必须是 field；
  验收 row_number 与 rank 各一例。
- **多键 join**：`std.join` 的 `on` 目前只接受单对 field 相等。支持 `std.logic(AND)` 链拆成多对，
  非等值条件返回 `Unsupported`。验收两键 join。

验收：`tests/lower_ops.rs` + `tests/vm_limit.rs`；lowering 不再有“能降级但语义为空”的算子。

### S7 — 多 block 与子查询 lowering

- 支持 region 内多 block 的**线性**链（branch 仍报 `Unsupported`，留给控制流阶段）；
- `std.subquery_scan`：把子 region 递归 lower 成同一 fragment 的子计划并串接；
- `std.cte`：body region 内联（非递归），`std.iterative_scan` 继续 `Unsupported`；
- 诊断：嵌套 lower 失败时保留外层算子名与内层错误（错误链，不丢上下文）。

验收：`tests/lower_regions.rs`（subquery_scan 端到端、cte 内联、错误链）。

### S8 — 规则补齐

- `SortElimination`：child 的 provided ordering 已满足 required 时用 child 替代 Sort；
- `LimitPushdownThroughProject`；`AggregatePushdown`（filter 谓词只引用 group key 时）；
- 多表 join 重排：3 表以内枚举顺序，超出保持现状（不引入搜索爆炸）；
- 验收：`tests/rules_extra.rs`，每类规则至少一正一反（不该触发时不触发）。

### S9 — 文本形式补齐

- `text::pretty` / `text::sexp` 打印并解析 plan 级 `txn` 与 `flow` 注解（目前只在 bitcode 里）；
- 保证 `print → parse` 后 bitcode 字节一致（golden 对比）；
- 验收：`tests/text_plan.rs`。

### S10 — placement / coverage（字段与校验）

- 物理 IR 增加 locality / coverage 字段（`ScanSpec` 或 `Source` 属性），只做字段、编解码与校验，
- 不做调度策略；与 `src/schedule.rs` 的 node 分配解耦。
- 验收：`tests/placement.rs`（字段往返 + 校验拒绝非法组合）。

## 3. 依赖顺序

```text
S1 lowering ──> S2 exec ops ──> S6 lowering 完整性（limit/聚合函数/window/多键 join）
                  │                    │
                  │                    └─> S7 多 block / 子查询
                  ├─> S3 bitcode schema ──> S4 verifier schema
                  ├─> S5 代价/cast
                  └─> S8 规则补齐（依赖 S6 的 window/聚合 payload）
S9 文本形式（依赖 S7 的 txn/flow 形态稳定）
S10 placement/coverage 最后
```

依赖要点：S6 之前不要动 S8 的规则，否则规则要跟着 payload 约定改两次；S9 必须在 S7 之后，
否则文本要重写。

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
| D4 聚合/窗口属性 | A. 字符串约定（`"sum:0,count:*"`）；B. 扩展 `Attr::List` | **A**（先不动 model，验证约定够用再改） |
| D5 LIMIT 语义 | A. payload `[limit, offset]`；B. 仅 limit | **A**（offset 在分页场景必需） |

## 6. 执行记录

状态：**S1–S10 全部完成**。下一阶段待定（见 §7 风险与后续方向）。

### 6.1 下一阶段（S6–S10）的执行顺序与出口条件

1. **S6 lowering 完整性**：先修 LIMIT（当前 VM 直通，是正确性问题），再补聚合函数 payload、
   WINDOW、多键 join。出口：`tests/lower_ops.rs` + `tests/vm_limit.rs` 全绿，且 lowering 不再产生“空语义”算子。
2. **S7 多 block/子查询**：subquery_scan → 同 fragment 子计划；cte 内联；iterative_scan 仍报错。
   出口：`tests/lower_regions.rs`。
3. **S8 规则补齐**：SortElimination、LimitPushdownThroughProject、AggregatePushdown、3 表内重排。
   出口：`tests/rules_extra.rs`，含“不该触发”的反例。
4. **S9 文本形式**：txn/flow 打印与解析，print→parse→encode 字节一致。出口：`tests/text_plan.rs`。
5. **S10 placement/coverage**：只做字段、编解码、校验，不做调度策略。出口：`tests/placement.rs`。

### 6.2 S1–S5 暴露的已知缺口（S6 的输入）

- `std.limit` 已 lowering，但 VM 的 `Limit` 分支是直通，**limit 实际未生效**；
- `std.aggregate` 降级后 `agg_count=0`，即聚合函数完全缺失；
- `std.window` 仍 `Unsupported`；
- `std.join` 只支持单对 field 等值；
- `lower()` 只接受单 block，`subquery_scan/cte` 未映射；
- lowering 未设置 `Operator.output`（S3 的 schema 字段目前要靠手搭计划才能验证）。

- S10（完成）：`ScanSpec` 增加 `coverage: Option<(i64,i64)>` 与 `locality: Option<u32>`，
  编解码带区间校验（start > end 报错），旧 payload 缺尾部解码为 None。测试 `tests/placement.rs`（3 例）。
- S9（完成）：`src/text/plan.rs` 的 `print`/`parse`（line-oriented）：含 txn、exchange、
  ordering/distribution/engine/layout 与列 schema；print→parse 等价、再编码字节一致；
  标量程序体不入文本，parse 遇到 scalars 显式报错（代码以 bitcode 为准）。
  测试 `tests/text_plan.rs`（7 例）。
- S8（完成）：`plan_passes::eliminate_redundant_sorts`（属性满足即删 Sort，消费者重连、算子重编号）；
  `LimitOverProject`、`JoinAssociate`、`AggregatePushdown` 三条 Normalize/Explore 规则，
  `with_reorder_rules()` 组合。测试 `tests/rules_extra.rs`（6 例）。
- S7（完成）：`run` 支持多 block 顺序 lowering；`std.subquery_scan` 内联、`std.cte` body 内联；
  嵌套错误保留内层算子名。测试 `tests/lower_regions.rs`（4 例）。
- S6（完成）：LIMIT 在 Value/Arrow 线性与 DAG 均生效（payload `[limit, offset]`）；
  聚合函数按 `aggs` 字符串约定生成 payload；`std.window` lowering；多键 join（AND 链）。
  测试 `tests/lower_ops.rs`（5）+ `tests/vm_limit.rs`（3）。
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

### 6.3 偏差与修正（提交前检查）

| # | 偏差 | 结论 |
|---|---|---|
| 1 | S6 与 S7 合并在一个提交（`8555554`） | 接受：两者改同一段 `lower.rs` 结构，拆分会留下不可编译的中间提交；提交信息已标明两阶段 |
| 2 | S8 的 3 表重排是 `JoinCommute + JoinAssociate` 的有限枚举 | 接受：避免搜索爆炸，超出 3 表保持现状；已在计划中写明 |
| 3 | S9 文本不承载标量程序体 | 接受：代码以 bitcode 为准；`parse` 遇到 `scalars=` 显式报错，不静默丢弃 |
| 4 | **检查时发现**：文本最初漏印 distribution/engine/layout 与列 schema | **已修**：`print`/`parse` 补上这些字段（含类型 token 与分隔符转义），新增 `physical_properties_and_schema_round_trip` 用例 |
| 5 | **检查时发现**：`std.limit` 缺 `limit` 属性时静默取 0 | **已修**：改为 `LowerError::BadAttr{limit}`，新增用例 |

## 7. 风险

- **lowering 的表达式映射**容易低估：`std.compare` 的操作数顺序、布尔常量、NULL 语义需要逐条测试；
- **schema 编码**会改 bitcode 格式：必须保证旧文件仍可解码（缺 REC_COLUMNS 即视为无 schema），golden 文件需同步；
- **verifier 加严**可能打到既有测试：迁移期允许 `!plan`（`Type::Other`）跳过 schema 检查，避免一次性重写所有用例。
