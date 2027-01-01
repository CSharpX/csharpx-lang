# CSharpX 编译器待办与验收程序

在 `experiment/csxx-cuda-ascend` 上动手时先读这里。[分项记录](gpu-compiler-next.zh-CN.md) 与[历史设计](gpu-compiler.zh-CN.md)包含已合入的工作。下文的类型名和函数名，凡标注“建议新增”的均为设计提案。探针统计指代码能否通过检查。实卡验证需另跑。

## 当前阻塞点

| 顺序 | 谁来做 | 具体交付 | 通过条件 |
|---|---|---|---|
| 1 | 主机编译器 | `System.Array` 引用、元素类型凭据和秩检查 | `array_reference` 输出 11，错误类型抛异常，原矩阵和转换结果共享写入 |
| 2 | 主机编译器 | 三维及以上矩形数组、动态秩创建 | `array_rank_three` 输出 4，`TensorAccessor<T>.ToNDArray` 可保留秩复制 |
| 3 | 主机编译器 | `object` 根类型、虚槽、装箱和拆箱 | `boxed_equals` 输出 True，`Equals(object)` 覆盖和泛型调用一致 |
| 4 | 设备编译器 | Tile 归约与矩阵布局、AIV 活跃区间 | 生成计划可解释，消除中间搬运，显式保留别名与独立舍入限制 |
| 5 | 设备运行时和硬件验证 | 明确 FP64 与跨网格原子能力边界 | 对不具备能力的目标保留诊断，对实卡记录执行与误差 |

加入矩阵连乘和数组探针后，64 个相同探针中 NVIDIA 通过 61，Ascend SIMT 通过 60，A2、A3 各通过 59。主机端的前三项在四个目标中均未通过。3.1 的三项均已通过。`gpu_double` 在昇腾上被拒绝。`gpu_address` 在 A2/A3 上测试跨网格原子，当前拒绝是预期行为。框架 API 进度见[声明清单](gpu-api.zh-CN.md)，样例见 [tile-rs 对照](gpu-tile-rs.zh-CN.md)。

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
三个完整示例已分别通过 Roslyn 5.9 与 .NET 10 的编译和执行，注释为参照输出。它们在当前 CSharpX 上仍是待实现的目标。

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

当前的 `CSXX2017` 来自把 `System.Array` 当作静态类。不要删掉 [stdlib/ArrayOps.csxx](../stdlib/ArrayOps.csxx) 的静态泛型函数。以下改动可以作为一个独立提交。

1. 在 [src/ast.rs](../src/ast.rs) 建议新增 `Type::ArrayBase`。保留 `Type::Array(T)` 和 `Type::Matrix(T)` 的精确元素类型。绑定类型名时把 `System.Array` 解析到基类类型，静态成员查找仍走旧的 `Array.Copy/Fill`。对 `new Array()` 和擦除后的直接下标给出编译错误。
2. [src/sema/interfaces.rs](../src/sema/interfaces.rs) 的 `convert` 加入从向量和矩阵到基类的引用转换，IR 沿用同一引用和所有者。反向转换必须显式，建议新增 `CheckedArrayCast(value, element, rank)`。在 [overloads.rs](../src/sema/overloads.rs) 的 `better` 中保留精确匹配优先，测试 `F(float[,])`、`F(Array)`、`F(object)`。`null` 按候选类型之间的可转换性定优先级，无关数组类型保持歧义。
3. [runtime/csxx.c](../runtime/csxx.c) 的 `Array` 已有对象头、长度、秩、步长和 GC 描述。建议在 `data[]` 前增加元素类型凭据，先按特化后的精确类型分配模块内唯一标识。不能用元素字节数或 GC 布局当类型凭据，`float` 和 `int` 都占 4 字节。跨模块时先对规范化的完整类型名和类型实参做驻留，不能直接比较不同模块内的序号。第一阶段只支持元素完全相等。引用数组协变需要另做每次写入的类型检查。
4. [src/llvm.rs](../src/llvm.rs) 分配数组时现有调用是 `csxx_array`、`csxx_matrix`。建议增加带类型参数的入口，保留旧 ABI 的包装，并同步 [library.rs](../src/llvm/library.rs) 中的声明。逐个检查来自字符串、数组池、异步任务、队列和原生接口的数组，不能让无标识的数组绕过类型检查。同步 [gc.rs](../src/llvm/gc.rs) 的 `reference_layout`、临时根、闭包字段和返回值。复核 [bounds.rs](../src/llvm/bounds.rs) 的 `array_storage` 与数据偏移。检查 `CSXX_CACHE_ABI` 是否随布局变化失效。
5. 运行时转换的顺序为下方伪代码。不要修改源对象的类型标签。`as` 在不匹配时给 null，显式转换通过现有异常机制报告错误。

