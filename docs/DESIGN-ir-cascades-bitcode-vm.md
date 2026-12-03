# 设计：Cascades/Memo + Operator-Level Bitcode VM

> 决策（2026-12-02）：
> 1. A：完整 CockroachDB 规划路线——单逻辑表达式 + Memo + Cascades +
>    physical properties + exec factory + 分布式 fragment。
> 2. bitcode 是主执行格式，跨节点也用它；对外表现为 operator-level
>    bitcode VM。WASM 暂不考虑（本轮非目标，未来如需再评估）。
>
> 这两条把之前的 B（规则 + property-driven，Cascades 后置）和“bitcode 只做
> 本地/冷存储”都推翻了。ADR-6（不做 Cascades）正式重开。

## 0. 结论

    SQL AST
      → 逻辑表达式（RelExpr/ScalarExpr）
      → Memo groups + Cascades（normalize/explore/implement）
      → 选中物理表达式 + properties
      → exec.Factory
      → ExecutionPlan（fragments/exchange/remote scan）
      → dendro.bc（LLVM bitstream 容器 + Dendro operator VM ISA）
      → 各节点 operator-level bitcode VM 执行

- 一个逻辑 IR：RelExpr/ScalarExpr 家族；
- 一个搜索框架：Memo + Cascades；
- 一个执行格式：dendro.bc（主格式），文本 dendro.ir 只做调试/golden；
- 一个执行模型：operator-level VM（算子 DAG + scalar subprogram + Chunk/Arrow ABI）；
- 一个分布模型：fragment + exchange + remote scan；
- WASM 暂不考虑；当前只做 bitcode VM，避免分叉。

## 1. 分层

| 层 | 内容 | 是否语义 |
|---|---|---|
| AST | 方言 parser 产物 | 否 |
| LogicalExpr | std_query/std_dml/std_io op family；类型/schema/ColId/RLS | 是 |
| Memo | Group/GroupExpr/Reference；等价类 | 是（搜索结构） |
| PhysicalExpr | access path、join/agg 实现、Ordering/Distribution | 是（执行选择） |
| ExecutionPlan | Fragment/Exchange/RemoteScan | 是（分布） |
| dendro.bc | 上述计划的可执行编码 | 是（主执行格式） |
| VM | operator-level 解释/执行 | 运行时 |

### 1.1 逻辑表达式族

    LogicalExpr
      ├─ std_query: Scan/Filter/Project/Join/Aggregate/Sort/Limit/SetOp/CTE/...
      ├─ std_dml:   Insert/Update/Delete/Merge/Upsert/Returning
      └─ std_io:    Load/Export/Copy

- 共享 ColId、schema、placement/coverage、snapshot/txn_head/branch、
  PolicyFilter；
- std_dml/std_io 是 effectful op family，不是第二套 IR；
- RLS 在 optbuild/rewrite 阶段注入 PolicyFilter，进逻辑表达式。

### 1.2 Memo

    Group
      ├─ GroupExpr #1  (logical)
      ├─ GroupExpr #2  (logical equivalent)
      └─ GroupExpr #3  (physical implementation)
           children → Reference(Group)

- Group：逻辑等价类；
- GroupExpr：具体表达式；子节点是 Reference；
- 逻辑/物理属性、cost 挂在 Group/Expr；
- 同一子计划只存一份。

### 1.3 Cascades

- Normalization：谓词下推、投影裁剪、常量折叠、limit 下推、RLS 保持；
- Exploration：join 交换/结合、子查询去相关、setop 重写；
- Implementation：scan/index、hash/merge/nested-loop join、hash/stream agg、
  sort/topN、exchange；
- Required/Provided properties：Ordering、Distribution、Partition、Engine/Layout；
- Cost：rows/bytes/CPU/network；branch-and-bound。

property-driven 仍然是 Cascades 的一部分：required props 往下传，
不满足就插 enforcer（Sort/Exchange），不是被替换。

## 2. 物理层与分布式

### 2.1 属性

    PhysicalProperties {
      ordering: Vec<SortKey>
      distribution: Any | Single | Hash(keys) | Range(keys) | Broadcast
      partitioning: ...
      engine: Row | Columnar | Auto
      layout: Row | Columnar
    }

### 2.2 Enforcer

- Sort：满足 ordering；
- Exchange(Broadcast|Hash|Gather|Passthrough)：满足 distribution/partition；
- Materialize：递归 CTE/共享子计划；
- enforcer 也进 cost 和 bitcode。

