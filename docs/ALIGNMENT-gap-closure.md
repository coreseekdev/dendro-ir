# Gap 对齐：决策与落地顺序（2026-12-02）

本文件记录与参考库（TiDB / CockroachDB / DuckDB / Turso / FDB Record Layer）对比后
确认的 17 项 gap、已定决策，以及每项的验收标准。它是 `DESIGN-ir-cascades-bitcode-vm.md`
§9 的上游：§9 记“做完了什么”，本文件记“还差什么、怎么补”。

## 1. 已定决策

| 决策 | 选择 | 理由 |
|---|---|---|
| D1 单一 std 源 | `tools/tblgen/std.td` 为唯一事实源；`ops/std.td` 的能力**逐项合并**进去后再退役，不盲目删除 | 与 LLVM 工具链同源；但两边各有对方没有的 op（见 §2），删除会丢能力 |
| D2 列身份 | 全局 `ColId(u32)`（`model::ColId` + `ColumnRegistry`），表达式引用 id | 跨投影/下推/改名稳定；贴近 Cockroach `ColumnID` |
| D3 表达式模型 | 采用 tblgen 侧细粒度 op（`field`/`compare`/`logic`/`arith`/`not`/`concat`），逐步替换 `std.binary`/`std.unary`/`std.column` | 规则匹配按 op 分派；两套并存只到迁移完成（P5 前收敛） |

## 2. G1 合并基线（合并前的事实）

两套定义各 35 个 `std.*` op，22 个同名，13 vs 13 各自独有：

- 仅执行表（`ops/*.td` → `ops_gen`）：`binary br column cond_br const expr iterative_scan nested
  semi_join subquery_scan unary unreachable upsert`
- 仅 tblgen 表（`tools/tblgen/std.td` → `schema_std_gen`）：`arith bool_literal compare concat
  delete field insert logic not recursive_cte subquery table update`
- 形状差异：`std.cte` 执行表 2 个 operand（body 作 operand），tblgen 0 个（body 作 region）

`tests/std_parity.rs` 把这三个差异锁成常量：任何一侧增删 op 而未更新锁文件都会失败，
确保合并过程只做“搬移 + 对齐”，不做静默删除。

## 3. 17 项 gap 与对齐方案

| # | Gap | 对齐方案 | 验收 |
|---|---|---|---|
| G1 | 两套 std | 按 §2 逐项迁入 tblgen：先补控制流（br/cond_br/unreachable）、再补 relational（semi_join/upsert/subquery_scan/iterative_scan）、最后把 `std.cte` 统一为 region 形态；执行链改为读 `schema_std_gen` 后删除 `ops/std.td` | `std_parity` 两张清单清空、只剩 cte 一处形状差异并有迁移说明 |
| G2 | 列身份 name-based | `ColId`/`ColumnRegistry`（已落地）；`std.field` 从 `index+name` 改为 `col_id`，scan 输出 schema 绑 id | 表达式不再按名字定位列；改名不影响引用 |
| G3 | 无 plan hash/cache key | `plan_key::PlanKey{hash,params,catalog_version,branch,isa_version}`（已落地），hash 覆盖 canonical 编码 | 同 plan 同 key、catalog/branch 变化不复用 |
| G4 | 统计未进代价 | `CostModel` 从 `meta::TableStats` 取行数/NDV；`Implement`/`IndexScan` 用选择性而非常数 | 同一 SQL 在统计变化后计划变化可解释 |
| G5 | branch/snapshot 不在权威 IR | `std.scan` 增 `as_of`/`branch` 属性；`ScanSpec` 增 snapshot 字段；`Source` operator 携带 | bitcode 往返保留 branch |
| G6 | 规则集窄 | 补 join 实现族（hash/merge/nested-loop 选择）、setop/distinct/window 规则 | 每类规则有单测 + 成本对比 |
| G7 | 编码无 field-id | record 引入 field id 表，未知字段可跳过 | 旧版本文件可被新 reader 读（前向兼容用例） |
| G8 | 无列裁剪/投影下推 | `PruneColumns`/`PushProjectIntoScan` 规则 + scan 输出列集 | TPC-H 类查询列数下降 |
| G9 | DML 无 token/returning | DML token 与 returning 形状写进 exec_plan | INSERT..RETURNING 端到端 |
| G10 | 引擎专属 payload | 按引擎扩 `ScanSpec` 变体（columnar/vector/FTS） | 变体不进通用路径 |
| G11 | 无 golden 编码基线 | `tests/golden/*.bc` + diff 测试 | 编码变更需显式更新 golden |
| G12 | 无 flow 级调度 | DistSQL 式 flow（router/stream）+ locality | 多节点计划可解释到 flow |
| G13 | 无直方图/函数依赖 | 统计结构扩展 | — |
| G14 | 无自适应 filter | 运行时重新优化钩子 | — |
| G15 | 无编码选择 | 字典/bitpack 选择 | — |
| G16 | 无 data skipping | min-max 裁剪 + late materialization | — |
| G17 | 无表达式 JIT | 向量化表达式编译 | — |

## 4. 落地顺序