```text
if p == null                     return null
if kind(p) != array              fail
if rank(p) != required_rank      fail
if element(p) != required_type   fail
return p
```

加测强制 GC 跨越 `Array a = Make();` 和后续转换的情况。`byte[]`、`bool[]` 不能互转；`int[,]` 与 `int[][]` 不能互转。验证 `Array.Copy` 仍选择原来的泛型重载。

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

- [parser/aggregates.rs](../src/parser/aggregates.rs) 的 `array_type`、`new_array`、`index` 目前有一维和二维专用路径。建议保留快路径，新增 `RectArray(Box<Type>, rank)`、`NewRect(element, lengths, init)`、`RectIndex(base, indices)`。秩由同一个方括号内的逗号数加一决定。`T[,][]` 与 `T[][,]` 保留嵌套顺序。
- [sema/aggregates.rs](../src/sema/aggregates.rs) 中逐个绑定长度和坐标，校验秩、坐标数及嵌套初始化器各层长度。按源顺序求值且每个表达式仅一次，读、普通赋值、复合赋值和 `ref` 取址共用同一地址计算。泛型替换、类型名编码、`is`、`typeof`、重载和诊断都要含秩。
- 运行时建议新增 `csxx_rect(rank, lengths, stride, layout, element)`。先验证**每一维**非负，再处理空维。存在零维时总长度为 0 并保留所有维度。否则乘法前检查 `n > INT32_MAX / extent`，再校验头部、维表、对齐填充及数据字节之和不溢出。维表与数组共生命周期，不能保存调用方栈地址。保持 `Array.rows/pool_state` 联合字段在向量上的原有语义。`csxx_dimension` 现只处理秩 1、2，需要扩展。
- LLVM 先求值全部坐标，再逐维执行 `(uint)index >= (uint)extent` 检查，成功后按 `flat = flat * extent + index` 展开。只检查最终扁平下标会把 `a[0,3,0]` 错写为 `a[1,0,0]`。经 `bounds::array_storage` 取当前存储，结合精确步长寻址。维表和填充不能进入元素扫描区域。
- 给 [TensorAccessor.csxx](../libraries/TorchSharp/TensorAccessor.csxx) 提供动态秩、静态元素类型的数组分配和按逻辑位置写入。`ToNDArray` 对转置、切片、空维和非零偏移分别创建独立副本。测试修改返回数组不影响张量，释放张量后副本仍有效。顺序和标量返回行为按锁定的 TorchSharp 源码核对。

