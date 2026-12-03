# 设计：Dendro std dialect 初稿（semantic IR）

> 对齐注意（2026-12-02，更新）：mono-repo 初始设计 ir-spec/02 的 PlanNode 使用
> ColId + schema + placement/coverage。本草案已把 `std.field` 改为 ColId
> (`ColIdAttr`)，`std.scan` 增加 `branch`（`as_of` 原有）；placement/coverage
> 仍未进入 op 属性，差异见 docs/ALIGNMENT-htap-ir-design.md §1.5/§3。
>
> G1（2026-12-02 完成）：`tools/tblgen/std.td` 现在是 `std.*` 的唯一事实源；
> `ops/std.td` 已删除，约束声明移到 `ops/constraints.td`，`ops/*.td` 只保留方言扩展；
> `ops::lookup_op` 对 `std.*` 一律读 `schema_std_gen`。
>

> 状态：设计草稿（2026-12-02）。这是 `tools/tblgen/std.td` 的说明，不是最终
> 稳定规范；目的是把“语义 IR 的第一版 op 集合/类型/属性”定到可生成、可编译、
> 可测试的程度。生成物：`src/schema_std_gen.rs`；测试：`tests/std_schema.rs`。
>
> 前置契约见 `DESIGN-ir-expression.md`：canonical 文本是 MLIR generic form；
> 运行时手写，op schema 由 LLVM TableGen 生成；关系值是 `!rel<...>`，标量是
> `!scalar<SqlType>`。

## 1. 类型模型

| 类型 | 含义 | 备注 |
|---|---|---|
| `!rel<name: type, ...>` | 关系/子查询/CTE/集合运算结果 | 列名 + `SqlType` + nullability |
| `!scalar<SqlType>` | 标量表达式 | `!i64`/`!text` 是语法糖 |
| `!bool` | 谓词 | 与 `!scalar<bool>` 区分，便于 verifier |
| `!table<name>` | 表符号 | 后续加 catalog/scope |
| `!token` | DML/DDL effect token | 写操作串行化 |
| `!tuple<...>` | 多返回值 | 函数/行值 |
| `!unit` | 无结果 | 终结符 |

**硬约束**：`std.field` 必须接 relation；列引用不再是无源 `std.column`。
关系值的列类型由 `!rel` 携带，verifier 才能检查列存在性与类型。

## 2. std op 集合（35 个）

### 2.1 关系/结构

| Op | 操作数 | 结果 | 关键属性/region |
|---|---|---|---|
| `std.table` | — | `!table` | `name` |
| `std.values` | — | `!rel` | `rows`, `types?`（显式列类型，见 §2.1.1） |
| `std.scan` | `!table` | `!rel` | `as_of` |
| `std.field` | `!rel` | `!scalar` | `index`, `name` |
| `std.filter` | `!rel`, `!bool` | `!rel` | — |
| `std.project` | `!rel`, variadic `!scalar` | `!rel` | `names`, `wildcard` |
| `std.join` | `!rel`, `!rel`, `!bool` | `!rel` | `kind` |
| `std.aggregate` | `!rel`, variadic `!scalar` | `!rel` | `keys_len`, `aggs: List<AggSpec>` |
| `std.window` | `!rel`, variadic `!scalar` | `!rel` | `calls: List<WindowSpec>` |
| `std.distinct` | `!rel` | `!rel` | — |
| `std.sort` | `!rel`, variadic `!scalar` | `!rel` | `asc: List<bool>` |
| `std.limit` | `!rel` | `!rel` | `limit`, `offset` |
| `std.setop` | `!rel`, `!rel` | `!rel` | `kind` |
| `std.cte` | — | `!rel` | region `body`, `name` |
| `std.subquery` | `!rel` (outer) | `!rel` | region `body` |
| `std.recursive_cte` | `!rel` (base) | `!rel` | region `step`, `name` |

#### 2.1.1 `std.values` 的显式类型

内联 VALUES 的类型由前端 binder 提供，IR **不**从字面量推断（`"1"` 既可能是
int 也可能是 text，`NULL` 没有类型）。`types` 是按列顺序的逗号分隔 token，
支持 `i64/i32/bool/text/float/decimal`（未知 token 落入 `!other`）：

