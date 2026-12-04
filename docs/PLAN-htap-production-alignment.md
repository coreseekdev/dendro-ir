# PLAN: 从 IR 参考实现到生产 HTAP（契约对齐后的下一轮）

> 状态：2026-12-03 立项。前置工作已完成：`spec/logical.allium` +
> `spec/execution.allium` 拆分、字段与代码对齐、`tests/spec_alignment.rs`
> 一致性检查、`as_of` 强制 HistoryScan。
>
> 本计划只覆盖 **IR / 执行契约层**。存储引擎、WAL、对象存储、真实网络数据面
> 由宿主实现；本 crate 提供接口、参考实现与行为测试，不内置生产存储。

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

## 5. 后续阶段（H7–H20）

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

## 6. GOAL 就绪描述

完整目标（可直接作为 `/goal`）：

> 按 docs/PLAN-htap-production-alignment.md 依次完成 H7–H20：每个阶段实现代码 +
> 测试，`cargo test --workspace` 全绿、`cargo clippy --all-targets` 零告警、
> 两份 Allium spec `check/analyse` 干净、`tests/spec_alignment.rs` 通过，更新文档
> 并提交推送；遇到需要产品/协议决策的事项先停下问我，其余自主推进。

建议分两段设置，降低单次目标跨度：

1. **核心语义**：H7 → H8 → H9（DML、约束、DDL 提交/索引）；
2. **生产执行**：H10 → H11 → H12 → H13 → H14（流式、并行、观测、边界、优化器）。

每阶段的验收命令相同：

```sh
cargo test --workspace
cargo clippy --all-targets
allium check spec/logical.allium && allium analyse spec/logical.allium
allium check spec/execution.allium && allium analyse spec/execution.allium
```