[上游 TensorAccessor](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Utils/TensorAccessor.cs#L59) 的标量返回长度为 1 的 `T[]`。其余输入保留各维长度。可先把 `Array.CreateInstance(typeof(T), lengths)` 的元素类型在泛型特化后静态确定，再单独处理动态 `System.Type`。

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

1. 在 [parser.rs](../src/parser.rs) 的 `ty` 和限定名绑定中将 `object` 与 `System.Object` 规范化为同一根类型。`object.ReferenceEquals` 继续按静态调用处理。拒绝 `Span<T>`、栈地址和含借用字段的值逃逸到堆。先完成引用类型到根类型的赋值、返回、参数和空值路径。
2. 为引用根类型建立 `Equals(object)`、`GetHashCode()`、`ToString()` 的虚调用入口。让已声明的覆盖占用相应槽位，区分 `new` 隐藏与 `override`。接口和类的别名应指向同一实例，默认相等按身份比较。检查 [src/llvm/objects.rs](../src/llvm/objects.rs) 的 `is_instance` 和 `instance_tag`，只有适用的实例才有类标签。数组、字符串及特殊运行时对象不能按普通类布局解引用。`Object.identity` 是对象身份，不能当作类型号。
3. 建议新增 `BoxValue(type, value)` 与 `UnboxExact(type, ref)`。装箱复制值并登记内部引用的 GC 描述，引用类型直接传递。`Nullable<T>` 空值传 null，有值装箱 T。拆箱核对精确类型，`(long)(object)17` 抛 `InvalidCastException`，空值拆到非空值类型抛 `NullReferenceException`。对 `T` 等开放类型待特化后选择路径。仅在能证明无身份观察、无逃逸且虚调用目标唯一时消除装箱。
4. [TensorAccessor<T>](../libraries/TorchSharp/TensorAccessor.csxx) 接入 `Equals(object)` 后增加强类型重载与覆盖共存测试。实测 `object` 静态接收、泛型约束调用、不同元素类型、同值不同步长、NaN 和释放后的访问。上游用数据地址相同作捷径，CSharpX 的快照语义需分开验收，不能持有悬垂指针。

```sh
cargo test --locked --offline --test memory --test objects --test object_gc --test collection_gc --test exception_gc --test generics --test torchsharp
```

### 3.1　矩阵接口遇到的主机语言差异

[probe_gpu_compiler.py](../tools/probe_gpu_compiler.py) 中的三个用例已在 .NET 10 和 Roslyn 5.9 上检查。分别输出 6、8、49。

- `ilist_interface` 已通过。先移植 [接口索引器解析](../src/parser/declarations.rs)、[继承查找](../src/sema/indexers.rs) 与 [接口声明](../stdlib/ListInterfaces.csxx)，再接入 [集合参数转换](../src/functional/arguments.rs) 和 [类型投影](../src/functional/types.rs)。[接口测试](../tests/compatibility/match/interface_index.csxx) 及[集合测试](../tests/compatibility/match/list_interfaces.csxx) 分别检查继承和重载选择。[张量测试](../tests/gpu/TorchListInputs.csxx) 覆盖矩阵链与反向传播。数组通过视图共享内容，视图与数组实例的引用身份仍不同。
- `wide_array` 已通过。移植 [aggregates.rs](../src/sema/aggregates.rs) 的 `array_operand`、`array` 和 `index`，以及 [sema.rs](../src/sema.rs) 的 `NewMatrix` 与 `Cell` 分支。只改变数组维度和数组下标，字符串、Span 和自定义索引器继续按各自签名处理。[对照程序](../tests/compatibility/match/wide_array.csxx) 检查隐式转换、复合赋值、异常与求值顺序。数组总元素数仍受 Int32 限制。超宽矩形下标的策略见 [P0.83](gpu-compiler-next.zh-CN.md#p083宽整数数组维度与下标)。
- `outer_method_group` 已通过。将 [namespaces.rs](../src/namespaces.rs) 的 `lexical_methods` 与 `static_value_owner` 一同移植，保持 `static_value` 对词法作用域的限定早于方法组推断与委托转换。[正例](../tests/compatibility/match/outer_method_group.csxx) 覆盖重载、继承、遮蔽、委托相等和泛型参数捕获。[反例](../tests/compatibility/reject/outer_instance_group.csxx) 仍应报告 CSXX2017。

## 4　设备编译器与 tile-rs 的对应改动

[33 个公开计算样例](gpu-tile-rs.zh-CN.md)用同一套 `.csxx` 实现。[逐项调用表](gpu-tile-dispatch.zh-CN.md)把已经测得的 CPU 后端提交与静态设备计划分列。可以用它作为下面优化的基线。参考的是 [tile-rs](https://github.com/yijunyu/tile-rs) 的[公开文档和样例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)，未审阅非公开的 Rust 后端实现。

### 4.1　标量辅助函数进入 Tile IR

实验分支已实现首版，合并时连同 [helpers.rs](../src/gpu/tile/helpers.rs) 和 [TileHelpers.csxx](../tests/gpu/TileHelpers.csxx) 一起移植。实现与检查点见[分项记录 P0.78](gpu-compiler-next.zh-CN.md#p078纯标量辅助函数内联)。

下一步建议给 `Value` 附上调用位置链，用于展示“入口行 → 辅助函数行 → 被引用的节点”。当前节点只记录行号，同一辅助函数在不同位置被内联后很难追溯来源。保留调用点和定义点，命中缓存时向来源列表追加位置，无需复制计算节点。用两个调用点共享一次 `Square` 验收。扩展到归约时，先在 `TileRowSum` 之前允许逐元素的纯变换，沿用相同的浮点控制与别名限制。未证明归约顺序一致时不要跨归约边界重排算术。

### 4.2　矩阵布局与广播

实验分支已支持左右任意一侧或两侧同时转置，详见[分项记录 P0.79](gpu-compiler-next.zh-CN.md#p079矩阵转置与批偏移)。[TorchDevice.PhysicalMatrix](../libraries/TorchSharp/Device.csxx) 要求交换末两轴后连续。不能把 [B,K,M] 看成 [K,B×M]，在使用共享 2D 权重时必须保留转置矩阵的批轴。

下一步是避免部分批广播和带行填充的视图触发多次提交或打包。建议增加描述符，字段包括元素偏移、逻辑 M/K/N、两个矩阵步长、各批轴长度和批步长，按元素计数。对输出批索引从末轴起重复做 div/rem，输入轴长为 1 时偏移增量为 0。检查物理容量时用受检的 64 位算术分别累计每个输入各维的 `(size-1)*stride`。零维提前返回，负步长单独计算最小位置。禁止输出与读取范围部分相交。先在 CPU 模型和 MLIR 实现，对照 [verify_torchsharp.py](../tools/verify_torchsharp.py) 的 `matmul_layouts`。验收 [2,1,3,5] × [1,3,5,7] 的六个结果矩阵、反向归约和切片偏移，检查一次启动且不展开输入。ACLNN 要确认目标版本支持相应布局，无法表达的形状保留逐批调用。

### 4.3　A2/A3 的片上缓冲区

实验分支已实现保守的阶段活跃区间、同类型槽复用和归约实参复用。见 [liveness.rs](../src/gpu/emit/body/wave/liveness.rs) 和[分项记录 P0.80](gpu-compiler-next.zh-CN.md#p080aiv-临时存储复用)。当前将整个含同步的循环视为一个区间。模型里的混合内核每线程由 80 字节降到 64，逻辑 block 上限由 800 提高到 1024。这个结果不说明真实计算核的并行度。

下一步可以缩小循环内的保守区间。先建立带条件边、回边的阶段图，记录 use 和 def。按 `liveOut[b] = union(liveIn[s])` 和 `liveIn[b] = use[b] ∪ (liveOut[b] − def[b])` 逆序迭代至不动点。条件写不算所有路径都执行的定义。实参求值、间接写和最后的集体操作结束之前保留旧值。将每个阶段的干涉图按相同类型和地址空间分组。只在能证明所有路径都先写后读时把循环临时量降成单个标量。用 `Vote` 的重复投票、`Recycle` 的跨迭代值与被取地址的变量验收，比较 `gpu plan` 的当前基线，并保留超限诊断和错误码 9。

## 5　真机准入与性能记录

- `gpu_double` 必须区分主机 FP64 存储和设备 FP64 运算。当前三个昇腾目标拒绝该设备探针。只有工具链、芯片和数值测试都满足后才开放对应能力。不得静默改为 FP32。
- `gpu_address` 的地址表达式已支持。A2/A3 串行模拟的原子操作只在单个独占网格内成立。`GridExclusive()` 是调用方对目标内存独占的保证。共享指针、跨流写入、并发网格不能由编译器擅自添加此标记。
- 实卡记录至少包括提交号、硬件、驱动、CUDA 或 CANN 版本、输入形状、dtype、逻辑布局、实际入口、预热次数、同步点、P50/P95、峰值显存、传输字节、最大误差和首个失败坐标。异步执行需在测量终点等待目标流。关掉 trace 再测吞吐。未执行的目标登记为未测。

数值对照使用安装了 NumPy 和 PyTorch 2.14 的 Python 环境。

```sh
cargo test --locked --offline --test gpu -- aiv_collective aiv_exclusive warp_ simt_collective
python3 tools/verify_gpu_dispatch.py target/debug/csxx --check docs/gpu-tile-dispatch.zh-CN.md
python3 tools/verify_gpu_tiles.py target/debug/csxx --backend cpu
python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --device CUDA --scoped --group tensor_powers --group division_modes
```

在 Linux 设备机上按[硬件执行步骤](gpu-tile-rs.zh-CN.md)分别选择 `nvidia`、`ascend`、`ascend-a2`、`ascend-a3`。CPU 后端指定逻辑 `CUDA` 设备用于验证主机提交、缓冲区和数值，不能代替任何一张实卡。
