# 分析：五个系统的 SQL → IR 与 HTAP 编码需求

> **校正（2026-12-02）**：dendro mono-repo 的 docs/design/ir-spec 已决定
> 单逻辑 IR + placement/coverage（ADR-1）、ChunkPlane（ADR-2）、Arrow Chunk
> （ADR-4）、规则优化器/无 Cascades（ADR-6）、stats 在 catalog、L1/L2 cache key。
> 本文的“双引擎/物理层”建议应按这些 ADR 重新解读；对齐结论见
> docs/ALIGNMENT-htap-ir-design.md。
>

> 参考版本（本地浅克隆）：
> TiDB `c720fd7`（`~/src.db/readonly.refer/tidb`）；
> Turso `dfaca8d`（`~/src.db/readonly.refer/turso`）；
> DuckDB `v2.0.0`（`~/src.duckdb/duckdb`）；
> CockroachDB `d30c905`（`~/src.db/refs-htap/cockroach`）；
> FoundationDB `fb58566`（`~/src.db/refs-htap/foundationdb`）；
> FDB Record Layer `e1070da`（`~/src.db/refs-htap/fdb-record-layer`）；
> tipb `50c2ce5`（`~/src.db/refs-htap/tipb`）。
>
> 结论先行：HTAP IR 不是“一张 op 列表”，而是三层契约：
> 1. 语义逻辑 IR：类型、schema、关系代数、region；
> 2. 物理执行 IR：access path、exchange、聚合模式、engine/layout、物理属性；
> 3. 稳定编码：控制面 plan/expr/type/attr + 数据面 batch/chunk + 元数据/参数/统计。
>
> 当前 dendro 的 `std` 只完成了第 1 层的一部分；第 2、3 层还没开始。

## 0. 方法

- 只读源码，不构建这些系统；引用文件路径而非行号。
- 重点看 AST 之后到可执行计划/字节码之间的表示，以及跨进程/跨引擎编码。
- FoundationDB 是特例：核心不是 SQL 数据库，没有 SQL parser/IR；SQL 能力在 Record Layer 的 relational core。

## 1. TiDB

### 管线

```text
SQL text
  → parser AST
  → LogicalPlan（pkg/planner/core/operator/logicalop）
  → PhysicalPlan（pkg/planner/core/operator/physicalop）
  → tipb.Executor（protobuf；TiKV / TiFlash 共用）
  → coprocessor / MPP
```

关键接口在 `pkg/planner/core/base/plan_base.go`：

- `Plan`：`Schema()`、`ID()`、`StatsInfo()`、`OutputNames()`、`CloneForPlanCache()`。
- `PhysicalPlan`：`ToPB(ctx, storeType) (*tipb.Executor, error)`、`GetChildReqProps`、`Attach2Task`、`ResolveIndices`。
- `ToPB` 是物理 IR 的编码边界：同一物理算子可编码给行存 TiKV 或列存 TiFlash。

表达式：`pkg/expression/expression.go`

- `Expression` 继承 `VecExpr`，有 `VecEvalInt/Real/String/...` 向量化求值。
- builtin 通过 `PbCode() tipb.ScalarFuncSig` 映射到可下发的函数签名（`pkg/expression/builtin.go`）。
- 表达式有 `GetType() *types.FieldType`、`IsCorrelated`、`Decorrelate`、`ResolveIndices`。

优化器：`pkg/planner/cascades`、`pkg/planner/memo` 已有 Group/GroupExpr/implementation；传统路径是 logical/physical plan tree。

### 物理编码（tipb）

`~/src.db/refs-htap/tipb/proto`：

- `executor.proto`
  - `Executor`：`ExecType` + 可选字段（`tbl_scan`、`join`、`aggregation`、`exchange_sender`、`exchange_receiver`、`projection`、`sort`、`window`...）+ `parent_idx`。
  - `parent_idx` 使计划是“扁平 executor 数组 + 父索引”，便于序列化和跨节点发送。
  - `TableScan`：`ColumnInfo`、`KeyRange`、`primary_column_ids`、`pushed_down_filter_conditions`、`runtime_filter_list`、`ColumnarIndexInfo`。
  - `Join`：left/right keys、left/right/other conditions、`JoinType`、`JoinExecType`、runtime filter。
  - `ExchangeSender/Receiver`：`ExchangeType`、partition keys、`encoded_task_meta`、`field_types`、`CompressionMode`、fine-grained shuffle。
  - `Aggregation`：`AggFunctionMode`（Complete/Final/Partial1/Partial2/Dedup）。
