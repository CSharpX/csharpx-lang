# CSharpX 编译器待办与验收程序

在 `experiment/csxx-cuda-ascend` 上动手时先读这里。[分项记录](gpu-compiler-next.zh-CN.md) 与[历史设计](gpu-compiler.zh-CN.md)包含已合入的工作。下文的类型名和函数名，凡标注“建议新增”的均为设计提案。探针统计指代码能否通过检查。实卡验证需另跑。

[昇腾 801 清单](gpu-ascend-unsupported.zh-CN.md) 逐项记录平台契约、硬件语义和实现缺口。19 项直接返回与 2 项固定转调均经主机替身验证。另有条件失败路径。

## 当前阻塞点

| 顺序 | 谁来做 | 具体交付 | 通过条件 |
|---|---|---|---|
| 1 | 主机编译器集成 | 移植实验分支 `object` 实现，检查对象身份与 GC 描述 | 第 3 节实例、3 个正例和 4 个反例与 Roslyn 一致 |
| 2 | 设备编译器 | Tile 归约与矩阵布局、AIV 活跃区间 | 生成计划可解释，消除中间搬运，显式保留别名与独立舍入限制 |
| 3 | 设备运行时和硬件验证 | 明确 FP64 与跨网格原子能力边界 | 对不具备能力的目标保留诊断，对实卡记录执行与误差 |

NVIDIA、Ascend SIMT、A2 和 A3 各通过 65/65 个现有探针。包括 `boxed_equals` 在内的主机探针现已全部通过。`gpu_double` 在昇腾上由 CSharpX 软件双精度实现。`gpu_address` 在 A2/A3 上使用单字原子写回。探针统计的是语义检查和代码生成，硬件执行另计。框架 API 进度见[声明清单](gpu-api.zh-CN.md)，样例见 [tile-rs 对照](gpu-tile-rs.zh-CN.md)。

```sh
cargo build --locked --offline
for target in nvidia ascend ascend-a2 ascend-a3
do
  python3 tools/probe_gpu_compiler.py target/debug/csxx --backend "$target" --json > "target/probe-$target.json"
done
python3 - <<'PY'
import json, pathlib
for target in ('nvidia','ascend','ascend-a2','ascend-a3'):
    rows = json.loads(pathlib.Path(f'target/probe-{target}.json').read_text())
    print(target, sum(x['ok'] for x in rows), len(rows))
    for x in rows:
        if not x['ok']:
            print(x['case'], x['source'].strip(), x['diagnostic'])
PY
```

探针源文件在 [tools/probe_gpu_compiler.py](../tools/probe_gpu_compiler.py)。下面的代码分别保存为独立 `.csxx` 文件，用 `target/debug/csxx run <文件> --release` 执行。正例和异常路径都需要加入回归。
三个完整示例已分别通过 Roslyn 5.9 与 .NET 10 的编译和执行，注释为参照输出。静态多维数组示例也通过了当前 CSharpX。

## 1　数组基类的类型擦除与受检转换

```csharp
using System;
float[,] source = new float[2, 3];
Array erased = source;
((float[,])erased)[1, 2] = 17;
Console.WriteLine(source[1, 2]);                  // 17
Console.WriteLine(erased.Rank + erased.Length);  // 8
try { int[,] bad = (int[,])erased; throw new Exception(); }
catch (InvalidCastException) { }
Array empty = null;
Console.WriteLine((float[,])empty == null);       // True
```

实验分支已完成上面的引用语义。以下是移植点。

1. [ast.rs](../src/ast.rs) 增加 `Type::ArrayBase`。[namespaces.rs](../src/namespaces.rs) 区分类型位置的 `System.Array` 与静态泛型函数。`Array.Empty<byte>()` 与 `Array a = values;` 共存。普通赋值、参数、返回、泛型、相等比较和条件表达式走同一隐式引用转换。
2. [interfaces.rs](../src/sema/interfaces.rs) 插入 `EraseArray`，保持数组身份。[com.rs](../src/sema/com.rs) 生成显式转换和 `as` 的分支。空引用无条件通过。秩或元素类型不匹配时，`as` 返回 null，显式转换抛 `InvalidCastException`。模式匹配只在成功分支绑定变量。
3. [LLVM](../src/llvm/library.rs) 的 `array_element_tag` 对闭合元素类型分配当前程序的非零编号。低 31 位表示 CLI 允许的数组类型转换组，最高位区分组内原始整数类型。`is`、`as` 比较组别，张量输入检查完整编号，区分 `sbyte` 和 `byte`。Bool、Char、枚举和标称结构仍独立。相同宽度或相同 GC 布局不能证明同一类型。编号不能跨独立编译的模块或进程传递。
4. [csxx.c](../runtime/csxx.c) 把原先的 64 位元素步长字段分成 32 位无符号步长和 32 位类型编号，保留布局指针、任务代理与数据区偏移。超过 UInt32 的元素宽度不可表示。第一次擦除引用时对底层存储做原子登记，核对同一数组的后续登记。读取时先比对秩，再验证编号。工作线程必须解析代理到同一个存储。引用数组协变仍需逐次写入检查。
5. 运行 [choices.rs](../tests/choices.rs) 的 `erased_arrays`。三份 Roslyn 同源程序覆盖普通引用、类型守卫、空值、闭合泛型、动态形状与 GC 压力下的字符串元素。额外测试检查同布局不同名的结构体、锯齿与矩形、由字符串拆分返回的数组。

