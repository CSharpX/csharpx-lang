# CSharpX 语言与编译器设计

本页记录 0.1 原型已经实现的路径，以及后续扩展的边界。实际使用见[快速开始](README.zh-CN.md)。

## 目标与约束

用户使用 C# 的拼写、运算符、语句和类声明。`.csxx` 只用 C# 已有写法，项目选项放在 `.csxxproj`。首版以 [C# 14](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-versioning) 的常规源文件为基线，逐项实现可验证的子集。语法兼容、执行语义和 .NET 类库兼容分别验收。读懂 C# 文本并不意味着能够执行任意 C# 工程。

编译器用 Rust 编写，原生目标不需要 .NET SDK、CLR、CIL、JIT 或常驻服务。当前运行时只借用系统 C 库输出文本、报告错误并退出。目标是让用户一次构建得到本机可执行程序，并且可以检查底层代码。性能通过具体工作负载测量。

## 编译路径

```mermaid
flowchart LR
  P[".csxxproj"] --> F["发现 .csxx 文件"]
  F --> T["Tree-sitter C#"]
  T --> A["带源码位置的 AST"]
  A --> H["名称绑定、类型检查与 HIR"]
  H --> L["LLVM IR"]
  L --> O["Clang / LLVM 优化与目标代码"]
  O --> B["系统链接器与原生程序"]
```