- `expression.proto`
  - `Expr`：`tp: ExprType`、`val`、`children`、`rpn_args_len`、`sig: ScalarFuncSig`、`field_type`、`has_distinct`、`order_by`、`aggFuncMode`。
  - `RpnExpr`：RPN 形式，服务向量化求值；与递归 `Expr` 并存。
  - `FieldType`：tp/flag/flen/decimal/collate/charset/elems/array。
- `select.proto`
  - `DAGRequest.executors`：扁平 executor 列表；`Chunk` 列式结果；`EncodeType`。

### HTAP 特征

- 同一逻辑/物理计划可通过 `ToPB` 编码到行存 TiKV 或列存 TiFlash；`EngineType`、`ColumnarIndexInfo`、`pushed_down_filter_conditions`、`runtime_filter_list` 是 HTAP 字段。
- MPP 的 `ExchangeSender/Receiver` 把“数据怎么移动”显式编码；`AggFunctionMode` 把“部分/最终聚合”显式编码。
- 列式结果用 `Chunk`，不是逐行 `Row`。
- 计划缓存：`pkg/planner/core/encode.go` 是压缩文本；tipb 才是可执行二进制计划。

### 可借鉴 / 不可照搬

**借鉴**：逻辑/物理分开；`ToPB` 编码边界；扁平 executor + `parent_idx`；递归 Expr + RPN；显式 `Exchange`、`AggFunctionMode`、`EngineType`、pushdown/runtime filter；`FieldType` 随编码走。

**不照搬**：tipb 的 MySQL/TiKV 语义枚举（`MysqlDecimal`、`MysqlTime`、巨大 `ScalarFuncSig`）；`Executor` 大量 optional 字段而非 oneof；文本 plan codec 不能当 canonical。

## 2. CockroachDB

### 管线

```text
SQL AST（pkg/sql/sem/tree）
  → optbuilder → memo.RelExpr / memo.ScalarExpr
  → xform/norm（memo 内探索 + 归一化）
  → execbuilder → exec.Factory → exec.Node
  → DistSQL FlowSpec（protobuf）
  → processors / coldata.Batch
```

### 关键结构

- operator DSL：`pkg/sql/opt/ops/{relational,scalar,enforcer,mutation,statement,cycle}.opt`。
  - 类似 TableGen：`define Scan { ... }`、`[Private] define ScanPrivate { ... }`、tags（Relational/Scalar/Join/Grouping/Mutation/...）。
  - `pkg/sql/opt/optgen` 生成 typed Go structs、matcher、private 解析；新类型要改 `optgen/metadata.go` 和 interner。
  - 这证明“用 DSL 定义 IR op + 生成 typed 表示”在数据库里可行，不只 MLIR。
- memo：`pkg/sql/opt/memo/{memo,expr,group,logical_props_builder,interner}.go`。
  - `RelExpr`：`Relational()`、`RequiredPhysical()`、`ProvidedPhysical()`、`Cost()`、group 链表。
  - logical props：`pkg/sql/opt/props/logical.go` 的 `Relational`：`OutputCols`、`NotNullCols`、`Cardinality`、`FuncDeps`、stats。
  - physical props：`pkg/sql/opt/props/physical/{provided,required}.go`：`Ordering`、`Distribution`。
