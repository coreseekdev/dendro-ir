# DESIGN: H34–H39 生产硬化

> 状态：2026-12-04 设计完成并已实现参考切片；宿主集成项见 PLAN §7。
> 范围：在 H7–H33 的 IR 契约与参考实现之上，补齐持久化、基准、协议、
> 共识、自适应优化与磁盘索引六块生产硬化能力。
> 本文只定设计与验收，不改变已有模块行为；实现阶段按 PLAN 的 DoD 执行。

## 0. 共同原则与决策假设

1. **契约先行**：每个阶段先加 trait / 状态机 / 数据格式，再给参考实现；
   宿主可替换 IO、网络、日志与文件系统。
2. **确定性测试**：崩溃与网络分区通过故障注入与确定性模拟覆盖，不依赖真实集群。
3. **兼容性**：新增磁盘/协议格式都带版本号与 checksum；旧格式读取窗口显式声明。
4. **不引入重依赖**：基准与协议实现优先用 std；共识为纯状态机 + 宿主日志。

### 决策假设（可在实现前调整）

| 编号 | 决策 | 理由 |
|---|---|---|
| D1 | H34 先做 **本地 POSIX 文件**，对象存储通过同一 `Disk` trait 后续接入 | 先把崩溃恢复做对，再抽象远端 |
| D2 | H36 先做 **PostgreSQL v3 协议** 的文本格式子集 | 生态最常用，类型/OID 映射清晰 |
| D3 | H37 实现 **参考 Raft 状态机**，日志与快照由宿主持久化 | 与项目“契约 + 参考实现”的定位一致 |
| D4 | H35 用 **自带 bench 二进制 + JSON 报告**，不引入 criterion | 避免依赖膨胀，便于 CI 门禁 |
| D5 | H39 索引格式 **little-endian + FNV-1a checksum**，v1 不做压缩 | 与仓库现有 checksum/编码约定一致 |

## 1. H34 持久化文件后端与崩溃注入

### 目标

把 `MemoryStorage` + `WriteAheadLog` + `SegmentSet` 落到真实文件，任意崩溃点恢复后
只丢失未 fsync 的写，且已提交数据、manifest、提交日志三者一致。

### 架构

```text
FileBackend
  ├── Disk trait (append / sync / read_at / write_atomic / remove)
  ├── WalWriter  -> wal/000001.log  (帧: magic|ver|kind|len|payload|crc)
  ├── SegmentStore -> data/seg-<id>.seg (复用 Segment 元数据 + 原始行)
  ├── ManifestStore -> manifest/CHECKPOINT (temp + rename + fsync dir)
  └── CommitStore -> commit/COMMIT.log (CommitGraph 的可重放记录)
```

### 关键接口

```rust
pub trait Disk {
    fn append(&mut self, file: FileId, bytes: &[u8]) -> Result<u64, IoError>;
    fn sync(&mut self, file: FileId) -> Result<(), IoError>;
    fn read_at(&self, file: FileId, offset: u64, len: usize) -> Result<Vec<u8>, IoError>;
    fn write_atomic(&mut self, file: FileId, bytes: &[u8]) -> Result<(), IoError>;
    fn remove(&mut self, file: FileId) -> Result<(), IoError>;
}

pub struct FileBackend<D: Disk> { disk: D, wal: WalWriter, manifest: ManifestStore }
impl<D: Disk> FileBackend<D> {
    pub fn open(disk: D) -> Result<Self, IoError>;
    pub fn append(&mut self, record: WalRecord) -> Result<u64, IoError>;
    pub fn sync(&mut self) -> Result<u64, IoError>;          // 返回 durable lsn
    pub fn checkpoint(&mut self, cp: StorageCheckpoint) -> Result<(), IoError>;
    pub fn recover(&mut self) -> Result<RecoveredState, IoError>;
}
```

`WalRecord` 扩展：保留现有 `Insert/Delete/Commit`，新增 `CommitMeta`（分支、parents、
at_ms、changes 的编码）与 `Ddl`，使 `CommitGraph` 可从日志重建。

### 恢复算法

1. 读 manifest：checksum 失败则尝试上一份（保留两代），都失败则报 `CorruptManifest`；
2. 校验 segment 文件存在且 checksum 匹配；缺失的 segment 视为未提交；
3. 从 `manifest.wal_lsn` 重放 WAL：遇到截断/校验失败即停止（丢弃尾部）；
4. 重放 `CommitMeta` 重建 `CommitGraph`，要求最后 commit 与 manifest 对齐；
5. 重新计算 `SegmentSet` 并写回新 manifest（幂等）。

