# Rust 共享文件事实 · Windows x64 本地候选

基于 Rust v0.1.0 f72191734a039e792916dda49492cf7e59f79dcf。Cargo.toml、Cargo.lock、docs/CORE_REVISION 固定 Core 64d3ee84c6891f454077a622d8148971106ce01d，关闭 Core 默认功能。此提交仅供本地协调，不覆盖已发布版本。

## 复现

在 Rust 仓根目录执行。Python 3.11.4 以上，Core 本地仓须含完整提交。首次执行脚本将指定提交通过 git archive 导出到被忽略的 target 目录并计算文件摘要。已有对应快照时跳过导出。源码替换仅对以下显式指定配置的命令生效。还原只需停止传入该配置，远端需先具备该提交才能正常拉取。

~~~powershell
python scripts/local-core.py ../hyper-lsp-core
cargo --config target/phase2.toml tree --offline --locked -i hyper-lsp-core
cargo fmt --all -- --check
cargo --config target/phase2.toml clippy -j1 --offline --locked --lib --test shared -- -D warnings
cargo --config target/phase2.toml test --offline --locked -j1 --test shared --test core --test batches --test hosted --test process --test navigation -- --test-threads=1 --nocapture
~~~

## 入口和所有权

宿主为每个授权域、工作树与工作区组合创建唯一 Runtime，使用唯一 scope 及规范根。仅在安装或更换配置时调用 SharedRust::install，传入规范化的库名和提取租约。单个已核实目标使用 install_with_targets，配置包含目标来源、测试状态和可选 feature 集。多个目标或未知选择保持保守。安装会替换该 Runtime 的 rust 分区，更换后丢弃旧连接。

宿主通过 Runtime::apply 输入已授权内容。多语言共用的连接应调用 SharedRust::bind 并传入同一 Runtime 已创建的 Arc<Session>。Rust 检查 scope，宿主仍须保证实例来源。Rust release 仅释放借用方资源。Rust 单独拥有连接时可以使用 connect。不要为同一 ID 重复调用 Runtime::session。查询走 collect 或 Hosted，generation 和请求 revision 从当前句柄取得。宿主负责编辑、关闭、保存、撤权与依赖失效。见 [可运行测试](../tests/shared.rs)。

Core 的单文件提取器在一次 syn 解析中生成两段独立可读的事实，导航使用定义、引用、导入和待绑定模块信息，Hosted 使用完整声明、签名、层级与关系端点。编码 v2 采用四字节小端偏移和两段 JSON，不包含文件正文、完整 AST 或连接对象。可信输入仅限同一注册器产生的进程内事实。文件提取按输入字节数乘 128 加 4096 做预检，输出容量上限为工作租约的一半。这是估算，未计量所有分配器、线程栈及瞬时对象。

Rust 在查询时结合已授权清单、文件集合和配置解析模块歧义。H1 共享路径面向标准根库及常规模块。工作区多包、二进制目标、Tauri、路径覆盖等不匹配上下文仍由原解析器处理，回退解析也计入 parses。每次查询仍枚举授权文件，组装后释放查询索引。旧 Provider 和独立 CLI 保持原实现。

Hosted 关系保留 32 文件、1 MiB 输入和 2048 行限制。模块发现和关系求解读取相同文件事实。每个绑定至多保留一份有独立租约的关系续页，绑定完整查询范围、版本与代次，末页或释放时归还。预算不足以保留续页时可从文件事实重建。结构翻页仍解码声明。cfg、宏、清单缺口和无法证明的方法签名保守降级，类型别名与泛型替换仍可能少报。

## 验证回执

Windows x64，rustc/cargo 1.97.1，离线 debug。格式检查与上述 Clippy 通过。测试 94/94，其中旧入口 81 项，共享入口 13 项。旧 Core 7507a5b7 上新增未保存模块无法枚举，同一测试仅切换至 64d3ee84 后通过。没有额外草稿清单。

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
