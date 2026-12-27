# Rust T1/T2 编辑验收

## 公开回归

在 Windows x64、已有锁定依赖的 Rust 仓库执行以下命令。只构建语言库和自有测试。被分析文件均作文本输入，禁止运行目标工程、build.rs 或过程宏。SQLite 用例自行创建隔离的临时目录。

```powershell
git rev-parse HEAD
Get-Content docs/CORE_REVISION
cargo tree --locked --offline --features sqlite -i hyper-lsp-core
cargo test -j1 --locked --offline --test editor bare_dot_to_definition_and_diagnostics_on_the_applied_edit -- --exact
cargo test -j1 --locked --offline --test editor --test navigation --test hosted -- --test-threads=1
cargo test -j1 --locked --offline --features sqlite --test manifest --test shared --test persisted -- --test-threads=1 --nocapture
```

首条定向测试用真实 editor.v1 编辑值修改内存草稿。文件含 CRLF 和非 BMP 字符。所有行列从零开始，列按 UTF-16 计，范围左闭右开。下表中的断言以测试源码为准。

| 入口和过滤词 | 预期观察 |
|---|---|
| editor / bare_dot | 在 x. 后分页给出同文件字段。保留语法错误，翻页不重解析。采纳 name 后旧页过期，新版无该语法错误，诊断仍 Partial。H1 直达第 0 行第 13 列，Hosted selection 与 H1 范围相同。首次原文、恢复与改后合计三次解析 |
| editor / explicit_module_fields、sibling_receiver | 已输入字段前缀时按授权模块图绑定。根模块同名竞争、遮蔽、私有、条件不明、未挂载或撤权时不泄露候选。兄弟模块中的同名子模块不改变 crate 路径 |
| editor / bare_dot_draft、shared / new_module | A 的草稿和新文件不影响 B 的保存版本。撤权后的旧分页票据不产生结果 |
| manifest / released_cross_crate | 空缓存、正常重开、仅改目标三个阶段，解析数 3/0/1，SQLite 命中 0/3/2。末次定义位置随改动移动。非驻留清单不写入常驻文件列表 |
| shared / desktop_lease | 在 2,000,000 B 工作区预留下，15,594、46,426、2,000,000 B 三档源文件尾部定义、补全、结构都可见，每档一次解析 |
| persisted / elastic_dense | 5,000 个声明，逐页核对全部名称和位置。重开零解析，等长修改末项仅解析一次。真实额度不足显式拒绝 |
| shared / every_reachable、nested_trait | 跨页收齐可达实现和引用，错误泛型顺序与同名类型不产生可信关系 |
| editor / format、return_shape、syntax | 保持选区外内容、宏和字符串。语法错误和直接返回形状分开验证，未知类型不自动修复 |

## 已授权真实工程的隔离复验

1. 固定宿主、Rust、Core 三个 SHA 和事实版本。记录工程提交、清单摘要、文件数、字节数、目标 cfg 和 feature 来源。仅挂载明确授权的 Cargo 清单与源码。用独立测试工作区、独立缓存、两个会话。禁止接入用户活动实例、上传原文或复用真实缓存。
2. 在运行前人工复核调用点与目标，按同文件、跨模块、跨 crate、trait/impl、嵌套泛型、宏、条件分歧、同名竞争、未挂载依赖分组。每条记录源位置、操作、预期目标集合及允许直达与否。独立记录不支持、取消和过期，不能静默从原始分母删除。
3. 在隔离 Desktop 编辑器打开相同调用点。先限制授权范围，再切完整清单。缺少目标或条件不确定时检查候选、Partial 和原因。接受直达必须同时核对目标 URI、标识符选区和唯一性。结果面板翻完所有页，逐条去重核对，检查尾部声明。更改跨 crate 签名后复核调用方、实现与旧游标失效。
4. 从人工确认的字段访问删除字段名，只保留点号和后续分隔符。记录裸点触发、键入首字符、选中补全、跳定义、结构定位和问题面板变化。核对替换前缀、UTF-16 范围、撤销与旧结果失效。在另一会话核对原文。关闭草稿、撤权后重放旧票据。跨文件裸点、外部标准库或未知宏缺少证明时单列缺口。
5. 分开记录空缓存、同进程重复、正常退出重开、仅改一个保存文件、改依赖、切配置。每次重新授权当前文本，记录命中、写入、实际解析次数、首结果和全页时间。记录原始各次耗时和样本量，重复样本足够后再给分位数。首次事实版本升级属于冷启动。
6. 同一宿主布局测未启用基线、未使用、常态与峰值。合计 Desktop 及子进程树 Private Working Set 增量，分别对照 5/60/100 MB。另列 Core 显式租约、SQLite 文件字节和采样间隔。超标时记录峰值阶段与原因，保持完整分析与分页。

## 回执

逐组报告原始样本数、正确直达、正确候选、漏查、错跳、误报和不可判定。正确直达率使用预先标注允许唯一跳转的全部样本为分母。另列所有样本的直达比例。补全召回使用人工标注的应出现字段为分母，分别报告裸点与前缀。静态文本匹配数不能充当命中数。共享回归只能证明 Provider 行为，Desktop 交互、进程内存和真实工程召回须独立填写。公开回执只保留匿名聚合值。