### 1.1　同名方法遮蔽外层字段的诊断（已改）

`torch.Tensor.bfloat16()` 遮蔽外层 `torch.bfloat16`。在 `Tensor` 类内写 `type == bfloat16` 时，Roslyn 5.9 选择方法组并报告 CS0019。此处必须写 `type == torch.bfloat16`。原有 CSXX2005 误导调用者去声明一个局部变量。

[名称检查](../src/sema/objects.rs) 的 `Checker::variable` 先保留常量、局部变量和字段的优先级。排除当前声明遮蔽后，用 `has_method` 复用继承链和可访问性检查，在普通值表达式中命中方法组则给 CSXX2025，提示调用、给出委托类型或限定成员。不要把外层同名常量当作自动回退。对委托上下文仍然先走目标类型转换，未知标识符仍报 CSXX2005。[负例和显式限定的正例](../tests/using_static.rs) 用 `cargo test --test using_static -- nested_method_group` 复现。

[赋值目标](../src/sema/aggregates.rs) 的裸名字走同一份 `named_binding` 查询，传 `require_storage = true`。在解构赋值 `(_, var b) = new R(1, 2)` 中，可访问的 `void _()` 使 `_` 不再是丢弃项。与 `Apply = 3` 命中 `void Apply()` 一样，该名字没有可写存储。Roslyn 5.9 在这两处报 CS1656，CSharpX 保留赋值位置的 CSXX2005 并明确写出方法组无法赋值。不要将方法名提前拦截，`int Apply = 1; Apply = 3;` 必须仍写局部变量。属性 setter 和委托目标的既有优先级也需要保留。复现用 `cargo test --test objects --test using_static -- underscore_lookup nested_method_group method_group_as_assignment`。

## 2　矩形数组与 TensorAccessor

```csharp
using System;
float[,,] empty = new float[2, 0, 4];
Console.WriteLine(empty.GetLength(2));  // 4
int[,,] a = new int[2, 3, 4];
a[1, 2, 3] = 23;
Console.WriteLine(a[1, 2, 3]);          // 23
try { a[0, 3, 0] = 7; throw new Exception(); }
catch (IndexOutOfRangeException) { }
```

- [parser/aggregates.rs](../src/parser/aggregates.rs) 支持按显式元素类型创建 2 至 32 维矩形数组。`Type::Matrix(element, rank)` 把秩带入泛型特化、类型推断和重载。`NewMatrix` 保存按源码顺序排列的维度表达式，`Cell` 保存完整坐标。矩形和锯齿混合的秩声明仍未开放。
- [sema.rs](../src/sema.rs) 复用 `array_operand` 检查每个维度和下标。普通赋值先求接收者与坐标，再求右侧值，最后检查地址。复合赋值在右侧求值前先读旧值。`ref`、自增和复合赋值不能重复执行坐标表达式。
- [runtime/csxx.c](../runtime/csxx.c) 的 `csxx_rectangular` 先拒绝任意负维度，再处理空维，非空时在每次乘法前做除法上界检查。3 至 32 维的长度向量紧跟元素区，不占用现有向量和矩阵的头字段。奇数字节数组必须用 `memcpy` 读写未对齐的长度。工作线程通过 `array_storage` 解析代理。`csxx_at_rank` 按轴检查再计算行主序偏移。
- [LLVM](../src/llvm.rs) 的 `dimension_vector` 在入口块分配定长 i32 坐标区，循环内复用，二阶矩阵仍调用原来的 `csxx_matrix` 与 `csxx_at2`。运行 [choices.rs](../tests/choices.rs) 可检查空轴、溢出、32 维上界、GC、共享数组、求值顺序及 [Roslyn 同源程序](../tests/compatibility/match/rectangular_ranks.csxx)。与二维一致，超大有符号下标不会丢弃高 32 位后继续写入。
- [ArrayOps.csxx](../stdlib/ArrayOps.csxx) 用 `Array.CreateInstance(typeof(T), lengths)` 的已知元素类型特化分配，长度可以是运行时提供的 Int32 数组。`Intrinsic.RectangularCopy` 带入静态步长、GC 引用布局和元素编号，动态秩必须在 1 至 32 之间。未实现动态 `System.Type`、非零下界和引用数组协变。
- [TensorAccessor.csxx](../libraries/TorchSharp/TensorAccessor.csxx) 先按逻辑下标把带偏移和非连续张量读到 T[]，再由 `Array.CopyToShape` 校验元素数并复制成对应秩的独立数组。标量和向量直接返回第一份副本。后续优化可把打包和复制合并，但不能暴露张量存储，也不能再下载一次显存。