```text
// 两列 (i64, text)，两行
%v = std.values {
  rows = [["1", "alice"], ["2", "bob"]],
  types = "i64,text"
} : !rel<...>
```

降界结果：`Source(Values)` 带两列 schema（`c0: i64`、`c1: text`）；
没有 `types` 时 schema 保持 unknown，由后续 binder/engine 决定，不做猜测。

### 2.2 标量表达式

| Op | 操作数 | 结果 | 属性 |
|---|---|---|---|
| `std.literal` | — | `!scalar` | `kind`, `value` |
| `std.bool_literal` | — | `!bool` | `value` |
| `std.arith` | `!scalar`, `!scalar` | `!scalar` | `op` |
| `std.compare` | `!scalar`, `!scalar` | `!bool` | `op` |
| `std.logic` | `!bool`, `!bool` | `!bool` | `op` |
| `std.not` | `!bool` | `!bool` | — |
| `std.concat` | `!scalar`, `!scalar` | `!scalar` | — |
| `std.cast` | `!scalar` | `!scalar` | `target_type`, `kind` |
| `std.function` | variadic `!scalar` | `!scalar` | `name` |
| `std.case` | variadic `!scalar` | `!scalar` | `has_else` |
| `std.is_null` | `!scalar` | `!bool` | `negated` |
| `std.in_list` | `!scalar`, variadic `!scalar` | `!bool` | `negated` |
| `std.between` | `!scalar`, `!scalar`, `!scalar` | `!bool` | `negated` |
| `std.like` | `!scalar`, `!scalar` | `!bool` | `negated`, `escape` |

### 2.3 DML / 终结符

| Op | 操作数 | 结果 | 备注 |
|---|---|---|---|
| `std.insert` | `!table`, `!rel` | `!token` | Effectful |
| `std.update` | `!table`, `!rel`, `!bool` | `!token` | Effectful |
| `std.delete` | `!table`, `!bool` | `!token` | Effectful |
| `std.return` | `Any` | — | Terminator |
| `std.yield` | variadic `Any` | — | Terminator |

## 3. 关键设计选择

### 3.1 一个 `binary` 拆成 `arith` / `compare` / `logic`

旧 `std.binary` 用 `AnyOf<Expr, Bool>` 同时覆盖算术、比较、布尔，verifier 无法
判断结果类型。新设计按结果类型拆分：

- `arith` / `concat` -> `!scalar`
- `compare` / `logic` / `not` -> `!bool`

这样 `std.filter` 的 `pred` 只接受 `!bool`，不会把算术表达式误当谓词。

### 3.2 `field` 绑定 relation

`std.field` 的第一个操作数是 `!rel`，结果 `!scalar`，`index`/`name` 只用于
诊断和发射。verifier 用 relation schema 检查：

- `index` 越界 -> 错误；
- `name` 与 `rel.columns[index]` 不一致 -> 错误（或 warning，取决于严格度）；
- 结果类型 = 列类型。

### 3.3 结构化属性，不再 dotted keys

`std.aggregate` 的 `aggs` 是 `List<AggSpec>`，每个 `AggSpec` 含
`func/distinct/is_star/arg_index`；`std.window` 的 `calls` 类似。禁止
`aggs.0.func` 这种 flat map。

### 3.4 region 表达 CTE/子查询

- `std.cte`：`region body` 产生 `!rel`，通过 `std.yield` 返回。
- `std.subquery`：`outer` 是显式操作数，`region body` 可引用它；相关子查询
  不靠隐式捕获。
- `std.recursive_cte`：`base` + `region step`；`step` 的 block args 承载
  上一轮迭代的 relation，后续 verifier 检查支配/不动点。

### 3.5 DML 用 token 串行

`insert/update/delete` 返回 `!token`，后续写操作消费前一个 token（或由 pass
插入 chain）。`RETURNING` 后续再加 `std.returning` / region；当前先不把
`RETURNING` 伪装成 SELECT。

## 4. 文本示例（generic form）