- exec 抽象：`pkg/sql/opt/exec/factory.go` 定义 `exec.Node`/`exec.Plan`；`pkg/sql/opt/exec/execbuilder` 降到 `exec.Node`；`pkg/sql/distsql_spec_exec_factory.go` 生成 DistSQL `FlowSpec`。
- DistSQL 编码：`pkg/sql/execinfrapb/`
  - `api.proto`：`FlowSpec { processors }`。
  - `processors.proto`：`ProcessorSpec { input, core, post, output }`；`InputSyncSpec`/`OutputRouterSpec` 表示数据交换。
  - `processors_base.proto`：`PostProcessSpec { projection, output_columns, render_exprs, offset, limit }`。
  - `processors_sql.proto`：`TableReaderSpec`（fetch_spec、spans、limit_hint、reverse...）、`JoinReaderSpec`、`AggregatorSpec`、`SorterSpec`...
- 列式 batch：`pkg/col/coldata/batch.go` `Batch`（column vectors + nulls）；`pkg/col/coldata/vec.go` 类型化 vector。

### HTAP 特征

- CockroachDB 是分布式行存，但执行层有向量化 `coldata.Batch` 和 `colexec`。
- 物理属性 `Ordering`/`Distribution` 决定是否插入 `Distribute` enforcer；这是 HTAP 跨节点计划的核心。
- DistSQL `FlowSpec` 是控制面；数据面是 `Producer/Consumer` 流式 batch。
- 没有列存副本；HTAP 需求主要是“向量化执行 + 分布式 exchange + 物理属性”。

### 可借鉴 / 不可照搬

**借鉴**：`.opt` DSL + optgen；memo + logical/physical properties + cost；`exec.Factory` 抽象；`PostProcessSpec` 的统一后处理；plan 与列式 batch 分离。

**不照搬**：完整 Cascades/规则体系很重；`exec.Node` 是 Go 接口树，不是稳定 wire format；private 字段大量绑定 catalog/table/index 句柄。

## 3. DuckDB

### 管线

```text
SQL text
  → PostgreSQL parser AST（ParsedExpression）
  → Binder → BoundStatement（LogicalOperator tree）
  → Optimizer（规则/统计）
  → PhysicalPlanGenerator → PhysicalOperator tree
  → Pipeline / DataChunk 向量化执行
```

### 关键结构

- `src/include/duckdb/planner/logical_operator.hpp`
  - `LogicalOperator`：`type`、`children`、`expressions`、`types`、`estimated_cardinality`；`GetColumnBindings()`、`ResolveOperatorTypes()`、`Serialize/Deserialize`。
  - `LogicalGet`：table function、`table_filters`、`projection_ids`、`parameters`、`ordinality`。
- `src/include/duckdb/planner/column_binding.hpp`
  - `ColumnBinding { TableIndex table_index; ProjectionIndex column_index; }`：列身份不是名字，是 (table, ordinal)。
- `src/include/duckdb/planner/expression.hpp`
  - `Expression`：`ExpressionType`、`ExpressionClass`、`return_type: LogicalType`；`Hash/Equals`、`Serialize/Deserialize`。
  - bound 变体：`BoundColumnRefExpression`、`BoundConstantExpression`、`BoundFunctionExpression`、`BoundComparisonExpression`、`BoundCaseExpression`、`BoundCastExpression`、`BoundSubqueryExpression` 等。
- `src/include/duckdb/execution/physical_operator.hpp`
  - `PhysicalOperator`：`children`、`type`、`types`、`estimated_cardinality`、sink/operator state、`Execute(DataChunk&)`、pipeline 接口。
  - `DataChunk` 是列式 batch；物理算子按 pipeline 执行。
- `src/execution/physical_plan_generator.cpp`：大 switch，`LogicalOperatorType` → `CreatePlan(LogicalXxx)`；逻辑到物理是显式手写映射。
- `src/storage/serialization/serialize_logical_operator.cpp`：自动生成；`WriteProperty<LogicalOperatorType>(100, "type", type)`、`WritePropertyWithDefault<vector<unique_ptr<LogicalOperator>>>(101, "children", children)`；稳定数字 field ID + 生成代码。

### HTAP 特征

- DuckDB 是单进程列式 OLAP，没有分布式 exchange；HTAP 相关点是：
  - 列式 `DataChunk` + 向量化 `ExpressionExecutor`；
  - `LogicalGet` 的 pushdown（table filters、projection、limit hints、sample）；
  - 逻辑计划可序列化（跨扩展/计划缓存场景）；
  - 物理 pipeline 与 sink/source 状态是执行期概念，不进逻辑 IR。