### 崩溃矩阵（必须覆盖）

| 崩溃点 | 期望 |
|---|---|
| append 前 / 后、fsync 前 / 后 | 未 fsync 记录可丢，已 fsync 记录必须恢复 |
| 记录头完整、payload 截断 | 丢弃该记录及之后，保留前缀 |
| manifest temp 写一半 | 旧 manifest 仍可读 |
| rename 后、dir fsync 前 | 允许回到旧 manifest，但不得出现半新半旧 |
| segment 写一半 | 该 segment 不可见，已有数据不受影响 |
| WAL 与 manifest 都新但 commit log 旧 | 以 manifest+WAL 为准并补写 commit log |

### 测试与验收

- `tests/file_backend.rs`：正常写入/同步/重开、截断尾、manifest 两代回退、segment 缺失；
- `tests/crash_matrix.rs`：用 `FaultyDisk` 在枚举点注入失败，恢复后校验可见行与 commit；
- 压测：10k 次随机崩溃循环，已提交数据零丢失；
- `cargo test --workspace` 全绿，spec 增加 `DiskIo` / `FileBackend` 实体。

### 非目标

生产 IO 调度、direct IO、对象存储一致性语义、跨平台 Windows 文件锁。

## 2. H35 混合负载基准与 SLO

### 目标

给 TP / AP / streaming 混合负载建立可重复的吞吐、延迟、内存与恢复时间基线，
并提供可自动判定的回归门禁。

### 设计

- 新二进制 `src/bin/htap-bench.rs`，无新依赖，CLI 参数：
  `--duration 60 --tp-threads 4 --ap-threads 2 --stream-rate 1000 --data-rows N`；
- 负载：
  - TP：点写/点读/短事务提交（走 H21/H24）；
  - AP：scan/filter/join/aggregate（走 H23/VM），可配置选择率；
  - streaming：insert + checkpoint + 恢复（走 H19/H27）；
  - 后台：compaction（H16）与 GC（H22）并行。
- 报告 `BenchReport { throughput, p50/p95/p99, errors, peak_rss_mb, recovery_ms, compaction_lag }`，
  以 JSON 输出（手写序列化，避免新依赖）。
- 门禁：`--baseline path --max-p95-regression 0.10 --min-throughput-ratio 0.90`，
  超阈值返回非零退出码。

### SLO 建议（可配置，不写死）

| 指标 | 建议目标 |
|---|---|
| TP 点写 p99 | < 10 ms（单机、1KB 行） |
| AP 聚合 p95 | < 2 s（1e8 行扫描） |
| 恢复时间 | < 30 s（10 GB 数据 + WAL） |
| compaction 滞后 | < 5 min（持续写入下） |

### 测试与验收

- `tests/bench_report.rs`：报告统计、分位数、门禁判定；
- 三次连续运行关键指标偏差 < 5%；
- baseline JSON 入库，CI 脚本 `scripts/bench.sh` 可复现；
- 文档记录硬件、数据集与命令。

### 非目标

TPC-C/TPC-H 官方认证、跨机型绝对性能比较。

## 3. H36 完整 wire protocol 与驱动

### 目标

把 H30 的 `ProtocolSession` 接到真实 PostgreSQL v3 前端协议，支持 psql/驱动的基本
连接、预处理、绑定、执行、游标与错误码。

### 协议子集

| 方向 | 消息 |
|---|---|
| 前端 | StartupMessage、Query、Parse、Bind、Describe、Execute、Sync、Terminate、CancelRequest |
| 后端 | AuthenticationOk、ParameterStatus、ReadyForQuery、RowDescription、DataRow、CommandComplete、ErrorResponse、NoticeResponse |

- 阶段 1 仅 **text 格式**；binary 格式与 COPY 留到阶段 2；
- 认证：trust + cleartext password 两种，TLS 由宿主反向代理终止；
- 类型 OID：Bool/Int2/Int4/Int8/Text/Numeric/Timestamp/UUID 的最小映射，其余走 Text。

### 架构

```text
src/pg/
  codec.rs    -- 帧读写、长度与整数编码
  session.rs  -- 连接状态机（Startup/Ready/Extended/Copy）
  portal.rs   -- 命名 portal 与 Cursor 映射
  errors.rs   -- LowerError/VerifyError/TxnError -> SQLSTATE
  server.rs   -- TcpListener + Frontend/Executor traits（feature 可选）
```

`Frontend` trait 负责 SQL 文本到计划；实现可接 `dendro-sql`。`Executor` trait 负责
执行计划并返回行，参考实现直接使用现有 `Vm`。

