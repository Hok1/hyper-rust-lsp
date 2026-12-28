# 共同验收与发布清单

## 统一测试方法

本期四个新仓为 Core、Java、Web、Rust，另有 AAW Desktop。Python 仅准备文档，不进入任何本期依赖、安装包或阻塞性 CI。各 Agent 在自己的 CI 生成机器可读报告，Desktop 负责跨仓组合验证。

|层级|验证内容|验收证据|
|---|---|---|
|Core|H1 正常、空、取消、过期、无权限、超预算、部分结果、未知能力；UTF-16、CRLF、分页一致性|带假宿主和假 Provider 的公共测试套件，其他仓可离线复用|
|语言|同一源码经 Rust 库、CLI JSON、stdio 三条路径比较目标 URI 和范围；缓存冷、热、修改、重启|固定夹具与预期结果，报告错跳、漏查和降级|
|组合|Desktop→Java / Web / Rust；HTTP 双向；相同会话、不同会话、不同 Worktree 和历史 Diff|用户操作到目标行全过程、截图、错误和时序|
|发布|打包后无网络启动，依赖许可证、校验和、版本、大小、内存、卸载恢复|平台、硬件、基线 SHA、各仓 SHA、锁文件、版本与原始采样|

建议各 Rust 仓提供 cargo fmt --all -- --check、cargo clippy --workspace --all-targets -- -D warnings、cargo test --workspace --locked 和 release 构建。独立语言仓追加 stdio 握手及停机、CLI 输出、离线能力、跨平台压缩包检查。嵌入式配置须单独构建，禁止 CLI 专属依赖意外进入 Desktop。按各平台实际支持矩阵执行。PR 跑快速测试，定时或发布前跑大型真实工程和性能回归；未执行的门禁标记未验证。

## 资源门禁

- AAW 全部项目、会话及全部语言合计新增峰值 **≤100 MB**，常态目标 ≤60 MB，未使用目标 ≤5 MB。安装包压缩增量 **≤15 MB**。语言单项目标为基础索引 ≤20 MB、常态导航 ≤35 MB、压力峰值 ≤50 MB，独立语言二进制压缩后 ≤10 MB。未激活语言接近零。各语言额度不能直接叠加。
- 单项目磁盘缓存默认 100 MB，全局 1 GB。超出时先清理不活跃派生数据，支持用户重建，绝不删除源文件。应用数据目录与工程隔离。
- Windows 使用相同构建同一工程的关闭功能基线，测完整进程树 Private Working Set，1 MB = 1,000,000 字节。逐时点求和后减稳定基线中位数，不能将不同时间的单进程峰值相加。记录启动、冷索引、热重启、30 文件切换、4 组符号查询、连续跳转、大批量变更、Worktree 切换、取消和退出。建议采样间隔 ≤80 ms，至少三轮，报告每轮最大值、常态中位数、残留及采样盲区。测试驱动单列，正式子进程全部计入。
- 其他平台记录可比的私有内存及口径差异。安装包在同平台同工具链同压缩设置下 A/B 对照。低端环境、冷缓存和大文件独立记录，避免只展示热态数据。

## 性能与正确性

|本地固定环境指标|目标|
|---|---|
|双 Shift、热文件搜索首批、符号首批、全文首批 P95|100 / 50 / 100 / 300 ms 以内|
|定义、文件结构、引用首批 P95|150 / 50 / 300 ms 以内|
|1 千 / 1 万个典型源码文件冷索引|3 / 20 秒以内|
|1 万文件无变化校准、单文件保存更新|1 秒 / 500 ms 以内|
|普通定义、跨模块定义正确率|≥99% / ≥98%|
|实现和引用召回率|分别 ≥95%|
|常见 Lombok、Spring 注入、MyBatis XML 双向|分别 ≥95%|
|静态 Controller URL、前后端静态关联|≥99% / ≥95%|
|跨 Worktree 误跳、已确认旧版本结果回写|0|