- 没有 row/column 双引擎；但 logical vs physical、ColumnBinding、DataChunk 是最直接可抄的部分。

### 可借鉴 / 不可照搬

**借鉴**：`ColumnBinding(table_index, column_index)`；bound expression 自带 `LogicalType`；逻辑算子带输出 `types` 和 estimated cardinality；逻辑计划序列化用稳定 field ID；物理计划与逻辑计划分离。

**不照搬**：`LogicalGet.bind_data` 直接持有 catalog/table function 指针，不可跨进程；没有分布式/MPP；内部序列化不是稳定公共协议。

## 4. Turso

### 管线

```text
SQLite SQL
  → AST
  → translate::plan::Plan（逻辑计划）
  → ProgramBuilder 解析表达式/分配寄存器
  → VDBE Program（Insn 字节码）
  → 解释执行
```

### 关键结构

- `core/translate/plan.rs`：`Plan`、`TableReferences`、`Operation`（Scan/Join/Aggregate/...）、`WhereTerm`、`JoinOrderMember`、`ResultSetColumn`、`Window`。
- `core/translate/planner.rs`：`prepare_select_plan`、CTE、subquery、join order、where 分配。
- `core/vdbe/insn.rs`：`Insn` 巨大 enum，寄存器/游标/分支指令：
  - `Next/Prev`、`Column/ColumnRange`、`RowId`、`Eq/Ne/Lt/Le/Gt/Ge`、`ResultRow`、`OpenRead/OpenWrite`、`SeekRowid`、`IdxInsert/IdxDelete`...
  - 指令带 `CursorID`、`BranchOffset`、`CollationSeq`、flags（`CmpInsFlags`、`InsertFlags`...）。
- `core/vdbe/mod.rs`：`PreparedProgram`：
  - `insns: Vec<(Insn, usize)>`、`max_registers`、`cursor_ref`、`result_columns`、`parameters`、`readonly`、`is_multi_write`、`sql`。
  - `ProgramBuilder`：label→offset 解析、常量提升/复用、cursor key、EXPLAIN。
- 没有跨进程 plan 序列化；`PreparedProgram` 是内存对象；VDBE 是执行 IR。

### HTAP 特征

- Turso 是 OLTP/嵌入式，没有列式/MPP；VDBE 是低层执行 IR，不是语义 IR。
- 启发主要是编码紧凑性：寄存器 + 分支偏移 + 游标 ID；指令 enum 扁平；`Vec<(Insn, usize)>` 保留原始索引；计划缓存直接持有 `PreparedProgram`。
- 不适合作为 HTAP 高层 IR：丢掉关系代数/schema/物理属性，难以跨引擎重写。

### 可借鉴 / 不可照搬

**借鉴**：逻辑 `Plan` → 执行 `Program` 两级结构；寄存器/游标/分支的紧凑编码；保留 instruction index/标签便于 explain。

**不照搬**：VDBE 绑定 SQLite 语义与 row-at-a-time；无 schema/强类型；不能直接承载列式/MPP。

## 5. FoundationDB

### 核心：没有 SQL IR

`~/src.db/refs-htap/foundationdb` 是 ordered KV + 事务，核心没有 SQL parser/planner/IR。仓库里的 SQLite（`contrib/sqlite`）只是本地 KV 存储引擎，不是查询层。

> 不能从 FoundationDB core 提取 SQL → IR 机制；要看 Record Layer。

### FDB Record Layer

`~/src.db/refs-htap/fdb-record-layer` 有两层：

1. `fdb-record-layer-core`：记录/索引/查询计划。
2. `fdb-relational-core`：SQL 层（ANTLR parser + relational API）。

SQL 路径：

- `fdb-relational-core/.../query/QueryParser.java`：ANTLR `RelationalLexer/Parser` → parse tree。
- `PlanGenerator.java`：`BaseVisitor.generateLogicalPlan(ast.getParseTree())` → `maybePlan.optimize(planner, ...)`。
- `LogicalPlanFragment.java`：每个 SELECT block（含子查询/CTE）一个 fragment；从 FROM 收集 operator，折叠成 `RelationalExpression`；parent 链用于外层相关列解析。
- `LogicalOperator.java` / `LogicalOperators.java` / `LogicalQuery.java`：SQL 逻辑算子。
- `Plan.java`：包装 query + optimize/execute，区分 update/select。

