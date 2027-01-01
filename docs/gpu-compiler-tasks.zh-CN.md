# CSharpX 编译器待办与验收程序

在 `experiment/csxx-cuda-ascend` 上动手时先读这里。[分项记录](gpu-compiler-next.zh-CN.md) 与[历史设计](gpu-compiler.zh-CN.md)包含已合入的工作。下文的类型名和函数名，凡标注“建议新增”的均为设计提案。探针统计指代码能否通过检查。实卡验证需另跑。

## 当前阻塞点

| 顺序 | 谁来做 | 具体交付 | 通过条件 |
|---|---|---|---|
| 1 | 主机编译器 | `System.Array` 引用、元素类型凭据和秩检查 | `array_reference` 输出 11，错误类型抛异常，原矩阵和转换结果共享写入 |
| 2 | 主机编译器 | 三维及以上矩形数组、动态秩创建 | `array_rank_three` 输出 4，`TensorAccessor<T>.ToNDArray` 可保留秩复制 |
| 3 | 主机编译器 | `object` 根类型、虚槽、装箱和拆箱 | `boxed_equals` 输出 True，`Equals(object)` 覆盖和泛型调用一致 |
| 4 | 设备编译器 | Tile 内联、归约与矩阵布局、AIV 活跃区间 | 生成计划可解释，消除中间搬运，显式保留别名与独立舍入限制 |
| 5 | 设备运行时和硬件验证 | 明确 FP64 与跨网格原子能力边界 | 对不具备能力的目标保留诊断，对实卡记录执行与误差 |

在 `ee34b03` 的编译器上复测 57 个相同探针。NVIDIA 通过 54，Ascend SIMT 通过 53，A2、A3 各通过 52。前三个是共同失败项。`gpu_double` 在昇腾上被拒绝。`gpu_address` 在 A2/A3 上测试跨网格原子，当前拒绝是预期行为。框架 API 进度见[声明清单](gpu-api.zh-CN.md)，样例见 [tile-rs 对照](gpu-tile-rs.zh-CN.md)。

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

## 4　设备编译器与 tile-rs 的对应改动

[33 个公开计算样例](gpu-tile-rs.zh-CN.md)用同一套 `.csxx` 实现。[逐项调用表](gpu-tile-dispatch.zh-CN.md)把已经测得的 CPU 后端提交与静态设备计划分列。可以用它作为下面优化的基线。参考的是 [tile-rs](https://github.com/yijunyu/tile-rs) 的[公开文档和样例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)，未审阅非公开的 Rust 后端实现。

### 4.1　标量辅助函数进入 Tile IR

入口是 [src/gpu/tile.rs](../src/gpu/tile.rs) 的 `Builder::value`、`E::Call`。当前已有加载、行广播、交错门、算术、数学内建和写回节点。建议在这里处理已特化的纯标量辅助函数。

- 先在调用者环境按从左到右的顺序求值实参。每个实参保存一个 `Value`。用被调用函数的形参和局部槽编号创建新的环境，不能让两个函数的局部变量编号碰撞。
- 首版只放行 `float` 形参与返回值、直线局部绑定和一次返回。对指针读写、原子、屏障、循环、递归、多出口和无法判断副作用的调用给出定位到被调用方法的错误。限制深度与发出的总节点数。成功或失败返回时都恢复环境。
- 允许同一输入值被多次引用。做公共子表达式消除时以操作码、顺序操作数、布局和浮点控制为键。禁止把 `a*b+c` 自动替换成 FMA，也不能删除刻意保留的乘法舍入。`powf` 对接近 1 的底数很敏感，见[分项记录](gpu-compiler-next.zh-CN.md) P0.75。
- 验收 `Square(TileLoad(x))` 只读一次，嵌套同名局部变量输出正确。故意加入一次写入必须拒绝。对齐长度以及 1、31、33、255、257 的尾块都对照直接展开版本，检查 `gpu plan` 中的参数读写集。

### 4.2　矩阵布局与广播

从 [TorchDevice.Run](../libraries/TorchSharp/Device.csxx) 的 `transposeRight` 路径开始。左操作数 `stride(-2)==1 && stride(-1)==rows` 且交换末两轴后连续时，可携带转置位和物理基址。逻辑 M、K、N、批偏移和实际 leading dimension 必须分开。批大小为 1 的输入可广播，批偏移为 0。遇到重叠、复杂步长或非单位内轴时保留通用实现。

建议先在 CPU 后端加入 `AᵀB` 与 `AᵀBᵀ` 的寻址验证，再映射到 NVIDIA 与 ACLNN。验收 `M=3,K=5,N=7`、批广播、切片带偏移及 K=0，比较结果与两侧梯度。成功优化的连续转置场景应消除对应 `Gather32` 和临时显存，不能把搬运转移到主机。用 [TorchTiles](../examples/TorchTiles/Program.csxx) 和循环层梯度作为负载。

### 4.3　A2/A3 的片上缓冲区

[src/gpu/emit/body/wave.rs](../src/gpu/emit/body/wave.rs) 的 `Wave::flush` 是逻辑 lane 阶段边界。建议给每次 flush 编号，区分同一阶段的局部标量、跨阶段的每 lane 槽、跨 warp 的共享存储和数学工作区。

1. 在结构化语句上求每个阶段的 use、def 和后继。`liveOut[b] = union(liveIn[s])`，`liveIn[b] = use[b] ∪ (liveOut[b] − def[b])`。循环回边迭代到不动点，条件分支合并取并集。
2. 地址逃逸、别名写、等待集体操作和嵌套调用尚未完成时延长生命周期。指针地址空间、大小、对齐和活跃区间均兼容时才复用槽。单阶段标量优先留作局部变量。
3. [aiv_warp.hpp](../runtime/gpu/aiv_warp.hpp) 的掩码、投票和部分 warp 语义保持不变。输出每个内核的优化前后峰值与可并行 warp 数。超预算继续报错。验收含循环、指针实参、三维线程块、部分掩码、函数嵌套和 1024 个逻辑线程。不能靠缩小逻辑线程块通过测试。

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
