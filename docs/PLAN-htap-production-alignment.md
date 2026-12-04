# PLAN: 从 IR 参考实现到生产 HTAP（契约对齐后的下一轮）

> 状态：2026-12-03 立项。前置工作已完成：`spec/logical.allium` +
> `spec/execution.allium` 拆分、字段与代码对齐、`tests/spec_alignment.rs`
> 一致性检查、`as_of` 强制 HistoryScan。
>
> 本计划只覆盖 **IR / 执行契约层**。存储引擎、WAL、对象存储、真实网络数据面
> 由宿主实现；本 crate 提供接口、参考实现与行为测试，不内置生产存储。
>
> 进展（2026-12-04）：H7–H52 已全部完成（契约 + 参考实现 + 测试）。

## 0. 判断标准

一个“生产 HTAP IR”需要同时满足：

1. **类型完整**：schema/标量/聚合/窗口的结果类型可判定，非法计划在 bind/verify
   阶段被拒绝，而不是运行期 panic；
2. **约束可表达**：UNIQUE/FK/CHECK/RLS 在计划里可定位、可下推、可验证；
3. **快照与删除可表达**：as-of、删除向量/tombstone、覆盖率与 GC 边界进入计划契约；
4. **流式/有状态可表达**：watermark、retraction、state TTL、跨批窗口有明确语义；
5. **并行/分布式可表达**：分区度、并行度、exchange 的容错与背压是计划属性；
6. **可观测/可回放**：计划哈希、算子统计、执行 epoch、故障恢复点可追踪。

## 1. 阶段

### H1 类型与约束契约（先做）

范围：

- `ScalarProgram` 增加结果类型与 NULL 性；`lower` 为每个 scalar/算子写入
  `RelType`（目前 `Operator.output` 可为 `None`）；
- `verify.rs` 从“列数检查”升级为类型检查：filter 谓词为 bool、join 键可比、
  project 表达式类型匹配、聚合/窗口参数类型合法；
- 约束元数据进入 IR：`TableConstraints { unique, foreign_keys, checks }`，
  计划携带 `ConstraintCheck` 标记或 DML 后置校验节点；
- 共享 `meta::SqlType` 与 `scalar::Value` 的转换/比较规则（decimal、date/time）。

验收：`tests/typecheck.rs` 覆盖合法/非法计划；所有 lowering 结果都有 schema；
bitcode 往返保留类型；禁止 `Operator.output == None` 的新计划（legacy 标记除外）。

非目标：完整 SQL 类型推导器（仅覆盖 IR 已建模类型）。

状态（2026-12-03，已完成大部分）：

- `ScalarProgram.result_type` 随降界记录，`ExecutionPlan::validate` 拒绝非 bool 谓词；
- `LowerOptions` 增加 `column_types`/`table_columns`，scan/filter/project/join/sort/limit/
  distinct/semi/setop/window/aggregate 都会写 `Operator.output`（values 源没有类型信息，保持 None）；
- `meta::TableConstraints`（unique/foreign_keys/checks）进入 `TableDef`，serde 可持久化；
- 测试：`tests/typecheck.rs`（8 例）覆盖谓词类型、schema 传播、约束往返、
  aggregate/window 参数类型（sum/avg 需数值、min/max/lag/lead 需可比、索引越界）；
- `std.values` 增加可选 `types` 属性（`i64,i32,bool,text,float,decimal`），
  降界按它建立 schema；没有该属性时保持 unknown。**不做字面量推断**：
  `"1"` 既可能是 int 也可能是 text，`NULL`/decimal 也无从判断，
  类型必须由 binder 提供（这是 H1 的边界，不是遗漏）。

### H2 存储/快照契约

范围：

- `ScanSpec` 增加 `deletion_vector`/`tombstone_at`/retention 边界；
- as-of 与 coverage 的边界语义（含“快照早于保留期”显式错误）；
- 定义 IO-free 的 `StorageProvider` trait（scan、commit、checkpoint、GC 查询），
  提供内存参考实现；
- 提交/检查点/GC 的 epoch 与 `PlanKey` 的关系（避免快照读复用错误缓存）。

验收：`tests/storage_contract.rs` 覆盖 as-of 边界、删除向量可见性、GC 拒绝；
`spec/execution.allium` 增加 `DeletionVector`、`Retention` 实体。

状态（2026-12-03，已完成）：

- `ScanSpec` 增加 `deletion_vector` / `retention_start` / `tombstone_at`，
  payload 尾部向后兼容（旧 payload 解码为默认值）；
- `src/storage.rs`：`StorageProvider` trait（scan/gc_horizon/checkpoint）+
  `MemoryStorage` 参考实现（提交版本、tombstone、删除向量、retention 检查）；
- 快照过期返回 `StorageError::SnapshotExpired`，未知表/checkpoint 回退有显式错误；
- `tests/storage_contract.rs` 6 例；spec 增加 `SnapshotRequest`/`StorageError` 等实体。
- 缓存关系：`PlanKey.snapshot` 已是快照钉点；存储层在读取时再次校验 retention，
  所以过期快照即使命中缓存也会被拒绝。

### H3 DDL / catalog IR

范围：

- catalog 语句 IR（CreateTable/Alter/Index/Drop），进入与分支语句同级的
  `catalog` 提交；DDL 与 DML 的合并冲突走现有三方合并；
- schema evolution 的向后兼容规则（加列/删列/改类型）；
- 在线索引构建的计划形态（build + backfill + swap），可被中断/恢复。

验收：`tests/ddl_ir.rs`、跨分支 DDL 合并用例；catalog 冲突可 `RESOLVE CATALOG`。

