# 给 CSharpX 编译器作者的实现顺序

实验分支 `experiment/csxx-cuda-ascend`。下面按复现程序、改动位置和验收条件拆分任务。
分支已写好的部分可直接查看 [开发记录](gpu-compiler.zh-CN.md)，无需照着重新实现。
[接口清单](gpu-api.zh-CN.md) 统计公开声明，不能替代执行测试。

## 先跑探针

```sh
cargo build --locked
python3 tools/probe_gpu_compiler.py target/debug/csxx --backend nvidia --json > target/nvidia.json
python3 tools/probe_gpu_compiler.py target/debug/csxx --backend ascend --json > target/ascend.json
python3 tools/probe_gpu_compiler.py target/debug/csxx --backend ascend-a2
```

`source` 是可单独编译的完整输入，`diagnostic` 含实际文件、行列和诊断。
要把某个探针变成 CI 门槛，附加 `--require 探针名`。检查成功还须编译并执行。
下面记录的是 `d3d25e8` 上新增十个探针的初始结果，便于在主编译器逐个对照。
GPU 探针默认包一层 `static unsafe class Kernels`。主机样例和 Roslyn 比对，
设备专用模板语法由 CSharpX 特化，按生成的具体实例验收。

| 优先级 | 探针 | 初始失败点 | 会挡住的调用 |
|---|---|---|---|
| P0 | `named_tuple` | 类型解析 CSXX1002 | `var (values, indices) = x.max(1)`、`topk`、`var_mean` |
| P0 | `gpu_mixed` | `specialize::close` 只收一个类型参数 | `Convert<Half,float>` 和多种累加类型 |
| P0 | `gpu_helper` | 非公开设备方法无法实例化 | 多个 kernel 共享一段 `Load<T>` |
| P0 | `gpu_overload` | 按源码名称唯一性拒绝私有重载 | 同名 `Id(int)` 和 `Id(float)` |
| P0 | `gpu_struct` | 内核中的结构声明 CSXX1002 | 按值传入 shape、offset、stride |
| P1 | `using_alias` | using 指令 CSXX1002 | `using T = torch.Tensor;` |
| P1 | `generic_owner` | 泛型限定名 CSXX1002 | `Outer<int>.Inner` 捕获外层类型实参 |
| P1 | `ref_extension` | parameter CSXX1002 | `this ref T` 原地修改值类型 |
| P1 | `managed_tls` | 跨线程堆保护 CSXX2027 | 直接把当前作用域保存到托管 TLS |
| P1 | `delegate_callback` | 缺少 Marshal 方法 CSXX2008 | 传托管闭包给流回调 |

`gpu_double` 在昇腾仍应产生明确的 FP64 能力诊断，只有具备对应指令和运行时的目标才能通过。
禁止为了让探针全绿而在生成阶段偷偷换成 FP32。

## P0.1 返回值中保留名字，运行时按位置传递

**实验分支已实现下面的常用路径。** 编译器内部由 `src/tuples.rs` 生成按元素数共享的
可变结构，`src/functional/expressions.rs` 在静态类型上解析字段别名。已覆盖具名返回、
解构、异名复制、递归拓宽、数组、闭包前的字段解析、打印和逐项比较。复杂重载中缺乏自然类型的
字面量、嵌套解构和显式 `System.ValueTuple` 元数据还需扩展。运行
`cargo test --test objects -- tuple_` 和 `tools/verify_compat.py` 的
`named_tuples`、`tuple_edges` 两个匹配用例。

```csharp
static (int values, long indexes) Select(int x) => (x, 0L);
var r = Select(42);
var (v, i) = r;
System.Console.WriteLine(r.values + r.Item1 + v + i); // 126
```

1. `src/parser.rs::ty` 处理 `tuple_type`，表达式入口处理 `tuple_expression`。
   先检查元素至少两个、显式名不重复、保留的 `ItemN` 和位置一致。
   保留元素 Loc、可选名字和原始表达式。`(x)` 仍是括号，`(a,b) = expr` 仍走解构。
2. 存储类型用等价于 `ValueTuple<T1,T2>` 的结构，含可写 `Item1`、`Item2` 和
   `Deconstruct(out T1, out T2)`。名字属于类型出现位置，不能写入全局布局或特化键。
   `(int a,int b)` 和 `(int x,int y)` 具有同一签名。给后者赋值时，后续只看到 `x,y`。
   方法返回、显式局部和 `var` 推断都要带上相应名称。命名元组数组和嵌套元组按路径存元数据。
3. `src/sema.rs` 在候选已知参数类型后逐项上下文转换。先将接收者绑定到临时量，
   从左到右各求值一次。失败候选回滚局部、临时量和泛型请求。检查字段访问时按静态类型将别名
   映射到对应槽位。沿用结构体的 GC 字段位图来追踪两个 Tensor 引用。
