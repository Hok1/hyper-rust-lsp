# Rust Agent · Hok1/hyper-rust-lsp

交付 hyper_rust_lsp 库、hyper-rust-lsp --stdio 和 CLI。分析目标是用户 Rust 工程，不能把目标的依赖编译进语言服务。只消费 Core 提供的文档与索引接口。

## 分步交付

1. 解析 Cargo.toml、workspace members、路径依赖、包和 crate 名映射、src/lib.rs、src/main.rs、模块文件与内联 mod。覆盖 crate、super、self、use、别名与 pub use。默认静态读取，不运行 cargo build、build.rs、过程宏或用户二进制。
2. 提取函数、类型、结构体字段、枚举成员、Trait、impl、关联项和宏声明。构建符号路径、可见性和依赖边。重复导出和循环图去重，保留来源文件及范围。
3. 从方法调用定位 inherent impl 或 Trait 声明，提供实现列表、类型、引用、结构与悬停。处理基础泛型和可推断 receiver。遇到复杂约束、cfg 未知、多个 trait 同名时展示候选。只跳转可确定的宏声明，不承诺宏展开、完整生命周期推断。
4. 依赖源码和标准库按需只读，离线缺失返回部分结果。Cargo.toml、模块重命名和 feature 配置改变时失效相关关系。默认不拉依赖、不启动 rust-analyzer。

## 交接

准备两个 crate 的 Workspace，包含 lib 导出 Trait、应用实现、重命名 use、同名方法与两个 cfg 分支。提供预期 URI、范围和多目标顺序。用 AAW desktop/src-tauri 作额外真实样本，不让 CI 必须 checkout AAW。验证实现列表、跨 crate 引用、未知宏无错跳、语言卸载回收和与 Java/Web 共享 Core 的资源上限。

## 完成条件

按 [公共接口](../contract.md) 和 [验收清单](../acceptance.md) 自测，使用 [共用样例](../fixtures.json)。回填 [总册](../README.md) 的交付回执。无法实现的能力列明部分结果和降级条件，未通过的指标附复现步骤。