### 错误码映射

| 内部错误 | SQLSTATE |
|---|---|
| 解析/绑定失败 | 42601 / 42P02 |
| 权限拒绝 | 42501 |
| 唯一冲突 | 23505 |
| 事务冲突/序列化失败 | 40001 |
| 资源/配额拒绝 | 53300 |
| 内部错误 | XX000 |

### 测试与验收

- `tests/pg_frames.rs`：每条消息的编解码黄金样例；
- `tests/pg_session.rs`：psql 风格完整会话（startup→parse→bind→execute→sync）；
- portal 挂起/继续、CancelRequest、错误后 ReadyForQuery 状态恢复；
- `src/bin/pg_gateway.rs` 可被 `psql` 连接并执行 `SELECT`；
- 与 H30 的协议契约测试共享语义。

### 非目标

完整 PostgreSQL 类型系统、COPY、逻辑复制协议、TLS 实现、连接池。

## 4. H37 共识与成员变更

### 目标

在 H31 的 quorum 复制之上补一个可测试的 Raft 参考状态机，覆盖选举、日志复制、
快照、单节点成员变更，并与 H24 的 2PC 决议集成。

### 状态机

```rust
pub enum Role { Follower, Candidate, Leader }
pub struct RaftState {
    pub current_term: u64,
    pub voted_for: Option<u32>,
    pub role: Role,
    pub log: Vec<LogEntry>,
    pub commit_index: u64,
    pub last_applied: u64,
    pub config: ClusterConfig,
}
pub trait RaftLog { fn append(&mut self, entry: LogEntry) -> Result<(), String>;
                   fn truncate(&mut self, from: u64) -> Result<(), String>;
                   fn entries(&self, from: u64) -> Vec<LogEntry>; }
pub trait RaftSnapshot { fn save(&mut self, index: u64, bytes: &[u8]) -> Result<(), String>;
                         fn load(&self) -> Option<(u64, Vec<u8>)>; }
```

- RPC：`RequestVote`、`AppendEntries`、`InstallSnapshot`，纯函数返回响应；
- 定时器由宿主 `tick(now)` 驱动，测试用确定性时钟；
- 成员变更阶段 1 仅支持 **一次一个节点** 的 add/remove，quorum 按新配置计算；
- 2PC 协调者决议写入 Raft 日志，follower 重放后完成 H24 的 recover。

### 测试与验收

- `tests/raft_state.rs`：任期单调、投票唯一、日志匹配、当前任期 quorum 才提交；
- `tests/raft_sim.rs`：确定性网络模拟（丢包/分区/重启），验证 election safety、
  leader completeness、state machine safety；
- 成员变更期间不出现双 leader；
- 快照安装后 follower 追赶且不重复 apply。

### 非目标

多节点联合共识（joint consensus）、租约读优化、跨地域 Witness。

## 5. H38 自适应优化器与计划管理

### 目标

用真实执行反馈修正基数估计，管理 generic/custom 计划与统计新鲜度，避免
“统计过期导致计划长期错误”。

### 设计

- `FeedbackStore`：按 `(plan_hash, operator_id)` 记录 `estimated_rows` 与
  `actual_rows` 的 EWMA；`ratio > 2` 连续 N 次触发重优化；
- `CostModel::apply_feedback`：用 H25 的 `calibrate` 思路修正扫描/连接系数；
- 计划模式：`PlanMode::{Auto, ForceGeneric, ForceCustom}`；Auto 下当参数选择性
  稳定且 generic 成本 < custom * 1.2 时复用 generic；
- 统计新鲜度：`StatsCatalog` 记录 `collected_at` 与采集时行数；表变更超过 10%
  触发后台 `AnalyzeJob`（H25）；
- 缓存：在 LRU 上增加 admission（只缓存预计复用 ≥2 次的计划），统计命中率/重优化次数。

### 测试与验收

- `tests/adaptive_plan.rs`：构造估计偏差，验证连接顺序/索引选择被纠正；
- `tests/plan_mode.rs`：generic/custom 选择边界；
- `tests/stats_freshness.rs`：行数变化触发 AnalyzeJob 与 stats_version 递增；
- 指标：cache hit ratio、reopt count、estimate error 分布。

### 非目标

学习型优化器、跨查询 workload 自动索引推荐。

## 6. H39 索引文件格式与大规模构建

### 目标

把 H33 的内存索引落成磁盘格式，支持并行构建、原子发布、构建期不可见与增量维护。

### 文件格式 v1