4. 验收正例包括 `Select(i++).indexes` 只执行一次、异名赋值、局部字段写回、
   `(Tensor, Tensor)` 解构和嵌套泛型。反例包括仅名称不同的重复签名、重复字段名和不存在的别名。
   对照 Roslyn 的 stdout 和拒绝情况，在优化与非优化模式都启用 GC 压力测试。

## P0.2 设备模板和私有方法共享闭合类型身份

**实验分支已实现以下四步。** 参见 [GpuMixed](../examples/GpuMixed/Kernels.csxx)。
运行 `cargo test --test gpu -- mixed_device private_device generic_`。
待做的是从主机调用点自动收集混合类型组合。目前通过 `--specialize` 显式指定。

1. `src/gpu/specialize.rs::parse/close` 把单个 `Type` 换成有序 `Vec<Type>`。
   例如 `Convert<System.Half,float>` 和 `Convert<Half,System.Single>` 应归一成同一键，
   `Convert<float,Half>` 属于另一个键。拒绝缺项、额外项、托管引用和别名重复。
   多参数不要默认生成所有类型的笛卡尔积，优先使用显式完整组合或宿主请求。
2. `src/generics.rs::specialize_device` 一次传入全部形参和实参给 `Rewrite`，覆盖指针、
   局部、`typeof` 和调用实参。`Entry` 记录每个标量属于第几个形参，指针走 `nint`。
   `bindings` 生成全部约束和各个 `typeof` 条件，`analyze_host` 核验完整有序元组。
   不能用“每个类型在某个实例中出现过”替代完整匹配。
3. 私有函数重载在 `src/gpu/check.rs::declarations` 先区分内置名、公开启动名和私有函数。
   语义绑定保留原名。绑定之后以函数 ID 或稳定的参数类型编码生成内部符号。
   `src/gpu/emit.rs` 的前置声明、定义与 `emit/body.rs` 的调用必须用同一张符号表。
   同名重载若发射成同一个 C++ 类型，例如 `Half`、`ushort`，也要落到不同符号。
4. 私有泛型优先复用 `generics::check_instances`，仅为实际请求生成闭合体。
   `check_calls`、`uniform`、共享内存预算和递归检查在闭合后跑。不能让模板掩盖间接屏障。
   测试覆盖转调、同一模板多次调用仅发射一次、两个实参交换位置、仅缺少一个实例、
   非法约束、未支持的目标类型，以及 `--no-cache` 和缓存输出一致性。

## P0.3 结构体及地址空间

```csharp
public struct View2D { public long offset; public int stride0; public int stride1; }
public static void Read(float* data, View2D view, float* dst) {
    int i = threadIdx.x;
    dst[i] = data[view.offset + (long)i * view.stride1];
}
```

1. `src/parser/declarations.rs::type_decl_ex` 与 `src/gpu/check.rs::check` 接受独立声明，
   保留主机和设备的同一来源。优先支持顺序布局、非空、无引用、无递归的纯数值字段。
   `src/native_abi.rs::is_unmanaged_value` 是起点，另检布局、大小、对齐、位宽和嵌套。
2. 在启动器按字段展开或显式复制到对齐的局部结构，生成 `sizeof`、`alignof` 和
   `offsetof` 断言。主机 `nint` 不携带 GM、UB、shared、private 的地址空间。
   第一阶段拒绝含指针的结构。下一步在 HIR 为每个指针值附加空间，跨分支合并时拒绝不相容的空间，
   通过设备 helper 调用传播。当前 AIV 包装器的 C++ 模板推导仅保护部分调用。
3. 预期 `View2D` 大小 16、对齐 8、偏移 0/8/12。使用 `long offset = 0x100000001L`
   在桩函数核验参数，另以合法小偏移在设备读写。负例覆盖隐式填充、引用字段、空结构、
   特殊 Pack、跨空间指针、越界和错位。设备端不能对超大偏移做真实越界读。

## P0.4 重点参考 tile-rs 的解码过程

