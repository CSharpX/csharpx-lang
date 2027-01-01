# CSharpX 编译器开发清单 · CUDA 与 TorchSharp

接手开发请先读[当前待办与验收程序](gpu-compiler-tasks.zh-CN.md)。[分项记录和历史探针](gpu-compiler-next.zh-CN.md)可用于查找已实现的补丁。

这份清单给维护 CSharpX 主编译器的人。基线是 `36771b5`，第一版实验实现是 `16f1beb`。
各节以代码里的函数名定位，便于分支前进后查找。以下的 P0、P1 表示建议实现顺序。
代码块里标为“建议”的类型和函数尚未成为编译器接口。建议每一项单独提交，方便回归定位。

## 从实测诊断开始

```sh
cargo build --locked
python3 tools/probe_gpu_compiler.py target/debug/csxx
python3 tools/probe_gpu_compiler.py target/debug/csxx --json --backend ascend
python3 tools/probe_gpu_compiler.py target/debug/csxx --require value_pattern --require gpu_address
```

每个探针生成独立的 `.csxx` 文件，`--json` 同时给出原文和诊断。默认允许尚未支持的语法，
`--require` 指定必须编译通过的项。该脚本仅验证前端，语义仍需要运行测试。不要对诊断中的
`<0:2:34:T>` 做字符串匹配，文件位置变动会改变合成名称。

| 优先级 | 探针与基线诊断 | 直接影响 | 建议归属 |
| --- | --- | --- | --- |
| P0 | `value_pattern`，CSXX2007 | `Tensor.item<float>()` | 实验分支已补标量到 `T : struct` 的精确匹配 |
| P0 | `gpu_address`，原先生成 `int**` | `atomicAdd(&p[i], 1)` | 实验分支已补指针下标取地址 |
| P0 | `address_field`，CSXX2015 | 直接核验 CUDA 结构布局 | 已补可写非托管字段、定长数组元素和局部指针别名追踪 |
| P0 | `unmanaged`、`gpu_generic`，CSXX1002 | 泛型设备指针、`DeviceBuffer<T>` | 已补约束、布局判定、多参数设备特化、私有泛型和重载 |
| P0 | `type_equality`，CSXX1002 | dtype 选择、静态特化 | 实验分支已补类型恒等比较，尚无运行时类型句柄 |
| P0 | `nested`、`nested_instance`、`nested_enum`、`nested_module`，CSXX1002/2002 | `torch.nn.Module<Tensor,Tensor>`、`torch.optim`、`torch.Tensor` | 已补非泛型外层的公开嵌套类、按泛型参数个数区分类型和 8 种枚举底层类型 |
| P0 | `operator`、`indexer`，CSXX1002 | `x * w + b`、`x[i,j]` | 已补算术重载与类索引器，保留复合赋值求值顺序 |
| P1 | `half`，CSXX2003 | FP16、BF16 存储和混合精度 | 已补独立类型、FP32 转换、GPU ABI、张量存储和作用域内设备转换。SM80 以上提供 MMA，昇腾矩阵后端仍需真机验收 |
| P1 | `thread_static`，CSXX1003 | `no_grad()`、当前流和当前设备 | 已补原生 TLS 与任务堆隔离的托管槽，异步逻辑上下文待实现 |
| P1 | `static_constant`，CSXX2005 | `using static Cuda` 后的 `cudaSuccess` | 实验分支已补字段、常量和只读检查 |
| P1 | `gpu_bool`、`gpu_double` | 内核参数和硬件能力 | 实验分支已补布尔 ABI、CPU / NVIDIA 原生 FP64 和昇腾软件 FP64 |

## 已实现，可独立审查

### 非托管字段与连续投影的地址

复现用 `tests/compatibility/match/field_address.csxx`。`&p.grid[i++]` 在所用的
tree-sitter 语法里可能先生成 `((&p).grid)[i++]`。只移动第一层 `&` 时会把
`(&p.grid)[i++]` 当作整个定长缓冲区的指针运算。`i=0` 恰好会掩盖错误。

1. `src/parser.rs::projection` 用同一个入口处理成员、箭头和单下标。
   逐层将 `Unary("&",x)` 变换为 `Unary("&",project(x))`。遇到显式 `Group`
   停止。`&p->inner.value` 中的解引用放在投影内部。
2. `src/ast.rs::Struct.auto_properties` 在解析普通结构体和记录结构体时保留属性名。
   `src/namespaces.rs` 合并 partial 时也要合并它。单看 `Setter::Mutable`
   无法区分可写字段与可写自动属性。位置记录的合成属性另由 `stored_field` 判断。
3. `src/sema/aggregates.rs::check_unmanaged_address` 从真实 `Field` 和内联数组
   `Index` 向上走，逐层排除只读存储和属性，根节点要求可写 unmanaged 局部或
   原始指针的 `Deref`。固定数组衰减也走这条检查，并保留 Kernel 分配器依赖的
   普通可写非托管静态缓冲区衰减，排除只读字段和线程本地字段。`&*ptr` 直接返回 `ptr`，
   字段和数组用 `Borrow` 进入 LLVM 已有的地址生成路径。不要先 load 整个聚合再
   写入临时栈槽，否则写回消失，偏移量也会失真。