### 2.3 ExecutionPlan

    ExecutionPlan {
      fragments: Vec<Fragment>
    }
    Fragment {
      id
      operators: DAG<Operator>
      sources: Vec<SourceEndpoint>
      sinks: Vec<SinkEndpoint>
      exchanges: Vec<ExchangeEndpoint>
    }

- RemoteScan 是 Operator，不是 placement；
- placement 决定 Scan 可选 source；RemoteScan 决定该 source 在远端执行；
- Exchange 是 Operator/Endpoint，负责跨 fragment 数据移动；
- 每 fragment 可独立编码为 bitcode，分发到节点。

## 3. Operator-Level Bitcode VM

### 3.1 两个概念

- LLVM bitstream：容器（magic、block、record、abbrev）；
- Dendro VM ISA：算子 opcode + 操作数 + Chunk/Arrow ABI + scalar ABI。

dendro.bc = LLVM bitstream 编码的 Dendro operator program；不是 LLVM IR。

### 3.2 Operator ISA（v0 草案）

    Source:  CurrentPoint | CurrentRange | MainColumnar | HistoryScan |
             RowFallback | MainPlusDelta | RemoteScan | Values
    Rel:     Filter | Project | Join(Hash|Merge|NestedLoop) |
             Aggregate(Hash|Stream, Complete|Partial1|Partial2|Final|Dedup) |
             Sort | TopN | Limit | Distinct | SetOp | Cte | RecursiveCte
    Move:    Exchange(Broadcast|Hash|Gather|Passthrough) | Materialize
    Sink:    Result | Insert | Update | Delete | Merge | Upsert | Returning |
             Load | Export | Copy

每个 Operator record：

    Operator {
      opcode
      inputs: Vec<PortRef>
      outputs: Vec<PortRef>
      payload: typed union（表/索引/ranges/keys/predicate program/agg spec/...）
      properties: PhysicalProperties（可选）
    }

- 不是通用 register VM；没有任意跳转/寄存器文件；
- 控制流只允许显式结构：RecursiveCte/Repeat 带迭代上限；
- scalar 表达式是独立子程序。

### 3.3 ScalarProgram

    ScalarProgram {
      steps: Vec<ScalarStep>     // col/const/cmp/arith/cast/function/jump...
      param_slots: Vec<ParamSlot>
    }

- eval_row / eval_chunk 双后端；
- Param(u16) 槽，不把参数值烧进 bitcode；
- NULL 三值逻辑/collation 语义与现有 eval 一致；
- scalar 程序也进 bitcode 的 SCALAR block。

### 3.4 bitcode blocks

    DENDRO_BC
      HEADER          magic + bitstream version + ISA version + capabilities
      TYPE_TABLE      SqlType/RelType/列
      CONST_TABLE     常量池（去重）
      STRING_TABLE    字符串表
      SCALAR          ScalarProgram 集合
      FRAGMENT        Fragment/Operator/Exchange DAG
      POLICY          RLS PolicyFilter（policy id/command/using/check）
      ANNOTATION      snapshot/txn_head/branch/source span/dispatch hint
      METADATA        catalog_version/stats_version/plan_hash

- 稳定 block/record ID；未知 block 可跳过（annotation/metadata）；
- 未知 opcode / ISA 版本 fail-closed；
- 确定性：固定字段顺序、常量/字符串表按引用序、浮点 IEEE 位模式。

### 3.5 语义 hash vs 执行 hash

- semantic_hash = FRAGMENT + SCALAR + TYPE + CONST + POLICY；
- execution_hash = semantic + ANNOTATION；
- cache key = (sql_hash, dialect, catalog_version, branch, policy_version?,
  placement_policy_version?)；
- snapshot/txn_head/branch/source span 不进 semantic hash；
- RLS PolicyFilter 必须进 semantic hash（安全语义）。

## 4. VM 执行

### 4.1 调用

    Invocation {
      parameters: Vec<Value>       // 对应 Param 槽
      snapshot: u64
      txn: TxnId
      branch: String
      user/role: Identity
      resource: {memory, cpu, deadline, cancel}
    }

### 4.2 执行模型

- Source 产 Chunk（push）；
- Operator DAG 逐算子 push；
- Sink 收结果/写回；
- Exchange 通过 Arrow IPC/RPC 跨节点；
- Aggregate/Sort/HashJoin 有 finish/EOS；
- LIMIT/EXISTS 用 Stop 令牌断流；
- 零行 Chunk 不推送；
- 单线程 v1；morsel/parallel 后续。

### 4.3 验证

执行前必须：

