# hyper-rust-lsp

Lightweight Rust language server for Cargo workspaces, traits and cross-crate navigation.

**Rust 代码导航 · 设计阶段**。当前仅包含开发规范、H1 契约草案和测试样例，尚无可安装的实现或已发布的 crate。

## 开发入口

1. 阅读[本仓开发任务书](docs/agents/rust.md)和 [Agent 工作说明](AGENTS.md)，确认本仓边界。
2. 对照[公共契约](docs/contract.md)和 [JSON 样例](docs/fixtures.json)建立首个可重复测试。
3. 按[验收标准](docs/acceptance.md)报告性能、正确性和未支持项，按[协作手册](docs/README.md)的模板交接。

## 首个里程碑

静态解析 Cargo 工作区和模块路径，支持跨 crate 的定义、Trait 与 impl 关系。

交付双 crate 夹具，包含重命名导入、两个 Trait 实现和条件编译歧义。验证不会执行 build.rs。

## 跨仓协作

本仓包含 [Core H1 草案快照](https://github.com/Hok1/hyper-lsp-core/tree/dd485a0ed70c4c8e945548fe229ffcf9d77cb7b5/docs)。该提交仅含文档，不能作为 Cargo 依赖。公共接口变更先向 Core 提案，待 G0 提供可编译提交后再锁定具体版本。

本仓可独立开发和测试。标准协议、嵌入式使用和离线运行的职责见[协作边界](docs/README.md)。不要依赖其他仓库的浮动分支。

## License

[MIT](LICENSE)