```text
module {
  func @q(%t: !table<users>) -> !rel<id: i64, name: text> {
  ^bb0:
    %0 = "std.scan"(%t) {as_of = ""} : (!table<users>) -> !rel<id: i64, name: text>
    %1 = "std.field"(%0) {index = 0, name = "id"} : (!rel<...>) -> !i64
    %2 = "std.literal"() {kind = "number", value = "10"} : () -> !i64
    %3 = "std.compare"(%1, %2) {op = ">"} : (!i64, !i64) -> !bool
    %4 = "std.filter"(%0, %3) : (!rel<...>, !bool) -> !rel<...>
    "std.return"(%4) : (!rel<...>) -> ()
  }
}
```

pretty form 由 `assemblyFormat` 生成 printer；canonical 仍是 generic。

## 5. 与旧 IR 的映射

| 旧 `Plan`/`!plan` | 新 std |
|---|---|
| `Plan::Scan` | `std.table` + `std.scan` |
| `Plan::Filter` | `std.filter` |
| `Plan::Project` | `std.project` + `std.field` |
| `Plan::Join` | `std.join` |
| `Plan::Aggregate` | `std.aggregate` |
| `Plan::Window` | `std.window` |
| `Plan::Cte` | `std.cte` region |
| `Plan::SubqueryScan` | `std.subquery` region |
| `Plan::IterativeScan` | `std.recursive_cte` region |
| `sqlparser::Expr` 树 | `std.field/literal/arith/compare/...` SSA |

迁移时旧 `!plan` 只读；新 producer 不再产生 `!plan`/`!expr`。

## 6. verifier 规则（下一阶段）

1. **类型**：`std.filter.pred` 必须是 `!bool`；`std.join.on` 必须是 `!bool`；
   `std.field` 结果类型来自 relation schema；`std.setop` 两侧列数/类型兼容。
2. **region**：`std.cte/body` 必须 yield 一个 `!rel`；`std.recursive_cte/step`
   block args 与 base schema 一致。
3. **属性**：`AggSpec.arg_index` 在 `exprs` 范围内；`keys_len <= exprs.len()`；
   `WindowSpec.partition_len/order_len` 与 expr 数匹配。
4. **effect**：DML token 不被乱序消费；读操作不依赖 token。
5. **支配**：跨 region 捕获必须显式；block args 覆盖所有跨块边。

## 7. 未决问题

1. `!scalar<SqlType>` 与 `!bool` 是否合并为 `!scalar<bool>`？本文保留 `!bool`
   便于谓词约束；代价是类型系统多一个构造。
2. `std.field` 的 canonical 是 index 还是 name？本文两者都存，verifier 交叉检查。
3. `std.aggregate` 的 `exprs` 布局（keys 在前 + `keys_len`）是否够用？是否需要
   独立 `std.agg_call` op/region？
4. `std.literal` 的结果类型是否应按 `kind/value` 推断？当前声明 `!scalar`，
   具体 `SqlType` 由 verifier/属性补充。
5. `!table<name>` 没有 catalog/scope；多 schema/多租户需要 `TableRef`。
6. 相关子查询只支持一个 `outer`；多个外层值需要 block args 或 tuple。
7. DML/DDL/RETURNING 只定义了 token 形状，没有完整 effect/权限语义。
8. `std.case` 用 variadic operands + `has_else`，是否需要 region 以表达分支？
9. effect token 是显式 chain 还是 analysis 注入？涉及 pass 重写难度。

## 8. 实施状态

- `tools/tblgen/std.td`：35 个 std op，已由 `llvm-tblgen` 解析。
- `tools/tblgen/fixtures/std.json`：JSON 快照。
- `src/schema_std_gen.rs`：`dendro-ir` 后端生成并编译。
- `tests/std_schema.rs`：relational core、field/relation、structured attrs、
  region、DML/token/terminator 断言。
- `tools/tblgen/tests/closed_loop.rs`：std fixture -> 两种输出字节级重生成。

这不是最终 std 方言；下一步是把它接到 lowering/verifier，并把旧 `ops/std.td`
的 41 个 legacy op 逐步迁到这套 schema。