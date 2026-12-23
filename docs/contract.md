# H1 公共接口与运行约定

这是并行开发的草案。冻结后唯一权威副本在 Hok1/hyper-lsp-core，其他仓按 SHA 引用。参考 [LSP 3.17](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/)。H1 为库与 CLI 的内部数据格式，不把自定义字段当成标准 LSP。

## 1. 库、进程与宿主

- 各语言库暴露 create_provider，输入为 Core 的 HostServices 和只读配置，返回实现 LanguageProvider 的实例。共享 Core 运行时、缓存限额和线程池由宿主注入。不得在库加载时扫描磁盘、启动进程或创建线程池。
- Core 在 G0 固定以下接口的真实 Rust 签名和错误类型。下表规定最少信息和行为，各仓不可自行定义第二套跨仓 ABI。

|方法|输入|输出及约束|
|---|---|---|
|describe|无|providerId、版本、语言 ID、支持的操作、配置与索引格式版本|
|attach|workspace、配置、资源租约|工作区句柄，初始化不阻塞 UI；同一根同配置按引用计数复用|
|apply|句柄、文档和文件变更批次|提交后的 revision 和待处理状态；旧版本不得覆盖新版本|
|query|句柄、Request、取消令牌、分页接收器|零到多页结果，结束状态恰好一次。取消或过期后不得再提交|
|release|会话或工作区句柄、原因|释放覆盖层、任务和租约。最后一个使用者离开后回收缓存|
|HostServices|读文件快照、列举范围、订阅变更、逻辑索引、申请内存、进度与日志|由 Core 规定接口，Desktop 实现权限和宿主适配；语言仓只持有受限句柄|

入口统一为包名对应的可执行文件。以下为 G0 要实现的命令，不代表已安装。

~~~sh
hyper-java-lsp --stdio
hyper-java-lsp --version
hyper-java-lsp index --root ./sample --json
hyper-java-lsp query --root ./sample --request request.json --json
~~~

进程模式走 JSON-RPC 2.0、Content-Length 帧，stdout 仅协议或 CLI JSON，日志走 stderr。CLI 有效空结果仍成功；参数错误、内部失败、预算中止返回非零和可机读错误。离线为默认，不主动运行 Maven、npm、Python、Cargo、构建脚本或用户代码。

## 2. 坐标、身份、隔离

- 工作区身份由宿主基于规范化真实根、Worktree 及环境配置产生。单独的分支名、项目展示名、会话名不能作为缓存键。workspaceId 不能替代权限验证。
- 文档使用绝对 URI，路径按 URI 编码。行与列均从 0 开始，character 为 UTF-16 码元数，区间左闭右开。Tree-sitter 字节列由语言适配层转换。CLI 请求与库一致，UI 行号展示加 1。LSP 协商其他编码时由协议适配层转换。测试中文、非 BMP、CRLF、空行、空格与 Windows 盘符。
- requestId 在宿主内唯一；revision 为已提交工作区快照序号；documentVersion 为当前会话覆盖层版本。结果原样回传这些身份。跨会话不共享未保存文本。取消、切换根或版本变化后丢弃旧页，必要时重新查询。
- 磁盘基础索引按工作区独立。不可变语法结果可按内容摘要、语言、解析器及配置版本复用。模块关系、相对路径、路由与引用结果按工作区重新绑定。缓存放应用数据目录，不能写入被分析项目。
- 默认拒绝越界路径及符号链接逃逸。JDK、依赖与虚拟文档只通过权限受控的只读目标打开，不加入普通搜索、工作区引用或跨语言聚合。

## 3. 请求与结果

见 [fixtures.json](fixtures.json)。样例根为虚拟 URI，生成本地工程时按前缀替换。以 definition 请求为例，position 放在方法名内，返回的方法区间只覆盖标识符。

|字段|约束|
|---|---|
|contract、requestId、workspaceId、sessionId、revision|必填。contract 固定为 H1|
|operation|definition、implementation、typeDefinition、references、hover、documentSymbol、workspaceSymbol、routes|
|document|文档类请求需要 uri 和 version；跨工作区符号查询可以省略文档|
|position、query、includeDeclaration|位置类操作传 position；符号和路由搜索传 query；引用显式传 includeDeclaration|
|limit、cursor|默认每页 50，最大 200。游标绑定工作区、查询、快照和会话，失效后从第一页重查|
|status|ok、partial、cancelled、stale、unsupported、budgetExceeded、error。空结果用 ok 和空 items|
|items|导航项含 uri、range、name、kind、confidence、providerId；可选 detail、symbolId、原因。hover 返回纯文本和范围；结构项可提供父符号 ID|
|nextCursor、complete|无后页用 null。complete 表示分析覆盖是否完整，与分页独立。partial 必须给出 reason。不能把缺依赖包装成确定不存在|

唯一 exact 且 complete、无下一页时允许直接打开。多个 exact 用列表；任意 inferred 标注“可能的定义”。不根据相同短名断言唯一类型。符号标识由工作区、模块、限定名、种类和签名确定，禁止仅按方法名去重。候选排序须稳定，并能区分同名重载。

### 标准操作映射

|H1|LSP|
|---|---|
|definition / implementation / typeDefinition|textDocument/definition、textDocument/implementation、textDocument/typeDefinition|
|references / hover|textDocument/references、textDocument/hover|
|documentSymbol / workspaceSymbol|textDocument/documentSymbol、workspace/symbol|
|routes|可选扩展 hyper/routes，通过 experimental 能力协商|
|取消|$/cancelRequest，内部映射到取消令牌|

实现 initialize、initialized、didOpen、didChange、didSave、didClose、shutdown、exit。只声明实际可用能力。标准客户端不能表达候选置信度时仅返回可确认结果，扩展客户端可协商 hyper/candidates。日志、编辑器消息不得混入协议输出。

### HTTP 跨仓契约

Java 发布 direction=definition，Web 发布 direction=call。共同字段为 workspaceId、revision、method、path、uri、range、confidence。method 大写，未知方法用 ANY 并降级。保留原文用于展示，匹配时剥离查询串和 fragment，不擅自去除网关前缀、改变大小写或合并尾斜杠。静态路径优先，参数按单个路径段匹配。多个候选、未知方法、动态片段必须保留歧义。Desktop 仅关联同一根和有效快照，反向查找使用同一规则。不得发送真实网络请求。

## 4. 变更和资源生命周期

1. 宿主按根复用文件监听。提交 created、modified、deleted、renamed、rescan，携带路径和旧路径。不能确定重命名时按删除加新增。AAW 现有仅含监听 ID 的事件需要在 Rust 层保留路径后再节流。
2. 磁盘事件约 300 ms 合批去重，持续写入有最长等待时间。未保存编辑走会话覆盖层，保存后以磁盘快照确认，放弃编辑后撤销覆盖。应用重启、监听溢出及恢复后增量校准。
3. 语言仓按文件返回符号、关系及依赖变化。Core 单事务替换失效记录，删除旧引用，提交后发布 revision。中途取消不能留下半份索引。解析失败时将覆盖标记为不完整。
4. 高优先级为当前跳转，其次可见文件，再做后台索引。逐文件释放语法树，限制批量和查询队列。单大文件、超预算、无权限、缓存损坏均有可测试的退路。独立进程与嵌入式共享相同语义。
5. 主机将全局剩余额度作为租约分配，Core 预留再调度。达到上限前暂停预热、释放空闲缓存、限制并发，再降级到候选或普通搜索。不能先启动第二个完整服务再回收第一个。
