# HostedProvider

## Desktop 绑定

同一个具体 RustProvider 同时实现 LanguageProvider 和 HostedProvider。用原 attach 获得句柄，把该实例作为扩展引用。不要从 dyn LanguageProvider 反向转换。保留原 H1、CLI、stdio 及无扩展回退。可运行调用见 [tests/hosted.rs](../tests/hosted.rs)。

~~~rust
let view = hyper_lsp_core::hosted::Hosted::new(&handle, session, &generation, Some(&provider));
let q = view.query(request_id, document, visible, limit);
let outline = view.structure(&q, &cancel);
// 关系另发唯一请求，使用同一视图和本轮文档。
let links = view.relations(&relation_query, &cancel);
~~~

宿主每次编辑、依赖变更、关闭、切换配置、撤权时必须推进 generation。翻页用同一 view 和 page.next_query(新 ID)。在 UI 串行提交点复核请求身份和 view.is_current。变化时丢弃旧页重查。Provider 校验绑定、租约、来源根和快照，续页另外校验输入摘要。Core 校验页大小、版本、源和目标选区、取消及代次。摘要不能替代宿主的原子交付保护。

## 已实现范围

- [结构](../src/core/hosted.rs) 按当前文档源码顺序返回模块、trait、impl、函数、方法、结构体、枚举、具名字段及变体。声明范围含主体，名称选区只覆盖标识符，impl 选择实现类型路径的末段。UTF-16 零基左闭右开。visible 按整段相交，保留包围声明，parent_id 仅指同文档直接父级，可跨页。ID 由工作区、文档、父级、名称、种类与规范化签名生成，无行号，同版本内挪行稳定。签名保留可见性、泛型、参数和返回类型，普通接收者显示 &self 等源码。未知或不适用为 None，已知无参为空向量，隐式单位返回为 ()。
- [关系](../src/core/hosted/links.rs) 对常规单根 Cargo 包按模块闭包批读。显式 impl Trait for Type 的 impl 声明与 trait 构成 Implements / ImplementedBy，双方内的方法构成 Override / OverriddenBy。只在限定路径唯一、属主为本地结构体或枚举时连边。方法检查父级、名称、参数数、接收者、类型参数数和 async 标记，未做编译器级类型等价验证。每端均携带文档 URI、版本、名称选区和结构 ID，仅返回当前文档选区与窗口相交的源边。未按行发 H1 查询。
- 每页 1–200 项。单次输入上限为现有租约与 1 MiB 的较小值，最多 2048 个声明，单签名最多 8192 字节。关系复用 bounded_crate，最多 32 份输入含清单。每次回调重建有界临时视图，翻页会重读，没有常驻第二份索引。输入限制不等于总堆上限，单个 syn 解析不能中断。超限返回 BudgetExceeded。
- 缺清单、条件编译未决、缺模块或不支持的声明会产生带原因的 Partial。结构允许显示已知语法项。关系遇到无法建立模块闭包时不返回猜测边。双入口 lib+main、跨包工作区、自定义路径、别名重导出、宏生成、复杂关联类型与不明约束不承诺完整。Hosted 关系没有套用旧导航的目标配置消解。未运行项目构建脚本或展开宏。