1. G1 合并（先补 op、再切消费方、最后删旧表），每步以 `std_parity` 收敛为准。
2. G2 接线：`std.field` 用 `ColId`，scan schema 绑 id（依赖 G1 的 `field` 成为唯一实现）。
3. G3 接线：`ExecutionPlan` 生成 `PlanKey`，写入 `BitcodeMetadata.plan_hash`。
4. G4 代价模型接统计。
5. G5 branch/snapshot 进 scan 与 bitcode。
6. G6 规则集扩充；G8 列裁剪随之。
7. G7/G11 编码演进与 golden。
8. G9/G10/G12 按产品需要排期；G13–G17 为 v1 之后。

## 5. 进展（2026-12-02）

状态：**G1–G17 全部完成**（逐项证据见下）。

- G1 第一批：`br/cond_br/unreachable/semi_join/subquery_scan/iterative_scan/upsert/nested/expr`
  已迁入 `tools/tblgen/std.td`，std 表从 35 增至 44 个 op；`tests/std_parity.rs` 的
  EXECUTION_ONLY 从 13 项收缩到 4 项（`binary/column/const/unary`，均已被 tblgen 表达式模型取代），
  形状差异只剩 `std.cte`（operand 2 vs region 0）。
- G2：`std.field` 的 `index` 改成 `ColIdAttr:$col`；`model::Operation::column_id()` 读取 `col_id`；
  `RelType::bind_ids`/`column_by_id` 提供绑定与寻址。
- G3：`ExecutionPlan::plan_key(catalog, branch)` 与 `to_bitcode_with_key`；编码后 `metadata.plan_hash`
  即 key 的十六进制，解码后保持一致。
- G1 消费方切流：`ops::lookup_op` 现在对 `std.*` 一律读 `schema_std_gen`，旧注册表只保留方言 op。
- G5：tblgen `scan` 增加 `branch`（`as_of` 已有）；`payload::ScanSpec` 增加 `as_of`/`branch`，
  旧 payload 无尾部字段时解码为 None，新 payload 经 bitcode 往返保留。

- G1 收尾（1）：`std.cte` 已统一为 region 形态 —— 旧的两 operand 定义从 `ops/std.td` 删除，
  仅保留 tblgen 的 `(name 属性 + body region)`；结果类型在迁移期接受 `!plan`/`!rel`；
  `tests/cte_region.rs` 验证 region 形态通过、operand 形态被拒，`std_parity` 形状差异清零。

- G1 收尾（2，完成）：4 个旧表达式 op 已作为 legacy 定义迁入 tblgen；`std.*` 的全部 48 个 op
  只在 `tools/tblgen/std.td` 定义；`ops/std.td` 删除，其约束声明移到 `ops/constraints.td`，
  `ops/*.td` 只剩 mysql/pg/sqlite 6 个方言 op；`lookup_op` 对 `std.*` 一律读 `schema_std_gen`。
  迁移期让关系端口接受 `!plan`/`!rel`、表达式端口接受 `Expr`/`Scalar`，旧模块继续可校验。

- G4（完成）：新增 `src/cost.rs` 的 `CostModel` 与 `with_cost_model(model)` 规则集：
  扫描行数取自 `meta::TableStats.rows`（缺失时回退到 `LogicalProperties.cardinality`），
  索引选择性取自 `TableStats.ndv`（1/NDV，缺失时用 payload 提示或默认 0.1），
  Exchange 的网络成本取 `network_per_row`；统计变化会改变计划。`TableStats` 增加
  `ndv` 字段（`#[serde(default)]`，JSON 向后兼容）。测试：`tests/cost_model.rs`（4 例）。

- G6（完成）：`OpKind` 增加 SemiJoin/SetOp/Distinct/Window；`JoinAlgorithm` 提供
  hash/merge/nested-loop 三种物理选择（payload `algorithm` 可见），`with_relational_rules()`
  组合 join 算法与其余关系算子。测试：`tests/join_rules.rs`（3 例）。
- G8（完成）：`PruneColumns` 把 project 的列集写进 scan（`columns`/`width`）并按列占比缩放 IO；
  `LimitPushdown` 把 limit 写进 scan 并按 min(rows, limit) 估行；`Implement` 改为对同组内每个
  逻辑变体各生成一个物理替代。测试：`tests/pruning_rules.rs`（2 例）。
