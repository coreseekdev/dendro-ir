# 对齐审计 v2：按 dendro mono-repo 初始设计校正

> **最终架构决策（2026-12-02）**：优化器路线选 **A：Cascades/Memo**；ADR-6
> “不做 Cascades”正式重开。bitcode 是**主执行格式**，跨节点使用；执行层是
> **operator-level bitcode VM**；WASM 暂不考虑（本轮非目标）。详见
> `docs/DESIGN-ir-cascades-bitcode-vm.md`。

> 结论：**部分已对齐，部分仍未对齐；此前的分析把一些“初始设计已决定”的项
> 重复列成了差距。** 先纠正前提，再逐项回答你的 1-8。
>
> 依据：`~/src.db/dendro-db/dendro/docs/design/ir-spec/`（ADR-1..6、02、04、06、09、11、12）。
> Allium spec 已按该设计重写，并拆为 `spec/logical.allium`（逻辑）与
> `spec/execution.allium`（执行契约）。
> 当前检查：0 error / 0 warning / 15 info；`analyse` 0 findings；`plan` 37 个测试义务。

## 0. 先纠正三个前提

### 0.1 初始设计是“一个逻辑 IR + placement”，不是“双引擎/双 IR”

`01-决策记录.md` ADR-1 明确：

> 一个逻辑 IR；TP/AP 差异表达为 Scan 节点的 placement 属性与 coverage 区间，
> 不设两套 IR、不设两个引擎。

你第 7 条已确认：**TP/AP 是两套物理实现，逻辑部分统一**。这正好落在 ADR-1：

- **两套物理实现** = Delta 行 / Main 列（以及 History/RowFallback）作为
  `ScanAlt` 的候选，由 placement/coverage 派发；
- **逻辑部分统一** = 只有一套 `PlanNode`，没有第二套逻辑 IR；
- 因此“双引擎”是**物理实现层**，不是“双 IR”。ADR-1 继续成立。

初始 `02` 的 `NodeAttr` 是：

```text
schema: Vec<(ColId, Ty)>          // ColId = 查询内唯一列号
placement: Vec<ScanAlt>           // 仅 Scan；Current/Main/History/RowFallback...
snapshot: u64                     // gap-free watermark
txn_head: Option<root>            // 显式事务冻结根
```

### 0.2 “分布式”不是初始设计 v1 的范围

`04` ChunkPlane 明确 **v1 单线程顺序执行**，morsel 并行是 v3；
`08` 里程碑也没有 distributed exchange/MPP。

你第 2 条要求**一开始就考虑分布式**，这**修改了初始设计的 v1 范围**：
不是“v3 再开 ADR”，而是现在就要在 IR 里预留/设计：

- `Partition` / `Exchange`（broadcast/hash/gather/passthrough）；
- remote scan / placement 的跨节点表达；
- 跨节点一致性与 branch/snapshot；
- 分布式下的 RLS/权限、参数、bitcode。

判定：**分布式是新增范围，未对齐；IR 设计要从第一天带这些位置。**

### 0.3 “只写 + branch”已有存储语义，但 DML 不在逻辑 IR

- 存储：append-only OSS（WAL/CBF 段/manifest 只增），branch 在 manifest refs；
- `02` 的 `snapshot/txn_head` 承载一致性；
- `11-DML` 明确 **DML 不进派发器**，v1 UPDATE/DELETE 复用
  RowFallback/Current 路径；DML 不是 `PlanNode` 的一类。
- 因此“只写”不会自动变成 IR 语义；如果要在 IR 里表达 tombstone/append，
  需要新增设计，不能假设已完成。

## 1. 逐项回答你的 1-8

### 1. 分布式 / 双引擎 / 大量 OSS / 只写 / branch

建议按初始设计落成：

- **一个逻辑 IR**：`PlanNode` + `NodeAttr`；
- **placement × coverage**：Scan 节点携带 `ScanAlt` 候选：
  `CurrentPoint` / `CurrentRange` / `MainColumnar` /
  `HistoryScan` / `RowFallback` / `MainPlusDelta`；
