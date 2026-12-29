# Rust 共享文件事实 · Windows x64 v0.1.5

基于 Rust v0.1.0 f72191734a039e792916dda49492cf7e59f79dcf。Cargo.toml、Cargo.lock、docs/CORE_REVISION 固定 Core ea477d99482399fb556bafe4fa8a4e46aa87014f。默认不启用 SQLite。

## 复现

Windows 发布 CLI 仅使用内存。以下持久化示例需从源码显式启用 sqlite 特性。所有编辑器请求使用宿主 Runtime，无需额外进程。

~~~powershell
cargo fetch --locked
cargo tree --features sqlite -i hyper-lsp-core --locked --offline
cargo test --offline --locked -j1 --features sqlite --test shared --test persisted -- --test-threads=1 --nocapture
cargo build --locked --offline --features sqlite --bin hyper-rust-lsp
~~~

## 跨进程复用

宿主按工作区、工作树、规范根与授权代次生成唯一 scope，使用同一 Arc<Budget>。Runtime::new 使用内存。Windows 上启用 sqlite 后可使用 Runtime::open_cached，所有语言共用同一实例。每次启动重新确认并提供当前已保存内容。只把草稿作为 Edit 输入。先停止派发与展示，再调用 try_revoke 撤权。正常结束释放所有运行时和连接引用。禁止从缓存恢复授权或枚举工作区。

$cache 表示已创建、仅当前用户可访问、工程外且本次授权专用的绝对目录。index 使用 cli 工作区，query 使用请求的 workspaceId。scope 不同时使用不同目录。授权变更或异常退出后不要复用原目录。省略 --cache-dir 走内存，或重新授权后使用新私有目录。单次命令仍接收 revision 1。

~~~powershell
./target/debug/hyper-rust-lsp.exe index --root fixtures/pair/api --cache-dir $cache --cache-stats --json
./target/debug/hyper-rust-lsp.exe index --root fixtures/pair/api --cache-dir $cache --cache-stats --json
~~~

预计首次 parses=2，重启 hits=2、parses=0。hits 仅表示磁盘命中。--cache-stats 将统计写入 stderr。命令行输入上限 20,000,000 B，总显式预算 64 MiB，提取预留 32 MiB，数据库额度 100,000,000 B。见 [重启与隔离测试](../tests/persisted.rs)。SQLite 及跨语言缓存由 Core 管理。缓存保留标识符与引用信息，须按私有数据管理。cfg 和显示签名使用源范围，在当前授权文本上还原。

## 分批释放已保存源码

启用 SQLite 的宿主可用同一会话的 Session::facts_batch 预热每组 1 至 32 个不同的已保存 Rust 文件视图。视图使用 SharedRust::analysis 注册的配置。H1 与 Hosted 复用同一份 Core 事实。失败组不得计入完整覆盖，模块与依赖仍需按当前授权快照绑定。普通查询保持按需读取。宿主消费完查询结果并释放文本引用后，可按当前会话和 revision 调用 Core 的 `Runtime::release_saved`。旧票据随即过期，已释放的模块不再可见，缺失模块的查询保持 Partial。宿主保留完整授权清单，重新核实源码后通过 Saved 提交。启用 SQLite 时，相同内容可复用持久事实，修改内容仅重新提取受影响文件。真实删除仍使用 Deleted。默认内存模式不保证释放后免解析。见 [跨文件导航和重新授权测试](../tests/persisted.rs)。

## 入口和所有权

宿主为每个授权域、工作树与工作区组合创建唯一 Runtime，使用唯一 scope 及规范根。仅在安装或更换配置时调用 SharedRust::install，传入规范化的库名和提取租约。单个已核实目标使用 install_with_targets，配置包含目标来源、测试状态和可选 feature 集。多个目标或未知选择保持保守。安装会替换该 Runtime 的 rust 分区，更换后丢弃旧连接。

宿主通过 Runtime::apply 输入已授权内容。多语言共用的连接应调用 SharedRust::bind 并传入同一 Runtime 已创建的 Arc<Session>。Rust 检查 scope，宿主仍须保证实例来源。Rust release 仅释放借用方资源。Rust 单独拥有连接时可以使用 connect。不要为同一 ID 重复调用 Runtime::session。查询走 collect 或 Hosted，generation 和请求 revision 从当前句柄取得。宿主负责编辑、关闭、保存、撤权与依赖失效。见 [可运行测试](../tests/shared.rs)。