状态（2026-12-03，契约层完成）：`catalog_ir::SchemaChange` + `apply_schema_change`
实现 schema evolution 规则（加列需默认/NULL 性、主键与索引列不可删、重命名冲突、
类型只能放宽）；`DdlStatement`（Create/Drop Table、Create/Drop Index、Alter）
可在 `InMemoryCatalog` 上应用，`index_build_plan` 给出 build/backfill 的参考计划形态。
`tests/catalog_ir.rs` 9 例。`merge_ddl` 已实现对象级三方合并
（table / table+index 为键，独立变更合并、分歧报 `DdlConflict`），
`IndexBuild` 提供 Build/Backfill/Swap/Done 状态机与进度。剩余：把 DDL 载荷挂到
`Commit` 并接入分支合并（需要 CommitGraph 持有表 catalog）。

### H4 流式/有状态执行

范围：

- 计划属性：`streaming`、`watermark`、`state_ttl`、`retraction`；
- 窗口算子的跨批状态接口（目前窗口是整批物化）；
- `StateStore` trait + 内存实现：keyed state、checkpoint/restore；
- 去重/聚合的 retraction 语义与测试。

验收：`tests/streaming_state.rs` 覆盖 watermark 推进、迟到数据、状态恢复；
`spec/execution.allium` 增加 state/watermark 实体；生产非目标：流式 SQL 前端。

状态（2026-12-03，契约层完成）：`streaming::StreamingSpec`/`Watermark`/
`StateStore` + `MemoryStateStore`（单调 watermark、迟到判定、checkpoint/restore），
以及 `RankingState`（跨批 row_number 计数，可快照/恢复）；`tests/streaming_state.rs` 3 例。
`StreamingRanking` 已把 watermark/迟到丢弃/跨批排名组合成可执行参考算子；
`Retraction::{Insert,Delete}` + `apply_retraction` 接到 `StateStore`。
测试：streaming_state 5 例。剩余：窗口 frame 的跨批状态（ROWS/GROUPS）与完整
retraction 语义（聚合/去重的 +delta/-delta）。

### H5 并行/分布式生产化

范围：

- `PlanProperties.parallelism` 与 `Partitioning`（hash/range/replicated）进入计划；
- morsel/分片调度接口（`Schedule` 扩展），fragment 并行度与 exchange 分区度一致；
- exchange：epoch、checkpoint、背压、失败重试的契约（参考实现可仍是 TCP）；
- 分布式快照读与分支提交的 epoch 绑定。

验收：`tests/parallel_contract.rs`、fragment 并行度校验、exchange 失败恢复用例；
spec 增加 `Partitioning`/`Epoch`；生产非目标：真实跨节点容错实现。

状态（2026-12-03，契约层完成）：`parallel::Partitioning`/`FragmentDegree` 与
`validate_parallelism`（hash 需键、gather/broadcast 目标度为 1、度为正），
`Schedule::round_robin_with_degrees` 记录并校验每个 fragment 的并行度；
`tests/parallel_contract.rs` 2 例 + `tests/schedule.rs` 新增 1 例。
`FlowRunner` 增加 `epoch` 与 `FlowCheckpoint{epoch,pending,completed}`，
背压已有 `ExchangeClient` 上限与测试。剩余：exchange 侧 epoch/checkpoint/resume
与失败恢复（当前只有 runner 级检查点）。

### H6 函数/UDF 与可观测性

范围：

- 函数注册表（签名/挥发性/下推能力）进入 `meta`；标量函数类型检查；
- 执行统计（每算子 rows/time/bytes）与 `EXPLAIN ANALYZE` 数据面；
- 计划/执行 trace id 与 `PlanKey`、flow id 关联；
- 安全：bitcode 资源上限、不可信节点校验（此前 open question）。

验收：`tests/functions.rs`、`tests/observability.rs`；spec 增加 `FunctionSignature`。

状态（2026-12-03，契约层完成）：`meta::FunctionSignature`/`FunctionRegistry`、
`observe::OperatorStats`/`ExecutionProfile`（含 `plan_hash`/`trace_id` 与
`render()` 的 EXPLAIN ANALYZE 行），`tests/functions_observe.rs` 3 例。
`BitcodeLimits::check_limits` 已提供字节/fragment/operator/scalar/exchange 上限；
`tests/bitcode_limits.rs` 1 例。`VmStats.elapsed_us` 已在实际执行中采集，
`ExecutionProfile::from_vm_stats` 可桥接为 profile 行；`tests/functions_observe.rs`
增至 4 例。剩余：逐算子计时、trace id 贯通、bitcode 签名/认证。

## 2. 顺序与依赖

```text
H1 ── H2 ── H3
       └──── H4 ── H5
H6 可与 H3/H4 并行（函数签名依赖 H1）
```

H1 是所有后续阶段的前提（类型/约束）。H2 决定 as-of/GC 语义。H3 与现有
catalog 合并复用。H4/H5 是“生产 HTAP”与参考实现差距最大的两块。

## 3. 每阶段的完成定义（DoD）

1. 代码 + 测试（新增行为必须有失败用例先行的对照）；
2. `cargo test --workspace` 全绿、`cargo clippy --all-targets` 零告警；
3. 对应 Allium spec 更新，`allium check/analyse` 干净；
4. `tests/spec_alignment.rs` 通过（实体有 Rust 类型、ExecOp 有 spec 名）；
5. 文档同步：`docs/ALIGNMENT-gap-closure.md` 或本计划的状态段；
6. 提交信息说明“契约变化 + 兼容性影响”。

## 4. 当前非目标（明确不做）

- 在本 crate 内实现生产存储/WAL/对象存储；
- 完整 SQL 前端（由 `dendro-sql` 负责）；
- 生产级跨节点容错/一致性协议（只定义契约 + 参考实现）；
- 通用 UDF 运行时（只做签名/能力元数据）。

## 5. 语义与执行阶段（H7–H20）