[上游 TensorAccessor](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Utils/TensorAccessor.cs#L59) 的标量返回长度为 1 的 `T[]`。其余输入保留各维长度。

### 2.1　矩形数组的零复制视图

`Array.TryGetFlatView<T>` 是内部函数。允许基础数值、布尔值和通过第 3.3 节布局检查的无托管引用结构体。原向量匹配时直接返回，其他秩共享现有存储并分配一维头部。引用身份与底层字节的所有权独立。只有出现该内建调用或任务代理时，64 位目标才使用带 `storage` 和 `owners` 的 80 字节头。检查 [bounds.rs](../src/llvm/bounds.rs) 中的局部向量和字段快路径，必须先解析真实数据地址。仅创建本地视图不会要求每次标量读写都加原子指令。

`Length` 与 `GetLength` 保持 Int32。`LongLength` 与 `GetLongLength` 对检查后的尺寸做 Int64 扩展。`GetLowerBound` 在接收者及轴校验成功后返回 0，`GetUpperBound` 返回维度长度减一。对照 [arraybounds.csxx](../tests/compatibility/match/arraybounds.csxx) 并以 `CSXX_GC_STRESS=1` 运行 [choices.rs](../tests/choices.rs) 的 `erased_array` 测试。现阶段独立的引用数组协变仍未实现。

## 3　object 与装箱

```csharp
using System;
object x = new Box();
Console.WriteLine(x.Equals(new Box()));        // True
Console.WriteLine(x.GetHashCode());            // 1
object y = 17;
Console.WriteLine(y is int);                   // True
Console.WriteLine(y is long);                  // False
int? empty = null;
object z = empty;
Console.WriteLine(z == null);                  // True
sealed class Box {
    public override bool Equals(object other) => other is Box;
    public override int GetHashCode() => 1;
}
```

实验分支已实现上述程序。向主编译器移植时按以下依赖顺序检查。

1. [parser.rs](../src/parser.rs) 将 `object` 绑定到 `System.Object`。通过 [stdlib.rs](../src/stdlib.rs) 按需加载 [Object.csxx](../stdlib/Object.csxx)。[hierarchy.rs](../src/sema/hierarchy.rs) 只给没有显式父类的托管类挂根，跳过接口、静态类型、COM 和编译器内部类型。根类不增加字段或构造步骤。`override` 复用虚槽，`new` 单独分派。
2. [interfaces.rs](../src/sema/interfaces.rs) 对普通托管引用保留原指针。数组在上转时登记元素标签。字符串、数组不具备普通实例字段布局，[运行时](../runtime/csxx.c) 的 `csxx_object_tag` 先查 GC 对象种类，空值为 0，字符串和数组分别为 -1 和 -2，值类型使用其余负数。标记仅在本程序内有效。虚调用映射到根槽时保留原始指针，拆箱仍比较精确标记。
3. [boxing.rs](../src/sema/boxing.rs) 统一处理 `is`、`as`、受检拆箱、模式变量和可空值。[objects.rs](../src/llvm/objects.rs) 使用 `stride` 与 `reference_layout` 分配带引用描述的对象。`Nullable<T>` 空值变成 null，有值复制 T。`(long)(object)17` 抛 `InvalidCastException`，空值拆到 int 抛 `NullReferenceException`。`BoxValue` 的分配和 `UnboxValue` 的异常要同步登记到 [gc.rs](../src/llvm/gc.rs)。拒绝 `Span<T>`、ref struct、裸指针和独占的原生缓冲区。结构体内部引用由 GC 跟踪。
4. 在恢复函数缓存之后、记录相等性处理之前执行 `boxing::lower`。按本次编译用到的封闭类型生成默认比较、哈希和文本转换。不要把程序内的标签写入跨编译缓存。`Dictionary<object,T>`、`List<object>`、`HashSet<object>` 必须在根类型调用虚方法，否则两个独立装箱的 17 会得到不同键。仅在证明对象不逃逸、无身份观察且虚调用目标唯一后才能消掉堆分配。
5. [TensorAccessor<T>](../libraries/TorchSharp/TensorAccessor.csxx) 强类型比较与 `Equals(object)` 共用逻辑顺序。相等但不同步长的访问器共用内容哈希。上游哈希调用基类，实验实现保留内容哈希。不要在键存入字典后改写其底层张量。参见 [TorchData.csxx](../tests/gpu/TorchData.csxx)。当前不承诺 CLR 的所有数值哈希位模式、任意结构体自定义虚方法、COM 或异步 Task 的类型擦除。

```sh
cargo test --locked --offline --test choices -- boxed_
python3 tools/verify_compat.py --compiler target/debug/csxx --prefix boxed_
cargo test --locked --offline --test memory --test objects --test object_gc --test collection_gc --test exception_gc --test generics
cargo test --locked --offline --test torchsharp -- tensor_accessors
```

### 3.1　矩阵接口遇到的主机语言差异

[probe_gpu_compiler.py](../tools/probe_gpu_compiler.py) 中的三个用例已在 .NET 10 和 Roslyn 5.9 上检查。分别输出 6、8、49。

- `ilist_interface` 已通过。先移植 [接口索引器解析](../src/parser/declarations.rs)、[继承查找](../src/sema/indexers.rs) 与 [接口声明](../stdlib/ListInterfaces.csxx)，再接入 [集合参数转换](../src/functional/arguments.rs) 和 [类型投影](../src/functional/types.rs)。[接口测试](../tests/compatibility/match/interface_index.csxx) 及[集合测试](../tests/compatibility/match/list_interfaces.csxx) 分别检查继承和重载选择。[张量测试](../tests/gpu/TorchListInputs.csxx) 覆盖矩阵链与反向传播。数组通过视图共享内容，视图与数组实例的引用身份仍不同。
- `wide_array` 已通过。移植 [aggregates.rs](../src/sema/aggregates.rs) 的 `array_operand`、`array` 和 `index`，以及 [sema.rs](../src/sema.rs) 的 `NewMatrix` 与 `Cell` 分支。只改变数组维度和数组下标，字符串、Span 和自定义索引器继续按各自签名处理。[对照程序](../tests/compatibility/match/wide_array.csxx) 检查隐式转换、复合赋值、异常与求值顺序。数组总元素数仍受 Int32 限制。超宽矩形下标的策略见 [P0.83](gpu-compiler-next.zh-CN.md#p083宽整数数组维度与下标)。
- `outer_method_group` 已通过。将 [namespaces.rs](../src/namespaces.rs) 的 `lexical_methods` 与 `static_value_owner` 一同移植，保持 `static_value` 对词法作用域的限定早于方法组推断与委托转换。[正例](../tests/compatibility/match/outer_method_group.csxx) 覆盖重载、继承、遮蔽、委托相等和泛型参数捕获。[反例](../tests/compatibility/reject/outer_instance_group.csxx) 仍应报告 CSXX2017。

### 3.2　复数值类型和显式数组长度

下面的用例已在实验分支实现，可作为移植时的最小检查。

```cs
using System;
using System.Numerics;
const int Rows = 1 + 1;
var z = new Complex[Rows,1] {{Complex.One},{Complex.ImaginaryOne}};
Console.WriteLine((z[0,0] * z[1,0]).Imaginary);  // 1
Console.WriteLine(new int[2,0,5] {{},{}}.GetLength(2)); // 5
```

1. 在 [数组解析](../src/parser/aggregates.rs) 中，`sized_init` 复用 `matrix_elements`。`SizedInit` 保存原始维度表达式、扁平元素和每轴观察到的长度。空数组下面的轴为 `None`，不能推成零。类型推断、命名空间解析、泛型替换和迭代器遍历必须包含两个表达式列表。
2. 在 [语义检查](../src/sema.rs) 中将局部常量的环境抽出为 `local_constant`。只有同时带初始化器时才按常量 `int` 求值、拒绝负数、逐轴比对。单独的 `new T[n]` 仍接受运行时表达式。秩一回到 `array`，其余复用 `Matrix`，无需新增 LLVM 分配路径。
3. 在 [标准库注册](../src/stdlib.rs) 中加入 [Complex](../stdlib/Complex.csxx)。主机复数为两个 `double` 的值类型。不要自动把这个结构体传给设备内核。后续 Tile 优化可把交错的 `float` 对在加载后拆成两条向量，在写出前重新交错。地址按物理分量计算，最后一块分别验证实部和虚部的掩码。共轭只改变虚部符号，必须保留有符号零。
4. 执行 `cargo test --test choices`，再用 `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix complex`。把前缀换为 `explicit_extents` 和 `extent_` 可分别核对显式长度正例和六个反例。

### 3.3　复数数组和别名

`Array.TryGetFlatView<T>` 的匹配条件已经扩展到不含托管引用的结构体，包括 `Complex` 和 `(float,float)`。移植时需同时处理三处。

- [sema/collections.rs](../src/sema/collections.rs) 的 `FlatArrayView` 向 `is_unmanaged_value` 查询完整字段布局。保留标量的原始检查。不要把结构体加入 `Type::shareable_element`，那个谓词也决定工作线程里是否生成原子读写。
- [llvm/bounds.rs](../src/llvm/bounds.rs) 的两个内联寻址分支在开启 `array_views` 时都必须先解引用物理数组，再计算元素地址。分别覆盖局部变量和可变对象字段。遗漏一处时，优化后的代码会把视图头后面的内存误当成数据。
- [runtime/csxx.c](../runtime/csxx.c) 的 `csxx_flat_array_view` 复用精确元素标签、步幅和所有者计数。保持不含引用的限制。同宽的不同名结构体不能互转。执行 `cargo test --release --test choices -- flat_views erased_array` 检查结构体、元组、同宽异型、源对象离开作用域、包含托管引用的反例。

## 4　设备编译器与 tile-rs 的对应改动

[33 个公开计算样例](gpu-tile-rs.zh-CN.md)用同一套 `.csxx` 实现。[逐项调用表](gpu-tile-dispatch.zh-CN.md)把已经测得的 CPU 后端提交与静态设备计划分列。可以用它作为下面优化的基线。参考的是 [tile-rs](https://github.com/yijunyu/tile-rs) 的[公开文档和样例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)，未审阅非公开的 Rust 后端实现。

### 4.1　标量辅助函数进入 Tile IR

实验分支已实现首版，合并时连同 [helpers.rs](../src/gpu/tile/helpers.rs) 和 [TileHelpers.csxx](../tests/gpu/TileHelpers.csxx) 一起移植。实现与检查点见[分项记录 P0.78](gpu-compiler-next.zh-CN.md#p078纯标量辅助函数内联)。

下一步建议给 `Value` 附上调用位置链，用于展示“入口行 → 辅助函数行 → 被引用的节点”。当前节点只记录行号，同一辅助函数在不同位置被内联后很难追溯来源。保留调用点和定义点，命中缓存时向来源列表追加位置，无需复制计算节点。用两个调用点共享一次 `Square` 验收。扩展到归约时，先在 `TileRowSum` 之前允许逐元素的纯变换，沿用相同的浮点控制与别名限制。未证明归约顺序一致时不要跨归约边界重排算术。

#### 布尔参数控制整次启动（已实现）

1. [Tile IR](../src/gpu/tile.rs) 在 `Builder::value` 识别 `flag ? a : b` 和 `!flag ? a : b`。只允许入口参数本身，校验布尔类型、参数下标和内联深度。否定时交换两个值。纯度检查遍历两个分支，任何分支内的指针下标、原子操作、写入和同步都继续报错。
2. 节点 `Uniform(参数号, 左值号, 右值号)` 依赖两个输入，参数号没有对应的值节点。常规计算最后使用点并把所有写回结果延长到末尾，按反向拓扑序把选择节点的最后使用点传播到两个输入，之后再分配槽。`slot: null` 表示该节点只选取现有的存储。嵌套选择不能只延长一层。
3. [代码生成](../src/gpu/tile/codegen.rs) 在 A2/A3 的循环外选取 LocalTensor 句柄。两个候选表达式仍然都计算，选择本身不分配比较掩码。不要用加 0 或乘 1 模拟拷贝，会影响负零、次正规数或 NaN。[MLIR 输出](../src/gpu/tile/mlir.rs) 用 `i1` 参数和 `arith.select`。普通逐元素比较仍然用 `cmpf`。
4. [双输出例子](../tests/gpu/TileUniform.csxx) 和 [C++ 模型](../tests/gpu/tile_uniform.cpp) 复现嵌套、否定、输入输出重叠和尾部保护。`cargo test --release --test gpu -- tile_uniform` 核对所有目标计划、所有直接和传递依赖。两个输入直接选择时 `scratch_bytes=8192`，`mask_bytes=0`。混合逐元素比较时复用一块 128 字节掩码。`verify_gpu_mlir.py` 覆盖五个目标的本机执行。

后续可以对高代价分支做运行时特化。在同一布尔参数的两个取值下分别裁剪不可达节点并重算活跃区间。保留公共读写检查，入口先通过别名校验再进入相应循环。分别统计生成代码长度、活跃缓冲区峰值和单次提交总延迟，以决定是否值得增加代码量。

### 4.2　矩阵布局与广播

实验分支已支持左右任意一侧或两侧同时转置，详见[分项记录 P0.79](gpu-compiler-next.zh-CN.md#p079矩阵转置与批偏移)。[TorchDevice.PhysicalMatrix](../libraries/TorchSharp/Device.csxx) 要求交换末两轴后连续。不能把 [B,K,M] 看成 [K,B×M]，在使用共享 2D 权重时必须保留转置矩阵的批轴。

**两条批轴部分广播已通过本机验证。** [验收记录与真机步骤](gpu-broadcast-validation.zh-CN.md)对应 `[2,1,3,5] @ [1,3,5,7]`。实数 FP64、FP32、FP16、BF16 的非空设备路径保留两个独立批坐标。每次矩阵乘法使用一次矩阵入口。CPU 设备执行器实测前向加两次反向的矩阵提交为 3 次。反向仍需要独立归约。A2/A3 的四维描述符已在主机替身上验证，真机执行、设备内部搬运和性能待测。

1. **保留参数含义。** [check.rs](../src/gpu/check.rs) 的 `TileBatchMatmul`、`T`、`LeftT` 和 `BothT` 保留原来 8 参数形式，新增 10 参数形式。三个指针的元素类型必须相同。后七个参数依次为 `M,K,N,a0,a1,b0,b1`。[MatrixPlan](../src/gpu/tile/matrix.rs) 将批大小参数记录成 `[[6,7],[8,9]]`。不能把两个批维预乘后再做广播，`[2,1]` 和 `[1,2]` 乘积相等，输出却有四批。
2. **先检查再求地址。** 每轴 `x == y || x == 1 || y == 1`，输出长度 `x == 1 ? y : x`。负数及不可广播的轴即使另一轴为空也先拒绝。空输出无需取址。输出非空时先验证 `outer <= INT_MAX / inner`。对每个输入分别按实际批数验证矩阵容量。`K == 0` 不能在空指针上加偏移。SIMT 与 MLIR 对逻辑批号 `p` 求 `row=p/inner` 和 `col=p%inner`。输入 A 的矩阵编号为 `(a0==1 ? 0 : row*a1) + (a1==1 ? 0 : col)`，B 同理。MLIR 使用 64 位 `index`，每步验证上界。裸指针仍由调用方负责真实分配容量。
3. **选择目标。** [tile.rs](../src/gpu/tile.rs) 对 A2/A3 先判断 `broadcast()` 再判断 `batched()`。[AscendMm](../runtime/gpu/AscendMm.csxx) 对矩阵、单批轴、双批轴分别调用 `aclnnMm`、`aclnnBatchMatMul`、`aclnnMatmul`。逻辑形状始终保留单例轴，物理转置只交换末两轴的存储形状和步长。不得把 ACLNN 的精度策略推断成已实测的中间累加精度。厂商错误码须原样传递，失败后仍要回收工作区和描述符。
4. **保留双精度。** `Float64` 不进入三种 FP32 累加 tile。[Device.csxx](../libraries/TorchSharp/Device.csxx) 传给 [BroadcastMatmulDouble](../libraries/TorchSharp/Kernels.BroadcastMatmul64.csxx) 三个 `double*`、`m,k,n,outer,inner` 及 `shareA0,shareA1,shareB0,shareB1,ta,tb` 六个布尔标志。前三者是两个只读区和一个不重叠的写区。长度分别为 `(shareA0?1:outer)*(shareA1?1:inner)*m*k`、`(shareB0?1:outer)*(shareB1?1:inner)*k*n`、`outer*inner*m*n`。保持 `BlockRead`、`BlockWrite` 的受检乘法。编译器需在 CUDA 保留 FP64 乘加，在昇腾目标上选择软件 FP64。若无适用的实现，编译期报错。步长为 `min(65535,1+(count-1)/128)*128`。最后一轮先判断 `step>=count-p` 再累加，避免越界回绕。验收要用 `(1+2⁻⁴⁰)×1+(-1)×1`，结果必须为 `2⁻⁴⁰`。另跑 `cholesky_solves`，其双精度反向依赖此路径。整数设备调用抛 `NotSupportedException`，用户可显式 `cpu()`。
5. **后续编译器工作，尚未实现。** 先处理同一批中的带行填充切片。建议在 `MatrixPlan` 增加独立的布局变体，携带基址相对分配的元素偏移、实际分配容量、矩阵行列步长及每个批轴的步长。不要改写现有密集入口 ABI。由 [PhysicalMatrix](../libraries/TorchSharp/Device.csxx) 区分可借用、须打包和不支持的布局。对任意维度使用受检 64 位算术计算 `d=(size-1)*stride`，累计 `lo+=min(d,0)`、`hi+=max(d,0)`，起点为元素偏移。先处理空轴，再检查 `0<=lo && hi<capacity`。字节区间另验乘法及末地址回绕。输入可以共享，输出须无内部重叠，并与读取区间不相交。暂不接受无法证明的负步长输出。以 `[2,1,3,8]` 取末轴 `narrow(3,1,5)`、与 `[1,3,5,7]` 相乘为第一条验收，检查前向、广播梯度、填充区保护字与 `DevicePacks`。无证据时不能承诺消除打包。
6. **再处理三条及更多批轴。** 当前浮点路径用显式设备偏移逐批提交。建议在编译期固定秩，按尾轴到首轴展开 `div/rem`，单例轴步长置零。将同一规则用于 CPU、SIMT、MMA 和 MLIR。仅在目标 SDK 明确接受相应秩、形状及布局时提交一次 ACLNN。用 `[2,1,3,4,5] @ [1,7,1,5,6]` 对照 42 个输出矩阵，检查两个输入各自的反向求和维度、空批和溢出。单次提交不可用时给出原因，并在跟踪中保留实际路径。设备不支持的 dtype 直接诊断，不能擅自改精度或切换到主机。

### 4.3　A2/A3 的片上缓冲区

实验分支已实现保守的阶段活跃区间、同类型槽复用和归约实参复用。见 [liveness.rs](../src/gpu/emit/body/wave/liveness.rs) 和[分项记录 P0.80](gpu-compiler-next.zh-CN.md#p080aiv-临时存储复用)。当前将整个含同步的循环视为一个区间。模型里的混合内核每线程由 80 字节降到 64，逻辑 block 上限由 800 提高到 1024。这个结果不说明真实计算核的并行度。

下一步可以缩小循环内的保守区间。先建立带条件边、回边的阶段图，记录 use 和 def。按 `liveOut[b] = union(liveIn[s])` 和 `liveIn[b] = use[b] ∪ (liveOut[b] − def[b])` 逆序迭代至不动点。条件写不算所有路径都执行的定义。实参求值、间接写和最后的集体操作结束之前保留旧值。将每个阶段的干涉图按相同类型和地址空间分组。只在能证明所有路径都先写后读时把循环临时量降成单个标量。用 `Vote` 的重复投票、`Recycle` 的跨迭代值与被取地址的变量验收，比较 `gpu plan` 的当前基线，并保留超限诊断和错误码 9。

### 4.4　分块读改写和后续优化

实验分支已实现 `BlockUpdate(ptr,n)`。移植时按 [blocks.rs](../src/gpu/blocks.rs) 的 `Access::Update`、[effects.rs](../src/gpu/effects.rs) 的读写集合、[emit/body.rs](../src/gpu/emit/body.rs) 的求值顺序、[staging.hpp](../src/gpu/blocks/staging.hpp) 的缓存一致性依次接入。不要把 update 当作只写输出。调用它的线程可能读取启动前的数据。`gpu plan` 的 `launch_abi.effects` 必须同时记录读和写，资源预算每个 update 加 5120 字节。跨线程依赖、原子操作和指针逃逸不能套用此路径。

[分块声明](../src/gpu/blocks.rs) 已支持 `BlockRead(p,n,2)` 和 `BlockWrite(p,n,2)`。每个跨度以 `windows` 记录窗口数。通过 `DataCopyPad` 的基址累加每个指针的次数和字节数，读入与写回分开统计。[模型](../tests/gpu/update_model.cpp) 的 2048 点基二末级固定 1 个 AIV、4 个 block、每个 block 256 个逻辑线程、9216 字节缓冲，输入和输出各 4096 个 float。两份内核只改窗口声明。

| 测量项 | 单窗口 | 输入和输出各两个窗口 |
|---|---:|---:|
| 输入读取 | 2048 次，8388608 字节 | 8 次，16384 字节 |
| 旋转因子读取 | 2 次，8192 字节 | 2 次，8192 字节 |
| 输出写回 | 2048 次，16384 字节 | 32 次，16384 字节 |

这些是模型按请求字节统计的结果。真机另测对齐、屏障时间及吞吐。顺序访问拆分窗口可能增加调用次数，因此保留单窗口默认值。

下一步可以在 `bind` 完成直接索引校验后识别 `base + job * stride + local` 形式。先收集每个循环内按根参数分组的访存，提取步长和常量偏移。连续访问维持单窗口。两个间隔至少一页、各自连续的访问序列才尝试拆分，动态间距未知时尊重显式声明。用行主序矩阵和交错右端列补对照。只有能证明 `0 <= local < stride` 且整个区间由同一线程拥有时，才可将相邻片段合并回写。不可跨批次、尾部或交错的右端列回写未修改元素。`BlockUpdate` 读页失效前必须处理尚未落盘的写段。保持读写范围检查和指针求值次数。

```sh
cargo test --locked --test gpu -- staged_blocks block_update independent_blocks
target/debug/csxx gpu plan libraries/TorchSharp/Kernels.csxx --backend ascend-a2
```

### 4.5　用 CSharpX 实现缺失的设备内置函数

1. [prelude](../src/gpu/check.rs) 接收 `simt`。A2/A3 对目标方法注入私有静态 CSharpX 实现，跳过相应 extern 声明。同一编译单元不能再声明同签名函数。其他目标保留原有外部入口。
2. [inlined_only](../src/gpu/tile/helpers.rs) 先隐藏编译器提供的设备函数，再从普通调用者逆拓扑遍历，恢复可达的实现。若方法没有调用者，生成代码不应因此引入额外头文件、TPipe 或片上空间。
3. [fma.csxx](../src/gpu/builtins/fma.csxx) 只用整数和位重解释，保持乘积精度直到最后舍入。后续扩展 [Tile 辅助函数分析](../src/gpu/tile/helpers.rs) 时，建议为显式融合乘加增加独立的三元节点，键包含三项输入、元素类型和舍入模式。禁止用普通乘法和加法重建显式 `fmaf`。不能证明等价时回到标量实现。不要把要求独立舍入的乘法自动融合。
4. `cargo test --locked --release --test gpu -- fused_multiply_add_rounds` 核对 A2 的生成代码。`verify_gpu_ptx.py` 要求 NVIDIA 的 Fused 样例出现 `fma.rn.f32`。真机还要按相同的输入位模式分别检查次正规值、抵消和符号位。

5. [gamma.csxx](../src/gpu/builtins/gamma.csxx) 的 `tgammaf` 和 `lgammaf` 依赖软件双精度。按调用者保存隐式调用边。先判定调用者是否保留，再恢复对应的被调函数。否则任意没用到 Gamma 的内核也会引入双精度算术。`cargo test --release --test gpu -- aiv_gamma` 检查负整数两侧、正负零、反射、溢出和未引用代码消除。`cargo test --release --bin csxx -- every_scalar_math_call` 从编译器声明生成整个数学函数表。

### 4.6　移植昇腾软件双精度

1. 将 [soft64.csxx](../src/gpu/builtins/soft64.csxx) 注入昇腾私有前导声明。语义检查、泛型实例化、布局、参数捕获保持 `Type::Double`，只在设备 C++ 发射阶段改为 `uint64_t`。入口标量用 `__builtin_bit_cast`，指针按地址传递。结构体展开字段和隐式全局变量参数走同一规则。
2. 在 [check_calls](../src/gpu/check.rs) 收集显式调用时，加入 [Helpers::called](../src/gpu/soft64.rs) 返回的隐式调用边，让叶子先于使用者。将 `software_fp64` 逐级合并到入口。`inlined_only` 必须保留隐式根和依赖。纯拷贝不应引入运算函数。
3. 在 [body.rs](../src/gpu/emit/body.rs) 保留左右求值顺序，先取得左操作数类型，再区分浮点运算和整数运算。比较结果是 `bool`，仅检查结果类型会漏掉所有双精度比较。复合赋值与后置自增只取址一次。转换同时检查 `Widen` 和 `NumericCast`，从 FP64 到 Half 直接按目标尾数舍入。
4. 优化顺序建议先分析热点。用闭区间常量传播消除已知指数差的移位，保留粘滞位。除法优化可尝试一次生成多位商，须证明余数界限并分别验算刚好半个最小次正规单位、进位成最小正规数和最大有限值上溢。加乘分离时禁止融合舍入。`software_fp64` 继续在 `gpu plan` 中可见。
5. `cargo test --locked --release --test gpu -- binary64 double_precision integer_intrinsics`。其中 [分块用例](../tests/gpu/binary64_block.cpp) 用 1、2、7、32 核逆序，检查 4,099 对输入、末块、写回字节和保护字。硬件主机用 `python3 tools/verify_gpu_precision.py target/release/csxx --backend ascend-a2`，设备参数可换成 `ascend-a3`、`ascend` 或 `nvidia`。记录编译器选项，检查 FTZ、NaN 分类和负零。

### 4.7　跨网格原子写回

1. 先看 [atomic.rs](../src/gpu/atomic.rs)。从未声明 `GridExclusive` 的实际原子入口沿调用图向下查所有被调函数。需要证明原子返回值被直接丢弃，地址属于 GM，调用树中没有普通指针访问、私有取址、资源句柄或同步。条件不满足时诊断给出入口、辅助函数和行号。不得把读取旧值的 `atomicAdd` 替换成只写。
2. [发射签名](../src/gpu/emit.rs) 对两种路径共用的辅助函数传递模板布尔值。独占路径保留普通读改写和返回值。并发路径为每核分配 32 字节 VECOUT，按 [aiv_atomic_dma.hpp](../runtime/gpu/aiv_atomic_dma.hpp) 用 4 字节写回。不得补齐到 32 字节 GM 写。处理侧效应时先求地址再求数值，见 `atomicAdd(&bins[j++],j)`。
3. `cargo test --locked --release --test gpu -- atomic_dma aiv_exclusive_grid`。在两种卡上运行 `csxx gpu run examples/GpuAtomicScatter --backend ascend-a2 --release`，按设备换参数。对照多流竞争、符号边界、溢出、非正规数、末块及前后保护字。模型只能验证调度和调用约定，需在目标 SDK 编译并核实 4 字节原子写回。
4. [P0.138](gpu-compiler-next.zh-CN.md#p0138直方图混合读写与跨核心原子更新) 已实现直接 `BlockRead` 与 `BlockAtomic` 的受限组合。[块分析](../src/gpu/blocks.rs) 和启动器验证范围、对齐、溢出与别名。普通输入读取权限不会传到辅助函数。下一步才是跨函数追踪根参数和字节范围。对未知别名保留拒绝，切勿把跨流操作降为单核普通读写。

## 5　真机准入与性能记录

- `gpu_double` 的主机 ABI、原始位传递和标量软件算术已合入实验分支。见第 4 节。昇腾真机须核验 64 位整数移位、高半乘法、设备函数调用栈及 8 字节 GM 对齐。若芯片支持原生 FP64，切换前对比逐位结果和运行时间。保留软件模式，禁止自动降为 FP32。
- `gpu_address` 已在四种设备目标通过静态探针。A2/A3 的独占路径和并发原子写回适用条件见 4.7。`GridExclusive()` 是调用方对目标内存独占的保证。共享指针、跨流写入、并发网格不能由编译器擅自添加此标记。
- 实卡记录至少包括提交号、硬件、驱动、CUDA 或 CANN 版本、输入形状、dtype、逻辑布局、实际入口、预热次数、同步点、P50/P95、峰值显存、传输字节、最大误差和首个失败坐标。异步执行需在测量终点等待目标流。关掉 trace 再测吞吐。未执行的目标登记为未测。

数值对照使用安装了 NumPy 和 PyTorch 2.14 的 Python 环境。

```sh
cargo test --locked --offline --test gpu -- aiv_collective aiv_exclusive warp_ simt_collective
python3 tools/verify_gpu_dispatch.py target/debug/csxx --check docs/gpu-tile-dispatch.zh-CN.md
python3 tools/verify_gpu_tiles.py target/debug/csxx --backend cpu
python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --device CUDA --scoped --group tensor_powers --group division_modes
```

在 Linux 设备机上按[硬件执行步骤](gpu-tile-rs.zh-CN.md)分别选择 `nvidia`、`ascend`、`ascend-a2`、`ascend-a3`。CPU 后端指定逻辑 `CUDA` 设备用于验证主机提交、缓冲区和数值，不能代替任何一张实卡。