```text
+ header (64B): magic | version | index_id | key_count | columns | unique | checksum
+ key blocks:  prefix-compressed keys + varint rowids, 每个 block 4–8 KB
+ block index: first key of each block -> offset/length
+ bloom (optional): 每 block 一个 64-bit bloom，用于点查跳过
+ footer: block index offset | bloom offset | FNV-1a checksum
```

- 键编码：按类型做 order-preserving bytes（int 大端、text 按 collation、decimal 归一化）；
- v1 不做块压缩；预留 `encoding` 字段；
- 读取：mmap 或 `read_at`，block 级 checksum 校验。

### 构建与发布

1. 并行扫描基表 → 生成有序 run；
2. k-way merge → 写 key blocks + block index + bloom + footer；
3. fsync 文件 → 写 manifest `IndexVersion { base, status: Building }`；
4. 校验通过后原子切换 status=Visible（复用 H9 的 `IndexBuild` 阶段）；
5. 旧版本在 H22 租约与 H16 GC 安全后删除。

### 增量维护

- 采用 **base + delta**：base 为磁盘不可变索引，delta 为内存 BTreeMap；
- 查询合并 base 与 delta（delta 中 tombstone 覆盖 base）；
- delta 超过 base 的 10% 或行数阈值时触发 compact 到新 base；
- 唯一约束在 delta 中先校验，冲突回滚语句（复用 H33 语义）。

### 测试与验收

- `tests/index_format.rs`：编码/解码、block 边界、checksum 损坏；
- `tests/index_build_parallel.rs`：并行构建结果与单线程/内存 BTreeMap 等价；
- 构建崩溃：不可见、可重试、旧索引仍可查；
- `tests/index_incremental.rs`：base+delta 的插入/更新/删除/唯一冲突；
- 1e8 行构建的内存上限与耗时记录在 H35 基准。

### 非目标

倒排/全文/向量索引、压缩算法实现、在线 schema 变更。

## 7. 实施顺序与依赖

```text
H34 文件后端 ── H35 基准与 SLO
H36 PG 协议（可与 H34 并行）
H37 Raft（依赖 H31/H24，可与 H34 并行）
H38 自适应优化（依赖 H25/H14，可与 H39 并行）
H39 索引格式（依赖 H33/H9/H22）
```

- 建议里程碑 1：H34 + H36（可运行、可连接）；
- 里程碑 2：H35 + H39（有证据、有磁盘索引）；
- 里程碑 3：H37 + H38（集群与自适应）。

## 8. 模块与文件落点

| 阶段 | 新增 | 扩展 | 测试 |
|---|---|---|---|
| H34 | `src/disk.rs`、`src/file_backend.rs` | `src/wal.rs`、`src/storage.rs`、`src/lifecycle.rs` | `tests/file_backend.rs`、`tests/crash_matrix.rs` |
| H35 | `src/bin/htap-bench.rs`、`benches/baseline.json`、`scripts/bench.sh` | — | `tests/bench_report.rs` |
| H36 | `src/pg/{codec,session,portal,errors,server}.rs`、`src/bin/pg_gateway.rs` | `src/protocol.rs` | `tests/pg_frames.rs`、`tests/pg_session.rs` |
| H37 | `src/raft.rs`、`src/raft_log.rs` | `src/replication.rs`、`src/txn_protocol.rs` | `tests/raft_state.rs`、`tests/raft_sim.rs` |
| H38 | `src/feedback.rs` | `src/cost.rs`、`src/plan_cache.rs`、`src/analyze.rs` | `tests/adaptive_plan.rs`、`tests/plan_mode.rs`、`tests/stats_freshness.rs` |
| H39 | `src/index_file.rs`、`src/index_build.rs` | `src/index_maint.rs`、`src/lifecycle.rs` | `tests/index_format.rs`、`tests/index_build_parallel.rs`、`tests/index_incremental.rs` |

## 9. 风险与开放问题

| 风险 | 缓解 |
|---|---|
| 真实 fsync 在不同文件系统语义不同 | FaultyDisk 抽象 + 文档声明 POSIX 假设 |
| PG 协议边界多，易漏状态 | 黄金帧 + 完整会话状态机测试 |
| Raft 测试规模有限 | 确定性模拟 + 不变量断言，不追求性能 |
| 索引格式过早定死 | v1 带 version/encoding，预留压缩位 |
| 基准受机器噪声影响 | 固定硬件、三次取中位数、相对基线门禁 |

开放问题：对象存储是否进入 H34 第一版；PG 二进制格式是否提前；Raft 是否允许
嵌入现成库替代参考实现；SLO 的具体数值需产品确认。