Core 的单文件提取器在一次 syn 解析中生成两段独立可读的事实，调用记录使用名称位置、括号和参数分隔符的字节偏移。导航使用定义、引用、导入和待绑定模块信息，Hosted 使用完整声明、签名、层级与关系端点。v10 增加 trait 形参与 impl 实参的顺序映射。Hosted 在已解析的 trait 路径上核对方法参数及返回值，支持直接替换为基础类型和 impl 类型参数。完全限定的标准 Vec、Box、Option、Result 可逐层核对构造器、参数顺序和替换结果。未证明的嵌套替换、别名、生命周期及常量泛型保留 Partial。旧版 Rust 事实首次使用时需要重提取。v11 隔离显式遮蔽宏的引用。v12 解析 json! 的嵌套对象与数组中的显式 Rust 表达式，字符串键、字符串内容和 null 不作为路径。无法完整解析时保留 Partial，不执行工程宏。v13 记录直接返回不匹配的字节区间和元组长度，首次使用需重新提取。编码 v14 采用四字节小端偏移和两段 JSON，不包含文件正文、完整 AST 或连接对象。可信输入仅限同一注册器产生的进程内事实。正文由宿主和查询输入租约约束。使用 Core install_elastic。working_bytes 为每次冷提取临时工作区的最低预留。根据正文跨度和词法单元估算 syn 工作区，采用两者较大值。该估算可能高估注释和字符串，也不保证覆盖所有分配。先计数两段 JSON，再申请完整输出并直接写入 Core FactWriter。内存模式非驻留导航采用相同的临时工作区预留。全局租约不足时显式返回 BudgetExceeded，不发布前缀。SQLite 写入仍需检查独立磁盘配额，在线可用不代表已持久化。显式租约不包含全部 syn AST、线程栈及瞬时对象，不能等同进程峰值。

Rust 在查询时结合已授权清单、文件集合和配置解析模块歧义。H1 文件事实 v14 延迟绑定模块名、相对路径和 Tauri 证据，支持多包、二进制目标和显式模块路径。查询按当前清单及可达模块绑定，未知 cfg 模块保持全局覆盖不完整。仅在可信目标下，其他文件存在未决模块时，当前文件可独立证明的无条件顶层函数定义仍可直达。须通过唯一局部绑定和条件检查，子模块调用还要求唯一无条件父模块通配导入。缺文件、解析失败和重复挂载仍阻止直达。可信库配置分区使用 neutral-main-v1 标识。src/main.rs 存储不应用库 cfg 的导航投影。实际 Cargo 绑定与投影不一致时（例如自定义库路径指向 src/main.rs 或其他包），保留原解析路径，回退计入 parses。旧分区需冷提取一次。每次查询仍枚举授权文件，组装后释放查询索引。旧 Provider 与 stdio 保留兼容实现，index 和 query 使用共享路径。

Hosted 按宿主实际输入租约遍历可达模块，逐文件合并关系事实。模块发现和关系求解读取相同文件事实。每个绑定至多保留一份有独立租约的关系续页，绑定完整查询范围、版本与代次，末页或释放时归还。预算不足以保留续页时可从文件事实重建。结构翻页仍解码声明。cfg、宏、清单缺口和无法证明的方法签名保守降级，类型别名与泛型替换仍可能少报。

## 阶段二历史回执（内存版 64d3ee84）

Windows x64，rustc/cargo 1.97.1，离线 debug。格式检查与当时的 Clippy 通过。测试 94/94，其中旧入口 81 项，共享入口 13 项。旧 Core 7507a5b7 上新增未保存模块无法枚举，同一测试仅切换至 64d3ee84 后通过。没有额外草稿清单。

- 并发两会话共用一个基础文件，H1 定义和 Hosted 多次翻页合计解析一次。两个同版本草稿加基础共三次。相同保存和关闭没有增加解析。失效后首次重新查询累计四次，另一 provider 仍复用同一 Arc。
- 257 文件经 WorkspaceSymbol 分页仅解析根库和可达模块，删除模块后返回 Partial。跨文件 trait 两页解析两次，替换目标后累计三次。旧页拒绝，同名无关 trait 不会接管。参数同数量但 u8 与 u32 不匹配不产生精确 override。
- 仓库 pair/api 的 Render 命中 model.rs 零基 (0,10)。本仓真实 config.rs 的 TrustedLibraryTarget 与 Hosted 名称范围一致。授权外编辑、过期查询、取消、预算不足均有反例。
- 两个 65536 B 会话输入租约和 2 MiB 提取租约下，显式租约峰值 2228224 B，查询后 132501 B，全部释放后 0 B。不能换算为进程驻留内存。

同一次本地回归的极小函数夹具，15 轮热查询中位数。组合和分项独立计时，组合包含请求构造与断言。

