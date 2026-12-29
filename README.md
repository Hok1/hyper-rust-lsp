# hyper-rust-lsp

离线 Rust 导航库，遵循 [H1](docs/contract.md)，使用[固定的 Core](docs/CORE_REVISION)。

**不兼容变更**　本分支已主动移除独立 CLI、oneshot、stdio 和 serve_stdio。外部进程调用方须迁移到嵌入式 SDK。历史版本不变。宿主通过 [Core 文件事实](docs/shared-rust.md) 管理索引，Windows x64 可启用 sqlite。

### C2 授权清单

宿主对已同步的授权域调用 `rust.bind_with_files(session.clone(), files, lease)`，files 实现 Core 的 WorkspaceFiles。使用返回的 Provider 和 Handle 配对查询，清单、权限或 revision 变化后重新绑定。见 [非驻留多 crate 测试](tests/manifest.rs)。

遍历完整清单时先记录规范路径，读取 Cargo.toml 和请求文档，再按模块关系读取可达文件。查询结束后释放视图。驻留内容走 Core facts。对仅存在于清单、没有 Session 票据的文本，按同样的提取租约临时分析，不向 Runtime 写 Saved。多次查询可能重复分析这些文件。可达文本总量仍受宿主输入租约约束，未能覆盖时不得视为全工程完整。

## 构建与验证

本地验证使用 Rust 1.97.1、edition 2024。在本仓根目录执行。首次环境需要预先通过 `cargo fetch --locked` 准备开发依赖。不要在被分析项目或夹具目录运行 Cargo。

~~~sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline --locked -- -D warnings
cargo test --workspace --locked --offline
cargo build --release --offline --locked --lib --no-default-features --features sqlite
cargo run --release --locked --offline --example probe
~~~

### 嵌入入口

当前锁定 Core editor.v1 e77194a6。Q68–70 使用同一 RustProvider 的 [Hosted 结构和关系接口](docs/hosted-rust.md)，包括离线源码准备、预算与回退说明。

优先用 core::SharedRust::install 或 install_with_targets 注册到宿主 Runtime，随后用 bind 借用已授权的 Session。旧入口保持兼容。宿主已核实唯一目标配置时可用 `core::create_provider_with_targets`。未知、多目标或来源不可信时请使用默认入口。

Core 宿主调用 `hyper_rust_lsp::core::create_provider(host, root)`，传入 `Arc<dyn HostServices>` 和以斜杠结尾的规范 file URI。见 [嵌入测试](tests/core.rs)。

库内[可运行示例](examples/probe.rs) 将相对路径与 UTF-8 内容交给 `create_provider(root_uri, workspace_id, files)`。初始 revision 和文档版本为 1。通过 query 或 query_with 查询，后者接受 AtomicBool。apply 写会话覆盖，confirm_save 仅接受宿主确认的磁盘内容，close 撤销指定覆盖，release 回收会话。只允许宿主提供已授权的文件。旧 create_provider 默认输入预算为 20,000,000 字节，含路径。

| 操作 | 当前范围 |
|---|---|
| definition / implementation | 路径依赖、mod、别名、显式重导出、Trait 和部分泛型及局部接收者 |
| references | 静态路径和可解析的方法调用，显式指定 includeDeclaration |
| typeDefinition / hover | 可解析类型声明、纯文本种类和限定名 |
| documentSymbol / workspaceSymbol | 声明列表和名称子串搜索 |
| routes | unsupported |


- 同一 Provider 内共享未变化文件的不可变记录。用 `replace_files(revision, files)` 传入宿主确认的整份授权快照，可处理新增、删除、改名和清单变化。关闭前保留会话草稿。
- `set_features(crate_name, active)` 接受已解析的活动 feature 列表。支持 feature 的 all、any、not 组合。未知平台条件保留歧义。传入库 crate 名，含连字符的包名默认换成下划线。
- `attach_dependency(owner, alias, root_uri, files)` 仅接收宿主显式提供的授权只读源码。可为显式依赖路径和带 Cargo 清单的标准库源码提供定义及类型声明查找。用 `detach_dependency(owner, alias)` 卸载。依赖不参加普通符号搜索或工作区引用。

## 使用限制

- 只分析支持的 Cargo 入口及静态语法。复杂泛型、局部作用域、可见性、同名 crate、通配导入、宏展开和 cfg 组合尚不完整，可能漏查或错跳。未知依赖和解析失败可返回 partial。禁止把小样本命中率外推到真实工程。
- 不下载依赖，不执行构建脚本、过程宏或目标程序，不启动 rust-analyzer。未授权的依赖和标准库保持离线缺失。当前不会自动解析 sysroot、Cargo.lock 或传递 feature 开关。
- 宿主通过 Core 管理持久化与输入租约。源码租约不代表全部堆分配。
- [依赖许可清单](docs/dependencies.md) · [MIT](LICENSE)

宿主按文件分批前可使用 [常规单包模块预选](src/bounded.rs)。

### editor.v1

宿主持有 SharedRust::connect 或 bind 的 Provider 和 Handle，通过 Core Editor::new 与 Editor::run 提交请求。Hover 和 SignatureHelp 只使用 H1 唯一精确目标，按 URI 和声明选区读取同一版本的签名。参数提示按已解析调用中的顶层分隔符计算。显式泛型调用在原签名后显示类型形参与调用点实参的对应关系。占位符、宏类型、生命周期或常量泛型无法完整对应时保留声明并标记 Partial，不推断实际类型。未知 cfg、竞争或未闭合调用不猜签名。宿主展示前检查代次和 revalidate。见 [编辑查询回归](tests/editor.rs)。

内置 default 格式化仅调整赋值和调用实参分隔符的水平空白。保留宏体、字符串、换行、尾逗号与选区外文本，不启动 rustfmt。

文件、受影响文件和项目诊断按文件返回首个 syn 解析错误。语法有效时，检查无属性顶层自由函数的直接 return 和尾表达式。仅报告单元类型或显式元组与字面量、纯字面量元组或空返回不匹配的情况。诊断可在文件内分页，不提供猜测性修复。项目模式要求绑定完整授权清单，按清单顺序分页扫描所有已授权的 .rs 文件，包括未挂载模块。宿主需读取到最后一页，缺少类型检查时始终为 Partial，不清空完整问题集。仅对相邻 let 且插入分号后全文件能通过语法解析的情况提供同文件修复。诊断 ID 和范围须同时匹配，应用前由宿主再次验证原文与版本。

### Rust field completion

The editor can complete a parsed field prefix in a statement or let initializer, including calls, references and tuples. It requires a unique same-file top-level struct or a visible struct in an unconditional direct child file named explicitly with self::child::Type or crate::child::Type (resolved from the current crate root even inside a sibling module) and a simple typed argument, typed local or struct literal in a free function. Within the same crate, proven pub and pub(crate) records and fields can be offered across files. For explicitly imported Serde derives, a single recognized camelCase rename_all helper preserves the Rust field spelling. Other helper attributes remain unproven. Results remain Partial. Nested scopes, unknown shadows, generic functions, conditional fields and dynamic receivers do not supply a proof. For a bare dot before a delimiter, one temporary parse can recover same-file and explicit child or sibling fields at that exact cursor. A dot trigger between adjacent dots before a method call can also offer fields without replacing the method suffix. Diagnostics still report the original syntax error. No recovered declaration enters navigation.

[Rust T1/T2 编辑验收](docs/editor-acceptance.md)