- opcode/arity/port graph 合法；
- 类型/schema 匹配；
- 无环（除显式 RecursiveCte/Repeat，带迭代上限）；
- Exchange 端点/partition keys 合法；
- 资源上限/递归深度；
- RLS policy 存在且不可移除；
- 不接受任意 host 指针/系统调用。

### 4.4 跨节点

    gateway:
      Cascades → ExecutionPlan → 每 fragment 编码 dendro.bc
      → scheduler 分发 fragment + Invocation
    node:
      VM validate → execute → exchange Arrow IPC

- bitcode 传程序，不传每行数据；
- 数据面 Arrow IPC/chunk；
- retry 幂等、cancel/deadline、backpressure；
- fragment 带 snapshot/branch/policy 引用。

### 4.5 WASM（暂不考虑）

- 本轮只做 bitcode VM，WASM 不作为目标；
- 未来若需要，再评估：
  - 把 DendroProgram lower 到 WASM 模块；或
  - 在 WASM runtime 里实现同一 operator/chunk ABI；
- 当前设计只需保证 ISA/Chunk ABI 与具体执行后端解耦，不引入 WASM 依赖。

## 5. 与 CockroachDB 的关系

| 层 | Cockroach | dendro |
|---|---|---|
| 逻辑/优化 | Cascades/Memo + optgen | 相同 |
| 物理属性 | Ordering/Distribution | 相同 |
| 执行计划 | exec.Node | ExecutionPlan |
| 分布式 wire | protobuf DistSQL | dendro.bc operator VM |
| 数据面 | coldata.Batch | Arrow IPC/chunk |
| RLS | optbuilder + Barrier | 相同语义 |
| 执行器 | processors | bitcode VM |
| 后续 | — | 暂不做 WASM |

这是 Cockroach 规划 + 自定义执行 VM。选 A 但换 wire/executor，是 hybrid，必须在 ADR 写清楚。

## 6. 对之前决策的修正

| 之前 | 现在 |
|---|---|
| B：规则 + property-driven，无 Cascades | A：Cascades/Memo + property-driven；ADR-6 重开 |
| bitcode 只做本地/冷存储 | bitcode 主执行格式，跨节点 |
| PlanNode 与 std 两套 | 一套 LogicalExpr；std_query/std_dml/std_io 是 op family |
| DML 不进 IR | std_dml 进 IR；std_io 批量 |
| RLS 可选 | PolicyFilter 进逻辑/Memo/bitcode |
| Exchange 只是属性 | Exchange 是 ExecutionPlan operator + bitcode fragment |
| 文本 canonical | 文本只做调试/golden；bitcode 是 canonical execution |

## 7. 分阶段

1. 统一 LogicalExpr + Memo 骨架
   - RelExpr/ScalarExpr；Group/GroupExpr/Reference；
   - logical/physical properties；
   - TableGen/optgen 风格 op 定义。
2. Cascades 最小闭环
   - normalization + implementation 规则；
   - cost v0（rows/bytes/network）。
3. exec.Factory + ExecutionPlan
   - fragments/exchange/remote scan；
   - property enforcement。
4. bitcode emitter + VM
   - LLVM bitstream writer/reader；
   - operator VM + verifier；
   - scalar VM + Chunk/Arrow ABI。
5. 跨节点
   - scheduler/retry/cancel/backpressure；
   - Arrow IPC exchange。
6. WASM backend（暂不考虑）
   - 不排期；未来如需再评估。

## 8. 未决

1. operator opcode 的最终集合/版本策略；
2. scalar ABI（步编码、寄存器/栈、参数槽）；
3. RecursiveCte/Repeat 的 VM 控制流与迭代上限；
4. Exchange 协议（Arrow IPC 还是自定义 chunk framing）；
5. bitcode 签名/认证（跨节点不可信输入）；
6. scheduler 归属：gateway 调度 vs 去中心化；
7. WASM：本轮不设计；未来再评估 lower 到 WASM 还是 WASM 实现 VM；
8. 文本 dendro.ir 与 bitcode 的等价测试/golden。

## 9. 实施状态（2026-12-02）

已完成的最小骨架：

- src/memo.rs：Group/GroupExpr/ExprId、LogicalProperties、
  PhysicalProperties、Distribution/Engine/Layout、Cost、Memo 去重与
  choose_best；
- src/cascades.rs：Rule trait、RuleKind、Cascades worklist、步数上限、
  missing group 校验；
