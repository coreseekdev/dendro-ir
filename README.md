# dendro-ir

Dendro IR v2: MLIR/LLVM-style SSA core for SQL（标准 SQL 核心方言 + 能力表）。
设计文档见 docs/；仓库纪律与分层 dialect 架构见上游 [dendro](https://github.com/coreseekdev/dendro) 的 docs/DESIGN-catalog-statement-ir.md §8。
表达方式与 TableGen 生成机制：docs/DESIGN-ir-expression.md；原型 schema 在 tools/tblgen/。
TableGen 生成器最小闭环：`cargo run -p dendro-tblgen`（见 tools/tblgen/README.md）。
std dialect 初稿：docs/DESIGN-ir-std.md（`tools/tblgen/std.td` → `src/schema_std_gen.rs`）。
HTAP IR 参考分析（TiDB/CockroachDB/DuckDB/Turso/FoundationDB）：docs/ANALYSIS-htap-ir-references.md。
HTAP 设计期对齐审计：docs/ALIGNMENT-htap-ir-design.md；Allium spec：spec/logical.allium（逻辑）+ spec/execution.allium（执行）。
生产 HTAP 差距与下一轮计划：docs/PLAN-htap-production-alignment.md。
RLS 支持现状：docs/ANALYSIS-rls-support.md（PG/Cockroach 原生；MySQL/SQLite/DuckDB/TiDB 无）。
Cascades/Memo + operator-level bitcode VM 设计：docs/DESIGN-ir-cascades-bitcode-vm.md。
优化器/执行骨架：`src/memo.rs`、`src/cascades.rs`、`src/exec_plan.rs`、`src/bitcode.rs`。