- **OSS 是放置层**：Main 列存段、WAL、manifest 都在对象存储；IR 不出现
  “OSS 对象路径”，只出现 placement/coverage；
- **branch**：`branch` 进 cache key 与 prepared 重校验；
  `snapshot/txn_head` 管一致性；
- **分布式（从第一天）**：`Partition`/`Exchange`（broadcast/hash/gather/
  passthrough）作为独立执行方言；逻辑 `PlanNode` 只留 placement/coverage，
  但 IR 设计必须能表达跨节点 scan、partition key、exchange 边界；
- **只写**：append-only 是存储不变量；IR 侧先保持 SELECT 逻辑计划，
  DML 按 `11` 的边界走 Source 层。

**判定**：逻辑/placement 已对齐（ADR-1 确认）；分布式/只写 DML 未对齐；
分布式是**新增范围**，不能再按 v1 单线程做。

### 2. 自定义二进制，类似 LLVM bc

方向可行，且与“贴 LLVM”一致。但要说清是**bitcode 风格**还是**直接复用
LLVM bitstream**：

- 建议 **自定义 `dendro.bc`**（不引入 LLVM 依赖）：
  - magic + version；
  - section/block 表：types、strings、constants、plan、scalar；
  - 稳定 op code（从 TableGen/op schema 生成）；
  - varint/zigzag、type table、string/constant dedup；
  - 未知 block 可跳过；版本 fail-closed；
  - 确定性字节序 + 固定字段顺序；
  - 与 `dendro.ir v1` 文本等价：同一 `PlanNode` 两种表示，
    round-trip。
- 不建议直接复用 LLVM bitstream：会绑定 LLVM 版本/库，且 LLVM bitcode 是
  为 LLVM IR 的 block/abbrev 设计的，SQL 计划用不上其复杂度。
- “LLVM bc 类似”应吸收的是：**紧凑、分块、类型/常量表、可跳过未知块、
  版本化**，不是其具体字节格式。

**最终**：bitcode 是主执行格式，跨节点使用；LLVM bitstream 只做容器，
Dendro operator VM ISA 定义执行语义。注解进 ANNOTATION block，但不进
semantic hash。具体布局/等价测试仍是未决项。

### 3. 优化器：最终选 A（Cascades/Memo）

初始 ADR-6 说“不做 Cascades/Memo”，但最终决策改为 **A：完整 CockroachDB
规划路线**，因此 **ADR-6 重开**：

- 单逻辑表达式族（RelExpr/ScalarExpr）；
- Memo groups + GroupExpr/Reference；
- normalization / exploration / implementation 规则；
- logical/physical properties（Ordering/Distribution/Partition/Engine）；
- cost + branch-and-bound；
- exec.Factory → ExecutionPlan → bitcode VM。

property-driven 仍然存在：required properties 往下传，不满足插 Sort/Exchange；
它是 Cascades 的一部分，不是 B 的替代。

**判定**：已决定（A）；实现工程量最大，必须分阶段。

### 4. Arrow IPC，暂定不排除自定义

初始设计 ADR-4 已经定了 v1：

- `Chunk` 是接口：`schema + arrays + len + selection`；
- v1 实现包装 **arrow ArrayRef/RecordBatch + selection**；
- 边界：`Chunk ↔ RecordBatch` 零拷贝；禁止逐行跨界；
- 自研可变向量/chunk 池推迟到 profiling 证明分配是热点。

所以 **Arrow RecordBatch 已是 v1 合同**；Arrow IPC 是跨进程 exchange 的
自然延伸。自定义 chunk 可以藏在 `Chunk` 接口后，不影响逻辑 IR。
**判定**：已对齐（Arrow v1）；IPC 细节待分布式决定。

### 5. “Stats” 是什么（解释）

Stats = **数据分布统计**，不是行数据。例如：