- src/cascades_rules.rs：默认 implementation rules（scan/filter/policy_filter/
  project/join/aggregate/sort/limit）+ EnforceProperties（Sort/Exchange
  enforcer）+ ProjectOverProject/FilterOverFilter normalization + FilterIntoScan pushdown
  + JoinCommute exploration，按 cardinality 生成 row-based cost；
- src/exec_plan.rs：ExecutionPlan/Fragment/Operator/PortRef/ExchangeSpec，
  DAG 拓扑顺序校验、exchange 端点校验；
- src/bitcode.rs：LLVM-bitstream-style 容器（magic/block/record/VBR）、
  BitcodeProgram/Fragment/Operator（含 payload/scalars）、SCALAR/EXCHANGE/
  ANNOTATION/METADATA/POLICY record、encode/decode、deterministic 与版本/
  opcode 校验；
- src/exec_plan.rs：ExecutionPlan ↔ BitcodeProgram 的 v0 桥，scalar programs 与
  exchange specs 都往返；
- src/scalar.rs：ScalarProgram/ScalarStep/Value，row evaluator（column/const/
  param/compare/arith/not/jump/return）；已编码进 bitcode 的 SCALAR record；
- src/vm.rs：linear operator VM（Source → Filter/PolicyFilter/Project/Limit →
  Sink）+ DAG VM（内置 hash join + hash aggregate complete/partial1/final）、
  Chunk/FlowControl/Sink/Runtime、bitcode 执行入口；
- src/policy.rs：PolicyCommand/PolicySpec/PolicyCatalog/PolicySession；按
  table/command/role 解析 permissive/restrictive，并实现 PG 式 owner/force/
  bypass/row_security=off 决策；RLS policy 可进 ExecutionPlan、bitcode 和 VM
  PolicyFilter；
- src/schedule.rs：fragment → node 的 round-robin 调度骨架与 exchange 端点校验；
- src/arrow_chunk.rs：Value Chunk ↔ Arrow RecordBatch 边界，带可选 selection；
  Bool/Int64/Float64/Utf8/Null 往返；VM 提供 ArrowVm 线性执行路径和
  ArrowSink；
- src/exchange.rs：ExchangeHub + Arrow IPC stream 编码/解码；fragment/operator
  键控 FIFO 队列；ExchangeClient 提供 retry/cancel 抽象；
- tests/memo.rs、tests/exec_plan.rs、tests/bitcode.rs。

2026-12-02 补齐的部分：

- memo：Cost::plus/expr_total_cost/choose_best_bounded，最优计划按整棵子树成本比较；
- cascades：SearchStats + branch-and-bound，超预算 group 连同子树跳过；
- rls.rs：绑定期注入 PolicyFilter（permissive OR / restrictive AND），默认拒绝，
  改写 sinks/consumers/exchange，plan 可 bitcode 往返并由 VM 执行；
- exchange.rs：TcpExchangeServer/TcpExchangeTransport 提供真实网络 RPC；
- vm.rs：ArrowVm::execute_dag，DAG 的 Join/Aggregate 走 Arrow 路径；
- bitcode：DEFINE_ABBREV + abbreviated record，reader 支持 Fixed/VBR/Array，
  encode_unabbreviated 用于对比，llvm-bcanalyzer 接受两种编码。

2026-12-02 追加补齐：

- VM：Exchange 算子（本地物化多输入）、Sort（按 required ordering，NULLS FIRST/LAST）、
  Partial2 状态合并、Dedup 去重、Stream aggregate（校验输入按 group key 有序）；
  DAG 与 Arrow DAG 都支持 Exchange；
- Scalar：`as_column_compare`/`filter_column` 走列级快路径，Filter 不再逐行构造行缓冲；
- payload：`ScanSpec`（表/索引/keys/键区间）typed 视图，位编码可 bitcode 往返；
- cluster：心跳超时判定、节点失效后的 fragment failover（均衡到最空节点）；
- exchange：ExchangeClient 增加 in-flight 上限，超限即返回 backpressure；
- cascades：新增 index-scan alternative（selectivity 驱动）与 Exchange 网络成本，
  cost 不再只按 cardinality 估算。

非目标（v1 及以后的设计选择，不属于当前 backlog）：

- 以 Arrow 执行器替换 Value VM 的默认路径；
- partial2 之后的 streaming shuffle 与真实跨节点数据面调度（当前 TCP RPC 为参考实现）。

（统计信息驱动的代价模型已在 G4/G13 落地：`cost.rs` 读 `TableStats`/直方图，
见 `docs/ALIGNMENT-gap-closure.md`。）