Record Layer 计划：

- `.../query/plan/cascades/CascadesPlanner.java`：Cascades；`RelationalExpression` 树 + `Reference` groups + `Quantifier` + `PartialMatch` + rules/cost。
- `.../query/plan/plans/RecordQueryPlan.java`：可执行计划；`PlanSerializable`。
- `fdb-record-layer-core/src/main/proto/record_query_plan.proto`：`PRecordQueryPlan` oneof（scan/index/map/filter/sort/union/join/insert/update/...）+ extensions；`PType` sealed 类型系统（BOOLEAN/INT/LONG/STRING/RECORD/ARRAY/RELATION/VECTOR/FUNCTION...）。
- `PlanSerialization`：plan fragment/value/type proto；`PlanHashable`：计划哈希/缓存 key。

### HTAP 特征

- FoundationDB 是 OLTP KV；Record Layer 是记录/索引查询，不是列式 HTAP。
- 可借鉴：Cascades + memo + properties + cost；plan protobuf + oneof + extensions + sealed type system；PlanHashable/plan cache；SQL scope → LogicalPlanFragment 的显式栈/父子关系。
- 没有列式 batch/MPP；HTAP 需要补。

## 6. 横向对比

| 维度 | TiDB | CockroachDB | DuckDB | Turso | FDB Record Layer |
|---|---|---|---|---|---|
| 逻辑 IR | LogicalPlan + Expression | memo RelExpr/ScalarExpr | LogicalOperator | Plan/Operation | RelationalExpression/memo |
| 物理 IR | PhysicalPlan → tipb.Executor | exec.Node → DistSQL FlowSpec | PhysicalOperator | VDBE Insn Program | RecordQueryPlan |
| 二进制编码 | tipb protobuf（flat executors + parent_idx） | DistSQL protobuf（FlowSpec/ProcessorSpec） | 内部 binary serializer（稳定 field ID） | 无（内存 PreparedProgram） | PRecordQueryPlan protobuf |
| 表达式编码 | 递归 Expr + RPN；FieldType + ScalarFuncSig | ScalarExpr（typed） | bound Expression + LogicalType | Insn 寄存器指令 | PType + plan proto |
| 列身份 | Column.ID + Schema | ColumnID/ColSet | ColumnBinding(table, ordinal) | 寄存器/列号 | Column/CorrelationIdentifier |
| 物理属性 | task type / MPP / order | Ordering/Distribution | estimated cardinality/order | 无 | Cascades properties |
| 列式数据 | Chunk | coldata.Batch | DataChunk | 无 | 无 |
| Exchange/MPP | ExchangeSender/Receiver | OutputRouter/InputSync | 无 | 无 | 无 |
| 部分聚合 | AggFunctionMode | 有分布式聚合 | 有 partial/combine | 无 | 无 |
| 计划缓存 | plan cache + text codec | memo/plan cache | prepared statement | PreparedProgram | PlanHashable |
| HTAP 形态 | 行存 + 列存 TiFlash | 分布式行存 + 向量化 | 单机列式 OLAP | 嵌入式 OLTP | KV + 记录层 |

## 7. HTAP IR 编码需求

分成控制面 / 数据面 / 元数据，避免把“计划编码”和“数据编码”混在一起。

### 7.1 控制面（plan/expr/type/attr）

必须满足：