- 表/列的行数（row_count）；
- 不同值个数（NDV）；
- min/max（CBF 段的 zone map）；
- 可选直方图/分位数。

优化器用它决定 join build 侧、扫描选择率、是否重排。初始设计 **明确不把
stats 放进 `NodeAttr`**（02 §1）：

> 明确不进属性束：统计信息（进 catalog 带版本）、执行细节、编码方式。

所以：

- stats 存在 catalog/元数据，带 `catalog_version`；
- 计划只带 `schema/placement/snapshot/txn_head`；
- cache key 含 `catalog_version`，stats 变化若推进版本则失效；
- HTAP 的 CBF zone map/min-max 可作为 stats 来源，但属于 catalog/存储层，
  不进 IR 编码。

**判定**：已对齐（初始设计已答）；需要补“stats 版本是否独立于 manifest”的
小决定。

### 6. “RLS” 是什么（解释）

RLS = Row-Level Security，行级安全。例子：

```sql
-- 策略：tenant_id = current_user
SELECT * FROM orders;
-- 实际执行：SELECT * FROM orders WHERE tenant_id = current_user;
```

还有列掩码（column masking，如手机号只显示后四位）。要求：

- 用户 SQL 没写，但必须自动加；
- 不能被优化掉/绕过（子查询、join、view、prepared 都要覆盖）；
- 必须进入计划/编码，否则跨进程执行会丢策略；
- 分支/对象存储场景还要考虑 branch 权限。

现有数据库支持情况（详见 `docs/ANALYSIS-rls-support.md`）：

| 系统 | 原生 RLS | 机制 |
|---|---|---|
| PostgreSQL | 是 | `CREATE POLICY` + `ENABLE/FORCE RLS` + `USING/WITH CHECK` + `BYPASSRLS` |
| CockroachDB | 是 | `CREATE POLICY`；optbuilder 加 Select + **Barrier(leakproofPermeable)** |
| SQL Server | 是 | `CREATE SECURITY POLICY` + predicate function；FILTER/BLOCK |
| Oracle | 是（VPD） | `DBMS_RLS` + Data Redaction |
| Snowflake / BigQuery | 是 | row access policy + `GRANT TO` / `FILTER USING` |
| MySQL / MariaDB | 否 | 无原生 `CREATE POLICY`；视图/应用层 |
| SQLite / Turso | 否 | 视图/触发器/应用层 |
| DuckDB | 否 | 无原生 RLS；MotherDuck secure view |
| TiDB | 否 | `PLACEMENT POLICY` 是放置策略，不是行安全 |

初始设计没有 RLS；只提到 view provenance 为将来 ACL/definer 铺路。建议抄
PostgreSQL/CockroachDB：

- **绑定期注入** `PolicyFilter`（command/permissive/using/with-check），
  位于用户谓词之前；
- 外层包 **`Barrier(leakproofPermeable)`**，阻止非 leakproof 谓词跨过，
  防止行存在性侧信道；
- `removable = false`；verifier 对受保护表要求 policy filter；
- 文本/bitcode 必须保留；cache key 加 policy/catalog 版本；
- RLS 在所有 placement（Delta/Main/History/RowFallback）和分布式节点生效。

**判定**：未对齐；设计参考已明确（PG 语义 + Cockroach Barrier）。

### 7. “Plan cache key” 是什么（解释）

Plan cache key = 查表用的“计划缓存索引”。初始 `06` 已定：

- **L1（纯 AST）**：`(xxh3(sql), dialect)`，不含 schema，所以 DDL 不用失效；
- **L2（绑定产物）**：`(xxh3(sql), dialect, catalog_version)`；
  `catalog_version` = manifest version；DDL 推进即整体 miss；
- **branch 必须入键**（Q7）：不同分支同名表 schema 可不同；
- **prepared 执行前重校验** `(schema_version, branch)`；
- 参数化模板缓存含 `Param(u16)` 槽，不把参数值替换进 SQL；
- stats 若独立版本，可加 `stats_version`；placement 策略若可配置，加
  `placement_policy_version`。