| 操作 | 旧入口 | 共享入口 |
| --- | ---: | ---: |
| 定义 | 168.8 µs | 298.7 µs |
| 两页结构 | 1160.2 µs | 290.3 µs |
| 定义加两页结构 | 1165.9 µs | 686.7 µs |

共享入口冷组合单次 1.2518 ms，第二会话单次 0.6752 ms。热定义仍有解码和重新绑定开销，暂不替换默认入口。后续优先验证 Core 提供的受租约约束、同票据失效的只读解码视图，避免语言侧另建长期缓存。

未验证全工程准确率、进程内存、发布性能、真实运行中的解析中途撤权竞态、重启复用或 SQLite。持久化前需引入稳定的内容及配置键、编码迁移与跨文件依赖失效，不使用进程内指纹作为持久凭据。

### 授权清单与重开

使用同一 Runtime 注册 SharedRust，在会话同步后用 bind_with_files 返回的配对实例查询。绑定清单后，H1 通过 visit_files 确认可访问路径。H1 对当前 Cargo 上下文可复用的源文件通过 read_with_facts 联合读取正文和导航事实。当前页按需绑定可达模块，不缓存跨页正文。交付时 Core 仍会独立验证权限与版本。宿主应在每次 read 时重新检查路径权限和快照。清单读取失败不改用驻留清单，修改或撤权后必须重新绑定。非驻留查询不写 Saved，不推进 revision。批量预热继续使用 facts_batch。Windows 内存模式下，Core 在共享预算内保留可回收的事实。每次仍读取授权正文并核对摘要。预算回收后按需重新提取，最后一个会话关闭后释放缓存。Cargo 配置不匹配时使用原始正文按实际上下文解析。

运行 cargo test --locked --offline -j1 --features sqlite --test manifest 验证跨包重开、清单变化、会话草稿和缺模块。

Rust facts v14 record byte offsets for direct typed receivers and unconditional fields. No locally inferred type is promoted to a navigation target.

Rust facts v15 add unconditional module names and offsets for explicitly qualified direct child receivers and exported fields. Resolve against the currently authorized Cargo graph at query time.

Rust facts v16 cache a completion-only projection for an unfinished field in an otherwise parseable document. The original parse and one recovery attempt count separately. Paging reuses the projection. Invalid syntax stays incomplete.

Rust facts v17 record same-crate field visibility for explicit child paths. The receiver still requires a unique declaration in the authorized module graph. An unconditional grouped import of both Serde derives and a recognized derive list can establish the narrow rename_all camelCase case. Ambiguous imports, local serde modules, unknown attributes and conditional fields do not establish this proof. No macro expansion or wire-name substitution is performed. This is Partial completion evidence only.

Rust facts v18 retain the explicit receiver and unconditional module declarations for an unfinished field. Only the transient completion query for that exact document and caret can use them. H1 and Hosted keep the original source. A method suffix after two dots requires an explicit dot trigger.

An explicit crate-qualified field can be independent of unrelated pending modules. The H1 definition must already have one exact local binding. Both files must be unique unconditional children of one crate root. The original field access must bind to the declared type, with one visible record and matching field spans. These facts precede cfg selection. Conditional or missing participants cannot supply the proof. This exception does not apply to references, recovered syntax, or inferred candidates.

Rust facts v19 apply known target and feature conditions to named struct fields in H1. Unresolved cfg and cfg_attr on the record or field keep field definitions and references partial, even when a references request omits the declaration. No new target facts are inferred. The pre-selection completion proof remains conservative about annotated fields.

Rust facts v20 reuse verified field cfg for member completion on valid and repaired receivers. Unresolved conditions, cfg_attr and other field attributes remain excluded. Conditional fields cannot establish an unconditional cross-module definition when the graph is incomplete. Earlier facts are rebuilt on demand.

Rust facts v21 distinguish inherent impl blocks with the same header by their sorted associated names and kinds. Reordering blocks or editing method bodies preserves identity. Adding or removing members can change the block and child IDs. Identical blocks without distinguishing members remain ambiguous. The first authorized read rebuilds earlier facts. Subsequent clean reopens reuse v21.

Rust facts v22 retain direct return-shape diagnostics on free functions and files with literal documentation attributes. Conditional attributes, computed documentation and other macros remain unverified. These diagnostics provide no automatic edit and remain Partial. Earlier Rust facts are rebuilt on the first authorized read.

Rust facts v23 isolate closure parameter bindings from captured receiver types. Explicit crate-rooted receiver paths with no generic arguments can bind to the current module graph. Inferred or destructured parameters cannot inherit an outer receiver by name. Earlier Rust facts must be rebuilt on demand to discard stale reference paths.

