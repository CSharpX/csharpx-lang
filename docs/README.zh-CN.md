# CSharpX

[English](../README.md) · [语言与编译器设计](design.md) · [贡献指南](CONTRIBUTING.md) · [MIT 许可证](../LICENSE)

CSharpX 是一门采用 C# 写法的实验性原生语言。编译器 `csxx` 用 Rust 编写，直接从源码生成 LLVM IR，再由 Clang 优化、生成机器码并链接。编译和运行都无需安装 .NET，全程不生成 .NET IL，也不启动 CLR 或 JIT。

**当前为早期原型**。以 C# 14 为语法基线，先支持整数计算和控制台程序。常规 C# 项目暂时无法直接迁移，支持范围见下文。

```csharp
using System;

long total = 0;
for (int n = 1; n <= 100; n++)
{
    total += n;
}
Console.WriteLine(total);
```

保存为 `Sum.csxx`，运行 `csxx run Sum.csxx --release`，结果是 `5050`。

## 从源码构建

在 64 位 macOS 或 Linux 上准备稳定版 Rust、Cargo、C 编译器、支持 LLVM 不透明指针的 Clang 15+ 和系统链接器。macOS 可使用 Xcode Command Line Tools。Ubuntu 24.04 可安装 `build-essential clang`。格式化功能另需 `clang-format`。

```sh
git clone https://github.com/CSharpX/csharpx-lang.git
cd csharpx-lang
cargo build --release --locked
export PATH="$PWD/target/release:$PATH"
csxx doctor
csxx run examples/Hello
csxx run examples/Primes --release
```

两个示例应分别输出 `Hello, CSharpX!` 和 `78498`。如果需要长期使用，可在仓库根目录执行 `cargo install --path . --locked`。用 `CSXX_CLANG` 和 `CSXX_CLANG_FORMAT` 指定工具路径。

## 创建和运行工程

```sh
csxx new Hello
cd Hello
csxx check
csxx fmt --check
csxx emit-ir
csxx build --release
./bin/Release/Hello
```

| 命令 | 用途 |
| --- | --- |
| `csxx new <目录>` | 创建同名 `.csxxproj` 与 `Program.csxx`，保护已有文件 |
| `csxx check [路径]` | 检查语法、作用域、类型和入口，不调用 Clang |
| `csxx emit-ir [路径]` | 将未优化的 LLVM IR 写到标准输出 |
| `csxx build [路径] [--release]` | 生成原生程序和可检查的 `.ll` 文件 |
| `csxx run [路径] [--release]` | 编译后运行，传递程序退出码 |
| `csxx fmt [路径] [--check]` | 通过 clang-format 的 C# 模式格式化，加 `--check` 只检查 |
| `csxx doctor` | 查看工具版本并试编译、链接一个最小程序 |

路径可以是单个 `.csxx` 源文件、`.csxxproj` 文件或仅含一个工程文件的目录。省略时使用当前目录。单文件模式仅编译指定文件。多文件调用见 [Primes 示例](../examples/Primes)。

```xml
<Project Sdk="CSharpX.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <LangVersion>14.0</LangVersion>
    <AssemblyName>Hello</AssemblyName>
  </PropertyGroup>
</Project>
```

`csxx` 自行解析 XML，不执行 MSBuild。属性组和其中三项均可省略。默认以工程文件名命名产物，递归收集 `.csxx`，跳过隐藏目录、符号链接、`bin` 和 `obj`。暂不支持的配置会报错。

| 配置 | 可执行文件 | 优化前的 LLVM IR | 优化等级 |
| --- | --- | --- | --- |
| 默认 | `bin/Debug/Hello` | `obj/Debug/Hello.ll` | `-O0` |
| `--release` | `bin/Release/Hello` | `obj/Release/Hello.ll` | `-O2` |

## 已支持的语言功能

- 顶级语句或唯一的无参 `static void Main()`、`static int Main()`。
- 用类组织静态方法，支持位置参数、跨文件调用、递归、表达式方法体。
- 已初始化的 `int`、`long`、`bool` 局部变量，`var` 推断和 `int` 到 `long` 的隐式转换。
- 算术、位运算、移位、比较、短路逻辑、赋值和自增自减。
- 语句块、`if/else`、`for`、`while`、`break`、`continue` 和 `return`。
- `System.Console.WriteLine` 可无参，或输出一个整数、布尔值、字符串字面量。写了 `using System;` 即可使用短名。

尚未实现数组、通用字符串、用户自定义值类型、对象实例、命名空间、重载、泛型、异常、异步和 NuGet。程序发生整数除零等运行时错误会输出诊断并以非零状态退出。目前 VS Code 配置提供语言关联和检查、运行任务，完整语言服务器和源码调试仍在规划中。

## 验证

```sh
cargo test --locked
python3 benchmarks/compare.py
```

[对比脚本](../benchmarks/compare.py) 以相同算法统计一百万以内的素数，校验每次输出，交替测量 CSharpX 和 Rust 的进程耗时。测量包含进程启动和标准输出，只代表这个计算任务。

项目代码采用 [MIT 许可证](../LICENSE)。第三方依赖保留各自的许可证。
