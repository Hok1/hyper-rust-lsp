# 独立版本与发布

hyper-rust-lsp 使用 Cargo.toml 中的版本与 vX.Y.Z 标签。通过 GitHub Release 下载独立 CLI，或使用相同提交的 Rust 库。未发布到 crates.io。Cargo.lock 与 docs/CORE_REVISION 锁定 Core，宿主需使用相同来源与修订。标准 CLI 支持 --version、index、query 和 --stdio。嵌入接口见 [Hosted](hosted-rust.md)。

## 验证与体积

原生 CI 仅验证 Windows x64 MSVC。使用同一提交、相同 Cargo.lock 和本机工具链，报告记录版本与目标三元组。复跑时先安装报告中的工具链，在干净的临时源码目录设置 GITHUB_SHA 为当前提交、GITHUB_STEP_SUMMARY 为可写文件路径，使用 Python 3.12。

~~~sh
cargo fetch --locked
cargo fmt --all -- --check
cargo clippy --locked --offline --all-targets --all-features -- -D warnings
cargo test --locked --offline --workspace
cargo test --locked --offline --workspace --no-default-features
python scripts/measure.py x86_64-pc-windows-msvc
~~~

[测量脚本](../scripts/measure.py) 使用 release 和 unwind，保留解析失败恢复路径。比较 strip=symbols 下的 O3 / 16 单元、thin LTO / s / 1 单元、fat LTO / z / 1 单元，以及最后一组关闭 syn 的 derive 与 clone-impls。保留 full、visit、parsing、printing 和 proc-macro。本仓 serial-init 是可选串行回退。每组实跑 CLI、跨 crate 定义查询、stdio 和两个宿主，按实际 tar.xz 字节选择较小资产，再解包重测。

压缩目标为Windows x64 低于 1,000,000 B。包内含原生可执行文件、版本信息与许可证。JSON 分列裸 CLI、压缩包和两个最小宿主的文件大小。host_base 使用 Core 的空扩展，host_rust 在相同输入上链接并执行 Rust 结构与关系回调。差值包含链接器优化与运行路径差异，不代表 Desktop 安装包、源码 crate 或常驻内存。未使用 UPX。

## 发布步骤

等 Core 发布契约确认且 main 的 Rust 推送 CI 全绿后，从 main 手动触发 Publish verified Rust binaries，输入该次 CI 的 run_id 和尚未占用的版本标签。工作流核对来源、提交、版本、平台、资产大小与摘要，从相同 CI 产物创建新 Release。不会重编译或覆盖已有版本。

下载 Windows x64 的 .tar.xz 和 SHA256SUMS，匹配 SHA-256 后执行 tar -xf 解包，在本地运行 hyper-rust-lsp --version。GitHub 自动生成的源码归档与二进制分开计量。

## 源码交付与校验

发行附带 hyper-rust-lsp-vX.Y.Z-source.tar.gz。git archive 直接从同一个 SHA 导出，发布前核对 Cargo.toml、Cargo.lock 和全部 Rust 源文件。解包可用作路径依赖。保留 Core 的 Git 修订，避免 cargo package 将它改写为 crates.io 依赖。首次准备锁定依赖后即可离线构建。manifest.json 记录源包、平台包和各测量报告的字节数及摘要。SHA256SUMS 也覆盖 manifest.json。

~~~sh
sha256sum -c SHA256SUMS
gh workflow run publish.yml --ref main -f run_id=SUCCESSFUL_PUSH_RUN_ID -f tag=v0.1.5
~~~

第一条在完整下载目录运行。第二条仅供维护者在通过门禁后使用，版本与运行编号按实际替换。

## v0.1.5 来源校验

CI 只从不链接 SQLite 的构建中选择发布资产。解包后验证版本、H1、stdio 和拒绝磁盘选项。按获胜参数额外启用 sqlite 构建一次，测试两次独立 index 的缓存统计，并在 JSON 的 sqlite_comparison 记录体积。两个对照宿主都创建 Core Runtime，Rust 宿主额外绑定 SharedRust。链接文件的差值不能代替 Desktop 的实际体积。发布任务在创建新标签前对所有文件生成并验证 GitHub 构建来源证明。

~~~powershell
gh attestation verify hyper-rust-lsp-v0.1.5-x86_64-pc-windows-msvc.tar.xz -R Hok1/hyper-rust-lsp --source-digest $commit --signer-workflow Hok1/hyper-rust-lsp/.github/workflows/publish.yml
~~~