4. `src/sema/pointers.rs::PointerFlow` 对局部、赋值和返回建立依赖。
   `p = &x`、`p += step`、`*p++`、`q - p` 的最小复现和检查顺序见
   [编译器清单](gpu-compiler-next.zh-CN.md#pointer-updates)。局部地址逃逸仍给出
   CSXX2015。对原生调用还要分开标记只读、可写、不逃逸，不能给所有 DllImport
   自动加 `nocapture`。
5. `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix field_address`
   会用 Roslyn 的 `-unsafe` 运行 Debug 和 Release。除字段偏移外还要比较
   `i++` 的次数、经由多层成员的写回及显式括号。`cargo test --test unmanaged`
   检查托管根、临时值、属性、按只读引用传入的参数和局部地址逃逸。

### 公开嵌套泛型与同名基类

用 `tests/compatibility/match/nested_arity.csxx` 可以复现。`nn.Module` 是基类，
`nn.Module<T,R>`、`nn.Module<A,B,R>` 分别接收一个和两个输入。原先去掉解析器限制
之后，`generics::Expansion::collect` 仍把三个模板写入同一个全名，导致 CSXX2002。

1. `src/parser/declarations.rs::class` 保留内部类自己的形参，仍要求公开，仍拒绝依赖
   泛型外层的嵌套声明。后者需要捕获外层参数，不能光拼名字。
2. `src/namespaces.rs` 在收集成员之前建立 `SourceSymbols.arities`。按完整声明路径
   记录所有形参个数，重复 partial 声明只记一次。只对同路径有多种参数个数的泛型类
   生成内部 `#arityN` 后缀。零参数的 `Module`、枚举、无冲突的旧类型保留原符号。
   结构体的 `#members` 方法表要跟着实际 owner。该后缀不应出现在 `nameof` 的结果。
3. `Resolver::lookup_arity` 在词法外层、当前命名空间、显式和隐式导入中先按个数筛选，
   再判歧义。错误个数的候选只能用于最终诊断。成员遮蔽索引、基类列表和未绑定的
   `nameof(Module<,>)` 都要传入实际个数。`generics/rewrite.rs` 再校验模板形参个数。
4. `merge_partials` 要求同一个 partial 类型的形参名和顺序一致。只替换字段而漏掉方法
   签名和函数体会留下悬空形参。`nested_arity_partial` 与 Roslyn CS0264 对照，
   `nested_arity_duplicate` 单测重复声明。`cargo test --test using_static nested_generic_types`
   通过三份源码验证继承、虚派发、按具体类型区分的静态字段和跨文件 partial。
   `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix nested_arity`
   分别验证 Debug、Release 和三个拒绝用例。

### 强转后跟泛型方法调用

`(float)this.Get<Half>(i)` 会触发 tree-sitter-c-sharp 0.24 的二义性。旧语法树是
`((float)this.Get < Half) > (i)`，导致 CSXX2017 找不到 Get 字段。换成 `Get<int>`
或给整个调用再加一对括号就能通过。按 [C# 规范第 6.2.5 节](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/lexical-structure#625-grammar-ambiguities)，
当标识符后面是合法类型实参列表且再下一项是左括号时，应解析成调用。

`src/parser.rs::Reader::validate` 找到嵌套的比较树，检查左侧末尾标识符、单个类型名和
右操作数开头的左括号。`call_types` 用方法标识符的结束字节位置索引类型和尖括号区间。
在 `parse_uncached_with_defines` 中等长遮盖该区间并保留换行，复用已有重解析逻辑。
`Reader::invocation` 按该位置还原 `GenericCall` 或 `GenericInvoke`。不要只在语义分析
失败后改树，这时后缀访问和乘加的优先级可能已经改变。多实参与预定义类型沿用正常解析。
复现和回归用 `generic_cast` 与 `cargo test --test generics cast_of_a_generic_invocation`。
例子同时检查限定类型名、注释、临时接收者和普通比较。

- `src/parser/aggregates.rs` 的 `Reader::index` 修正 tree-sitter 把 `&p[i]` 分成
  `(&p)[i]` 的情况。显式括号仍然生效。`src/sema.rs` 的 `Checker::expr` 只对
  指针下标产生的 `Deref(ptr)` 取回地址。数组、字符串和 Span 不能绕过生命周期检查。
  验收看 `tests/gpu.rs` 中的 `atomicAdd(&data[i++], 9)`，同时检查旧值、新值和自增次数。
- `src/generics/rewrite.rs` 为 `where T : struct` 的模式目标保留 `OpenTypePattern`。
  开放引用类型的标记另见 [P0.59](gpu-compiler-next.zh-CN.md)。`src/sema.rs` 中的 `Present` 比较实参类型，
  `Capture` 保留正确的目标类型，`Bind` 只求值一次。`float` 对 `int` 匹配失败，
  即使两者宽度相同。`tests/torchsharp.rs` 覆盖空张量、多元素、错误类型和副作用。
  这个实现不开放 `(T)x` 强转，不依赖装箱，也不放宽一般的运行时类型测试。

## P0.1 实现真正的 unmanaged 约束

```csharp
static unsafe class CopyOps {
    public static T Read<T>(T* p, int i) where T : unmanaged => p[i];
}
```

1. 实验分支已在 `src/ast.rs::ParameterRule` 增加 `unmanaged`。解析时同时设置
   `reference = Some(false)`，因此沿用 struct 的默认构造和可空值规则。拒绝与
   `class`、`struct`、显式 `new()` 组合。单独的 `struct` 不足以允许 `T*`。
2. `src/generics/constraints.rs::index_bounds` 记录每种非 ref 结构体的实例字段。
   `violation` 调用 `managed_path`，按字段构造错误路径，如 `Packet.Header.Name (string)`。
   遍历上限为 64 层、4096 次访问，控制递归或指数放大。泛型结构体逐实参传递判断结果，
   仅在实例字段使用该参数时拒绝。例如没有使用 T 存储数据的 Phantom<string> 可以通过。
   `witnesses` 对声明了 unmanaged 的占位结构体设置 `unmanaged_witness`，普通 struct 无此标记。
3. `src/native_abi.rs::unmanaged_scalar` 复用标量白名单。ABI 另有布局限制，
   包括空布局、decimal 和 ref-like 类型，语言约束成功不能用来跳过 FFI 或设备参数验证。
   `src/generics/infer.rs::collect` 从形参 `T*` 和实参 `float*` 不变推断 T，
   不接受指针本身充当泛型实参。`tests/unmanaged.rs` 覆盖指针、转调、嵌套和否定用例。
   建议下一步把布局访问预算和重复字段类型的结果缓存按闭合类型共享，并为超预算错误
   区分递归、深度超限和字段数超限。
4. `src/gpu/specialize.rs::close` 已支持多个 unmanaged 类型参数，按内核名独立选择
   默认的 float、int、uint，或重复传入 `--specialize 'Copy<float>'`。每个实例通过
   `generics::specialize_device` 和 `Rewrite::method` 替换整个 AST 的类型，包括局部变量、
   指针和 typeof。随后走原有设备签名检查和 HIR，生成例如 `gpu_launch_Copy__float`。
   不接受重复的别名、保留名、同名冲突和不支持的 ABI。硬件能力检查仍由各目标独立执行。
5. 主机入口 `Kernels.Copy<float>(grid, block, a, b, n)` 保留泛型语法，生成的包装方法在
   typeof 恒等比较后进入精确类型的 DllImport。指针在主机侧为 nint，标量通过受约束的
   `is U` 检查，无装箱、按位重解释或地址猜测。`generics::check_instances` 在
   `Expansion::bind` 后、创建验证占位类型前暴露已解析的类型实参。`analyze_host` 通过
   方法 ID 检查直接和转调的每个请求。只选 Copy<float> 却调用 Copy<int> 会在编译设备库前报错。
   验收见 `examples/GpuGeneric`、`tests/gpu.rs` 和 `tests/unmanaged.rs`。

6. [GpuMixed](../examples/GpuMixed/Kernels.csxx) 使用 `Convert<System.Half,float>` 和
   `Convert<float,int>`。`Entry.scalars` 为每个形参保存 `Option<usize>`，标量值对应
   第几个类型参数，指针统一为 `nint`。`Entry.variants` 按有序实参列表整体匹配。
   默认只生成全 float、全 int、全 uint 三组。私有泛型方法由普通类型推断和实例化处理，
   闭合后检查递归、汇合和所有设备参数。`Module.symbols` 按已绑定的函数 ID 区分同名方法，
   保留原始名称和行号用于诊断。测试覆盖 `Half` 和 `ushort` 的相同 ABI 与不同语义。

主机重复绑定已在 `5bbb3e1` 消除。后续建议将 `Expansion::request` 的实参元组和调用点 Loc
存到独立可缓存的旁表，按实际调用选择特化并把缺少实例的错误定位到用户代码。内核源码或
命令行列表变更时重新检查。不要解析调试符号字符串。

## P0.2 先做 typeof 的编译期恒等比较

```csharp
static class Kind {
    public static bool IsFloat<T>() => typeof(T) == typeof(float);
}
```

实验分支只接受 `typeof(A) == typeof(B)` 和 `!=`。这样不用先实现反射、装箱和类型句柄。

- `src/parser.rs::Reader::expr` 在 `binary_expression` 识别左右的 `typeof_expression`，
  使用 `ty_or_ptr` 读取类型。新增 AST `TypeEqual(Type, Type, bool)`，最后一位区分相等和不等，不把类型名拼成字符串。
  单独返回 `typeof(T)`、作为普通实参传入等用例继续给出针对性诊断。
- `src/namespaces.rs` 的 `Resolver::expr` 对两边都调用 `ty`。在
  `src/generics/rewrite.rs` 中按现有 `SizeOf` 的处理方式替换两边。支持数组、内置别名、
  闭合泛型和同名跨命名空间类型。`functional`、`sema/incremental.rs` 的依赖遍历也需覆盖。
- `src/sema.rs` 验证类型后折叠为 `constant(Bool, ...)`。不能用 `sizeof` 或 LLVM 位宽替代
  类型恒等。开放 witness 只供类型检查，不能将该轮布尔值缓存给真实实例。
- `tests/type_identity.rs` 正例检查 `float` 和 `System.Single` 的别名，负例比较 `int` 与 `float`、
  `List<int>` 与 `List<uint>`。编译同一方法的两个不同实例并检查 LLVM 中没有运行时查询。
  不支持用户定义的 using 类型别名、开放泛型定义和单独的 Type 值。
  `(T)x` 的通用数字转换需要独立的泛型数学设计。类型比较的成功不赋予这种强转合法性。

## P0.3 嵌套类型决定源码能否照搬

实验分支支持多级公开静态类和普通实例类、partial 内外层、直接限定及 using static 引入
下一级类。与 [TorchSharp 的类型声明](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.cs) 对齐，
Tensor 的声明已迁到 torch 内部。测试见 `tests/using_static.rs` 和 `tests/torchsharp.rs`。
非泛型的 public 子类当前以限定名记录，下面给出进一步支持泛型和可见性的设计。
目标写法包含 `using static TorchSharp.torch;`、`using static TorchSharp.torch.nn;`、
`torch.Tensor` 和 `torch.optim.Adam(...)`。把 `TorchSharp.torch` 同时声明成命名空间和类
会报 CSXX2016。保留外层类作为类型，记录其子类型。

1. 在 `src/parser/declarations.rs::class` 和 `src/parser/units.rs::scope` 收集内部声明。
   第一阶段支持非泛型外层的 `public static class` 和普通嵌套类。建议后续给每个类型保存
   `declaring_type`、源名、内部唯一名、可见性和位置。不要用普通命名空间来表示私有嵌套类型。
2. 给 `src/namespaces.rs::resolve` 新建 `(owner, simple_name, arity) -> TypeId` 表。
   `lookup` 和 `Resolver::expr` 按局部值、当前类成员、嵌套类型、外层类型、
   可见导入和命名空间的顺序解析适用的语法。`using static` 只导入直接声明的可见子类型。
   外层 `partial class torch` 分散在多个文件时，需要收集完所有分片再绑定。
3. 同一类里允许 `nn.Linear` 工厂返回另一个命名空间的 `Modules.Linear`。
   调用位置要区分类型构造、方法、字段上的实例调用。检查访问性，不能让引用工程
   通过 `using static` 访问 `internal` 子类。随后再为 `Outer<T>.Inner<U>` 携带外层实参。
4. `src/frontend.rs`、`src/sema/incremental.rs` 记录所有者和签名变化。
   修改嵌套类可见性后重新检查引用者。测试覆盖两层嵌套、同名局部变量、
   跨文件 partial、重复导入、歧义、`global using static` 和不可见成员。

### 已验证的枚举 ABI

`torch.ScalarType : sbyte` 的 `Float16`、`Float32` 和 `BFloat16` 分别取 5、6 和 15。
`src/ast.rs::EnumRepr` 记录八种整数基类型，`src/parser/declarations.rs` 在收集成员时把
`public enum` 记入当前文件并携带外层类限定名。先收集所有枚举，再检查 partial 片段的
字段冲突，最后绑定 `using static`，否则跨文件的 `ScalarType.Float16` 可能被视作字段。

* `src/sema/enums.rs::Constants::member` 对隐式递增先按底层类型解码成 i128，再加一和
  检查目标范围。`ulong` 的最高位与有符号溢出分开处理。保留枚举名义类型。
* `src/llvm/ffi.rs::classify_type` 和 `compute_layout` 复用底层整数规则。C# 调用
  `ScalarType Convert(ScalarType k, Tag t)`，当 `Tag : byte` 时，头文件应为
  `int8_t Convert(int8_t, uint8_t)`。实参分别走 signext 和 zeroext。数组、Span、
  共享原子拷贝和 `sizeof` 使用同一宽度，避免把两个 16 位字段当作两个 32 位字移动。
* 回归用 `cargo test --test enums --test native_abi --test using_static`。C 探针同时测
  负数、无符号顶位、字段偏移和返回值。开发下一步若支持 GPU 内核枚举参数，应将
  `EnumRepr` 映射到设备有符号或无符号定宽标量，并保留宿主形参的完整限定枚举名。

### 可空参数与重载

上游工厂的 `ScalarType? dtype = null` 必须在方法声明检查和省略参数的调用点得到同一结果。
`src/sema/consts.rs::parameter_default` 现在供两处调用。空值生成 `DefaultValue`，
非空值先按内层类型做常量转换，然后构造 `{value, true}`。普通 `const ScalarType?`
仍然非法。`src/sema/objects.rs` 让枚举参与同类型 Equals 和 GetHashCode，保证
`stdlib/Nullable.csxx` 在特化时可编译。测试用 `tests/enums.rs` 的
`optional_nullable_enum_arguments_match_roslyn`，5 行结果与本机 Roslyn 5.9 一致。

若同时声明 `zeros(long, ScalarType? = null)` 和 `zeros(long, long, ScalarType? = null)`，
`zeros(2, 0)` 的第二个常量允许转为枚举零值或 long，Roslyn 报 CS0121，CSharpX 报 CSXX2008。
保留这条通用诊断。在库层提供末维为 int 的尺寸重载，让 0 有精确匹配，或显式传入尺寸数组。

## P0.4 运算符与索引器

```csharp
public class Tensor {
    public static Tensor operator +(Tensor x, Tensor y) => x.add(y);
    public static Tensor operator *(Tensor x, float k) => x.mul(k);
    public float this[int row, int col] {
        get => GetValue(row, col);
        set => SetValue(value, row, col);
    }
}
```

- 实验分支在 `src/parser/declarations.rs` 解析 `operator_declaration`。`src/ast.rs::user_operator`
  把一元加减、逻辑非、按位取反，二元算术、比较、按位与或异或映射到不可用普通标识符伪造的内部名，例如
  `#op_Addition`。`namespaces.rs` 在类型名解析后验证至少一个操作数是声明类型。
  要求 public static、返回非 void、实参数量正确且无可选参数或 ref/out。
- `src/sema/overloads.rs::operator_candidate` 从两侧已经定型的 HIR 操作数查表、按方法 ID
  去重，复用 `accepts_value` 和 `prefers` 做隐式转换与优先级比较。仅在确定胜者后用
  `operator_call` 构造普通 `hir::ExprKind::Call`，避免二次绑定含副作用的 AST。
  两个同等可行声明会同时报告位置。标量与 SIMD 原有路径保留。复合赋值复用
  `hoist_lvalue` 捕获目标。`tests/user_operators.rs` 验收类、record struct、歧义和求值顺序。
  仍需主编译器处理受检重载、用户隐式转换、`true/false` 与提升到可空类型的规则。
- `src/namespaces.rs::validate_operator_pairs` 在合并 partial 以后逐签名检查 `==/!=`、
  `</>`、`<=/>=`，要求相同的返回类型和相同顺序的形参，不能强制返回 bool。
  用户定义的 `Tensor == Tensor` 可返回布尔张量，条件分支仍要求布尔标量。
  `x == null` 可能调用用户方法。`x is null` 走 `Pattern` 的空值检查，保持独立。
  `object.ReferenceEquals(a,b)` 对两个引用各求值一次，降低为 `Builtin::ReferenceEquals`，
  LLVM 用 `icmp eq ptr`。`Object` 被同名用户类型或变量遮蔽时保留普通解析。值类型装箱尚未支持。
  `python3 tools/verify_compat.py --prefix operator_pairs` 对照 Roslyn 检查求值次序、
  非 bool 返回值、跨 partial 配对、身份与值比较、返回类型及操作数顺序错误。
- `src/parser/declarations.rs::computed_property` 复用属性访问器，实现类实例索引器。
  `bracketed_parameter_list` 经 `method_parameters` 解析成内部方法 `#index_get` 和
  `#index_set`。getter 允许末尾 `params`。setter 接收已打包的数组和最后一个 `value`。
  `src/parser/aggregates.rs::index` 保留数组、指针和矩阵原有的一维、二维 AST，更多下标采用
  合成调用。`src/sema/indexers.rs::store_index` 按 getter 所属类型、所有已转换的下标类型
  及返回类型匹配 setter，再单独验证 setter 的可访问性。这样 `int` 和 `long` 两个重载不会串用。
  `assignment_target` 只在赋值和自增入口接受这类 getter，`ref` 和取址仍需真实存储位置。
  目前限定类实例和必选值参数，不支持仅写、结构体索引器、默认参数和 ref 返回值。

实验分支将 `Get()[i++] += Rhs()` 降为以下顺序。`Rhs` 抛异常时不执行 setter。

```text
receiver = evaluate(Get())
index = evaluate(i++)
old = call get_Item(receiver, index)
next = resolve_operator(+, old, evaluate(Rhs()))
call set_Item(receiver, index, next)
result = next
```

`tests/indexers.rs` 在 Debug 和 Release 下核对追踪值 `12345`，并验证后缀自增返回
`old`、泛型类 `??=` 按需执行、多个重载、没有 setter 和 private setter、第二个索引
或右值抛异常时不写入，以及 `ref` 传递失败。

## P1.1 半精度、设备参数和对齐

`src/sema/enums.rs::cast` 处理显式转换。参考 [.NET 10 Half 实现](https://github.com/dotnet/runtime/blob/v10.0.0/src/libraries/System.Private.CoreLib/src/System/Half.cs)，
整数和 decimal 与 Half 之间以 Float 为中间值，byte 与 sbyte 可隐式转 Half。
Half 转整数沿用现有 checked 和 unchecked 溢出规则。`src/sema/numbers.rs::real_constant`
遇到 16 位浮点要停止跨越该节点的折叠，否则 `(int)(Half)1.9999f` 会错误地得到 1。
`(int)(Half)double.NaN` 应为 0，`checked((byte)(Half)(-2.75f))` 应抛 OverflowException。
`src/llvm/numbers.rs` 让 double 直接 `fptrunc` 到 half。若先转 float，`1.0004882812500002`
会错误舍入为 1，正确的二进制编码是 `0x3c01`。CUDA 走 `__double2half`。
`runtime/gpu/reduced.hpp` 在 CPU 上按 53 位有效位做同样的舍入。设备将实数转成整数时，
先对 NaN 和上下界分支，保证只对范围内的数做 C++ 整数强转，窄整数保留 i32 低位。
`tools/verify_gpu_precision.py` 对每种 FP32 目标各验 517383 个输入，支持 FP64 的目标
另验 256007 个 double 到 Half 再到 ushort 的输入。NaN 只核对类别，其余比对二进制位。
对真机要同时检查编译选项中的 fast-math、次正规数冲零和 FMA 合并。

普通托管宿主的 `Half` / `BFloat16` 支持 `ToString`、插值、`Equals` 和 `GetHashCode`。
`src/llvm/library.rs::display_float` 必须先数值扩展再传格式标签，直接把 i16 交给整数
格式化函数会打印原始编码。`runtime/csxx.c::roundtrips_reduced` 分别检查两个相邻中点，
正规数是 2 的整数次幂时要注意下侧间距较小。`0.015625` 的最短文本为 `0.01563`。
`src/llvm/collections.rs` 把两个零的哈希都规范成 0，所有 NaN 的哈希规范为指数掩码，
保留无穷符号。`Equals` 对两个 NaN 为真，数值运算符 `==` 对 NaN 仍为假。验收用
`python3 tools/verify_compat.py --compiler target/debug/csxx --prefix half_text`
和 `cargo test --test reduced_float`。裸机直接输出沿用原来的单精度打印路径。

实验分支已实现以下最小闭环，主编译器可以逐项移植。普通张量仍然存储 float32。

| 层 | 实现位置 | 不能丢失的语义 |
| --- | --- | --- |
| 类型身份 | `src/ast.rs::Type` 末尾增补 `Half`、`BFloat16`。在 `scalar_alias`、`src/stdlib.rs::types` 和命名空间集合注册 `System.Half`、`CSharpX.BFloat16` | 先解析作用域再绑定短名。禁止把两个类型定义成 ushort 别名。后者为实验性 CSharpX 扩展 |
| 特化与布局 | `src/generics/infer.rs::spell`、`src/generics.rs::is_valid_span_element`、`src/sema/spans.rs`、`src/sema/aggregates.rs`、`src/native_abi.rs` | 类型名进特化键。sizeof、数组和 Span 步长、FFI 大小与对齐均为 2。通过 `where T : unmanaged`，不能把半精度当整数参与重载解析 |
| 表达式 | `src/sema/enums.rs::cast`、`src/sema.rs::binary_with`、`update`、`increment_step` | 仅接受 float 与对应格式的显式转换。同格式的算术提升到 FP32 并在该操作后舍入一次，比较结果为 bool。复合赋值保留左值地址，不能把转换后的 HIR 当作 Binary 解构，否则会 panic |
| 主机 | `src/llvm/numbers.rs::numeric_cast`、`src/llvm.rs::binary`、`src/llvm/ffi.rs` | 存储和传参统一用 i16。FP16 经过 LLVM half 的 fpext / fptrunc。BF16 按下文位规则处理。读写原始位走 `stdlib/Math.csxx` 中的 [BitConverter](https://learn.microsoft.com/en-us/dotnet/api/system.bitconverter.halftouint16bits)，不执行数值转换 |
| 设备 | `src/gpu/check.rs::prelude`、`src/gpu/emit/body.rs`、`runtime/gpu/reduced.hpp` | C ABI 选择 uint16_t，指针仍由 nint 承载。只在使用转换时插入辅助函数。NVIDIA 使用 [CUDA FP16 转换](https://docs.nvidia.com/cuda/cuda-math-api/cuda_math_api/group__CUDA__MATH____HALF__MISC.html)，两类昇腾用位运算。BF16 暂时共用位运算 |
| 异步和容器 | `src/llvm/tasks.rs`、`src/llvm/gc.rs`、`src/llvm/collections.rs` | 任务槽打包保留低 16 位。集合的相等性与哈希通过 FP32 语义处理，避免正负零的哈希分裂 |

BF16 舍入先令 `u = bitcast_u32(x)`。若 `(u & 0x7fffffff) > 0x7f800000`，取
`(u >> 16) | 0x0040`，防止丢掉低位 NaN 尾数后误变成无穷。其他情况取
`(u + 0x7fff + ((u >> 16) & 1)) >> 16`。加法用无符号 32 位回绕。
逆向先零扩展，再左移 16 位，最后转回 float 的位表示。FP16 的次正规分支需恢复隐含位，
偏置指数在 102 至 112 时右移 `126 - exponent`，再按被舍掉的一半和保留位奇偶舍入。

```sh
cargo test --test reduced_float
cargo test --test gpu precision
cargo test --test gpu generic_half
python3 tools/verify_gpu_precision.py target/debug/csxx
```

最后一项使用 NumPy 与 CPU PyTorch，测试每种格式 517,383 个 FP32 输入，包括所有有限
舍入分界的中点、两侧最近的 FP32 值和随机位模式。除 NaN 仅比类别，其他逐位比较。
`examples/GpuPrecision` 在设备侧展开两种格式的全部 65,536 个位模式，并检查混合标量参数。
真实设备需要单独运行，尤其关注 FTZ、非对齐 GM 访问和 CANN 编译器对 bit_cast 的支持。

下一步建议把 `TilePlan` 的 dtype 拆为 `storage`、`compute` 和 `accumulator`。
按各槽的真实字节数取整到 32 字节再做生存期复用。FP16/BF16 矩阵乘默认 FP32 累加，
结果写出时再舍入。不能用逐元素半精度乘加替代这一规则。显式允许低精度累加时再选择
对应设备指令。常量折叠若增加 double → 16 位的直接转换，必须避免 double → float → 16 位
的两次舍入，暂时让调用端显式选择中间精度。

实验分支已实现布尔参数的 C ABI。看 `src/gpu/emit.rs::bindings` 和 `launcher`，
CSharpX 包装函数把 bool 转为 0 或 1，C 边界用 `int32_t`，传设备前再做 `v != 0`。
FP64 的 CPU 和 NVIDIA 路径保留 64 位字面量、指针和 `fmod`。昇腾后端使用
[CSharpX 软件算术](../src/gpu/builtins/soft64.csxx)，`gpu plan` 按入口报告 `software_fp64`。回归用 `16777217.0 % 2.0` 抓住错误的
FP32 中间值。真实硬件要额外测试大数组对齐、流参数位置和混合宽度的寄存器溢出传参。

## P1.2 线程上下文与资源释放

实验分支已实现 [ThreadStatic](https://learn.microsoft.com/en-us/dotnet/api/system.threadstaticattribute)
的原生线程存储。移植时按以下路径检查。

1. `src/parser/declarations.rs::class_fields` 先匹配短名、`System.` 全名和可省略的
   `Attribute` 后缀，再进入 Interop 属性的解析逻辑。拒绝参数、重复标注、实例、常量和
   自定义链接段。`src/ast.rs::StaticStorage` 区分普通字段、已限定和待解析的线程字段。
2. `src/namespaces.rs` 在导入合并之后检查短名是否可见，再把标志归一化。声明被序列化进
   增量编译的声明摘要，不允许单改属性时复用旧布局。若独立维护缓存版本，需升级 AST schema。
3. `src/sema/objects.rs::StaticEntry` 向 `src/hir.rs::StaticField` 传递 `thread_local`。
   `valid_static_type(ty, layouts, visited, rooted)` 仅在线程字段设置 `rooted`。
   普通静态仍拒绝托管引用、数组和含引用的结构。指针的目标类型仍需满足 unmanaged。
   Freestanding 和 Kernel 不能假定有系统 TLS，报告 CSXX2027。
4. `src/llvm.rs::lower` 原生目标生成 `internal thread_local global`，初始值为零。
   `Emitter::address` 在原有类型初始化检查之后调用
   [llvm.threadlocal.address](https://llvm.org/docs/LangRef.html#llvm-threadlocal-address-intrinsic)，
   让 load、store、ref 和 Interlocked 走同一路径。类型初始化仍按类型执行，避免把字段
   初始化表达式复制到每个工作线程。单线程 Wasm 沿用 GC 槽的降级策略。
5. `cargo test --test thread_static` 先在主线程设 41，再让工作线程原子自增。线程静态
   返回 1，主线程仍为 41。移除属性重新构建，两个读数均为 42，再加回属性复测。
   Debug 和 Release 都要执行，另外检查 IR 线程全局数量、错误属性和 GC 根的诊断。

后续的逻辑上下文需要和物理 TLS 分开。建议在调度器创建任务时显式复制允许流动的标量，
恢复任务前将目标线程的当前值保存到栈中，安装任务的快照。挂起、取消、异常和正常返回
都要恢复原值。不要让原生流指针或设备上下文跟随任意任务跨线程迁移。
托管线程字段的根枚举、堆切换和生命周期见[迁移细节](gpu-compiler-next.zh-CN.md#p12-托管线程字段已在实验分支实现)。

- 流和设备上下文分开保存。释放异步拷贝使用的临时缓冲区之前，必须等该流上的最后一次
  读写完成。对外部已初始化的 AscendCL 只释放自己持有的引用。验证失败路径的释放顺序。

## P1.3 静态常量导入

### 嵌套类访问外层成员

`torch.Tensor` 构造器中的 `Supported(kind)` 旧报错为 CSXX2008。只补全 `torch.Supported`
仍会留下同名基类字段和私有访问规则的问题。实验分支的处理顺序如下。

1. `src/namespaces.rs::resolve` 先收集所有 partial 声明，补全 import 路径。存在嵌套类型
   时才建立外层字段和属性表 `StaticMembers.outer_values`。这里包括私有成员，和公开
   `using static` 的候选集分开。构造基类成员遮蔽表时只记录非私有成员，遍历时用 seen
   去环，继承合法性仍由语义阶段决定。
2. `Resolver::static_value_owner` 保留局部变量、类型参数、当前类及继承成员的优先级。
   外层从近到远查，止于当前命名空间。结果用原有的类型限定访问表示。这样读、写、
   常量求值和 `Name.Substring(...)` 的接收者都复用已有逻辑。
3. `src/sema.rs` 对无显式接收者的调用先查当前类与基类上的普通及泛型方法，再查最近
   外层的成员组，最后查静态导入。对外层只传 `Receiver::Static`，禁止凭空捕获外层
   `this`。`inside_declaration` 要求类型名相同或带完整点分隔的外层前缀。不能单靠
   `starts_with`，否则 `AB.C` 会获得 `A` 的私有权限。普通检查和常量求值共用该判定。
4. `cargo test --test using_static nested_lookup` 检查私有方法、常量、可变字段、泛型、
   多层嵌套、同名导入、基类遮蔽及无权访问。曾经 `Outer.Same=18` 抢先绑定了基类
   `Same=10`，导致 `P()+Same` 算出 23。与 Roslyn 对照的正确值是 15。

实验分支已补 `StaticMembers` 和 `Resolver::static_value`。与方法共用最近作用域的
`static_owners`，排除参数、类型形参、局部和当前对象内已有的成员。对同层导入的所有者
去重，若仍有多个候选则列出所有者。把唯一的结果重写成 `Member(TypeName(owner), name)`，
沿用已有的常量求值、访问控制、`readonly` 和赋值规则。`nameof` 同样处理。
用 `tests/using_static.rs` 和 `examples/GpuPitch` 验收。静态字段保存托管引用仍受
CSXX2027 限制。字符串常量在编译期展开，不需要给全局字段分配跨线程的 GC 根。

实际用例中，`CPU.ToString()` 被解析为点分调用，`CPU` 没有经过一般的 `Name` 分支。
实验分支将导入值的所有者选择提取到 `Resolver::static_value_owner`。
在 `Resolver::expr` 的 `Call` 和 `GenericCall` 分支，先查局部值、类型形参和显式限定类型，
再用首段查导入的字段或属性。命中时将完整的原接收者路径接到所有者上，继续复用
`Invoke/GenericInvoke`。测试 `Current.Child.Read<int>(19)` 的 Current 访问器只运行一次，
同名参数遮蔽导入，同层两个不同所有者继续报 CSXX2016。移植时保留原调用点 Loc。

## P1.4 设备内存空间和跨目标优化

依据 [tile-rs 设计文档](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
中关于编译期验证、分块和内存规划的章节，建议主编译器保留两层设备语义。
普通 CUDA 风格内核需要线程坐标和屏障语义，规则的张量程序还要保存多维分块和访存范围。
不要把 `threadIdx.x` 直接当作昇腾矩阵单元的索引。

建议将下列信息保存在 GPU 专用 IR 中，宿主 HIR 只需提供类型、源位置和静态调用图。

```rust
enum Space { Global, Shared, Private, UnifiedBuffer, L1, L0A, L0B, L0C }
struct Buffer { element: Element, space: Space, align: u32, bytes: u64 }
struct Region { buffer: BufferId, offset: ValueId, extent: ValueId, stride: ValueId }
struct Tile { rows: u32, cols: u32, valid_rows: ValueId, valid_cols: ValueId }
enum Effect { Read(Region), Write(Region), Barrier(Scope), Wait(EventId) }
```

建议新增的验证和优化按下面顺序进行。

1. 解析 `src/hir.rs` 的已绑定调用，按内建符号认出 load、store、dot、reduce、
   broadcast，保留每个输入的别名关系和行列布局。`matmul(x, x)` 共用一个输入缓冲，
   两次读取分别携带自己的索引表达式。不能假定所有输入都满足 restrict。
2. 使用 checked 乘加计算 `offset + (rows-1)*row_stride + (cols-1)*col_stride`。
   空域先返回，避免 `0-1` 下溢。再乘元素字节数并检查对齐和上界。
   原始裸指针没有长度，只有来源为已知大小的分配或描述符时才能证明实际容量。
3. 分配临时空间时，按 `(space, lifetime)` 做活跃区间复用。偏移量向上对齐，
   每个空间分别统计峰值。异步搬运的源存活到完成事件。共享内存超预算要在生成 C++ 前失败。
   分别验证双缓冲的两份数据和临时归约区。不要把 GPU 的 shared 限额套用到 L0C。
4. 根据控制流图求 block-uniform 性。块坐标、入口标量和常量通常一致。
   线程坐标、未经证明的读取和原子返回值属于可能分歧。传播到分支条件、循环次数、
   `break`、`continue` 和早退。对经过 helper 的屏障做过程间摘要，
   在屏障到达序列可能不一致时报告源位置和导致分歧的条件。
5. 合并相邻逐元素操作时，只能跨越无别名写入和无外部副作用的边。
   `relu(x * scale + bias)` 可用同一块内存遍历。浮点合并乘加、改变归约顺序、
   换低精度存储要经过明确的数值策略。给调度测试同时记录读写字节和最大误差。
6. NVIDIA 使用 CUDA 或 NVVM 的线程网格，Ascend 950 用 SIMT，A2/A3 对规则向量模型采用
   UB 搬运和向量指令，对 GEMM 另走矩阵算子或 Cube。具体芯片能力要进产物标识，
   禁止无法表达的同步语义静默切换到串行执行。
7. 设备二进制缓存键建议包含规范化 IR、算法版本、block 形状、目标架构、厂商编译器及其版本、
   SDK 头文件版本、优化级别和精度选项。先在临时目录写入，再原子发布。
   工具链改变时必须失效。区分宿主缓存命中、设备源码命中、二进制命中和运行时模块复用。

## 验收和回归

- 编译器测试使用 `cargo test --locked --test generics --test choices --test pointers --test using_static`。
  还应覆盖 `frontend_cache`、`overloads` 和 `namespaces`。AST 变化后检查旧缓存失效，
  在同一目录连续修改签名和方法体分别验证。
- 库和设备使用 `cargo test --locked --test gpu --test torchsharp`。先对照 CPU，再执行
  `CSXX_TEST_GPU=nvidia cargo test --locked --test gpu torch_device_dispatch`。
  对应的昇腾目标是 `ascend`、`ascend-a2`、`ascend-a3`。在有硬件的 Linux 机器跑。
- 数值对照使用固定输入，避免不同随机数实现的种子差异。覆盖重复输入、空维度、
  批量广播、非整块形状、非法形状、极端值和反向梯度。记录最大绝对误差与相对误差。
- 性能分开计量编译、上下文初始化、上传、设备执行和下载。先预热，再使用同一流上的事件计时，
  给出样本数量、中位数和高分位。CPU 参考执行只验证语义，不能据此预测加速比。

## 已验证的增量编译优化

用同一个调试版 `csxx` 构建 `GpuPitch` 的 Release 程序，Apple Silicon、CPU 参考后端。
每个阶段使用独立缓存，先冷构建一次，再测连续三次热构建。以下是本机观察值，包含进程启动，
不能用于估算训练或设备内核的执行时间。

| 实现阶段 | 三次耗时（毫秒） | 中位数 | 命中情况 |
| --- | --- | ---: | --- |
| 原版每次创建带随机目录名的绑定 | 632 / 653 / 607 | 632 | 前端、对象和链接均未命中 |
| 稳定的内存源码路径 | 417 / 415 / 413 | 415 | 三层均命中，设备编译器仍执行 |
| 加设备依赖和输出校验 | 161 / 156 / 165 | 161 | 四层命中，设备校验约 21–22 毫秒 |

```sh
python3 tools/benchmark_gpu_build.py target/debug/csxx --repeat 10
python3 tools/benchmark_gpu_build.py target/release/csxx --backend nvidia --repeat 10 --json
cargo test --locked --test native_cache gpu_manifests
```

- `src/frontend.rs::Snapshot::load_with_generated` 为合成文件提供稳定的逻辑路径。路径、正文、
  defines、项目所有者仍然参与现有图缓存。绑定从内存读取，拒绝与用户声明的输入文件冲突。
  生成的 C++ 和编译产物在独立临时目录中构建，已有产物在成功后才替换。
- `src/gpu/artifact.rs::Manifest::probe` 以设备源码、后端、编译器路径与版本、选项、
  关键环境变量及输出路径为查找键。`-MD -MF` 收集真实头文件。解析依赖时保留带空格路径，
  不能假定源文件排在首位，Apple clang 会先写 `SDKSettings.json`。没有可用的依赖图就重新编译。
- `src/cache.rs::file_signature` 记录文件系统身份、长度、纳秒级修改和状态变更时间。
  命中时再读已安装设备库并核对内容摘要。只从缓存读取清单。编译器更换、头文件变化、
  截断产物、改内核及 `--no-cache` 都必须重新编译设备代码。只改主机文本应复用设备库。
  自定义驱动读取未声明的配置、改变搜索目录的优先级或原位修改 SDK 后，用 `--no-cache` 复测。
- 建议进一步给 `gpu check`、`gpu plan` 和设备 HIR 构建分段计时。先单独计量 prelude 解析、
  约束展开、tile 规划和 C++ 发射，再决定是否缓存。若缓存设备 HIR，键必须包括内核正文、
  源路径、预处理符号、内建函数表、设备能力版本和编译器 ABI。带源码位置的诊断不能跨文件回放。

## 行归约的编译器实现和下一步优化

参考 [tile-rs 的 Softmax 分解](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)。
在 `src/gpu/tile/rows.rs`，`RowPlan::recognize` 仅接受已绑定内建符号，且四个参数必须是
`Load(0..3)`。它们分别是两个 float 指针、行数和列数。禁止调换参数、写入输入或夹带其他语句。
`gpu plan` 已列出每个操作的 pass 顺序、AIV 暂存字节数和 SIMT 共享内存用量。
`rows/mlir.rs` 用 `scf.for iter_args` 表达顺序基准，`rows/vector.rs` 实现多块 AIV 路径。

| 优化 | 具体写法 | 正确性门槛 |
| --- | --- | --- |
| 小行归约（已实现） | 启动时按列数向上取 32、64、128、256。warp 内用 XOR 蝶形交换，每个 warp 的 lane 0 写入一个共享槽。跨 warp 时读 `work[warpLane & (warps-1)]`，前后分别同步，最后在每个子组归约相同的一组结果。共享暂存从 1024 降为 32 字节，每次归约只需 0 或 2 次块同步 | `warps` 必须是 2 的幂。测 1、31、32、33、255、256、257 列，每个块连续处理至少两行，防止落后通道读取被覆盖的共享槽 |
| 单块归一化（已实现） | `cols <= 1024` 时 AIV 保留 shifted 和 exps 在 UB。SIMT 在 `cols <= 256` 时每线程保留 1 个有效元素，softmax 缓存 exp，log_softmax 缓存 shifted，空通道不读内存 | `verify_gpu_rows.py` 统计读取量，短行每元素读 4 字节，长行读 8 字节。真实 DMA 与 V 的事件依赖还需硬件验证 |
| 跨块归一化（已实现） | AIV 计算 `m' = max(m, blockMax)`，只在最大值上升时把已有 sum 乘 `exp(m-m')`，再累加 `sum(exp(block-m'))`。SIMT 通道各自维护局部最大值和分母，记录局部最大值，归约得到全局最大值后缩放局部分母，再求全行和。第二遍统一写回。初始值为最小有限数，允许整段负无穷在后续被有效值覆盖 | 测 1023、1024、1025、2051，分别将全局最大值放在首块与尾块。测试仅含负无穷、正无穷、NaN 以及部分掩码。CPU 和 MLIR 顺序基准保留原来的三遍计算 |
| 非末轴 | 把当前 `TorchDevice.Rows` 的 host 打包显式表示为 `outer × width × inner`，SIMT 用 `((row / inner) * width + j) * inner + row % inner` 加载。AIV 先为常见 stride 生成二维 DMA 与转置 | 对照形状 (3,4,5)、dim 0 / 1 / -1 及 softmax 反向。宽度为 0 的 sum 返回 0，mean 返回 NaN |
| 指令同步 | 为每个 UB 槽保存上一写者和未完成的读者。MTE2→V、V→MTE3 和 V→S 分别选择对应事件。覆盖旧槽前补读完成依赖，循环退出前等待最后一次 DMA | 用 CANN 真机 profiler 看空闲周期和 DMA 重叠。CPU 模型无法证明事件位置正确，先保留 PIPE_ALL 基线 |

验收命令为 `python3 tools/verify_gpu_rows.py target/debug/csxx`、
`python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin /path/to/bin`，
再运行 `tools/verify_torchsharp.py`。前两项分别执行生成内核体的 CPU 模型和实际下降后的
MLIR。第三项需在每种硬件上单独加 `--backend`，并检查厂商 profiler 中的真实内核名称。

## SIMT 发散与屏障

实验分支的 `src/gpu/check.rs::check_calls` 从调用图叶子向上合并 block、vote、warp
三项信息。间接调用辅助方法的入口也要开 CPU 协作线程。`src/gpu/uniform.rs` 在 NVIDIA
和昇腾 950 发射前做保守分析。`threadIdx`、指针读取、原子旧值是线程相关量，grid、
block 坐标、入口标量和块级投票结果是块内一致量。维护每个函数的局部变量位图、返回值位和
循环回边状态，沿调用实参、表达式和控制依赖反复传播直到稳定。线程相关分支里的写入会标记
局部变量，短路逻辑的右侧必须带上左侧约束。return 影响后续语句和外层循环，break 和
continue 只影响本层迭代。编译器在发现可能只有一部分线程进入屏障时报告文件、行号和目标函数。

`runtime/gpu/ascend_vote.hpp` 用一个区块共享计数槽和三次同步完成投票，第三次同步防止
下一次重置抢先覆盖结果。该槽计入 48 KiB 预算，并经隐式参数传给调用链上的辅助方法。
CPU 使用屏障代数区分上一轮结果和本轮累加值。验证用 `tests/gpu.rs` 的 12 组发散反例、
`examples/GpuCollectives` 和 `tools/verify_gpu_collectives.py`。后者用 CPU 线程运行两种
发射结果，无法验证设备地址空间或硬件内存序。

进一步优化时建议为每个函数记录“参数依赖位集 + 内部读取线程索引或内存”的返回摘要，
调用处按实参替换依赖，避免一个线程相关调用污染其他一致调用。再引入 SSA、后支配树和
分支汇合信息，允许在汇合后清除控制依赖。当前算法不证明无数据竞争，也不识别所有相同值
的重复赋值。别把加载地址一致推成加载值一致，除非有只读存储和别名分析的证据。

### Warp 掩码与源码映射

`src/gpu/warp.rs` 维护 32 通道的调用签名、掩码和宽度诊断。CUDA 的
[warp shuffle](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#warp-shuffle-functions)
携带掩码。昇腾 950 的 [asc_shfl](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/ascendcopapi/docs/en/api/SIMT-API/Warp_functions/Warp_shfl_functions/asc_shfl.md)
只接受值、源通道和宽度。实验分支仅在块内控制流一致且掩码为全 1、
`__activemask()` 或其经证明的别名时映射。`runtime/gpu/ascend_warp.hpp` 对宽度 w 先算
`lane = (x + blockDim.x * (y + blockDim.y * z)) & 31` 和 `base = lane & ~(w - 1)`。
普通采样使用 `base + (src & (w - 1))`，上下移越界保留原值，XOR 允许读取前一个分组，
超过本组上界则保留原值。最后统一用宽度 32 的 asc_shfl，避免向 CANN 传宽度 1。
投票由 asc_ballot 和 asc_activemask 实现。全掩码同步提升为块级屏障，吞吐量需要实测。

`src/gpu/warp/masks.rs` 追踪所有写入、参数和返回来源。匹配、归约和验证步骤见
[P0.70](gpu-compiler-next.zh-CN.md)。下一步可增加独立的 warp 一致性级别。
仅当对应的控制流汇合点、退出线程状态和掩码来源均匹配，才允许移除显式掩码。
CPU 参考实现按请求集合发布并快照各线程的值，区分尾部 warp 和交错子集。
CPU 的 `__activemask()` 当前假定物理 warp 内全部有效线程汇合，无法反映任意动态分支。
`tests/gpu.rs` 覆盖 37 线程、奇偶掩码、未参与源线程、宽度 3 和同步类型错配。

## P0 实际设备张量的所有权与异步提交

已实现的路径见 [DisposeScope.csxx](../libraries/TorchSharp/DisposeScope.csxx)、
[Resident.csxx](../libraries/TorchSharp/Resident.csxx) 和 [Device.csxx](../libraries/TorchSharp/Device.csxx)。
先用 `csxx gpu run examples/TorchResident --backend cpu --release` 复现。
31×31 FP32 的 `matmul(x,x) → relu → softmax(-1) → sum → cpu()` 应只上传 3844 字节，
下载 4 字节。中间借用 3 次，作用域显式等待流 1 次。数字来自运行时计数器，
不包含驱动隐式等待、A2/A3 释放 ACLNN 工作区前的同步或 profiler 报告的实际总线流量。

1. `StorageVersion` 记录一组视图共用的设备首地址、所有者令牌和待下载位。
   连续视图按 `base + origin * ElementSize` 计算地址。获得可写 host 数组会使整组设备镜像失效。
   每个句柄各自注册。`Lifetime.csxx::KeepStorage` 用迭代遍历沿反向图访问父结点、掩码、
   索引与已有梯度，按对象 ID 去重，保证作用域外继续求导时所需的存储有效。
2. `[ThreadStatic] DisposeScope current` 保存当前托管作用域，原生链表仅保存地址与计数。
   `runtime/tasks.c::restore_heap` 会切换堆，因而不能把托管对象地址转成整数放进 TLS。
   `Find` 必须先在当前线程的活跃链中查找
   不重复的令牌，再解引用设备地址。回收器复用同一原生地址时，旧张量必须继续报错。
3. `BeginDispatch` 在发起第一批工作前设置待完成位。借用同流输出可直接提交。
   原地改写输入暂存区、下载、异常退出和退出作用域均需等待读取者完成。多个对象释放失败
   时继续释放其余对象，保留首个非零状态。与其他运行库共用 AscendCL 时配对自己的初始化引用。
   `StorageVersion.Handles` 在新建视图时递增，显式释放时递减。最后一个句柄释放且
   `Saved == false` 时可提前归还输出。已保留的前向值暂时等作用域整体释放。
   整体释放先同步一次再批量清理。`LiveDeviceBytes` 和 `LiveDeviceAllocations`
   排除临时输入槽。`tests/gpu/TorchScope.csxx` 中 9 个 FP32 值有三层别名，
   释放原始张量和切片后仍有 36 字节，释放标量视图才降到 0。
4. 建议在 `src/hir.rs` 之后添加独立的设备资源分析。每个分配产生 `AllocId`，
   视图引用 `(AllocId, offset, shape, stride)`。为提交记录 `(stream, sequence)`，
   为缓冲区记录最后写者和各流最后读者。读等最后写，写等全部读写。同流按序，
   异流由事件和 `cudaStreamWaitEvent` 建立先后关系。循环回边和异常边也要保留活跃集。
5. 建议第一版只池化无逃逸、无可写导出、无反向图引用且最后一次使用已知的缓冲。
   复用键至少含后端、设备号、空间、对齐、容量和数据类型。同一条流复用不用等待 CPU，
   跨流复用先插事件。保护未知外部调用，缺少效果摘要时保守地标记为逃逸。
   将 `AscendMm.Run` 的工作区缓存到同一流之前，先分别确认执行器、描述符、元数据和
   工作区的保活要求。单次执行器不能直接缓存复用。
6. 建议将固定内存的借用类型设计为 `ref struct`，持有由 GC 注册的 pin handle 以及
   `offset/length`。挂起、捕获、装箱、跨线程和返回超出生存期均须报错。若要支持异步
   H2D，runtime 必须把 pin 保留到完成事件。先用可复用的 pinned staging 保留可验证基线。

回归入口为 `cargo test --test gpu scoped_tensors` 及
`python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --scoped`。
补硬件测试时，增加同一地址被重新分配、两条流交错、批次中间失败、销毁时同步失败、
GC 压力下复制、负步幅和越界偏移。当前作用域内输出保留至退出，大循环按步嵌套短作用域。

## P0 用同一个 TileMatmul 保留 M、K、N

[tile-rs 公开设计](https://yijunyu.github.io/ascend-rs-docs/zh/print.html) 中的两阶段 ACLNN
与 PTO 两条路径适合分别验收。此处实现三种存储精度的普通 SIMT 和 ACLNN。
PTO 和真实设备的性能比较仍需单独验证。手动复现一条不依赖 TorchSharp 的编译链如下。

```sh
csxx gpu plan examples/GpuMatmul --backend ascend-a2
csxx gpu bindings examples/GpuMatmul --backend ascend-a2
csxx gpu emit examples/GpuMatmul --backend nvidia
csxx gpu plan examples/GpuMatmul --backend nvidia --cuda-arch sm_80
csxx gpu build examples/GpuMatmul --backend nvidia --cuda-arch sm_80
csxx gpu mlir examples/GpuMatmul --backend ascend
csxx gpu run examples/GpuMatmul --backend cpu --release
```

- `src/gpu/check.rs::PRELUDE` 的参数是 `(T* a, T* b, T* c, int m, int k, int n)`。
  三条重载只允许 T 取 float、System.Half 或 CSharpX.BFloat16。
  `src/gpu/tile.rs::single_call` 只剥除带位置的语句及单语句块，检查绑定后的外部符号。
  `matrix.rs::MatrixPlan::recognize` 要求六个实参恰好为按声明顺序的形参加载。
  因而尺寸交换、额外副作用、用户同名函数不会被当成这个内建。`tiles` 跨目标一致，
  `dispatch` 记录入口对应的实际实现。模块同时有向量和矩阵时，顶层 `lowering` 为 `mixed`。
- `matrix.rs::simt` 采用 16×16 线程，每线程寄存器保存 2×2 个 FP32。
  `q = y*16+x` 和 `q+256` 各搬一次，A 的索引为 `(q/16,q%16)`，
  B 为 `(q/32,q%32)`。每个 K 块最多读 1024 个元素，FP32 为 4096 字节，FP16 和 BF16
  为 2048 字节。普通 SIMT 加载后转成 FP32，统一使用 4096 字节共享区。写回一次舍入。
  M、K、N 分别做边界检查，缺失位置填零。每轮在读之前和再次覆盖之前同步。
  分块编号是 64 位，允许有限个 CTA 跨步处理任意余块。
- `src/gpu.rs` 解析 `--cuda-arch`，只在 NVIDIA 接受 `sm_数字[后缀]`，传递给 nvcc
  并放入缓存键。未指定时保留编译器默认值。`gpu plan` 区分编译时决定的分派、
  普通 SIMT 和 `cuda-mma-m16n8k16`。FP32 保持原精度，不自动开 TF32。
  `matrix/mma.rs` 用 `__CUDA_ARCH__ >= 800` 保护 FP16 和 BF16 的指令。
  参考 [PTX 的 m16n8k16 片段布局](https://docs.nvidia.com/cuda/parallel-thread-execution/index.html#warp-level-matrix-fragment-mma-16816-float)。
  先写共享区 `A[32][18]` 和转置的 `Bt[32][18]` 共 2304 字节。越界补零。
  `tid=16*y+x, w=tid/32, g=(tid%32)/4, p=2*(tid%4)`。8 个 warp 按 2×4 排列，
  块内行 `r=16*(w/4)+g`，起始列 `c=8*(w%4)`。A 的四个 32 位寄存器顺序为
  `(r,p),(r+8,p),(r,p+8),(r+8,p+8)`，Bt 的两个为 `(c+g,p),(c+g,p+8)`。
  每项包括相邻两列，低 16 位在前。四个结果顺序为 `(r,c+p)`、`(r,c+p+1)`、
  `(r+8,c+p)`、`(r+8,c+p+1)`。仅在写回时检查边界，保证全 warp 参与计算。
  `tests/gpu/mma_model.hpp` 反向重建两个片段，验证布局、索引和读写次数。
  `tools/verify_gpu_ptx.py` 分别传 `--arch sm_75` 和 `--arch sm_80` 检查指令选择。
  下一步用 `nvcc -Xptxas=-v` 记录寄存器和 spill，采集共享内存 bank conflict、
  Tensor Core 利用率和不同 K 尾块的误差。CPU 模型无法预测设备实际舍入。
- `matrix.rs::mlir` 逐个检查非负维度，再转 index。对有输出的形状检查 `M*K`、
  `K*N`、`M*N` 不超过 int.MaxValue 且不超过各个 memref 容量。三重 scf.for 的最内层
  由 iter_args 传递 FP32 部分和。零 K 保留初值，零 M 或 N 不访问输入与输出。
  半精度 memref 分别用 f16 或 bf16，加载后 arith.extf，写回前 arith.truncf。
  原始指针调用另检验字节区间首尾无回绕，允许 A 和 B 共用存储，拒绝 C 与任一输入重叠。
- `src/gpu/emit.rs::bindings` 为 A2/A3 的矩阵直接生成到 `CSharpX.Gpu.AscendMm.Run`
  的宿主调用。[aclDataType](https://www.hiascend.com/document/detail/en/canncommercial/850/API/appdevgapi/aclcppdevg_03_1346.html)
  中 FP32、FP16 和 BF16 分别是 0、1 和 27，不能把 TorchSharp 的 6、5 和 15 直接传给它。
  `KEEP_DTYPE` 交给设备库决定内部累加方式。真实产品精度要按 CANN 版本逐项比对。
  `runtime/gpu/AscendMm.csxx` 先建 3 组 ND 描述符，再查 workspace，按需分配，
  传入借来的流或自建流。执行失败仍完成同步，清理阶段保留第一个非零返回码。
  只含矩阵算子的模块不调用 Bisheng。测试故意设置不存在的 `CSXX_BISHENG` 并执行 build。
  其他混合内核照常需要设备工具链。
- `tools/verify_gpu_rows.py` 检查 12 组 M/K/N，包含奇数尾、空轴和共享输入。
  强制 1 个块轮换全部分块。A 总加载次数应为 `M*K*ceil(N/32)`，B 为 `K*N*ceil(M/32)`。
  `tools/verify_gpu_mlir.py` 执行独立下降的相同输入。`tests/gpu/ascend_abi.c`
  验证真正生成的宿主绑定，模拟不分配工作区、有工作区、失败及复用外部流。
  这些测试无法证明真实设备的对齐限制、FMA 误差、资源占用或总线流量。

对于 `[B,M,K] @ [K,N]`，`Ops.csxx::BatchedMatmul` 将前两个轴合并，生成一次
`[B*M,K] @ [K,N]`。反向也必须做同样变换。把每个批次的 `X.T @ dY` 先转成 BF16
再求和会引入额外舍入，`tools/verify_torchsharp.py::precision` 发现过 6.84375 变成 6.875。
现在 `Autograd.csxx::MatrixGradient` 将 X 和 dY 展成相同行数后一次收缩。相同值已通过
原生 CPU 与模拟 GPU 的逐元素对照。

### 后续可分开落地的优化

1. `MatrixPlan` 已有 `dtype`、`element_bytes` 和 `accumulate`。混合输入或 FP32 输出
   需要继续分离 `element_a`、`element_b`、`element_c`，分别计算容量与 ABI。
   `f32` 不能在默认路径悄悄改成 TF32。按 dtype、对齐、布局、芯片和每维余数选择实现。
2. 对 `matmul(x, w.transpose(-1,-2))`，沿 `Tensor.steps` 回溯二维视图。
   顺序布局为 `(cols,1)`，转置布局为 `(1,rows)`，同时保留首地址和 leading dimension。
   不连续且不符合两种布局时再打包。把带转置的 B 专门化为
   `B[col*ldb + k]`，加载阶段转入共享槽，计算阶段无需每次转换布局。
3. 批量乘法先将连续的广播前缀折叠为 `batch, stride_a, stride_b, stride_c`。
   全广播的步幅为 0。发现混合维度无法折叠时保留 offset 表。CTA 从线性编号解出批次和
   块坐标，每块只解码一次。A2/A3 先核对 BatchMatMul 允许的广播与步幅，再选择厂商算子。
4. 做自动调优时固定一批长宽比和冷暖样本，分开记录 H2D、内核、D2H、编译与初始化时间。
   在独立 CUDA Event 或 ACL Event 区间内重复提交，首轮预热另计。记录峰值暂存、寄存器、
   occupancy 和设备名。每个候选都对照双精度 CPU 参考及尾部 guard，任何差异都需给出
   行列位置、K 及误差阈值，失败的候选不能写回调优缓存。

## P1 三维搬运和聚合参数 ABI

`runtime/gpu/Volume.csxx` 对齐 [CUDA 12.6 参数结构](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/structcudaMemcpy3DParms.html)。
64 位平台的 `cudaExtent` 和 `cudaPos` 各 24 字节，`cudaPitchedPtr` 32 字节，
`cudaMemcpy3DParms` 160 字节。`srcPos/srcPtr/dstArray/dstPos/dstPtr/extent/kind` 的起始字节
依次为 8、32、64、72、96、128、152。最后一个字段是 32 位整数，结构对齐后还有 4 字节。
调用 malloc3D 用 out 指针和按值 extent，memset3D 同时按值传两个大结构，memcpy3D 用 ref。
改 FFI 时需要在 Linux x86_64、Linux AArch64 和 macOS AArch64 分别测试参数降级。

- `src/native_abi.rs::is_ffi_type` 判定可传递性。继续复用平台 ABI 分类逻辑，不能将
  LLVM 结构值直接假定为 C 实参的机器布局。`tests/gpu/cuda_volume.c` 同时验证大于
  32 位的尺寸、嵌套字段偏移、最后一个流参数和非零状态返回。
- `VolumeRegion` 要先检验 X 与宽度、Y 与高度、pitch 和逻辑行高，按减法或除法预检，
  避免乘加已溢出后再比较。每层跨度取分配的 `pitch * ysize`。先检查最后一层最后一个
  字节能否寻址，再提交第一层。原始描述符没有真实深度，编译期可用 `AllocId` 旁表补足。
- 验收用 `CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu volume_`。
  未指定头文件时使用独立 C 结构。运行 `csxx gpu run examples/GpuVolume --backend cpu --release`
  核对不同 pitch、部分拷贝、层偏移和每一行 padding，再在两个厂商的设备上复测。

## P0 从 GQA 的实际访问式出发做布局分析

对应实现位于 `src/gpu/tile/attention.rs`、`attention/vector.rs`、`attention/mlir.rs` 和
`libraries/TorchSharp/OnlineAttention.csxx`。参考 [tile-rs 公开设计的多后端 decode 案例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
选取 12 个查询头、2 个 KV 头、每头 128 个通道作为验收形状。这里的 CSharpX 实现独立生成，
没有复用该项目的编译器或性能数据。

```sh
csxx gpu plan examples/TorchDecode --backend ascend-a2
csxx gpu emit examples/TorchDecode --backend nvidia
csxx gpu mlir examples/TorchDecode --backend ascend
csxx gpu run examples/TorchDecode --backend cpu --release
cargo test --test gpu -- online_attention grouped_decode
python3 tools/verify_gpu_rows.py target/debug/csxx
python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin /path/to/llvm/bin
```

### 已实现的形状、访存和归约契约

1. `TileAttention` 的 4 个指针均为 FP32。后续参数依次为 `heads=B*Hq`、
   `groups=Hq/Hkv`、`L`、`S`、`D`、`Dv`、`causal` 和 `scale`。
   `groups>0` 且整除 `heads`。支持 1 到 256 的 D 和 Dv，二者允许不相等。
   先用 64 位算 `nq=heads*L`、`nk=heads/groups*S`，与 `int.MaxValue/max(D,Dv)`
   比较。验证通过后再求以字节为单位的半开区间。输出不能和输入重叠。
   `nq=0` 走空操作，`S=0` 允许 K、V 为空且输出清零。MLIR 另检查 4 个 memref 容量。
2. 第 `r` 行读取 Q 的起点为 `r*D`。设 `h=r/L`，`base=(h/groups)*S`。
   第 j 个 K 和 V 起点分别是 `(base+j)*D`、`(base+j)*Dv`。
   因果掩码用 `j<min(S,r%L+1)` 截断。增量解码的单行查询若要看到整个已有缓存，
   直接传入有效的 K、V 且关闭此掩码。不能把左上角因果掩码误当右下角。
3. 初始最大值为可表示的最小有限 FP32，分母和未归一化的输出向量为 0。
   令 `s=dot(q,k)*scale`，`h=max(m,s)`，`a=exp(m-h)`，`b=exp(s-h)`。
   更新 `o=o*a+v*b`、`l=l*a+b`、`m=h`。末尾只除一次 `o/l`，`l=0` 时为零。
   合并两段时将两段部分和分别乘以相对于新最大值的指数因子。
4. 短序列及多行路径在 NVIDIA 与昇腾 950 的一个 CTA 中放四个独立的 32 线程 warp。每个线程保存
   `lane+32*t` 对应的最多 8 个 Q 分量和 8 个 O 分量。点积用 16、8、4、2、1 的 XOR
   顺序归约。维度尾部只屏蔽读写，warp 内的 shuffle 要全部执行。不同 warp 的循环
   次数可能不同，因此循环内禁止块级同步。`L=1, S>=128, causal=0` 时走
   [按组配对和四路合并](gpu-compiler-next.zh-CN.md#gqa-的-stride分片与合并)。
   A2/A3 每个 AIV 按行或头对跨步。UB 按 32 字节对齐，七段各 256 个 FP32
   存放两行 Q、K/V、乘积、归约临时区和两行 O，另有三段各 8 个 FP32 保存点积、
   标量和指数。合计 7264 字节。现有全流水线屏障保守，替换前须先证实读写依赖。
5. `TryOnlineAttention` 仅在无需梯度、无额外掩码且 `p=0` 时选择融合实现。
   FP16/BF16 转 FP32 后执行，输出再按原精度存储。训练路径用 `GroupQueries` 把
   `[B,Hq,L,D]` 变为 `[B,Hkv,groups,L,D]`，K、V 在分组轴插入长度 1 的维度。
   `BatchedMatmul` 的广播偏移复用同一个矩阵，`SumTo` 汇总共享头上的梯度。
   训练路径仍会存储注意力分数。`tools/verify_torchsharp.py` 用 PyTorch 的 math 后端
   核对因果、GQA、全屏蔽行的输出以及 Q/K/V/掩码梯度。
6. 内存验收用 `DisposeScope` 的上传、下载、设备分配和同步计数。FP32 测例应上传
   `(12+2*2*257)*128*4=532480` 字节，下载 `12*128*4=6144` 字节，只有四次设备分配。
   SIMT 和 AIV 的模型用输入元素读取数断言验证 `heads*L*D + heads*sum(valid_j)*(D+Dv)`。
   这些计数不包含驱动内部行为。实际吞吐、溢出寄存器、流水线和设备的数值误差仍需实测。

### 设备视图的当前实现与编译器布局描述符

参考 [tile-rs 的 KV 缓存和内存规划](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)，
先在库中提供可测量的基线。[DeviceViews.csxx](../libraries/TorchSharp/DeviceViews.csxx)
把活跃的非稠密视图在原设备上打包，复用输入槽。同流、容量足够的槽直接排队覆盖。
若需要增长，先等待最后一次使用。`clone`、不兼容的 `reshape` 和 `to(copy:true)` 则写入独立结果。
`DisposeScope.DevicePacks` 和 `DevicePackBytes` 统计逻辑打包次数及目标字节，单纯
`cudaMemcpyDeviceToDevice` 不计入。当前主机主动读取切片仍可能下载完整的底层分配。

1. 在 `Layout.csxx` 校验视图，跳过长度 1 的轴。单例轴的步长可以超过 32 位。
   从最后一轴开始，当 `outerStep == innerStep * innerSize` 时合并，乘法先升到 64 位。
   连续的两个零步长也能合并。所有有效索引已限制到原始存储的 int 范围。
2. 每次发射给 `Gather16/32` 传最多四个合并后的有效轴，GPU 用三次整除投影逻辑下标。
   额外轴在主机按前缀拆分，输入偏移调用 `Address(first)`，输出偏移为 `first`。
   整数载荷避免普通浮点转换破坏信号 NaN、负零和 BF16 位模式。
3. 非末轴归约将待归约轴移至末轴，其余轴顺序不变。softmax 还需在输出做逆置换。
   [TorchViews](../examples/TorchViews/Program.csxx) 里两个非稠密 KV 输入原先共打包两次，
   现已降至零，仍只回传 1088 字节。`cargo test --test gpu -- scoped_tensors grouped_decode` 还覆盖六维
   转置、步长 2、零步长、过期所有者和全部 65536 种 FP16 与 BF16 原始位模式。

已在 [TileAttentionStrided](../src/gpu/tile/attention/layout.rs) 将地址投影融合到消费端。
在 `TileAttention` 原 12 个实参后追加单批 KV 头数 `kvHeads`，然后依次为 Q、K、V 追加
`offset, batchStride, headStride, rowStride, capacity`。全部是以元素计的非负 int。
指针是原始分配基址，末轴连续，输出为独立稠密分配。`gpu plan` 的 `view_args` 给出固定顺序。

```text
qHeads = kvHeads * groups
batch  = (row / rows) / qHeads
qh     = (row / rows) % qHeads
kh     = qh / groups
qBase  = qOffset + batch*qBatch + qh*qHead + (row%rows)*qRow
kBase  = kOffset + batch*kBatch + kh*kHead
vBase  = vOffset + batch*vBatch + kh*vHead
key[j,c]   = K[kBase + j*kRow + c]
value[j,c] = V[vBase + j*vRow + c]
```

`heads` 包含批次。先验 `groups > 0`、`heads % groups == 0`、`kvHeads > 0` 和
`(heads/groups) % kvHeads == 0`，再计算 `qHeads`。针对非空输入，先检查
`offset + channels <= capacity`，依次加上 batch、head、row 的 `(n-1)*stride`，
每步使用 int64 并和容量比较。三个 32 位乘积一次相加可能溢出 int64。MLIR 再检查
`capacity <= memref.dim(arg,0)`。任一轴不能表示时只打包相应的输入，其余输入保持借用。
`tools/verify_gpu_mlir.py` 和 `tools/verify_gpu_rows.py` 用 NaN 填充间隙，覆盖跨批广播、
行步长、非零偏移和奇数通道。`cargo test --test gpu -- strided_attention` 覆盖非法容量、
负步长、参数错位和别名。后续让高秩强制转置按块读取动态描述符，避免前缀数量等于发射数。

当前普通 `T*` 形参不带分配长度。`Tensor.BorrowDevice` 只接受稠密视图，转置、带间隙的
KV 缓存以及滑动窗口会走打包。建议保留原有裸指针 ABI，同时在 tile IR 增加以下信息。
下列 Rust 结构是建议接口。调用约定仍可逐参数传递，先避免 C++ 和 C# 的结构体对齐差异。

```rust
struct ViewOperand {
    allocation: ValueId,      // 分配的基地址，而非切片后的首元素
    allocation_bytes: ValueId,
    offset_elements: ValueId,
    sizes: Vec<ValueId>,
    strides: Vec<ValueId>,     // 每轴跨过多少元素
    element: ElementType,
    access: Access,            // Read, Write, ReadWrite
    space: AddressSpace,       // Global, Shared, Local, UnifiedBuffer
    guaranteed_alignment: u32,
}
```

- 在 `src/gpu/tile.rs` 完成内建识别以后、目标分派之前构造 ViewOperand。对每个轴
  拒绝负长度。有空轴立即标记无访存。否则用 `checked_mul(size-1,stride)` 求跨度，
  负跨度加到最低地址、正跨度加到最高地址。所有加法都做溢出检查。要求最低元素非负，
  `(highest+1)*element_bytes <= allocation_bytes`。不能用 `numel` 代替视图覆盖区间。
- 原始地址按 `allocation+(offset+Σ index_i*stride_i)*element_bytes` 计算。
  广播只读轴允许零步长。写入轴长度大于 1 且步长为零应拒绝。对其他写视图先按绝对
  步长从小到大排序，逐轴证明步长大于已覆盖的地址跨度。证明失败时打包或明确报错。
  同一分配内的两段视图只有在证明不交叠时才可加 LLVM `noalias`。
- 识别 `stride[-1]=1` 的连续行、`stride[-2]=1` 的转置矩阵以及 batch/head 的零步长。
  先让 SIMT 从投影后的地址加载，再为 UB 实现按行 `DataCopyPad`。若设备描述符的
  跨度字段过小就拆行。加载向量宽度由基地址对齐、offset 字节和非末轴字节步长的
  公因子决定。尾部使用掩码或标量处理，不能读取下一行。
- `src/gpu/tile/mlir.rs` 建议改用 `memref.reinterpret_cast` 表达动态 offset/strides，
  保留基础 memref 的容量断言。在 `Resident.csxx` 单独提供可借用非稠密视图的方法，
  返回同一 `StorageVersion` 的 owner、分配基址、原始元素数量与布局。保留原有
  `BorrowDevice` 的稠密约束以免其他旧调用点读错数据。缓存键包含布局类别、数据类型、
  编译选项和目标能力。动态数值如实际 token 数通常不需要进入代码缓存键。
- 验收至少要包含 `transpose(1,2)`、`narrow(-2,5,257)`、步长为 2 的切片、
  `expand` 的零步长、多批次容量大于有效长度的 KV、靠近边界的 offset、不同视图互相别名、
  非法写广播和空轴。先与显式 `contiguous()` 做数值对照，再要求跨设备往返次数不增加。

## 流、事件与内存序的下沉

实现和回归入口分别是 [Streams.csxx](../runtime/gpu/Streams.csxx)、
[双流示例](../examples/GpuStreams/Program.csxx) 和 [GPU 测试](../tests/gpu.rs)。
手写 CSharpX 现在可以显式排队。编译器自动插事件、推迟销毁和缓存复用仍需实现。

| 操作 | NVIDIA ABI | 昇腾适配与编译器约束 |
|---|---|---|
| `cudaDeviceGetStreamPriorityRange` | 两个 `int*`，顺序为 least、greatest | `aclrtDeviceGetStreamPriorityRange`，先对有符号值做范围检查 |
| `cudaStreamCreateWithPriority` | `void**,uint32_t,int32_t` | 先夹到设备范围，再转 `uint32_t`，传 `aclrtCreateStreamWithConfig(&s,selected,0)`，CUDA 的 bit 0 不可直接当成 CANN 的 FAST_LAUNCH |
| `cudaStreamGetId` | `unsigned long long*` | `aclrtStreamGetId` 输出 `int32_t*`，用局部变量接收后零扩展。流 ID 仅作观测，分配归属另存代际计数 |
| `cudaEventCreateWithFlags` | `void**,uint32_t` | `aclrtCreateEventWithFlag` 的同步事件为 1，需要时间线时合并 8。不能直接透传 CUDA 位。IPC 和外部捕获返回不支持 |
| `cudaMallocAsync/freeAsync` | 大小 `size_t`，流是最后一个参数 | 昇腾先分配，释放前等待指定流，等待失败不释放。CPU 为同步参考。仅 NVIDIA 走原生池 |

实现调度时为每个设备分配赋予 `(context,device,allocation_id,generation)`，切片和别名保留同一键。
对每次提交按程序顺序生成效果，`read`、`write`、`record`、`wait`、`hostObserve`、`free`，
记录 `(stream,epoch)`。同一 kernel 的输入输出若指向同一段，先合并为读写再更新状态。
对未知外部函数，优先使用声明的效果摘要，缺失时保守标记借用外逃。不要给排队的外部调用标注
LLVM `readnone`、`readonly` 或 `speculatable`。

```text
before_read(a,s)    = wait_foreign(s, a.last_writer)
before_write(a,s)   = wait_foreign(s, a.last_writer ∪ a.readers)
after_submit_read   = a.readers[s] := epoch
after_submit_write  = a.last_writer := (s,epoch), a.readers := {}
before_recycle(a,s) = before_write(a,s)
```

只在成功提交之后推进 epoch。每次事件重录都是新版本。不同流入队等待前先证实记录已入队，
否则某些运行时会将未记录事件当成已完成。分支汇合需保留所有可能的生产者或按边插同步。
D2H 调用返回不能直接使目标可读，首次主机使用和释放固定页前须等完成。析构时保留首个错误，
在等待失败时隔离尚可能在用的存储。独立流需要显式依赖，不可假设 CANN 自动提供 CUDA 旧默认流语义。

`CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu -- stream_ ascend_ffi`
覆盖真实头文件声明、超过 32 位的数值、负优先级、错误码、句柄复用与等待失败重试。
实机还应测两流反复读写同一分配、优先级范围、事件重录、驱动不支持内存池和异步提交失败。
对照 [CUDA 12.6](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__STREAM.html)、
[CANN 流](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/06_stream_management.md)、
[CANN 事件](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/07_event_management.md)。

## P0 区分存储类型、计算类型与输出类型

[NumericStorage](../libraries/TorchSharp/NumericStorage.csxx) 和
[DType](../libraries/TorchSharp/DType.csxx) 现已支持 10 个基本类型。主机路径
[NumericOps](../libraries/TorchSharp/NumericOps.csxx) 保留 Int64 与 Float64，
设备按原始 1、2、4、8 字节载荷搬运。整数与 FP64 的完整算术下沉仍待做。
建议按以下顺序加到编译器里。

1. 在 `src/gpu/tile.rs` 给每个 SSA 值带 `storage_ty, compute_ty, result_ty`。
   存储类型只决定寻址和读写位数。算子选择累加类型。最终转换只放在语义要求的节点上。
   例如 `sum(Bool)` 为 i8 载入、与 0 比较、按无符号扩展至 i64 再累加。普通
   `sum(Int32)` 需先符号扩展到 i64。`sum(Int64)` 禁止经 float 或 double。
   整数真除法在除之前转浮点。不要用一个全局 `promoted_type` 替代这三步。
2. 保留零维与正秩信息直到类型决议。相同类别优先有维张量；类别按浮点、整数、布尔排列。
   Byte 与 Int8 的普通提升是 Int16。Half 和 BFloat16 是 Float32。这里用
   [PyTorch 类型规则](https://docs.pytorch.org/docs/2.14/tensor_attributes.html) 并在
   `tools/verify_torchsharp.py` 对全部 100 对类型逐项检查 `promote_types`、`result_type`、`can_cast`。
3. 在 `src/gpu/emit.rs` 和 `src/gpu/emit/body.rs` 的整数计算中区分 CUDA C++ 的有符号溢出
   和 CSharpX 未检查运算的模运算。建议先转同位宽无符号执行加、减、乘，再按位还原。
   LLVM 不要自动加 `nsw/nuw`。单独处理除数为 0、最小负数除以 -1 和移位计数掩码。
   将溢出诊断指向原运算符，禁止为通过编译而缩至 FP32。
4. 主机 ABI 的布尔存储是每元素一字节。载入统一执行 `icmp ne i8 %value, 0`，
   写回 `zext i1 %predicate to i8`。`trunc i8 to i1` 会把 2 当成 false。
   对 `sbyte[]/bool[]`，当前 `PackBytes/UnpackBytes` 做逐元素转换。可参照
   `src/sema/library.rs` 的 `Intrinsic.CopyShortsToPtr` 及对应 FromPtr 分支，
   为有符号字节增加直接拷贝，并对 bool 保留规范化。
5. MLIR 入口的 `memref<?xf32>` 需由指针元素生成。布尔存储用 i8，比较用 i1。
   对 Ascend 不支持的设备 FP64 数学明确选择主机路径或报错。二进制载荷复制仍可走
   `Gather64`。验收 `tests/gpu/TorchNumeric.csxx`，含 `9007199254740993L`、
   Int32 溢出、Float64 相邻值、重叠副本与设备的实际字节数。

### 掩码、窄整数和运算符的边界

- `src/gpu/check.rs::parameter` 已接受 Byte、SByte、Short、UShort 的标量参数和私有辅助函数返回值。
  `src/gpu/emit.rs::widen_integer` 在外部启动函数和生成的 P/Invoke 中都使用 int32，
  进入设备前分别还原 `uint8_t/int8_t/int16_t/uint16_t`。内部函数保留窄类型。
  这样不依赖目标平台对寄存器高位的约定。`cargo test --test gpu -- narrow_integers`
  覆盖 255、-128、-32768、65535 和 `Fill<byte>`。布尔标量按 0/1 规范化，半精度传原始位。
- `Comparison.csxx` 和 `DeviceMasks.csxx` 将比较结果存为一个字节。`where` 的两个值输入
  提升到同一类型后按 1、2、4、8 字节原始载荷选择。反向将未选分支的上游梯度替换为 0，
  不能用 `gradient * mask` 代替，未选分支的 NaN 不能污染结果。`GradNode.AuxiliaryVersion`
  使得反向前的掩码原地改动可以被发现。下一步在 `MapPlan` 增加比较和 select 节点，
  单一消费者的掩码保留为寄存器谓词，跨 kernel 的掩码才写 i8。对昇腾 AIV 的位压缩
  比较结果需按 CANN API 显式展开或保留在同一个融合块内。
- `python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --device CUDA --scoped --group comparison_masks`
  在同一套输入上核对精确整数、浮点、双分支梯度与布尔掩码。用 `--group typed_numbers`
  复查 100 对类型的提升规则。移除 `--group` 会执行全部组。

### 从行索引到设备 gather 和反向 scatter

`libraries/TorchSharp/Gather.csxx` 把 `index_select(x,0,ids)` 表示成 `(starts[],width)`。
例如 `x[3,2]`、`ids=[2,1,2]` 对应 `starts=[4,2,4]`、`width=2`。沿其他轴选择时
把之前的维度折入行号。`gather` 的非选择轴只能缩小前缀，`take_along_dim` 才广播。
`AdvancedIndex.csxx` 的多个张量下标先广播，再保留尾部整个通道块。布尔掩码占据
的维度必须完全一致。所有块先检查 `0 <= start <= count-width`，再允许第一次写入。

- 目前 `DeviceIndex.csxx` 上传 int32 偏移表，`Kernels.Index8/16/32/64` 按存储字宽搬运。
  如果索引由上一个内核产生，这会引入回读同步。下一步建议在 `src/gpu/tile.rs`
  增加 `GatherPlan { axis, outer, extent, inner, index_kind, negative_mode }`。
  直接读取 int32/int64，负数只在 `take` 或高级索引中加一次 extent，先在 int64 判界
  再缩窄。错误的 lane 不发起访问，用 `atomicMin` 记录首个错误的逻辑位置。
  `scope.Synchronize` 和下载前统一检查状态。严格同步报错的 API 仍需等待校验。
- 按 `row=linear/inner` 和 `col=linear%inner` 分组。连续通道可由一个 warp 或一块
  AIV 搬运。只有基址、通道字节宽和源步长都整除 16 才能发出 128 位向量访问。
  多轴广播的零步长不能参与连续合并。空索引和空通道跳过 launch。
- `Scatter.csxx::GroupWrites` 按目标块编号做稳定计数排序。以
  `starts=[4,2,4]`、`width=2`、`elements=6` 为例，输出
  `runs=[4,4,5,7,2,0,4]`。前四项是每段的始末位置，后三项是源元素偏移。
  `Kernels.AddBlocks` 由一个线程负责一个目标元素，从 `runs[row]` 读到
  `runs[row+1]`，只读源和原值，最终写一次。不需要用非原子的读改写竞争同一地址。
  `Write8/16/32/64` 只读每段最后一个位置。`BlockGradient` 从零累加并按源块
  的频次做除法，跳过除数为零的 padding。FP16/BF16 的反向累加先升到 FP32。
  内存开销是 `4*(目标块数+1+源块数)` 字节。连续特征轴越宽，分组越划算。
- `index_add` 正向参考 [PyTorch 2.14 的 CPU 分派](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/TensorAdvancedIndexing.cpp#L1092-L1165)。
  在首尾轴且 rank>1、索引为 Int64、alpha=1 时走升精度的 `scatter_add`，其余路径
  每次更新后舍入。用 `2048,1,-2048` 和 `256,1,-256` 检查 FP16 与 BF16。
  非单位系数先转到存储类型相乘，部分 SIMD 实现使用融合乘加，不能承诺逐位一致。
- 下一步把 host 计数排序替换成设备直方图、分块前缀和、稳定分配。不同块先按输入
  顺序分配不重叠区间，再由块内 ballot 和 popcount 算局部排名。只对无重复证明的
  `index_copy` 省去分组。测试 `[2,1,2]` 的第一和第三项都必须贡献给第 2 行，
  用 `1e20,-1e20,1` 检测乱序。运行 `cargo test --test torchsharp scatter_index`
  和 PyTorch 校验的 `--group scatter_updates --group embeddings`。
- `cargo test --test torchsharp index_selection` 检查索引原地修改、错误前无部分写入和
  大整数。`tools/verify_torchsharp.py` 的 `--group indexed` 比较非连续输入、标量布尔、
  重复索引、广播、空轴和所有已支持的存储类型，含 30 个张量、766 个数值。

## P0 解码时直接读线性层权重

[tile-rs 的解码分析](https://yijunyu.github.io/ascend-rs-docs/zh/print.html) 把单词元投影与
大矩阵乘分开测。对应的复现用例是 `examples/GpuMatmul` 的 `MatmulT` 和
`tests/gpu.rs` 中连续两次 `linear([1,1536],[33,1536])`。将权重提前放入 scope，
CSharpX 层的验收条件是上传两次（输入、权重各一次），共四个设备分配，零次
`DevicePacks`，得到输出后首次读取之前零下载。这些计数不含厂商内部的临时存储。

1. `libraries/TorchSharp/Device.csxx::Run` 在 `DisposeScope.Input` 前判断
   `B.stride(-2)==1 && B.stride(-1)==K`，且撤销最后两个轴的转置后整个物理视图
   连续。仅传物理视图给设备，保留 Autograd 图中的逻辑 `B`。沿用原矩阵的
   批次偏移和起始偏移。带行间空洞或广播的视图仍走显式打包。
2. `src/gpu/check.rs` 增加 `TileMatmulT` 的三种重载，`src/gpu/tile/matrix.rs`
   把方向写入 `MatrixPlan.right_transposed`。MLIR 的 B 地址改成 `j*K+p`。
   单行时二维 CTA 仍是 16×16。先展平 `tid=y*16+x`，再算 `warp=tid/32`。
   每个 warp 读一行权重，`p=lane+32*t`，末尾不足 32 的参与者以 0 参与归约。
   只允许 lane 0 写回。此分支无需 CTA 级屏障，网格沿输出通道按每块 8 个步进。
3. 多行时 `q%16` 对应 K，`q/16` 对应 N。SIMT 的右边共享区行距 34 个 float，
   两个半 warp 的 16 个连续 K 分别写入奇、偶 bank。每块共享内存 4,224 字节。
   SM80+ 的 16 位 MMA 直接写入 `[N,K]` 共享区，仍为 18 个 16 位元素一行。
   分支数值验收用 `tools/verify_gpu_rows.py` 统计两边读取次数、检查尾部和哨兵，
   再用 `tools/verify_gpu_mlir.py` 验证每种布局与类型各 14 组形状。
4. `runtime/gpu/AscendMm.csxx::Matrix` 的 48 字节描述区依次写逻辑形状、步长、
   存储形状，每组两个 int64。右矩阵参数依次为 `[K,N]`、`[1,K]`、`[N,K]`，
   与 [CANN 的转置描述示例](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/910/API/aolapi/operatorlist_00019.html)
   一致。mock 会用传入的两个步长执行乘法。还需真机记录 `aclnnMmGetWorkspaceSize`、
   `aclnnMm` 和等待时间，确认具体算子、芯片与 dtype 的内部重排开销。
5. 后续可以在 `MatrixPlan` 加 `single_row_strategy`，基于 K、N、设备型号和权重对齐
   生成候选版本。对比每 warp 一个输出、同一 warp 计算多个输出复用 x、多个 warp
   协作一个长 K。分别测 `K=128/1536/8960`，`N=1/128/1536/151936`，先对照 FP32
   参考，再测预热后 p50、p95、读取带宽、寄存器与溢出。没有设备数据时保持当前策略。

## P0 合并归一化的规约和逐元素部分

`src/gpu/tile/norm.rs` 把 `TileRmsNorm`、`TileLayerNorm` 和 `TileAddRmsNorm`
降为同一种 `NormPlan`。`buffers` 按 ABI 顺序记录指针，最后三个参数固定为
`int rows, int width, float eps`。普通形式有无权重两种，LayerNorm 还支持权重加偏置。
残差形式的五个缓冲依次为 `x,residual,weight,sum,y`。只读缓冲可以共用。先检查
`rows <= int.MaxValue / width` 和各字节区间终点，再检查两个输出分别与前面所有
区间无重叠。零行直接返回，非零行要求正宽度。

同一个计划也接受 `TileRowVarMean`、`TileRowStdMean`。在 `NormPlan::recognize`
中要求 `(float* x, float* stat, float* avg, int rows, int width, int correction)`
逐项原序传递，`stat` 和 `avg` 各写 `rows` 个元素。调度器先拒绝超出 0、1 的
`correction`，即使行数为零也检查。单元素样本保留原均值并输出 NaN 方差。
编译器改动可按以下顺序验收。

1. SIMT 的 lane 0 取首元素 `p`。单 warp 通过 shuffle 广播，多 warp 用
   `work[8]` 和屏障广播，前 8 个槽留给分组求和。先算 `d=sum(x-p)/width`，
   再算 `v=sum(((x-p)-d)²)/(width-correction)`。最后写 `p+d` 和 `v` 或
   `sqrt(v)`。保留移位后的值到第二次归约，避免 FP32 均值舍入造成二次误差。
2. A2/A3 在 UB 内以 `Adds` 做两次平移，`Mul` 和 `ReduceSum` 计算离差平方和，
   两次 `DataCopyPad` 各写四字节。最大暂存 32,800 字节。宽度超过 2,048 时重读
   输入，SIMT 和 AIV 均不生成全尺寸平方张量。主机用 double Welford 独立验证。
3. 修改后跑 `cargo test --test gpu -- moments_validate row_tiles`、
   `tools/verify_gpu_rows.py target/debug/csxx --moments-only` 和
   `tools/verify_gpu_mlir.py`。模型检查大偏置、常数、尾块、越界和两种自由度。
   模型不能证明设备上的舍入模式、DMA 合法性或实际带宽。

- `NormPlan::simt` 调用 `rows.rs::RowPlan::reduce` 完成 warp 内与跨 warp 的归约。
  `row=blockIdx.x+t*gridDim.x`，`j=lane+h*blockDim.x`。宽度不超过 2,048 时
  每线程保留至多 8 个值，归约之后直接从缓存应用 scale、weight、bias。
  LayerNorm 先求均值，再累加平方偏差，避免用两个大数相减计算方差。
  长行时重新读取输入。残差形式先写出逐项和，长行只读回该和。所有线程都执行
  shuffle 和块级屏障，只有读写判断 `j<width`。
- `norm/vector.rs` 的四段 UB 从字节 0、8192、16384、24576 开始，最后 32 字节
  保存标量。`aux` 先保留残差输入或居中结果，乘完逆标准差后才改为读取权重。
  区间使用 `valid=min(width-pos,2048)` 的有效长度，不能对整块尾部做 ReduceSum。
  先在所有分片求同一个统计量，最后一轮才允许写归一化结果。
- `DeviceNorm.csxx` 仅对不需要反向图的调用融合。带梯度时用可求导的普通运算。
  `add_rms_norm` 返回的 sum 如果也参与损失，梯度必须加上这条直连边。
  `tools/verify_torchsharp.py --group feature_norms` 同时核对这条边、权重梯度和低精度。
  MLIR 与三种执行模型的 `verify_norms` 检查 1、1536、2048、2049、4113 等宽度，
  包括前导全零行、末尾保护区和 GM 读取次数。
- 下一步建议给 `NormPlan` 增加 `input_dtype, weight_dtype, output_dtype`。FP16/BF16
  的 DMA 按两字节计数，载入后扩展至 FP32，统计量与仿射运算完成后只舍入一次。
  反向先实现单行输入梯度。令 `r=1/sqrt(mean(u*u)+eps)`、`z=u*r`、
  `v=dy*weight`。RMSNorm 的 `dx=r*(v-z*mean(v*z))`，LayerNorm 再减去
  `r*mean(v)`。第二个 kernel 按列归约 `dweight=sum_rows(dy*z)` 与
  `dbias=sum_rows(dy)`，和前一个 kernel 使用同一个 stream。对同一源既作为 x
  又作为 residual 的情况，DAG 必须累加两条输入边。先检查含重复引用的小形状
  中心差分，再测 1×1536 和 128×4096 的流量、寄存器及闭包内存峰值。

### Embedding 需要保留的语义

`EmbeddingLookup` 一次读取整行。`input=[3,1,1,0,1,3]`、`padding_idx=-1`、
`weight.shape=[4,D]` 和 `scale_grad_by_freq=true` 的梯度除数依次为
`[0,3,3,1,3,0]`。0 表示跳过写回。冻结表不建立节点。预训练表的 padding 行允许
非零值，不能在前向直接把结果强制清零。`max_norm` 先校验所有下标，再对每个
被引用的行原地重标定一次。不能在同一张表的两个 lookup 之间无条件消除该操作。
反向只读取偏移和缩放因子，所以下一次重标定不会使之前的 lookup 失效，修改下标仍会报错。

设备优化可复用上面的 `GatherPlan`，原始 id 已是 int32 时直接计算 `id*D+lane`，
先验证再做乘法。若输入来自 CPU 且权重在设备，保留一次块偏移上传即可。批量较小、
词表很大时，频率表只按出现过的 token 建立。未实现的稀疏梯度需要独立的
`indices[nnz]` 和 `values[nnz,D]`，并让优化器区分重复 id 合并之前与之后的状态。
验收用 `--group embeddings`，另测第二次 forward 重标定后对两个结果同时 backward。

## P0 自定义模型的字段登记

TorchSharp 的 [RegisterComponents](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/Module.cs)
需要查找实例里的子模块和参数。实验分支提供 `[CSharpX.VisitFields("Collect")]` 这个
编译期扩展。库的调用者照常写字段和 `RegisterComponents()`，无需维护字段名列表。

```csharp
class Base {
    [CSharpX.VisitFields("Collect")]
    protected virtual void Visit() {}
    protected void Collect(string name, Base child) { /* 处理子层 */ }
}
class Derived : Base {
    private Base proj = new Base();
    // 编译器在这里生成下面的方法
    // protected override void Visit() { base.Visit(); Collect("proj", this.proj); }
}
```

- `src/parser/declarations.rs::method` 仅接受全限定名和一个回调字符串。
  `ast::Method.visit_fields` 跟随 AST 序列化和实例化。设备函数不允许这个标记。
- `src/sema/hierarchy.rs::Contracts::collect` 在已建好父类链、尚未合并字段布局时
  调用 `src/sema/field_visitor.rs::synthesize`。这时 `Holder<T>.item` 已有具体类型，
  可用 `Contracts::derives` 比较回调第二个参数。只收集声明为类类型的非静态字段，
  排除属性、常量和数组。字段的实际值允许 null，由回调决定如何处理。
- 方法必须为无参、无返回值且方法体为空的 virtual 声明。回调是可访问的实例方法
  `void Collect(string, T)`，可按 T 重载。含匹配字段的派生类先调用基类再访问自身
  字段。无新增字段时直接继承。不要遍历合并后的 payload，否则会重复登记祖先字段。
  禁止在子类中隐藏回调或替换生成的访问方法。用户自定义注册逻辑放在普通包装方法中。
- 最终 AST 只包含 `Base`、`This`、`Member`、字符串和普通 `Invoke`，沿用原有访问控制、
  虚派发与增量缓存。`cargo test --test field_visitor` 验证三层继承、私有字段、
  形参特化、partial 类、回调重载、只改字段名的增量构建和非法声明。

`tests/gpu/TorchModule.csxx` 是跨层回归。字段的声明类型为 `Parameter` 时注册为参数，
普通 `Tensor` 需显式调用 `register_buffer`。`named_parameters` 按引用去重，不能调用用户
重载的 `Tensor.operator==`。`state_dict` 必须保留所有名字，所以共享一组权重的两个
子层需要两个键。`load_state_dict` 在 `no_grad()` 下写回原张量，保留优化器引用。
`foreach (var (name, value) in model.named_parameters())` 使用普通类的
`Deconstruct(out string, out Tensor)`，当前集合返回数组。继续兼容签名时优先补
`IEnumerable<(string name, Parameter parameter)>`、`IList<string>` 和元组值类型，
验证嵌套泛型的 GC 根、枚举器释放、具名访问、`Item2` 与解构结果引用同一参数。

### 空容器和 params 重载

`nn.Sequential()` 与 `nn.Sequential(params Module<Tensor,Tensor>[] modules)` 可以同名。
在 `src/sema/overloads.rs::match_names_ext` 按两种形式建立候选。普通形式要求传入数组
（包括显式空引用），展开形式允许末尾有零个元素，这时才生成非 null 的空数组。
比较参数类型相同的候选，普通形式优先于展开形式。两个展开形式相同时优先选择声明
形参更多的那个。此规则同时用于构造函数、方法、泛型方法和索引器。用
`python3 tools/verify_compat.py --compiler target/debug/csxx --prefix params_omitted`
核对 Roslyn Debug、Release 和本地实现，包含无参重载、空数组、null 和多余元素。

## P0 把选词写成带索引的有序归约

对应 [tile-rs 解码章节](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
中的 argmax_greedy。CSharpX 的 `TileRowArgMax`、`TileRowArgMin` 使用
`(float* x, long* y, int rows, int columns)`，`torch.Tensor.argmax` 结果直接为 Int64。
不能把索引编码成 float，超过 2²⁴ 后会丢位。现有限制为单个输入元素数 ≤ 2³¹−1。

1. `src/gpu/check.rs` 声明签名，`src/gpu/tile/rows.rs::recognize` 保留
   `index_dtype`。编译期验实参来自同位置的形参，启动时验证空行、列数和元素数乘积。
2. `src/gpu/tile/rows/indices.rs` 按同一比较器归并 `(float value, int index)`。
   空 lane 用 −1，合法索引优先于空 lane。NaN 优先于数字。两个 NaN、相等的数
   或异号零均选较小索引。每个 lane 先归约间隔为 blockDim.x 的列，再对值和索引
   分别做一次相同掩码的 shuffle，最后才判断是否更新。不要把 shuffle 放进短路表达式。
3. 一个 warp 归约不需要块屏障。多个 warp 写入 `values[8]`、`indices[8]` 后全块
   同步，读取后再次同步，防止 grid-stride 下一行重用同一块共享内存。昇腾 A2/A3
   当前按行分配 AIV，1024 个 FP32 分块搬入 UB，逐个读取有效部分，另留 32 字节
   写回一个 8 字节索引。单行大词表的并行度受限。
4. `src/gpu/tile/mlir.rs` 将 `long*` 映射为 `memref<?xi64>`。
   `rows/mlir.rs` 用 `scf.for iter_args(%best, %at)` 做顺序参照，`cmpf uno`
   只允许第一个 NaN 覆盖已有数字，最终减去行基址再做 `index_castui`。
5. 下一步适合为 `rows ≤ 4 && columns > 16384` 试验两阶段计划。先把列划为若干
   段，按 `(row, part)` 写 `float[rows,parts]` 和 `int[rows,parts]`，每段保存原列号。
   同一 stream 再按行用同一比较器归并，scratch 在第二个 kernel 完成后释放。
   在真实 151936 列词表上测不同 part 数的提交开销和 p50/p95，按硬件选择阈值。
   该阈值是实验起点。不要把仅在模拟器上测出的时间写入调度规则。

`tools/verify_gpu_rows.py`、`tools/verify_gpu_mlir.py` 测 17 个宽度，包括 31/32/33、
1023/1024/1025、151936，覆盖重复最大值、全无穷、NaN、正负零、尾部哨兵。
`tests/gpu/TorchExtrema.csxx` 检查返回 token 前无下载、读取一个 token 只下载 8 字节。

## P0 旋转位置编码和 KV 缓存

`src/gpu/tile/rotary.rs` 是一条保留通道配对关系的 Tile 指令，输入形状按
`[rows / seq, seq, width]` 展平。把宽度的一半记为 `h`。对逻辑 pair 编号 `i`，
左列地址为 `i + (i / h) * h`，右列再加 `h`，查表地址为 `i % (seq * h)`。
后者复用 batch 和 head 的余弦正弦表。绝对位置偏移在调用端对表做 narrow，
不要下沉为每线程计算三角函数。`src/gpu/tile/rotary.mlir` 是可执行的参照循环。
入口先验证非空时 `rows % seq == 0`、宽度为正偶数和乘积上界。

- SIMT 每个 lane 先取 a、b、c、s，写 `a*c - b*s` 与 `a*s + b*c`。
  编译器只有在地址完全一致或不重叠时才可采用这种并行顺序。主机启动器比较字节
  区间并检测指针回绕。向量 AIV 用 7 个 1024 元素槽，共 28672 字节，分块读取两半
  和两张表，复用两个乘积槽和一个结果槽。尾块只传输 valid 个元素。
- `libraries/TorchSharp/KVCache.csxx` 用 `pitch = capacity * D * sizeof(T)`，
  从 `base + oldLength * D * sizeof(T)` 开始，每个 head 追加 `newLength * D * sizeof(T)`
  个字节。value 可能有独立的 Dv。复制前同时验证两个源和两个目标，拒绝交叉别名。
  复用原始 `StorageVersion`，更新版本并置 Pending，两个提交都成功才发布新长度。
  `DeviceViews.csxx::BorrowAttention` 用原有 pitch 访问前缀，禁止把 head 间距缩到
  当前长度。`tests/gpu/TorchKV.csxx` 验证追加后的 attention 无主机回读、无 gather、
  无显式 stream 等待，`tools/verify_torchsharp.py --group cache_attention` 对照多批次的
  3、1、2、5 token 追加与缓存复用。
- 下一项编译器优化可把 K 的旋转输出直接写入缓存。给计划增加 `dstOrigin`、
  `dstHeadStride` 与 `dstElements`，在主机端用 checked 64 位计算
  `dstOrigin + (heads - 1) * dstHeadStride + seq * width <= dstElements`。
  要求 `dstHeadStride >= seq * width`，非连续目的地址禁止与输入重叠。这样可以减少
  一个 K 临时分配和一次二维拷贝。配套测例要包含两个 batch、头间空洞、最后一个
  合法 token 和越过容量一位的拒绝路径。

## P0 跨内核传递受约束的索引

直观写法 `token = logits.argmax(-1); embedding(token, table)` 会在边界检查时调用
`RequireIndices → EnsureHost`。单个 token 也会强制等待整条流。实验分支在
`Extrema.csxx::ExtremeIndex` 的设备结果上记录 `StorageVersion.IndexLimit = width`。
它表示每个元素一定属于左闭右开区间 `[0,width)`。`DeviceIndex.csxx::TryTokenGather`
只在同一有效上下文、驻留 Int64 输入、推理、无权重归一化、`width <= rows` 且
元素数与形状吻合时直读索引。`Token16/32/64` 按原存储位宽复制。训练仍要保存反向
散射表。`Changed()` 在同一 storage 上清掉证明，任何别名写入都要走该入口。

编译器进一步做跨调用优化时，建议给 SSA 值附加以下事实。证明依赖 storage 版本，
不能按变量名或 shape 单独缓存。

```rust
struct IndexRange {
    storage: StorageId,
    version: VersionId,
    exclusive_upper: ValueId,
    producer_stream: StreamId,
}
```

`reshape`、`detach` 和只取子集的切片可以保留区间。原地写、未知外部调用、
可写指针逃逸、跨流缺少事件依赖要使证明失效。控制流汇合只保留双方都能证明的
上界，必要时取两者最大值。见 `tests/gpu/TorchExtrema.csxx` 的缩小词表和别名改写路径。

`examples/TorchTransformer` 把一次 QKV 投影拆为三个连续视图，用
`silu_projection(normalized,gateUp.weight)` 在同一内核完成两路投影及 SwiGLU，
省去 `[1, 2*8960]` FP32 中间张量。见 [门控投影的优化条件](gpu-compiler-next.zh-CN.md#单步门控投影)。
`tools/verify_gpu_decode.py` 用独立 PyTorch 算子验证四个 token 及 1028 个
logits。`--wide` 的 D、头数、KV 头数、单头维度、中间维度为 1536、12、2、128、8960。
词表固定 257，权重是可复现的测试数据。设备模拟下初始化完成后只再上传 4 字节的
首个行偏移，四步之间不回读，最终只读 8 字节的 Int64。上述统计只覆盖作用域内显式传输。

## P0 可复现的原生聚合 ABI 验证

`tools/verify_cuda_layout.py` 在两个独立进程里计算结果。C 端用 `_Alignof`、
`offsetof` 与 `sizeof`。CSharpX 端用 `sizeof(T)`、首部插入一个 byte 的
`Align<T>` 等价具体结构、字段地址差。定长数组对比首元素偏移并核对全长。
CUDA 12.6 的 64 位测试覆盖 9 个结构、130 个字段和 219 个常量。`cudaDeviceProp`
共 1032 字节，`uuid` 在 256，`maxThreadsPerBlock` 在 320，`maxGridSize` 在 336。
`cudaMemcpy3DPeerParms` 共 168 字节，两个设备号都在对应指针之后，不能挪到尾部。
校验命令见 [GPU 指南](gpu.md#write-a-kernel)。有 C 头文件就可以做这一步。

下一步建议把对布局的检查接入编译器本身。实现时先拆开「值的内存布局」与
「参数在目标调用约定下如何传递」。CUDA 里大型属性结构由指针传递，三维 extent
也会按值传递。只核对栈槽总长会漏过由寄存器分类带来的错误。

1. 在 `src/native_abi.rs` 给每个具体声明缓存 `Layout { size, align, offsets, abi_class }`。
   key 包含目标 triple、指针宽度、pack、显式布局、枚举底层类型、内联数组长度和
   全部闭合类型参数。用 checked 的 `align_up` 与 `count * stride`，最后再做
   tail padding。字段按源声明顺序保存，不能按名称排序。相互嵌套的值类型要检测环。
2. 在 LLVM 生成前验证 `byval`、`sret`、指针和直接标量参数。对隐式返回地址标志、
   小整数/布尔扩展、过度对齐的槽各写一个 C 配对测试。Linux AArch64、Linux x64
   和 arm64 macOS 需要独立基准。当前可以参考 `tests/gpu/cuda_devices.c` 与
   `tests/gpu/cuda_volume.c`，用超过 4 GiB 的哨兵、不同源目标序号及非空 stream
   检查参数次序和截断。头文件布局通过不代表已完成设备执行。
3. `cudaGetDeviceProperties` 请求 v2 符号。将来如果支持另一代 CUDART，先检查
   符号与头文件版本对应关系，再选结构描述，旧结构不能直接交给未知大小的新入口。
   昇腾按 [CANN 9.2 枚举](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/25-02_Enumerations.md)
   的属性编号读取 64 位值，窄化时检查符号和高位。主机 NUMA 节点编号没有纳入
   该版本的映射。A2/A3 对 warp 属性返回 801，不能用模拟器的 32 作为真机能力。
4. 对跨卡复制，把 `(srcDevice, dstDevice, srcPtr, dstPtr, stream)` 保留到调度层。
   不能依据反方向已启用来消除源方向的权限查询。未来缓存权限时要把上下文版本号
   放入 key，处理 disable、reset、外部 FFI 和多线程失效。任一设备的流完成之前
   不允许内存规划器回收源或目的分配。

## P0 属性虚调用和赋值表达式

为使 `System.IO.BinaryReader.BaseStream` 和模型自定义属性按声明类型工作，
实验分支在 `src/parser/declarations.rs::computed_property` 为每个访问器保留
`Dispatch`。目前支持具名类属性的显式 getter、setter、abstract 声明与
sealed override。普通自动属性仍走原先的字段布局。索引器独立绑定。

- `src/sema/hierarchy.rs::accessor_dispatch` 从当前静态类型找到的访问器回溯声明。
  `Middle x = new Leaf(); x.Amount` 不能直接调用 Middle 的 override。
  根据同一签名查到祖先的虚调用槽，再由实际类型分派。只有语法上的 `base.Amount`
  直接调用父类实现。接口转换、向上转型的 this 和 base 不可仅依据 HIR 中的
  `AsInterface` 区分，解析后把 `A::Base` 的标志一路带到访问器选择。
- `src/sema.rs::try_property_setter` 在赋值右值之前保存接收对象。普通赋值只需
  执行 setter。`src/sema/indexers.rs::store_accessor` 统一处理复合赋值、前后缀
  自增减和引用类型的 `??=`。接收对象、下标、旧值、右值均只求值一次，后缀返回
  旧值。结构体通过已保存的左值地址写回。虚调用包装函数的编号有可能超过源码
  声明表长度，检查索引器时必须用 `definitions.get(id)`。
- 回归对照 `tests/compatibility/match/virtual_accessors.csxx` 中的三层继承、
  静态属性、结构体、受保护 setter 和调用顺序。`tests/objects.rs` 还验证
  抽象基类访问、缺少实现、重写返回类型不一致和封闭重写。

## P0 二进制流与权重数据

`src/stdlib.rs::append` 只在出现 `System.IO.BinaryReader` 或 `BinaryWriter` 时添加
`stdlib/BinaryIO.csxx`，同时启用 Stream、Encoding、BitConverter 和 BinaryPrimitives。
原生程序没有 .NET 运行时依赖。`Stream.ReadExactly` 必须处理一次读取只返回部分
数据的情况。只有在还需要数据且 `Read` 返回 0 时才抛 `EndOfStreamException`。

- `Read7BitEncodedInt` 单独限制第 5 字节为 0 到 15，`Int64` 的第 10 字节为
  0 或 1，保留二进制补码中的负值。TorchSharp 的形状和计数另需拒绝负数。
- 字符串前缀是实际 UTF-8 字节数。读取前对能 seek 的流核对剩余长度，不能 seek
  的流按块增长，避免依据错误文件头直接申请巨额内存。现有 Encoding 只实现 UTF-8。
  读写器的 `leaveOpen` 决定是否关闭底层流。复用固定宽度缓冲区，浮点值通过
  `BitConverter` 直接转位型，避免改变 NaN payload 和负零。
- `tests/compatibility/match/binary_io.csxx` 用 .NET 10 对照逐字节十六进制、
  多字节字符串和截断输入。`tests/streams.rs` 另有一个每次只返回单字节的流，
  并在 GC 压力模式下验证超大声明长度、提前 EOF 与文件句柄所有权。

### 原始字节复制和大于 2 GiB 的偏移

`stdlib/Buffer.csxx` 依靠数组类型推断。标准 `Buffer.BlockCopy`、`GetByte`、
`SetByte` 和 `ByteLength` 覆盖一维及二维原始类型数组。`BlockCopy64` 是本分支给
大张量分块读写的扩展。源和目标偏移是有符号 64 位字节数，每次长度仍为 int，
同时支持 Half 和 BFloat16。普通五参数 `BlockCopy` 的 int 偏移重载仍按 .NET 的
原始类型范围检查，不允许用它复制 Half 或任意结构体。

1. `src/sema/library.rs::buffer_array` 在泛型实参替换后检查实际元素类型，枚举、
   原生整数和浮点数可识别。`unmanaged` 不等同于原始标量。以常量传递检查结果，
   非法数组抛 ArgumentException，绝不能允许对包含引用的数组执行原始写入。
2. `runtime/csxx.c::primitive_bytes` 再核对 layout 与 stride，先解析任务代理到
   实际存储，再检查字节池所有权。字节数按 `(int64_t)length * stride` 算。
   禁止负数。用 `offset > capacity - count` 排除加法溢出。所有检查在第一次
   写入之前执行。`move_storage` 对普通数组使用 memmove，对共享数组取原子字节，
   同一真实数组向后重叠时反向复制。整个区间不保证事务原子性。
3. `src/llvm/library.rs` 和 `src/llvm/gc.rs` 同时标记可能抛出异常的调用，
   `src/sema/freestanding.rs` 在无托管数组运行时的配置中拒绝它。`shared.rs`
   读取 bool 元素时先载入 i8 再比较是否非零。`SetByte(..., 2)` 后读布尔值得到
   true，`GetByte` 仍应返回 2。直接 `trunc i8 2 to i1` 会得到错误的 false。
4. 测试 `buffer_blit` 对照 Roslyn。`tests/streams.rs` 另测 64 位溢出拒绝、
   原样往返的低精度位型，以及已归还池的两个方向。大偏移的负例不分配大数组。

## P0 泛型扩展方法保留派生模块类型

原始失败点是 `this T module` 的 `CSXX1002`。最小验收可以从 `generic_extension` 探针开始。
下面的变量必须保留 `Linear` 类型。`model` 的副作用只能出现一次，即使显式泛型、可选形参和命名实参同时存在。

```csharp
using TorchSharp;
using static TorchSharp.torch;
var model = nn.Linear(16, 32);
TorchSharp.Modules.Linear same = model.to(CUDA, float16, non_blocking: true).cpu();
```

实验分支的实现顺序如下。

1. `src/ast.rs` 给 `Method` 增加带 `serde(default)` 的 `extension`。保留静态函数签名和第零个形参，
   无需给接收类合成实例方法。`src/parser/declarations.rs` 在 `method_parameters_inner` 检查首参的
   `this`，在外层检查声明属于顶层非泛型静态类，拒绝可选、重复、非首位、接口和构造器接收者。
2. `src/namespaces.rs` 在限定类名之后将方法名映射到声明类。`Resolver::extension_groups` 对每层
   命名空间分别收集本层声明和本层导入的候选。`using static` 支持 `obj.F()`，禁止裸调 `F(obj)`。
   `using` 引入的多个类只能作为同一组参与重载。`Type.F(obj)` 走原有静态路径。
3. `src/functional/expressions.rs` 的 `call` 用 `default(接收者类型)` 临时补齐第零实参，给
   `model.Apply(m => m.Kind())` 中的 `m` 推断具体类型。恢复原调用后再进行实际语义绑定。
   `src/sema/extensions.rs` 先尝试实例方法，再按组尝试扩展。失败分支新增的局部、`out`、
   栈空间预算不得泄漏。遇到歧义或 `generics::Required` 必须停在本组，等待特化后重新绑定。
4. `src/sema/overloads.rs` 在候选阶段过滤同名普通静态方法，把已经求值的 HIR 接收者放进
   `Argument::Scalar`，沿用类型推断、约束、`params`、命名实参、默认值和参数重排。
   第零实参只接受恒等或受支持的隐式引用转换。普通调用的 `int -> long` 扩宽不能让 `this long` 匹配 `int`。

回归使用 `cargo test --test objects -- extension` 和 `python3 tools/verify_compat.py --prefix extension`。
`tests/compatibility/match/extension.csxx` 与 Roslyn 比较 15 项输出，另有 13 条反例。
扩展方法也支持 `this ref T` 与 `this in T`，详见[编译器实现清单](gpu-compiler-next.zh-CN.md)
的 P1.5。要优化大量嵌套调用，先记录每个调用点的候选组数、绑定次数、克隆的局部数量，
再把 `Checker::clone` 换成按局部表、作用域、逃逸分析和栈空间预算分别回滚的事务。

## P0 继承层级中的运算符

`Parameter : Tensor` 最初在 `p * p` 报 `CSXX2007`。`src/sema/overloads.rs` 的
`operator_candidate` 原来仅搜索左右操作数的静态声明类。对每个操作数分别遍历
`self.contracts.chain(owner)`，把首个有可用声明的层级加入候选集。按函数 ID 去重。
另一个操作数已经加入过该声明时仍然要停止向上搜索。接着执行原有的转换排序。
例如 `Parameter * double` 可用时，`Parameter * 3` 不能因基类有 `Tensor * int` 而选择基类。
派生类仅声明了其他不匹配的运算符时应继续向上。测试 `inherited_operators` 覆盖一元、二元、
不同派生深度和左右求值次数。这个改动对任何继承用户运算符的类型都适用。

## P0 避免每次发现一个泛型特化就重查全部 TorchSharp

在 `2a34ac4` 的 `examples/TorchTransformer` 上，`csxx check` 为闭合方法和未使用模板的约束验证
共进入 16 轮语义检查。`Required` 会中断当前函数体，触发下一轮。旧路径在每轮中逐个重新绑定
已经成功的函数，连没有缓存项的冷构建也对每个函数体做克隆、位置归一化和序列化。

实验分支的实测如下。基线编译器来自 `df89c5f`，候选包含本节的特化调度和按需指纹。
两者均使用 `cargo build --release --locked`，检查同一份源文件。表内是 Apple Silicon 本机进程墙钟
中位数，单位毫秒。普通检查交错执行 5 次，GPU 检查交错执行 3 次。GPU 目标只生成和校验设备源码。

| 命令 | 冷检查前后 | 只改一行后前后 | 编辑后复用函数体 |
|---|---:|---:|---:|
| `check` | 950 → 444 | 829 → 334 | 2257 / 2258 |
| `gpu check --backend nvidia` | 1203 → 560 | 1057 → 448 | 2870 / 2871 |
| `gpu check --backend ascend-a2` | 1241 → 576 | 1112 → 440 | 2913 / 2914 |

```sh
python3 tools/benchmark_gpu_frontend.py target/release/csxx --baseline /path/to/previous/csxx --repeat 5
python3 tools/benchmark_gpu_frontend.py target/release/csxx --backend ascend-a2 --json
CSXX_BUILD_TRACE=1 target/release/csxx check examples/TorchTransformer
cargo test --test frontend_cache -- specialization_probes
```

具体改动如下。

1. 在 `src/generics/infer.rs::Expansion::bind` 的循环外创建 `sema::Discovery`，只在本次
   类型实例化过程中复用它。模板见证类型的验证会获得独立的状态。记录首轮成功绑定的签名提示。
2. 在 `src/sema.rs::check_round` 完成本轮布局、继承、约束和分派表后，`src/sema/discovery.rs`
   优先重查被 `Required` 中断的函数和新生成的实例。收集到了请求就直接重启。试探中的普通错误
   交给完整检查按原始源码顺序报告。没有新请求时执行完整绑定并生成 HIR。跨轮不复用旧的函数号、
   虚表号、局部槽或 HIR。调度提示哈希碰撞最多延迟发现，不能让无效代码通过。
3. `src/sema/incremental.rs::Bodies` 在 `prepare` 中已经计算方法键。`lookup` 使用原顺序的键，
   缓存中存在条目才计算函数体指纹。`save` 在完整轮次补齐未计算的指纹，用 `SavedEntry<&Function>`
   直接序列化。读取使用 `SavedEntry<Function>`，两者的磁盘布局一致。未完成轮次不会写入半成品。
4. 跟踪事件 `specialization` 的 `checked` 是本轮试探的函数体数，`total` 是可检查数量，
   `requests` 是特化请求数。上述普通检查的 14 次试探合计检查了 221 个函数体，推迟了
   31,646 次重复绑定。该统计不包含完整轮次。验收时同时比较冷、热、仅编辑函数体、
   变更签名、禁用缓存和未使用模板约束错误，尤其检查缓存与 `--no-cache` 输出的 LLVM IR 完全相同。

## P0 GPU 主机检查的缓存边界

旧版 `gpu check` 对未改动的工程仍直接走 `snapshot.analyze`。泛型设备入口还会在 `build` 前
独立执行一次宿主绑定，随后生成主机 LLVM IR 时重查。修复流程如下。

1. `src/gpu.rs::execute` 仍先验证设备代码，再生成启动器。`Snapshot::load_with_generated`
   已对宿主源码、运行时、绑定和条件定义做标识。用 `cache::key` 再加入 GPU 专用版本串、
   完整设备键（设备发射内容、后端、CUDA 架构）、原始内核源码和带长度的特化列表。
   文件名里截断的 16 个十六进制字符仅用于定位设备库。
2. `src/frontend.rs` 增加 `check_using` 和 `product_using`，把主机分析保留成一次性回调。
   命中缓存时不执行回调。`src/gpu/specialize.rs::analyze_host` 在同一轮泛型检查中核对
   `requested_types`，验证完毕后直接交出优化后的 HIR。缺少任一设备特化不能写入成功记录。
3. `cargo test --test gpu -- gpu_host_cache generic_entries generic_host` 验证普通重用、禁用缓存、
   切换设备、改变架构或源码、缺少特化、非法宿主和冷编译只执行一次宿主降级。
   对 `a14702d` 交错运行前节基准三次，未编辑的 `gpu check` 中位数在 NVIDIA 路径由
   399.9 降到 15.3 毫秒，昇腾 A2 路径由 410.0 降到 15.4 毫秒。仍有一轮设备语义校验。

## P0 泛型数组的类型模式

原始失败见 `array_pattern` 探针。`if (data is float[] f)` 在 `T = int` 时，
旧检查器把静态特化后不相等的类型当成非法源码，未命中的分支也无法通过。

- `src/functional/expressions.rs::open_pattern` 在源码中识别 `T[]` 或以开放标量为输入的模式。
  保存开放类型的来源，让 `Capture` 的后续表达式按目标类型推断。限定范围是开放模式，
  普通的 `int[]` 赋给 `uint[]` 和具体的 `int[] is float[] f` 仍报错。
- `src/sema.rs::array_pattern` 在特化后确定值数组是否兼容。匹配的数组仍须判断非空，
  不匹配的 `is` 结果为假，`as` 返回空且通过 `Sequence` 保证源表达式恰好执行一次。
  CLR 对同宽有符号和无符号整数数组允许别名，不能因只比较元素字节数就接受 `float[]`
  与 `int[]` 或 `bool[]` 与 `byte[]`。未实现引用数组协变和枚举数组的全部运行时等价规则。
- 验收用 `tests/compatibility/match/array_extension.csxx`。`byte[] {255}` 经 `as sbyte[]` 读作 -1，
  写入 -2 后原数组必须读到 254。张量工厂要先比较 `typeof(T)` 再选择存储，避免符号误判。

## 地址别名和异步访问的边界

`runtime/gpu/Memory.csxx` 已接入 `cudaPointerGetAttributes`、`cudaMallocManaged` 和主机注册。
下一步在编译器加入内存访问描述时，要区分以下三类信息。

| 输入 | 编译期保存 | 运行期检查 |
| --- | --- | --- |
| `cudaHostRegister(p,n,flags)` | 外部所有者、读写权限、大小表达式 | 注册和解绑成对，用户释放前检查最后一次事件 |
| `cudaHostGetDevicePointer(out q,p,0)` | `q` 与 `p` 同一底层分配和偏移，地址空间不同 | 昇腾用设备别名传内核，复制使用主机地址 |
| `cudaMemcpy3DAsync(ref desc,s)` | 字节区间和流、读源、写目的 | 检查三维终点和跨流事件，再提交第一片 |

1. 在 `src/llvm/ffi.rs::classify_type` 保留 `out cudaPointerAttributes` 的间接传参，
   `type,device` 各占 4 字节，两个地址各占 8 字节。不可把枚举当成指针宽度。
   当前核验命令是 `python3 tools/verify_cuda_layout.py target/debug/csxx --cuda-include "$CUDA_HOME/include"`。
2. 给后续 GPU 别名分析保留分配编号、字节偏移、有效大小和访问模式。
   `p != q` 不能用作不重叠证明。只在分配不同或同一分配的区间不相交时生成 `noalias`。
   对不透明外部指针和无法证明边界的 `nint` 加法退回保守路径。
3. `VolumeRegion` 先以根地址校验 `(z + depth - 1) * pitch * ysize + (y + height - 1) * pitch + x + width`，
   逐项先判溢出。若先把指针改成 `base + z * stride`，越界一片的地址看似未注册的外部内存。
   `tests/gpu/MemoryGuards.csxx` 包含恰好落到分配末端的反例。
4. 回归运行 `CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu -- memory_ ascend_ffi pitched_rows_`。
   `tests/gpu/ascend_abi.c` 强制主机地址和设备别名不同，注入注册、地址查询、解绑和释放四种失败。
   若解绑失败，保留可重试的记录。若解绑成功而释放失败，重试时只调用释放。
   上游约束见 [CANN 主机内存接口](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/11-02_host_memory_management.md)。

### 扩展方法与 LINQ 同名时的绑定

`array_pattern` 还暴露了类型匹配之前的独立故障。原程序声明
`static float First<T>(this T[] data)`，未导入 `System.Linq`。命名空间解析保留了
`Qualifier::Extension`，`src/functional/expressions.rs::call` 却在用户重载决议前把
`x.First()` 改成内建查询，报 CSXX2026。改动和移植顺序如下。

1. 将原有的扩展方法参数推断抽成 `receiver_arguments`，把接收者作为仅携带类型的
   `Default(Some(ty))` 放到第零项。移除占位参数后才交给语义绑定，接收者表达式只求值一次。
2. 在 `source_query` 检查当前文件的导入。没有 LINQ 且存在可见的扩展候选时，直接按用户
   声明绑定。两者同时存在时，在 `src/functional/arguments.rs::speculate` 中复制变量表、
   使用私有闭包列表并减半嵌套探测预算。按声明层级和实参类型筛选用户重载，
   `First(v => v > 1)` 没有适用的本地声明才继续内建查询。
3. `select_context` 对带 lambda 的候选也要检查接收者转换，避免
   `Select(this float[], Func<float,int>)` 抢占 `int[].Select(...)`。
   显式的 `Enumerable.First(x)` 继续调用静态 LINQ 方法。
4. 运行 `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix linq_`
   以及 `cargo test --test objects --test functional --test linq_collections`。
   `linq_extension` 和 `linq_shadow` 在 .NET 10 对照共 16 个结果。这组测试没有证明
   两个导入命名空间中完全等价的候选都能给出与 Roslyn 相同的二义性诊断。

## P0 为原生批量接口分配局部指针数组

`nint* outputs = stackalloc nint[3];` 配合 `ulong* sizes` 和 `int* attributes`，
可直接准备原生批量查询参数。旧检查器只接受 `Span<T>`，报 CSXX2029。移植时要一起改以下入口。

1. `src/sema.rs` 的 `S::Local` 对显式 `T*` 和两个 span 类型共用 `Checker::stack_bytes`。
   `src/sema/spans.rs` 要求 unsafe、元素相同、无托管引用、非负常量和循环外分配。
   `src/functional/expressions.rs` 把预期指针类型传给泛型和 lambda 的结果推断。
2. `src/llvm/ffi.rs::stack_stride` 与 FFI 共用布局函数，以借用查表函数代替拷贝整个结构体表。
   默认顺序的 `struct P { public byte tag; public long value; }` 步幅是 16 字节。
   `stackalloc P[1024]` 恰好达到 16 KiB 单点上限，1025 必须拒绝。相加字段大小只能得到 9。
   同一方法所有指针与 span 分配共同受 32 KiB 和 64 个分配点限制。
3. `src/llvm/spans.rs::stack_bytes` 生成入口块 `alloca [N x T]` 和使用点清零。指针结果返回地址，
   span 结果构造四字段描述符。`src/proof/engine.rs` 只为实际 span 建模，不把裸指针当作有长度的视图。
4. `src/sema/pointers.rs::collect_origins` 识别栈地址、别名、指针运算和可能转发指针的函数。
   对 `return Next(p);` 作保守拒绝。不能据此推断 `nint` 强制转换、外部函数或异步 DMA 的完整生命周期。
   `src/sema/spans/prefix.rs::outline` 必须检查只使用裸指针的异步程序。
   旧的 `layouts` 是否包含 span 的短路会让栈分配进入协程，触发后端断言。
5. 验收用 `cargo test --test writable_views -- pointer_stackalloc`、
   `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix stack_pointer`。
   额外检查 `unsafe { int* p = stackalloc int[1]; p[0] = 3; } await Task.Delay(1);` 返回 CSXX2028。
   当前尚不支持非常量长度、内联初始值和从 `var` 推断指针。

## 统一内存的按值 ABI 与枚举转换

- 上游定义见 [CUDA 12.6 内存管理](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY.html)、
  [aclrtMemManagedLocation](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/runtimeapi/aclcppdevg_03_2170.html)
  和 [CANN 枚举表](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/25-02_Enumerations.md)。
  `cudaMemLocation` 是两个连续的 `int`，顺序为 `type,id`，按值传入。
  `aclrtPtrAttributes.location` 的顺序是 `id,type`。保持两种结构独立。
- `cudaMemAdvise` 的枚举 1–6 映射到 CANN 0–5。批量 `cudaMemRangeGetAttributes` 的属性
  1/2/3 直接传，5/6 转为 4/5。属性 4/7/8 在 CANN 表中保留，当前返回 801。
  构造独立临时数组，保留传入的属性编号。先检查输出大小再调用，`AccessedBy` 的输出
  是一个或多个 32 位整数，其他属性正好写 4 字节。
- `tests/gpu/ManagedPages.csxx` 检查从偏移 4095 开始的 2 字节影响两个参考页、
  8193 字节查询的交集、设备 0 与主机 -1、空位 -2、非法大小不会留下半份结果。
  `tests/gpu/cuda_memory.c` 与 `tests/gpu/ascend_abi.c` 使用超过 32 位的字节数，
  独立断言位置结构、流指针、属性顺序。测试入口为 `cargo test --test gpu -- managed_ memory_ ascend_ffi`。
  CPU 逻辑页大小是测试模型参数。CANN 的[预取接口](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/runtimeapi/aclcppdevg_03_2192.html)
  要求长度为 2 MiB 的整数倍，库保留原始范围，绝不扩到相邻分配。

### GPU 私有数组与地址空间

`gpu_stack` 探针让每个逻辑线程声明 `int* p = stackalloc int[2];`。
`src/gpu/emit/body.rs::expr` 为 `StackBytes(N)` 分配独立的标量数组，0 长度降为带类型的
空指针。该内存只属于一个线程，绝不能计入 block 共享池或在 AIV 的外层循环共享。

- `src/gpu/check.rs::check_calls` 检查递归的同时保留从叶子到调用者的次序，
  只有模块存在私有分配时才记录。`src/gpu/emit.rs::signature` 在 A2、A3 为设备辅助
  函数的每个指针参数单独生成一个模板参数，返回指针由函数体推导，故定义必须先于调用。
  入口依旧是 `volatile __gm__ T*`。CPU、NVIDIA 和原生 SIMT 不需要这次模板展开。
- `pointer_type` 在别名、`p + i`、辅助函数返回和复合赋值的临时地址上保留来源。
  例如 `p[i++] += Read(q,2)` 要先捕获地址，再读旧值和右值。
  `decltype` 只使用类型和占位实参，不能再次拼入自增和其他有副作用的表达式。
- `cargo test --test gpu private_arrays_` 编译 `tests/gpu/aiv_scratch.cpp`，
  利用 Clang `address_space(1)` 把私有指针误传给全局参数变成编译错误。
  模型执行生成的串行循环并核对 1027 个结果及保护值。另用 `tools/verify_gpu_ptx.py`
  核对 NVIDIA 设备编译。该模型不会测得昇腾的栈溢出、指令数和真实访存开销。
- 下一步在 HIR 显式保存 `Global / Shared / Private`。为参数记录调用点的地址空间约束，
  合流时要求同类。诊断应指向来源和合流表达式，同时在对原子和异步复制做内联前校验合法空间。
  当前没有完整的跨过程混合地址空间诊断，也没有跨设备共用的局部内存占用报告。

## P0 可空枚举和零轴的重载

`sum(0)` 暴露了两层问题，修复必须分开交付。对照是
`tests/compatibility/match/reduce_overload.csxx` 和 [C# 成员优先级规则](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/expressions#12643-better-function-member)。

```csharp
enum Kind : sbyte { Byte, Float32 }
int sum(Kind? type = null) => 1;
int sum(long dim, bool keepdim = false, Kind? type = null) => 2;
```

- 编译器基线在常量 `0` 同时可转到 `Kind?` 和 `long` 时会报 CSXX2008。
  Roslyn 5.9 在上面这个具体调用返回 1，换成 `sum(0L)` 或 `sum(1)` 则返回 2。
  `src/sema/overloads.rs::better` 先比较每个实参的转换质量。
  没有一方更好且两个候选都使用普通形态时，优先不需要补默认值的一方。
  如果双方都缺参数，不能按少补一个就获胜。`tests/overloads.rs` 检查这类 CSXX2008。
  `src/functional/arguments.rs::better_context` 在 lambda 的上下文推断也做相同初筛。
- 库侧必须显式补 `sum(int dim, ...)` 和 `torch.sum(Tensor,int dim,...)`，
  使字面量 0 精确命中维度。保留 `long` 轴以及 `ScalarType? type`，允许
  `sum(type: int64)`。避免把 torch 的特殊枚举类型名写进编译器。
- 验收用 `cargo test --test overloads --test inference --test functional`。
  用 `tools/verify_compat.py` 分别筛选 `optional_preference` 与 `reduce_overload`，
  检查 11 个输出和两种优化级别。`tests/gpu/TorchAxes.csxx` 验证真实第零轴的输出秩。

## P0 命名元组与 TorchSharp 的多结果

`src/parser.rs` 对 `tuple_type` 和 `tuple_expression` 分别处理声明类型和初始值。
`src/tuples.rs` 将名字编码在当前类型上的内部标记中，模板的实际名称只区分元数。
`src/namespaces.rs` 递归解析各位置的元素并登记需要生成的模板。闭包转换阶段
`src/functional/expressions.rs` 按静态接收器类型把 `.indexes` 改写为 `.Item2`。
`nameof` 单独绑定路径，保留原显示名。`src/generics/rewrite.rs` 实例化前移除别名，
`src/generics/infer.rs` 推断和重复方法签名也按相同规则归一化。
参照 [C# 元组类型规范](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/types#8311-tuple-types)。

使用普通结构的布局、引用位图和可写字段，允许 `(Tensor,Tensor)`。
`src/sema/interfaces.rs::convert` 先保存完整源值再逐字段转换，保证副作用只发生一次。
`src/sema/choices.rs::compare_tuples` 先完整求值左右操作数，再顺序短路逐元素的比较。
`src/sema/objects.rs` 的 `DeconstructValue` 继续使用 LLVM 的 `extractvalue`。
不能把元组相等降成原始内存比较，浮点 NaN、重载和不同元素类型的比较规则都会改变。
校验使用 `CSXX_GC_STRESS=1`、Debug 和 Release，两个 Roslyn 程序共 37 行输出。

## P0 昇腾 A2/A3 的标量数学调用

`src/gpu/check.rs::check_calls` 按已经绑定的函数编号将 `aiv_math` 从叶子传到入口。
`src/gpu/emit.rs::device` 仅在普通设备代码需要时引入 `runtime/gpu/aiv_math.hpp`。
纯 tile 计划仍直接发射向量计算。`aiv_grid` 在遍历逻辑坐标之前创建一个 `TPipe` 和
一个 `TBuf<VECCALC>`。前 32 字节作输入，后 32 字节作输出。`GpuLane` 传递缓冲区地址。
`src/gpu/emit/body.rs` 把这些调用标成有副作用，保证嵌套调用的求值顺序。缓冲区被
串行复用，若将来把多个逻辑线程同时映射到同一个 AIV，必须先分区，不能让线程共享临时值。

`log1pf` 对 `1+x` 舍入损失做修正，`expm1f` 在小区间避免直接相减。舍入函数用 IEEE-754
位模式区分邻近偶数、远离零、正负零。`cargo test --test gpu -- aiv_math` 抽取发射后的
AIV 函数，用标准数学库为 Exp、Ln、Sqrt、Erf、Erfc、Tanh、Sin 和 Cos 建模，对比 20,225 对输入和 27 个结果。
该测试覆盖代码生成、域边界及外层公式，未验证 CANN 算子的真实精度、流水时序和子正规数处理。

`floorf`、`ceilf`、`truncf` 走 `csxx_aiv_directed`。绝对值大于等于 2²³ 的
FP32 直接返回。非零且小于 1 的值按方向与符号返回带符号零或 ±1，
其余值按指数构造最低整数位和尾数掩码。用例要求与 C++ 参考检查符号位。
`Rounding.csxx` 的 `round(decimals)` 在小数位缩放后先按原工作精度舍入，
再做最近偶数判定。请勿将此操作折叠到 [CUDA roundf](https://docs.nvidia.com/cuda/cuda-math-api/cuda_math_api/group__CUDA__MATH__SINGLE.html)。
一个最小反例是 `2.5f`，TorchSharp 应返回 2，`roundf` 返回 3。
当后端启用快速数学时，`x / factor` 改写成 `x * (1/factor)` 也会移动半整数边界。

### 高级数学工作区和 GELU

`src/gpu/check.rs::Sync.aiv_advanced` 沿设备调用图的每条边做逻辑或。只在普通标量入口
能调用后五个高级函数时才增加第二个 `TBuf<VECCALC>`。它独占 32 KiB，实参为
`LocalTensor<uint8_t>`。`src/gpu/tile.rs::MapPlan::allocate` 对纯 tile 走独立路径。
先求值编号、公共子表达式和最后使用位置，按 `end < id` 复用槽，不能覆盖同一条指令
的输入。计划的 `scratch_bytes` 包含 `math_scratch_bytes`。例子中的精确 GELU
有 5 个 FP32 槽，宽度 512，合计 `5 × 512 × 4 + 32768 = 43008` 字节。
`TileLoad(x)` 虽然在源表达式出现两次，SIMT 和 AIV 都只读一次。

没有提供外部配置时采用上述静态预算，`gpu plan` 显示 `ascend_math_profile: null`。
已实现 [主机探针](../tools/probe_ascend_math.cpp) 和 [配置读取与选宽](../src/gpu/tiling.rs)。
参见 [查询函数](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/ascendcopapi/docs/en/api/SIMD-API/advanced_api/math_compute/Erf_api/GetErfMaxMinTmpSize.md)、
[高级数学算子 tiling 示例](https://www.hiascend.com/en-sg/document/detail/en/canncommercial/850/API/ascendcopapi/atlasascendc_api_07_0611.html)
以及 [平台初始化](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_1039.html)。

在配置了 CANN 环境的 Linux 主机上，使用与 CANN 二进制匹配的 C++ ABI、头文件和链接库。
这里用 `Ascend910B1` 与 `9.2.0` 示范传参，须填入部署设备的完整型号和实际工具链版本。
不同版本的安装位置与链接依赖可能不同。优先链接同一 SDK 自带的 tiling、platform 和 graph。

```sh
mkdir -p target
c++ -std=c++17 tools/probe_ascend_math.cpp -I"$ASCEND_HOME_PATH/include" \
  -L"$ASCEND_HOME_PATH/lib64" -ltiling_api -lplatform -lgraph -o target/probe_ascend_math
target/probe_ascend_math Ascend910B1 9.2.0 > target/a2-math.json
csxx gpu plan examples/TorchMatmul --backend ascend-a2 --ascend-math-profile target/a2-math.json
csxx gpu check examples/TorchMatmul --backend ascend-a2 --ascend-math-profile target/a2-math.json
csxx gpu run examples/TorchMatmul --backend ascend-a2 --ascend-math-profile target/a2-math.json --release
```

探针为 Erf、Erfc、Sin、Cos、Tanh 分别传入 `ge::Shape({valid}), sizeof(float), false`。
CANN 函数末尾两个引用的顺序是 max、min，JSON 的 `ops.Erf[valid-1]` 统一存成
`[minBytes,maxBytes]`。必须覆盖 1 至 512 所有尾长。编译器验证表结构、版本、架构、
类型和范围，并计算向上对齐到 32 字节的前缀最大值。同一流水线串行复用工作区，
按参与的操作取最大需求，先尝试 512、256、128、64 下的推荐大小，均不满足才选
能容纳最小需求的最宽方案。标量入口使用调用图中相关操作在长度 1 的需求，另计 64 字节。
仍然超出 64 KiB 时拒绝编译。生成代码和计划包含配置指纹，配置变更会更新设备缓存键。
`ascend-a2` 与 `ascend-a3` 共享 dav-2201 代码生成，编译器不连接实际硬件来校验型号或
版本，部署时必须分别生成对应文件。`cargo test --test gpu -- cann_math_profile` 编译探针
并用受控的 C++ 假实现测试非单调尾块、选宽、标量传播及错误输入。尚未在真实 CANN SDK 运行。

`python3 tools/verify_gpu_rows.py target/debug/csxx --activation-only` 执行 AIV 和两种
SIMT 的发射体，检查 9 个表达式的别名、读取次数与 12 种长度。
`tools/verify_gpu_mlir.py` 先做 `convert-math-to-libm`，然后用
`convert-math-to-llvm` 处理剩余操作，最后链接 `-lm`。LLVM 22 的反向顺序会提前将
`log1p` 和 `expm1` 展开为带消减误差的普通对数及指数，见后续笔记 P0.33。

## VQ 距离与行平方和

[参考 tile-rs 第 7 个样例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)。
[TorchVq](../examples/TorchVq/Program.csxx) 使用 N=32、K=32、D=64。
[距离计划](../src/gpu/tile/distance.rs) 把平方距离分成 `X @ C.T`、两次
`TileRowSumSquares`、一次 `TileL2Finish`。最后一步覆盖乘积存储并钳制小于零的舍入误差，
复用设备 argmin 的 `IndexLimit`，随后直接 gather。总计六次提交。样例断言输入放置后
直到取回向量之前不下载、不打包、不同步。实卡仍需分别测 ACLNN、SIMT 和向量流水。

`TileL2Distance` 直接遍历每对向量，解决高动态范围下两个大数相减的精度损失。
SIMT 每个 warp 处理一对，AIV 以 1024 个 FP32 元素分块，预留 12,320 字节。
两种调用均限制每个张量的元素数不超过 `int.MaxValue`。按因子顺序先相除再判断，
禁止先算三维乘积再检查回绕。右侧和左侧允许共享输入，输出地址区间须和两个输入分离。
MLIR 同时验证 memref 容量。`D=0` 时直接内核返回零，空批次无需有效地址。

`cdist(p=2)` 记录单个反向边。先取 `W = where(D == 0, 0, G / D)`，再计算
`dX = X * rowsum(W) - W @ C`，对称交换并转置得到 `dC`。按原始批维做 `SumTo`。
平方距离使用 `W = 2 * G`。该形式省掉四维差值矩阵，但在特征很大且相近时，
反向的减法仍可能损失精度。其他阶数的反向当前显式构造差值，下一步可按中心分块。
`vector_norm(ord=inf)` 平分并列梯度，`cdist(p=inf)` 对每个并列坐标给完整梯度。
前者零阶不产生梯度，后者零阶返回零张量。

验收使用 `cargo test --test gpu -- distance_tiles_check`、
`python3 tools/verify_gpu_rows.py target/debug/csxx --distance-only` 及
`python3 tools/verify_torchsharp.py target/debug/csxx --group distances --group vector_norms`。

## 卷积窗口的同一份索引映射

[第 8 个 tile-rs 样例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html) 把 `[B,L,C]`
看作 `[B*L,C]`。[TorchConv](../examples/TorchConv/Program.csxx) 用 B=4、L=8、Cin=Cout=64。
调用端传 `x.transpose(1,2)` 和 `[O,C,1]` 权重。[调度入口](../libraries/TorchSharp/Convolution.csxx)
遇到卷积核每维为 1、步长为 1、无填充、groups=1、通道步长为 1 时，把通道移到末维。
满足原始稠密布局时 `reshape` 只改变元数据。`weight.reshape(O,C).t()` 直接走
`TileMatmulT`。无偏置示例在两个输入就位后断言一次提交、零打包、零下载、零同步。
普通通道优先的点卷积沿用 `weight @ x`，同样跳过展开。

### 一般卷积和反向

- [WindowPlan](../libraries/TorchSharp/WindowPlan.csxx) 为每个空间轴保存输入长 I、
  输出长 P、核长 K、步长 S、膨胀 D、前后填充 A 和 B。有效核宽 `E=(K-1)*D+1`。
  正向 `P=floor((I+A+B-E)/S)+1`，转置 `I=(P-1)*S+E-A-B+output_padding`。
  `Same` 强制 S=1，A 取 `floor((E-1)/2)`。额外位置在末端，偶数核会非对称。
  `output_size` 显式覆盖时，每维取最小输出尺寸至最小值加 S 减 1。
  参考 [Conv2d](https://docs.pytorch.org/docs/2.14/generated/torch.nn.Conv2d.html) 和
  [ConvTranspose2d](https://docs.pytorch.org/docs/2.14/generated/torch.nn.ConvTranspose2d.html)。
- `Kernels.WindowAxis` 的六个 int 由 `src/gpu/records.rs` 展平传参。每次传三组，
  缺失维度设为大小 1 和零填充。主机先用 long 证明所有非负乘积和加法在 int 范围。
  直接把 K、S、D 写成设备常数会导致每个输入形状单独编译，当前都用按值参数。
- 正向映射 `i=p*S+k*D-A`。`Unfold16/32` 对越界位置写零，其余位置按位复制。
  `Fold32/Half/BFloat` 每线程拥有一个输入像素。按核的字典序检查
  `v=i+A-k*D` 非负、`v%S==0`、`v/S<P`，然后累加相应列。每个像素只写一次，
  避免重复位置的原子争用。转置和输入反向复用同一路径。
- `GradNode.Window` 保存参数快照。`Unfold` 的反向调用 `Fold`，反之亦然。
  测试在正向后修改模块的 stride 和 padding，再求导。分组矩阵乘和偏置广播继续由
  `MatrixGradient` 与 `SumTo` 处理。非零边界模式经 `index_select` 回传到原始像素。

### 编译器下一步可以直接动手的地方

1. 在 `src/gpu/tile.rs` 增加窗口装载节点，操作数显式保存步长、核坐标和有效范围。
   把 `B,G,Cg*K,P` 列矩阵作为逻辑视图。只在消费者需要物化或跨多个未知调用时生成
   `Unfold`，对紧邻的矩阵乘在 K 循环里取 `k=depth%K`、`c=depth/K`。
   NVIDIA 和 950 的共享内存装载处对越界写零，所有线程仍到达块同步。
2. A2/A3 以连续的 P 段为单位装载。S=1 的段可切成左填零、连续 GM 拷贝、右填零。
   累加区和两块输入缓冲的生命周期交给 UB 规划器。一般 S、D 先保留现有
   `Unfold + ACLNN` 路径，禁止把物理跨度当成有效元素数。不要给同步矩阵指令传不完整的协作组。
3. 对分组权重增加批矩阵描述符 `(base,batchStride,groupStride,rowStride)`，
   在 batchStride=0 时广播权重。当前普通分组卷积会物化所有列，提交多次矩阵乘。
   比较峰值设备字节、物理启动次数和真实时延，分别测 1×1、3×3、深度可分离和空批次。
4. 以 `tools/verify_torchsharp.py` 的 `window_columns`、`border_padding`、
   `convolutions`、`convolution_layers` 作回归。`tests/gpu/TorchConv.csxx` 检查
   14 个拒绝用例和两次窗口操作间的上传、下载、同步计数。设备检查和模拟执行均不能
   证明真机吞吐，也不能验证 CANN 版本兼容性。

## CUDA 数组参数和元数据

[数组接口](../runtime/gpu/Arrays.csxx) 与 [便携实现](../runtime/gpu/PortableArrays.csxx)
以 [CUDA 12.6 Memory Management](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY.html)
为参照。`cudaChannelFormatDesc` 是 20 字节，`cudaExtent` 是 24 字节，均不能假设
与一个机器字等宽。`tests/gpu/cuda_arrays.c` 特意把宽度设为 `0x100000007`，
用第九个栈参数验证复制方向和流句柄。对照 SDK 的命令如下。

```sh
python3 tools/verify_cuda_layout.py target/debug/csxx --cuda-include "$CUDA_HOME/include"
CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" cargo test --test gpu -- array_ volume_ ascend_ffi
```

1. 一维、二维接口接收字节宽度。三维接口遇到数组时只把数组端的 X 和公共宽度
   乘元素字节数。先用 `count <= limit - origin` 校验完整区域再乘，避免溢出。
   线性端仍以字节计 X。两个数组端的元素字节数必须相同。
2. `ArrayAllocation` 保存设备号、存储首址、层数和用户计数。对外的 nint 是不重复的编号。
   `Acquire` 在锁内增加用户计数，锁外访问稳定的设备地址，`finally` 配对释放。
   释放时先置 `Closing`，同步和回收成功后摘链。失败时清掉 `Closing` 以便重试。
   `tests/gpu/ascend_abi.c` 先返回 977 再返回 978，第三次才允许释放成功。
3. 如果继续添加纹理指令，建议在 `src/gpu/check.rs` 保留纹理对象参数的资源种类与
   结果元素类型。不要把当前 nint 句柄当成全局内存指针发送给昇腾。主机绑定先根据
   句柄取得层级视图，再按值传入基址、行距、切片距、通道宽度、寻址模式和归一化选项。
   未覆盖的过滤模式必须在绑定阶段拒绝。首条验收可用 RGBA8 点采样，分别测试
   负坐标、恰好越过右边界、非零 mip 层和回放图持有的生命周期。

## INT8 权重与投影

参照 [tile-rs 教程的第 28 和 29 个内核](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)。
用 `examples/TorchInt8` 的 `[32,128]` 与 `[32,64]` 复现。这里把权重实际写成
`sbyte`，保持 TorchSharp 的 `[N,K]` 顺序。在 K=64、N=32 时权重占 2048 字节，
每个输出通道一个 FP32 缩放值，共 2176 字节。前向无需构造完整的 FP32 权重副本。

1. 查看 `src/gpu/check.rs` 的 `TileQuantizeWeights` 和 `TileDequantLinear`，
   以及 `src/gpu/tile/quantized.rs::QuantizedPlan::recognize`。
   IR 保留 `float*` 和 `sbyte*` 的区别。`memref<?xi8>` 没有符号位语义，
   读回负数要用 `arith.sitofp`。写入前对已裁剪的绝对值用 `arith` 实现就近取整、
   中点取偶，避开部分平台缺少的 C23 `roundevenf`。
   注意 `max(abs(w))` 只统计有限值。没有正峰值的行用 1，
   其余行的缩放下限为 FP32 最小正规数。调用端先验证所有维度，
   再用除法检查乘积，输出与任意输入的半开字节区间不得相交。
2. `src/gpu/tile/quantized/linear_simt.hpp` 每组 32 个线程处理
   `(m/4,n)` 的一个任务，组内 4 个累加器共享一次解码。最末一组允许不满 4 行。
   无缓存重复读取前提下，权重字节读取次数应为 `ceil(M/4)*N*K`。
   A2/A3 的 `linear_aiv.hpp` 将 UB 划成三个 FP32 区、一个 FP16 区、
   一个 INT8 区和 32 字节标量区，宽 1024 时共 15392 字节。
   按 [Ascend C Cast 类型表](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0073.html)
   先做 INT8 到 FP16 再到 FP32。整个有符号字节范围都能精确表示。先做权重缩放，
   再乘输入，以免先累加大整数乘积产生不必要的溢出。
3. 编译器下一步可以将 `pack_aiv.hpp` 的逐元素 `GetValue/SetValue` 改为向量操作。
   现有实现用 5152 字节，K≤1024 时从 GM 只读一遍。建议先为每个 tile 建立有限值掩码，
   非有限项清零后 `Abs` 和 `ReduceMax`。拿到行峰值后再做除法、最近偶数舍入和饱和。
   直接先缩窄到 half 会让半整数两侧的 FP32 值变成同一个数。新增路径应以
   `nextafter(0.5f,1)`、`nextafter(1.5f,1)`、负数对称点、NaN、正负无穷、
   K=0/1023/1024/1025 和不满 4 行为验收条件。硬件实测前保留当前标量舍入路径。
4. 反向在 `QuantizedLinear.csxx::DequantGradient`，`dX = G @ (codes * scale)`，
   `dS = sum((G.T @ X) * codes, dim=1)`。可增加转置取数的 typed tile，
   逐块计算 `dS` 以避免分配 `N*K` 的浮点中间矩阵。保留
   `SaveAuxiliary(weights)` 的版本检查和高阶梯度的可微分路径。

```sh
cargo test --test gpu -- quantized_tiles
cargo test --test torchsharp -- packed_int8
python3 tools/verify_gpu_rows.py target/debug/csxx --quantized-only
python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin "$LLVM_BIN"
```

## 仿射量化的常量传递、舍入和别名

`libraries/TorchSharp/Quantization.csxx` 对接
[TorchSharp 的静态入口](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.PointwiseOps.cs)
与 [Tensor 方法](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.cs)。
`DeviceAffine.csxx` 的五个内核共用一个按值传递的 `Kernels.AffineMap`。
按张量传参时 `channels == 0`，指针 `parameters` 可为空。按通道传参时，
第 `(i / stride) % channels` 项存储 FP32 的缩放、倒数和零点。
`int_repr()` 产生独立副本，库内部的只读权重路径才借用原整数存储。

- **浮点优化**。输入 `x=1.55f`、`s=0.1f`、`z=141` 时，按 FP32
  `roundEven(x*(1/s))+z` 得 157，`roundEven(x/s)+z` 得 156。
  对整数零点，先执行最近偶数舍入再加零点。浮点通道零点则先加再舍入。
  在 LLVM 指令上为这条链关闭 `arcp` 和 `reassoc`。若将来对浮点偏置做
  FMA 融合，还要核对半整数两侧的结果。`fake_quantize` 在裁剪前生成梯度掩码，
  包含上下边界。只保存裁剪后的值无法区分饱和与边界。
- **别名优化**。`QuantizedViews.csxx` 维护逻辑通道和物理地址两套索引。
  `narrow` 裁剪参数，`permute` 调整逻辑轴，`select` 选中整数零点的通道后变成
  单一缩放。读单个元素按原始存储地址定位通道，`clone` 后重新以密集坐标建图。
  `Tensor.version.Kind` 保留载荷类型，公开 `dtype` 表示量化类型。
  不能把从 `int_repr` 返回的可写副本消除成别名。
- **参数优化**。若生产者已在设备上，可给 `AffineParameters` 增加设备端只读快照，
  以 `(storage, version, axis, length, stream)` 标识，首次构造在当前流复制。
  元数据访问器、跨设备搬运或主机回退时再读取。当前版本构造时读取一次通道参数，
  后续发射会再次上传参数表。验收时比较 `scope.UploadBytes`、
  `scope.StreamSynchronizations` 和释放外层作用域前后的存活字节。
  如果使用跨流缓存，必须记录生产事件与最后消费事件，不能只检查版本号。

```sh
cargo test --test torchsharp -- affine_quantization
python3 tools/verify_torchsharp.py target/debug/csxx --group affine_quantization --backend native
python3 tools/verify_torchsharp.py target/debug/csxx --group affine_quantization --backend cpu --scoped --device CUDA
```

## 随机状态、线程堆和内存顺序

入口见 [Generator.csxx](../libraries/TorchSharp/Generator.csxx)、[RandomSampling.csxx](../libraries/TorchSharp/RandomSampling.csxx)、
[具名轴](../libraries/TorchSharp/NamedDimensions.csxx)。参考 [CPUGeneratorImpl](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/CPUGeneratorImpl.cpp)
和 [CPU 分布](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/cpu/DistributionTemplates.h)。
目标是让相同的 CSharpX 调用在各后端消耗同一段 CPU 随机序列。CUDA 原生生成器的
Philox 偏移、流捕获重放和异步设备端填充仍是独立工作。

1. 进程默认状态必须只含值。`[InlineArray(624)] struct Words` 在静态 `Engine` 中直接占
   2496 字节。不可把它变成静态 `uint[]`，然后从另一个 `Task.Run` 的线程堆解引用。
   显式生成器由调用者持有自己的 `Local`。`Default` 每次返回新包装，`Dispose`
   只标记这个包装。不要把对 `Generator.Default` 的两次读取做公共子表达式消除。
2. `Interlocked.CompareExchange(ref gate,1,0)` 成功后才允许加载游标，离开前用
   `Interlocked.Exchange(ref gate,0)` 发布全部状态，包括 Box–Muller 余数。IR 可用
   `cmpxchg ... acquire monotonic` 与 `atomicrmw xchg ... release` 实现**专用锁**。
   通用 `Interlocked` 仍保留更强的原语语义。异常边也要离开临界区。`DrawWords`
   在加锁前分配缓冲区，一次申请对应调用所需全部字，离锁后才转为浮点并上传。
   多线程分块时只能并行做映射。分多次加锁会让一次调用返回交错的子序列。
3. 序列化使用显式小端 `long[632]` 和 `Buffer.BlockCopy64`，不能直接复制 `Engine`。
   槽 0 是种子的完整 64 位。槽 1 高 32 位为 1，低 32 位为初始 1 或 `625-position`。
   槽 2 取 0..624。槽 3..626 每槽低 32 位装一个 MT 字。双精度余数和有效标志分别位于
   628、630，631 保留单精度缓存。先完整验证再加锁替换，失败保持原流。状态必须深拷贝。
4. `rand` 的 FP32 取低 24 位，FP64 取相邻两字拼接的低 53 位。小张量和非连续正态
   填充每对使用 4 个字并缓存一个正态量。连续长度 `n>=16` 的尾块覆盖最后 16 个结果。
   当 `n%16!=0`，FP32 消耗 `n+16` 个字，FP64 消耗 `2*(n+16)`，
   FP16/BF16 消耗 `floor(n/16)*16+16` 个字。用 `n=17` 和下一次 `rand`
   一起测，能发现仅从正态样本误差看不出来的错误。
5. 下一步优化建议先做 `DrawWords` 的无逃逸路径。证明 `uint[]` 只被本次分布调用读取，
   浮点按 16 个元素变换，FP32/FP64 的最后一块在尾部未对齐时先跳过多余
   `n%16` 个样本。不可越过 `Enter/Leave` 重排游标。若改用 GPU counter RNG，
   建议用单独的 `(seed, subsequence, offset, count)` 状态版本和捕获重放测试；
   保留这一版本的 5056 字节 CPU 反序列化入口。

验收用 `cargo test --test torchsharp generator`、[TorchGenerator](../tests/gpu/TorchGenerator.csxx)
和 `tools/verify_torchsharp.py ... --group generator_sequences`。两个 worker 各取
4097 个元素，应当恰好匹配串行两次调用之一，最终状态逐字节相同。

## tile-rs 第 31～33 例的选词和验证

对照 [公开手册](https://yijunyu.github.io/ascend-rs-docs/zh/print.html) 的
`sample_top_p_tile`、`speculative_decode_tile` 和 `mtp_draft_head_tile`。
应用入口在 [TorchSampling](../examples/TorchSampling/Program.csxx)，
参数检查在 [Sampling.csxx](../libraries/TorchSharp/Sampling.csxx)，
提交逻辑在 [DeviceSampling.csxx](../libraries/TorchSharp/DeviceSampling.csxx)，
内核在 [Kernels.csxx](../libraries/TorchSharp/Kernels.csxx)。这里有三个值得移进编译器的优化。

### 1. 证明固定大小的私有数组可标量替换

`SampleTopP` 取 `V<=256`。SIMT 以 32 个线程处理一行，每个线程持有 8 个值和
8 个索引。`slot*32+lane` 是逻辑位置。对于跨度 `span` 和比较间距 `gap`，
`gap>=32` 的另一项在本线程 `slot^(gap/32)`，其余通过 `__shfl_xor_sync` 取值。
位于上升段或下降段、当前位置是否在比较对的低位共同决定选较早项还是较晚项。
无效项用 ID -1 标识，必须排在所有有效项后，包含被遮蔽的负无穷。

现在 [emit/body.rs](../src/gpu/emit/body.rs) 把 `B::StackBytes` 翻成固定长度
局部数组。建议先在 HIR 上收集指针逃逸和所有下标。遇到 `capacity<=8` 且所有访问
都是 `slot`、`slot^constant` 的循环，生成 `slots=1/2/4/8` 四种特化，把
`span, gap, slot` 的常量循环展开。分支以整组共享的 `width` 选择。每个
`v0..v7` 及 `id0..id7` 只保留 SSA 值，用 `select` 交换；`gap<32` 的所有
线程都会执行相同数量的 shuffle。不能把 shuffle 移进依赖于 lane 的分支。
A2/A3 的 SampleTopP 用分块 DMA 将不同行分配给多个 AIV 核，每行仍用两个 256 项数组，共 2048 字节。不要套用 8 槽策略。SampleOrdered 仍走标量回退。
验收时检查 PTX 的 `ld.local/st.local` 和 ptxas 对该入口报告的寄存器、溢出量。
仅凭设备源码有 `stackalloc` 无法判定最终是否落本地内存。

### 2. 给有序扫描保留数值语义和别名边界

宽词表在 [DeviceRanking](../libraries/TorchSharp/DeviceRanking.csxx) 共用
`OrderColumns`。输入占槽 0、1，双缓冲用槽 2、3。最终一轮交换后，当前缓冲
为 `int32 order`，另一缓冲复用为 `float32 cdf`，容量各为 `rows*V*4`。
同一流有先后关系，无需读回。若做跨流调度，旧缓冲最后一次读取完成后才能改作 CDF。
SIMT 的每段使用 shuffle 上扫，段间保留补偿项 `e`，
`part=v-e, next=sum+part, e=(next-sum)-part`。这段不能带 `reassoc` 或
`fast`，也不能代数化简掉 `e`。一行所有线程写完后再做屏障和两次二分查找。
第一次找最短前缀 `cdf>=p*total`，第二次在其中找 `cdf>u*cdf[last]`。
回归 `V=4097`，第 `i` 项为 `((i*31)%53-26)/8`，温度 0.75，`p=1`，
`u=0.993f`。AIV 朴素累加得 502.88040，双精度参照 502.87548，差值让 ID 从
2767 变为 2714。修复后正确 ID 为 2767。带负无穷掩码、相等值、255/256/257 列、
151936 列和非零行偏移都应覆盖。

### 3. 让区间信息和存储生命周期独立

`VerifyDraft` 先比较 `0<=draft[row]<V`，再窄化为 int 并访问目标概率。
非法 ID 无条件退回有效 argmax。两个选词内核保证输出属于 `[0,V)`，因此可以给
`StorageVersion.IndexLimit` 写入上界，让后续 embedding 跳过 CPU 索引扫描。
任意别名写都要清除这个证明。`mtp_draft_head` 复用已有批量矩阵乘法，4 个左侧
批偏移均为 0，右侧偏移为 `i*D*V`。反向对左侧贡献求和。

[DisposeScope](../libraries/TorchSharp/DisposeScope.csxx) 扩容时把仍被流引用的
旧槽挂到当前帧的 `RetiredScratch`。新容量至少为旧容量两倍，退休容量总和小于
当前容量。计入 `DeviceScratchBytes` 和峰值，等同流已有同步或作用域关闭后再回收。
内存不足时先等待再按精确需求重试，其他错误原样上报。CANN 的
[207001](https://www.hiascend.com/doc_center/source/zh/CANNCommunityEdition/800alpha001/devguide/maintenref/troubleshooting/CANN%208.0.0.alpha001%20%E6%95%85%E9%9A%9C%E5%A4%84%E7%90%86%2001.pdf#page=42)
与 CUDA 的 2 分开判断。计数器只能证明没有显式流同步。厂商 `malloc/free`
可能内部等待，性能验收要用设备 profiler。测试见 [TorchSampling](../tests/gpu/TorchSampling.csxx)。

## torch.Size、广播和坐标视图

[Size.cs](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Size.cs)
的常用调用依赖值类型索引器、元组转换和枚举模式。
`libraries/TorchSharp/Size.csxx` 复用 CSharpX 的普通结构体和运算符。
`long[]` 构造时复制，`Size` 自身的赋值保留数组标识，`==` 比较这个标识。
`Size.Empty` 以每线程空数组表示标量维度，`numel()` 返回 1。
`zeros`、`ones`、`empty`、`rand`、`randn` 也接受 Size。`expand` 的
`isImplicit` 作为接口参数保留，当前梯度图没有 JIT 的隐式展开标记。

- `broadcast_shapes` 从最后一维合并，0 与 1 合并得到 0。`broadcast_tensors`
  现返回 `IList<Tensor>`，支持 Count 和索引。参见[集合接口实现](gpu-compiler-next.zh-CN.md#p084泛型列表接口与数组视图)。
  含托管引用的 `ReadOnlySpan<Tensor>` 仍需补齐。
- `unflatten` 在原单轴大小上推断 -1，独立检查该轴，避免其他轴长度为 0 时接受错误形状。
  普通调用支持 PyTorch 的负轴，命名形式替换单轴并验证重名。`nn.Unflatten` 可放入
  Sequential。拆分和 reshape 共用步长计算与视图反向路径。
- `Grid.csxx` 里 `meshgrid` 对标量和向量建立视图，xy 模式只交换前两维的位置。
  `cartesian_prod` 使用 ij 顺序，把各坐标按行展平后堆成列。这两种方式复用源张量
  的轴索引，不经 float 转换。测试含超过 2⁵³ 的 Int64。
- `tests/gpu/TorchSize.csxx` 覆盖整数、元组、数组、Span、命名轴和失败路径。
  `tools/verify_torchsharp.py --group shapes_and_grids` 对照 PyTorch 2.14，
  19 个张量、397 个值，检查非连续输入、步长和梯度。本机原生与 GPU CPU 模型均逐值相同。

## CUDA 设备控制与 CANN 9.2 的调用顺序

[CUDA 12.6](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html)
和 [CANN 9.2 设备管理](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/04_device_management.md)
中名称接近的 API 有不同的 ABI。实现见 `runtime/gpu/DeviceControl.csxx`。
`cudaDeviceGetPCIBusId(buffer,len,device)` 到昇腾要把 device 放到首位，
反查则把 `out int device` 从首位移到末尾。后者接受完整的 12 字符 PCI 地址。
`cudaGetDeviceProperties` 遇到非 PCIe 拓扑仍返回其他字段。专用查询保留原始错误。

1. `cudaDeviceGetLimit(out ulong value,int limit)` 对应 `aclrtDeviceGetLimit(int kind,out ulong value)`。
   `cudaLimitStackSize=0` 映射 0，`cudaLimitPrintfFifoSize=1` 映射 4。
   CANN 的值 1 是 SIMT 分歧栈。不能直接透传 CUDA 枚举。
2. `Cuda.StartAscend` 将配置放在 aclInit 成功和第一次选卡之间。同一进程中再配置
   不会保证当前活动设备立即采用新值。不能为了配置静默 reset，已有流、事件、显存均可能失效。
   CUDA 的限制跟随当前上下文，先选卡再设置。A2/A3 的逐核 SIMD 配置不能映射为逐线程 SIMT 栈。
3. `tests/gpu/ascend_abi.c` 验证初始化失败的引用数、调用顺序、64 位输出、BDF 变体和无 PCI 的错误。
   `tests/gpu/cuda_devices.c` 含 12.6 头文件原型对照。`tools/verify_cuda_layout.py`
   此时覆盖 15 种结构、153 个字段和 308 个常量。
4. 设备 API 缺失时需要在编译器的 SDK 探测阶段区分“没有符号”和“符号存在但不支持机型”。
   后续可把 `EntryPoint`、目标 SDK、最低版本和可选标记写进 FFI 清单，
   针对 9.2 和旧版分别跑仅链接的测试。先缓存动态装载结果，再判断支持位，
   让可选查询失败只影响调用处。当前直接链接要求厂商库具备所引用的符号。