1. **两层 IR**：语义逻辑 IR + 物理执行 IR。参考 TiDB LogicalPlan/PhysicalPlan/tipb、Cockroach memo/exec.Node/DistSQL、DuckDB Logical/Physical、FDB RelationalExpression/RecordQueryPlan。
2. **强类型值**：每个 value 有 `SqlType`（bits/signed/decimal/text/date/time/json/array/...）、nullability、collation/charset；表达式节点有 typed op code + children + result type；不能是 `!expr` 黑洞。参考 TiDB `FieldType`、Cockroach `ScalarExpr`、DuckDB `Expression.return_type`、FDB `PType`。
3. **稳定列身份**：列引用 = (relation/table id, column ordinal) 或稳定 `ColumnID`；名字只用于显示。参考 DuckDB `ColumnBinding`、Cockroach `ColumnID/ColSet`、TiDB `Column.ID`。
4. **物理属性**：`Ordering`（列 + asc/desc + nulls first/last）、`Distribution`（any/single/hash(keys)/range/partition）、`Engine/Layout`（row/columnar；TiKV/TiFlash/本地）、`Partitioning`、`Compression`、`Parallelism`。参考 Cockroach `Provided/Required`、TiDB task/MPP、DuckDB cardinality。
5. **Access path 作为物理 payload**：table/index、ranges/spans、projected columns、pushed filters、limit hint、reverse、as_of/snapshot、engine、columnar index info。参考 TiDB `TableScan`、Cockroach `TableReaderSpec/ScanPrivate`、DuckDB `LogicalGet`、TiDB `pushed_down_filter_conditions`。
6. **Exchange/MPP**：exchange kind（broadcast/hash/gather/passthrough）、partition keys、task meta、fine-grained shuffle、compression。参考 TiDB `ExchangeSender/Receiver`、Cockroach `OutputRouterSpec/InputSyncSpec`。
7. **聚合模式**：complete/final/partial1/partial2/dedup（或至少 partial/final）。参考 TiDB `AggFunctionMode`。
8. **表达式编码**：typed op code（`ScalarFuncSig` 类）+ children；可选 RPN/向量化形式；collation、field type、distinct/order-by/agg mode。参考 TiDB `Expr/RpnExpr`、Cockroach `ScalarExpr`、DuckDB bound expression。
9. **稳定二进制编码**：版本号 + 稳定 field ID + oneof/op code + 未知字段跳过/保留；可选 extensions。参考 FDB `PRecordQueryPlan`、TiDB tipb、Cockroach DistSQL、DuckDB generated serializer。
10. **Plan hash / cache key**：忽略字面量/参数值（但区分参数槽），含 schema/catalog version、规划模式。参考 FDB `PlanHashable`、TiDB plan cache、Turso `PreparedProgram`。
11. **参数 vs 常量**：参数是稳定 slot ID，不是文本/位置；计划缓存可复用。参考 TiDB `?`、Cockroach placeholder、DuckDB `BoundParameterExpression`。
12. **确定性**：同一逻辑输入 → 字节稳定计划（排序、ID 分配、属性顺序固定）；用于 golden/diff/plan cache。参考 DuckDB generated serializer、FDB plan hash、TiDB plan codec。

### 7.2 数据面（batch/chunk）

1. **列式 batch 表示**：schema + columns + validity/null bitmap + length；类型化 vector。参考 TiDB `Chunk`、Cockroach `coldata.Batch`、DuckDB `DataChunk`。
2. **编码独立于计划**：plan 编码不内嵌数据；数据可以用 Arrow IPC/自定义 chunk 编码。
3. **压缩/字典/offset**：字符串/二进制列用 offsets；可选 dictionary/compression；跨节点 exchange 用压缩模式。
4. **row/columnar 双形态**：逻辑层行语义，物理层列式 batch；不要强迫逻辑 IR 变成列式。
5. **null 语义**：validity bitmap 与 SQL NULL/unknown 三值逻辑分开；表达式求值需要 null 传播。
6. **跨引擎数据交换**：exchange 的 batch encoding、schema、compression、partition keys 显式。

### 7.3 元数据

1. **Catalog/类型**：table/index/column id、SqlType、collation、nullability、统计引用；跨进程传 catalog version/hash。
2. **Stats/cost**：cardinality、NDV、可选 histogram/quantile；不把完整统计塞进每个 plan node，用引用/估算值。
3. **Snapshot/事务**：as_of/read timestamp、isolation、txn id；DML token/effect。
4. **权限/RLS**：行级安全/列掩码的注入点；不能在编码层丢失。
5. **参数/会话**：参数 slot、时区、collation、SQL mode、引擎选择。