1. [工程加载](../src/project.rs) 解析受限的 XML，按路径排序后读取源文件。显式传入单个源文件时跳过工程发现。工程配置不执行脚本。
2. [解析器](../src/parser.rs) 使用 [tree-sitter-c-sharp](https://github.com/tree-sitter/tree-sitter-c-sharp) 的 Rust 接口。检查缺失节点、错误恢复节点、保留字和未实现结构，再生成 [AST](../src/ast.rs)。文件路径与行列保留给诊断。树深超过 128 层会拒绝。对 `(x) + y * z` 等有歧义的结构，在内存中按原字节跨度有限次重解析，避免按错误的类型转换优先级计算。
3. [语义分析](../src/sema.rs) 首先登记所有类和静态方法签名，再按块绑定参数、局部变量和跨文件调用。验证入口、可见性、类型、作用域和返回路径。[类型化 HIR](../src/hir.rs) 使用稳定的函数编号和局部槽位，显式表示扩宽、赋值、副作用与控制流。`csxx check` 到此结束。
4. [代码生成](../src/llvm.rs) 直接输出 [LLVM IR](https://llvm.org/docs/LangRef.html)。可变局部放在函数入口，便于优化器把栈槽提升为 SSA 值。短路求值使用分支和 `phi`，循环分别保留退出、更新和条件块。`csxx emit-ir` 输出这一阶段的文本。
5. [构建驱动](../src/tools.rs) 通过 [Clang](https://clang.llvm.org/docs/CommandGuide/clang.html) 的 `-x ir` 输入，选择主机目标和系统链接器。默认 `-O0`，发布构建 `-O2`。先在临时路径生成产物，链接成功再替换旧文件。`.ll` 是 LLVM 编译输入，既不生成 .NET 程序集，也不需要随可执行文件分发。

## 为什么这样选

| 候选 | 适用场景 | CSharpX 的决定 |
| --- | --- | --- |
| Rust + Tree-sitter + LLVM | 在编译器中控制类型、布局、调用约定和诊断 | 采用。复用现有语法库和优化器，自行维护绑定、语义与运行时 |
| C++ + LLVM C++ API | 需要直接操作 LLVM 的完整 API、定制优化 pass | 暂缓。原型先保留可检查的 IR 文本，降低与特定 LLVM 构建版本的耦合 |
| [Inkwell](https://github.com/TheDan64/inkwell) / llvm-sys | Rust 进程内构造和验证 LLVM 模块 | 先测量进程启动与序列化成本。有明确瓶颈时，保留相同 HIR，替换发射层 |
| [Roslyn](https://learn.microsoft.com/en-us/dotnet/csharp/roslyn-sdk/compiler-api-model) | 成熟的 C# 绑定、重载决议、诊断和编辑器服务 | 可用于外部对照测试。生产工具链保持无 .NET 依赖 |
| [.NET Native AOT](https://learn.microsoft.com/en-us/dotnet/core/deploying/native-aot/) 与 [bflat](https://github.com/bflattened/bflat) | 复用 .NET 生态，以 AOT 发布原生应用 | 需要经过 IL，与本项目的直接编译约束冲突 |
| [Unity Burst](https://docs.unity3d.com/Packages/com.unity.burst@1.8/manual/index.html) | 把适合优化的 C# 子集交给 LLVM | 借鉴限制子集和度量热点的思路，不引入其 IL 路径或 Unity 依赖 |
| 转译到 Rust 或 C | 验证部分语义或利用现成工具链 | C# 的引用别名、求值顺序、算术溢出需要显式实现。直接发射 LLVM 更容易保留诊断和行为 |
| [Cranelift](https://cranelift.dev/) | 注重代码生成速度的开发构建 | 先维护一个后端，待增量编译数据证明需要再考虑 |

## 当前语言约定

| 规则 | 0.1 行为 |
| --- | --- |
| 入口 | 只有一个文件可包含顶级语句，或使用唯一的无参 `static void Main()` / `static int Main()`。两种入口同时存在时报错 |
| 方法 | 类作为静态方法容器。同名重载暂缓。默认或 `private` 只在声明类内可用，`public`、`internal` 可供工程内调用 |
| 类型 | `bool`、`int`、`long` 分别映射为 `i1`、`i32`、`i64`，`void` 用于无返回值方法。`var` 根据初始化表达式推断，`int` 到 `long` 使用有符号扩展 |
| 数据与控制流 | 局部变量逐个显式初始化。按从左到右求值，`&&` 与 `||` 短路。`for` 的 `continue` 先到更新表达式，`while` 的 `continue` 回到条件 |
| 整数 | 依据 [C# 整数字面量](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/lexical-structure) 和[表达式规则](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/expressions) 处理边界。常量运算检查溢出，运行时加减乘按位宽回绕。移位数取低 5 或 6 位 |
| 除法和余数 | 编译期拒绝常量除零。运行时先检查零除数和最小值配 `-1`，防止触发 [LLVM 未定义行为](https://llvm.org/docs/LangRef.html#sdiv-instruction)。失败写入标准错误并退出，暂不提供异常捕获 |
| 文本 | `Console.WriteLine` 是已识别的内置调用。字符串字面量编码为只读 UTF-8 常量，拒绝内嵌 NUL。只对固定格式的数字使用 `printf`，用户文本直接作为数据传给 `puts` |
| 诊断 | `CSXX1xxx` 表示语法或未支持的构造，`CSXX2xxx` 表示类型、名称或流分析错误。工程文件和工具链错误单独报告 |

### 兼容性边界

解析器不会自动获得完整的 C# 语义。当前保守拒绝部分合法写法，例如多个变量共用一个声明、无初始化的局部变量、同名重载、隐式无尽循环作为唯一返回路径，以及依赖复杂语境解析的标识符。有歧义的 `await` 可显式写作 `@await`。用户代码暂不能自由使用 `System`、`Console`、`var` 作为类型名。尚未覆盖的语法可能存在误接收或误拒绝，应通过最小例子加入回归集。

`.csxxproj` 的 `Sdk="CSharpX.Sdk"` 标识工程格式，`LangVersion` 当前只接受 `14.0`。不加载 MSBuild、NuGet 或 .NET 程序集。工程名、命令行、扩展名与程序集生态相互独立。

## 内存和 ABI

原型只处理定宽标量和只读文本常量。当前不需要堆分配器或 GC。Rust 编译器本身的所有权检查不会自动作用于 CSharpX 用户程序。LLVM 提供[垃圾收集器接入机制](https://llvm.org/docs/GarbageCollection.html)，对象回收策略仍需语言设计决定。

首个扩展目标是值类型、定长布局、数组和受作用域约束的视图。在开放引用类型之前，必须明确共享可变引用、对象身份、循环引用、根追踪、异常展开和线程同步的语义。优先保留 C# 可观察的别名行为。对必须共享身份的对象评估追踪式回收，允许编译器对可证明不逃逸的数据使用栈或消除分配。不会仅凭写法把引用解释为独占所有权。

当前外部边界为 64 位 Unix 的 C ABI。导出 `main`，所需系统符号包括 `puts`、`printf`、`write` 和 `exit`。内部函数编号不构成稳定 ABI。后续 FFI 从定宽整数、布局明确的结构体和指针加长度开始，逐项验证各平台的对齐与调用约定。Windows 需要适配输出、运行库和链接器，尚无支持承诺。

## 性能验收

运行 `python3 benchmarks/compare.py`。脚本先构建两个程序，再用相同的试除算法统计一百万以内的素数。每个程序预热 3 次，交替执行 20 次，逐次要求结果为 `78498`。记录进程启动到退出的中位数与范围，包含打印和启动成本，剔除构建时间。编译选项分别为 Clang `-O2` 与 rustc `-C opt-level=2`。

这项测量只覆盖整数循环、分支和余数。后续基准应分别覆盖运行时输入、跨函数调用、连续内存、文本处理、分配压力和 I/O。记录 CPU、编译器版本、目标指令集、安全检查、峰值内存、产物体积、全量与增量构建时间。每组先验证结果相等，再比较性能。

## 演进顺序

| 阶段 | 交付项 | 验收方式 |
| --- | --- | --- |
| 0.1 原型 | Rust 驱动、工程模板、两种入口、标量、控制流、直接 LLVM 生成、格式化和 CI | 正反例、Debug / Release 输出及退出码、原生依赖检查、可复现的 Rust 对照 |
| 语言核心 | 命名空间、重载、更多数值类型、结构体、数组与索引边界检查 | 为每个特性建立 C# 兼容用例，补充错误定位测试和越界测试 |
| 运行时与互操作 | 字符串、受控内存、原生库调用、标准库基础、跨平台 ABI | 跨语言往返测试、别名和生命周期检查、内存压力测量 |
| 开发体验 | 提取共享前端、增量分析、LSP、源码调试信息、`csxx test`、工程引用与缓存 | 编辑器与 CLI 给出一致诊断，支持跨文件跳转和源码断点，干净环境可重复构建 |
| 分发 | 依赖清单、锁文件、版本化 SDK、安装包与签名、第三方许可清单 | 全新机器安装、运行、升级和卸载测试，打包后检查依赖与许可证 |

未决定的部分包括对象回收方式、泛型特化策略、包索引和跨平台稳定 ABI。涉及用户可观察行为或二进制兼容性的决定，应先补设计示例和验收用例。