- G9（完成）：`exec_plan::DmlSpec{token, returning}` 编解码进 payload，`Operator::with_dml_spec/
  `dml_spec`，只对 DML/Sink 生效；bitcode 往返。测试：`tests/dml_spec.rs`（4 例）。
- G10（完成）：`ScanSpec` 增加 `engine` + `engine_payload`，旧 payload 无该尾部时解码为 None。
  测试见 `tests/payload.rs`（8 例）。
- G11（完成）：`tests/golden/sample.hex` 记录编码基线，`tests/golden.rs` 比对并校验可解码；
  用 `UPDATE_GOLDEN=1` 显式更新。
- G12（完成）：`src/flow.rs` 由 ExchangeSpec 生成 FlowSpec（Single/Hash/Mirror/PassThrough +
  Ordered/Unordered），可按 Schedule 解析两端节点；测试：`tests/flow.rs`（4 例）。
- G7（完成）：bitcode 增加 REC_SCHEMA 记录（record code → 字段名），随文件携带；未知 record
  改为跳过而非报错，读端可前向兼容。

- G13（完成）：`meta::ColumnStats`/`HistogramBucket` 与 `TableStats.columns`；
  `CostModel::range_selectivity` 按直方图计算区间选择性。
- G14（完成）：`src/adaptive.rs` 的 `AdaptivePolicy{ factor }` 与 `AdaptiveAction`，
  估计/实际行数偏离超过阈值即建议重优化。
- G15（完成）：`payload::ColumnEncoding{Plain,Dictionary,BitPacked}` 与 `choose_encoding`
  （NDV/行数比、位宽），`ScanSpec.encoding` 随 payload 编解码。
- G16（完成）：`ColumnStats.min/max` + `CostModel::can_skip_range`，区间落在 min/max 之外
  直接判 0 选择性（data skipping）。
- G17（完成，范围收敛）：`ScalarProgram::compile_filter` 产出 `CompiledFilter`（列号/算子/常量
  预解析，逐行不再走栈机）；这是表达式编译而非机器码 JIT。

P2 测试：`tests/p2_stats.rs`（6 例）。

G1 至此完成：单一 std 源 + 单一解析路径。后续若要彻底删除 legacy 表达式 op，只需等
`dendro-sql` 的 bridge 停止发射它们。

## 6. 执行/运维面补齐（2026-12-03，G 表之外）

- **plan cache 本体**（对应差距 4）：`src/plan_cache.rs` 提供 LRU 有界缓存，
  按 `PlanKey::matches` 命中（hash/params/catalog/branch/isa 全等），支持容量 0、
  淘汰计数与 `clear()`；测试 `tests/plan_cache.rs`（5 例）。
- **统计采集**（对应差距 3）：`src/analyze.rs::analyze_rows` 从物化行计算 rows、NDV、
  min/max 与等宽直方图，产出可直接喂给 `CostModel` 的 `TableStats`；
  测试 `tests/analyze.rs`（3 例），并验证采集结果能驱动区间选择性。
- **列式谓词执行**（对应差距 2 的第一段）：`ArrowChunk::filter_program` 对
  Int64/Float64/Utf8/Bool 的简单比较直接在 Arrow 数组上求值，经 `arrow-select` 的
  filter kernel 产出新 batch；Arrow VM（线性与 DAG）优先走该路径，失败才回退 runtime。
  测试 `tests/arrow_vectorized.rs`（2 例，runtime 的 filter 被设为必定失败以证明走列式路径）。

仍未覆盖：Arrow 作为默认执行器、全算子向量化、按 flow 的分布式运行体。

## 7. 事务/分支与 RLS 屏障（2026-12-03）

我们的模型不是 Percolator/MVCC+lease，而是 **git 式**：只追加提交、分支是指向提交的引用、
读是快照、写是乐观提交。

- `src/txn.rs`：`CommitId`（内容寻址）+ `CommitGraph`。支持 `create_branch`、`commit_on`
  （必须包含当前 head，否则 `NonFastForward`）、`merge_write`（双父提交）、`is_ancestor` /
  `merge_base`、`begin_read`（快照）/`begin_write`（记录 base 与 expected_head）。
  写冲突不靠锁：`commit_write` 在 head 移动后直接拒绝，调用方改用 merge。
- IR 集成：`exec_plan::TxnContext{branch, base}` 挂在 `ExecutionPlan.txn`；
  编码时写成 `txn` 注解随文件往返；`PlanKey.snapshot` 参与匹配，快照不同即不共用缓存。
- RLS 屏障：`rls::check_barriers` 拒绝“屏障策略过滤器被压到 Join/Exchange 之下”的计划，
  并已接入 `ExecutionPlan::validate`，所有计划校验都会检查。

测试：`tests/txn.rs`（8 例：分支/fast-forward/非快进/合并/快照读/计划携带 base/键区分）、
`tests/rls.rs` 新增屏障用例。

## 8. 窗口算子（2026-12-03）

- `ExecOp::Window` + bitcode opcode 29；payload 约定
  `[分区数, 分区列.., 排序列数, (列, 升序).., 函数]`，函数 0=row_number、1=rank、2=dense_rank。
- VM `builtin_window`：按分区键分组（保留首次出现顺序）、组内按排序列排序、追加一列排名；
  分区内 peer 判定用排序列值，rank 跳号、dense_rank 不跳号。
- 测试：`tests/vm_window.rs`（2 例）。

### 7.1 行级补丁与合并冲突

提交携带 `Change{table,key,op}` 列表（git 式 patch）。`merge_write_checked` 合并两个分支时：
同一 `(table,key)` 且操作不同 → `TxnError::Conflict`；相同操作或不相交键 → 合并为双父提交。
测试：`tests/txn_merge.rs`（3 例：互斥键合并、同行冲突、相同操作不冲突）。

## 9. Flow 运行体 / Arrow 排序 / 去关联（2026-12-03）

- **Exchange 语义**：VM 的 `Exchange(Hash)` 不再只是拼接，而是按 payload `[桶数, 键列..]`
  做真实分区（同一键必进同一桶）；`Gather/Passthrough` 拼接，`Broadcast` 的复制留给 FlowRunner；
  Arrow DAG 的 Hash exchange 走列式分区（见 §11），不再显式报错。测试 `tests/vm_exchange.rs`（3 例）。
- **Flow 运行体**：`flow::FlowRunner` 按 exchange 依赖做拓扑排序，逐 fragment 执行；
  输出按 router 分发——`Hash` 按键哈希拆到多个目标、`Mirror` 复制、`Single/PassThrough` 取第一个；
  环路检测返回错误。测试 `tests/flow.rs`（5 例）。
- **Arrow 排序/切片**：`ArrowChunk::sort` 用类型化比较 + `take` 内核物化，
  `sort_stream` 先 `concat_batches` 做全局排序（与 Value VM 语义一致），`slice` 支持 LIMIT/OFFSET；
  Arrow DAG 已接入 Sort。测试 `tests/arrow_sort.rs`（3 例）。
- **子查询去关联**：`cascades_rules::DecorrelateExists` 把 `Filter(exists|in_subquery)`
  改写为 `SemiJoin(outer, subquery)`（payload 标记 `decorrelated`），`with_decorrelation()` 组合使用；
  悬空的子查询 group 报错。测试 `tests/decorrelation.rs`（4 例）。

## 10. 窗口分区语义修正 + spec 同步（2026-12-03）

- **分区语义修正**：分区键从 `Debug` 字符串改为原始 `Vec<Value>`（NULL 键归为同一分区、不做字符串拼接）；
  ORDER BY 按 PostgreSQL 默认处理 NULL（ASC 置后、DESC 置前），NULL 之间互为一个 peer；
  peer 判定改为逐值比较（浮点按位比较，NaN 与自身相等）；空输入直接返回空结果。
  测试 `tests/vm_window.rs` 增至 7 例（NULL 排序/分区、rank 跳号 vs dense_rank、空输入）。
- **Allium spec 同步**：新增 Branch/Commit/Change/TxnContext、Flow、TableStats、PlanKey 实体；
  PlanNode.kind 增加 semi_join/window/setop/distinct；ExecutionPlan 增加 flows/txn；
  新增 6 条规则 + 5 条不变式（提交归属分支、flow 端点、统计有序、PlanKey 完整、屏障位于 scan 之上）；
  已解决的历史 open question 删除（窗口 frame 见 §12；编码阈值、stats 版本、写-only 见 §13），
  仅保留 1 条真实的未决问题（分支合并策略）。
  `tests/spec.rs` 在 allium 可用时断言零 error/warning 与零 analyse findings。

## 11. 会话级 plan cache + Arrow exchange/window 向量化（2026-12-03）

- **会话入口**：`session::Session{catalog_version, branch, snapshot, cache}` 把计划绑定到目录版本/分支/快照，
  `plan_key` 组合三者，`cached` 命中直接返回编码结果、未命中才编码；`PlanCache::fetch` 保证一次调用只记一次
  hit/miss 并刷新 LRU。`invalidate` 在目录或分支变更后清空。测试 `tests/session.rs`（5 例）。
- **Arrow Hash exchange**：DAG 路径按 payload `[桶数, 键列..]` 在 Arrow 数组上取键值，用与 Value VM 完全相同的
  seed（`Value` 的 Debug 形式 + FNV-1a）算桶号，因此同一键在两个 VM 中必进同一桶；每桶用 `take` 内核收集行，
  多输入用 `concat_batches` 合并。测试 `tests/arrow_exchange.rs`（4 例，逐桶与 Value VM 对比）。
- **Arrow window**：`ArrowChunk::window` 解析同一 payload 后交给 `src/window.rs` 计算（物化行 →
  统一语义 → 转回 `RecordBatch`），与 Value VM 逐行一致；payload 不合法时返回 `None` 回退 runtime hook，
  因此“无 hook 必须失败”的既有约束保留。测试 `tests/arrow_window.rs`（11 例，与 Value VM 逐行对比）。
- **范围说明**：线性 Arrow VM 只额外接受 Window（缓冲式，见 §13）；两个 VM 的窗口语义已统一到 `src/window.rs`（见 §12）。

## 12. 窗口 frame / NTILE / LAG / LEAD + git 式分支语法（2026-12-03）

### 12.1 窗口语义核心

- 新增 `src/window.rs`：唯一的窗口语义实现，Value VM 与 Arrow 路径都走它
  （Arrow 侧先把 chunk 物化成行、算完再转回 `RecordBatch`，因此两条路径逐行一致）。
- payload 在原有 `[分区数, 分区列.., 排序列数, (列,升序).., 函数]` 之后追加尾段
  `[frame_mode, start_kind, start_n, end_kind, end_n, arg_column, offset]`；
  旧计划没有尾段时按 SQL 默认帧解释（有 ORDER 时 RANGE UNBOUNDED PRECEDING..CURRENT ROW，
  无 ORDER 时整个分区），因此历史 bitcode/文本计划仍可执行。
- 函数：0 row_number、1 rank、2 dense_rank、3 ntile、4 lag、5 lead、6 count、7 sum、8 avg、9 min、10 max。
  `arg_column = u32::MAX` 表示无参数（排名、`count(*)`）；`offset` 是 NTILE 桶数或 LAG/LEAD 偏移。
- frame：ROWS 全部边界组合；GROUPS 按 peer 组计数；RANGE 支持
  UNBOUNDED PRECEDING / CURRENT ROW / UNBOUNDED FOLLOWING 与**数值偏移**（PG 语义，见 §13.4）。
  空帧：count=0，其余为 NULL。
- frame 排除（EXCLUDE）：尾段第 8 个字 `exclude`（0 no_others / 1 current_row / 2 group / 3 ties，缺省 0）。
  在帧边界确定后逐行剔除：current_row 去掉当前行；group 去掉当前行及其全部 peer；
  ties 去掉 peer 但保留当前行。count(*) 与其他聚合同样遵守。
  降界属性 `exclude`（`no others` / `current row` / `group` / `ties`，下划线与空格均可）。
- 语义细节：分区键用原始 `Value` 比较（NULL 同组、NaN 行各自成组以匹配 `Value` 等值语义）；
  排序用 PG NULL 位置（ASC 置后、DESC 置前）；peer 判定按浮点位模式；布尔按 false<true 排序。
- 降界：`std.window` 新增可选属性 `frame`（rows/range/groups）、`frame_start`/`frame_end`
  （`unbounded_preceding` / `N preceding` / `current_row` / `N following` / `unbounded_following`）、
  `arg`（expr 下标，lag/lead/聚合必填）、`offset`（ntile 必填且非 0，lag/lead 默认 1）。
- 测试：`tests/vm_window.rs`（21 例）、`tests/arrow_window.rs`（13 例，逐行对比）、
  `tests/lower_ops.rs`（frame 编码/默认帧/lag 缺参/RANGE 偏移/非法 exclude 与非法排序键）。

### 12.2 git 式分支语句

参照旧 dendro（`crates/dendro-core/src/sql/mod.rs` 的 branch 拦截层），在 IR 层提供
语句解析与执行，SQL 前端只需在 sqlparser 之前调用：

```text
CREATE BRANCH [IF NOT EXISTS] <name> [FROM <branch>]
DROP BRANCH [IF EXISTS] <name>
USE BRANCH <name>
SHOW BRANCHES
MERGE BRANCH <from> INTO <into>
CHECKPOINT [AS '<message>']
REOPEN BRANCH <name>
```

- `src/branch.rs::parse` 识别上述语句（大小写不敏感、允许结尾分号、标识符可用引号/反引号），
  未命中返回 `Ok(None)` 交回 SQL 解析器；`execute` 在 `CommitGraph` 上执行并驱动 `Session`。
- 合并：祖先关系决定 up-to-date / fast-forward（移动引用，不造提交）/ 双父合并提交；
  行级合并是值感知的三方合并（见 §12.3）。`main` 不允许 DROP（`ProtectedBranch`）。
  `USE BRANCH` 切换会话并清空计划缓存，旧分支的计划不会泄漏。
  `REOPEN BRANCH` 只做存在性校验——本模型没有需要恢复的 fenced writer。
- 时间旅行：`rewrite_time_travel` 从查询中剥离 `FOR SYSTEM_TIME AS OF '<...>'`，
  `CommitGraph::resolve_as_of` 接受 16 位十六进制提交号、epoch 毫秒或 ISO-8601 UTC，
  按第一父链找不晚于该时间的提交（早于根提交返回 `None`）；结果即 `ScanSpec::as_of` 快照
  （`branch::snapshot_id`）。`Commit` 新增 `at_ms`（0 表示未记录时间，按时间检索时跳过）。
- 测试：`tests/branch.rs` 8 例（解析全语句、创建/切换/删除、SHOW 行、fast-forward/up-to-date/双父合并、
  冲突、CHECKPOINT、AS OF 提交与时间戳、时间旅行子句剥离）。
- spec：`WindowFrame`、`PlanNode.frame`、`BranchStatement` 实体与
  `BranchStatementsNameABranch` 规则已加入 spec（现拆为 `spec/logical.allium` 与
  `spec/execution.allium`）；窗口 frame 的 open question 关闭。

### 12.3 值感知的三方合并（2026-12-03）

- `Change` 现在携带 `before/after: Option<RowImage>`（`RowImage = Vec<Value>`），
  构造器 `Change::insert/update/delete`；`op_only` 仍保留给没有行镜像的旧补丁，
  合并时按保守规则处理（未知镜像的 insert/update 不视为相等）。
- `merge_changes(ours, theirs)` 改为三方：`merge_base` → `diff_from(base, tip)`
  （祖先闭包、父先子后折叠、同键后写覆盖）→ 按键归并。分叉前的变更不会重新进入合并。
- 同键两边都改：op 相同且 `after` 镜像逐值相等 → 收敛；否则冲突。
  冲突带 `base/ours/theirs` 镜像与两边 op，`TxnError::Conflicts(Vec<MergeConflict>)`
  一次性返回全部冲突（不是第一条）。`Conflict` 变体被替换。
- `merge_write_checked_with(txn, other, message, check)`：写提交前用 `MergeCheck` 校验合并后的
  整批变更（可跨表）。返回 `TxnError::InvariantViolation` 则整个 merge 不落地。
  这用于“外部实体依赖某行/某值存在”的全局不变式：行级无冲突不代表约束成立。
  `merge_write_checked` 等价于传入 `AcceptAll`。
- 测试：`tests/txn_merge.rs` 8 例（不相交合并、改 vs 删、同值收敛、同 op 不同值冲突、
  双删收敛、分叉前变更不重放、全量冲突返回、校验器拒绝跨表不变式）。

### 12.4 冲突表、RESOLVE 与按表策略（2026-12-03）

- **策略开关**：`meta::MergePolicy`（`Abort` 默认 / `Record`），按表存放在
  `meta::MergePolicyCatalog`（serde 可序列化，随 catalog 持久化）。SQL 面：
  `SET MERGE POLICY <table> ABORT|RECORD` 生成一个 catalog 变更提交（`CatalogChange::SetMergePolicy`），
  策略本身有版本、可审计。`merge_write_policy` 按**目标分支** head 处生效的策略判定；
  只要有一个 `Abort` 表的冲突，整个 merge 失败（不会部分落表）。
  `merge_write_recorded` 保留为“无视策略、全部记录”的显式入口，
  `merge_write_checked` 保留为“无视策略、全部拒绝”的入口。
- **持久化与恢复**：`CommitGraph::catalog_at(branch)` = 已安装的 base catalog +
  该分支第一父链上的 catalog 变更，即引擎应持久化的快照；`install_catalog(snapshot)`
  在启动时装载，分支提交再叠加（重复安装幂等）。策略按分支生效：
  在 feature 上 `SET MERGE POLICY` 不影响 main。
- **catalog 三方合并**：合并时对 `catalog_at(base/ours/theirs)` 做值级三方比较：
  只有一侧改变 → 取该侧；两侧改成同值 → 收敛为一条；两侧改成不同值 →
  由**独立的 catalog 冲突策略**裁定（不能用表策略：表策略本身正是被合并的值）：
  `Abort`（默认）整体失败、`Record` 写入合并提交（`Commit.catalog_conflicts`）、
  `LAST_WRITER_WINS` 取更新的一次策略变更。策略由
  `SET CATALOG CONFLICT POLICY ABORT|RECORD|LWW` 设置并作为 catalog 提交持久化。
  合并后的 catalog 变更写入 merge 提交（`Commit.catalog`），所以源分支的策略会随 merge
  进入目标分支，并在后续 `catalog_at` 中生效。
- **全局冲突策略同样三方合并**：`catalog_conflict_policy`（`SET CATALOG CONFLICT POLICY`）
  也按 base/ours/theirs 比较：一侧改变取该侧、同值收敛、分歧时按**目标分支合并前的**冲突策略
  裁定（Record 记录、LWW 取更新的策略变更、Abort 中止）。
- **三态存储**：catalog 条目区分“未设置”和“显式 Abort”。`MergePolicyCatalog`
  保留原始值（`raw(table)` / `conflict_policy_raw()`），`get` 仍返回有效值（缺省 Abort）；
  三方合并比较的是原始值，因此 `SET ... ABORT` 本身是一次真实变更，可以与
  Record/LWW 构成冲突，Abort 分支现在可达。全局冲突策略字段用
  `Option<MergePolicy>` + `skip_serializing_if`，旧快照没有该字段时仍是“未设置”。
- **catalog 冲突解决**：`SHOW CATALOG CONFLICTS` 列出未决项；
  `RESOLVE CATALOG <table>[,<table>...] WITH OURS|THEIRS|ABORT|RECORD|LWW`
  生成**一个**解决提交（`CatalogResolution`），支持批量；`OURS` 不写变更，
  其余写 `CatalogChange::SetMergePolicy`。
  未决集合由 `CommitGraph::catalog_conflicts(branch)` 沿第一父链回放得到。
- **审计**：`SHOW CATALOG HISTORY [SINCE <ms>] [UNTIL <ms>]` 按第一父链从旧到新列出
  catalog 变更（`commit`、`table`（`None` 表示全局冲突策略）、`policy`
  （`None` 表示清除）、`at_ms`），可按 epoch 毫秒过滤，直接与
  `catalog_at_commit`/`AS OF` 对照。
- **取消设置**：`CLEAR MERGE POLICY <table>` / `CLEAR CATALOG CONFLICT POLICY` 把条目恢复为
  “从未设置”（`raw = None`），并作为 `ClearMergePolicy`/`ClearCatalogConflictPolicy`
  变更进入历史；三方合并会把源分支的清除传播到目标分支。
- **统一解决**：`RESOLVE ALL WITH OURS|THEIRS` 在一个提交里同时清掉所有行冲突与 catalog
  冲突（行按镜像写 update/insert/delete，catalog 按 `Keep`/`Set`/`Clear`），
  `affected` 为两者之和。`RESOLVE ALL WITH (<row values>)` 把同一行镜像写到所有冲突行
  （已有行 update、缺失行 insert），**不触碰 catalog 冲突**（行字面量无法描述策略），
  `affected` 仅为行数。
- **LAST_WRITER_WINS**：新增第三档策略，按**产生该行变更的提交**的 `(at_ms, commit id)`
  确定性择一（不是按分支 tip，避免策略提交把时间戳带偏），冲突直接转成赢家的
  `Change`、不落冲突表。  时间戳缺失（0）或两侧相同则退化为按 commit id 决胜，
  这一点有显式测试（0 与相同时间戳两种输入）；时间戳与 id 顺序相反的两个方向
  也各有测试，证明时间优先、id 只在并列时使用。它是有意的丢写语义，
  只应在可接受覆盖的表上显式开启。
- **落表**：`BranchStatement::Merge` 改走 `CommitGraph::merge_write_policy`——`Record` 表的冲突
  写进合并提交的 `conflicts` 字段；冲突键保留目标分支（ours）的行，非冲突键正常应用。
  合并提交 + 冲突列表就是“冲突表”的版本化来源，不需要额外物理表。
- **查询**：`SHOW CONFLICTS` 返回 `ConflictRow{table,key,base,ours,theirs}`（行镜像渲染为文本）；
  `CommitGraph::conflicts(branch)` 沿第一父链回放：合并提交写入冲突，`resolutions` 删除冲突，
  得到当前活跃集合。
- **RESOLVE**：`RESOLVE <table> <key> WITH OURS|THEIRS|DELETE|(<row values>)`
  在当前会话分支上生成一个解决提交：
  - `OURS`：不产生数据变更，只记录解决（合并时已保留 ours）；
  - `THEIRS`：按对方镜像写 update/insert/delete；
  - `DELETE`：删除该行（需要 ours/base 镜像作为 before）；
  - `(<values>)`：写显式行镜像（update 或 insert）。
  行字面量支持 `NULL`、`true/false`、整数、浮点、单/双引号字符串（`''` 转义）。
- **语义细节**：折叠历史时，未解决的冲突会“钉住” ours（`conflict_pin`），防止第二父链的
  变更在 `row_at`/`diff_from` 中覆盖目标分支；解决提交在其后应用，因此最终值正确。
- 测试：`tests/branch.rs` 21 例（含落表 + SHOW、THEIRS/OURS 解决、行字面量与未知冲突、
  默认 Abort、混合策略全量失败与切换、SET MERGE POLICY 解析、catalog 变更随 merge 传递、
  同值收敛、catalog 冲突中止、LWW 双向择新），`tests/txn_merge.rs` 8 例。

### 12.5 合并/冲突测试矩阵（2026-12-03 核查）

| 维度 | 用例 | 覆盖测试 |
|---|---|---|
| 行三方合并 | 不相交、同值收敛、同 op 不同值、op 不同、双删、分叉前变更不重放 | `tests/txn_merge.rs` 1–6 |
| 冲突返回 | 一次返回全部冲突 | `every_conflict_is_reported` |
| 不变式钩子 | checked 路径拒绝、recorded 路径同样校验且不写提交 | `merge_validator_can_reject_cross_table_invariant_breaks`、`recorded_merge_runs_the_invariant_check` |
| 写入模式 | checked 无视 Record（仍 abort）、recorded 无视 Abort（仍记录）、默认 Abort | `checked_merge_aborts_even_when_the_table_records_conflicts`、`recorded_merge_ignores_the_abort_policy`、`merge_policy_defaults_to_abort` |
| 落表与查询 | MERGE 记录冲突、SHOW CONFLICTS（含 base/ours/theirs 镜像） | `merge_reports_row_conflicts`、`show_conflicts_includes_the_base_image` |
| RESOLVE | OURS、THEIRS（更新）、THEIRS（删除）、DELETE、行字面量、未知冲突、部分解决、catalog CLEAR | `resolve_*`、`resolving_one_conflict_leaves_the_others_active` |
| 按表策略 | 混合 Abort/Record 全量失败、策略切换、分支隔离 | `per_table_policy_mixes_abort_and_record`、`set_merge_policy_parses_and_applies` |
| LWW | 时间缺失、时间并列、时间优先（id 顺序双向相反）、update vs delete（两向）、insert vs insert / insert vs delete | LWW 相关 6 例（`lww_*`、`last_writer_wins_*`） |
| catalog 合并 | 源侧变更传递、同值收敛、冲突记录 + SHOW + RESOLVE、LWW 自动择新、显式设置策略、ours 保留、不相交并集、安装 base+delta、合并后影响后续 merge、全局冲突策略三方合并（传递/收敛/记录/批量含 POLICY/LWW 择新）、显式 Abort 三态 | catalog 相关用例：`catalog_*`、`global_*`、`explicit_*`、`clear_*`、`resolve_catalog_*`、`batch_*` |
| 批量解决 | `RESOLVE ALL`（OURS/THEIRS/行字面量）、`RESOLVE CATALOG 1,2`、`RESOLVE CATALOG POLICY,1` | `resolve_all_*`、`batch_resolve_catalog_*` |
| 审计与清除 | `CLEAR` 恢复 unset + 合并传播、`SHOW CATALOG HISTORY`（含 SINCE/UNTIL） | `clear_*`、`catalog_history_filters_by_time` |
| 持久化 | 策略变更是 catalog 提交、serde 往返、install 幂等 | `merge_policy_is_a_versioned_catalog_commit`、`catalog_snapshot_roundtrips_through_serde`、`installed_base_catalog_composes_with_branch_deltas` |

截至本次核查（2026-12-03）：`cargo test --workspace` 75 个测试二进制 / 433 例全绿，
clippy 零告警，`allium check`/`analyse` 零 error/warning/findings。

已补齐（按时间顺序）：

- LWW 的 insert-vs-insert / insert-vs-delete、解决后再次冲突、多冲突 SHOW 排序、AS OF 组合；
- catalog 级 `RESOLVE`、`Abort` 下的显式中止、批量 `RESOLVE CATALOG`、`SHOW CATALOG HISTORY`；
- 显式 Abort 三态存储、`CLEAR` 取消设置（含合并传播）、历史 `SINCE`/`UNTIL` 过滤；
- `RESOLVE ALL`（OURS/THEIRS/行字面量）混合批量解决。

已知未覆盖（不属于当前回归风险，按影响排序）：

1. **行镜像不做 schema 校验**：`CommitGraph` 不持有列定义，`WITH (<values>)` 的列数/类型
   由写入方保证；形状错误的镜像会原样进入历史，读取方/引擎需自行校验。
2. **`RESOLVE ALL` 无批量 `DELETE`**：`WITH DELETE` 只适用于单行 `RESOLVE`；
   批量删除需要逐行执行或后续增加 `RESOLVE ALL WITH DELETE`。
3. **`merge_write`（unchecked）对 catalog 冲突静默保留 ours**：不记录冲突、不生成可
   `RESOLVE` 的条目；需要审计/解决应使用 `merge_write_policy` 或 recorded 入口。
4. **`RESOLVE CATALOG 1,2 WITH X` 共用同一选择**：同一语句不能对每个条目选不同策略，
   需要多次语句。
5. **历史查询维度有限**：`SHOW CATALOG HISTORY` 只走第一父链，过滤只支持 epoch 毫秒
   （`SINCE`/`UNTIL`），没有提交区间或 `AS OF` 参数。
6. **冲突解决是会话分支本地操作**：必须先 `USE BRANCH`，没有跨分支 resolve。

语义备注（不是缺口，已有测试）：

- LWW 的先后由产生变更的提交 `(at_ms, commit id)` 决定；未记录时间或并列时退化为 commit id，
  这是有意的确定性规则；
- catalog 冲突的裁定使用目标分支**合并前**的全局冲突策略，因此显式 Abort 的冲突会中止，
  而 Record/LWW 会记录/自动择新。

## 13. 统计版本 / 统计驱动编码 / 线性 Arrow Window / RANGE 偏移（2026-12-03）

### 13.1 统计可更新，版本进计划键

- `meta::StatsCatalog`：`upsert(table, TableStats)` 写入并递增 `version`，
  `remove` 成功时同样递增；`ANALYZE`/引擎侧刷新都走这里。
- `PlanKey` 新增 `stats_version`（默认 0，`with_stats_version` 可钉）；`matches` 要求相等，
  所以用旧统计算出的计划不会命中缓存。
- `Session` 持有 `stats_version`：`set_stats_version` 值变化时清空 `PlanCache`，
  `plan_key` 自动带上该版本。测试：`tests/stats_version.rs`（4 例）。

### 13.2 编码按统计选

- `payload::choose_encoding_from_stats(rows, ndv, &ColumnStats)`：`ndv*4 < rows` 选字典；
  否则用 `ColumnStats::value_bits()`（min/max 跨度，负区间按跨度而非绝对值）判断 8 位内可 bitpack；
  其余 Plain。规划器应优先用它，不再传“猜的宽度”。`choose_encoding` 保留为低层入口。
- `ColumnStats::value_bits` 用 `u64` 环绕减法计算 `max-min`，`-100..=100` 得到 8 位。

### 13.3 线性 Arrow VM 支持 Window（缓冲式）

- `ArrowVm::execute`（线性链）遇到 Window 时改走 `execute_buffered`：先把 source 全部收进内存，
  顺序执行 Filter/Project/Limit，Window 处 `concat` 后调用统一语义，再把结果流式推给 sink。
- 语义不变：payload 不合法仍回退 runtime hook；无 hook 时依旧 fail-closed（`tests/arrow_window_hook.rs`）。
- Window 是流水线断点，所以线性路径对它是“有界缓冲”，不是逐 chunk 流式；帧内聚合目前
  每行重算（正确性优先，最坏 O(n²)），前缀和/滑动窗口属于后续性能优化。

### 13.4 RANGE 数值偏移（PG 规则）

- `RANGE BETWEEN n PRECEDING/FOLLOWING` 中 `n` 是**值偏移**而不是行数：
  要求恰好一个 ORDER BY 列，且该列值为数值（Int/Float）；否则报错。
- 方向：升序时 `PRECEDING` 取 `value >= current - n`，降序时取 `value <= current + n`；
  `FOLLOWING` 对称。
- NULL：当前行排序值为 NULL 时帧就是它的 peer 组（NULL 无法加减偏移）；
  当前行非 NULL 时 NULL 行不在帧内。
- payload：RANGE 数值偏移在 exclude 字之后追加 4 个字（start/end 的 f64 位模式，各 2 字）；
  没有数值偏移时保持 8 字尾段，旧计划不受影响。
- 降界：`frame_start = "15 preceding"`（小数允许）等；ROWS/GROUPS 仍要求非负整数。
- 测试：`tests/vm_window.rs` 的升/降序、NULL peer、单排序键用例；
  `tests/arrow_window.rs` 逐行对比；`tests/lower_ops.rs` 数值偏移降界与“多排序键拒绝”。

### 13.5 写-only / tombstone 决策

IR **保留逻辑 DML**（`ChangeOp::{Insert,Update,Delete}`、`ExecOp::Dml` 与 `DmlSpec`），
不把 UPDATE/DELETE 提前降成 append-only mutation；具体存储形态（tombstone、delete vector、
覆盖写）由各数据库实现决定。IR 只承诺逻辑语义与冲突检测。spec 已用 `DmlStatement` 实体记录该决策。