### 7.4 优先级

**P0（没有就不能叫 HTAP IR）**

- 逻辑/物理分层
- 强类型值 + schema/列身份
- 物理属性（ordering/distribution/engine/layout）
- access path + pushdown payload
- exchange/MPP + 聚合模式
- 稳定二进制 plan 编码（版本/field id/oneof）
- plan hash + 参数 slot + catalog version
- 列式 batch 编码

**P1（先做，能显著降低返工）**

- memo/等价类（或至少 plan alternatives）
- cost/stats 引用
- 运行时 filter / limit hint / column pruning
- snapshot/as_of + DML token
- 引擎专属 payload（columnar index、vector/ANN、FTS）
- 确定性 golden/diff 编码

**P2（按需）**

- 函数依赖/直方图
- 自适应 filter、fine-grained shuffle
- 压缩/字典/编码选择
- data skipping/min-max、late materialization
- 代码生成/向量化表达式编译

### 7.5 反模式（从这些系统反推）

1. **只有一棵树，没有逻辑/物理分层**：无法同时服务行存/列存、无法做 exchange/engine 选择。
2. **表达式是字符串/不透明 blob**：无法向量化、无法下推、无法跨引擎。
3. **列身份用名字**：重命名/投影/下推后失效；必须 (relation, ordinal) 或稳定 ID。
4. **属性用 dotted string key**：`aggs.0.func` 无法版本化、无法类型检查；要 typed private/struct。
5. **计划编码没有 field ID/版本**：跨版本/跨语言必坏；protobuf/oneof/extension 是成熟解。
6. **把数据塞进 plan**：plan cache 失效、网络包巨大；控制面/数据面分离。
7. **参数和常量混在一起**：plan cache 无法复用；参数必须是 slot。
8. **只做 text**：没有稳定二进制，跨进程/跨引擎效率低；text 只做 explain/golden。
9. **低层字节码当唯一 IR**：如 VDBE，难以做关系重写/跨引擎；需要高层逻辑 IR。
10. **把 catalog 指针/函数指针放进 IR**：不可序列化；用 ID/version 解析。

## 8. 对 dendro 的落地建议

### 8.1 保留 std 作为逻辑 IR

当前 `tools/tblgen/std.td` 的 35 个 op 是合适的逻辑层起点。补：

- `std.field` 的列身份从 `index/name` 升级为 `ColumnRef`（relation id + ordinal），name 只做显示。
- 每个 value/op 带 `SqlType` + nullability；`std.literal` 的结果类型由 verifier 推断或显式 attr。
- 增加 `std.parameter`（slot id）区分常量。
- 增加 `std.cte`/`std.subquery` 的 region yield 协议（`std.yield`）。
- 保持 `std.scan` 的 `as_of`；补 `snapshot/isolation` 到 module/session。

### 8.2 新增 phys 物理 IR

建议新增 `tools/tblgen/phys.td`：

```tablegen
def PhysTableScan : ... {
  // table/index id, ranges, projected columns, pushed_filter,
  // limit_hint, reverse, as_of, engine, columnar_index
}
def PhysExchange : ... {
  // kind: broadcast|hash|gather|passthrough
  // partition_keys, task_meta, compression
}
def PhysHashAgg : ... {
  // mode: complete|partial|final|dedup
}
def PhysStreamAgg : ...
def PhysHashJoin / PhysMergeJoin / PhysNestedLoopJoin
def PhysSort / PhysLimit / PhysTopN
def PhysValues / PhysColumnarSource
def PhysMaterialize / PhysCteScan
```

物理 op 的 payload 用 typed attr/struct，不用 dotted map。物理 op 可以引用逻辑 op 的 `ValueId`，但列身份用 `ColumnRef`。

### 8.3 物理属性

```rust
struct PhysicalProperties {
    ordering: Vec<SortKey>,          // ColumnRef + asc + nulls
    distribution: Distribution,      // Any | Single | Hash(Vec<ColumnRef>) | Range(...)
    engine: Engine,                  // Row | Columnar | Auto
    layout: Layout,                  // Row | Columnar
    partitioning: Partitioning,
    parallelism: Option<u32>,
}
```

