# HTAP IR 设计对齐 spec

`htap-ir.allium` 是从以下文档提炼的**设计期行为契约**：

- `docs/DESIGN-ir-expression.md`
- `docs/DESIGN-ir-std.md`
- `docs/ANALYSIS-htap-ir-references.md`
- `docs/ANALYSIS-rls-support.md`
- mono-repo 初始设计：`~/src.db/dendro-db/dendro/docs/design/ir-spec/`（ADR-1..6、02/04/06/09/11/12）

它不描述实现，而是描述 HTAP IR 必须保证的行为：PlanNode/placement、列身份、
Chunk、bitcode、cache key、RLS policy。

## 命令

```sh
cd dendro-ir
allium check spec/htap-ir.allium
allium analyse spec/htap-ir.allium
allium plan spec/htap-ir.allium
```

当前状态（2026-12-02，allium 3.6.1）：

- `check`：0 error / 0 warning / 15 info（未行为化字段）
- `analyse`：0 findings
- `plan`：37 个测试义务

对齐结论与逐项差距见 `docs/ALIGNMENT-htap-ir-design.md`。
> 2026-12-02：Cascades/Memo 与 operator-level bitcode VM 已定为 A 路线；
> 当前 spec 尚未建模 Memo/Group/VM ISA/Invocation，下一步补。