Rust facts v24 record public free functions and explicit crate-rooted sibling calls before cfg filtering. The provider checks the live module graph, unique binding and declaration before allowing direct definition and the corresponding hover or signature help. Unrelated pending modules cannot supply proof. Global reference coverage remains partial when dependencies or conditional modules are unresolved. Earlier Rust projections are rebuilt on demand. No H1 or Core revision change is required.

## 可信模块范围

Windows sqlite 宿主先把完整授权的已保存源码用 SharedRust::analysis 对应的批次写入 Core，再 release_saved。v24 语义字节兼容，分析配置增加 scope-v1，旧配置首次重新提取。没有键的文件不能当作负证据。Desktop 应在根目录、授权、监听覆盖和草稿代次同步后执行以下步骤。

1. WorkspaceFiles::trusted_epoch 仅在能证明没有遗漏事件时返回不可复用的代次。confirmed_digest 使用同代次已校准确切 UTF-8 字节的 SHA-256。不能从时间戳或长度推断。没有证据返回 None。
2. 调用 bind_with_files 后，在前台查询之外显式执行 provider.prepare_candidates(&handle, session_id, &cancel)。校准独立计时，验证全部授权路径和外部模块图。返回 false 表示继续完整求解。Stale 时丢弃旧绑定，重新同步。不可在每次查询时临时重建绑定或重复校准。
3. 仅当前绑定的定义、基于定义的 Hover 和参数签名以及编辑补全使用投影。保留图节点、不能证明模块局部的声明、显式挂载和 Core 无条件文件。按调用位置跟踪别名、通配来源和成员所属模块，直到不再出现新文件。在候选上执行原解析和消歧，再验证绑定。候选键不等于完整结果或访问权限。
4. 相同长度替换、保存、关闭、监听断连或溢出、换根、重新授权、外部数据库写入后不得复用旧证明。需要绑定新代次再校准。引用、实现、项目诊断、符号和 Hosted 关系仍走各自完整路径，不能从局部定义证明推导全局完整性。

仅草稿变化时，宿主可保留无草稿时 handle.host.prepare_candidates(session_id, rust.analysis(), &cancel) 取得的 Core 成员证明。每次 revision 前进后用同一会话和可信清单重新 bind_with_files，在新 Provider 上调用 provider.rebind_candidates(&handle, session_id, &proof, &cancel)。Rust 会重新验证当前模块图与 cfg，纳入全部草稿。返回 false 时继续用新绑定完整求解。过期、取消或拒绝访问时丢弃结果，不能沿用旧句柄或旧语义。此路径仍需遍历清单核对模块拓扑。

定向回归使用 cargo test --locked --offline --features sqlite --test manifest -- --exact prepared_scope_excludes_unrelated_siblings --nocapture。

## Windows SQLite 工作区符号流

Core #43 及以上可在正常的已保存批次内同时写入独立声明段。完整导航与 Hosted 事实仍为 v24，Windows SQLite 分析配置追加 symbol-section-1。旧库用同一路径，宿主重新授权后以现有 facts_batch 流程在后台逐文件补建，不清库。未覆盖、库不可用或无可信摘要时沿用完整 H1 查询。损坏的同配置记录须按受影响 URI 失效后重建。

1. 在可信保存态校准期间调用 provider.symbol_catalog(&handle, session_id, &cancel)。宿主提供与当前授权和连续监听代次绑定的 authorized_digest。Rust 重新核对 Cargo 根、清单、外部模块、cfg 和 URI 顺序。仅在所有可达文件的声明段都有效、非产出路径已由本次模型确认时返回 Some。草稿起步、不可证明的上下文及排序不等价返回 None 时走完整求解。
2. 在同一绑定和 revision 内复用 Catalog，调用 catalog.stream(term, page_size, &cancel, |items, partial| { ...; Ok(()) })。按原文件和声明顺序回调，保留同名多项与 UTF-16 名称范围。页面是临时借用，消费者若需复制须自行计费。partial 表示 H1 语义缺口，不能从已读页数推断完整性。只有成功耗尽后的 Exhausted.total 才是本次实际输出总数，Partial 时不保证未知依赖的结果。
3. 编辑、变更授权、监听失效、关闭会话或切换根后丢弃旧 Catalog。任何错误都撤掉本轮暂存及已展示的临时结果。取消、拒绝和过期不能继续，预算或缓存不可用时在当前有效授权下重走完整 H1。引用、定义、实现等不得借用符号流的覆盖证明。

定向验证使用 cargo test --locked --offline --features sqlite --test manifest symbol_projection -- --test-threads=1。