所以 key 不是“计划唯一 ID”，而是“在什么 schema/branch/参数模板下可复用”。
**判定**：已对齐（初始 06 已答）；只需补 stats/placement policy 版本。

### 8. 独立方言

初始设计是 **一个逻辑 IR + 唯一执行方言 ChunkPlane**。建议把“独立方言”
解释为：

- `dendro.ir`：逻辑方言（PlanNode/ScalarProgram）；
- `chunkplane`：独立**执行方言**（Source/PipeOp/Sink/Chunk）；
- 两者不是两套逻辑 IR；执行方言由逻辑计划 + placement 派生。

这既满足“独立方言”，也不违反 ADR-1。若你要两套独立语义 IR（逻辑 + 物理
各自完整），那就是重开 ADR-1。

## 1.5 新 dendro-ir 草案与初始设计的两个未合并点

上面的 A/P/N 是“mono-repo 初始设计是否已答”。但**新的 dendro-ir 设计**
（`DESIGN-ir-std.md` / `std.td`）还没有吸收初始设计的两点：

1. **列身份**：初始 `PlanNode` 用 `ColId`（查询内唯一列号）+
   `NodeAttr.schema`；新的 `std.field` 仍用 `index + name`，
   且没有 `ColId`。这是未对齐。
2. **placement/coverage**：初始 `Scan` 带 `Vec<ScanAlt>`；
   新的 `std.scan` 只有 `table + as_of`，没有 placement。
   这是未对齐。
3. **文本形式**：初始 `dendro.ir v1` 是 MLIR-like 自定义汇编
   （`%t0 = scan`）；新的 `DESIGN-ir-expression` 选的是
   MLIR **generic form**（`"std.scan"`）。两者需要二选一或明确分层。

所以“设计期对齐”要分两列看：**初始设计**已答的项，和**新 crate 草案**是否
采用。下面矩阵只回答前者；新 crate 的合并状态见 §3。

## 2. 校正后的对齐矩阵

| 能力 | 初始设计 | 当前判定 |
|---|---|---|
| 单逻辑 IR + placement/coverage | ADR-1/02 已定 | **A** |
| TP/AP 两套物理实现、逻辑统一 | ADR-1 + 你第 7 条 | **A** |
| ColId + schema 稳定 | 02 `NodeAttr.schema` | **A** |
| snapshot/txn_head | 02 | **A** |
| branch（manifest/cache） | 06/Q7 | **A** |
| Delta/Main/History/RowFallback | 02/04 | **A** |
| ChunkPlane push 管线 | ADR-2/04 | **A** |
| Chunk = Arrow + selection | ADR-4/04 | **A** |
| 文本 `dendro.ir v1` | 09 | **A** |
| 二进制 bitcode | 未设计 | **N** |
| 规则优化器（无 Cascades） | ADR-6/12 | **A** |
| stats 在 catalog 带版本 | 02 | **A** |
| L1/L2 cache key | 06 | **A** |
| RLS/列掩码 | 初始未设计；参考 PG/Cockroach | **N** |
| 分布式 Partition/Exchange/RemoteScan | 初始 v1 单线程；你第 2 条要求第一天考虑 | **N** |
| 只写/tombstone DML | 11（DML 不进 IR） | **P** |
| plan hash / 参数槽 | 06 参数槽有；hash 未定 | **P** |
| bitcode 确定性/round-trip | 未设计 | **N** |

图例：A=已对齐；P=部分；N=未对齐。

## 3. 新 crate 与初始设计的合并状态