每类测试需有独立人工复核的预期集，记录总样本、命中、错跳、漏查、无结果、候选命中及错误候选。定义正确率以有效用例总数为分母，只计正确直达；多目标题单列。引用报告按目标集合计算精确率与召回率，固定是否包含声明。候选不折算为精确跳转。小样本不得宣称达到总体指标。IDEA 对照需固定版本、工程快照、输入和前十名结果；重点核对缩写、路径、重载、行列和接口搜索。

## 现有证据与未决风险

Windows PoC 使用 Desktop 主线 66d574437 的界面预览和较早 91342be67 的独立 Edge 前端联测。后者在 mall 工程中，完整服务加测试桥峰值 214.09 / 225.49 MB；仅源码 111.45 / 113.50 MB；逐文件 Tree-sitter + SQLite 原型 38.83 / 49.03 MB。原型用 Python 作为测试实现，与 Python 语言支持无关。没有原生 Tauri 管理层和完整搜索 UI，不能作为发布验收。RuoYi 的代理链调用曾被轻量原型漏查。Java 引擎需重新验证语义，不能继承其他工具的能力声明。

固定参考工程为 Spring PetClinic 3be767b4、RuoYi-Vue e7e15506、mall dcaa93b3、AAW 本身以及自建最小工程。真实工程按许可自行获取，公开仓不要提交本机路径、项目缓存、第三方整仓或私有日志。

## 版本和回滚

1. Core 提供 H1 兼容范围、一个确定提交和变更日志。各语言独立 SemVer，开发阶段可用精确 git rev 或本机未提交的路径覆盖，正式发布经 crates.io。禁止生产依赖浮动 main。
2. 每个语言仓自带 README、MIT、第三方许可、最小示例、能力表和已知限制。命名与可发布性上线前复查，首次发布需要明确授权。
3. AAW 维护兼容清单，记录 Core、各语言、外部协议版本及 feature 集合。确认仅一份兼容 Core 类型与 SQLite 原生链接实现。集成失败时回退同一组已验证版本，关闭失败语言仍保留基础搜索。
4. 缓存格式带版本。旧版不读无法理解的新格式，按独立版本目录安全重建。跨仓变更先加兼容适配，再迁移消费者，最后移除旧接口。

## Rust hosted query architecture

Production semantic code obtains workspace inputs through Core handles. The standalone
process owns initial input collection in main.rs, scan.rs, oneshot.rs and stdio.rs.
Hosted code may not delegate to those readers, launch project tools, open a database,
or maintain a shadow persistent index. Windows CI runs tests/architecture.rs on the
semantic source tree, including new modules, with injected bad examples. This is a
syntactic boundary check, not a type checker or a sandbox. Review new dependencies,
indirection and changes to the standalone boundary explicitly.

The authoritative Rust behavior register is [limits.md](limits.md). Changes to inputs,
exclusions, fallback, defaults, capacity or time limits must update it with units,
scope, authorization, impact and boundary tests. Internal page sizes must not cap totals.

### Query acceptance

Run cargo test --locked --offline --features sqlite --test architecture --test manifest
-- --test-threads=1 --nocapture. The uncalibrated manifest fixture reports per query
visit calls, entries delivered, source read callbacks and UTF-8 bytes returned, SQLite
hits, actual parser invocations, elapsed time and explicit peak leases. Callback counts
do not measure physical I/O. Leases do not measure process or Desktop tree memory.
The tail definition must survive more than 20 MB of reachable input and reopen with
no parses. Reading an unlinked source or any source after revoke fails the test.

A trusted Ready revision additionally requires a continuous watch generation and
complete authorized candidate index. First, repeated and calibrated restart queries must
avoid repository-wide visits, reads, hashing and parsing. Compare equivalent graphs
with unrelated branches added, require identical targets and record necessary paths.
Same-size writes, creates, deletes, renames, close, revoke, root changes and watcher
loss/overflow must invalidate the affected proofs before reuse. Check isolated drafts,
stale tickets, cancellation and honest Partial. A missing proof requires full safe
resolution or an explicit incomplete answer. An uncalibrated manifest supplies no
continuous watch proof. The uncalibrated test cannot certify Ready or Desktop UI gates.