[tile-rs 公开设计和算子表](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
把解码时的矩阵向量乘、GQA、带残差的 RMSNorm、门控投影、RoPE 和选词分别列出。
[公开仓库](https://github.com/yijunyu/tile-rs) 分发安装器和发布包。
本分支据公开设计独立实现，未审阅其私有生成器。当前 CSharpX 的 `gpu mlir` 是
和原生代码生成器并列的可执行参考后端，生产路径没有经过 MLIR 优化流水线。

### 单步门控投影

```text
input x[B,K], gate[N,K], up[N,K]
g = dot(x[b,:], gate[n,:])
u = dot(x[b,:], up[n,:])
out[b,n] = (g / (1 + exp(-g))) * u
```

1. 在 `src/gpu/check.rs` 声明内置方法。`src/gpu/tile.rs::collect` 新增严格的形参匹配，
   仅在 K 连续、无输出别名、无外部副作用、两路投影除了这个消费点无其他使用时融合。
   图模式、偏置、训练、不同 dtype 的舍入点应分别验证，必要时继续执行原始三步。
2. 参照 `src/gpu/tile/matrix.rs` 的单行转置权重路径。SIMT 每个 warp 处理一列，
   lane 同时累加 gate 与 up，输入只加载一次。两组 FP32 归约都完成后 lane 0 写结果。
   昇腾 A2/A3 沿 K 分块，同一块输入在 UB 复用。只对实际有效长度做乘法和求和，
   尾块按目标要求填零。UB 预算计入两套输入队列、乘积、对齐和归约临时空间。
3. 以 `B=1, K=1536, N=8960` 测试。FP32 情况两块中间结果合计 71,680 字节，
   完全融合可少写再少读各 71,680 字节，投影和激活从三次启动减到一次。
   这是数据流预算。真实收益取决于寄存器溢出、占用率和实际带宽，需要两家硬件上的时间线。
   反例用 K=1/31/33/257/1537、N=1/129，检查负数、零、非整块和与输出重叠的输入。

### GQA 的 stride、分片与合并

1. `src/gpu/tile/attention/layout.rs` 已能直接读取带容量和起始偏移的 KV 视图。
   在 `attention.rs` 取 `kv_head = q_head / groups`，以有效 token 数限界。
   变步长的最后维、头间空隙和值为 0 的广播步长必须分别处理。对可能溢出的
   `offset + Σ((size[d]-1)*stride[d])` 先做有符号范围检查，再做地址计算。
2. 长上下文把序列分片。每个非空片输出 `(m, l, o[])`，含局部最大分数、指数和、未归一化加权和。
   合并时用 `m = max(ma,mb)`，`sA = exp(ma-m)`、`sB = exp(mb-m)`，
   `l = lA*sA + lB*sB`、`o = oA*sA + oB*sB`。空分片用显式有效位，避免 `-inf - -inf`。
   最后一次除以 l。因果屏蔽使用原始 query/key 下标，不能用分片内下标。
3. 先把算法写进同一 `Plan` 的 CPU、SIMT、AIV、MLIR 实现，再加自动选择。
   选择键至少含目标、架构、dtype、head_dim、KV 步长、是否因果、序列长度范围和同流临时区预算。
   多次读取同一 KV 头的性能收益、精度和抢占风险分开记录。首轮不启用低精度快速数学。

## P1 语言与运行时

| 项 | 第一处改动 | 下一步与回归 |
|---|---|---|
| using 别名 | `src/parser/units.rs` 解析别名和右侧完整限定名，附到当前文件及命名空间 | `src/namespaces.rs::lookup_arity` 按词法层查找，不做文本替换。测试文件间别名隔离、局部遮蔽、global、别名循环和冲突 |
| 泛型外层 | `src/parser.rs::ty` 保留每个限定段的实参 | `SourceSymbols` 和泛型重写合并外层捕获与内层参数，键含全部实参，`Outer<int>.Inner` 和 `Outer<long>.Inner` 不能共享静态字段 |
| ref 扩展 | `src/parser/declarations.rs::method_parameters_inner` 保留 this + byref | `src/sema/extensions.rs::invoke_with_extensions` 仅允许可写、精确匹配的值类型接收器，按普通 ref 路径传地址。验证 `array[i++].Increment()`、临时值拒绝、只读字段拒绝 |
| TLS 引用 | `src/sema.rs::is_gc_free_static_type` 旁增加单独的托管 TLS 路径 | `src/llvm.rs` 为每线程注册带布局的根，`runtime/csxx.c::mark_fields` 在本线程 GC 扫描，退出线程时先清除根再销毁堆。验证双线程同时 GC、退出重入和异常。普通静态字段仍拒绝跨堆引用 |
| 流回调 | 先使用 `[UnmanagedCallersOnly]` + `Marshal.GetFunctionPointer` 的静态 ABI | `src/llvm/ffi.rs` 与运行时建立任务 ID 和存活表。外部线程只投递完成状态，闭包在所属托管线程取回。保证成功、提交失败、取消、关闭和回调异常每条路径只释放一次。需要强同步语义时必须验证回调完成前后继工作不会启动 |

### 最低验收集

```sh
cargo test --locked --test gpu --test torchsharp
cargo test --locked --test frontend_cache
python3 tools/verify_gpu_ptx.py --help
python3 tools/verify_gpu_rows.py target/debug/csxx
python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin /path/to/llvm/bin
python3 tools/verify_gpu_decode.py target/debug/csxx --wide
python3 tools/verify_torchsharp.py target/debug/csxx --scoped --backend cpu --device CUDA
```

最后两项需要 PyTorch 和 NumPy 作外部对照。`gpu check` 检查主机和设备源码，
生成 PTX 证明 NVIDIA 前端接受代码，C++ 模型和 CPU 模拟器验证数值路径。
分别在 NVIDIA、昇腾 950 和 A2/A3 上运行同一项目、核验错误码、事件计时及设备内存峰值后，
才能说明对应芯片的正确性和性能。设备不存在时保留未验收状态。