| 项 | 初始设计 | 新 dendro-ir 草案 | 状态 |
|---|---|---|---|
| 列身份 | `ColId + schema` | `std.field index+name` | **未合并** |
| Scan placement | `Vec<ScanAlt>` | `std.scan table+as_of` | **未合并** |
| 文本 | `dendro.ir v1` 自定义汇编 | MLIR generic form | **未合并** |
| Chunk | Arrow + selection | 未实现 | 初始已定，新 crate 未接 |
| bitcode | 未设计 | 未设计 | **已决定：LLVM bitstream 主格式 + operator VM** |
| RLS | 未设计 | 未设计 | 参考 PG/Cockroach，待落地 |
| 分布式 | v1 单线程 | 未设计 | 已定范围，待设计 |

这三项（列身份/placement/文本）必须先合并，否则 `std` 会变成与
初始设计并行的第二套逻辑 IR，违反 ADR-1。

## 4. 仍然需要拍板的事项

1. **分布式 IR 形态**：`Partition/Exchange/RemoteScan` 放独立执行方言
   （已倾向独立方言，见 DESIGN-ir-cascades-bitcode-vm.md）；具体 fragment
   边界/调度/重试还没定。
2. **bitcode ISA**：operator opcode 集合/版本；scalar ABI；RecursiveCte/Repeat
   控制流；Exchange framing（Arrow IPC vs 自定义）。
3. **RLS**：`PolicyFilter + Barrier` 的 bitcode 编码；policy 版本复用
   catalog_version（PG 决策）已倾向，需落到 spec。
4. **只写 DML**：`std_dml` 进 IR 已定；append/tombstone 的物理 lowering 待定。
5. **stats 版本**：manifest version 足够，还是独立 stats version。
6. **cache key**：是否需要加 `placement_policy_version`。
7. **VM 安全**：bitcode 签名/认证、资源上限、不可信节点。

## 5. Allium 当前状态（2026-12-03 重构）

规范按代码的两层拆分，不再用单棵 `PlanNode` 树描述物理计划：

- `spec/logical.allium`：`Module`/`Function`/`Block`/`Operation`/`Attr`/`Type`
  与 `WindowSpec`/`FrameSpec`；
- `spec/execution.allium`：`ExecutionPlan`（`fragments/root/scalar_programs/
  policies/txn`）、`Fragment`/`Operator`、`ExecOp` 16 个变体、`ScanSpec`/`DmlSpec`、
  物理属性、`ExchangeSpec`/`FlowSpec`、bitcode、RLS policy、git 式
  `Commit`/`Change`/冲突/策略、`TableStats`、`PlanKey`、`Session`/`PlanCache`。

检查与守卫：

```text
allium check   → 0 error / 0 warning（两份文件）
allium analyse → 0 findings
tests/spec.rs  → 上述断言
tests/spec_alignment.rs → spec 实体都有同名 Rust 类型；ExecOp 变体齐全
```

已修正的旧差异：`as_of` 降界现在强制 `SourceKind::HistoryScan`；
`Chunk` 按代码建模为 `width/len`（selection 只在 `ArrowChunk`）；
`PlanKey` 增加 `stats_version`；catalog 冲突允许全局条目（`table_id` 可选）。

生产 HTAP 的剩余差距不在 spec 本身，而在实现（类型/约束、存储快照、DDL、
流式状态、并行/容错），见 `docs/PLAN-htap-production-alignment.md`。

## 6. 结论

- **已对齐**：单逻辑 IR + placement、TP/AP 两套物理实现（Delta/Main/
  History/RowFallback）、ColId/schema、snapshot/branch、ChunkPlane、Arrow Chunk、
  stats catalog、L1/L2 cache；
- **已决定、未实现**：Cascades/Memo（A）、operator-level bitcode VM、
  bitcode 主执行格式、分布式 Exchange/RemoteScan；
- **部分对齐**：只写 DML、plan hash/参数槽；
- **未对齐**：RLS 落地、bitcode ISA 细节、VM 安全、分布式调度；
- **下一步**：写 `DESIGN-ir-cascades-bitcode-vm.md`（已完成初稿），
  并把 Memo/Group/Properties/VM/Invocation 补进 Allium spec。