放在物理算子/计划根上；逻辑 IR 不携带 engine/layout，避免污染语义。

### 8.4 控制面二进制编码

两条路线，按依赖接受度选：

- **A. protobuf/prost**：与 TiDB/Cockroach/FDB 同构；oneof + field id + extension；适合跨语言/跨版本；需要 .proto + build。
- **B. 自定义 versioned binary**：field id + op code + length-delimited；类似 DuckDB；零 protobuf 依赖，但要自己做兼容/未知字段。

无论哪条，必须有：

- `PlanEnvelope { encoding_version, plan_hash, catalog_version, param_slots, body }`
- 稳定 op code（从 TableGen 生成，和 text 名称一一对应）
- 未知字段跳过/保留策略
- 确定性字段顺序/ID 分配
- plan hash（忽略 literal/param 值，含 param slot 与 catalog version）

### 8.5 数据面

- 定义 `Batch { schema, columns: Vec<ColumnVector>, validity, len }`，独立于 plan。
- 可选 Arrow IPC 作为跨语言 batch 格式；或自定义 chunk（TiDB/DuckDB 风格）。
- exchange 的 batch 编码带 schema/compression/partition keys。
- 逻辑 IR 不出现 batch；物理 IR 的 exchange/source 边界出现。

### 8.6 分阶段

- **P0**：逻辑/物理分层；typed value/schema；ColumnRef；物理属性；access path；exchange/agg mode；二进制 plan + hash；batch 编码。
- **P1**：memo/alternatives（可先不做完整 Cascades，只做 plan + properties + cost）；pushdown/runtime filter；snapshot/DML token；engine payload。
- **P2**：FD/统计、fine-grained shuffle、自适应、压缩/字典、codegen。

## 9. 与当前 dendro 的差距

| 需求 | 当前 dendro | 差距 |
|---|---|---|
| 逻辑/物理分层 | 只有 std 逻辑 op + SQL emit | 无物理 IR |
| 强类型 value | !plan/!expr 粗类型 | 无 Scalar(SqlType) |
| 列身份 | name/index attr | 无稳定 ColumnRef |
| 物理属性 | 无 | 无 ordering/distribution/engine |
| access path | std.scan 只有 table/as_of | 无 ranges/index/pushdown/limit |
| exchange/MPP | 无 | 无 |
| 聚合模式 | 无 | 无 partial/final |
| 二进制 plan | 只有 text（generic/sexp） | 无 |
| plan hash/param slot | 无 | 无 |
| batch 编码 | 无 | 无 |
| memo/cost/stats | 无 | 无 |

## 10. 待决问题

1. dendro 的 HTAP 是“行存+列存双引擎”还是“单机列式 + 未来分布式”？这决定 exchange/MPP 的优先级。
2. 二进制编码选 protobuf 还是自定义？是否需要跨语言（Go/Zig）消费？
3. 是否需要完整 Cascades/memo，还是 property-driven 两阶段 planner 足够？
4. batch 用 Arrow IPC 还是自定义 chunk？是否要零拷贝/共享内存？
5. 统计信息从哪里来（catalog/histogram/采样）？IR 只带引用还是带估算值？
6. 行级安全/列掩码在逻辑 IR 的哪个阶段注入？
7. 参数/plan cache 的失效键：catalog version、统计版本、SQL mode、collation、引擎选择。
8. 是否需要把 phys 作为独立 dialect，还是复用 std + 属性？建议独立，避免逻辑 op 被物理字段污染。

---

**一句话总结**：TiDB/Cockroach/FDB 证明“逻辑计划 + 物理计划 + protobuf/field-id 编码 + 属性/代价”是 HTAP 的成熟骨架；DuckDB 证明列式 batch/ColumnBinding 的必要性；Turso 提醒执行 IR 可以很紧凑但不能替代语义 IR。dendro 现在有 std 逻辑雏形，下一步必须补 **phys 物理层 + 物理属性 + 稳定二进制编码 + batch 编码**，否则 HTAP 只能停留在单机文本 IR。