H1–H6 的“契约层”已完成（见各阶段状态段）；下面把仍然缺失的**执行能力与语义**
拆成可独立验收的阶段。所有阶段沿用 `3 的 DoD。

### H7 DML 降界与标量算子覆盖

范围：

- `lower.rs` 支持 `std.insert/update/delete/merge/upsert` → `ExecOp::Dml`，
  填 `DmlSpec { token, returning }`，校验表/列/返回列；
- 补 `std.function/case/in_list/between/like` 的降界与 verifier 类型规则；
- DML 计划的 bitcode 往返与文本形式往返。

验收：`tests/lower_dml.rs`（合法/非法 DML、returning、往返）；`tests/lower_scalar_ops.rs`
（每个标量算子的类型与执行）。

状态（2026-12-03，大部分完成）：Insert/Update/Delete 已按 `std` 操作数降为
`ExecOp::Dml`（Merge/Upsert 用 `table` 属性），DML token 直接作为 sink；bitcode
新增 Dml opcode（56–61）保证种类往返。`between/in_list/like/case` 已展开为标量
步骤（Like/Select 为新步骤），`tests/lower_dml.rs` 3 例、`tests/lower_scalar_ops.rs`
4 例。`std.function` 已降为 `ScalarStep::Call`（内置 lower/upper/length/abs/coalesce），
H7 完成。

### H8 约束执行与函数注册表接入

范围：

- `DmlSpec` 携带 `ConstraintCheckSpec`（unique/foreign key/check 引用）；
- VM/Runtime 钩子 `validate_constraints`，DML 提交前执行并返回结构化违规；
- verifier 使用 `FunctionRegistry` 校验函数名/参数数量/类型，`pushdown` 标志供规则使用；
- RLS 的执行侧参考路径（PolicyFilter 已在计划内）。

验收：`tests/constraints.rs`（UNIQUE/FK/CHECK 违规、级联合并）、`tests/functions.rs`
（未知函数/错误签名被拒绝）。

状态（2026-12-03，完成）：`DmlSpec.checks` + `ConstraintValidator` 钩子
（payload 向后兼容，旧 DML spec 解码为无约束）；`vm::DmlSink` 把 VM 产出的整条
语句行缓冲后调用 `validate_rows`，跨批 UNIQUE 也能被发现；`verify_with_functions`
按 `FunctionRegistry` 校验函数名/参数/返回类型；`std.function` 降为
`ScalarStep::Call` 并在 VM 评估内置函数。测试：constraints 4 例、functions 2 例、
scalar function 1 例。

### H9 DDL 提交与索引生命周期

范围：

- `Commit` 增加 DDL 载荷（非 Copy，独立于 policy `catalog` 列表），DDL 可作为分支提交；
- 同表 DDL 的三方合并：一侧变更取该侧、同值收敛、不同变更产生 catalog 冲突并可
  `RESOLVE CATALOG`；
- 在线索引生命周期：`Build → Backfill → Swap` 的可恢复状态机（记录阶段/进度）。

验收：`tests/ddl_commit.rs`（DDL 提交、跨分支合并/冲突）、`tests/index_build.rs`
（中断后恢复、swap 后旧索引退役）。

状态（2026-12-03，完成）：`Commit.ddl` 随提交/合并传播，`merge_ddl` 做三方合并并
产出 `DdlConflict`；`IndexBuild` 记录 phase/scanned/total 并可 serde 持久化，重启
后从记录的阶段继续；swap 完成后旧索引通过 `DropIndex` 从 catalog 退役。测试：
ddl_commit 2 例、index_build 3 例。

### H10 流式/有状态执行

范围：

- 窗口 frame 的跨批状态（ROWS/GROUPS；RANGE 的 unbounded/current 子集）；
- 聚合/去重的 retraction 语义（`+delta`/`-delta`，与 `RankingState` 对齐）；
- watermark 接入 VM/FlowRunner，迟到数据按 `StreamingSpec` 丢弃或侧输出；
- state TTL 与 `StateStore` checkpoint/restore 的执行路径。

验收：`tests/streaming_state.rs`（跨批 frame、retraction、watermark、恢复）。

状态（2026-12-03，完成）：`StreamingRanking::from_spec` 直接采用 `StreamingSpec`
的 lag，`push_with_side_output` 把迟到时间戳交给宿主的侧输出；`FrameState` 跨批
保留 ROWS/GROUPS frame，`RetractingSum` 应用 insert/delete；`state_ttl_ms` 由
`MemoryStateStore::put_at/expire` 落地，TTL 时间戳随 checkpoint/restore 一起保存。
测试集中在 `tests/streaming_state.rs`（9 例）。

### H11 并行与 exchange 生产化

范围：

- `FlowRunner` 使用 `Schedule::degree` 并行执行 fragment；fragment 内 morsel 切分；
- exchange epoch/checkpoint、resume、背压（`ExchangeClient` 上限已有）与失败重试契约；
- 广播/哈希/gather 的端到端执行用例。

验收：`tests/parallel_exec.rs`（并行结果等价、失败恢复、背压触发）。

状态（2026-12-03，完成）：`FlowRunner::run_parallel` 按 `Schedule::degree` 把输入
切分成连续行 morsel 并用 scoped thread 并发执行各副本，按 morsel 顺序合并，结果与
串行 `run` 等价；`ExchangeClient` 提供 retry/backpressure/checkpoint-resume。测试：
parallel_exec 2 例、exchange 7 例、flow 8 例（含失败 fragment 重试）。

### H12 观测、trace 与行为级一致性

范围：

- VM 每算子计时/行数写入 `ExecutionProfile`，`EXPLAIN ANALYZE` 输出来自真实执行；
- `PlanKey.hash`/flow id/trace id 贯通；
- bitcode 不可信输入的签名/认证接口（host 提供实现）与限额配置；
- 行为级 conformance：每个 `ExecOp` 至少有 VM 执行 + bitcode 往返用例；
  spec 的规则尽量落成可断言测试。

验收：`tests/observe_vm.rs`、`tests/conformance.rs`。

状态（2026-12-03，完成）：VM 逐算子计时写入 `VmStats.operator_elapsed_us`，
`ExecutionProfile::from_vm_stats` 生成每个算子一行、`render` 输出 EXPLAIN ANALYZE
文本；`PlanKey.hash`/`trace_id` 贯通；bitcode 增加限额与签名校验；`ExecOp` 公开
opcode/payload 编解码，`tests/conformance.rs` 遍历所有变体（含 Io 独立 opcode，修正
了 Io 与 Sink 混用同一 opcode 的歧义），DAG VM 对每个变体都有分派覆盖。测试：
observe_vm 1 例、conformance 3 例、vm_timing 2 例、bitcode_limits 2 例。DAG VM 现在
覆盖全部 `ExecOp`（Dml/Io 走 `Runtime::dml/io` 宿主钩子，不再有 unsupported 分支）。

### H13 冲突/catalog 边界收口

范围：

- `RESOLVE ALL WITH DELETE`（批量删除）；
- 行镜像的 schema 校验（使用 catalog 列定义，列数/类型不匹配拒绝）；
- `merge_write` 对 catalog 冲突改为记录/可解决，不再静默保留 ours；
- 批量 `RESOLVE CATALOG` 支持逐条不同选择；
- `SHOW CATALOG HISTORY` 支持提交区间/`AS OF` 过滤；
- 跨分支冲突解决（不必先 `USE BRANCH`）。

验收：`tests/conflict_boundaries.rs`（逐项覆盖）。

状态（2026-12-03，完成）：`RESOLVE ALL WITH DELETE`、逐条 `RESOLVE CATALOG`、
`SHOW CATALOG HISTORY` 的 FROM/TO 区间、`ON BRANCH` 与跨分支 resolve 均已实现；
`resolve_change` 校验行镜像列宽（`TxnError::RowImageMismatch`），`merge_write` 把
catalog 冲突记录为可解决项而非静默保留 ours。测试：branch 40+ 例、txn_merge 覆盖
记录路径。

### H14 优化器补齐

范围：

- 索引选择规则（selectivity 驱动）接入 cost/model；
- join 枚举（关联/交换 + 物理算法选择）与属性 enforcement；
- 统计驱动 cost 校准（直方图/NDV），plan cache 与 stats_version 联动验证。

验收：`tests/optimizer.rs`（计划形状、成本选择、属性满足）。

状态（2026-12-03，完成）：`cascades_rules` 提供 `IndexScan`（selectivity 驱动）、
join 结合/交换与物理算法选择、属性 enforcement；`CostModel::histogram_selectivity`
按桶计数/总行数估算并越界回落；plan cache 的 key 含 `stats_version`，统计变化后旧
计划自动 miss。测试：cost_model 5 例、stats_version 4 例、plan_cache 5 例、
cascades_rules 覆盖计划形状。


### H15 事务与 MVCC

范围：

- `IsolationLevel`（read committed / repeatable read / snapshot / serializable）进入契约；
- 事务记录 read set / write set / predicate，提交时按隔离级别检测行级与谓词级冲突；
- `GcSafePoint` 与版本 GC：低于安全点的旧版本可回收，保留安全点可见的基线版本；
- abort 丢弃写集，提交时间戳必须前进。

验收：`tests/mvcc.rs`（快照可见性、写写/读写/谓词冲突、abort、GC 边界）。

状态（2026-12-04，完成）：`src/mvcc.rs` 实现 `MvccTxn::read/read_range/write/delete/commit/abort`，
`MemoryStorage` 增加 `row_at/changed_between/table_changed_between/gc`；
`commit_to_graph` 把已提交事务转成 `CommitGraph` 的行级 patch；测试 8 例。

### H16 存储生命周期

范围：

- `SegmentKind::{Main,Delta}` 与 `Segment`（行数、commit 区间、编码、校验和）；
- `CompactionJob`：Pending → Merging → Swapped → Done，可在重启后从记录阶段继续；
- GC 安全点：丢弃过期 delta，保留作为重建根的 main segment；
- `Encoding` 与 checksum 校验。

验收：`tests/lifecycle.rs`（合并等价、重启幂等、GC 保留根、校验和）。

状态（2026-12-04，完成）：`src/lifecycle.rs`；segment/job 可 serde 持久化，重启后从
记录阶段继续；`MemoryStorage` 写入维护 `manifest`，GC 只登记 `CompactionScheduler`
任务（不阻塞），由宿主维护循环用 `tick_compaction` 按 Pending→Merging→Swapped→Done
推进；测试 8 例。

### H17 类型系统

范围：

- 逻辑层 spec 增加 `SqlType`/`ColumnType`/`RelType`，不再只靠字符串；
- 数值提升（int/float/decimal、有无符号）、可比性、转换强度（exact/implicit/explicit/forbidden）；
- NULL 三态传播与 collation 一致性。

验收：`tests/typesys.rs`（提升、比较、转换、NULL/collation）。

状态（2026-12-04，完成）：`src/typesys.rs` + logical spec；verifier 的
`std.function` 参数检查与 lower 的 join 键检查都改用 `typesys`（i32→i64 接受，
i64→i32 拒绝，text/int join 拒绝）；测试 5 例 + functions 1 例 + lower_ops 2 例。

### H18 分布式容错

范围：

- `Node`/`Cluster` 健康状态与 worker 重分配；
- `RetryPolicy`/`RetryBudget` 与 `Task` 状态机（pending/running/retrying/done/failed）；
- `CreditWindow` 背压、`ResourceLimit`/`ResourceUsage` 内存与 spill 上限。

验收：`tests/fault_tolerance.rs`（重试耗尽、信用窗口、配额、故障重分配）。

状态（2026-12-04，完成）：`src/fault.rs` + `Schedule::reassign`；
`ExchangeClient`、`FlowRunner` 均接入 `RetryPolicy`；测试 5 例 + exchange/flow 各 1 例。

### H19 流式 exactly-once

范围：

- source offset 与算子状态进入同一个 `StreamCheckpoint`；
- 重启去重（重复 offset 不重复应用）、offset gap 拒绝、迟到行丢弃但消费 offset；
- `StateBackend` 与 `rescale_epoch` 支持扩缩容状态迁移。

验收：`tests/streaming_exactly_once.rs`（重启不重不丢、gap、late、rescale）。

状态（2026-12-04，完成）：`src/stream_exec.rs`（含 delete 去重）；测试 5 例。

### H20 安全、可观测与兼容

范围：

- `ColumnMask`（null/hash/redact/keep-prefix）与角色豁免、`TenantQuota` 准入、`AuditLog`；
- `Metrics`、`Trace`/`Span`、`WaitProfile`；
- bitcode `VersionPolicy`（current/min_read）定义读写窗口。

验收：`tests/security.rs`、`tests/telemetry.rs`、`tests/bitcode_limits.rs` 的版本用例。

状态（2026-12-04，完成）：`src/security.rs`、`src/telemetry.rs`、bitcode 版本窗口；
`Chunk::mask` + `MaskedSink` 把列掩码接到 sink 路径，`ExecutionProfile::export`
把真实 profile 转成 metrics/span；`TenantAdmission` 的 RAII guard 接入
`FlowRunner::with_quota`，运行开始准入、结束自动释放；测试 10 例。

### 阶段依赖

```text
H7 ── H8 ── H9
H10（依赖 H4/H7）   H11（依赖 H5）   H12（依赖 H6）
H13（独立）          H14（依赖 H1/H2）
H15（依赖 H2/H9）    H16（依赖 H2/H15）
H17（依赖 H1）       H18（依赖 H5/H11）
H19（依赖 H10/H18）  H20（依赖 H6/H13）
```

## 6. 生产就绪阶段（H21–H33，全部完成）

H7–H20 完成了 IR 契约与参考执行层；下面七个阶段把它们推进到“可承载生产 HTAP”的
内核能力。所有阶段沿用第 3 节的 DoD。

### H21 持久化存储与崩溃恢复

范围：

- `StorageProvider` 增加 WAL 契约：append / sync / replay / truncate，提交记录与
  segment manifest 原子落盘；
- 参考实现 `FileStorage`（宿主提供 filesystem）+ 故障注入版 `FaultyDisk`；
- 恢复流程：snapshot + WAL 重建 `MemoryStorage`、`CommitGraph`、`SegmentSet`，
  三者恢复到同一 commit；
- 部分写/撕裂尾记录检测：checksum 失败时丢弃未提交尾部，不破坏已提交数据。

验收：`tests/recovery.rs`（正常 replay、崩溃在 commit 前/后、撕裂尾、重复 replay 幂等、
checkpoint manifest 往返一致）。

状态（2026-12-04，完成）：`src/wal.rs` 的 `WriteAheadLog`/`StorageCheckpoint`；durable
前缀、幂等 replay、checksum 检查点；测试 4 例。

非目标：生产级 IO 调度、WAL 格式跨版本兼容。

### H22 快照租约与 GC 协调

范围：

- `SnapshotLease { id, commit, expires_at }` 与 `SnapshotRegistry`（acquire / renew /
  release / active_min）；
- GC 安全点取 `min(active leases, retention_start, committed checkpoint)`；
- 长查询持有 lease 期间禁止回收其可见版本；lease 过期由心跳决定；
- 与 `CompactionScheduler` 协调：租约覆盖的 delta 不参与 swap。

验收：`tests/lease.rs`（长查询阻止 GC、释放后可回收、过期 lease 不再阻塞）。

状态（2026-12-04，完成）：`src/lease.rs` 的 `SnapshotRegistry`/`SnapshotLease` 与
`gc_with_leases`，GC 安全点取最旧活跃租约；测试 3 例。

非目标：跨节点租约复制。

### H23 向量化分析执行与 spill

范围：

- ArrowChunk 上的向量化 hash join / hash aggregate / sort 参考实现，带 selection vector；
- `SpillManager`：内存预算来自 `ResourceLimit`，sort/join/aggregate 超限时落盘并归并；
- 与行式 DAG VM 的结果等价性对照；
- 批大小、selection 与 NULL 语义的边界测试。

验收：`tests/vector_exec.rs`（join/agg 与行式实现等价、超预算 spill 后结果一致、
sort 稳定）。

状态（2026-12-04，完成）：`src/vector.rs` 的向量化 hash join、grouped aggregate、
stable sort 与 `SpillManager`；测试 4 例。

非目标：SIMD、极致性能调优。

### H24 事务协议：TSO / 2PC / 全局快照

范围：

- `TimestampOracle` 契约与单调分配（批量预取 + 持久化水位）；
- `GlobalSnapshot { ts, branches }` 与跨分支可见性；
- 2PC 状态机 Prepare / Commit / Abort + participant log；
- 恢复决议：prepare 后崩溃、commit 后崩溃、协调者失联的超时处理；
- 复用 H15 的 row/predicate 冲突范围做分布式校验。

验收：`tests/txn_protocol.rs`（TSO 单调、prepare 后/decision 后恢复、全局快照可见性、
重复提交幂等）。

状态（2026-12-04，完成）：`src/txn_protocol.rs` 的 `TimestampOracle`、
`GlobalSnapshot`、`TwoPhaseCommit`；测试 5 例。

非目标：Paxos/Raft 共识本身（由宿主提供日志）。

### H25 统计作业与成本校准

范围：

- `AnalyzeJob`：全量/采样采集，生成 `TableStats` / `ColumnStats`（NDV、直方图、null 比例）；
- 大表 NDV 用 HyperLogLog 近似并给出误差界；
- 统计发布递增 `stats_version`，自动使 `PlanCache` 的旧计划失效；
- 运行时行数反馈校准 `CostModel` 系数，索引选择随数据分布变化。

验收：`tests/analyze_job.rs`（采样误差界、HLL NDV、stats_version 递增、缓存失效、
成本校准）。

状态（2026-12-04，完成）：`src/hll.rs`、`AnalyzeJob`/`StatsCatalog`、
`CostModel::calibrate`；测试 4 例。

非目标：自动统计目标（auto-analyze 策略）由宿主决定。

### H26 分布式 shuffle 与 failover

范围：

- `ShuffleService` 契约：分区写、按 map/reduce epoch 读取、清理与重试；
- worker 心跳、失联检测、fragment 重分配与任务幂等重放；
- exchange 的 credit 背压与 failover 后的 resume 组合；
- 端到端：hash/broadcast/gather + 一个 worker 中途失败。

验收：`tests/shuffle_failover.rs`（失败后结果完整、重复读取幂等、背压不丢数据）。

状态（2026-12-04，完成）：`src/shuffle.rs` 的 `ShuffleStore` 与 `WorkerHealth`；
分区幂等读、credit 背压、心跳过期、失败 writer 续写；测试 4 例。

非目标：跨机房网络优化、压缩算法选择。

### H27 流式状态后端与 rescale

范围：

- `StateBackend` 契约（memory / rocksdb / remote）与快照/恢复接口；
- 大状态 spill 与按 key group 的增量 checkpoint；
- rescale 协议：状态按 key group 迁移到新并行度，offset 与 watermark 对齐；
- source connector offset 提交与 exactly-once 恢复。

验收：`tests/stream_state_backend.rs`（重启不重不丢、扩缩容状态迁移、key group 对齐）。

状态（2026-12-04，完成）：`src/stream_state.rs` 的 `GroupedStateBackend`、
`BudgetedState`、`GroupStateSnapshot`、`RescalePlan`；支持按组增量 checkpoint、
预算 spill、owner 迁移；测试 3 例。

非目标：具体嵌入式 KV 引擎实现。

### H28 多租户与安全执行闭环

范围：

- `TenantAdmission` 进入 Session 与 VM 执行入口，绕过 FlowRunner 的直跑也受配额；
- 计划级列掩码：`PolicySpec`/计划属性携带 `ColumnMask`，执行器默认应用；
- RBAC：角色继承、对象级权限、策略与掩码的角色匹配；
- 审计落盘接口（宿主提供 sink）与认证上下文传递。

验收：`tests/tenant_security.rs`（Session 准入、VM 执行掩码、角色继承、审计记录）。

状态（2026-12-04，完成）：`Session::admit_query`、`Vm::execute_masked`、
`src/rbac.rs`；测试 4 例。

非目标：具体认证协议（OIDC/LDAP）由宿主实现。

### H29 运维闭环

范围：

- 备份/恢复/PITR：snapshot + WAL replay 到指定时间点；
- 滚动升级：bitcode 双版本共存、读写窗口与降级策略；
- 健康检查、配置快照、metrics exporter（Prometheus 文本）；
- 慢查询与 wait event 采集。

验收：`tests/ops_runtime.rs`（PITR 恢复、升级窗口读写判定、指标导出格式、健康检查）。

状态（2026-12-04，完成）：`src/runbook.rs` 的 `Backup`/PITR、`HealthReport`、
Prometheus 文本导出、`UpgradeWindow`；测试 4 例。

非目标：外部监控/告警系统本身。

### H30 生态接入

范围：

- wire protocol 适配契约（PostgreSQL / MySQL 二选一先做）；
- prepared statement、参数绑定、游标/分页；
- CDC 事件流（插入/更新/删除的顺序与快照边界）；
- 外部表/数据湖扫描接口与 schema 映射。

验收：`tests/protocol_contract.rs`（绑定/执行/游标、CDC 顺序、外部表映射）。

状态（2026-12-04，完成）：`src/protocol.rs` 的 `ProtocolSession`/`Cursor`、
`CdcStream`、`ExternalTable`；测试 3 例。

非目标：完整协议栈与驱动实现（由宿主/驱动层承担）。

### H31 复制与一致性协议

范围：

- leader/follower、日志复制、quorum 提交、read-index / lease read；
- leader 切换后 CommitGraph、WAL、segment manifest 的恢复顺序；
- 与 H24 的 2PC 协调：跨分片提交决议与复制日志一致；
- follower 追赶与只读副本一致性级别。

验收：`tests/replication.rs`（quorum 提交、切换不丢已提交、follower 追赶、读一致性）。

状态（2026-12-04，完成）：`src/replication.rs` 的 `ReplicationGroup`/`Replica`、
quorum 提交、promote 与 read-index；测试 3 例。

非目标：具体 Raft/Paxos 实现（契约 + 参考状态机，日志由宿主提供）。

### H32 工作负载隔离与资源治理

范围：

- workload class（TP / AP / streaming）与队列/优先级；
- AP 查询并发上限、后台压缩限速、内存/CPU 配额叠加 `TenantQuota`；
- 隔离测试：AP 长查询不饿死 TP 写入，压缩不抢满 IO；
- 与 `ResourceLimit`/`CreditWindow` 组合。

验收：`tests/workload_isolation.rs`（模拟负载下的排队、限速、配额隔离）。

状态（2026-12-04，完成）：`src/workload.rs` 的 `WorkloadQueue`/`WorkloadLimits`，
TP/AP/streaming 独立配额与压缩限速；测试 3 例。

非目标：OS cgroup / 容器运行时集成。

### H33 增量索引维护与可见性

范围：

- DML 后索引增量更新；唯一索引冲突与语句回滚；
- 索引构建期间的可见性（查询走旧索引，新索引不可见）；
- 索引版本与删除/重建的生命周期；
- 与 H9 的 `IndexBuild` 状态机衔接。

验收：`tests/index_maintenance.rs`（增删改后索引正确、构建期可见性、唯一冲突回滚）。

状态（2026-12-04，完成）：`src/index_maint.rs` 的 `IndexSet`/`SecondaryIndex`，
原子增删改、唯一冲突回滚、building 不可见；测试 3 例。

非目标：具体索引文件格式与压缩。

### 生产阶段依赖

```text
H21（依赖 H15/H16） ── H22（依赖 H15/H21）
H23（依赖 H11/H14）
H24（依赖 H15/H21）
H25（依赖 H14/H16，已完成）
H26（依赖 H11/H18，已完成） ── H27（依赖 H19/H26，已完成）
H28（依赖 H20/H22）
H29（依赖 H21/H24）
H30（依赖 H20/H29）
H31（依赖 H24/H26）
H32（依赖 H18/H23/H28）
H33（依赖 H9/H16）
```

## 7. 完成状态与后续方向

H7–H33 已全部完成：每个阶段都有代码、测试、spec 与文档状态。当前仓库是
“IR 契约完整 + 参考实现可运行”的形态；真实文件系统、网络与共识实现仍由宿主
承担（见第 4 节非目标）。

### 当前最低验证集

```sh
cargo test --workspace
cargo clippy --all-targets
allium check spec/logical.allium && allium analyse spec/logical.allium
allium check spec/execution.allium && allium analyse spec/execution.allium
```

### 生产硬化阶段（H34–H39，已完成）

| 候选 | 方向 | 主要产出 | 前置决策 | 优先级 |
|---|---|---|---|---|
| **H34** | 持久化文件后端与崩溃注入 | `FileStorage`（WAL/segment 文件、fsync、torn write）、崩溃循环测试、长时间稳定性 | 本地文件 / 对象存储 | P0 |
| **H35** | 混合负载基准与 SLO | TP/AP/streaming 混合 benchmark、吞吐/延迟/内存基线、回归门禁 | 数据规模与硬件基线 | P0 |
| **H36** | 完整 wire protocol 与驱动 | PostgreSQL 或 MySQL 子集：startup/parse/bind/execute/sync、游标、错误码 | 先做 PG 还是 MySQL | P1 |
| **H37** | 共识与成员变更 | Raft 日志/投票/快照/成员变更，接入 H24 2PC 与 H31 复制 | 自研还是嵌入现成库 | P1 |
| **H38** | 自适应优化器与计划管理 | 运行时反馈、参数化计划、统计新鲜度、plan cache 淘汰策略 | 典型工作负载 | P2 |
| **H39** | 索引文件格式与大规模构建 | on-disk 索引、压缩、并行 build、构建期 GC | 存储格式与压缩算法 | P2 |

详细设计见 `docs/DESIGN-h34-h39.md`（目标、接口、数据格式、崩溃矩阵、测试与风险）。

状态（2026-12-04）：H34–H39 参考实现已完成，测试见 `file_backend`/`crash_matrix`、
`bench_report`、`pg_frames`、`raft_state`、`adaptive_plan`、`index_format`。真实 TCP、
Raft 持久日志、commit log 与对象存储仍由宿主接入。

建议顺序：**H34 + H35（先有证据）→ H36 + H37（接入与共识）→ H38 + H39（优化）**。

### 已采用的实现假设（宿主接入时再确认）

1. **宿主环境**：H34 先做本地 POSIX 文件参考实现，对象存储后续走同一 `Disk` trait。
2. **协议**：H36 先实现 PostgreSQL v3 文本格式子集；MySQL 后续按同一会话模型扩展。
3. **共识**：H37 提供参考 Raft 状态机与进程内集群；持久日志、定时器与网络由宿主接入。
4. **SLO**：H35 提供相对门禁与可配置指标；绝对数值需按目标硬件确认。

### 集成收口阶段（H40–H45，已完成）

| 候选 | 方向 | 主要产出 | 依赖 | 优先级 |
|---|---|---|---|---|
| **H40** | PG 网关与驱动联调 | 真实 TCP 监听、startup/auth/cancel、psql/JDBC 冒烟、错误码回归 | H36/H20 | P0 |
| **H41** | Raft 持久化与 2PC 联动 | 宿主 `RaftLog`/`RaftSnapshot` 适配、定时器、成员变更、崩溃恢复；2PC 决议入 Raft | H37/H24/H31 | P0 |
| **H42** | FileBackend 完整数据面 | segment payload、commit log、对象存储适配、崩溃循环与长稳 | H34/H16 | P0 |
| **H43** | 优化器闭环 | `FeedbackStore` 接入执行器/cascades、自动 `AnalyzeJob`、generic/custom 缓存准入 | H38/H35 | P1 |
| **H44** | 索引闭环 | base+delta 落盘、构建期可见性与 GC、并行 builder、索引版本切换 | H39/H33/H22 | P1 |
| **H45** | 运维与 SLO | 真实基线与 CI 门禁、metrics exporter、备份/PITR 演练、滚动升级 | H35/H29 | P2 |

建议顺序：**H42 + H40（数据面与入口）→ H41（共识）→ H43 + H44（闭环）→ H45（SLO/运维）**。

状态（2026-12-04）：H40–H45 参考实现完成，测试见 `pg_gateway`、`raft_persistence`、
`data_plane`、`planner_closure`、`index_closure`、`ops_slo`。真实驱动联调、多节点网络、
对象存储与具体 SLO 数值仍由宿主接入。

### 已采用的实现假设（宿主接入时再确认）

1. **部署目标**：H40/H42 以单机参考实现为主；多节点网络与分区故障留给宿主。
2. **协议与驱动**：H40 以 PostgreSQL 文本协议和 psql 风格会话为准；JDBC/ODBC 待联调。
3. **segment payload**：H42 使用行式 `SegmentPayload`；列式块与压缩待 H39 格式演进。
4. **对象存储**：H42 只覆盖本地 POSIX；对象存储通过同一 `Disk` trait 后续接入。
5. **SLO 数值**：H45 提供判定与门禁逻辑，具体目标值需按目标硬件确认。

### 下一轮已选方向（H46–H52，已完成）

| 阶段 | 方向 | 主要产出 | 依赖 | 优先级 |
|---|---|---|---|---|
| **H46** | 驱动兼容与协议扩展 | 类型 OID、binary/text 边界、Describe/Close/Flush、命名 portal、JDBC/psql 验收 | H40/H36 | P0 |
| **H47** | 认证、TLS 与审计落盘 | `Authenticator`、`TlsProvider`、SCRAM 向量、RBAC 注入、JSONL 审计 sink | H40/H28 | P0 |
| **H48** | 多节点故障注入与 Raft 联调 | 确定性网络模拟、分区/延迟/丢包、快照安装、2PC 恢复、soak | H41/H37 | P1 |
| **H49** | 对象存储适配与恢复 | `ObjectDisk`、multipart、ETag/checksum、重试、缓存、恢复；拆为 H49.1–H49.4（见设计文档） | H42/H34 | P1 |
| **H50** | 列式 segment 与扫描 | plain/dict/RLE、null bitmap、zone map、columnar scan、行式兼容 | H42/H39 | P1 |
| **H51** | SLO 固化与持续基准 | `bench/slo.json`、CI 门禁、趋势报告、固定基线 | H45/H35 | P2 |

详细设计见 `docs/DESIGN-h46-h51.md`（目标、接口、格式、测试、模块落点与风险）。

状态（2026-12-04）：H46–H52 参考实现完成，测试见 `pg_extended`、`auth_audit`、
`raft_network`、`object_store`、`columnar`、`slo_config`、`connectors`；TLS/SCRAM 的
实际密码学与证书、真实对象存储驱动由宿主接入。

建议顺序：**H46 + H47（可连接、可认证）→ H48 + H49（可靠、可落对象存储）→ H50 + H51（分析格式与持续度量）**。

### 后续生态（H52 已完成参考切片）

- H52 已提供 CDC sink/source 与外部表 reader 的最小契约与内存实现；数据湖格式、真实 CDC 连接器待宿主接入。

### 已采用的实现假设（宿主接入时再确认）

1. **驱动**：以 PostgreSQL 协议一致性 + psql 脚本为主，JDBC 作为手工/夜间验收。
2. **TLS/认证**：TLS 通过可选 feature + `TlsProvider`；SCRAM 先用 RFC 测试向量，密码只存 verifier。
3. **对象存储**：FileId → 对象 key，multipart + ETag/checksum + 本地缓存；不绑定云厂商 SDK。
4. **列式格式**：v1 不做压缩，保留 encoding/version；旧行式 segment 可读。
5. **SLO**：固定 CI runner 类 + 相对基线门禁；绝对阈值可配置。

### 已确认决策（2026-12-04）

| # | 决策 | 影响 |
|---|---|---|
| 1 | 本地文件模式也以**对象存储封装**的形式暴露；生产用 S3/OSS，测试用 MinIO/RustFS 系 | H49 增加 `LocalObjectClient`，`ObjectDisk` 统一本地与远端 |
| 2 | 从建议：SCRAM-SHA-256 + TLS（rustls feature），远程禁止明文 | H47 安全基线 |
| 3 | 对象存储选 S3/OSS，语义由自研 OSS 保证；使用 conditional put / versioning | H49 manifest 与 WAL 不再依赖“写后覆盖” |
| 4 | 协议同时支持 PostgreSQL **text + binary**；网关必须接入 `AuthStore` | H46 范围扩大，`pg_gateway` 不再 trust |
| 5 | SLO 具体数值待定，defer | H51 只保留判定机制，不写死阈值 |
| 6 | Manifest 采用版本化指针 + conditional put（从建议） | H49.3 原子切换 |
| 7 | 列存格式保持开放，记录 TODO，单独讨论；不阻塞 IR 主体 | H50 暂不冻结格式 |
| 8 | Raft 使用成熟库：`raft 0.7` + `raft-proto 0.7`（与 dendro 一致） | H48 从参考状态机改为库集成 |
| 9 | 新产品不做兼容性；旧格式可放弃 | 可删除/简化行式兼容路径 |
| 10 | 数据库用户用内置用户表；应用用户用 OIDC | H47 区分两类身份 |
| 11 | 宿主/crate 边界从建议，具体可延迟 | 先按现有 trait 推进 |
| 12 | 生态目标延迟 | H52 维持参考实现 |
| 13 | 当前不做升级，但**预设升级机制** | 保留格式版本号与升级窗口字段 |
| 14 | soak/性能门槛延迟 | H51 不设硬阈值 |

### 仍待决 / TODO

- SLO 数值（H51）与固定 runner；
- 列存格式（H50）：块索引、压缩、字典阈值，需单独设计；
- 生态连接器具体目标（Kafka/Parquet/ICE 等）；
- 宿主/crate 最终边界与性能门槛。

### 已补实现（2026-12-04）

- H49：新增 `LocalObjectClient`、conditional put、`SegmentedWal`；manifest 指针改用条件写。
- H46：PG binary 结果格式 + `AuthStore` 接入网关（cleartext 路径），类型 OID 已覆盖。
- H47：SCRAM-SHA-256 参考服务端、OIDC 静态验证、TLS 策略判定；RFC 向量通过。
- H48：`raft07::RawNode` 单节点生命周期（campaign/propose/ready/advance）。

### 已知实现债务（按新决策排序）

- `auth.rs` 的 Password 路径仍用 FNV 参考哈希；SCRAM 路径已独立，网关尚未走 SCRAM 握手。
- TLS 只有策略判定，没有真实握手；需要 rustls 或宿主终止。
- `FileBackend` 仍通过 `ObjectDisk::append` 整对象读改写；应切到 `SegmentedWal`。
- `pg_gateway` 已接 cleartext AuthStore，但 SCRAM 握手与 binary 参数仍未接。
- `raft07` 是 RawNode 兼容子集，尚未绑定外部 `raft 0.7` crate（离线依赖解析受限）。
- 列式 segment 只到列级 zone map，无块索引/压缩；格式暂不冻结。
- SLO 只有判定逻辑，无配置解析与 CI 脚本。

### 后续候选（需重新设计）

### 后续候选（需重新设计）

- 真实对象存储驱动（S3/OSS）与分片上传联调；
- 列式 segment 压缩（LZ4/Zstd）与 SIMD 解码；
- 固定 CI runner 上的真实 SLO 基线与告警；
- 真实 CDC 连接器、外部表 reader 与数据湖格式；
- 驱动侧 JDBC/ODBC 兼容矩阵与 SQL 类型扩展。





