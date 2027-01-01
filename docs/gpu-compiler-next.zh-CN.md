# 给 CSharpX 编译器作者的实现顺序

**当前要写的代码**见[待办与验收程序](gpu-compiler-tasks.zh-CN.md)。下面的 P0 编号含已完成项目与历史探针。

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

`gpu_double` 的当前实现见 P0.126，昇腾使用软件 FP64，原生指令能力另行验证。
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

### 可空形状参数和卷积重载

新增 `nullable_tuple` 探针。最小复现要**删掉其他 `?.` 表达式**，否则它们会
预先加载 `System.Nullable`，掩盖命名空间扫描阶段的缺陷。

```csharp
static long D((long H,long W)? v = null) => v.HasValue ? v.Value.W : -1L;
Console.WriteLine(D((2, 3)));
Console.WriteLine(D());
```

实验分支已打通以下入口。往主编译器移植时建议按顺序验证。

1. `src/namespaces.rs` 处理 `Type::Annotated` 时，把 `tuples::is_tuple(n)`
   计入值类型。模板实例化前就要收集 `System.Nullable`，否则上面的签名会丢失包装类型。
2. `src/functional/types.rs::Catalog::implicit` 和 `src/sema/overloads.rs::Checker::implicit`
   使用相同规则。目标是 `Nullable<T>` 时允许 `S` 或 `Nullable<S>`，
   递归比较 `S` 和 `T` 的元素数与每个元素的隐式转换，忽略元素名称。
   禁止从可空源隐式去掉包装，也不能按整个结构的字节数判断等价。
3. `src/sema/interfaces.rs::convert` 在标量转换前处理可空元组。对 `Pair()`
   生成 `tmp = Pair()`，依据 `tmp.HasValue` 选择
   `Some((long)tmp.Value.Item1, (long)tmp.Value.Item2)` 或零初始化的 `None`。
   用 `E::Sequence`、`E::Choice` 和 `E::Struct` 表达。`value` 在字段 0，
   `HasValue` 在字段 1。临时值用普通局部槽，便于 GC 追踪包含字符串的元组。
4. `src/sema/choices.rs` 中 `??` 优先尝试把右值转换到左侧的底层元组类型。
   `?:` 先判定两个分支的自然公共类型，失败再尝试赋值目标。局部声明和
   `references.rs::value_as` 都要传入目标，避免 `(int,int)?` 与 `(long,long)`
   在赋给 `(long,long)?` 时被提前拒绝。已有自然类型的分支要保留中间舍入。
5. 把 `==`、`!=` 的左右操作数先依次求值一次。两个空值相等，单边空值不相等。
   都有值时再逐字段短路，禁止读取空值载荷或调用其自定义比较运算符。

验收用 `tests/compatibility/match/nullable_tuples.csxx`。与 Roslyn 对照 27 行输出，
再用 `CSXX_GC_STRESS=1` 跑一遍。负例覆盖元组长度、窄化、可空转非空和重载歧义。
下一步可把带 `null` 字面量的元素按候选参数延迟绑定，在胜出后才生成最终结构。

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

**按值路径已实现。** `src/parser/aggregates.rs::struct_decl` 在解析构造函数后添加外层类名，
`src/namespaces.rs::resolve_file` 给字段查找设置 enclosing，支持兄弟结构相互引用。
`src/gpu/records.rs` 处理 `Kernels.csxx` 里的独立声明和 `Kernels` 的公开嵌套声明。

1. `names` 仅接受公开可写字段、无 Pack/显式偏移、非空、非泛型的顺序布局。
   `Records::bind` 在语义绑定后检查所有叶子，先完成子类型再调用
   `llvm/ffi.rs::compute_struct_layout`。当前只允许数值标量、bool 和已验证的嵌套值。
   生成 `sizeof`、`alignof`、`offsetof` 静态断言。每个结构及使用结构的入口展开后上限 256 项。
2. `Records::entry` 产出同一组 `Parameter{ty,name,value}` 供外部 ABI、主机绑定、
   SIMT 入口和 AIV 串行循环复用。`region.view.offset` 展开为 `long v1_0_0`。
   值在每个逻辑线程私有地重建。`uniform.rs` 将线程相关的嵌套写入回溯到根局部，
   保守视为整个结构随 lane 变化。`emit/body.rs` 初始化时严格按源码顺序求值。
3. `gpu plan examples/GpuDescriptors --backend ascend-a2` 输出 `value_layouts`。
   `View2D` 大小 16、对齐 8、偏移 0/8/12，`Kernels.Region` 大小 40、9 个叶子，
   `Half scale` 位于 24，`long tag` 位于 32。`tag=4294967297L` 只做比较，
   实际 offset 取 2。`tests/gpu/descriptor_model.cpp` 运行生成的两种昇腾函数体，
   验证截断、禁用、非单位步长和两侧保护值。AIV 的 GM 指针使用 Clang address_space(1)。

**A2/A3 的 GM 与 Private 推断已实现。** 入口在 `src/gpu/check.rs`，仅出现
`stackalloc` 时按 `check_calls` 给出的叶函数优先顺序执行 `src/gpu/spaces.rs::infer`。
`Module.spaces[function_id]` 持有每个参数、局部及返回值的地址空间，主机
`Type::Pointer` 及其序列化格式保持不变。

1. `hir::walk::roots` 暴露语句行号和返回边。入口指针为 Global，`StackBytes` 为
   Private。普通局部和 helper 参数先是独立的 `Slot(i)`，空指针允许延后确定。
   赋值、条件分支、指针相减和多个返回出口建立等式。`Solver::unify` 合并等价类，
   合并时优先保留序号较小的形参。已确定的 Global 和 Private 相遇时给出来源行号。
   循环中的反向依赖和正向依赖进入同一等价类，无须按调用路径反复遍历函数体。
2. `Signature.equal` 只导出形参之间或形参与确定空间间的约束。若
   `Pick(p,q,b) => b ? p : q`，其摘要约束 `space(p) == space(q)`，结果跟随第一个形参。
   `Pick(local,local+1,true)` 和 `Pick(gm,gm+1,false)` 可同时出现。嵌套转调后
   `Pick(local,gm,flag)` 仍须在 `gpu check` 阶段失败。空指针作为唯一实参采用 GM 类型。
3. `src/gpu/emit/body.rs::address_type` 根据最终摘要发射 `T*`、`volatile __gm__ T*`
   或 `decltype(vN)`，后者引用参数类型。临时变量复用摘要，避免在 `decltype` 中再次
   拼接带 `i++` 的表达式。`tests/gpu/aiv_scratch.cpp` 用 Clang address_space(1)
   核验生成结果。运行 `cargo test --test gpu -- aiv_address private_arrays`。
4. 下一步给昇腾 950 的 `SharedFloat` 等增加 Shared，区分 UB 与 GM，并用可读、
   可写和对齐能力验证每个 intrinsic 的实参。NVIDIA 的通用地址指针应按其目标规则
   处理。在上述检查稳定前仍禁止传含指针结构。后续可把 GM 指针字段拆成独立
   `nint`，仅在入口处恢复全局地址。offset、stride 和真实分配容量仍需调用方检查。

<a id="pointer-updates"></a>

### 指针局部赋值、游标及元素步幅

已在实验分支实现。复现源于 [PortablePools.csxx](../runtime/gpu/PortablePools.csxx)
的 `AllocateHeld`。旧版在 `checked_storage` 见到 `Load(pointer)` 就报 CSXX2015，
只能把地址暂存在 `nint`，每次访问重新转换。下面是原生分配与设备循环的两个最小输入。

```csharp
unsafe {
    int* p = null;
    try {
        p = (int*)System.Runtime.InteropServices.NativeMemory.AllocZeroed((nuint)32);
        int* cursor = p;
        int* end = p + 8;
        while (cursor < end) *cursor++ = 11;
        System.Console.WriteLine(end - p);
    }
    finally { if (p != null) System.Runtime.InteropServices.NativeMemory.Free(p); }
}
```

1. `src/parser/pointers.rs` 仅在出现语法错误时对 `*p++ = value` 或 `*--p` 的
   更新符做等长遮蔽，第二次解析必须在原字节位置拿到同一个标识符和解引用。
   对原解析成功的 `*p++`，将语法树的 `Increment(Deref(p))` 调为
   `Deref(Increment(p))`。显式 `(*p)++` 中的分组必须保留。单独写 `*p++;` 仍应
   拒绝，因为整个表达式是解引用。参照 [C# 24.6](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/unsafe-code)。
2. `src/sema/pointers.rs` 在每个声明、普通赋值和返回收集 `Store`。
   约定调用者深度为 0，每进一个作用域加 1。`direct` 是 `&local`、`Borrow`
   或 `StackBytes` 得到的来源深度，`inputs` 是可能转发地址的槽。为每个槽构建
   `uses[slot]` 反向索引，工作队列只在来源深度增加时传播。来源深度超过目标
   存活范围时给出 CSXX2015。这样循环回边的 `p=q; q=&x;` 也能影响前面的 `return p`。
   这一实现保守合并整个方法，不会因后来的 `p=null` 丢掉较短的生命周期。
3. `src/llvm.rs::binary` 把 `offset + p` 保持为 `revptr+` 到两个操作数求值之后，
   再生成 `getelementptr`。`ptrdiff` 先用有符号 64 位字节差再按 `stride(T)`
   做 `sdiv`，不能按字段大小求和。`src/gpu/emit/body.rs::assign` 在右侧有副作用时
   暂存旧值，后缀更新返回旧值。AIV 按局部槽只声明一次，参数槽从一开始就视作已声明。
4. 下一步可把 `PointerFlow` 的槽状态接到 `src/sema/flow.rs` 的分支与循环出口。
   每次确定覆盖时替换来源，合流取并集，回边直到不动点。由此可接受
   `int* p=&x; p=external; return p;`，仍须拒绝只在一个分支覆盖后返回。
   增加函数摘要 `returned_aliases` 和 `retained_arguments`，分别表示返回值和
   外部资源可能保存的参数。必要测试包括指针转整数后写入数组、原生调用异步保留
   指针、异常路径 finally 中的重赋值。当前仅追踪可识别的局部整数中转，不能证明
   任意地址运算、间接内存写入及外部代码的安全性。

```sh
cargo test --locked --test pointers
cargo test --locked --test gpu -- private_arrays pools_select
python3 tools/verify_compat.py --compiler target/debug/csxx --prefix pointer_cursor
```

`pointer_cursor` 和 Roslyn 对照 32 行输出。`GpuScratch` 在同一 helper 内分别使用
全局与局部指针，验证 1027 个元素、两侧保护值和 AIV 地址空间。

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

**已实现的部分**。`src/gpu/check.rs` 增加 `TileSiluProjection`，在
`src/gpu/tile/projection.rs::recognize` 校验七个参数必须一一按声明顺序传入。
`libraries/TorchSharp/Projection.csxx` 提供显式融合入口，支持 `[2N,K]` 拼接权重和
两块 `[N,K]`。输入为 1 至 8 行、K 连续的密集 FP32，只有无需记录梯度时才选中。
训练、半精度和非连续视图继续执行两次 `linear` 加 `silu_mul`。

- `simt` 每块 4 个 warp，每个 warp 负责一列，lane 按 `p=lane+32*t` 同时累加两路，
  二次 XOR 归约后由 lane 0 写回。每输出读 K 个输入和 2K 个权重。
- `vector` 各 AIV 核每组最多 8 列。沿 K 切 1024 个元素，每组只搬一次输入。
  UB 中依次是输入、权重、乘积、ReduceSum 工作区、对齐后的单值结果，合计
  `4*1024*4+32=16416` 字节。最后一块只对 `valid` 个元素运算。完成点积后原位复用
  前四个槽执行 `Muls/Exp/Adds/Div/Mul`。读入元素数为
  `B*K*(ceil(N/8)+2*N)`，已在 `tools/verify_gpu_rows.py` 的计数模型中断言。
- `B=1, K=1536, N=8960`，省掉一块 71,680 字节中间张量，各少写、读 71,680 字节。
  原解码示例已有拼接权重，提交从两次减到一次。分开调用两次线性层的形式从三次减到一次。
  `tests/gpu/TorchProjection.csxx` 断言仅一次提交、一次输出分配，`tests/gpu.rs` 检查
  错位、溢出、别名和空 K。MLIR 及三套内核模型覆盖 11 组形状，包括 K=1/31/33/257/1537，
  N=1/129。这里没有测得硬件加速比。

**编译器下一步可直接做的部分**。先在优化器建立只读的匹配记录，不要在遍历时改写 use 列表。

```text
Match {
    x: ValueId, gate: ValueId, up: ValueId, result: ValueId,
    reads: [(StorageId, Version); 3], original_calls: Vec<InstId>
}
```

1. 仅识别已完成重载绑定的 `functional.linear` 和 `functional.silu_mul`，通过实际
   callee 身份排除用户同名函数。直接匹配 `silu_mul(linear(x,g),linear(x,u))`，
   拼接形式要求两个 `narrow(轴=最后一维, 起点=0/N, 长度=N)` 共享唯一的投影结果。
   禁止把用户可重写的 `Module.call`、hook 或含 bias 的调用视作纯函数。
2. 检查两路输入同一 SSA 值，两个投影无其他使用，读取版本在这段区间内不变。
   `copy_`、`index_put_`、`.values` 可写数组逃逸、未知 extern、可能抛异常的跨越和
   `DisposeScope` 或 stream 变化都终止匹配。禁止省略用户能观察到的输出。
3. 运行时先验证设备、类型、行数、步长和 GradMode。守卫失败跳原块，成功调用
   `ProjectSilu`。半精度优化应分别对每个点积结果做原存储类型的舍入，再扩回
   FP32 做 SiLU，最后再转回原类型。验收包含训练梯度、别名修改、重复消费者和不连续视图。
4. AIV 进一步优化可把权重换成 ping-pong 两个槽，每个槽使用独立的 MTE2→V 和 V→MTE2
   事件，区分首次预取、稳态、末尾排空。在 `gpu plan` 记录槽数、事件数和 UB 字节数。
   对照当前 `PIPE_ALL` 版本实测流水空泡。保留原实现供运行时回退。

### GQA 的 stride、分片与合并

1. `src/gpu/tile/attention/layout.rs` 已能直接读取带容量和起始偏移的 KV 视图。
   在 `attention.rs` 取 `kv_head = q_head / groups`，以有效 token 数限界。
   变步长的最后维、头间空隙和值为 0 的广播步长必须分别处理。对可能溢出的
   `offset + Σ((size[d]-1)*stride[d])` 先做有符号范围检查，再做地址计算。
2. 长上下文把序列分片。每个非空片输出 `(m, l, o[])`，含局部最大分数、指数和、未归一化加权和。
   合并时用 `m = max(ma,mb)`，`sA = exp(ma-m)`、`sB = exp(mb-m)`，
   `l = lA*sA + lB*sB`、`o = oA*sA + oB*sB`。空分片用显式有效位，避免 `-inf - -inf`。
   最后一次除以 l。因果屏蔽使用原始 query/key 下标，不能用分片内下标。
3. 已实现 `rows==1 && causal==0 && keys>=128` 的选择。`attention/split.rs` 以
   `pairs=ceil(groups/2)` 和 `q0=(job/pairs)*groups+2*(job%pairs)` 定位第一头。
   仅当 `2*(job%pairs)+1<groups` 时共用第二头。下一个查询相距 `qHead` 或 `depth`，
   不能假设每个查询都紧挨上一行。每次加载一份 K 和 V，其他输入各读一次。
4. SIMT 端 warp p 处理 `[S*p/4,S*(p+1)/4)`，乘法先扩为 64 位。当前阈值保证
   每片非空。`2*4*(256+8)*4=8448` 字节用于先暂存两个 Q，再存每片的 O、最大值及分母。
   块级屏障位置依次是 Q 已装入、Q 已复制进寄存器、四片均完成、合并已读完。
   第 0、1 个 warp 各写一行。CPU/MLIR 顺序合并四片。AIV 单核处理一个头对，
   顺序扫描 K，避免跨核等待和 GM 临时区。
5. 运行 `python3 tools/verify_gpu_rows.py target/debug/csxx --attention-only` 覆盖
   128/129/131 的边界、每组 3 个查询头、两批间广播、相差几百的分数以及两种布局。
   换为 `--decode` 测 12 个查询头、2 个 KV 头、257 个位置、头宽 128。此时 K、V 加载量从
   3,158,016 降至 1,579,008 字节。计数对应程序中的读操作，缓存和实际 HBM 流量需实测。
6. 待优化的选择键至少含目标、架构、dtype、head_dim、KV 步长、是否因果、序列长度区间
   和同流临时区预算。先比较同输入的未配对、配对不分片和配对分片，记录每线程寄存器、
   活跃 CTA、溢出、本地内存和 p50/p95。AIV 若做跨核分片，需显式分配
   `heads*parts*align_up(width+2,8)*4` 字节的同流工作区并启动第二个归并内核。
   不能假设不同 AIV 的局部屏障会同步。预算不足时继续用单核配对。

### MLA 的投影、缓存与因果位置

[tile-rs 公开教材](https://yijunyu.github.io/ascend-rs-docs/zh/print.html) 的第 19–22 个示例分别压缩 Q、解压 Q、压缩 KV、合并两段分数。
[TorchMla](../examples/TorchMla/Program.csxx) 复用它的 32 个位置、128 个输入通道、64 个查询潜在通道、32 个内容通道和 8 个旋转通道。旋转表由调用端生成。
分支的 [Mla.csxx](../libraries/TorchSharp/Mla.csxx) 保持右乘权重布局，并允许显式传入 scale 和独立 V。默认缩放使用精确的 `1/sqrt(C)`，教材的 `1/5.657` 是 C=32 时的近似。

1. 在 [rotary.rs](../src/gpu/tile/rotary.rs) 查 `RotaryPlan`。`TileMlaPrepare(x,cos,sin,y,rows,seq,R,C,normalize,eps)` 的元数据必须独立于 `TileRotary`。先判断 `1≤C≤256`、R 为正偶数、`R≤INT_MAX-C`、`rows≤INT_MAX/(C+R)`、非空时 `rows%seq==0`、有限非负 eps，然后再构造字节范围。允许 x 与 y 完全相同，拒绝部分重叠和输出覆盖表。每个线程读完同一旋转对才写回。
2. Q 路径的 RMSNorm 在上投影前，投影后的前 C 个元素原样保留。KV 路径在投影后只对内容区计算 `x / sqrt(sum(x²)/C + eps)`。两条路径把旋转对的地址写成 `base+C+j` 和 `base+C+R/2+j`，查表索引为 `(row%seq)*(R/2)+j`。传入表的起始地址已含位置偏移。SIMT 用一个 warp 处理一行并在寄存器保留最多 8 个内容元素，A2/A3 在 28,672 字节 UB 内复用规约和旋转缓冲区。见 [mla.rs](../src/gpu/tile/rotary/mla.rs)。
3. 缓存 `[B,H,capacity,C+R]`。一次追加 n 个 token 时，D2D 的 `dstPitch=capacity*(C+R)*sizeof(T)`、`srcPitch=width=n*(C+R)*sizeof(T)`、`height=B*H`。追加成功后才增大长度。V 的起点和 K 相同，行步幅仍为 C+R。`TileAttentionStrided` 只要求输出与三项输入互斥，不能假定 K/V 互斥。
4. 令 L 为本次查询行数，S 为追加后的长度，i 为当前行。`causal=0` 看 S 项，`1` 看 `min(i+1,S)`，`2` 看 `(S-L)+i+1`。主机和 [MLIR](../src/gpu/tile/attention/mlir.rs) 都在 2 模式减法前检查 `S≥L`。下一次加分页寻址时，也要在逻辑序列上先做可见性判断，再把有效 j 映射为物理块。单 token 仍选 0，以复用长序列的 GQA 分片。

验收时用 `cargo test --test gpu -- mla_prepare online_attention_is strided_attention_checks` 检查地址和非法参数。`python3 tools/verify_gpu_rows.py target/debug/csxx --mla-only` 检查每个设备模型的读取次数和原地写入。`python3 tools/verify_torchsharp.py target/debug/csxx --backend cpu --device CUDA --scoped --group latent_attention` 按分离的内容、旋转公式比对前向和七组梯度。示例要求 19+1+12 三块与一次完整预填充一致，常驻路径每块注意力一次提交、无下载或同步，容量 40 的 FP32 缓存恰为 6,400 字节。真机另需用厂商工具确认 DMA 和规约管线。

### 词表 top-k 和稳定排序

`libraries/TorchSharp/Kernels.csxx` 已有纯 CSharpX 设备实现。可先复用它验证前端，
再决定是否给编译器添加融合算子。

1. `Earlier(x,i,y,j,descending)` 按值和原列号建立全序。NaN 在升序末尾、降序开头，
   ±0 视为相等，所有平局取较小列号，-1 表示无候选。不能给这个函数添加 `nnan` 快速数学标记。
2. `RowTop` 在一个 warp 内每 lane 维护 8 对候选，XOR 交换两种类型时使用相同掩码。
   每轮输出 8 项，下一轮按最后一个胜者的完整二元组过滤，不能只比较值。A2/A3 走单 lane。
   仅需贪心解码时保留 `argmax` 的专用路径。在 NVIDIA 上应检查局部数组是否因动态下标
   溢出到 local memory。可按 k=1/2/4/8/16/32 实例化，用固定比较交换网络代替动态插入，
   比较寄存器个数、local load/store 和延迟后再保留特化。
3. `RankMerge` 按 1、2、4 等长度归并相邻有序段。每个元素二分查找另一段中排在它
   前面的个数，输出位置为左段起点 + 段内下标 + 该个数。每个位置只有一个写者。
   `DisposeScope.Workspace` 借用同流的 1、2 号槽，临时空间为 `8 * 输入元素数` 字节，
   槽 0 留给可能需要打包的输入。翻倍循环使用 long 避免接近 int.MaxValue 时溢出。
4. `cargo test --test gpu aiv_ranking` 对照独立稳定排序，覆盖 1 到 151936 列、
   NaN、无穷、零符号、尾块和散射梯度。`verify_torchsharp.py --group ranking`
   对照 PyTorch，另测 32/33 的切换、转置、Int64 大整数和空张量。

### MoE 门控的融合条件

[tile-rs 公开指南](https://yijunyu.github.io/ascend-rs-docs/zh/print.html) 里
`topk_tile` 用 32×256 的分数取前 8 项，`moe_routing_tile` 先把 32×64 投影到 32 个专家。
[TorchRouting](../examples/TorchRouting/Program.csxx) 按两组尺寸各提交一次，断言取回结果前
没有 D2H。这里沿用 TorchSharp 的 Int64 索引，不能把设备端的 int32 列号直接当作长整数数组。

- `Routing.csxx::SelectExperts` 先确定精度和放置。`Kernels.Route` 将每个 token 交给一个
  warp。相邻 lane 按连续地址读取同一隐藏通道的不同专家权重。共用 `Earlier/InsertTop`，
  所有候选分数减去首位最大值后再取指数。32 个 lane 均执行 shuffle，无效 lane 对分母贡献零。
  A2/A3 单 lane 复用 8 对局部值和索引，同一行不需要跨核等待。
- 如果要做自动融合，在张量图上识别 `matmul(x,w) → topk(dim=-1,largest=true) → softmax(dim=-1)`。
  需要证明 logits 和未归一化的 top-k 值没有其他用户，索引仍是一个独立输出。
  检查两次读取之间没有写入相同 storage 的视图。跟踪求导时保留 matmul，
  记录归一化后的 p 与索引版本，按 `p*(g-sum(g*p))` 散射。
- 目前使用显式函数以保留这些条件。可对比 `examples/TorchRouting` 的两次提交与
  常规 eager 的五次提交。前者在第一组省下 32×8 个 FP32 中间值，第二组还省下 32×32
  个 logits 和 32×8 个候选。实际 HBM 流量需用硬件分析器验证。
  试验门控形状时既要检查索引，也要检查权重。接近相等的分数可能因 FP32 累加次序换位。

### MoE 分桶与加权合并

参考同一份指南中第 24 和 25 个内核。`examples/TorchExperts` 取 N=32、D=64、
K=8、E=32、F=128。每个输入行产生 K 个分配，`s=t*K+j` 是原顺序。两个
专家收到同一个 token 时必须拥有不同的分配槽。输出布局如下。

1. `ExpertBins` 让专家 e 统计 `ids[s]<e` 的个数，再按 s 递增分配
   `restore[s]`。`offsets[e]` 为起点，`offsets[E]=N*K`。每个位置只有一个写者，
   同一专家内稳定。空专家的两个边界相等。计算量为 O(E·N·K)，适合小路由表。
2. `ExpertPack` 按 `restore[s]` 写 token 行，`ExpertMix` 按原 j 顺序读取加权。
   `ExpertGateUp` 共用输入读，求 `SiLU(x·gate) * (x·up)`。`ExpertDownMix`
   直接把各行的 `hidden·down` 乘路由权重后归并，省去 `N*K*H*4` 字节。
   示例 H=64 时是 65,536 字节，避免的写入加读出合计 131,072 字节。
3. `Experts.csxx::CheckRoutes` 只接受当前设备作用域内未修改且 `IndexLimit<=E`
   的范围证明。任意外部索引先验证所有元素。跟踪梯度时按原样保留索引版本，
   用可求导的分支处理每个专家，包括零行，确保未选中的权重梯度全零。
4. 在 `tests/gpu/ranking_model.cpp` 运行 AIV 生成的地址空间指针和串行循环，
   以 double 直接按 token 计算参考值。`tools/verify_torchsharp.py --group mixture_of_experts`
   用 PyTorch 先算所有专家再选取，对照输入、路由权重、门、上投影和下投影的梯度。

#### 已验证的第二次优化

在 `6006113` 基础上，把可观察的 `moe_token_permute` 和内部专家流水分开。
前者仍返回数据和边界。后者将 `ExpertBins(sortedSlots:true)` 的第二个结果改成
`order[restore[s]]=s`，取消 `ExpertPack`。`ExpertGateUp` 用 `s=order[r]`、
`t=s/K`、`e=ids[s]` 直接选输入行和权重。`ExpertDownMix` 继续消费逆映射。
包括门控的提交数从 5 降为 4。对于 32×8×64 的 FP32 激活再少一次 65,536 字节的写入。

实现自动优化建议按以下条件匹配。

- 仅当分桶结果没有外部使用者、索引范围经过验证、位置表是完整双射，才能删除物化。
  证明 `for all s: order[restore[s]] == s`，允许 ids 有重复，禁止在两次使用间改写 ids。
  遇到别名写入、跨流、图捕获边界、用户回调或开启梯度记录时中止匹配。
- `DeviceExperts.csxx` 用 `table=align_up(8*N*K,512)`，相对偏移为 0、table、2*table，
  分别保存 restore、order、active，最后一个占 `4*N*K*F` 字节。所有乘法先检查 Int32
  元素上限，再用 64 位计算字节数，不能把字节数缩窄为 int。示例共 135,168 字节。
- `DisposeScope.csxx` 将暂存槽移到原生帧尾部，输入槽 0..3，工作区槽 4，只能在同流
  排序后复用。扩容或 CPU 覆写前必须等待之前的使用者。`DeviceScratchBytes` 是各槽当前
  容量，`PeakDeviceBytes` 记录该帧的结果和暂存容量之和的峰值，不含主机内存、子帧和
  库内部工作区。示例连续调用两次，第二次只允许分配一份输出，两个结果都必须正确。

## P0.5 捕获推理工作负载时要区分三种生命周期

[GpuGraph](../examples/GpuGraph/Program.csxx) 已验证跨流重放的 CSharpX 调用方式。
按 [CUDA 12.6](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__GRAPH.html)
和 [CANN 9.2](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/15_model_running_instance_management.md)
分别处理图、可执行句柄和被捕获参数指向的存储。

1. `src/gpu/emit/capture.rs::Binding::emit` 复用 `module.records.entry(f)` 展开的标量表。
   普通 kernel 前六项是网格和线程块，tile 入口没有这六项。每个标量按 ABI 宽度写到
   独立 8 字节槽，bool 和窄整数在主机已扩宽，Half 和 BF16 保留原位型。录制不保存流。
   CPU 和昇腾已有图捕获通过 `GpuGraphs.Record` 转成图节点，回放共用 `Kernels.__csxxLaunch`。
   NVIDIA 直接交给 CUDA。昇腾普通流捕获仍使用 CANN 原生模型，详见 P0.28。
2. `runtime/gpu/Graphs.csxx` 在昇腾调用 `aclmdlRICaptureBegin/End`。`aclmdlRI` 由
   源图和所有实例共同持有。销毁源图只减一次引用。最后一个引用等待完成事件，再销毁
   事件和模型。等待失败保留事件，模型销毁失败保留实例以供重试。避免把 id、句柄、指针
   和依赖数都写成 int。CUDA 的 id、flags 和 count 是 64 位，CANN 的模型 id 是 uint32。
3. 待做的 Torch 解码捕获应先在预热阶段计算形状、工作区、ACLNN executor 的重用条件。
   建议在 `gpu plan` 为每个操作附加 `reads / writes / temporaries / stream`，令
   每个临时值的区间为首写到最后读取。只在同一条流上且区间不重叠时复用，地址按目标
   对齐并检查乘加溢出。把 arena 的所有权交给 exec，禁止内部 DisposeScope 提前释放。
   对跨流读写加事件依赖。先保留独立设备缓冲区承载 token、步号和有效 KV 长度。
   当前按值捕获的 `keys` 不会随解码步数变化，直接重复第 0 步会读错缓存。
4. 建议引入显式 `capture_safe` 分析，沿调用图传播分配、释放、D2H、主机分支、同步、
   未知 FFI 的副作用。默认在第一处不安全调用报告内核名和源码位置。只有通过重用约束的
   设备操作才进入捕获。未通过时保留当前分步执行路径和诊断。
5. `cargo test --test gpu -- graph_replay graph_cuda_abi ascend_ffi` 覆盖捕获期不执行、
   跨线程结束、失效后清空、多实例、64 位 ABI、销毁源图后再运行、等待失败和释放重试。
   实机验收还要对照未捕获路径的每步 logits，分别记录首次实例化与后续重放耗时。

## P0.6 值类型索引器已在实验分支实现

上游 [torch.Size](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Size.cs)
需要 `long this[int i]` 和 `long this[long i]`。最小复现是
`struct D { public long this[int i] => i; }`，原来在 `struct_decl` 报 CSXX1002。

1. `src/parser/aggregates.rs::struct_decl` 将 `indexer_declaration` 交给
   `computed_property`，和类共用 `#index_get/#index_set` 参数表。只读结构体可以
   写字段引用的数组。不能一看到 readonly 就禁用所有 setter，字段本身的写入仍由
   `checked_storage` 验证。
2. `src/sema/indexers.rs::has_indexer` 对结构体查 `ast::struct_members(T)`。
   类的 getter 是 `E::InstanceCall(id, receiver, keys)`，值类型是
   `E::Call(id,[ref receiver, ...keys])`。找对应 setter 时只比较 keys 和 value，
   真正生成调用时必须保留第一个引用。`store_accessor` 按源码顺序把地址和下标
   存进临时变量，复合赋值依次执行 getter、右侧、setter，后缀自增返回旧值。
3. `src/sema/aggregates.rs::checked_storage` 对借用的接收器再验证一次可写性。
   `instance_call` 为临时副本生成的 `E::Sequence` 不能解包成可写左值。
   拒绝 `new S()[0]=1`，私有 setter，从索引器结果取 ref，和写 foreach 只读项。
4. `python3 tools/verify_compat.py --compiler target/debug/csxx --prefix struct_indexer`
   用 Roslyn、Debug、Release 对照 20 行输出。包括泛型、二维、重载、数组元素、
   值拷贝和 `??=`。`cargo test --test indexers` 覆盖反例。

## P0.7 自定义转换与 torch.Size 的重载

本分支已实现普通 `implicit operator` 和 `explicit operator`。依据
[C# 第 10.5 节](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/conversions#105-user-defined-conversions)
选择源、目标后再生成调用。建议移植时按以下边界拆开。

```csharp
Size s = (2, 3);
System.Console.WriteLine(s[1]);
public struct Size
{
    private long[] a;
    public Size(long[] data) { a = data; }
    public long this[int i] => a[i];
    public static implicit operator Size((long rows, long cols) v)
        => new Size(new long[] { v.rows, v.cols });
}
```

1. `src/parser/declarations.rs::method` 和 `src/parser/aggregates.rs` 接受
   `conversion_operator_declaration`。文法顺序为修饰符、implicit 或 explicit、
   operator、返回类型、参数表、函数体。内部名称为 `#op_Implicit/#op_Explicit`。
   要求 public static，一个输入，可用 `in`。`src/namespaces.rs` 解析完返回值与参数后，
   检查去掉 Nullable 包装的两端不同且至少一端为声明者，保留泛型形参顺序。
2. `src/sema.rs::check_round` 对普通方法仍按参数判重。转换签名包含目标类型，
   但不区分 implicit 和 explicit。`Size -> int` 和 `Size -> long` 可以共存。
   闭合后的声明索引挂到 `Contracts.conversions[owner]`。接口和已有继承关系的
   两个类不能通过用户声明改写既有转换。缓存 `method_key` 已包含返回类型。
3. `src/sema/conversions.rs::conversion_plans` 只在表达式类型、目标类型和适用的
   基类方法表上查找。`standard_implicit` 禁止用户转换递归参与端点判定，包括
   元组各字段。候选由标准前转换、一次静态调用、标准后转换构成。
   `int -> A -> B` 若两步都需要用户代码必须拒绝。显式强制转换允许使用显式声明
   和受支持的反向标准数值、引用转换；`as` 和模式匹配不得调用用户代码。
4. `conversion_dominates` 分开比较源和目标。优先精确端点，再找最具体的源和
   允许的最宽结果。每端都必须占优或相同，不可将两端的成本加起来。
   `overloads.rs::accepts_value` 只判断候选。实际绑定后 `interfaces.rs::convert`
   与 `A::Cast` 调用 `apply_conversion`。表达式求值一次，后端复用 `E::Call`。
   `in_argument` 对可寻址变量借用原位置，其余值先存入临时槽。
5. `int? -> Size?` 保存输入一次，用 `HasValue` 控制 `E::Choice`，
   空值路径构造空目标，非空路径才提取载荷、调用和包装。显式 `(Size)empty`
   必须抛 `InvalidOperationException`。如果用户直接声明以 `Nullable<T>` 为参数的
   运算符，允许该方法收到空值。

验收用 `cargo test --test overloads` 及
`python3 tools/verify_compat.py --compiler target/debug/csxx --prefix conversion_operator`。
正例同 Roslyn 对照 38 行，另有 9 个共同拒绝样例。还要单独处理 `explicit operator checked`、
接口静态抽象运算符、复杂的可空重载交叉和常量折叠。当前只承诺普通静态转换。

## P1 嵌套类型的可见性

实验分支已支持类中的 `private`、`internal`、`public` 和默认私有声明。
最小例子是 `class A<T> { private class Cell { public T x; } }`。原解析器在
`modifiers` 拒绝 private，`class` 又要求显式 public。主编译器移植时按以下顺序实现。

1. `src/ast.rs` 中 `Class`、`Struct`、`EnumDecl` 增加
   `declared_access: Option<Access>`。`None` 必须一直保留到合并 partial 的阶段。
   同名分部类型有一处显式声明就采用该声明，不一致时给 CSXX2002。
   `src/parser/declarations.rs` 只对类体内的子声明放开 private。
2. `src/namespaces/access.rs::collect_access` 在命名空间加前缀之前识别嵌套关系，
   用 `SourceSymbols::symbol` 归一化各层捕获的类型参数数量。在 `boundary` 中从
   子类型向上检查全部祖先。可见域是最内层 private 类型的声明者及其嵌套类型。
   比较完整路径段。`A` 和 `AB` 没有从属关系。
3. `lookup_arity` 用于普通类型。泛型别名和 `A<int>.B.F()` 的静态接收者还会经过
   `nested.rs::child_symbol`，两者都要调用 `check_type_access`。
   `using static` 在候选去重和歧义判断之前跳过不可见类型。
   `using static A.B` 则必须在解析导入时检查 B 是否可见。
4. `check_signatures` 递归检查字段、基类、实参、泛型约束、数组、元组和返回值。
   `public B[] Export()` 不能从公开类型泄漏私有 B。`internal` 当前按一次源码编译
   可访问处理。若日后改用分程序集引用，要在 `Audience::Assembly` 保存项目身份。
5. `src/gpu/records.rs` 保留完整设备布局，主机 `bindings` 排除局部私有结构体。
   包含内部描述符的外层记录、普通启动方法和泛型启动方法同步收窄到 `internal`。
   实际消费者是 `libraries/TorchSharp/AffineParameters.csxx` 的私有量化参数类。

```sh
python3 tools/verify_compat.py --compiler target/debug/csxx --prefix nested_access
python3 tools/probe_gpu_compiler.py target/debug/csxx --backend ascend-a3 --require nested_access --require gpu_private_record
cargo test --test objects -- private_nested nested_private
cargo test --test gpu -- device_private_structs gpu_generic_structs
```

仍需单独实现 `protected` 类型的派生类访问、泛型类中的嵌套枚举和结构体作为父类型的嵌套声明。
例如 `class Pack<T> { private enum Mode { Read, Write } }` 需要让枚举和其余子类型共享
外层参数前缀。当前 `EnumDecl` 在泛型实例化前就计算成员值。可复用枚举常量表，
把每个 `Pack<T>.Mode` 的类型身份放在对应的闭合类型里。增加
`typeof(Pack<int>.Mode) != typeof(Pack<long>.Mode)` 的可见域内回归，
再检查两个闭合枚举间的隐式赋值被拒绝。

## P1 语言与运行时

### P1.1 别名已在实验分支实现

`using T = TorchSharp.torch.Tensor;`、`using F = TorchSharp.torch.nn.functional;`
和 `using Scalar = float;` 可分别用于张量、函数调用和 GPU 的 `Scalar*` 形参。
当时 38 项探针中 NVIDIA 通过 36 项，昇腾通过 35 项。此后 FP64 已由 P0.126 补齐。

1. `src/ast.rs::UsingAlias` 保存 `loc/scope/name/target/global/namespace`，
   `target` 是完整 `Type`，包含闭合泛型实参、数组和元组字段名。
   `src/frontend.rs::Snapshot::resolve` 按项目 owner 收集 global，按源位置去掉命名空间
   继承产生的重复项。增量缓存必须在绑定之后计算依赖，否则只改 Imports.csxx 会沿用旧 ABI。
2. `src/namespaces/aliases.rs::prepare` 先处理外层作用域，同一层的 using 右侧互不可见。
   `alias_use` 区分完整类型、命名空间和限定路径。`global::` 从根查找，`N::` 只找命名空间别名。
   局部变量和泛型形参遮蔽同名别名。静态泛型调用保留 `E::TypeName`，否则会丢掉
   `using GI = Lib.Generic<int>` 中的 int。
3. `src/gpu/check.rs::declarations` 在添加内建方法前拒绝外部声明。`signature` 在
   `namespaces::resolve` 后检查真实类型，防止用别名绕过设备参数限制。
   尚未开放 `using unsafe P = int*;`。要支持它，需在解析每个类型使用点时携带
   `in_unsafe_context`，绑定别名后递归检查指针，不能只检查 using 所在行。
4. 用 `tests/compatibility/match/using_alias.csxx` 和 Roslyn 对照，`tests/using_static.rs`
   覆盖循环、冲突、跨项目隔离和同一缓存内 int → short → int。另见
   [TorchSharp 别名和反向传播](../tests/gpu/TorchAliases.csxx)。

### P1.2 托管线程字段已在实验分支实现

适用于 `[ThreadStatic] static DisposeScope current;`。运行时每个任务拥有独立堆。
工作线程等待嵌套任务时会借出同一条线程。直接把托管地址写进原生 TLS 会在工作线程
复用时读到另一个堆的对象。仅向 GC 加一份进程级根表还会让多个回收器访问同一对象头。

1. `src/sema.rs::valid_static_type` 递归传递 `rooted = entry.thread_local`。
   验证字段后只给这种存储开放类、数组、矩阵、字符串、Task 和含它们的结构。
   普通 static 仍报 CSXX2027，ref struct、Span、byref 和无 GC 的 profile 保留原限制。
2. `src/llvm.rs::lower` 调用 `src/llvm/gc.rs::reference_layout`。返回 null 的标量沿用
   原生 TLS。含引用字段只生成一个有唯一地址的 `thread_local global i8` 作键，
   用 `managed_statics[id]` 保存扫描布局。结构嵌套偏移通过 LLVM GEP 计算。
3. `Emitter::address` 在现有类型初始化检查后取 `llvm.threadlocal.address`，再发出
   `csxx_gc_thread_slot(key, sizeof(T), layout)`。大小来自 `GEP(T, null, 1)`，
   动态分配使用 `calloc`，不能在这个函数里触发 GC，编译器把取地址当成无安全点操作。
   每个槽独立分配，保证 `ref` 借出后首次访问其他槽也不会移动旧地址。
4. `runtime/csxx.c::collect_heap` 在遍历工作列表前对每个槽的 payload 调用
   `mark_fields`，并把 `layout[0]` 加入根计数。普通引用的布局为 `[1, 0]`，
   其余值类型共用数组元素的布局生成逻辑。清零字段后，下一轮即可回收不可达对象。
5. `runtime/tasks.c::detach_heap/restore_heap` 连同任务的堆切换槽链表。`run_task`
   在最终标记结果和异常前销毁槽，避免把仅由 TLS 保活的图拼进调用方。
   `release_heap` 清理主堆的槽。多次进入同一个任务堆并在同一工作线程执行才复用值。
   与 CLR 不同，同一线程执行两个独立任务时托管槽相互隔离。切换物理线程会换键，
   不具备 `AsyncLocal<T>` 的流动语义。外部线程直接进入动态库仍需配套退出钩子。
6. `cargo test --test thread_static` 在 Debug、Release 强制 GC。两线程例子对照
   Roslyn，覆盖自环、结构内引用、矩阵、数组、任务、ref 借出地址和清零。
   单线程例子让嵌套任务借用线程，异常后复用，再挂起恢复 24 次并交回数组。
   若大量 managed TLS 字段进入热循环，下一步按模块分组打包，生成相对偏移，
   以 `(heap, module TLS key)` 查一次并在无挂起区间复用基址。不能跨 await 提升。

### P1.3 从 IDisposable 识别张量

`if (item is Tensor t)` 在实验分支复用 `as` 与显式转换的匹配逻辑。切勿直接把接口
值解引用为 Tensor。Scope 中可能同时放入用户自己的 IDisposable 和 Parameter 子类。

1. `src/sema/com.rs::instance_matches` 枚举既满足静态来源又满足目标类型的具体类。
   来源是 sealed 时先排除不可能的接口转换。保留 COM 的 QueryInterface 路径。
2. `src/sema.rs` 在 `Present` 先把表达式存入临时局部，再逐个比较匹配集合内的类型标签。
   `src/llvm/objects.rs::is_instance` 先判空才读实例头。`Capture` 仅在匹配成功后
   通过 `AsInterface` 重标同一对象地址。无需分配包装器或复制设备句柄。
3. `src/parser/choices.rs::pattern_receiver` 把类型放进属性缓存键，避免兄弟类的
   `Id` 一个是 int、另一个是 string 时复用同一槽。语法阶段还不能把具名类型
   看成覆盖全部非空输入。`src/functional/expressions.rs` 使用目标类型推断闭包字段，
   可写捕获在成功边创建 cell 后清除外层捕获类型，防止把 cell 误认成张量。
4. 跑 `cargo test --test choices class_and_interface_patterns`。后续如果具体类型集合
   很大，可把 `IsInstance` 的多次短路比较合并为一次标签读取和小型位表。位表按
   最终模块中的类型标签编号生成，不能把某次增量编译的整数编号存进跨模块缓存。

### P1.4 合并多个源文件时保留调用环境

从 TorchSharp 的 `DisposeScope` 迁移中找到了三个小型复现。建议先把这些测试移入主编译器。

1. `tests/compatibility/match/partial_linq.csxx` 中同名命名空间的第二段有
   `using System.Linq;`，第一段没有。先合并 partial 会让 `ToArray` 和 `Sum` 丢失导入。
   实验分支在 `src/namespaces.rs::Resolver::expr` 按调用点记录行列，
   `src/functional/types.rs::Catalog` 再按源文件路径分组。合并后的方法、实例初始化器、
   静态初始化器和 lambda 都用调用点查表。不能取所有 partial 导入的并集。
   `tests/linq_semantics.rs` 在同一缓存中切换合法和非法声明，后者须报 CSXX2026。
2. `tests/compatibility/match/builtin_arity.csxx` 在同一文件里写 `Buffer.ByteLength`、
   `new Buffer<int>()`、`List` 和 `List<int>`。`Resolver::lookup_arity` 在判断二义性
   前先用 `SourceSymbols.arities` 和 `aliases::builtin_arities` 排除错误元数。
   `Setter::Internal` 保留自动属性的访问等级。当前多个源码项目合并为单一编译单元。
   将来若支持独立程序集，应在 `accessible` 对照声明程序集和调用程序集，
   同时检查反序列化构造器、required 成员和 ref 暴露。
3. 编译器合成 `SequenceSource#lambda4#iter` 仍然拥有自己的私有成员。
   `src/sema.rs::inside_declaration` 用完整所有者判断相等，区分 `.`、
   `#lambda` 边界与普通字符串前缀。先剥离合成后缀会让异步迭代器无法调用自己的
   `#ProduceAsync`。回归入口为 `cargo test --test phase3_async_generators yield_iterators`。

### P1.5 可写和只读扩展接收器已在实验分支实现

用于就地调整结构描述符或将句柄置零。例如 `views[i++].Advance(stride: 4, count: 2)`。
修改顺序影响地址身份、求值次数和最终泛型实例。

1. `src/parser/declarations.rs::method_parameters_inner` 将 `this ref` 和 `ref this`
   归一成 `extension=true` 加 `ByRef(T,false)`。`this in` 还记录 `param_in[0]`。
   `src/namespaces.rs::resolve_file` 在限定类型名后检查装箱前的真实类型。按引用的
   泛型接收者只允许 `ref T where T:struct` 或 `unmanaged`，`in` 需要具体值类型。
2. `src/functional/expressions.rs` 给 lambda 做上下文推断时只使用接收者的值类型。
   真实调用由 `src/sema/overloads.rs::resolve_call_ordered` 对每个候选单独处理，
   给引用接收者补 `Evidence::Value(ByRef(T,false))` 作精确推断。不能污染按值重载的证据。
3. `better` 比较解开的首参类型。`ref int` 和 `int` 同时适用时报歧义，`in int`
   和 `int` 同时适用时优先按值。静态显式调用仍要求 `E.Inc(ref x)`。
4. 选中 `ref` 后，把已经绑定的 HIR 交给 `aggregates.rs::checked_storage`
   和 `references.rs::borrow`。不能二次绑定 `views[i++]`，也不能借用一个临时副本。
   `in` 沿用已有的只读借用及必要的临时槽。`extensions.rs::ResolvedGroupError`
   让不可写接收器在当前命名空间报错，严禁退回更远一层的按值方法。
5. 运行 `cargo test --test objects -- extension` 和
   `python3 tools/verify_compat.py --prefix ref_extension`。Roslyn 对照 22 个结果，
   覆盖数组下标副作用、命名参数重排、泛型委托、可空整数和参数数组。现有 Span
   与原生缓冲元素的借用限制仍生效，跨挂起点需要额外的逃逸证明。

### P1.6 泛型外层在实验分支的实现

`generic_owner` 已通过。要移植这项改动，建议按以下顺序核对。

1. 在 [type_path](../src/parser/units.rs) 顺着限定名自左向右收集 `Vec<Type>`，每碰到一个中间段就把**至此累计**的参数数写入该段的内部名称。例子 `A<int>.B<double>.C<long>` 变成 `Type::Generic("A#arity1.B#arity2.C",[int,double,long])`。`A<int,double>.B.C<long>` 的第一段应为 `A#arity2`。只用总参数数做键会串用字段布局和静态存储。
2. [Enclosing::capture](../src/parser/declarations.rs) 先解析本层 `where`，再把外层的参数和约束插到本层列表的前缀。结构体的字段表和合成方法表都要包含同一组前缀。外层没有实例接收器传给内层。`new Container<string>.Node()` 必须验证外层 `where T:struct`，即使 Node 没有使用 T。
3. [nested_type 和 child_symbol](../src/namespaces/nested.rs) 处理 `using C = N.Container<int>`、`C.Node` 和类体里的 `Node` 简写。沿用已绑定的别名参数，只在调用位置解析显式给出的后缀。导入命名空间时允许通过 `SourceSymbols::generic_owners` 找到首段。对 `Outer<int>.Value.Name`，只有 Value 确实是嵌套类型时才把它折成 `TypeName`，对象属性仍然求值。
4. 在 [Expansion::enclosing_key](../src/generics.rs) 取 `closed_args(class)[..parent_arity]` 来闭合外层，不能取泛型方法的参数。仅在非限定调用需要外层方法时请求外层实例。查找顺序为当前类型及其基类、由近及远的外层、静态导入。私有成员沿词法路径单向可见。
5. 对照 [C# 14 程序](../tests/compatibility/match/generic_enclosing_types.csxx) 的 21 行输出。重点检查 `Entry<int>` 和 `Entry<long>` 的计数不串用，三级嵌套调用和同名方法各自返回 4 和 300。运行 `cargo test --test objects -- nested_generic_owners` 还会覆盖分文件 partial、错误参数数、私有权限及实例字段。当前仅支持公开嵌套类和结构体，外层为泛型时尚未支持嵌套枚举。内外两层同名参数需要先做符号重命名，当前报 CSXX2014。

### P1.7 流回调与委托

`[UnmanagedCallersOnly]` + `Marshal.GetFunctionPointer` 已有静态 ABI。特别注意 .NET 10 允许编译 `Marshal.GetFunctionPointerForDelegate(action)`，但当具体委托类型是 `Action<nint>` 时在运行期抛出 `ArgumentException`。请用具体的 `delegate void HostFn(nint data)` 单独验收成功路径。参见 [Microsoft 文档](https://learn.microsoft.com/en-us/dotnet/api/system.runtime.interopservices.marshal.getfunctionpointerfordelegate?view=net-10.0)。

**同步反向互操作已实现。** 原有 `delegate_callback` 探针保留泛型例子，另加 `native_delegate`。当时的 39 项探针在 NVIDIA 上均可编译，Ascend 950 仅拒绝 `gpu_double`，后续见 P0.126。探针只编译。`cargo test --test ffi2` 会构建 [C 调用方](../tests/ffi/delegate.c) 并真实执行捕获、实例方法、显式类型参数和混合宽度的传参与返回。

1. [functional/expressions.rs](../src/functional/expressions.rs) 用显式的 TDelegate 作为方法组及 lambda 的目标类型。`Contracts::collect` 保留 `class.delegate` 标记。不能通过是否存在名叫 Invoke 的方法推断类型。语义绑定入口在 [sema/callbacks.rs](../src/sema/callbacks.rs)，复用接口派发函数 ID。空引用优先抛出 `ArgumentNullException`。目前只支持原生宽度整数、整数、枚举、浮点和指针，按值传参，允许 void 返回。bool、char、含引用或需特殊 ABI 的类型暂报 CSXX2011。
2. [llvm/ffi/delegates.rs](../src/llvm/ffi/delegates.rs) 为每个 Invoke 生成 64 个静态入口，各自把自己的地址和原始参数交给一个 ABI 适配器。`f.locals[0]` 为托管接收者，不计入 C 参数。其余参数和返回值复用 `classify_type`、`lift_c_value`、`lower_arg_to_c`。`nint` 在托管侧是单字段结构，在 C 侧降为目标宽度的整数。`sema/incremental.rs` 必须重映射派发 ID。
3. [llvm/gc.rs](../src/llvm/gc.rs) 在第一轮收集所有回调派发 ID，下一轮把分配、轮询、故障和异常信息传入 FFI 调用点。`csxx_ffi_enter` 保存调用方根帧，适配器取 `csxx_ffi_current`。未捕获异常经 `csxx_pending` 带回外层，原生侧先收到零值。不要把回调异常直接跨 C 栈展开。
4. [runtime/ffi.c](../runtime/ffi.c) 以对象身份和表地址判重，每个槽位用独立原子标志。`runtime/csxx.c::prune_delegates` 在标记完成后、清除标记位和复用内存之前清理弱引用。`Job` 挂起时把弱表随堆保存，恢复时同时恢复。相同签名同时存活的不同委托超过 64 个会抛出 `InvalidOperationException`。在最后一次原生调用后写 `GC.KeepAlive(fn)`。调用方不得保留并使用已失效的地址。
5. [Weak.csxx](../tests/ffi/Weak.csxx) 让原生线程尝试调用另一个堆的入口，验证不会访问对象，再做槽位耗尽、回收、二次填满、异常、任务挂起和恢复。当前只保证持有该堆的同步调用。外部线程无法取得目标时返回零值。

**异步流回调用独立的静态 ABI。** [GpuHost](../examples/GpuHost/Program.csxx) 使用 `[UnmanagedCallersOnly] static void Finish(nint state)`，用 `Marshal.GetFunctionPointer` 获取地址。`cudaLaunchHostFunc` 分别直连 CUDA 和 `aclrtLaunchHostFunc`。载荷保持非托管，最后一次回放完成后再释放。提交前遇到当前堆的弱委托入口会返回 801，避免在驱动线程静默丢失调用。旧 `cudaStreamAddCallback` 还要求驱动执行状态，昇腾无等价签名时也返回 801。

如果继续做异步捕获闭包，需先实现跨线程投递与完成确认。注册表用 `(heap_id,slot,generation)`，在提交前强引用回调和载荷。设备线程只投递令牌，所有者线程执行回调并写入成功或异常，再解除流阻塞。同步等待要能同时服务投递队列，否则会形成所有者等流、流等所有者的死锁。提交失败、取消、图销毁、正常返回和异常均需要原子终态转换，最后一个在途执行完成时只释放一次。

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

## P0.8 让 Size 支持 foreach 和 LINQ 同时导入

`foreach (long d in new Size((2,3)))` 需要查找值类型的枚举模式。移植这部分时可以按
[foreach 规范](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/statements#1395-the-foreach-statement)
对照 `tests/compatibility/match/struct_foreach.csxx`。本分支已实现以下路径。

1. `src/sema/aggregates.rs` 在数组和 Span 的索引循环之后查找 `GetEnumerator`。
   类型 `Type::Struct(S)` 的实例成员放在 `ast::struct_members(S)`。
   对象表达式只求值一次。保存枚举器的可变局部槽位，在该槽位上调用返回 bool 的
   `MoveNext`，然后在同一个槽位读取 `Current`。若每轮复制枚举器，游标无法前进。
2. 值类型枚举器声明了 `IDisposable` 时，直接在 `finally` 用上述槽位调用
   `Dispose()`。建立枚举器的表达式在 try 外。验证耗尽、break、return、throw 四条路径
   都释放一次，且 Dispose 观察的是最后一次移动后的游标。类枚举器仍用原有接口分派。
3. `using System.Linq; using static TorchSharp.torch; var g = new Generator(42);`
   原来会误报同名类型。`src/namespaces/aliases.rs::builtin_arities` 为标准库迭代器声明
   泛型元数。解析 `Generator` 时在判断名字歧义前排除 `Generator<T>`。长期可从
   `stdlib/Linq.csxx` 的声明生成这个表，防止以后新增内部类型忘了登记。
4. 分别执行 `cargo test --test objects -- struct_enumerators` 和
   `cargo test --test using_static -- linq_iterator`。`tests/gpu/TorchSize.csxx`
   再覆盖真实源库的 tuple 转换、切片、拼接、索引、枚举、随机张量和视图梯度。
   尚未实现任意结构体到接口变量的装箱，直接枚举值类型无需分配装箱对象。

## P0.9 交错数组与集合表达式

上游 [broadcast_shapes](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.OtherOperations.cs#L97)
接收 `params long[][] shapes`。`jagged_shapes` 探针覆盖已分配的数组与嵌套字面量。
分支已实现普通一维数组的嵌套。

```csharp
long[][] dims = new long[2][];
dims[0] = [2, 1];
dims[1] = [3];
System.Console.WriteLine(Width(dims));
System.Console.WriteLine(Width([[2, 1], [3]]));
System.Console.WriteLine(Width([2, 1], [3]));
int Width(params long[][] shapes) => shapes[0].Length + shapes[1].Length;
```

1. `src/parser/aggregates.rs::array_type` 中最左的 rank 属于最深的语法节点。
   `new T[Count()][][]` 的最外层数组长度是 Count()，元素是 `T[][]`，初值为 null。
   只接受第一个 rank 带长度，声明时所有 rank 都无长度。继续拒绝矩形和交错混合 rank。
2. `src/sema/aggregates.rs::array` 在目标有元素类型时递归把子集合交给 `value_as`。
   `src/sema/overloads.rs` 把 `Argument::Items` 的元素也表示成 Argument，
   每个实参按源顺序绑定一次。针对每个候选的每一层验证元素转换，逐叶比较最佳转换。
   空行不给偏好。普通形式与 params 展开形式在候选确定后只构造一次外层数组。
3. `src/generics/infer.rs::Inference::elements` 用嵌套 `Evidence::Elements` 保留
   表达式层级。每次只在对应形参能提供行元素类型时下潜。`F<T>(T[][])` 可由
   `[[5],[8L]]` 推出 long，`F<T>(T[])` 不能据此自创一个 int[] 实参。
4. `src/llvm.rs` 已经为数组元素计算 `reference_layout`。外层每格含一个受 GC
   跟踪的行引用，不能用最内层标量的 stride 分配，不能把设备指针表当作托管数组传输。
   `CSXX_GC_STRESS=1 target/debug/csxx run tests/compatibility/match/jagged_arrays.csxx --release`
   验证浅拷贝、行别名、ref、三层数组、对象存活、越界和空行。Roslyn 与两种本机
   编译模式的 27 行结果一致。记录属性的序列化、跨工作线程和设备 ABI 仍有独立约束。

## P0.10 原始 Kernel 参数和指针运算优先级

`tests/compatibility/match/pointer_projection.csxx` 的最小复现如下。原来
`*(int*)slots[0]` 被解析为 `(*(int*)slots)[0]`，诊断 int 不能索引。

```csharp
unsafe {
    int n = 23;
    nint* slots = stackalloc nint[1];
    slots[0] = (nint)(&n);
    *(int*)slots[0] += 5;
    System.Console.WriteLine(n);
}
```

- `src/parser.rs::projection` 让索引、成员和箭头优先于连续的前缀 `*`、`&` 和转换。
  只沿未分组的前缀向内走，遇到 `ExprKind::Group` 停止。`invocation_target`
  在处理实参前分离前缀，让 `*(int*)Get()` 只调用 Get 一次。
  `src/parser/aggregates.rs::index` 让矩形下标和多参索引器也走同一条路径。
  Roslyn 和两种本机配置对齐 17 行输出。保留 `*p++` 与 `(*p)++` 的独立测试。
- [CUDA 参数布局](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__EXECUTION.html)
  以设备参数为准。`src/gpu/emit/dynamic.rs::Table::add` 的输入是
  `records::Entry.params`，不能用已扩宽的 csxx_invoke 参数。一个指针、byte、
  bool、short、int、long、Half 的宽度依次为 8、1、1、2、4、8、2，
  起始偏移依次为 0、8、9、10、12、16、24。`cudaFuncGetParamInfo` 用
  `offset = (end + width - 1) & ~(width - 1)`，然后 `end = offset + width`。
  当前支持的叶子都是 1/2/4/8 字节自然对齐值。
- `src/gpu/emit.rs::launcher` 在 NVIDIA 导出 `gpu_symbol_NAME`，返回 nvcc
  注册的 host stub。把 `gpu_launch_NAME` 普通 C 包装函数传给 CUDA 会得到错误入口。
  昇腾和 CPU 用模块内 ID，查出各槽宽度并检查空指针，再把参数装载为原类型，
  最后按外部 C ABI 扩宽。CPU 捕获时继续进入 `csxx_invoke_ID`，不可绕过捕获层。
- 后续优化可把尺寸字符串替换为只读 `{offset:u16,size:u8,align:u8,kind:u8}`
  表。加入向量与按值结构体之前，必须分离 size 和 align，检查偏移溢出。
  `gpu plan` 已经输出叶子路径、设备宽度和宿主桥接宽度，见下面的 P0.13。
  不能拿主机对象内存直接覆盖 PTX 参数区。为项目级多模块入口引入模块标识和代际，
  禁止用旧程序的数值 ID 调用别的 kernel。
- 验收用 `cargo test --test gpu -- raw_launch` 和 `tools/verify_gpu_ptx.py`。
  `examples/GpuLaunch` 比对输出值，`tests/gpu/cuda_launch.c` 校验 12 字节 dim3、
  64 位 size_t、指针表及占用率查询。PTX 检查七个参数的位宽。
  GPU 类型的跨后端限制见 [运行说明](gpu.md)。

## P0.11 显式计算图、参数快照与失败路径

从 [GpuDag](../examples/GpuDag/Program.csxx) 开始调试。输入有 259 个 int，
`fill(3) → Ramp(data,count,step,offset) → download`。先插入 download，依赖最后才补。
原实例的结果应为 `20 + 2*i`，克隆实例先禁用 Ramp 得到 3，启用后得到 `-5 + 5*i`，
更新参数、释放源图后得到 `7 - 2*i`。第 259 个及以后的线程不能写输出。

**分支已有的运行时实现**

- [GraphNodes.csxx](../runtime/gpu/GraphNodes.csxx) 保留 CUDA 12.6 同名函数和结构体。
  [CUDA 图接口](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__GRAPH.html)
  在 NVIDIA 交给 cudart。CPU 和昇腾将显式图按拓扑序提交到同一条流，独立节点未做并发。
  用 `cudaStreamBeginCapture` 获得的 CANN 模型没有可枚举的编辑表，查询图拓扑返回 801。
- [GraphDag.csxx](../runtime/gpu/GraphDag.csxx) 先核对整批边，再修改入度和邻接表。
  实例化时深拷贝节点及边，入度归零的节点进队列，每条边递减一次，访问数不符就报环。
  克隆图的节点按源节点 ID 查找。提交只持有 Busy 标记，不在全局锁内调用用户代码。
- [GraphData.csxx](../runtime/gpu/GraphData.csxx) 的 `Snapshot` 接受宽度 `8424`，
  64 位平台分配 64 字节，前 32 字节是指针表，后 32 字节为四个 8 字节对齐槽。
  第三个槽从 `&step` 仅读 2 字节。`data` 槽拷设备地址的值。读写该地址的缓冲区
  由调用者持有到最后一次完成，禁止保存 `stackalloc` 出来的 argv 或 &step。
- [Graphs.csxx](../runtime/gpu/Graphs.csxx) 的 `Execute` 即使在提交一半失败时也记录
  完成事件。记录失败就置 `Unfenced`，下次跨流使用或释放时同步原流。优先返回最早
  的提交错误。等待失败保留句柄和所有权，允许重试。不要把失败理解成没有工作入队。

**给编译器的具体改动建议**

1. 已在 `src/gpu/emit/abi.rs` 和 `dynamic.rs` 统一布局，输出每个叶子的
   `(field_path, raw_bytes, host_bytes, align, is_pointer, address_space)`。
   CPU 捕获、显式图、PTX 入口共用叶子顺序，按各自 ABI 选 raw 或 host 宽度。
   对 `layout.len() * 16`、行距与行数的乘加做溢出检查。对 bool、short、Half、BF16
   生成带前后哨兵的读取用例。不能直接以主机结构体的 `sizeof` 推导设备布局。
2. 在 P0.5 的 `capture_safe` 分析后生成设备缓冲区读写集。已知别名的访问按范围判断，
   未知地址先按整块保守处理。读后写、写后读和写后写都要有边。读后读可共用前驱。
   如引入多流，计算每条边的最后一次使用点，跨流时从生产者记录事件并在消费者等待。
   遇到主机回调、外部流、未知副作用，先封闭当前区域。不要把 `cudaGraphLaunch`
   的返回点作为 arena 释放点。
3. 将图参数区分成按值快照和按地址引用。循环内变化的 KV 长度、位置、采样随机数
   可放进同一块设备控制区，每次重放先按流顺序更新它。若仍按值传入，保留源节点，
   逐步调用 `cudaGraphExecKernelNodeSetParams`。更新失败应中止本次解码，不能误用旧步号。
4. 验收命令 `cargo test --test gpu -- explicit_graph graph_replay ascend_ffi`。
   [GraphDagState](../tests/gpu/GraphDagState.csxx) 验证 8192 节点链、环、失效 ID、
   非法批量边、跨图引用及二维填充保护区。[ABI 故障注入](../tests/gpu/AscendAbi.csxx)
   检查第二个节点失败和第一次等待失败。上述检查不证明实际设备能并发执行或零开销重放。

## P0.12 随机数是可观察的副作用

[Generator.csxx](../libraries/TorchSharp/Generator.csxx) 和
[Distributions.csxx](../libraries/TorchSharp/Distributions.csxx) 已在宿主实现同一套
MT19937。对齐的是 [PyTorch CPU 分布实现](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/cpu/DistributionTemplates.h)。
保留 `manual_seed`、独立 `Generator`、5056 字节状态和正态分布的备用样本。
不要把 `torch.cuda` 的设备位置解释成 Philox 位流已经对齐。

| 调用 | 消耗的 32 位字数 | 优化时容易破坏的顺序 |
|---|---|---|
| `bernoulli_(double)` | 每元素 2 个 | p=0 或 1 仍然消耗字 |
| `bernoulli_(Tensor)` | p 为 Double 时 2 个，其余浮点 1 个 | 按输出步长遍历，用同一坐标映射广播后的 p |
| `geometric_ / cauchy_ / exponential_` | 每元素 2 个 | 先高位再低位，取低 53 位除以 2⁵³ |
| `log_normal_` | 每对正态样本 4 个，可能先用上次的备用样本 | 连续两次奇数长度调用要共享缓存 |
| `poisson` | 与输入及拒绝次数相关，零率不消耗 | λ<10 用乘积法，否则用 PTRS，不能预扣固定字数 |
| `multinomial` | 单次或无放回按所有权重，其他按行数乘采样数，每个 2 个 | 前者取权重除以指数样本再排序，后者用逐行 CDF |

给优化器的实现建议如下。

1. 在图中为每个独立的生成器串联一条状态依赖，形式为
   `(samples, state1) = draw(state0, shape, dtype, traversal)`。未知别名与默认生成器
   保守合并。`manual_seed / set_state` 写入，`get_state` 读取，禁止跨过它们消除、
   复制、重排或公共子表达式合并随机调用。传入非法概率或越界形状要在取数前失败。
2. 设备随机路径可先把定长字流写进 pinned 缓冲区，完成事件后再复用，设备做分布变换。
   若要与 CUDA 的随机序列对齐，再独立实现 Philox seed、offset 和每次启动保留区间，
   把算法版本、偏移和图重放步号写入元数据。不要把本分支 CPU 状态解释成设备状态。
3. `tests/gpu/TorchDistributions.csxx` 检查别名、转置视图、失败后状态不变和零梯度。
   `tools/verify_torchsharp.py --group random_distributions` 再比对 4 种浮点 dtype，
   多项采样、跨阈值泊松采样和末尾所有状态字节。复现时指定编译器路径为首个参数。

### 用 nn.init 复现重载和精度问题

`tests/gpu/TorchInit.csxx` 可以作为编译器端到端回归。以下三处可直接下断点。

1. `src/sema/conversions.rs` 为 `nn.init.constant_(x, 9007199254741009L)` 选中
   `Scalar.op_Implicit(long)`，先按 Int64 算精确匹配，再考虑标准隐式转换和用户转换。
   `Scalar` 是引用类型，`torch.Size` 是值类型，两者都要支持转换。字面量 `1` 调
   `x.fill_(1)` 时优先已有的标准整数重载。不能因增加 `fill_(Scalar)` 改变这个调用。
2. `CalculateFanInAndFanOut` 返回的元组必须在跨文件引用时保留 `fanIn` 和 `fanOut`，
   并且在解构时只计算一次。形状 [8,3,3,4] 的结果是 (36,96)。对空权重不能解引用
   第一个卷积核来求感受野。`nn.init.FanInOut.FanOut` 等嵌套枚举也要进入默认参数绑定。
3. [Init.csxx](../libraries/TorchSharp/Init.csxx) 对截断正态在区间概率大于 0.3 时
   生成整块正态提案，否则用一块均匀提案加一块接受阈值。整块重采样只覆盖上轮拒绝的
   位置。不能将循环优化为仅生成剩余位置的随机数。正交初始化应先生成原形状的连续矩阵，
   需要时再转置，对 QR 的 Q 按 R 的对角线符号逐列校正。`Linear(9,11,dtype:float64)`
   连同偏置消耗 220 个 32 位随机字，先生成 Float32 再转型会少取 110 个。

## P0.13 直接读取 launch_abi 核对布局

实验分支已经实现。移植入口为 [records.rs](../src/gpu/records.rs) 的 `Records::expand`、
[abi.rs](../src/gpu/emit/abi.rs) 的 `width / bridge_type / launch_abi` 和
[emit.rs](../src/gpu/emit.rs) 的 `bindings / launcher`。叶子路径由参数槽编号与
声明字段组成。不要从生成的 C++ 名称反推原始类型，`ushort`、`Half`、`BFloat16`
在 C++ 边界的物理表示相同。

```sh
target/debug/csxx gpu plan examples/GpuDescriptors --backend cpu > target/abi.json
python3 -c 'import json; x=json.load(open("target/abi.json")); print(x["launch_abi"]["Paint"]["parameters"][7])'
```

| 查哪一层 | `region.active` 的期望值 | 如何算 |
|---|---:|---|
| `input` | 1 | 第二个源参数，前面是 dst |
| `record_offset` | 23 | 从 Region 起始地址累加各层字段偏移 |
| `index` | 7 | 结构体按声明次序深度优先展开，指针表从零开始计 |
| `raw_offset` | 31 | 前一个参数的尾地址按当前参数的 `align` 向上对齐 |
| `raw_bytes` | 1 | 从 argv[7] 指向的对象只读一个字节 |
| `host_index` | 14 | 显式网格的 C 入口有六个维度和一个 stream 前缀 |
| `host_bytes` | 4 | bool 在桥接时转换为 0 或 1 |
| `cpu_capture_offset` | 104 | 8 × (6 + 7)，重放时另传 stream |
| `portable_capture_offset` | 104 | CPU 和昇腾已有图捕获均使用此值，NVIDIA 为 null |

`Cuda.Kernel` 仅接受 `raw_launch=true` 的条目。`raw_extent` 是最后一项的末端，
没有末尾补齐。`cudaLaunchKernel` 接受逐个指向实参存储的地址。连续字节区不能直接
转成 `void**`。tile 的 stream 在参数末尾，ACLNN 专用入口没有 C 包装符号。
跨后端逐项比较 `type、field_path、raw_bytes、host_bytes` 即可，别要求调度和符号相等。

验收先运行 `cargo test --test gpu -- raw_launch gpu_value_descriptors matrix_tile_chooses`。
`tools/verify_gpu_ptx.py` 解出全局入口名，将各 PTX `.param` 按顺序与 `raw_bytes * 8`
比较。要继续支持向量、显式对齐或保留结构体 ABI 时，先给 `width` 拆出独立的对齐规则，
同步修改 `cudaFuncGetParamInfo`、`GraphData.Snapshot` 和捕获槽大小，再扩展 PTX 比对器。

## P0.14 把返回指针的调用作为可写左值

测试源 [pointer_call_target.csxx](../tests/compatibility/match/pointer_call_target.csxx)
在 Roslyn C# 14、CSharpX Debug 和 Release 输出相同。编译器探针名 `pointer_call_target`。
这个分支已修好，移植时请同时带上 [pointers.rs](../src/parser/pointers.rs)、
[parser.rs](../src/parser.rs) 和负例。

```csharp
unsafe int* Pick(int* a, int* b, bool useA) => useA ? a : b;
unsafe {
    int x = 10, y = 17;
    *Pick(&x, &y, true) += 2;
    System.Console.WriteLine(x);
}
```

- Tree-sitter 会先把 `*Pick(...)` 分组成 `(*Pick)(...)`，调用节点作为赋值左侧时
  可能产生 ERROR，零参数的 `*ptr.Read() = value` 甚至把等号吞进参数列表。
  在带错的语法树中按 token 配平括号，核对函数前缀和赋值运算符，排除 `==` 与 `=>`。
  只改写外层参数列表的两个分隔符，非空时使用中括号，空时使用空格。保留原字节范围。
- 重解析后要求该范围正好是赋值左侧，可跳过外层分组。重新检查 `unsafe`。
  `Reader::invocation_target` 接收原参数节点或空参数，并在前缀内部绑定一次调用。
  恢复后根节点必须是解引用。普通 `Get() = 2`、`a * Get(b) = 2` 仍须拒绝。
- 对 `*Pick(...) += Rhs()`，按顺序计算 `addr = Pick(...)`、`old = load(addr)`、
  `rhs = Rhs()`、`store(addr, old + rhs)`。即使右侧把 x 改为 900，返回 2，
  结果仍应为 12。GPU 生成器见 `src/gpu/emit/body.rs::assign`。仅用纯右值测试
  无法发现重复调用或先读右侧的问题。

## P0.15 从参数读写集生成依赖边

`gpu plan` 已报告 `launch_abi[入口名].effects`。这是全缓冲区级的保守集合。
索引按源形参编号，与展开后的叶子下标分开。读指针变量的值或判断是否为空不算解引用。
分支路径取并集，实际调用中两个不同的参数仍可能是同一缓冲区的别名。

| 入口 | reads | writes | atomics | 原因 |
|---|---|---|---|---|
| `Matmul` | 0,1 | 2 | 空 | 读左右矩阵，写输出 |
| `AddRmsNorm` | 0,1,2 | 3,4 | 空 | 残差和与归一化结果都是输出 |
| `RowMaxWithIndex` | 0 | 1,4 | 空 | 中间有两个尺寸参数 |
| `L2Finish` | 0,1,2 | 2 | 空 | 第三个指针原地更新点积 |
| `GpuReduction.Sum` | 0,1 | 1 | 1 | 最终 atomicAdd 读改写 total，共享数组不进入参数集 |

**已经实现的算法**

1. `src/gpu/check.rs::check_calls` 在检查递归时保留所有用户函数的叶子优先拓扑序。
   `src/gpu/effects.rs::infer` 按顺序生成函数摘要，内建 tile 按固定签名区分输入输出。
   GPU 原子操作同时设 READ、WRITE、ATOMIC。未知指针形参保守标成读写和可能返回。
2. `Flow::visit` 返回一个表达式可能来源的指针局部变量集合。`p=q+offset`
   给 `sources[p]` 加入 q。写 `*p=x` 仅设 WRITE，`*p+=x` 同时设 READ。
   `return flag?p:q` 给两者标 RETURNED。调用时把返回来源映射回对应实参，
   保留读写位并按调用现场的结果用途继续传播。不能把 helper 内部的形参号当成入口形参号。
3. `Flow::solve` 以非空位集为工作队列。每次把使用者的位并入其来源，只有位集增加
   才重新排队。四个位单调增长，循环携带别名会收敛。私有数组和 shared 不指向外部形参。
   `block_sync` 和 `warp_collective` 反映源码中的显式同步，不含 tile 生成器内部引入的屏障。
4. 用 `cargo test --test gpu -- launch_effects row_tiles_share private_arrays_preserve`
   验证条件返回、循环跨轮传递、反向指针加法、共享内存、原子更新及多输出 tile。

**还要接到宿主图构造器的部分**

- 为每个已解析的存储区间维护 `last_writer` 和 `pending_readers`，键用
  `(device, allocation_generation, begin_byte, end_byte)`。先以 64 位 checked 乘加计算范围。
  对跨步视图先取保守包围区间。未知外部地址与所有可能重叠区间冲突。
- 先把一次调用内的别名折叠成读、写或读改写，再与此前的状态比较，禁止生成自环。
  读依赖上次写，写依赖上次写和全部未完成读。更新部分区间时分割剩余区间，
  不能用一次小范围写清空整块缓冲区的读者。
- 同流通过入队顺序满足依赖。跨流添加事件或 DAG 边。执行失败后已提交的前缀必须保留
  完成标记，释放沿用 P0.11。没有物理地址、代际或流信息时，这份摘要只能用于诊断。

## P0.16 从 tile-rs 第 10 项区分两种 RoPE 的地址公式

[公开样例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)是相邻通道，已有的模型用前后半区。
在 `src/gpu/check.rs` 注册 `TileRotaryInterleaved` 和 `TileMlaPrepareInterleaved`，
`src/gpu/effects.rs` 保持前三个指针只读，第四个指针只写。与默认布局的参数顺序、类型、
启动检查完全相同。在 `RotaryPlan::recognize` 的 `(packed, interleaved)` 匹配里
对四个入口分别固定布局，避免每个线程判断运行时标志。`gpu plan` 可核对 `layout`。

**已实现的地址与校验**

1. `span = R/2`，`base = row*(C+R)+C`，普通旋转 C 为 0。相邻布局读写
   `base+2*j` 和 `base+2*j+1`，原布局读写 `base+j` 和 `base+j+span`。
   两种布局都读 `(row%seq)*span+j` 的 cos 和 sin。即使 C 是奇数，配对也从后缀起点算。
   同一线程要先读两端，再写两端。`src/gpu/tile/rotary.mlir` 用常量条件选择步幅及间隔，
   经过 canonicalize 后循环中不需要分支。
2. A2/A3 的 `src/gpu/tile/rotary.rs::vector` 固定 W=1024，每段 W 个四字节数。
   第 0 到 3 段为 a、b、cos、sin。第 4、5 段先连续读入 2v 个元素，再用作乘积，
   最后装交错输出。第 6、7 段分别存实部和虚部。第 8 段为 even，第 9、10 段为 zip。
   一共 `11*1024*4 = 45056` 字节。按核初始化 `min(span,W)` 对偏移，跨行复用。
   单个尾块 v 对只搬运 8v 字节，表各 4v 字节。
3. [Gather](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0092.html)
   的表和基址都用字节。`even[j] = 8*j`，用 base=0、4 各取 v 个 FP32。
   `zip[2*j]=4*j`，`zip[2*j+1]=4*(W+j)`。尾块第二个式子仍用 W，误用 v
   会读未写位置。重用乘积缓冲前要完成对它的所有读取。只在输出重排后写回 GM。
4. 验收用 `python3 tools/verify_gpu_rows.py target/debug/csxx --mla-only` 和
   `python3 tools/verify_gpu_mlir.py target/debug/csxx --llvm-bin <LLVM目录>`。
   覆盖 R=2、14、128、2048、2050、4110，C=1、7、19、32、65、256，检查尾部哨兵、
   原地别名、非整块、多头以及读字节数。`paired_rotary` 对照 PyTorch 验证前向和三路梯度。
   在真机测量时单独记录初始化偏移表、每块三次 Gather 及屏障开销。不要用主机模型的时间代替。

## P0.17 给交叉熵生成单值输出，避免构造整张标签矩阵

[tile-rs 第 13 项](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
用 32 个样本、32,000 类期望 32 个独立 loss。FP32 logits 占 4,096,000 字节，
同样大小的 one-hot、log_softmax、逐元素乘积各再占一份。实验分支的 `RowCrossEntropy`
在输入已连续时只传 32 个 int32 标签并输出 32 个 FP32。内存总量另算输入、对齐、临时区和运行时。
`tests/gpu/TorchClassification.csxx` 的小批量验收对 3 行断言设备常驻字节增量为 12，
只提交一次，不下载 logits。CPU 模拟后端的计数不能代表真机峰值。

**实现路径**

1. `src/gpu/check.rs` 增加 `TileCrossEntropy(float* x,float* y,int rows,int cols,int* labels)`
   和 `TileLogSumExp(float* x,float* y,int rows,int cols)`。`src/gpu/tile/mlir.rs`
   要显式把 `int*` 映到 `memref<?xi32>`。`src/gpu/effects.rs` 里交叉熵第 4 号参数
   是输入，行最大值和索引的第 4 号参数是输出。两个 ABI 有相同参数个数，禁止按个数推断读写。
2. `src/gpu/tile/rows.rs` 的 `Kind::normalize` 控制是否计算行峰值与指数和，
   `Kind::full_output` 控制写 rows 还是 rows*cols。行规约入口先验证两个维度，
   再用 `rows > INT_MAX/cols` 拦截乘法溢出。每个缓冲用 `sizeof(*ptr)` 计算字节区间。
   检查地址绕回、x 与 y、labels 与 y 的部分重叠。原始入口对越界标签写 0 避免非法读取。
   `LogReductions.csxx::ClassIndices` 先用整数读 64 位类别，在宿主报错，只将 ignore_index 转为 -1。
3. 工作线程保留局部峰值 m 和归一化和 s。遇到更高值 a 时执行
   `s = s*exp(m-a)+1, m = a`，否则 `s += exp(a-m)`。合并后
   `M=max(m), S=sum(s*exp(m-M))`。交叉熵写 `(M-x[t])+log(S)`，
   不能先算 `M+log(S)`。用三个相同的 1e6 复现 FP32 消减。SIMT 的 lane 0 为有效类别
   多读一个分数。AIV 从当前块 `x.GetValue(t-pos)` 留下该值，精确一次读完 logits。
   每核 16,448 字节，1024 元素的四段向量区、32 字节标签区和 32 字节规约结果。
4. `LogSumExp` 写 `M+log(S)`，峰值移位要有限。全负无穷得到负无穷，含正无穷且无 NaN
   时得到正无穷。不能让前面遇到的 NaN 被后续更高值覆盖。CPU/MLIR 参考按顺序累加时使用
   double，设备按块 FP32 累加。对照允许舍入误差。
5. `LogReductions.csxx::CrossEntropyGradient` 用新分配的 softmax 结果做原地
   `(p - (j==label))*dy`。被忽略的行直接置零。`create_graph:true` 走可微表达式。
   保存原始标签的版本，前向之后改动标签要在 backward 前报错。平滑、概率目标、半精度使用
   组合路径。FP16/BF16 最后一维 log_softmax 的 sum 及 log(sum) 都要经过存储精度，
   详见 [ATen 实现](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/cpu/LogSoftmaxKernelImpl.h)。

**已有设备索引优化和编译器后续工作**

- 在图中匹配 `log_softmax(x,dim) → gather(label) → neg`。要求中间张量无其他使用者，
  不对外暴露别名，允许的 dtype、标签轴、忽略值和梯度规则都已证明。用 P0.15 的 effects
  检查中间没有可见写入。类别权重与平滑先留在图外。优先保留源码位置给异常定位。
- `LogReductions.csxx::ClassIndices` 已接入带上界证明的标签。当标签来自同一版本的
  `argmax`，且 `0 < IndexLimit <= classes`、整型未截断、ignore_index 不在取值范围时，
  无权重 FP32 路径直接用 `NarrowClassIndices` 在设备把 int64 转 int32。测试通过别名改写
  一个标签后应重新走范围检查。下一步可直接生成 int64 标签入口，省去一次转换提交。
  对不可信的显存标签，用设备端范围检查给出首个无效位置，在同步点回传。不能吞掉非法输入。
- 先跑 `cargo test --test gpu -- row_losses_guard row_tiles_share`，
  再执行 `tools/verify_gpu_rows.py <csxx> --loss-only` 和
  `tools/verify_torchsharp.py <csxx> --backend cpu --device CUDA --scoped --group classification`。
  保留 1、7、32、63、129、256、257、1024、1025、2051、32000 列覆盖尾块和不同线程数。

## P0.18 让行索引和掩码成为可调度的搬运操作

第 11、12、17 项的第一版 A2/A3 需要串行模拟整张线程网格。现在用
[MovementPlan](../src/gpu/tile/movement.rs) 表达，绑定声明在
[check::PRELUDE](../src/gpu/check.rs)，调用见 [Kernels](../libraries/TorchSharp/Kernels.csxx)。
每个入口的形参顺序固定，`T` 表示 8、16、32、64 位无符号存储。`w` 是每行的元素个数。
`available` 是可读元素个数，和字节数、行数都不同。

| 入口签名简写 | 映射 | 边界 |
|---|---|---|
| `TileGatherRows(T* src, int* map, T* dst, available, rows, w)` | `src[map[r]+j]` | 先验证 `0 <= map[r] <= available-w` |
| `TileGatherTokens(T* src, long* map, T* dst, available, rows, w)` | `src[map[r]*w+j]` | 保持 i64 比较到 `map[r] < available/w` 成立且非负后才收窄，支持 16/32/64 位 |
| `TileReplaceRows(T* x, T* src, int* map, T* dst, available, rows, w)` | `map[r] == -1` 时保留 `x[r*w+j]`，有效时读 `src[map[r]+j]` | [LastWrites](../libraries/TorchSharp/Scatter.csxx) 按原顺序更新映射。重复覆盖取最后一个，累加仍走稳定分组 |
| `TileTriangle(T* x, T* dst, rows, w, height, edge, upper, fill)` | `r % height` 为矩阵内行号。`upper` 取 0 或 1，分别保留左段和右段 | 用 i64 求 `cut=clamp(r%height+edge+(1-upper),0,w)`，两段 DMA 各取实际长度 |

1. `single_call` 取得封闭的内建函数符号后，验证每个实参均为对应位置的 `Load`。形参的交换、
   表达式实参或额外写入都必须阻止本次降级。`effects::intrinsic` 为每个输入标读，唯一目标标写。
2. 主机包装器检查 `rows >= 0`、`w > 0`、`rows <= INT_MAX / w`，拒绝目标与任何输入的部分重叠、
   地址回绕及不对齐。空批次允许空指针。原始指针的实际分配长度仍由调用方保证。
   普通 TorchSharp 下标在提交前检查，设备端快路径需要 `IndexLimit` 证明。底层手写 tile
   如遇非法 map，读取返回全零，替换保留原行。这个防越界规则不能代替上层错误处理。
3. AIV 用 `floor(rows*core/cores)` 切连续行，每块读取不超过 256 个索引，
   每次搬运不超过 4096 字节，`DataCopyPad` 的长度是逻辑字节数。不要将末段向上写满 32 字节。
   空白、有效数据、索引使用不相交的 UB 区域。最大占用 10240 字节。对照
   [DataCopyPad](https://www.hiascend.com/en-sg/document/detail/en/canncommercial/850/API/ascendcopapi/atlasascendc_api_07_0265.html)
   和 [Duplicate](https://www.hiascend.com/en-sg/document/detail/en/canncommercial/850/API/ascendcopapi/atlasascendc_api_07_0088.html)。
   `Duplicate` 只用支持的位宽。8 位复制字节到 32 位模式，64 位两半不同时单独预填本地块。
4. `tools/verify_gpu_rows.py <csxx> --movement-only` 提取生成体及宿主检查，每个后端模型 367 次调用。
   `tools/verify_gpu_mlir.py` 用独立 LLVM 路径执行 343 次。检查符号零、NaN 载荷、
   负下标、巨大的 i64、空源、极端对角线、跨 256 个索引及 UB 边界的尾块。
   实机还需覆盖相邻行共享一条 32 字节边界的写入并检查保护字节。
5. 已合并连续 map 项。仅当 `p[i+1]==p[i]+w`（Token 入口的步长是 1）、两项都合法、
   源相同、目标连续、长度不超过当前 UB 块才延长传输。`-1` 的保留段只能和保留段合并。
   以模型的两个 AIV 核、1024 个单元素下标为例，连续映射应为 12 次 DMA（4 次 map、
   4 次读、4 次写），倒序应为 2052 次。这个数字受核数及切分策略影响，不是硬件延迟。
6. 后续要让 `gpu plan` 暴露 `rowsPerCore` 和 `mapBatch` 的决策依据。实机分别统计 1、2、
   8、16、32 核的搬运量和耗时。对 `w=1` 且连续的输入，增大核心数会缩短每段 DMA，
   需要和启动开销一起计入代价模型。对 `w=4096` 以上且只有一行时，可以将列块分给多个核心。

## P0.19 保留精度转换的舍入规则

已实现 [CastPlan](../src/gpu/tile/cast.rs)。同一组 `TileCast(input, output, count)`
重载覆盖 FP32 与 FP16/BF16 的双向转换，另有 INT8 到 FP32。CSharpX 使用
`System.Half` 和 `CSharpX.BFloat16` 的全名声明内建函数。即使用户没有引入命名空间，
独立 GPU 文件也应能编译。

- 在绑定阶段记录 `source`、`destination` 和 `rounding`。不能从 ABI 上的 `uint16_t*`
  反推类型。收窄使用最近偶数舍入，扩大精度与 INT8 解包均为精确操作。SIMT 和 CPU
  调用 [reduced.hpp](../runtime/gpu/reduced.hpp)。MLIR 依次对应 `arith.truncf`、
  `arith.extf`、`arith.sitofp`。目标区间与输入必须分离，长度检查按各自的元素宽度换算。
- A2/A3 每块 2048 个元素。按字节安排 UB，`[0,8192)` 为 FP32，`[8192,12288)` 为
  FP16 或 BF16 原始位，`[12288,20480)` 为幅值，后面两个 256 字节的位图，总计 20992 字节。
  INT8 扩展由 INT8 到 FP16 再到 FP32，整数绝对值不超过 128，精确表示，总计 14336 字节。
- 按 [Cast](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0073.html)
  的舍入模式选择 `CAST_RINT` 或 `CAST_NONE`。CANN 的默认溢出饱和可能与 PyTorch 不同。
  不要在 A2/A3 依赖 [SetCtrlSpr](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_00091.html)
  调整 CTRL 寄存器。对 FP32 一侧取绝对值，通过
  [Compares](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0068.html)
  求两个位图，分别是 `abs(x) >= minNormal` 和 `abs(x) < maxFinite`。参数取
  `(2^-14,65504)` 或 `(2^-126,(2-2^-7)*2^127)`。两个 uint32 位图的交集为全 1 时，
  这 32 项无需标量修正。其余位置按原始输入位重新计算。NaN 检查类别，不要求载荷一致。
- `Compares` 要求参与的源数据为 256 字节倍数。输入是 float，比较个数向上取整到 64。
  最后 64 个幅值先用 1 预填，`Abs` 仅覆盖有效输入。DMA 长度仍是 `n*sizeof(T)`。
  设备模型刻意模拟饱和和次正规数冲零，防止只在正常数上测试得到假阳性。
- `tools/verify_gpu_rows.py <csxx> --cast-only` 与 `tools/verify_gpu_mlir.py` 分别验证 677508 个值。
  每种 16 位编码都做扩大和回写。相邻两点的中点用 FP32 准确表示，分别测中点位模式减一、
  不变、加一，含两个符号和最大有限值后的溢出边界。另用
  `tools/verify_gpu_precision.py` 对照 PyTorch 的 FP32、FP64 输入。
- 后续融合时让精度转换保留在表达式 DAG 中。`FP32 → FP16 → FP32` 存在可观察的舍入，
  不能按恒等式删除。`Cast → Matmul` 可以取消中间 GM 写回，但寄存器或 UB 内依然需要
  在乘法前完成该舍入。将 `1+2^-11` 和 `1+2^-11+2^-23` 分别与单位矩阵相乘，
  第一个结果应为 1，第二个应为 `1+2^-10`。这个反例可以防止融合错误。

## P0.20 在 A2/A3 分配独立 block 并合并写回

[可执行例子](../examples/GpuBlocks/Kernels.csxx) 用三维 grid 和三维 block。
[编译器](../src/gpu/blocks.rs) 把两个声明收集为 `block_plans`。
[生成的 C++ 模板](../src/gpu/blocks/staging.hpp) 处理 GM 和 UB。
同一份 CSharpX 文件仍能用 CPU、NVIDIA、昇腾 950、A2、A3 上的入口 ABI。

```csharp
public static void Twice(float* x, float* dst, int n)
{
    BlockRead(x, n);
    BlockWrite(dst, n);
    int i = blockIdx.x * blockDim.x + threadIdx.x;
    if (i < n) dst[i] = x[i] * 2.0f;
}
```

### 编译阶段

1. 解析器不需要增加关键字。在 `check::prelude` 注册有类型的 `BlockRead` 和
   `BlockWrite` 重载。只认解析到内部 `gpu_block_read_...` 和 `gpu_block_write_...`
   的调用。用普通方法绑定处理参数类型与重载，不能按源文本匹配方法名。
2. `blocks::collect` 遍历已经绑定的 HIR，收集入口最前方的无条件表达式语句。
   移除声明语句后再做 `effects::infer`，只接受访问集与声明完全一致的程序。
   对每个指针参数 i，统计 `Load(i)` 数、以 i 为根的直接解引用数和作为普通赋值左值的次数。
   前两个必须相等且非零。输出参数的第三个数必须等于第二个，输入必须为零。
   复合赋值、传给 helper、经另一个局部指针间接访问、经地址算术回写参数都会拒绝。
   私有 `stackalloc` 数组及其 helper 没有这个限制。
3. 表达式只允许非负整数、int 形参、`gridDim`、`blockDim`、加乘除和有限的条件选择。
   分支条件可以是 bool 形参或 int 形参与零的相等比较。`threadIdx` 或 `blockIdx`
   不能参与范围计算。形参可能在核内改变，范围一律取入核时的值。
   [宿主检查](../src/gpu/blocks/guard.hpp) 按原运算树检查每个中间结果。用 i64 计算加乘，
   超过 INT_MAX 或除以非正数返回负哨兵。`(INT_MAX*2)*0` 仍需报错，条件未选中的分支不求值。
4. 所有目标的 launcher 在启动前检查空指针、地址对齐、区间回绕和写冲突。
   对两个非空区间，`a.begin < b.end && b.begin < a.end` 且至少一个写入时返回错误 1。
   输入可以共享，长度 0 的可选输出可传空指针。现有 graph 参数布局和 grid/block 接口不变。
5. 程序员仍需保证每个输出元素的写入者唯一，访问不超过声明的逻辑长度，且实际分配足够。
   例如 `dst[threadIdx.x]` 在 `gridDim.x > 1` 时可能有多个写入者。当前检查只证明参数访问方向，
   未证明索引映射是单射。不得仅凭 `effects.read/write` 自动把任意内核调成多核。

### 调度与缓存

`groups = gx*gy*gz`，`cores = min(groups,32)`。第 c 核覆盖
`[floor(groups*c/cores),floor(groups*(c+1)/cores))`。块号 b 还原为
`(b%gx,b/gx%gy,b/gx/gy)`。核内逻辑线程按 z、y、x 嵌套执行，提前 return 只退出该线程。
对每个只读参数分配 4096 字节。令 `capacity = 4096 / sizeof(T)`，读索引 i 时若未命中，
从 `floor(i/capacity)*capacity` 开始预取不超过剩余长度的一页。对每个只写参数分配 1024 字节。
当地址不连续、缓存已满、分区结束时，按实际元素数写回。相邻的核可能写同一 32 字节内的
不同数据，禁止改成标量 GM 缓存写回整行。`TPipe` 的总预算包含 64 字节数学缓冲和所选
CANN 高级函数工作区，超过 64 KiB 必须在代码生成前报错。

[六个调用方](../libraries/TorchSharp/Kernels.csxx) 包括 `Route`、`ExpertBins`、
`ExpertPack`、`ExpertMix`、`SampleTopP`、`VerifyDraft`。前两个专家投影维度不超过
256 时，`Route` 按深度行读取门控权重，每个专家保持原累加顺序。`ExpertMix` 以
128 列为一段，按路由顺序加权。跨逻辑 block 的段由首列线程写回，最后一段按实际长度处理。
第 31 项在词表超过 256 时还会进入 `SampleOrdered`，该入口没有改成多核。

### 复现和下一步

- `cargo test --test gpu -- independent_blocks staged_blocks aiv_ranking`。三维测试逆序调度
  1、2、3、7、32 核，检查 42 个 block、84 个保护元素。模型记录所有写出地址，重复即失败。
  专家混合覆盖 127、128、129 和 4097 列，草稿验证覆盖非零 offset、空可选输出和 151936 词。
- `csxx gpu plan examples/GpuBlocks --backend ascend-a2` 中 `RotateAdd` 应有两个只读区、
  一个只写区，`staging_bytes=9216`。`gpu run examples/GpuBlocks --backend cpu --release`
  验证同址输入、部分重叠输出、乘积溢出和负长度。
- 建议下一个证明器把 `blockIdx`、`threadIdx`、循环归纳变量归约为
  `base + ax*tx + ay*ty + az*tz + bx*gx + by*gy + bz*gz`。先支持 row-major 连续式，
  用区间传播证明最大索引小于声明长度，再用逐轴步长乘积证明单射。若有间接索引，
  例如专家打包的 `restore`，需要从生成它的稳定分桶算子传递排列证明，并绑定存储版本。
  无法证明时保持显式契约。不要把 `IndexLimit` 当作唯一性证明。
- 实机分别比较 1、2、8、16、32 核，测短行、超过页长和随机行排列三种输入。
  记录每核的读命中、读字节、flush 次数、输出尾部保护区和最终耗时。
  `ascend-block-dma` 表示块间并行，核内仍按顺序执行，不能据此推断与 SIMT 的吞吐等价。

### P0.20 补充，结构体字段也能参与范围检查

[GpuBlocks](../examples/GpuBlocks/Kernels.csxx) 已将 `stride` 改成 `region.row.stride`，
用 `region.enabled` 选择空范围。`records::field_label` 为 ABI 展开和 `blocks::parameter`
生成相同名字，当前例子是 `v3_0_1`、`v3_1`。只沿 `E::Field` 回溯到直接入参 `E::Load`，
每个中间类型必须是已验证的值结构。`Records::bind` 已拒绝嵌套指针。
不要把 `field_path` 的字符串交给 C++ 解析。按 HIR 的字段序号访问，即使字段名是保留字也成立。

`enabled=false` 时，主机和设备同样短路，未选择的负步长不触发错误。
`enabled=true` 时拒绝负数、乘法溢出和输出与任一输入的部分重叠。
`cargo test --test gpu -- independent_blocks staged_blocks` 覆盖 1/2/3/7/32 核倒序执行、
42 个三维 block、84 个未写入的间隙和末尾哨兵。下一步把每个字段的已知范围传给
P0.20 的仿射证明，优先处理池化 `plane * pixels + offset` 一类有界寻址。

## P0.21 用一次批量矩阵乘表示多个预测头

[tile-rs 的第 33 项](https://yijunyu.github.io/ascend-rs-docs/zh/print.html) 把一份
`[1,64]` 隐藏状态乘以连续的四组 `[64,256]` 权重。最初 `TorchDevice.Product`
按每个头发一次 `Matmul`。当前 [Ops.csxx](../libraries/TorchSharp/Ops.csxx) 在生成
偏移表前识别规则批次，保留原 `Op.Matmul` 反向边。调用记录是一次
`BatchMatmul(hidden, projection, output, 1,64,256,1,4)`。

1. 先按 PyTorch 规则从右到左广播前导维度。空输出不启动，K 为零时返回清零结果。
   对非空批次求 `A = left.numel() / (M*K)`、`B = right.numel() / (K*N)`、
   `S = output.numel() / (M*N)`。只有 `A∈{1,S}` 且 `B∈{1,S}` 才能线性化，
   因为每个非平凡广播轴都会减小原批次数。`[2,1,M,K] @ [1,3,K,N]` 需要保留偏移表。
   普通二维共享权重仍复用已有的 `[S*M,K] @ [K,N]`。
2. [MatrixPlan](../src/gpu/tile/matrix.rs) 保留形参 3、4、5，新增 6、7 作为 A、B。
   先检查非负且 `A==B || A==1 || B==1`，然后取 `S = A==1 ? B : A`。
   用 `max(A,B)` 会把 `0×1` 的批维错误推成 1。检查 `M <= INT_MAX/N/S`、
   `K <= INT_MAX/M/A`、`K <= INT_MAX/N/B` 后，再算三个完整区间并验证无输出重叠。
3. 第 i 批的偏移分别是 `A==1 ? 0 : i*M*K`、`B==1 ? 0 : i*K*N`、`i*M*N`。
   转置 RHS 的物理形状为 `[B,N,K]`，批距不变，`B[i,p,j]` 用 `base + j*K + p`。
   NVIDIA 和 950 取 `gx=min(tiles,65535)`，`gy=min(S,65535/gx)`，
   从 `blockIdx.y` 起按 `gridDim.y` 步进。在单行 NT 分支中完成一批要 `continue`，
   不能 `return`。测试刻意令 gy 等于 1，避免只覆盖第一批。
4. [AscendMm](../runtime/gpu/AscendMm.csxx) 用
   [CANN 9.2 aclnnBatchMatMul](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/aolapi/context/ops-nn/aclnnBatchMatMul.md)
   的三维描述符表达广播。RHS 转置时逻辑形状和物理形状分别是 `[B,K,N]` 和
   `[B,N,K]`，步长 `[K*N,1,K]`。广播只需保留长度 1，避免扩展权重。
   每个描述符 3 组 int64[3] 共 72 字节，三个描述符在提交完成前都要存活。
   接口只查询一次工作区，在清理前同步所用流，借用的流不销毁。
5. 回归用 `cargo test --test gpu -- ascend_ffi matrix_tile_chooses`、
   `tools/verify_gpu_rows.py <csxx> --batch-only`、`tools/verify_gpu_mlir.py`、
   `tools/verify_torchsharp.py <csxx> --group matmul --group decoding_samples`。
   检查普通 SIMT、sm_80 的 MMA 指令模型、MLIR、CANN 描述符模拟和广播后的梯度归并。
6. 待做的优化是多维部分广播。可把前导维度折叠成最多两段常量步长，
   每个 block 用 `i/innerCount` 和 `i%innerCount` 计算两侧偏移。连续的前提是相邻
   两个维度的步长满足 `stride[d] == extent[d+1]*stride[d+1]`，或两者步长均为零。
   不能对单侧零步长和另一侧非零步长直接做连续折叠。

## P0.22 让解码循环复用一张图，先保证更新失败可恢复

[GraphUpdate.csxx](../runtime/gpu/GraphUpdate.csxx) 已实现显式图的两阶段更新。
[GpuDag](../examples/GpuDag/Program.csxx) 复现同一个 executable 在两组 kernel 参数之间切换。
下一步可把 P0.15 的访存分析接到 `src/gpu/emit/abi.rs` 与主机循环优化之间。
以 MTP 的四头矩阵乘为例，区分以下三类数据。

| 数据 | 保留位置 | 变化时的行为 |
|---|---|---|
| 后端、SoC、编译选项、kernel 标识、参数类型和地址空间、设备和上下文、边的端口和顺序 | 图缓存键 | 重新生成图或选择另一个已有实例 |
| KV 数据、权重、持久工作区 | 资源表中的分配 ID、代次、基址、偏移、可用长度 | 校验代次和读写范围。换设备、内存种类变化或工作区不够时重建 |
| step、有效序列长度、地址的本次值 | 每次提交单独拥有的参数槽 | 检查值域，复制参数值，然后调用单节点更新或整图更新 |

建议在 `src/gpu/graph_plan.rs` 增加下列数据结构，单测只接收已解析的启动记录。
不要把 `gridDim`、`blockDim` 或动态共享字节数当作不影响合法性的普通标量。
它们控制线程约束、scratch 大小和协作方式，首版纳入缓存键。

```rust
struct InputEdge { source: u32, from_port: u8, to_port: u8, kind: u8 }
struct Slot { node: u32, param: u16, width: u8, offset: usize }
struct ResourceSpan { allocation: u64, generation: u64, first: u64, bytes: u64 }
struct FrozenNode {
    kernel_id: u64,
    inputs: Vec<InputEdge>, // append order
    slots: Vec<Slot>,
    reads: Vec<ResourceSpan>,
    writes: Vec<ResourceSpan>,
}
```

1. 在控制流图找单入口、一次迭代仅走一条固定提交序列的循环。收集已解析的
   `cudaLaunchKernel`、显式 tile 和 memcpy。第一次遇到未知副作用、主机读回、
   动态分配、回调、流切换、别名不能证明或可能抛出前的可见动作时切断区域。
   对尚无可重放工作区契约的 ACLNN 调用先保留原调用。
2. 每个地址区间按 `first.checked_add(bytes)` 算右开端点。使用目前 `effects` 产生
   RAW、WAR、WAW 依赖，初版同时保留流内顺序。按源程序首次出现顺序去重并追加边。
   禁止从 `HashSet` 直接枚举，也不要对输入节点号重新排序。两个消费者共享一个
   上游时，需要同时记录 old→new 和 new→old 的映射，防止把两个生产者并成一个。
3. 提交前构造完整的候选参数表。`field_path` 定位原值，`raw_offset` 定位扁平化槽，
   以 `width` 拷贝 1、2、4 或 8 字节。异步图自己持有值和 argv 指针数组。
   用 `cudaGraphExecUpdate` 提交多点变化。逐个 SetParams 到一半失败会留下混合参数，
   可改用备用实例，全部成功后才发布。更新失败时不能继续提交上一版本的 step。
4. 可恢复的结构变化先创建新 executable，成功后交换缓存指针，旧实例挂入按事件回收的
   队列。失败则保留旧实例供其他调用复用，当前步回到未优化代码。提交已经开始后失败
   不能重跑已提交的前缀。昇腾需要等原事件，不能提前释放 KV、参数表、workspace。
5. `cudaGraphInstantiateWithParams` 对环返回原图里环上的节点。将 `errNode_out`、
   `errorNode`、`errorFromNode` 反查到源码位置、逻辑算子、输入序号和张量名，
   不把图句柄地址写入稳定缓存键。建议 `gpu plan` 输出 `graph_regions` 和具体切断原因。

验收用 [GraphDagState](../tests/gpu/GraphDagState.csxx) 的 8192 节点链、入边重排、
共享前驱、环、不同节点类型、二维填充尺寸变化和失败后再启动。
为循环优化另加 `step=0,1,2` 三轮，第二轮注入一次更新失败，检查每轮输出只写一次，
第三轮仍取 2。用同地址的两代 KV 分配检验 ABA，比较优化开关下的输出和 ABI 记录。
[CUDA 12.6 图接口](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__GRAPH.html)
规定了错误结果和边的配对规则。当前显式图在 CPU 和昇腾按拓扑顺序向单流提交。

## P0.23 合并 partial class 前保存内建调用的 using 作用域

这个问题已在实验分支修复。可将对应提交独立移植到编译器。
[GraphDot.csxx](../runtime/gpu/GraphDot.csxx) 与其他 `GpuGraphs` 声明位于不同文件，
只有导出 DOT 的文件使用 `using System.IO;`。过去合并 partial 后，
`Definition.using_io` 来自保留类声明的文件。交换两个文件的排序会改变编译结果。

```csharp
// A.csxx
static partial class Parts { }
// B.csxx
using System;
using System.IO;
static partial class Parts {
    public static int Value = Math.Abs(-23);
    public static void Report<T>() { Console.WriteLine(File.Exists("not-present")); }
}
// Program.csxx
Parts.Report<int>();
System.Console.WriteLine(Parts.Value);
```

正确输出是 `False` 和 `23`。把 B 的 `using System.IO;` 移到 A 中，
Roslyn 5.9 在 B 的 `File` 给出 CS0103，CSharpX 在对应位置给出 CSXX2008。
不能把多个文件的导入取并集，这会放过第二个用例。

- 在 [namespaces.rs](../src/namespaces.rs) 的 `Resolver::resolve_expr` 优先处理本地值、
  类型、别名、静态导入、文件工厂和异步文件入口。只有仍无 qualifier 且词法作用域中
  确实导入了对应命名空间的内建调用才加 `Qualifier::ImportedIntrinsic`。
- [generics/rewrite.rs](../src/generics/rewrite.rs) 需保留原名，继续检查遮蔽。
  [sema.rs](../src/sema.rs) 的 `call` 传入调用点标记，
  [sema/library.rs](../src/sema/library.rs) 的 `builtin` 依标记解析。
  `System.IO.File` 全名、`int.Parse` 关键字以及用户定义的同名类仍走各自路径。
- [sema/incremental.rs](../src/sema/incremental.rs) 的方法体序列化包含表达式标记，
  去掉宿主文件级两个布尔值。只改一行 `using` 也必须令受影响的方法失效。
  新增内建类型时同步维护短名解析，长期可让类型注册表直接返回内建 owner。
- 运行 `cargo test --test namespaces -- partial_intrinsics`。
  该测试交换文件名、重复热编译、添加与删除导入，并检查泛型方法和静态字段初始化。
  另跑 `cargo test --test frontend_cache --test using_static --test file_async`。

**方法组需要额外处理。** `Action<string> log = Console.WriteLine;` 在命名空间阶段只有
`E::Member`，直到 [functional/closures.rs](../src/functional/closures.rs) 才产生真正的
`E::Call`。为其保留同一个导入标记，再在生成委托包装前把内建 owner 规范化为全名。
这也保证 `log == (Action<string>)System.Console.WriteLine` 的目标方法身份一致。
验证 `cargo test --test namespaces --test functional`，覆盖 `Math.Abs`、
`File.Exists`、委托相等性和普通函数调用。

## P0.24 识别池化窗口与反向区间，省去中间列和重复归约

[PoolPlan](../libraries/TorchSharp/PoolPlan.csxx) 在进入反向图前快照几何尺寸，
[PoolWindows、PoolTranspose、PoolSelect](../libraries/TorchSharp/Kernels.csxx) 给出基础实现。
[设备入口](../libraries/TorchSharp/DevicePooling.csxx) 按 256 个元素分块，
一次最多 65535 个 block。与 [tile-rs 的池化分类](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
对应的是全局池化、LP 池化及池化后融合激活。当前全局平均仍按窗口求和，以下是建议的优化步骤。

1. 在 `src/gpu/tile.rs` 表示 `WindowReduce`，带 `axis[]`、`kind`、`ceil_mode`、
   `count_include_pad`、`divisor_override`、`return_indices`，不要用 padding 值推断有效性。
   每轴输入 `I`、输出 `O`、步长 `S`、膨胀 `D`、左填充 `P`、核宽 `K`。
   固定窗口的第 `o` 个起点为 `b=o*S-P`，合法 tap 满足 `0<=b+t*D<I` 且 `0<=t<K`。
   若起点为负，沿 D 前进到第一个合法点。只把负值截断到 0 会破坏膨胀相位。
   `ceil_mode` 删除 `o*S >= I+P` 的末窗。平均池化计入 pad 时每轴分母是
   `min(K,I+2P-o*S)`，不计 ceil 额外延伸的尾部。`divisor_override` 覆盖整个乘积。
2. 自适应正向区间是 `[floor(o*I/O), ceil((o+1)*I/O))`。
   反向转置对像素 `i` 仅枚举 `[floor(i*O/I), ceil((i+1)*O/I))` 的候选输出。
   用 64 位中间乘积。固定窗口候选区间起点为
   `max(0,ceil((i+P-(K-1)*D)/S))`，终点为 `min(O,floor((i+P)/S)+1)`。
   对 max 再检查保存的平面内索引。每个像素由一个线程写，避免重叠写和原子冲突。
3. 当各轴的输出都是 1、有效 tap 完整覆盖整个平面，且没有额外分母时，
   用行归约替代窗口循环。SIMT 在 warp 内合并 `(value,index,valid)`，
   保证相等时选较小索引，NaN 优先且多个 NaN 选最后一个。A2/A3 用连续 DMA
   加局部归约，尾块维护 valid。禁止用有限负大数作为全负无穷的初值。
   只有下游未读取 indices 且反向不需要它时才删除索引写回。
4. 对 `avg_pool → sigmoid` 若中间结果无其他消费者且不用于反向，直接接入归约 epilogue。
   FP16/BF16 融合时要保留中间舍入点。对照
   [PyTorch 2.14 AvgPoolKernel](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/cpu/AvgPoolKernel.cpp)
   的 CPU 梯度，先把 `g/divisor` 舍入到存储类型，重叠贡献按顺序逐次更新。
   直接累积到 FP32 最后舍入一次，会把回归中一个 BF16 值从 0.0419921875 改成 0.041748046875。
5. 为 MaxUnpool 快路径保存 `(pool_plan_id, index_storage_id, version, shape, strides)`。
   仅在证明没有重叠且请求的输出尺寸与原平面一致时，才允许每个 pooled 元素直接写入
   一张预清零的图。`indices` 改写、重排或尺寸变化使证明失效，
   退回有边界检查的 scatter。LP 的无穷范数用绝对值和极值，有限范数保留零点导数。

验收用 `python3 tools/verify_torchsharp.py target/release/csxx --group pooling --group adaptive_pools --group unpool_and_lp`，
再追加 `--backend cpu --device CUDA --scoped`。三组共 138 个张量、9507 个值。
`cargo test --test gpu -- aiv_ranking` 在主机上执行抽取出的 AIV 代码，检查 18 组
输入几何、精度和归约方式组合，每个目标位置恰写一次。它不测 NPU 吞吐，也不代表真机编译通过。

## P0.25 把分段激活降成同一张逐元素图

本分支已经在 `src/gpu/tile.rs` 的 `Builder::value` 识别 `E::Choice`，
在 `src/gpu/tile/{codegen,mlir}.rs` 生成三条路径。下面是一个最小输入。

```csharp
public static void Leaky(float* input, float* output, float slope, int n)
{
    float x = TileLoad(input);
    TileStore(output, x > 0.0f ? x : x * slope, n);
}
```

1. 条件只接受已绑定的两个 FP32 操作数。把两个分支都交给原来的纯表达式检查，
   禁止通过条件掩盖越界读、写或原子操作。`Select(rel,a,b,yes,no)` 必须把四个
   value id 全部列入 `operands()`，否则分配器可能在读取比较值前就覆写它。
   结果槽要和所有活跃输入分开，即使全局输入输出指针完全相同。
2. MLIR 用 `arith.cmpf olt/ole/ogt/oge/oeq/une` 接 `arith.select`。
   `NaN != x` 为真，不能写 `one`。不把 `x >= b` 改写成 `!(x < b)`。
   CUDA 和 950 的标量表达式按 C# 比较顺序发出。不要给整图开 `nnan` 或 `nsz`。
3. A2/A3 在 `src/gpu/tiling.rs` 的 `Profile::select` 每试一个宽度 W，
   同时计算 `slots * W * 4 + max(32,W/8) + math_workspace`。没有选择操作时
   掩码占零。对照 [Compare](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0066.html)
   与 [Select](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/ascendcopapi/atlasascendc_api_07_0070.html)，先给比较输入槽的尾段补零，
   再按实际长度加载。比较长度向上取整到 64 个 float，选择及回写用 valid。
   `!=` 用 EQ 交换两臂，避免依赖硬件如何处理无序 NE。每次选择后才能复用掩码。
4. 下一步建议支持 `bool keep = x > threshold;`。在 `Builder` 给临时值加
   `F32(value)` 和 `Mask(relation,lhs,rhs)` 两类，禁止布尔值经 `TileStore` 写到
   float 指针。初版可以在每个消费点重新比较，维持目前的单掩码证明。
   要优化复用时，把比较插入节点序列、单独分配位掩码槽并做最后使用分析。
   当多掩码会使 W 降档时，可以重算廉价比较。须对照 CANN 实测占用和吞吐再选策略。

验收运行 `cargo test --test gpu -- tile_conditions tile_rejects tile_plan_is_shared`。
`tests/gpu/tile_select.cpp` 对抽出的 AIV 核函数验证六种比较、NaN、
正负零、无穷、7 核交错、14 种长度、原地和独立输出，读取字节数必须等于 `4*n`。
该主机模型不校验物理流水线时序。

## P0.26 激活内核中的舍入边界和别名校验

[示例](../examples/TorchActivation/Program.csxx)用 `ELU → Hardswish → Softplus`，
在前向后修改 ELU 的 alpha，反向仍须使用旧值。1031 项的输入足以跨过 1024
并触发尾块。`ActivationRule` 在记录时复制标量，普通反向发一条对应的 tile，
`create_graph:true` 用可微的 Tensor 表达式。对照
[ATen 激活核](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/cpu/Activation.cpp)、
[clamp 的导数](https://github.com/pytorch/pytorch/blob/v2.14.0/torch/csrc/autograd/FunctionsManual.cpp#L1345-L1428)
和 [TorchSharp 绑定](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/Native/LibTorchSharp/THSTensor.cpp)。
这里的导数约定按固定的 PyTorch 2.14.0 校验，其他版本要先核对。

1. `src/gpu/tile.rs` 可在 `MapPlan` 增加显式 `RoundTo(F16|BF16,src)`，
   再在 `tile/codegen.rs` 和 `tile/mlir.rs` 生成窄化和扩展。先处理
   `softsign` 的分母 `round(1+abs(x))` 与 `tanhshrink` 的 `round(tanh(x))`。
   CSE 键要包括舍入类型，禁止把 `sub(x,round(tanh(x)))`
   优化成 `round(sub(x,tanh(x)))`。FP16 的输入 -3 是一个回归点。
   直接求值后仅在最后舍入得到 -2.005859375，分步舍入得到 -2.00390625。
   A2/A3 复用 `tile/cast.rs` 的溢出和次正规数修补，计入临时存储。
   在该优化落地前，库保留各步张量转换。`Tanh` 反向先读已舍入的 z，
   用 FP32 算完 `g*(1-z*z)` 再写回，不能在 `z*z` 后提前窄化。
2. 导数生成器需保存边界比较本身。标量 clamp 的输入导数使用严格上下界，
   缺失一侧要跳过比较，不能用正负无穷代替未提供的界。张量界需区分
   有序、相等、反向和无序。`x.clamp(x,x)` 有三条边，不能按地址去重。
   一阶 ELU 在零点走负支，二阶仅包含负数。Softplus 的一阶在阈值取
   sigmoid，二阶在此取零。布尔选择不应替换成掩码乘法，避免 `NaN*0`。
3. 允许复用设备地址的条件是相同元素类型、形状、偏移、步幅，以及未被
   反向或其它未消费视图保留的旧值。`DeviceActivations.csxx` 现仅在
   明确的原地 API、FP32 稠密布局且通过 `ValidateWrite` 后复用。若要自动
   跨算子融合，需要在 `DisposeScope` 的下发边界携带 storage id、version、
   byte offset 和长度，在跨流、外部指针、图捕获或可观察的原地更新前截断。
   不要把公开 API 的 `alias()` 消去为同一个 Tensor 实例。

验收用 `python3 tools/verify_gpu_rows.py target/release/csxx --activation-only`
检查 33 个核、14 种长度、每输入读取次数、原地与独立输出。再跑
`python3 tools/verify_torchsharp.py target/release/csxx --group piecewise_activations --group activation_derivatives --group clamp_bounds --group activation_reduced`，
追加 `--backend cpu --device CUDA --scoped` 测设备模拟。四组合计 214 个张量、3490 个数值。
[别名测试](../tests/gpu/TorchActivation.csxx)还覆盖边界被修改后的版本错误。

## P0.27 允许在 unsafe 里先声明指针，两条路径各自赋值

图捕获需要在新建图与向已有图追加这两条路径上取得同一对指针。
可移植到主编译器的改动只有语法和语义两处。[测试](../tests/pointers.rs) 含以下最小形式。

```csharp
unsafe
{
    int a = 3;
    int b = 7;
    int* p;
    if (args.Length == 0) p = &a;
    else p = &b;
    *p += 5;
    int* q;
    try { q = p; }
    catch (System.Exception) { q = &b; }
    System.Console.WriteLine(*q);
    System.Console.WriteLine(a + b);
}
```

1. [parser.rs](../src/parser.rs) 的 `local_declarator` 在 `[id]` 分支只拒绝 `None`，
   让 `Some(Type::Pointer(elem))` 生成 `StmtKind::Uninitialized`。保留 `local` 对
   `unsafe` 的要求。不能凭空生成 `null` 初值，那会使遗漏分支逃过检查。
2. [sema.rs](../src/sema.rs) 的 `Checker::stmt` 处理 `S::Uninitialized` 时保留
   `ByRef` 限制，指针只在 `unsafe_depth > 0` 放行。复用
   [references.rs](../src/sema/references.rs) 的 `uninitialized`，它先调用 `declare`
   校验类型再登记 `(slot,loc,name)`。含托管字段的结构不能作指针目标。
3. [flow.rs](../src/sema/flow.rs) 已按控制流交集处理确定赋值。`p = rhs` 先检查
   `rhs`，再将 `p` 的位设为真。`*p = 1` 和 `p[0] = 1` 都要先读地址。
   `p++` 和 `p += n` 也先读再写。异常或提前返回的路径不能伪造一次赋值。
   原有指针来源与逃逸检查独立运行，仍拒绝内层局部地址流出。
4. 保留 `stackalloc` 的显式局部初值和大小限制。该改动只涉及已有指针和地址值的赋值。
   目前未赋值诊断的位置可能指向所在语句块。下一步在 `E::Load` 到源码位置的旁表里
   记录实际读点，把声明位置放到第二条提示。可用 `if (ok) p = &a; return *p;`
   检查报错列是否精确落在最后一个 `p` 上。

验收用 `cargo test --bin csxx -- parser::`、`cargo test --test pointers --test definite`
和 `python3 tools/probe_gpu_compiler.py target/debug/csxx --require pointer_assignment`。
上面的程序不传参数时，Roslyn 5.9 和本分支 Debug、Release 都依次输出 8、15。

## P0.28 同一个启动 ABI 支持可编辑捕获、原生驱动和 ACLNN

实现集中在 [capture.rs](../src/gpu/emit/capture.rs)、[dynamic.rs](../src/gpu/emit/dynamic.rs)、
[GraphCapture.csxx](../runtime/gpu/GraphCapture.csxx)、[GraphEvents.csxx](../runtime/gpu/GraphEvents.csxx)
和 [GraphFrontier.csxx](../runtime/gpu/GraphFrontier.csxx)。
[CUDA 12.6 流接口](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__STREAM.html)
允许在捕获期间对图执行查询、插入、实例化等操作，禁止销毁和删除节点。
[编程指南的跨流依赖示例](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#cross-stream-dependencies-and-events)
说明分叉之后如何回到发起流。可直接运行 [GpuCapture](../examples/GpuCapture/Program.csxx)。

### 从一次调用到可编辑的 kernel 节点

1. 在 `bindings` 中先用 `records.entry` 展开形参，再建立一个 `Binding`。普通函数由
   `grid[3],block[3],stream,args…` 进入桥接层。Tile 由 `args…,stream` 进入。
   ACLNN 路径也要先判断捕获状态，否则生成代码会在录制时执行分配与设备调用。
2. `gpu plan` 里的 `portable_capture_bytes` 为 `8*(prefix+leaf_count)`，
   `prefix` 在普通函数中为 6，在 Tile 中为 0。以 `Initialize(float*,int,int)`
   为例，包长 72 字节。指针从 48 开始，两个 int 分别从 56 和 64 开始。
   `Product` 有三个指针和三个 int，包长 48 字节。目标都是 64 位小端。
3. `Record` 根据设备布局复制每个叶子的低 1、2、4 或 8 字节，前一半区域存储
   `argv` 指针，后一半区域按 8 字节对齐保存参数。禁止把栈内 `packet` 的地址放进图。
   形参数据按值冻结，指针指向的数据按回放时的内容读取。克隆和实例化各自深拷贝。
4. 非 NVIDIA 的 Tile 句柄用负值标记自动几何，`gridDim`、`blockDim` 固定为
   `(1,1,1)`。检查实际几何时应读 `gpu plan`。`Cuda.Kernel(name)` 只暴露可直接
   启动的公开函数。图中仍可重放私有实例和 Tile。回放走同一份 `__csxxLaunch`，
   这样窄整数扩宽、bool 转换与直接调用完全一致。计数放在实际执行点。

### 从事件推导图边

- 每个流保存下一次提交的依赖集合。每次普通记录事件时复制集合，等待事件时做并集。
  下次插入节点的所有入边来自这个集合，之后只保留刚插入的节点。外部事件标志则显式
  插入等待或记录节点。依赖数组只借用到该流的下次操作，更新前先校验整个输入并复制，
  允许将借来的同一块地址传回。非零边注解在移植后端返回 801。
- 结束时从发起流反向遍历检查每条侧流的最后一次提交。通过旧事件合流后，侧流若又
  写入则返回 904。显式移除的依赖按文档豁免。对同一个已有图再次录制必须分配新捕获 ID。
  捕获失败时本实现释放内部新图，已有图仍归调用方，保留已成功的编辑。
- 昇腾普通捕获使用 CANN 模型。已有图捕获使用主机端 DAG，提交时按拓扑顺序走同一条流。
  它保证有依赖的任务顺序，不保证互相独立的节点并行执行。ACLNN 的工作区分配和同步
  仍发生在回放期间。GPU/NPU 真机需要分别测量完成时间与提交耗时。

### 下一步的编译器优化

`__csxxLayout` 和 `__csxxLaunch` 目前各生成一串 handle 判断。对含 170 个入口的
TorchSharp 包，可以在生成时把入口编号映射到稠密的 `0..N` 下标，保留无效值检查，
宽度表以只读字节串加 `(start,length)` 表示。用同一张表生成解包和检查逻辑，避免在
验证、拷贝和回放时分别查找。跨图更新时沿用原始句柄，拒绝来自其他模块的索引。
在 CPU 下分开测量 1、100、10000 次空启动和同规模图重放，比较首尾入口的中位时延。
要求 `cargo test --test gpu -- editable_capture graph_replay trace_launches_reports matrix_tile`
及 `python3 tools/verify_gpu_dispatch.py target/debug/csxx --check docs/gpu-tile-dispatch.zh-CN.md`
通过。[异常用例](../tests/gpu/CaptureDependencies.csxx) 覆盖借用、分叉、失效、更新和默认流。

## P0.29 让图和回调在编译器里有独立的所有权

[CUDA 用户对象](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#cuda-user-objects)
可以给工作区、权重或者常量缓冲建立独立寿命。运行时在
[GraphUsers.csxx](../runtime/gpu/GraphUsers.csxx) 已实现五个入口。编译器生成推理代码时建议这样使用。

1. 显式分配无托管字段的 `Resource`，保存设备号、池标识、地址和字节数。
   在 `cudaUserObjectCreate` 成功前用普通 `try/finally` 回滚。成功后以
   `cudaGraphUserObjectMove` 转移一个引用。只有转移成功才清除本地拥有标志。
   转移失败必须调用 `cudaUserObjectRelease`。克隆与实例化由运行时复制引用。
2. 禁止生成在析构函数中直接调用 `cudaFree` 的代码。析构函数的入口是
   `[UnmanagedCallersOnly] static void Retire(nint record)`。只向拥有设备上下文的
   工作线程写入待回收记录，由该线程完成释放。不能保留栈地址、托管闭包或已退出的
   `DisposeScope`。用 `Marshal.GetFunctionPointer` 取入口。
3. 给原生回调加传递式效果检查。沿现有调用图标记 `may_block`、`uses_cuda`、
   `may_throw`、`reads_managed_state`。遇到未知动态分派时保守诊断，并列出从
   `Retire` 到危险调用的最短路径。`Interlocked` 和预先分配的无锁通知槽可以放行。
   这一步仍需编译器实现，当前运行时只拦截已知堆局部委托入口。
4. 昇腾回放成功或部分提交时保存 `(device,stream,submission)`。同步前先读序号。
   等待失败不释放，等待成功后只能处理匹配设备和流且序号不超过快照的记录。
   若 `exec` 正忙就留给下一次完成事件。`cudaGraphExecUpdate` 替换成功后，旧引用
   保留到上一次提交完成。失败时仅丢弃候选图的引用。
5. 验收执行 `cargo test --test gpu -- graph_user_references graph_cuda_abi ascend_ffi`。
   [CANN 模拟测试](../tests/gpu/AscendAbi.csxx) 注入提交部分成功和等待失败，先检查旧引用
   仍能 retain，再同步回收旧引用，最后销毁执行图回收新引用。
   [CPU 压力测试](../tests/gpu/GraphUsers.csxx) 也验证 1000 个析构通知。析构异步，
   不能把 `cudaStreamSynchronize` 返回当作回调已经执行的证明。

## P0.30 跨批次归约直接读 NCS，不物化广播和转置

**已实现的对照样本**见 [TorchChannelNorm](../examples/TorchChannelNorm/Program.csxx)。
选取 `N=3, C=6, S=137`，输入含 2,466 个 FP32 数。参数和输入就绪后，连续执行
BatchNorm 训练、同一模块推理、InstanceNorm 和 GroupNorm，再读回结果。固定
`momentum=0.25`，外层 `no_grad()`，四个结果逐元素与独立的双精度 Welford 循环比较。
运行 `csxx gpu run examples/TorchChannelNorm --backend cpu --release --trace-launches -- --profile`。
下表来自同一主机的 GPU CPU 模拟路径，统计同一段 `DisposeScope` 的差值。

| 指标 | 组合运算 `6f846d5` | 显式 tile |
|---|---:|---:|
| 派发（含拷贝命令） | 48 | 6 |
| 主机等待流 | 21 | 0 |
| 下载次数 | 2 | 0 |
| 上传字节 | 59,736 | 0 |
| 在设备上重排的字节 | 98,640 | 0 |

初始化、取值和关作用域时的回写在测量区间外。六次派发依次是
`AdvanceBatch, ChannelNorm, ChannelUpdate, ChannelEval, ChannelNorm, ChannelNorm`。
这些数字不能预测驱动耗时、访存带宽或真机加速比。训练中 `momentum=null` 仍需读取计数。
LRN 走 pad、平均池化、幂和除法的组合路径。[tile-rs 设计与算子清单](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
把归一化归入归约与归一化组合。这里的轴映射、梯度和代码生成由 CSharpX 实现。

### 可以直接移植的结构和约束

1. [check.rs](../src/gpu/check.rs) 注册四个内建调用。[tile.rs](../src/gpu/tile.rs) 的
   `ChannelPlan::recognize` 在一般行归约之前匹配单一内建、每个参数都是相同序号的
   `Load`。交换两个指针也报错。公开 kernel 形参名可改，不能依赖名字推断读写。
   [effects.rs](../src/gpu/effects.rs) 的输入数和 [channel.rs](../src/gpu/tile/channel.rs)
   的输出位置须一致。捕获和动态启动共享同一个形参顺序。

| 内建后缀 | 只读参数 | 写入参数 |
|---|---|---|
| `ChannelNorm` | x, weight, bias | mean, variance, y |
| `ChannelEval` | x, weight, bias, mean, variance | y |
| `ChannelGrad` | x, dy, weight, mean, variance | dx |
| `ChannelParamGrad` | x, dy, mean, variance | dw, db |

2. 六个指针之后是 `int N,C,S,G,flags` 以及 `float eps`。`S` 是所有空间维度的乘积。
   `flags` 的低四位依次表示有权重、有偏置、InstanceNorm 常量行规则和推理反向。
   未启用的 weight/bias 传入 x 的只读地址，禁止写。先验证符号、`G == 0 || C % G == 0`
   和 `N <= INT_MAX / C / S`，再计算长度。零批次在检查有效形状之后直接成功。
   使用 `uintptr_t` 计算半开区间，拒绝尾指针回绕、不同输出重叠、输出和输入部分重叠。
   MLIR 版本还检查每个 memref 的可用元素数。外部调用时应保留宿主的区间检查。
3. `G=0` 表示每个通道跨批次求统计量，`G=C` 为每样本每通道，其他正数按组。
   `r` 是统计行，`j` 是归约坐标。地址用 64 位临时值，防止末尾的循环步长溢出。

```text
                     rows     width M       i(r,j)
BatchNorm            C        N*S           ((j/S)*C+r)*S + j%S
Instance/GroupNorm   N*G      (C/G)*S       r*M + j
dw, db               C        N*S           ((j/S)*C+r)*S + j%S
channel(i) = i/S % C
stat(i) = G == 0 ? channel(i) : (i/S)/(C/G)
```

4. CPU 用双精度 Welford。SIMT 与 [A2/A3](../src/gpu/tile/channel/vector.rs) 选取该行
   第一个数为 `p`，先求 `a = sum(x-p)/M`，再求 `v = sum(((x-p)-a)^2)/M`。
   避免 `E[x²]-E[x]²` 在大偏置下抵消。SIMT 每块 32、64、128 或 256 个线程，
   分两级规约，跨 warp 复用共享槽前后都要同步。AIV 以连续空间切片分块，
   `valid = min(S-pos,2048)`。每块五个 8 KiB 缓冲加 32 B 标量区，总计 40,992 B。
   向量操作和标量 DMA 都传有效长度，禁止将尾部向上取整后写回相邻通道。
5. 训练输出用总体方差。更新 running_var 乘 `M/(M-1)`。InstanceNorm 先按样本计算，
   再对同一通道求平均，不能把样本之间的均值差算入方差。推理先求
   `scale = rsqrt(var+eps)*weight` 和 `offset = bias-mean*scale`，最后 `x*scale+offset`。
   这个次序和 [PyTorch 2.14 CPU](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/cpu/batch_norm_kernel.cpp#L47-L63)
   一致。半精度输出有正好落在两个可表示数中点的样本。不要在无精度契约时任意重排或融合乘加。
6. [反向传播](../libraries/TorchSharp/DeviceChannelNorm.csxx) 设
   `q=rsqrt(v+eps)`、`z=(x-mean)*q`、`d=dy*weight`。训练时
   `dx=(d-mean(d)-z*mean(d*z))*q`，推理时 `dx=d*q`。
   `dw=sum(dy*z)` 和 `db=sum(dy)` 按通道求和。参数反向的写入者是通道，
   即使前向按组也不能让多个统计行无同步地写一个 dw。
   [Reverse.csxx](../libraries/TorchSharp/Reverse.csxx) 按请求的输入裁剪边，
   同一对象同时作为 weight 和 bias 时累计两条贡献。推理保存统计量快照，避免训练更新污染旧图。
   `create_graph:true` 重建可微的矩，不能拿脱离计算图的均值去算二阶导数。

### 下一步请按这个顺序改编译器

- **把视图索引留到选核之后。** 给 tile 输入保留 `base, sizes[], strides[], storage_id, version`。
  用单位步长、跨通道平面步长和零步长表示连续、跨批次和广播三种情况。
  先用 `stride[last]==1` 且其他空间维可折叠的充分条件走快路径。
  对 `var_mean((0,2),unbiased:false,keepdim:true)` 接 `sub→rsqrt→mul→affine`
  进行匹配。输入 shape 为 `[N,C,S]`，gamma/beta 在两侧维度只允许零步长或大小 1。
  统计量如果有额外使用者，保留 mean/variance 两个结果。遇到中间结果逃逸、存储版本变化、
  hook、随机操作或用户要求的不同 dtype 舍入点，分段或退出匹配。当前入口是显式 tile，
  任意用户写的 Tensor 表达式还不会自动变成这个算子。
- **消除内循环除法。** 对 `G=0` 单独选择 `for n` 外层与 `s=lane+k*lanes` 内层，
  将 `(n*C+r)*S`、weight、bias 提到空间循环外。对 `S=1` 不要让每个线程块只有
  一个活跃 lane，可让 lane 跨样本或每个 warp 处理多个通道。`G>0` 先算
  `c0=(r%G)*(C/G)`，逐通道读连续空间块。两条路径都保留大幅度浮点输入的两遍中心化。
  将分支阈值和占用量放入 plan，由同一份运行时 shape 选择策略。
- **减少往返和不必要的同步。** [ScopeItems.csxx](../libraries/TorchSharp/ScopeItems.csxx)
  让模块接管叶张量，所属流关闭时对脏镜像回写一次。不得把裸设备指针带出作用域。
  可将 `momentum=null` 的 `1 / num_batches_tracked` 改为同流读 Int64 计数，
  由前一个 kernel 唯一递增。禁止让不同 block 并发读写同一计数。推理不需要梯度时直接借用统计量。
  `DisposeScope.Input` 有五个按编号复用的临时槽，所有类型转换须先完成，再取裸地址。
- **验收。** `cargo test --test gpu -- channel_tiles_check row_tiles_share`，
  `tools/verify_gpu_rows.py ... --channel-only` 和 `tools/verify_gpu_mlir.py` 要同时通过。
  12 种布局含 2,048/2,049 尾部、`S=1`、大偏置、无仿射、仅权重、仅偏置、
  零方差与哨兵区。`tools/verify_torchsharp.py` 的 `channel_norm_stats`、
  `channel_norm_groups`、`channel_norm_modules`、`channel_norm_reduced`、
  `channel_norm_higher` 共 170 个张量，6,559 个标量。新增真机测试要同时记录
  分支选型、启动次数、H2D/D2H、UB、寄存器与实际耗时，并分别检查 A2/A3 和 SIMT。

## P0.31 在调用点声明的 out 局部可以进入闭包

[图内存并发用例](../tests/gpu/GraphMemory.csxx) 同时启动两个释放图。下面的 `left`
是调用方自己的句柄局部。原实现无条件在 `E::OutVar` 上报 `CSXX2025`，连纯读取都会失败。

```csharp
Check(cudaGraphInstantiate(out nint left, graph));
var task = Task.Run(() => cudaGraphLaunch(left));
int rightResult = cudaGraphLaunch(right);
int leftResult = task.Result;
```

[C# 变量规范](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/variables)
规定了输出形参和局部变量的不同生命周期。
[匿名函数与实参求值](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/expressions)
决定了何时能读取局部，以及每次循环是否应保留不同的变量实例。
直接移除报错只能解决部分只读情况，简单复制会使 `n = 4; f();` 仍然读到之前的值。

### 已实现的改动

1. 在 [functional/uses.rs](../src/functional/uses.rs) 按声明位置与名字记录
   `captured, shared, written`。声明本身不算后续改写，再次以 `ref n` 或 `out n`
   使用算写。沿用 [workers.rs](../src/functional/workers.rs) 的可跨线程类型判断。
   对仅被工作线程读取的可传值句柄，保留值传递，避免分配共享单元。仍要由用户保证
   `cudaGraphExecDestroy` 晚于最后一次调用返回，闭包不会延长原生句柄的生命。
2. 在 [expressions.rs](../src/functional/expressions.rs) 的 `out_binding` 处理
   显式类型。`out var` 在 `arguments` 的全部候选经过命名参数重排、泛型替换且输出
   类型一致后再绑定。标量 `TryParse` 没有源码签名，专门从接收者补类型。
   `out _` 不绑定名字。不要把 `out T` 签名改成 `out Cell<T>`。
3. 在 [ast.rs](../src/ast.rs) 给需要引用语义的声明附加 `Qualifier::OutCell`。
   [generics/rewrite.rs](../src/generics/rewrite.rs) 同时实例化元素和单元，
   避免 `Copy<T>` 闭包字段为 `#Cell<int>`，实参存储仍是开放类型。
   复用 [functional.rs](../src/functional.rs) 的 `cell_type`，单线程 `#Cell<T>`，
   可写标量跨线程 `#Shared<T>`。共享字符串按引用传递沿用 `CSXX2027`。
4. 在 [sema/references.rs](../src/sema/references.rs) 校验真实输出类型与
   `Value` 字段，再生成下面的 HIR。分配落在实参的实际求值位置，保持前后实参的副作用顺序，
   在调用及后续实参分配时由局部槽作 GC 根。`#Shared` 的 LLVM 路径要求恰好一个初值字段。

```text
slot = uninitialized(name, closed_cell_type)
init = NewObject(closed_cell_type, fields=[(0, default(T))])
addr = ObjectField(Assign(Load(slot), init), 0)
arg  = Borrow(addr, out=true)                        // 实参仍为 out T
read = ObjectField(Load(slot), 0)
env  = NewObject(lambda, fields=[(capture, Load(slot))])
```

5. [sema/flow.rs](../src/sema/flow.rs) 识别编译器私有单元的这个目标形状，求值
   `init` 后先收集写入槽。等同一调用的所有实参处理完才把槽标为确定赋值。不能在
   分配零初始化对象时提前标记。短路分支未执行时仍应诊断未赋值读取。
   [iterators.rs](../src/functional/iterators.rs) 的 `rewrite_expr` 要把状态机字段
   提升为单元类型。下次 `MoveNext` 到达声明会创建新单元，旧委托仍持有上一个单元。

### 验收和后续优化

- [captured_out.csxx](../tests/compatibility/match/captured_out.csxx) 在 Roslyn 5.9、
  CSharpX Debug、Release 下的 14 行结果一致。`cargo test --test functional`
  开启 `CSXX_GC_STRESS=1` 和单 worker，覆盖兄弟闭包、重复 out、泛型、循环、
  迭代器、读句柄和可写共享计数。真正的 `ref/out` 形参、静态捕获、错误输出类型和漏赋值仍拒绝。
- 下个优化点是为每个逻辑局部独立维护 `StorageId` 和 `AssignedId`。在 CFG 的
  正常返回边更新 `AssignedId`，异常边保留调用前的集合。这样可以覆盖
  `bool ok = flag && Try(out int n); n = 3; Func<int> f = () => n;` 这种绕过调用后
  再赋值的情况。当前模型在这一路径可能诊断单元未赋值。建议在首次确定写入的控制流
  汇合处按需创建单元，不能把所有分配提到循环外。最后把 `out` 的类型证据统一交给
  语义绑定器发布，让无源码签名的库内建与用户重载共享推断结果。

## P0.32 给图内存保留独立的地址、逻辑区间与物理所有权

按 [CUDA 12.6 图节点接口](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__GRAPH.html)
与[内存节点的生命周期](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#graph-memory-nodes)
实现。对照 `cuda_runtime_api.h` 中 `cudaGraphAddMemAllocNode` 上方的约束以及
`driver_types.h` 中的 `cudaMemAllocNodeParams`、`cudaMemAllocNodeParamsV2`。
NVIDIA 走 cudart，CPU 与昇腾可编辑图走 [GraphMemory.csxx](../runtime/gpu/GraphMemory.csxx)。
在昇腾上用 `cudaStreamBeginCaptureToGraph` 进入可编辑图，普通原生 CANN 模型捕获仍是独立路径。

### 先把这三个实体分开

| 实体 | 定义时机 | 活跃期和约束 |
|---|---|---|
| 图地址 | 添加节点时写回 `ref p` 的 `dptr` | 复制 access descriptor，实例化和反复启动都沿用同一地址。查询得到的列表借用自节点 |
| 逻辑分配 | 执行到 alloc 节点时增加 Used | 同图 free 必须有从 alloc 出发的依赖路径。无同图 free 时可跨图消费、显式释放，或在下一次启动前自动释放 |
| 保留的物理存储 | CPU 或 CANN 当前在添加节点时预留，增加 Reserved | 源图、可执行图和未完成设备工作都可能仍需此地址。引用归零且逻辑上空闲时，在注册表锁外尝试回收 |

`cudaGraphNodeParams` 联合体的 payload 从偏移 16 开始。`accessDescCount` 和 `bytesize`
都对应 64 位目标的 `size_t`，不能沿用 32 位 kernel 参数。`ref` 的输出在发布成功后写回。
[GraphDag.csxx](../runtime/gpu/GraphDag.csxx) 的 `Insertion` 在申请设备内存前检查
父节点、重复边及注解，申请后重新持锁校验。拒绝一开始就无效的父节点不能污染内存高水位。
`cudaMallocFromPoolAsync` 在捕获时只使用池的分配属性，源池销毁不影响图。不要把同一
块同时记入池和图的高水位。

### 重放与失败路径

```text
lock
for node in topological_order:
    acquire reservation.guard once for this executable, or fail busy
    on first visit remember active, freedByOther and a simulated state
    alloc requires inactive or AutoFreeOnLaunch
    free requires active
    update the simulated state
on preflight error release all guards acquired by this attempt
unlock
submit in dependency order, updating used bytes at alloc and free
record completion fence even for a partially submitted prefix
lock
restore logical state on submission failure, drop guards and release busy
unlock
```

- [Graphs.csxx](../runtime/gpu/Graphs.csxx) 的 `Submit` 在任何前置 memset、host node
  或 kernel 之前运行 `PlanMemory`。同一个地址只允许一个重放实例修改其逻辑状态。
  `FinishMemory` 能撤销使用量变化，已经执行的写入无法回滚。跨流消费者必须显式建立事件依赖。
- [GraphUsers.csxx](../runtime/gpu/GraphUsers.csxx) 的 `Exit` 在解锁后释放资源。
  提交失败后继续保留已入队操作的事件，事件等待失败时允许再次销毁。
  `cudaFree` 回收失败恢复可重试的使用状态，后台丢弃空闲块失败保留 Reserved，
  `cudaDeviceGraphMemTrim` 可重试。shutdown 先检查所有持有者，避免返回 busy 时
  提前释放用户仍可读写的其他裸地址。
- [GraphMemory.csxx 测试](../tests/gpu/GraphMemory.csxx) 有两个线程争抢同一地址、
  捕获作废、跨图释放、守卫回滚和无配对的最后一次启动。
  [AscendAbi.csxx](../tests/gpu/AscendAbi.csxx) 人工注入提交 790、等待 791、释放 792，
  这些值是测试桩的哨兵。`tools/verify_cuda_layout.py` 对照 12.6 头文件检查
  40 个类型、288 个字段、416 个常量。用 [GpuGraphMemory](../examples/GpuGraphMemory)
  跑四次，每次读回并校验 513 个元素。

### 编译器下一步可直接实现的检查

1. 在 kernel 参数展平之前为每个指针保存 `{baseArg, byteOffset, byteLength, access}`。
   从 tile 的读写集合、元素大小、动态 shape 和 stride 推导区间。偏移和长度用
   checked 64 位计算。遇到指针逃逸、未知调用或动态索引无法证明范围时标记 unknown。
   今天能检查 memcpy、memset 与显式 free，任意用户 kernel 的裸地址解引用尚无这样的信息。
2. 在实例化前按拓扑序计算可达性。对同一地址的每个已知 use，要求 `alloc → use` 和
   `use → free` 都有路径。不要只比较节点编号或一次拓扑排序的位置。跨图释放计入
   外部依赖，不能假定本图顺序足以证明跨流时序。为反例输出节点 id、参数号和首个缺失的依赖。
3. 给设备后端增加可选的分离式地址保留与映射接口。先保留地址，只有能证明
   `free(A) → alloc(B)` 且没有跨图逃逸、外部消费者或在途事件，才可复用物理页。
   不支持该能力的机器继续使用当前的整块保留。分别测量 Used、Reserved、高水位、
   拒绝次数、预检耗时和驱动分配次数。逻辑使用量归零不等于物理显存已回收。

## P0.33 给 log1p 和 expm1 单独保留语义

tile-rs 的激活与损失函数会把多个逐元素计算合并。合并时应保留小数值语义。
`log1p(1e-8f)` 约为 `1e-8f`，若先算 `1.0f + 1e-8f`，FP32 得到 1，随后
`logf` 得到零。`expm1f` 在相同量级也会遇到问题。

### 改动入口和指令选择

- 在 [tile.rs](../src/gpu/tile.rs) 加 `Op::Log1p(Value)`、`Op::Expm1(Value)`，
  别漏 `operands()`。`Builder::value` 在纯函数白名单中识别 `gpu_log1pf`、
  `gpu_expm1f`，使用 `intern` 共享相同指令。CPU、NVIDIA 与昇腾 SIMT 直接调
  对应的 FP32 数学函数。MLIR 生成
  [math.log1p 与 math.expm1](https://mlir.llvm.org/docs/Dialects/MathOps/)。
- A2/A3 的 `vector_near_zero` 在 `MapPlan::allocate` 之前展开。`u = abs(x) < 1/8 ? x : 0`。
  一条分支对 `u` 用 Horner 法计算 `u*(1+u*p(u))`。log1p 使用 2 到 8 阶
  `(-1)^(k+1)/k`，expm1 使用 2 到 6 阶 `1/k!`。另一条分支计算常规 `Ln` 或
  `Exp`，由同一个判定选择结果。掩掉大值能避免未选中的多项式溢出。
  用 `u` 乘最后一个因子保留负零。所有临时节点参与去重、最后使用点、槽复用和 mask 预算。
- 默认配置下运行 `csxx gpu plan examples/TorchMatmul --backend ascend-a2`，
  独立 Log1p 31 个节点，Expm1 25 个节点，二者每块 1,024 元素，8 个 FP32 槽和
  128 字节掩码共 32,896 字节。Mish 用 512 元素，含高阶数学临时区共 53,312 字节。
  这些是编译期计划，实际机器的吞吐和精度要另测。
- [ActivationRule.csxx](../libraries/TorchSharp/ActivationRule.csxx) 对 `expm1`
  反向复用已舍入的输出。以半精度 `x=-1` 为例，`result+1` 等于 `0.36767578125`，
  重新算 `exp(x)` 再舍入会得到 `0.367919921875`。低精度输出的加法也要按原 dtype 舍入，
  构造高阶梯度时要保留结果到输入的边。

### 可以直接复现的 LLVM 22 降低问题

```mlir
func.func @stable(%x: f32) -> f32 {
  %l = math.log1p %x : f32
  %e = math.expm1 %l : f32
  return %e : f32
}
```

把上面内容写到 `near.mlir`，用以下命令比较两条路径。

```sh
mlir-opt --convert-math-to-llvm near.mlir
mlir-opt --convert-math-to-libm --convert-math-to-llvm near.mlir
```

本机 LLVM 22.1.8 的第一种会出现 `llvm.fadd 1`、`llvm.intr.log`、`llvm.intr.exp`、
`llvm.fsub 1`。只关 `approximate-log1p` 仍会提前展开 expm1。
[验证工具](../tools/verify_gpu_mlir.py) 现在先请求 libm 调用，再处理剩余的 LLVM 操作。
这个顺序也会把 `math.roundeven` 映射到 `roundevenf`，本机 macOS 链接时找不到该符号。
[量化打包](../src/gpu/tile/quantized/pack.mlir) 已经保证绝对值落入 [0,127]，
可先截断转整数，余数大于半或中点且整数为奇数时加一，再恢复符号。这一条件只适用于已清理
NaN 并限制范围的输入。

### 回归与进一步压缩

`cargo test --test gpu -- near_zero_tile` 核对五个目标。`verify_gpu_mlir.py`
与 `verify_gpu_rows.py --activation-only` 比较 14 种长度、原地覆盖和尾部哨兵，
对小值不允许绝对误差掩盖归零，单独检查零的符号。`verify_torchsharp.py --group stable_unary`
覆盖四个浮点 dtype、整型提升、非连续原地写回和二阶反向。下一步可在分配前标出只被
`Add`、`Mul` 消费的单用途 splat，按目标能力改为 `Adds`、`Muls`。保留多次使用的
常量以免增加加载次数，不跨越显式舍入或别名写入。按单个算子分别比较 UB 字节数、
每块向量指令数和真机时间。

## P0.34 下标中的乘法与指针声明消歧

状态为实验分支已修复。触发位置是 `libraries/TorchSharp/Kernels.csxx` 中的 `CtcCosts`，
`int length = map[b*pitch];` 在设备代码生成前就报 `CSXX1002 declaration expression`。
加空格不能改变语义。原生数组、指针、二维数组和用户索引器都要从同一入口解析。

```csharp
int[] a = new int[8];
int b = 2;
int pitch = 3;
a[b * pitch] = 17;
unsafe { int* p = &pitch; System.Console.WriteLine(a[b * *p]); }
```

1. 在 `src/parser/aggregates.rs::Reader::index` 按下标个数拆分参数，所有分支调用
   `self.argument(arg, false)`。原本的 `self.expr(self.only_child(arg)?)` 丢掉
   `argument` 上下文，无法判断是传值还是 `out` 声明。同步检查
   `src/parser/choices.rs` 的 `a?[i*j]` 路径。
2. 在 `src/parser.rs::Reader::argument` 中检查 `parts(arg)`。只有无修饰的单值参数、
   右侧有名字且声明的 `type` 为 `pointer_type` 时才能走消歧。实际树为
   `argument(declaration_expression(type: pointer_type(type: identifier), name: identifier))`。
   保留一颗星作乘号，将其余嵌套 `pointer_type` 从右操作数开始逐层建
   `ExprKind::Unary("*", rhs)`，每层先 `require_unsafe`，最后一步调用
   `choices::binary("*", lhs, rhs)`。限定左端为 `identifier` 或 `qualified_name`，
   例如 `Grid.Stride * i`。保留方法实参的名字和位置，不重复求值。
3. 只有方法实参开启 `method_call` 时才接受 `ref/out/in` 路径。`out int* p`
   仍走声明绑定，`a[int* p]`、`a[ref i]`、`a[out int x]`、`a[in i]` 保持
   `CSXX1002`。不在 `unsafe` 内的 `a[i **j]` 必须报 `CSXX1003`。
   数组维度和具名索引器形参的绑定仍是单独的语义问题。
4. 回归用 `cargo test --test pointers --test indexers --test objects --test values`。
   `tests/compatibility/match/product_index.csxx` 在 Roslyn 5.9 C# 14 `-unsafe`、
   CSharpX Debug 和 Release 均输出 `17,17,17,34,17,6`。设备入口回归用
   `csxx gpu check libraries/TorchSharp/Kernels.csxx --backend ascend-a2`，
   同时覆盖普通 `a[b*pitch]`、二维 `cells[i*j,j*i]` 和方法 `Id(i**p)` 的主机夹具。

## P0.35 损失函数的舍入边界和 CTC 分块

[公开的 tile-rs 设计与样例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
把 MSE、Huber、hinge、余弦、交叉熵、KL 放在归约和算术一组，把多核工作按块分配。
本分支在这个思路上实现逐元素损失、类别和序列损失。CTC 的时间分块是本分支的实现。
[上游 21 个工厂及默认值](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/Losses.cs)、
[ATen 逐元素损失](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/Loss.cpp)、
[CTC 前向和反向](https://github.com/pytorch/pytorch/blob/v2.14.0/aten/src/ATen/native/LossCTC.cpp)是三个独立的比对入口。

### 已经可直接用的入口

- `libraries/TorchSharp/LossBase.csxx` 提供二、三、四输入的 `Loss<...,TResult>`
  与 `WeightedLoss<...,TResult>`，`LossFactories.csxx` 和 `LossModules.csxx`
  分开处理默认值。旧的 `TorchSharp.Reduction` 改为 `TorchSharp.torch.nn.Reduction`，
  底层是 `long`，`None/Mean/Sum` 依次是 0、1、2。短名可用 `using static TorchSharp.torch.nn;`。
  双输入旧基类 `TorchSharp.Modules.Loss` 改为 `TorchSharp.Loss<Tensor,Tensor,Tensor>`。
- `nn.HingeEmbeddingLoss()` 默认 margin 为 1，直接构造与 functional 入口默认为 0。
  `nn.KLDivLoss()` 和 `kl_div` 的 `log_target` 默认都是 true。Gaussian NLL 模块
  的 `eps` 默认 `1e-8f`，functional 默认为 `1e-6f`。保留了实验版
  `nn.CrossEntropyLoss(label_smoothing:...)`，三参数调用也有单独的重载。
- `DevicePair.csxx` 给 FP32 无归约表达式做一次 tile 提交。`DevicePairDerivative`
  从 `Op.PairMap` 的请求边选择反向入口，不需要目标导数时跳过相关除法和对数。
  `SumTo` 负责广播轴。已有可求导的表达式处理 `create_graph:true`。类别损失和 CTC
  的二阶请求有显式错误。BCE 验证概率范围和 Gaussian NLL 验证负方差会读一个标量。
  CTC 和类别索引在主机按原始整数位宽校验。FP64 数学走主机。

### 建议下一步实现的编译器改动

1. **在 IR 中显式表达逐点缩窄后的读回。** `src/gpu/tile.rs::Op` 增加
   `Round(Value, Format)`，`Format` 区分 `F16`、`BF16`，舍入模式固定为最近偶数。
   `Op::operands` 返回输入节点，`Builder::value` 识别 `(float)(Half)expr` 和
   `(float)(CSharpX.BFloat16)expr`。`Builder::intern` 的公共子表达式键保留
   格式。只折叠 `Round(Round(v,f),f)`。不要跨越这个节点做 FMA、结合律重排或
   把连续的不同格式舍入合并。整数、非有限值、带符号零和次正规数分别写测试。
2. `src/gpu/tile/codegen.rs::scalar` 复用 `tile/cast.rs` 的精度转换路径。
   `vector` 先窄化后扩回，窄化暂存占 `align32(2*tile_len)` 字节，每次转换结束
   后可复用。`MapPlan::allocate` 在求最大 tile 长度前加入这个峰值和现有比较掩码，
   A2/A3 总额不得超过 65,536 字节。不同格式能力从目标表逐项判断。`tile/mlir.rs::body`
   生成 `arith.truncf` 加 `arith.extf`，降低后验证目标默认舍入及 NaN 分类。
   对当前无法保证一致的目标，保留 `PairMath.csxx` 中的逐步 tensor 转换。
3. 测一个能抓住错误融合的反例。FP16 输入 `x=-8, target=0` 做 BCEWithLogits，
   在输入类型保存 `log_sigmoid(x)` 时得到 -8，结果应为 0。全程 FP32 最后一次
   转回 FP16 会得到约 `0.00033545`。FP16 先将 `0.7` 存为 `0.7001953125`，
   `xlogy(t,t)` 应为 `-0.2496337890625`。先宽乘再舍入会得到 `-0.24951171875`。
   保留 KL 的 `exp(t)*(t-x)` 顺序。反向对 t 求导时分两条边分别累加。
4. **合并范围验证和前向。** 目前 BCE 先产生多个布尔掩码再归约。给
   `MapPlan` 增加可选的每块错误标志输出。每块写一个 32 位位图，位 0 为
   `!(p>=0 && p<=1)`，位 1 为目标越界。比较需覆盖 NaN。将标志在同一流做
   OR 归约，只传回一个整数。公开同步入口需要在返回前抛出越界异常。发生错误时
   释放尚未发布的输出，不能部分写回输入。验证 `scope.DownloadBytes`、
   `scope.Dispatches` 和异常后同一 scope 的下一次操作。

### CTC 时间和状态边界

`CTCLoss.csxx::CtcMap` 把每条序列的标签之间以及两端插入 blank。设时间为 T，
批量为 N，类别数为 C，`S = 2*max(target_length)+1`。
每个样本元数据是 `[有效帧数,有效状态数,labels[S],next[S],heads[C]]`。
按 state 从小到大插入链表，遍历同一类别时自然按降序。`CtcGrad` 每个
`(t,b,c)` 只由一个 lane 写入，无需浮点原子加法。对数域只允许同状态、相邻状态，
以及符号不同的跨两步转移。负无穷的三路输入必须直接返回负无穷。

- `DeviceCTC.csxx` 只在需要反向时持有正向表。`DisposeScope` 的 0 至 4 号槽
  分别给 log_probs、元数据、正向表、未掩码损失、上游梯度。第 5 号复用槽给
  逆向表或推理临时表。`zero_infinity` 判断使用掩码前的代价。未占用的帧梯度为零。
- `S <= 129` 走 `CtcScan`，每条序列一个工作项，局部 `float[129]`。
  正向时按状态降序覆盖，逆向时按升序覆盖。逆向各样本从自己的最后有效帧开始。
- `S > 129` 走 `CtcWindow`。每个逻辑工作项负责 `[L,R)`，`L=64*tile`，
  `R=min(L+64,S)`。宽度 `w=min(32,T-done)`。正向从前一帧读
  `[max(0,L-2*w),R)`，逆向读 `[L,min(S,R+2*w))`。第 j 步的外扩距离是
  `2*(w-1-j)`。每步只写中心区，各块的扩展区可以重复计算，写入互不相交。
  每个工作项最多同时保存 `64+2*32=128` 个 FP32。第一窗口的 previous 是空指针，
  `BlockRead` 声明长度必须为零。后续窗口的 previous 指向相邻的完整一帧，不能
  与 `BlockWrite(current,w*N*S)` 重叠。指针偏移先转 `long` 再乘 4。
- 后续优化可以在 `src/gpu/blocks.rs::Plan::grid` 增加独立逻辑工作项的调度选项。
  仅当无块内共享内存、屏障和 warp 操作且输出所有权验证通过时，将三维块和线程展平，
  按 `[floor(total*core/cores),floor(total*(core+1)/cores))` 分配，再反解原来的
  `blockIdx/threadIdx`。用 64 位处理乘法。必须保留现有 launch 几何的可观察值。
  小批量时比较每核有效写入量、重复计算的状态个数、UB 占用和实测时间。
- 在 CPU 设备模拟执行 `examples/TorchLosses`，64 个标签前向加反向 6 次提交，
  65 个标签由逐帧的 134 次降至 10 次，两者中间下载均为零。测试包括真实长度
  97、65、32、0，重复符号跨第 32 和第 64 个标签。3 组 CTC 合计 28 个张量、
  3,956 个值，原生最大绝对误差 `1.19e-7`，CPU 模拟逐值相同。提交次数不能换算为
  真机加速比，A2/A3 还需用实际编译器确认私有数组落点、GM 读取和流水等待。

```sh
csxx gpu run examples/TorchLosses --backend cpu --release -- --profile
python3 tools/verify_torchsharp.py "$(command -v csxx)" --backend cpu --device CUDA --scoped \
  --group ctc_sequences --group ctc_long_targets --group ctc_window_edges \
  --group binary_probability_losses --group likelihood_losses --group class_margins \
  --group regression_margin_losses --group reduced_losses --group logits
python3 tools/verify_gpu_rows.py "$(command -v csxx)" --activation-only
```

## P0.36 图像对象的类型、调用图和重放

核函数示例见 [GpuTextures](../examples/GpuTextures/Kernels.csxx)。参照
[CUDA 12.6 texture object](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__TEXTURE__OBJECT.html)、
[surface object](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__SURFACE__OBJECT.html)
和 [第 7.8、7.9 节的设备语义](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#texture-functions)。
单层和多层采样可用同一段代码。纹理、表面及对象描述符的布局不同，不能把句柄当成像素地址。

### 已落地的编译链

1. 在 [image.rs](../src/gpu/image.rs) 的 `declare` 生成设备声明。`templates` 只克隆
   编译器自己注入的声明。读替换返回类型，写替换第 0 个形参，`T` 必须是 unmanaged。
   清除克隆的 P/Invoke 属性，特化结束后用 `<gpu>` 文件和行列恢复 intrinsic 标识。
   普通用户的 `extern T F<T>` 仍按主机 FFI 规则拒绝。这样 `tex2D<int>` 和
   `tex2D<float>` 不会抢同一个链接器签名。后续如果把这些标识放到 HIR 的
   `IntrinsicId`，要同时修改 AST 克隆、泛型缓存和反序列化版本号。
2. `check_calls` 已按被调方在前排序。`collect` 按这个顺序从设备函数向入口传播
   `input → (surface,rank,layered,kind,read,write)`。读句柄在第 0 个实参，写在第 1 个。
   每次调用只接受 `Load(parameter)` 且形参是 `ulong`。要求类型描述完全相同后，
   读写位分别取并集。再检查该参数的 Load 和 Address 次数，扣除全部作为句柄的调用，
   有剩余就诊断。比如 `t+1UL`、`t=0UL` 和同一参数既读纹理又写表面都应在编译期失败。
   这是为了阻止替换后的设备描述符地址逃逸到用户缓冲区。`uniform.rs` 保守地把读取
   结果当成可能随线程变化的值，避免错误放行被条件控制的同步。
3. `gpu plan` 在 `launch_abi.Read.images` 公开源参数序号、读写集合、维数、分层、
   元素结果类型和 X 单位。`rank=0` 专用于线性 `tex1Dfetch`。表面 X 是字节，
   三维纹理取样按 sampler 决定是否归一化。图像句柄的源 ABI、打包和图捕获仍占
   8 字节。NVIDIA 的入口直接调用 CUDA 设备 intrinsic，含 boundary 的重载必须显式
   转换为 `cudaSurfaceBoundaryMode`。可在 PTX 检查 `suld`、`sust`、`tex.level`。
4. CPU 和昇腾的 [capture.rs](../src/gpu/emit/capture.rs) 在真正提交前逐个
   `Bind`。在同一个 `try/finally` 中逆序取消成功的绑定，兼顾中间参数失败、底层
   提交失败和正常返回。可编辑图捕获的是原始对象 ID，每次重放重新查表。销毁再创建
   同样的 texture 后，旧图不能误用新对象。CANN 原生 RI 捕获的指针依赖需要调用者
   保活到最后一次执行。`Destroy` 标记 Closing 后解锁、同步、释放描述符，失败恢复
   Closing，成功才释放父数组引用。同步期间不能占有注册表的锁。
5. [PortableTextures.csxx](../runtime/gpu/PortableTextures.csxx) 向
   [image.hpp](../runtime/gpu/image.hpp) 传递 104 字节的定长记录。GM 中的
   `address/pitch` 位于 0/8，`width` 在 16，`xMode` 在 40，`firstLevel` 在 60，
   `bias` 在 84，`readMode` 在 100。变更字段时同步做 `offsetof` 和
   `sizeof` 检查，避免只验证尾部补齐。不同 mip 起点按 128 字节向上取整，空间各维
   减半，层数固定。线性过滤先减 0.5 再向下取整，权重保留 8 位小数，软件路径的
   中点朝上舍入需和设备实测比较。整数 32 位不按归一化浮点处理。A2/A3 的
   `BlockWrite` 所保护的 GM 范围无法涵盖隐藏的 surface 写，故拒绝和块搬运混用。

### 还需编译器作者接主线的部分

- 若要支持 `ulong copy = t` 或 `Select(a,b)`，在 SSA 上为每个句柄维护来源集合。
  Load、单赋值、Phi 和纯选择取并集，转整数算术、取地址、写入普通内存或跨 ABI
  逃逸直接报错。各来源必须在作用域内完成绑定，条件有副作用时只求值一次。
  图参数更新时按源参数次序重新验证，不能把绑定后的地址写回图的参数包。
- 支持 RGBA 需要明确 `component_count`、`storage_bits`、`result_scalar` 和
  `normalized` 四个属性。先让 `float2/float4/int2/int4/uint2/uint4` 的值结构
  通过就地构造、按值返回、字段拆包测试。NVIDIA 侧用内建返回类型再拆字段，
  AIV 按分量加载并保留 GM 地址空间，插值逐分量执行。不能凭总字节数区分
  `RGBA8` 与 `R32`。目前两者误配会在 launch 前报错。立方体、各向异性、
  sRGB、稀疏驻留返回值和梯度采样也未覆盖。
- 真机验收要加相邻线程写同一缓存行、负坐标与中点、mip 边界、跨流延迟销毁、
  图重放、越界 trap 和执行后错误查询。Host 模型可检查地址空间、算术和错误码，
  不验证设备缓存可见性、CANN 对 `__builtin_trap` 的支持或纹理单元的舍入。

```sh
cargo test --test gpu texture_ ascend_ffi
csxx gpu plan examples/GpuTextures --backend ascend-a2
python3 tools/verify_gpu_images.py target/release/csxx
csxx gpu run examples/GpuTextures --backend cpu --release
```

## P0.37 多个 TileStore 共享一次读入和计算

[tile-rs 的优化器分类](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)把
SGD、动量、Adagrad、RMSprop 和 Adam 放到原地缓冲区算术。Adam 一步要改写参数、
一阶矩和二阶矩。先用 [GpuOptimizer](../examples/GpuOptimizer/Kernels.csxx) 里的固定
系数内核检验基础语义，再把库里带超参数的版本接上去。

```csharp
float g = TileLoad(grad);
float m = 0.9f * TileLoad(mean) + 0.1f * g;
float v = 0.999f * TileLoad(variance) + 0.001f * g * g;
float p = TileLoad(param) - stepSize * m / (sqrtf(v / correction) + 1e-8f);
TileStore(mean, m, n);
TileStore(variance, v, n);
TileStore(param, p, n);
```

1. [tile.rs](../src/gpu/tile.rs) 的 `Builder::statement` 收集
   `Vec<Store { output_arg, result }>`。`extent` 只记第一次的直接参数号，后续必须
   相同，且每个目的参数只能出现一次。所有值来自同一份输入。第一个 store 之后有
   `TileLoad` 或局部赋值要在当前位置报错，即使 CSE 碰巧已有同一条 Load。
   诊断应提示把读移到所有写之前。不能把 `Store(a,x)` 后面的 `Load(a)` 自动提前。
2. `MapPlan::allocate` 先遍历操作数，再把**每一个**结果的 `last_use` 设为
   `nodes.len()`。分配槽的条件仍为 `last_use < op_index`。只保留最后一个输出会使
   `m` 和 `v` 在计算 `p` 时被覆盖。相同 SSA 值写到不同目的地允许共享一个槽。
   示例中每片 1,024 个元素，7 个 float32 槽占 28,672 字节。所有 SSA 临时值、
   mask 和数学 workspace 的总和继续受 64 KiB 限制。分片时看峰值存活槽，不能
   只按输入输出个数估算。`gpu plan` 的 `output_arg/result` 保留首个输出，
   `additional_stores` 记录其余的顺序。`launch_abi.AdamStep.effects` 的 reads 为
   0、1、2、3，writes 为 0、2、3。
3. [codegen.rs](../src/gpu/tile/codegen.rs) 先处理 `n<0` 和 `n==0`。对访问的
   每个参数检查非空、4 字节对齐和 `end = base + n*4` 的无符号回绕。对带写的
   每对缓冲区，若 `a < endB && b < endA`，只有恰好同址且有一端只读才能继续。
   不同的输出参数意外传同一地址会在提交前返回 `cudaErrorInvalidValue`。这一检查
   不能代替用户的分配长度保证。MLIR 另按 `memref.dim` 检查容量，再生成相同的
   地址断言。即使无副作用也不要给允许原地访问的形参加 `noalias`。
4. CPU、SIMT 和 [MLIR](../src/gpu/tile/mlir.rs) 在同一循环末尾连续写出。
   AIV 对每个结果发 `DataCopyPad`，字节数为 `valid*4`，末尾一次 `PIPE_ALL`
   防止下个 tile 过早覆盖结果。尚可优化的是内部逐指令 `PIPE_ALL`。先标记
   `Load=MTE2`、`math=V`、`Store=MTE3`，为每个 UB 槽记录上个写入及所有未完成
   读取。跨流水线的 RAW、WAR、WAW 都需要事件，尤其是 CSE 与槽复用带来的 WAR。
   先生成事件依赖表，再做同向相邻事件合并。设备端验证事件 ID 上限、尾块和多轮
   grid-stride 复用前，应保留当前的保守同步。不要从主机模型推断吞吐量。
5. 负例应覆盖写后新读、重复输出、不同长度参数、越界尾块和只相差一个 float 的
   部分重叠。主机模型与 MLIR 各测 10 种长度，覆盖 0、63/64/65、1023/1024/1025
   和 16,391。连续 5 步比较参数、原始梯度、两组状态以及每个缓冲区后的保护值。

```sh
cargo test --test gpu -- tile_ tiled_
csxx gpu run examples/GpuOptimizer --backend cpu --release
python3 tools/verify_gpu_mlir.py "$(command -v csxx)" --llvm-bin /path/to/llvm/bin
python3 tools/verify_gpu_rows.py "$(command -v csxx)" --optimizer-only
```

## P0.38 大型 TorchSharp 训练函数的 GC 根帧

**可以独立移到主线**。只涉及 [src/llvm.rs](../src/llvm.rs)、
[src/llvm/gc.rs](../src/llvm/gc.rs) 和 [tests/memory.rs](../tests/memory.rs)。
运行时 `Frame { parent, count, roots[] }` 和 `mark(frame->roots[i])` 的 ABI 不变。
GPU 设备函数不带主机 GC 参数。

### 复现及测量

```sh
cargo build --release --locked
python3 tools/benchmark_gc_frames.py target/release/csxx --baseline /path/to/old/csxx
python3 tools/benchmark_gc_frames.py target/release/csxx --width 96 --width 256 --verify
python3 tools/benchmark_gc_frames.py target/release/csxx --project examples/TorchTransformer
cargo test --test memory --test object_gc --test collection_gc --test exception_gc \
  --test tasks --test async_disposal --test gc_profile
```

`--baseline` 接受原编译器可执行文件，`--project` 可指向用户自己的项目。
下表统计 `emit-ir --no-cache` 输出，不包含链接和执行时间。前后用相同输入。
1,742 行训练探针是本次开发期间的冻结样本，包含 24 个带独立状态的优化器、
216 个张量的结果检查。后续库和对照程序变动会改变数字。独立生成的 `Wide256`
可复现引用局部变量和安全点同时增多的情况。

| 输入 | 原 IR 字节 | 新 IR 字节 | 原 GC 帧 GEP | 新 GC 帧 GEP |
|---|---:|---:|---:|---:|
| Wide256 | 8,566,566 | 536,621 | 66,050 | 515 |
| 训练探针 | 212,121,874 | 27,086,728 | 1,474,711 | 39,166 |

### 直接实现

1. `Collector::analyze` 本来就遍历 HIR 求传播的 effects。第一次遍历时在
   `Calls` 附加 `addressed`，遇到 `ExprKind::Address(i)` 就记 `(function_id,i)`。
   后续 fixed point 轮次和 `Emitter::poll` 不再记录。不要把不同函数的同号局部合并。
2. `Collector::direct_root` 限定 GC 布局正好是一个空路径的类型，且槽未被取址。
   普通对象、数组、字符串、矩阵和 Task 可以走这条路径。内联结构体即使只有一个引用
   字段也要走 `extractvalue`。`ref/out` 仍需解引用两次，避免缓存已经被调用方替换的对象。
3. `Collector::begin` 清空 `frame_slots` 和 `fixed_roots`。只有会到达安全点、
   且至少有 8 个满足条件的引用时启用。阈值是为了保留小方法的 mem2reg 机会，
   可按实际工作负载调整。把第 k 个直接根编号为 k+2，保留父帧、计数字段两个机器字。
   初始化 `capacity=fixed_roots`，否则优化后未发出动态 spill 的路径会引用未分配的帧。
4. `Emitter::function` 给直接根生成下面的入口地址。参数从 `%argN` 初始化，其余
   必须先清零。后续普通 Load 和 Store 自动落到 GC 根的位置，调试元数据仍引用
   同一 `%slotN`。协程仍由原有 lowering 把帧放到可跨挂起点保存的空间。

```llvm
%slot7 = getelementptr ptr, ptr %gc.frame, i64 2
store ptr null, ptr %slot7
```

5. `Emitter::frame` 从 `fixed_roots` 开始写动态后缀。表达式临时值、被 finally 暂存
   的异常、返回槽、取过地址的局部和结构体按原逻辑 spill。每次更新精确的 count，
   不能把历史最大容量写进去。32 位目标的计数字是 i32，64 位目标是 i64。
   只有固定根和所有动态根都为空时才返回 `%gc.parent`。
6. 对照 `tests/memory.rs` 的两条新增测试。32 个字符串跨分配循环、重写局部变量、
   `ref/out`、值结构、数组、finally、跨 await 的异常都要在 Debug 与 Release
   下打开 `CSXX_GC_STRESS=1` 验证。七组相关测试共 48 条通过。
   当前仍会让未再次读取的对象存活至槽覆盖或函数返回。进一步做活跃性分析时，
   将正常、异常、finally 续接和 await 恢复边都放进 CFG，计算
   `live_in = use ∪ (live_out − def)`，仅在所有后继都不再使用时清槽。
   不可只按源码最后一行使用位置释放根。

## P0.39 命名实参加 IEnumerable 重载时参数名泄漏

独立复现见 [linq_collections.rs](../tests/linq_collections.rs) 的
`overload_resolution_keeps_named_sequences_on_the_outer_call`。
`optim.NAdam(named_parameters: list)` 只在有多个候选重载时走到这里。
给一个方法同时声明 `IEnumerable<int>` 和 `IEnumerable<string>` 也能复现。
原先报 `System.Linq.Enumerable.FromList<int> has no parameter named 'items'`。

- [functional/arguments.rs](../src/functional/arguments.rs) 的候选过滤完成后才知道
  某个形参需要 `IEnumerable<T>`。若原始实参是 List，原先整棵 Expr 被放到
  `FromList` 内，转换结果又复制了一次 label。内层合成调用因此收到根本不存在的命名实参。
- 在 [functional/linq.rs](../src/functional/linq.rs) 的 `source` 统一处理
  `let label = value.label.take()`，用不带标签的 value 构造 adapter，再把原标签写给外层。
  已是序列时原样返回。不要对外层表达式丢掉 label，也不要在插入转换前重排有副作用的实参。
  集合初始化器构造另一棵表达式树，只在实际替换分支取走其 label。
- 用 C# 14 对照 List、向量、HashSet、Queue 和 Stack，前缀函数只能执行一次。
  Debug、Release 和强制 GC 下核对结果。`functional`、`inference`、
  `linq_collections` 和 `linq_values` 合计 42 条通过。

## P0.40 给优化器传命名元组列表时，先还原泛型再做重载决议

`new List<(string name, Parameter parameter)> { ("weight", p) }` 常出现在
`optim.Adam(named_parameters: ...)` 调用点。省略空构造参数列表时，
CST 可能给出两层二元比较，内层左边是 `new List`，右边是含
`declaration_expression` 的 `tuple_expression`，外层右边从 `{` 开始。
若按比较表达式继续建 AST，后面的 `named[0].parameter` 就无法恢复。

1. 在 [parser.rs](../src/parser.rs) 的 `Reader::validate` 匹配上述完整结构。
   创建表达式不能已有实参或初始化器。只收集声明表达式里有标识符的元素，
   以**类型起始字节**为键保存名字的字节区间和 `ident` 解码后的文字。
2. 只在解析副本里把名字的每个字节覆盖为空格，和现有的泛型调用、括号歧义
   一起重解析。原始源码及偏移不变。`validate_tuple_names` 校验每个起点
   仍对应无名 `tuple_element`，`ty` 还原名字再跑原有重复名检查。
   不要把元组名放进类型身份比较或泛型实例缓存，运行时仍按位置存取。
3. 同一段优化器调用还暴露了 `bool required = false; required = true;`
   的歧义。只有 CST 含错误时才检查 `required` 关键字 token 后的赋值或自增减，
   修改副本里的一个字节重解析。单词识别和报错位置始终读原文。
   正常的 `public required int Id { get; init; }` 继续检查必填成员。
4. [对照 C# 14 的最小输入](../tests/compatibility/match/tuple_initializers.csxx)
   包含限定名称、`@event`、中文、注释、只命名一项、直接索引初始化结果。
   [负例](../tests/objects.rs) 要求重复名、错字段、未声明变量、缺必填项分别报
   `CSXX1003`、`CSXX2010`、`CSXX2005`、`CSXX2017`。
   两种优化级别结果一致。若后续升级 C# 语法树库，保留这些回归用例并检查能否删掉恢复分支。

## P0.41 把一次优化器更新编译成一次多输出提交

对照 [tile-rs 优化器分类](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)、
[TorchSharp 的 AdamW 参数](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Optimizers/AdamW.cs)、
[ASGD 初始化](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Optimizers/ASGD.cs)
与 [PyTorch 2.14 的优化器](https://docs.pytorch.org/docs/2.14/optim.html)。
方法声明取 TorchSharp，数值参照取 CPU PyTorch 显式指定超参。
例如前者 AdamW 默认衰减为零，后者需要手动传零才能比较这个默认用例。

### 编译器和调度的分界

1. [OptimizerFactories](../libraries/TorchSharp/OptimizerFactories.csxx) 只在创建时枚举一次，
   保存原参数对象。命名参数列表走 P0.39 和 P0.40。需要让 `Parameter[]`、`List<Parameter>`、
   命名元组和 `module.named_parameters()` 分别命中可用重载。`RMSProp` 的大写 P、
   `NAdam(named_parameters: ...)`、`LBFGS(tolerange_grad: ...)` 的拼写跟随上游。
2. [Optimizer.step](../libraries/TorchSharp/Optimizers.csxx) 在允许求导时执行可选闭包，
   预检所有非空梯度的 dtype、形状、设备和可写性，再在 `no_grad` 内更新。
   每个参数有自己的步数 `t`。没有梯度时连带衰减、动量、计时和分配一起跳过。
   `zero_grad(set_to_none:false)` 留下的零梯度仍参与更新。
3. [OptimizerUpdate](../libraries/TorchSharp/OptimizerState.csxx) 准备参数 P、只读梯度 G、
   最多三块状态 A/B/C。首次使用才分配。用 `Persist` 后向上 `Promote` 到参数所在帧，
   在这个帧登记状态，使短暂反向传播帧退出时不会丢失动量。末个句柄释放显存时
   同步从 `moduleState` 删除该存储的记录，避免反复创建优化器时长期保留宿主数组。
   正常提交后才发布步数和版本，`detach` 的别名能读到更新，旧图反向会报告版本冲突。
4. [Kernels](../libraries/TorchSharp/Kernels.csxx) 的有效输入是连续 FP32，地址必须满足
   P0.37 的写集检查。参数与梯度共享存储时先按逻辑顺序快照梯度，避免转置视图写坏下一项。
   非连续参数、共享存储、其他浮点 dtype 走宿主，按目标 dtype 写入再重读状态。
   FP16/BF16 的中间舍入次序仍可能与逐条执行的 TorchSharp 不同。

### 给后端的读写表

令 `d` 为按 maximize 变号并加入耦合衰减后的梯度。零衰减跳过乘法，避免
`0 * Inf` 把有效梯度变成 NaN。表内状态均为同址读写，每行也都读写 P 并读取 G。

| 算子入口 | A、B、C 的次序 | 在生成代码里最容易丢失的语义 |
|---|---|---|
| OptimSGD | 无 | P 减去 lr 乘 d |
| OptimMomentum | 动量 | 第一步不使用 dampening。Nesterov 读取更新后的动量 |
| OptimAdam / OptimAmsgrad | 一阶矩、二阶矩、可选历史最大二阶矩 | AdamW 在更新 P 时单独收缩，历史最大值需传播 NaN |
| OptimAdagrad | 累加平方 | 初始累加值来自构造参数，学习率除以 1 加 (t−1) 乘衰减率 |
| OptimAdadelta | 梯度平方均值、更新平方均值 | 用旧的更新均值和新的梯度均值，两处 eps 都在根号内 |
| OptimRMS / OptimRMSMomentum | 平方均值、可选动量 | eps 在根号外，先除以尺度再更新动量 |
| OptimRMSCentered / OptimRMSCenteredMomentum | 平方均值、梯度均值、可选动量 | 分母先减去新均值的平方，注意动量位置变为 C |
| OptimASGD | 参数滑动均值 | 用构造时的首个 eta，当前学习率决定下次 eta。mu 为 1 时直接复制 |
| OptimRprop | 上次有效梯度、逐元素步长 | 变号先缩步、钳位，再把当前梯度置零。下次乘积从零开始 |
| OptimAdamax | 一阶矩、无穷范数 | 取衰减后旧范数与 abs(d)+eps 的较大值，传播 NaN |
| OptimRAdam | 一阶矩、二阶矩 | rho 不超过 5 时不除以二阶矩。其余步先合并修正因子 |
| OptimNAdam | 一阶矩、二阶矩 | 累计动量乘积按参数保存。当前梯度和一阶矩的校正分母不同 |

[LBFGS](../libraries/TorchSharp/LBFGS.csxx) 需要闭包，保留历史方向和梯度差，按逆序和正序做两次遍历。
首个闭包的损失作为结果。点积、收敛和步长判断依赖标量回读，不能沿用上表的零等待断言。
当前支持固定步长。参数组、状态存档和强 Wolfe 线搜索还缺实现。

### 编译器下一步可独立提交的优化

- 在 `MapPlan` 增加按别名类记录的 `read_count / write_count`，用生成模型测量每个
  `DataCopyPad`。对于 s 个状态，长度 n 的一次更新应有
  `(3 + 2*s) * ceil(n/1024)` 次向量 DMA，理想有效载荷 `4*n*(3+2*s)` 字节。
  例如 AMSGrad 的 n=2051 时为 27 次，73,836 字节。此处不含首次初始化和最后读取。
- 在 host IR 上把多个相同入口、相同超参、同一设备和流的小参数合并。每条记录存
  `P/G/A/B/C, n, t, correction`，用块数前缀和将 block id 映射到记录和块内偏移。
  先证明任意两条记录的写集与另一条的读写集不相交，遇到别名、回调、换流或可能抛错的
  调用就结束一个批次。不要跨过闭包或用户代码移动首次分配。提交成功后逐项更新版本。
  验收时 128 个互不相交的 64 元素参数应从 128 次提交降到一次，另加一个相交视图应拆批。
- 让 `OptimizerBuffer` 把全零首值交给流上的设备填充，非零初值走常量填充，
  同一流的首步读取依赖该写入。更新前后各记录一次 UploadBytes。这样才能测到首步开销，
  不能只看循环内的下载次数。这两项是待做优化，尚未计入当前数字。

### 可复现实验

```sh
csxx gpu run examples/TorchOptimizer --backend cpu --release -- --profile
python3 tools/verify_gpu_rows.py target/release/csxx --optimizer-only
python3 tools/verify_gpu_mlir.py target/release/csxx --backend ascend-a2
```

[更新和所有权测试](../tests/gpu/TorchOptimizers.csxx)也检查缺梯度、嵌套帧、别名、
双精度和闭包。15 个入口分别在 0、1、63、64、65、1023、1024、1025、2051、16391
元素上做逐项对照。SIMT、AIV 模型和 MLIR 转 LLVM 在宿主执行，未在实体卡计时。
[训练数值对照](../tools/verify_torchsharp.py)的 training、adaptive_steps、schedule_steps、
moment_steps 和 lbfgs_steps 合计 423 个张量、1,599 个数值。宿主和 CPU 模拟的最大绝对误差
分别为 3.16e-6 和 5.66e-7。

## P0.42 动态入口查询有两个错误通道

参照 [CUDA 12.6 查询](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DRIVER__ENTRY__POINT.html)
和[设备通知](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html)。
[DriverInterop](../runtime/gpu/DriverInterop.csxx) 用一个 CSharpX 入口接收字符串，另一个入口接收
`nint`。编译器解析重载后必须只把外部声明降成 C 调用，包装层仍是普通托管函数。

- LLVM 原型分别为 `i32(ptr,ptr,i64,ptr)` 和 `i32(ptr,ptr,i32,i64,ptr)`。
  symbol 是以零终止的 UTF-8，托管字符串拒绝内嵌零，临时缓冲区在 finally 中释放。
  funcPtr 的地址指向指针宽度可写槽，driverStatus 的地址指向 i32 槽。
  低版本请求可能返回运行时成功、空指针和 `cudaDriverEntryPointVersionNotSufficent`，
  保留头文件中的拼写。禁止按函数返回值消掉第二个 out 写入或把版本 0 当作未指定版本。
- `cudaGetExportTable` 按引用接收 16 字节 UUID。设备通知条目的类型在偏移 0，
  联合体 payload 在偏移 8，全长 16。通知可能从外部线程异步到达。
  `Marshal.IsLocalDelegatePointer` 拒绝把仅适用于同步调用的本地 thunk 留给驱动。
  若要支持托管通知，先增加独立注册对象、跨线程堆附着和强引用，然后用
  `active / draining / retired` 三个状态封住注销期间的新回调。最后一次退出再回收根槽。
  回调抛错时记录异常，不能跨越原生栈展开，也不能在回调内重入注册或注销。
- [C 边界](../tests/gpu/cuda_driver.c)配合[调用方](../tests/gpu/CudaDriver.csxx)检查
  64 位 flags、高位 userData、符号缺失、ABI 版本不足、非零返回码、嵌入零和双精度往返。
  C 侧用真实 12.6 头文件编译，两种优化级别都通过。异步线程执行和厂商驱动仍需硬件验证。

## P0.43 CPU 双进程样例暴露的标准库目录权限问题

`File.SetUnixFileMode(directory, (UnixFileMode)448)` 成功后，读取同一路径曾抛
`FileNotFoundException`。用 .NET 10.0.16、C# 14 对照，依次读取权限、`File.Exists`、
`new FileInfo(dir).Exists`、`new FileInfo(dir).Length`，实际结果为 448、false、false、
FileNotFoundException。CSharpX 的 Debug 和 Release 现均一致。

- [runtime/os_sys.c](../runtime/os_sys.c) 的 `csxx_fs_stat` 曾合并 stat 失败和目录。
  保持参数、输出槽和 C ABI 不变，0 表示未取到，1 表示文件，2 表示得到目录的 mode。
  目录分支只写实际权限位，屏蔽高位文件类型。
- [stdlib/FileSystem.csxx](../stdlib/FileSystem.csxx) 的 `GetUnixFileModeCore` 可以消费
  1 或 2。FileInfo 的五个文件专用调用点必须检查结果恰好为 1，否则仅改运行时会
  让目录误报为零字节文件。Windows 仍使用原有平台限制。
- [tests/os_systems.rs](../tests/os_systems.rs) 同时检查私有目录、常规文件、映射和
  生命周期。不要靠跳过权限检查让 CPU IPC 用例通过。

## P0.44 64 字节 IPC 句柄的 ABI 和资源生命周期

[最小双进程程序](../examples/GpuIpc/Program.csxx)中，两个进程运行同一份原生程序。
父进程分配独立的 2 MiB 块，在设备上给每个元素减 3，记录事件并经管道传递句柄。
子进程打开同一映射两次，先关闭一次，等待来自父进程的事件，给每个元素加 7，
同步并关闭其余导入。父进程等子进程退出才读取和释放。不要把设备指针的数值直接传给子进程。
参见 [CUDA 12.6 IPC 注意事项](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#interprocess-communication)。

1. [Ipc.csxx](../runtime/gpu/Ipc.csxx) 的两个句柄都是只含 `fixed byte reserved[64]`
   的值类型，大小 64、对齐 1。`Get` 写入 out 槽，`Open` 的句柄按值传递。
   检查 [llvm/ffi.rs](../src/llvm/ffi.rs) 的聚合分类，在 SysV x86-64 上要用栈上传值
   的 byval 约定，AArch64 用调用方副本的地址。不要把源变量地址直接当成可变 ref。
   [CUDA C 对照](../tests/gpu/cuda_ipc.c) 检查每个字节、后续 flags 位置和超过 32 位的地址。
   CANN 事件路径颠倒参数顺序，须分别测试导出和导入。创建时单独传
   `ACL_EVENT_IPC = 0x40`，不与 SYNC、TIME_LINE 做或运算。
2. [CANN 内存导出](https://www.hiascend.com/doc_center/source/en/canncommercial/850/API/appdevgapi/aclcppdevg_03_1934.html)
   的密钥输出区固定 65 字节。核对设备、基址和长度后在栈上分配 65 字节并清零。
   导出 flags 为 0，保留 PID 认证。句柄仅存前 64 字节，导入、授权和关闭前重建末尾的零。
   额外的进程 ID 由接收方调用 `aclrtDeviceGetBareTgid` 获得，
   发送方按[信任列表接口](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/850/API/appdevgapi/aclcppdevg_03_1935.html)
   只授权这个进程。参数是 `int32_t*` 与 `size_t`，不能把单个 pid 当指针。
3. `GpuIpc` 用设备、地址、密钥、角色和引用计数记录映射。发布前后短暂持锁，
   不要锁住驱动调用。失败回滚尚未发布的节点。重复打开只增加计数，
   最后一次关闭调用 `aclrtIpcMemClose`。若失败保留引用并撤销 busy，以便再次关闭。
   导入地址拒绝 `cudaFree`，导出地址拒绝 `cudaIpcCloseMemHandle`。
   释放原分配前先关导出，当前设备仍有共享映射时拒绝 reset。
4. CPU 用 [MemoryMappedFile](../stdlib/MemoryMappedFile.csxx) 和 [CpuIpc](../runtime/gpu/CpuIpc.csxx)
   实际跨进程读写。目录由样例单独创建，Unix 权限 0700。元数据区与载荷分离，
   校验句柄版本、类型、完整 64 字节标识和文件长度，路径只由固定长度十六进制 ID 构成。
   这只适合受信任的测试进程，不能替代硬件访问控制。当前一个进程内的视图由创建它的
   工作线程维护，事件在同步执行模型中已完成。
5. Debug 和 Release 双进程核对 2,051 个结果与 13 个保护元素。额外拒绝篡改和过期句柄，
   最后删除空目录。CANN 替身强制首次导出、导入、关闭导入、关闭导出分别失败并检查重试。
   [布局工具](../tools/verify_cuda_layout.py) 已对照 CUDA 12.6。设备 IPC 仍需两进程真机验证，
   尤其关注硬件支持表中不具备 IPC 事件的型号。

## P0.45 让静态设备变量跨后端保留同一套调用协议

[示例](../examples/GpuSymbols/Kernels.csxx) 的 `Apply(int* input)` 只收一个参数。
`Affine` 间接读两个 readonly 符号，`Apply` 另外写输出数组并读改写计数器。
直接把这些字段放到 C# 宿主的静态区会把宿主地址交给设备。若把它们当普通形参，
已有的 `argv`、捕获包和图节点更新也会改变。实验分支已经实现以下路径。

1. 在 [Globals::parse](../src/gpu/globals.rs) 收集字段与合成的静态构造器。
   `public const int Width = 64` 保留为编译期常量。`new int[Width]` 提取出
   `{element: int, count: 64, bytes: 256}`，把设备字段改为不可重新赋值的 `int*`，
   移走已消费的构造器。标量也用指针表示，但在后续 HIR 把读、写和取地址还原成
   对同一个左值的操作。禁止静态构造器执行用户代码、非零初始化、指针字段、
   负数或溢出长度。只读区按元素对齐后累加，超过 64 KiB 直接报错。
2. [Globals::lower](../src/gpu/globals.rs) 在语义绑定之后保留 12 个坐标内建量的
   原有编号。`n` 是真实设备字段数，`new_id = old_id < n ? old_id + 12 : old_id - n`。
   同时将静态表左旋 `n` 项。用前序改写把标量 `Static(k)` 变成
   `Deref(Static(k):T*)`，只处理一次。把 `counter++` 展开成临时指针加一次读改写。
3. 在 [effects.rs](../src/gpu/effects.rs) 为每个设备符号分配独立的别名槽
   `locals.len() + static_id - 12`。沿调用图自底向上合并读写、原子、引用与返回值的
   来源。即便通过 `int* p = Helper(); p[0] = 7;` 间接写，也应在调用到只读存储时
   拒绝。即便 helper 只做地址比较，也要传入这个指针。`global_effects` 进入
   `launch_abi.globals`，主机可以逐个看出字节数、只读性、读写和实参位置。
4. [emit.rs](../src/gpu/emit.rs) 对 NVIDIA 生成设备变量和宿主取符号入口。
   其余目标只传递这个函数传递闭包中实际使用的变量，按声明顺序追加指针。
   AIV 的地址空间仍为 `volatile __gm__ T*`，helper 的隐藏参数位于 `lane` 之前。
   `Apply` 的 `raw_extent=8`、`portable_capture_bytes=56`，隐藏参数索引为 8 至 11。
   [capture.rs](../src/gpu/emit/capture.rs) 为同一组参数只查一次设备号，直接嵌入
   已知容量。不要把首次启动的设备指针固化进捕获包。
5. [Symbols.csxx](../runtime/gpu/Symbols.csxx) 按设备号和符号 ID 惰性分配。
   在锁内占位，在锁外调用分配、清零、释放。若清零失败且释放也失败，保留失败地址，
   下次先归还再试，绝不暴露未初始化内存。验证范围用
   `offset > size || bytes > size - offset`。便携图把符号拷贝转成线性节点，
   因而通用查询和二次更新尚不保留源符号种类。CANN RI 捕获前先查地址以完成初始化。
6. 复现 `cargo test --test gpu -- device_symbols symbols_cuda_abi ascend_ffi`。
   `python3 tools/verify_gpu_images.py target/debug/csxx` 使用 Clang address_space(1)
   验证 AIV 指针和三套昇腾生成物。样例首次捕获时引用四个字段，回放两次后计数应为 2，
   随后显式图更新输入、输出到原分配的不同位置，检查旧地址未被覆盖。
   最后直接启动，计数为 5。另有双设备隔离、清零失败后释放也失败、重试和重置检查。

### 建议主线前端提供的接口

- 给 `Static` 加可选 `DeviceStorage { space, element, count, align, initializer }`，
  让 `Builtin::ThreadIdx(Axis)` 独立于字段编号。届时可删去上面的旋转与 12 个硬编码槽。
  关键不变量是名称绑定后 `FieldId` 不再因目标平台改变。
- 在绑定 `.Length` 和 `.LongLength` 时，若接收者为固定的设备字段，直接生成 `i32` 和
  `i64` 常数。不要把 `p = GetAlias()` 之后的裸指针推断为同长度数组，指针可能有偏移。
  数组构造表达式可以共用常量折叠器，处理 `new float[Rows * Cols]`、`checked` 和枚举。
- 保留 `Place { root, projections, address_space, readonly }` 到赋值、复合更新、
  `ref/out`、原子与返回分析结束，最后再选择具体指针。诊断应同时标出写入表达式与字段声明。
  真机验收需检查 CUDA 常量段、CANN 无缓存读写顺序、两条流可见性和多设备复用。

## P0.46 C 头文件的宏别名、嵌套联合体和固定数组

[ExternalResources.csxx](../runtime/gpu/ExternalResources.csxx) 接入 CUDA 12.6
的 23 个外部资源入口。这个例子适合做自动绑定生成器的验收输入。

1. 先让目标平台的 Clang 预处理 `cuda_runtime_api.h`。保留预处理前的名字作为 CSharpX
   方法名，同时保存预处理后的真实链接名。默认流模式下 `cudaSignalExternalSemaphoresAsync`
   和 `cudaWaitExternalSemaphoresAsync` 分别指向带 `_v2` 的入口。
   用 `DllImport(…, EntryPoint = …)` 固定后者。只抄表面函数名会让第二个数组元素错位。
   后续若支持 per-thread default stream，必须在同一个配置下重新解析所有相关入口。
2. 对匿名 struct 和 union 生成有名值类型。联合体各成员显式放在偏移 0，用最严格成员
   对齐和最大成员占用决定尺寸。`handle.fd` 只有 4 字节，`handle.win32` 由两个
   8 字节句柄组成，整个 `handle` 是 16 字节。`@params` 的 `@` 只存在于 CSharpX
   源文本。生成 `offsetof` 检查时还原 C 字段 `params`。不要对来自外部的指针做 GC 跟踪。
3. 信号和等待结构的 `flags` 都在偏移 72。外层 `reserved[16]` 从偏移 76 开始，
   LP64 下两种结构体的步长都是 144 字节。等待结构的 `keyedMutex.timeoutMs` 为无符号
   32 位，内部尾填充影响 `reserved[10]` 的起点。不能靠总大小比较发现子字段错位。
4. [布局工具](../tools/verify_cuda_layout.py) 递归核对子结构、联合体、保留数组及外层对齐。
   [二进制测试](../tests/gpu/cuda_external.c) 与 [调用端](../tests/gpu/CudaExternal.csxx)
   传两个句柄、双元素数组、最高位置位的时间线值、超过 4 GiB 的映射和非零返回码。
   普通图节点用 `cudaExternalSemaphore{Signal,Wait}NodeParams`，通用图联合体使用
   `NodeParamsV2`，两种入口均要按各自头文件类型生成。
5. 无对应资源格式的后端返回 `cudaErrorNotSupported` 并清空输出。不要把外部图形
   fd 强转为 CANN 的跨设备共享句柄。真实导入还需 Vulkan 或 D3D 生产者与 NVIDIA
   消费者交替执行，核对导入失败的 fd 所有权、映射释放顺序及信号量的跨队列可见性。

## P0.47 条件图的句柄、设备写和回放

可运行的[主机端](../examples/GpuConditional/Program.csxx)与[设备端](../examples/GpuConditional/Kernels.csxx)
共用同一份源码。接口以 [CUDA 12.6 Graph Management](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__GRAPH.html)
为准。这个版本的 IF 和 WHILE 均返回一个图，不含后续版本的多分支能力。

1. [check.rs](../src/gpu/check.rs) 只给内建声明标记 `gpu_graph_set_conditional`。
   源签名是 `void cudaGraphSetConditional(ulong handle, uint value)`。
   [handles.rs](../src/gpu/handles.rs) 在泛型闭合、记录展开前后的已绑定函数 ID 上，
   按叶到根的拓扑序传播参数用途。对 `Set(loop, state[0])`，由 `Set` 的第 0 个参数
   反推 `Step` 的第 1 个参数是条件句柄。在 HIR 上统计 Load/Address 次数，逐一扣除
   已识别的句柄用途。只接受直接传参，同一个位置不能既是图像又是条件，不能当整数写回。
   `gpu plan` 的 `launch_abi.Step.conditional_handles = [1]`，原始参数区仍为 16 字节。
2. NVIDIA 发出 `cudaGraphSetConditional`，PTX 检查外部函数的 `.b64` 与 `.b32` 参数。
   [编译驱动](../src/gpu.rs) 仅在实际用到该内建时给 nvcc 增加可重定位设备代码和静态
   设备运行时链接标志。这些标志也进入缓存判定。当前机器只检查 Clang 生成物，
   nvlink 解析与硬件条件调度仍需 NVIDIA 测试。A2/A3 写 `volatile __gm__ uint32_t*`，
   其他昇腾目标写设备全局地址，CPU 使用 32 位原子写。应用选择单个写入线程。
3. [GraphConditional.csxx](../runtime/gpu/GraphConditional.csxx) 在源图注册 64 位逻辑 ID，
   单独记录归属图、默认值、标志与绑定状态。创建节点时先检查父图、依赖、尺寸、
   祖先可见性和重复绑定。`phGraph_out` 指向子图中独立的稳定地址，
   生命周期等于父节点。拒绝让活动捕获中的子图被连带销毁。实例化时深拷贝图和条件表，
   只在执行器中发放连续槽位，每槽间隔 64 字节。可销毁源图再运行。
4. [capture.rs](../src/gpu/emit/capture.rs) 的 `BindCondition` 在录制时只校验句柄，
   在回放时通过线程上的当前执行实例把 ID 解析为设备指针。`try/finally` 恢复外层实例，
   防止坏句柄或异常污染下一次启动。主机普通直接调用不得把任意整数转为地址。
   [GraphUpdate.csxx](../runtime/gpu/GraphUpdate.csxx) 递归配对每个条件体并核对 IF/WHILE
   类型。先完整验证候选快照，再一起替换条件表、节点 ID 和内核实参。失败则保留旧执行图。
5. 默认值只在最外层启动时上传一次。在条件体递归执行中不能重新初始化。昇腾的
   `RunCondition` 每次测试按流顺序 D2H 拷 4 字节并等待该流。含 N 次循环的 WHILE
   单独产生 N+1 次读回。样例 5 次启动、17 次循环和 17 次内层 IF，合计 39 次判断，
   对应 156 字节。这里瓶颈是主机同步次数，不能只看字节数。未来可在后端提供设备控制流
   能力后，先将无主机可见副作用的单设备条件体降成设备循环，再检查有序写入、退出规则、
   活跃缓冲区和失败路径。不要用 GPU 上的忙等代替跨 kernel 的调度依赖。
6. `cargo test --test gpu -- conditional_graphs conditional_cuda_abi texture_handles_require`
   覆盖回放、更新失败、跨图或过期句柄、重复实例化和非法句柄算术。
   `python3 tools/verify_gpu_images.py target/debug/csxx` 用主机模型运行实际生成的三个
   昇腾目标，并在第一次读回、释放设备存储时分别注入 941 和 942，验证重试与资源清理。
   模型另检查了 5 次初始上传、39 次谓词读回。硬件的内存可见性和流等待仍需真机检验。

## P0.48 在编译器 CI 中一次检查整个 CUDA 主机调用边界

[调用工具](../tools/verify_cuda_bindings.py) 以 CUDA 12.6、LP64 为输入约定。
执行 `python3 tools/verify_cuda_bindings.py target/debug/csxx --cuda-include "$CUDA_HOME/include"`。
无需驱动。请同时运行 `verify_cuda_layout.py`，二者分别检查调用和内存布局。

- Clang 以 C11 展开目标头文件，读取 `FunctionDecl`、`ParmVarDecl`、`TypedefDecl`。
  先区分指针，再把枚举归一到 32 位。`enum cudaMemRangeAttribute*` 是指针，不能按枚举
  传递。`ref/out` 需要先去掉一层间接寻址再比较。`void *dptr_out` 这个特殊声明按
  调用者提供的指针槽处理。原生函数指针、句柄和数组地址保留 `nint`，不做托管数组封送。
- 用预处理完成的 303 个原生名称与 `DllImport.EntryPoint` 集合对齐。296 个直连入口，
  六个旧版 `cudaThread*` 转发到对应 `cudaDevice*`，`cudaCreateChannelDesc` 本地构造值。
  多一个、少一个、错版本或参数个数不等，生成阶段就失败。
- 从原型生成临时 C 动态库，**原始 CSharpX 声明只替换库路径**。每个接口各生成一个
  无共享状态的调用函数，区分每一位置的数值，给 64 位句柄和大小设置高位。
  结构体按值、引用输入、可写输出分别用不同字节串验证。返回不同状态码，避免同类型
  接口串线也能通过。Debug/Release 共执行 592 次直连、12 次旧名转发和两次构造验证。
- 用该检查约束 `src/llvm` 的 ABI 分类优化。若仅某一架构失败，优先比较 Clang 和 CSharpX
  对 `dim3`、`cudaExtent`、`cudaPitchedPtr`、64 字节 IPC 句柄传参的寄存器拆分、
  对齐与间接传值策略。不要以当前 ARM64 结果推断 Linux x86_64 或 Windows LLP64。
  裸指针所指对象的个数、所有权、驱动异步语义继续由专项测试覆盖。

## P0.49 把按轴缩放的边界查找提到可复用的位置

[tile-rs 公开设计](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)的缩放分解覆盖
最近邻、线性插值、双三次权重、加权求和、三线性插值。现在的
[几何](../libraries/TorchSharp/ResizePlan.csxx)、
[设备调度](../libraries/TorchSharp/DeviceResample.csxx) 和
[同源内核](../libraries/TorchSharp/Kernels.csxx) 可以作为编译器的真实输入。

| 入口 | 读写与并行轴 | 需要保留的行为 |
|---|---|---|
| `ResizeNearest` | 每个输出一个直接索引 | legacy floor 与 half-pixel nearest-exact 有区别 |
| `ResizeNormalize` | `outW+outH` 个独立分母 | 只覆盖截断后的有效采样范围 |
| `ResizeWindows` | 正向按输出、逆向按输入分工 | 逆向只对覆盖该输入的窗口求和，空区间写 0 |
| `ResizeBytes` | 输入输出 u8，系数 i32 | 水平先舍入、饱和，再对垂直结果舍入、饱和 |

### 具体如何改编译器

1. 在 `src/gpu/tile.rs` 的 `Plan` 增加按轴窗口节点，先只识别无副作用的直接调用。
   从已完成类型检查的 `ResizeDim` 抽取 `pixels, grid, filter, ratio, corners`。
   轴的几何参数属于整次 launch。`offset + blockIdx.x * blockDim.x + threadIdx.x`
   经除余得到的坐标属于每个元素。不要把运行时的 ratio 写进源码哈希。按 kind、
   inverse 和是否使用表分支，保留动态长度。标量候选只在能证明各调用无外部写时内联。
2. 对源点 `i`，正向窗口为单调覆盖区间 `[lo(d),hi(d))`。逆向从首个
   `hi(d)>i` 遍历到首个 `lo(d)>i` 之前。按 `lo + (hi-lo)/2` 二分，
   每次只需一个边界。把 `ResizeBound(axis,i,inverse,end)` 提到内层累加循环外。
   进一步尝试把每个轴的两列结果预计算为 i32。缓存代价是 `8 * sum(axis_lengths)`
   字节，复用倍数是其他维长度的乘积。N、C 和其他轴都小的情形应保留直接计算。
3. 在 `src/gpu/tile/mlir.rs` 的同行循环记录中，分开标记 `scf.for` 的
   迭代域、独立写目标和 `iter_args` 的 FP32 累加器。对 A2/A3 仅当坐标区间
   连续时批量搬运。用 `BUDGET` 扣除双缓冲、对齐、权重和临时区后再选连续宽度。
   跨块复用表须经过同流的前一个 kernel。核间没有普通块内屏障的可见性保证。
4. 对 `int[]` 打包表检查 `[first, absolute_begin, absolute_end]`，所有长度、前缀和与
   字节数的乘积在宿主用宽整数检查后再收窄。禁止把 `round(X)` 与下一轴合并为单次
   浮点舍入。`[0,1,0,0]` 从 `2×2` 到 `1×3` 必须输出 `[0,1,1]`。
5. 兼容目标用 [ATen 2.14](https://github.com/pytorch/pytorch/tree/v2.14.0/aten/src/ATen/native/cpu)
   的前向和 VJP 分别校验。显式缩放 1.23 倍从 4 取整到 4，常规双三次的前向仍使用
   原比例，整幅未改尺寸时反向拷贝。抗锯齿在未改尺寸的轴跳过前向，反向仍按比例。
   不能只看输入输出 shape 决定消除全部运算。

`tests/gpu/TorchResize.csxx` 给出计数基线。常量 FP32 图像经历双线性、抗锯齿
双三次、最近邻精确采样时，已有输入共四次提交，无额外上传、下载、显式流同步。
`tests/gpu/ranking_model.cpp` 验证 AIV 生成代码、尾部和伴随内积。
`tools/verify_torchsharp.py --group interpolation` 对照 98 个张量，含 byte、
FP16、BF16、FP64 及反向。CPU 设备后端的提交次数不能换算为实卡耗时。

## P0.50 索引值域怎样跨视图、别名和内核传播

[OneHot.csxx](../libraries/TorchSharp/OneHot.csxx) 是可复现的消同步场景。
`argmax(1)` 在长度 4 的轴上生成 Int64 索引，`one_hot(ids,4)` 已知安全。
若调用 `one_hot(ids)`，仍须根据真正出现的最大值确定末轴长度，不能直接分配 4 列。

1. 让 `src/gpu/tile.rs` 的索引产生节点导出一个结果契约
   `value_range = [0, axis_len)`，只对已验证非空的 reduction 注册。
   结果类型为 Int64，比较上界成功前不要窄化到 i32 或 FP32。空行、带 -1 哨兵、
   用户提供的全局坐标都不满足此契约。
2. 在主机端按 `(storage_id, mutation_version)` 保存事实。切片、转置、detach、
   无拷贝 reshape 保留上界，复制到新存储时只传递完全写满的区间。
   反方向传递须证明覆盖整个存储。局部 view 的最大值不能用于父张量。
   现成的落点是 `Autograd.csxx` 的 `IndexLimit` 和 `DeviceViews.csxx` 的
   `MarkDeviceWrite`。所有写别名、取得可写指针、Host 数组暴露及不透明 FFI 都要失效。
3. 若 `0 < bound <= classes`，直接发 `ClassEncode`。其余情况下，已有有效的主机
   镜像可直接扫描。只在设备上的输入用 `ClassPeak` 先并行再归约，负数作为错误
   哨兵优先传递，只拷贝一个 8 字节标量。拒绝负标签、超过 int.MaxValue 的输出轴、
   元素总数溢出和空张量自动推断。显式类别数的空输入保留前缀形状。
4. 做图融合时，`one_hot(argmax(x),K)` 后若只接矩阵乘，可识别按行取数的候选。
   浮点输入含 NaN 或无穷时，未选中项的 `0 * NaN` 会改变结果。只有能证明所有
   权重有限、输出精度和梯度累加规则一致，或调用者授权相应数学优化时才替换。
   先以 `tests/gpu/TorchShuffle.csxx` 作回归。验证显式类别时一次提交、零下载，
   随后原地写入类别 5 必须抛错。克隆的未知索引推断类别时只回读 8 字节。

## P0.51 AIV 标量数学、取模与工作区已经拆分

反射采样的最小复现是 `float Fold(float x,float span) => x % (2.0f*span);`。
原先 `src/gpu/emit/body.rs::binary` 拒绝 A2/A3 的浮点取余，函数调用
`fmodf` 也没有进入内建函数白名单。用 `x-truncf(x/y)*y` 会在商很大、除数极小或临近
整倍数时给出错误结果。`remainderf` 的商还需按最近偶数舍入。

- `src/gpu/check.rs` 的 `Sync` 增加 `aiv_scalar`。外部函数按绑定后的真实符号分类，
  HIR 遍历还要处理 `Binary("%")` 和 `Assign { op: Some("%"), .. }` 两条路径，
  包括低精度经由 FP32 的复合赋值。沿既有被调方到调用方的拓扑序取并集。
- `src/gpu/emit.rs` 用 `aiv_scalar` 决定是否引入
  [纯标量头](../runtime/gpu/aiv_scalar.hpp)，用 `aiv_math` 单独决定
  [AscendC 数学头](../runtime/gpu/aiv_math.hpp)、`lane.math` 和 64 字节临时区。
  纯标量调用没有共享工作区写副作用。只有真正依赖向量数学的入口需要初始化这个缓冲。
- `src/gpu/emit/body.rs` 仍走原赋值求值顺序，保证 `p[i++] %= v` 的左值只计算一次。
  FP32 先拆符号、指数和 24 位有效数，用无符号移位减法取得精确余数。
  IEEE 版本只需要最后一位商的奇偶性。`7 % 2 = 1`，`remainderf(7,2) = -1`，
  `remainderf(5,2) = 1`，负数整除保留负零。输入非正规数在整数域规范化后再打包。

`cargo test --test gpu -- aiv_math scalar_aiv_remainders` 同时测两种写法、嵌套
调用、独立编译、A2/A3 的工作区声明。[AIV 主机模型](../tests/gpu/aiv_math.cpp)
还逐位比较 20 万组 FP32 位型的两种余数。NaN 验证类别，其余包括零符号都比较位型。
下一步可对除数为正常二的幂做强度削减。需在 IR 已证明有限、指数范围和两种舍入
规则后再替换，保留这个模型做差分测试。

## P0.52 单个 AIV 上的原子读改写必须有明确的并发边界

[GpuGridAtomics](../examples/GpuGridAtomics/Kernels.csxx) 用同一套 CSharpX 源码在
NVIDIA、Ascend SIMT、A2/A3 和 CPU 上分配 4099 个票号。`GridExclusive();`
只能放在公开入口的第一句。调用者承诺直到本次启动完成，其他网格、设备和主机线程
都不会访问这些原子目标。这个条件适合每次启动独立分配的梯度缓冲区。共享计数器、
跨流归约或主机轮询不能标记。仅有单个 AIV 不足以推断其他流没有并发访问。

1. `src/gpu/check.rs::check_calls` 在 HIR 内按绑定后的符号查声明。摘除入口的第一条
   marker，拒绝重复、条件分支或私有 helper 中残留的 marker。沿调用图向上传播
   `atomic`，`exclusive` 只属于直接声明它的入口。`src/gpu/effects.rs` 保留读写和原子
   参数集合，另外记录 `grid_exclusive`。同一个 helper 被多个入口调用时逐入口检查。
2. `src/gpu/emit.rs::device` 在 A2/A3 生成前确认原子入口有独占声明，且不会走
   `BlockRead/BlockWrite` 分区或 tile 并发。其他目标继续发射原生原子指令。
   `src/gpu/emit/body.rs` 沿用有副作用的求值顺序，保留 `atomicAdd(p+i++,v)`
   只求值一次。不能用 `p += v` 替换返回旧值的表达式。
3. [aiv_atomic.hpp](../runtime/gpu/aiv_atomic.hpp) 用指针模板保留 GM 地址空间及
   volatile，读取旧值、执行条件写、返回旧值。有符号加减先转无符号再回转。
   CAS 失败不写。inc 达上限回零，dec 从 0 或超限回到上限。
4. `cargo test --test gpu -- aiv_exclusive_grid` 检查双入口边界、缺失或错放的声明，
   用 Clang 在 address_space(1) 内运行两份 AIV 产物，测试独立线程票号、22 种签名的
   返回值和尾部哨兵。`tools/verify_gpu_ptx.py` 要求 CAS 和 FP32 add 原子指令。
   不要求各机器返回同一线程次序。硬件测试仍需使用独立分配和显式流依赖。
5. 进一步优化时先限定纯 `atomicAdd` 且旧值不可见的循环。仅在可证明每个 AIV
   写入不重叠的 GM 区域时分区，或为每核保留独立部分和再发第二个归约 kernel。
   旧值被使用、CAS 控制后续分支、可能有数组别名、调用者要求确定性时保留原路径。

## P0.53 普通方法上的 MarshalAs 与调用约定

TorchSharp 的 `scaled_dot_product_attention` 形参 `is_casual` 带
`[MarshalAs(UnmanagedType.U1)]`。最小复现可以写成下面的普通方法。

```csharp
using System.Runtime.InteropServices;
public static class Flags
{
    public static bool Read([MarshalAs(UnmanagedType.U1)] bool value = false) => value;
}
```

`src/parser/declarations.rs::method_parameters_inner` 之前只有一个 `allow_com_attrs`
开关。现在用 `ParameterAttrs` 表达三种语境。Managed 复用 interop 名称解析、
参数个数和枚举成员检查，保留 bool、默认值和形参名，正常静态调用不挂 FFI。
Com 保留原有的形参封送信息。原生导入、原生导出仍在 Reject 路径，避免静默接受
后按错误的外部宽度传值。当前只验证普通形参，不向运行时反射公开元数据。

`cargo test --bin csxx -- managed_parameter_marshaling` 检查全限定名、短名、重复、
错误枚举、错误参数数目和外部边界。另跑 `cargo test --test com_interop`。
Roslyn C# 14、CSharpX Debug 和 Release 都对默认值、命名实参 true 和显式 false
取反分别输出 `False, True, True`。下一步若扩展 P/Invoke，应在 AST 中保留
`I1/U1/Bool/VariantBool`，分别按有符号字节、无符号字节、32 位及 16 位封送。
先用 C 函数检查返回值、ref/out 回写与符号扩展，再解禁相应原生形参。

## P0.54 C# 13 重载优先级与 TorchSharp 的可选形参

[语言提案](https://github.com/dotnet/csharplang/blob/main/proposals/csharp-13.0/overload-resolution-priority.md)
和 [.NET API](https://learn.microsoft.com/en-us/dotnet/api/system.runtime.compilerservices.overloadresolutionpriorityattribute)
定义了按声明类型分组的优先级。下面两条声明需要同时保留。只传 `q` 时两者
都能接收实参，删掉特性会触发 CSXX2008。传 `gqa:true` 时第一条不适用。

```csharp
[System.Runtime.CompilerServices.OverloadResolutionPriority(1)]
public static int Run(int q, bool casual = false) => casual ? 1 : 0;
public static int Run(int q, bool casual = false, bool gqa = false) => 2;
```

1. `src/ast.rs::Method` 存有符号 i32，默认 0。`src/parser/declarations.rs` 的
   `priority_attribute` 接受短名和完整名，复用 `sema::enums::constant_operand`
   检查可在当前阶段求值的 int 常量。拒绝重复、无效参数、静态构造器、转换、
   override 和局部函数。合成方法的优先级初始化为 0。已有重写分派继续读取基类槽。
2. `src/sema/overloads.rs::resolve_generic_call_ordered` 先做访问性、显式和推断的
   类型实参、命名参数映射、接收者和可转换性检查。仅在有非零优先级的候选集合中建表，
   键为 `self.definitions[index].class`，值为组内最高优先级。初值用 `i32::MIN`，
   避免所有值均为负时丢失整个组。按表过滤，之后继续原有的转换质量和歧义检查。
3. 同一函数内的模板快速路径也要改。普通方法精确匹配时，若有带优先级的候选，
   不可提前跳过泛型推断。否则 `Prefer<T>(T)` 优先级为 5、普通 `Prefer(int)`
   优先级为 0 时会出现错误分派。
4. `src/functional/types.rs` 按合并后的类型给声明组编号。
   `src/functional/arguments.rs::select_context` 在 `possible` 过滤后、`better_context`
   之前执行相同规则。忽略这一步会在实参为 lambda 时先推断出错误的委托类型。
   不能给来自其他 `using static` 类的成员降级。
5. `cargo test --test overloads` 中的 `priorities_are_per_declaring_type_and_follow_applicability`
   直接使用标准 C# 源码。Roslyn 5.9、CSharpX Debug/Release 都输出从 0 到 11 的序列。
   负例覆盖溢出、重复、缺失命名空间和非法目标。后续支持索引器特性、跨文件常量
   引用、特性构造器命名参数时，建议把值计算移至常量绑定之后、目录构建之前。
   目前只覆盖能在解析期独立求值的表达式。

## P0.55 嵌套接口必须与嵌套类共享外层泛型环境

在 `torch.nn` 内按上游声明 `public interface IModule<T, TResult> { public TResult call(T input1); }`
会报 `CSXX1002 unsupported C# syntax 'interface declaration'`。同一声明放在文件根部可通过。
已经在实验分支修复，可单独移植以下变更。

- `src/parser/declarations.rs` 的 `Reader::modifiers` 允许直接位于 class 的
  `interface_declaration` 使用 `private`。顶层 private 继续拒绝。
- 在 `Reader::class` 的成员分支把 `class_declaration | interface_declaration`
  一起递归送入 `self.class(member, using_interop, enclosing, file)`。
  保留 `com_import.is_none()` 和前面的接口成员限制。保留同名检查 CSXX2002。
  不要只把接口名拼上一个前缀，`Enclosing::capture` 还要带入外层约束和参数。
- `Box<int>.IRead` 没有本地类型参数，也需要绑定外层的 `int`。
  `Net.IOp<int,int>` 和 `Net.IOp<int,int,int>` 共享短名，必须按 arity
  分开特化。沿用已有接口分发，LLVM 和 GPU 设备 ABI 无须额外改动。
  这些接口描述主机侧层调用，设备内核仍保持静态入口。

`tests/compatibility/match/nested_interface.csxx` 用 Roslyn 5.9 / C# 14 与
CSharpX Debug 和 Release 对照，预期 6、11、13、20。运行
`cargo test --locked --offline --test objects -- nested_` 覆盖外部读取私有接口的
CSXX2017、与外层同名的 CSXX2002、捕获和派发。
未扩展接口中的嵌套声明或默认接口实现。

## P0.56 引用元组和静态工厂同名时分开登记

`nn.Sequential(IEnumerable<System.Tuple<string, torch.nn.Module<Tensor, Tensor>>>)`
要求 BCL 引用类型。添加 `stdlib/Tuple.csxx` 的二元 `Tuple<T1,T2>`，
只读 `Item1/Item2`，构造、`Deconstruct` 与 `Tuple.Create`。表达式
`(name, layer)` 仍用 `src/tuples.rs` 的内联可变值类型。二者都能解构，
引用类型赋值保留对象身份。这里只覆盖二元构造和读取，未覆盖其他元数、结构相等和比较接口。

移植时有三个入口需要一致。

1. `src/stdlib.rs::types` 和 `append` 加入 `System.Tuple`，只按需加载。
   `static_factory` 将同名静态类映射到内部 `System.Tuple#factory`。
   分类要依据 `static_class`，泛型类必须保留原名。
2. `src/namespaces.rs` 在 `lookup` 得到公开名之后先把公开名写入
   `required`，再用同一张表重写静态调用的接收者。否则库没有加载，
   或出现两份 `System.Tuple` 触发 CSXX2002。`ValueTask#0` 另保留原有规则。
3. `src/sema/overloads.rs::method_label` 隐藏内部后缀。
   关联测试包括 `collections::reference_pairs_and_value_tuples_keep_distinct_identity_and_mutability`、
   `phase1_systems`（Option/Result）、`phase2_baremetal_simd`、`channels` 和
   `phase3_async_generators`（ImmutableArray）。

最小定位可以先写 `var p = Tuple.Create(1,2); var (x,y)=p;`。紧接着写
`var t = (x,y);` 时，冲突还可能被前置的 CSXX2007 “cannot infer tuple element”
遮住。先用显式 `new Tuple<int,int>(1,2)` 检查声明和工厂绑定，再检查上下文推断。
Roslyn 与本分支 Debug/Release 对照见 `tests/compatibility/match/reference_tuple.csxx`。

## P0.57 带限定名的类型模式、枚举与常量必须在绑定时消除歧义

容器的参数为 `nn.IModule<Tensor,Tensor>` 时，`if (module is torch.nn.Module)`
原先报 CSXX2003，提示没有静态属性 Module。同一测试加局部绑定
`module is torch.nn.Module owner` 却能通过。最小复现可直接取
`tests/compatibility/match/qualified_patterns.csxx`。实现已经落在以下位置。

1. `src/parser/choices.rs::pattern_atom` 对 `is Shelf.Layer<float>` 的末段
   `generic_name` 使用 `named_type`。普通末段如 `is Shelf.Dense` 暂时保留
   `Pattern("==", subject, rhs)`，因为 `Color.Red` 有相同语法树。
2. `src/parser.rs` 和 `Reader::qualified_is` 修正另一棵树。对于
   `a is X.Y || b is X.Z<T>`，语法树可能把 `.Y` 挂在整棵
   `is_pattern_expression` 外。只在直接接于未加括号的常量模式时把后缀归还给模式。
   保留 not，`E::Bind` 只求值一次，泛型父段沿用累计 arity。
3. `src/namespaces.rs::Resolver::pattern_type` 在模式相等分支检查限定名、别名、
   闭合外层类型、本地遮蔽和访问权限。找到类型才转换为 `E::Present`。
   查不到则沿用常量折叠。关系模式、普通运算符以及显式括号内的布尔表达式不重写。

Roslyn 与 Debug/Release 逐项比对 15 个结果，包括 `is not`、短路、空接口引用、
switch、泛型别名、枚举和整型常量。外部访问私有类型仍报 CSXX2017。
单独运行 `cargo test --test choices -- qualified_type` 和
`cargo test --test objects -- private_nested_types`。

## P0.58 foreach、闭包和 LINQ 的继承集合元素推断

`foreach (var layer in nn.ModuleList<Linear>(d))` 报 CSXX2010。
`GetEnumerator` 在泛型基类中定义，旧的预检查只看最终具体类，手写调用该方法却能成功。

- `src/sema/aggregates.rs` 构造循环时沿 `contracts.chain(name)` 查找 GetEnumerator。
  保留结构体成员表回退和现有 `invoke`，由它检查可见性及重载。Current 统一交给
  `member`，优先采用离当前类型最近的声明。同一层先选 `#get_Current`，再选
  CSharpX 内部的 `Current()`。不能在每轮复制值类型迭代器，继续使用原来的本地槽和 Dispose 清理。
- `src/functional/types.rs::Catalog::sequence_element` 先匹配内建数组和集合。
  未匹配时对继承链做 `projection(actual, stdlib::SEQUENCE)`，每经过一层都代入
  当前实参，例如 `Numbers -> Sequence<int> -> IEnumerable<int>`。只有唯一投影才使用。
  `src/functional.rs` 在进入循环体前就给迭代变量装上元素类型，闭包才能捕获正确的变量。
- `src/functional/expressions.rs` 先筛可能的 LINQ 名称再查投影，避免所有实例调用都遍历
  基类。保留可用的实例方法。`src/functional/linq.rs` 普通查询和 Join / Zip 内序列同样处理。
  自定义实现已经满足接口，直接让绑定器做转换，避免多一次物化和重复枚举。

`cargo test --test linq_semantics -- inherited_sequence` 在 GC 压力下跑两档。
`tests/compatibility/match/inherited_enumeration.csxx` 对照 Roslyn，期望
`15,14,83,False,4,10,20`。其中 False 验证自定义 Contains 优先于扩展，
4 验证 foreach、Where 及 Zip 两侧总共取了四次枚举器。
CSharpX 目前没有 BCL 非泛型集合接口，Roslyn 端用条件编译补实现该接口。

## P0.59 开放类型的 is 模式要把来源保留到特化之后

`static T As<T>(Base x) where T:class { if (x is T y) return y; return null; }`
调用 `As<Foreign>` 时，若两个类无继承关系，封闭特化原先报 CSXX2007。
在 Roslyn 中该泛型体合法，运行时不匹配。类似需求出现在 ModuleList 的注册校验中。

- `src/functional/expressions.rs::open_pattern` 在替换前对源和目标调用
  `unresolved(type, type_params, empty_map)`。要递归检查 `Box<T>`，
  不能只比较短名称。沿用单独的数组规则。`src/ast.rs` 保留 `OpenTypePattern`
  和旧序列化名别名。`src/generics/rewrite.rs` 延续 struct 目标的标记。
- `src/sema.rs` 在 Present/Capture 两处保持一致。对实际类、接口查运行时交集，
  互斥的字符串、类或标量在守卫处给 false，不可到达的捕获使用目标类型的 default。
  求值仍由外层 Bind 执行一次，不可删除原表达式的副作用。
- `src/sema/com.rs::instance_matches` 增加布尔参数，只有来源明确的开放模式
  才能跳过封闭类型的静态互斥诊断。仍要枚举能同时赋给两种类型的具体类。
  这也保护了空引用检查。`as` 和显式转换始终传 false，COM 对象另处理。
- `tests/compatibility/match/open_reference_patterns.csxx` 的 13 个结果与 Roslyn 相同，
  最后两项是命中 2 次、输入求值 6 次。`tests/objects.rs` 另验证
  `class C<T> { bool Bad(A a) => a is B b; }` 仍报 CSXX2007。方法所在类型有
  泛型形参并不足以允许无关的封闭类型声明模式。运行
  `cargo test --test objects -- generic_reference_patterns generic_array_patterns`。

这一步不实现 `object` 装箱。`void Put(object value)` 目前会在
`src/parser.rs::Reader::ty` 收到 CSXX1002。需要支持 BCL 非泛型集合前，建议把
`System.Object` 单独做成托管类型，分开处理引用上转与值装箱。可按以下顺序写。

1. 给 `src/ast.rs::Type` 增加 Object，统一处理 `object` 与 `System.Object`。
   在 `src/sema.rs` 把它纳入引用根、空值转换和重载排序。精确类型和普通引用上转
   优先于装箱，`int f(int)` 必须赢过 `int f(object)`。禁止 pointer、ref struct、
   Span 进入 object。GPU kernel 参数白名单继续拒绝托管对象。
2. 在 HIR 分开表示保持同一地址的引用上转、首次装箱和检查类型的拆箱。
   `Box(T)` 的布局由现有类型描述符、对齐后的载荷和 GC 引用布局组成。
   `Nullable<T>` 没有值时装成 null，有值装内层 T。装箱前保证包含引用的临时结构
   已进入 GC 根，分配后再拷贝载荷。不要把原始数组、字符串数据地址当通用对象头。
3. `unbox.any T` 检查运行时类型标识，不能根据相同位宽把 int 拆为 float。
   无装箱的引用上转必须通过 `ReferenceEquals`，值类型两次独立装箱则必须返回 false。
   对 `object o = 42; o is int i`、`object o = (int?)null`、带字符串字段的
   struct、`object[]` 混合数组分别在 `CSXX_GC_STRESS=1` 下跑 Debug 和 Release。
   此后再接非泛型 IEnumerator.Current、ICollection.CopyTo 和显式接口实现。

## P0.60 分块搬运的可选缓冲区需要统一的布尔表达式

`EmbeddingBag` 的偏移量在一维输入时存在。二维输入用固定步长，Int32
索引与 Int64 索引又分别对应不同的指针。原先
`BlockRead(offsets, p.stride == 0 && !p.narrow ? p.bags : 0)` 在设备生成前被拒绝。

- `src/gpu/blocks.rs::condition` 递归接受直接的 bool 形参或字段、`!`、
  `&&`、`||`、直接 int 形参或字段与零的 `==` 和 `!=`。每层输出括号。
  复用 `parameter` 得到展开后的字段名。`extent` 的 Choice 分支在
  checked 和 device 两条路径调用同一函数，避免一端检查的大小小于另一端实际搬运量。
- 范围本身保留非负数、乘加溢出、除零、空指针、对齐和读写重叠检查。
  两个分支都做静态合法性检查，运行时只求实际选中的范围。条件不能用
  `n++`、`threadIdx.x`、任意 pointer load、helper 调用或未检查的算术。
  内核正文中的有界指针仍只允许直接下标读写。可将已加载的值传给标量 helper。
- `cargo test --test gpu -- optional_staged staged_blocks independent_blocks`。
  在 CPU、NVIDIA、昇腾 SIMT、A2、A3 检查 plan 范围和实际 emit，
  覆盖 `stride==0 && !p.narrow || extra && stride!=0` 和两个拒绝用例。
  `GpuBlocks` 另用 Clang 校验分区搬运和尾部哨兵。

## P0.61 用 new 隐藏普通方法时保留独立虚槽和接口映射

**实际触发点**见 [TorchSharp 的 LSTM.call](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/NN/Recurrent/LSTM.cs)。通用 `Module<T,U,R>.call(T,U)` 完成生命周期检查。派生类用 `public new R call(T input, U state = null) => base.call(input, state);` 增加可选状态。原解析器在 `new` 报 CSXX1003，直接删除关键字又会遇到 CSXX2020。简单地放开检查会导致通过基类引用调用子类的隐藏方法，返回类型不同甚至破坏 ABI。

**分支已修的代码可以单独移植。**

1. `src/ast.rs::Method.hides_base` 用 `#[serde(default)]` 兼容缺省值，所有合成方法显式设为 `false`。`src/parser/declarations.rs::modifiers` 只允许类的方法声明用一次 `new`，拒绝与 `override` 同用。保留 `dispatch` 独立标记，`new virtual` 需要新槽。
2. `src/sema/hierarchy.rs::Contracts::bind` 继续校验最近基类的可见性、参数、返回类型和 `sealed`。对 `new` 放行同签名声明，但不能隐藏尚未实现的抽象方法。`slot_implementation` 按“具体类 → 所选槽起点”遍历。记住首个 override，遇到普通声明或另一条新虚槽清空候选。到达起点才返回候选或原实现。`base.F()` 继续静态绑定直接父类链，不经过虚派发。
3. `Contracts.declared_interfaces` 记录每个类自己写出的接口。`src/sema/interfaces.rs` 对每个实现类沿父链找最近一次直接声明目标接口或其子接口的位置，按该位置选槽。未重新声明接口的派生类只能覆盖原槽，不能通过隐藏重映射。泛型变体用适配前的契约查表。
4. `tests/objects.rs::hidden_methods_keep_independent_slots_defaults_and_interface_maps` 和 Roslyn 5.9 都输出 `hi,b,4,2,2,2,3,2,8,6`。测试包括 `(string,string)?` 的空值与非空值、两条虚槽、显式重新实现、基类静态方法、其他重载和四组负例。执行 `cargo test --locked --offline --test objects`。规范见 [类成员](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/classes)和[接口重实现 19.6.7](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/interfaces#1967-interface-re-implementation)。

**后续范围**。未写 `new` 的同签名隐藏仍按项目原有严格诊断处理。若要兼容 Roslyn 警告，先在诊断系统中区分 CS0108、CS0114 和冗余 `new` 的 CS0109。字段、事件、属性、嵌套类型需分别按名称查找规则实现，不能套用同参数方法的虚槽逻辑。

## P0.62 重写方法的参数名称与缺省值属于静态接收类型

**复现**。`abstract class A { public abstract int F(int x, int y); } class B : A { public override int F(int a, int b=3) => a+b; }`。以前 `new B().F(1)` 报 CSXX2008，命名参数 `a:1` 也会找不到。反方向，基类的可选参数如果在重写方法中去掉，派生类调用仍被错误接受。实际用法是 `nn.GRUCell(...).forward(input)`，泛型基类的 `forward(input1,input2)` 没有默认参数。

**分支实现**。保留两份索引，不要把 override 当成参与竞争的新重载。

- `src/sema/overloads.rs::resolve_generic_call_ordered` 在收集候选时用 P0.61 的 `slot_implementation` 以静态接收类为起点解析可见方法，保存 `声明槽 id → 可见 override id`。参数个数预筛、`match_names_ext` 及缺省表达式从可见方法读取。使用可见方法所属类求值，覆盖私有常量、继承两层和 `base.forward` 的情形。`params` 展开、重载优先级、候选深度和运行时派发仍从声明槽读取。
- `src/functional/types.rs::Catalog::overloads` 先替换 `Base<T>` 的类型参数，再按实例标志、泛型元数、形参类型和 `in` 位置匹配重写链。只覆盖 `param_names` 和 `has_default`。跳过这一步会使带命名 lambda 的调用在进入语义绑定之前推断失败。
- `tests/objects.rs::override_signatures_supply_defaults_and_names_without_reordering_slots` 与 Roslyn 5.9 的输出均为 `16,5,10,10,3,10,11,3`。额外负例包括派生类使用旧参数名、派生类漏传不再可选的参数。`cargo test --locked --offline --test objects --test overloads --test inference` 共 86 项通过。
- 后续若开放泛型虚方法，`raw_templates` 也需要在类型推断前做同一映射。参数类型比较要按类型形参序号归一化，不能以 `T` 和 `U` 的名字决定两个泛型方法是否覆盖同一槽。缓存键要依赖可见签名和相应缺省常量。

## P0.63 Nullable 包含引用元组时不能把引用直接交给字符串加法

`(Tensor, Tensor)? h0_c0` 触发了 `stdlib/Nullable.csxx:35` 的 `this.value.ToString()` 实例化。即使从不打印 LSTM 状态，旧版也会因为 CSXX2007 拒绝整个类库。最小例子是 `class A {}` 和 `(A,A)? state = (new A(), null);`。不要通过对 `Tensor` 增加隐式字符串转换来解决，会改变全库加号的重载选择。

**已改 `src/sema/aggregates.rs::record_value`**。元组格式化已经试过 `format_to_string`，但普通引用没有声明 `ToString()` 时原逻辑直接返回引用表达式。现在先把字段存到一个有类型、受 GC 跟踪的临时槽，后面的判空、取类型、调用自定义格式化都读同一份。空值打印空串，具体类走已有格式化方法或 `record_type_name`。基类和接口需要枚举 `contracts.concrete` 中可赋值的闭合实现，比较 `E::IsInstance` 的精确类型标签，匹配后再用 `E::AsInterface` 细化指针类型，泛型实参递归转换为运行时名称。这样也能正确处理 `Box<int>`。

**验收与后续优化**。`tests/objects.rs::nullable_tuples_format_plain_references_using_the_concrete_type` 对照 Roslyn，涵盖派生类、接口、泛型、空值和有副作用的构造函数，Debug 和 Release 下副作用都只发生一次。当前方案每个字段最多生成 O(可赋值实现数) 个标签比较。大型接口宜在 LLVM 模块生成阶段按 class tag 构造只读名称表，共享访问函数。只为自定义格式化生成派发分支，空引用先跳过读 tag。此改动限于聚合值打印，完整的 `System.Object` 虚槽仍需独立实现。

## P0.64 直接读写交错的多门投影，避免每步拆分与转置

[tile-rs 的循环单元示例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)按门展示输入、激活和状态更新。实际 TorchSharp 的权重按门纵向拼接，投影输出是 `[B,G*H]`，其中 GRU 的 `G=3`，LSTM 的 `G=4`。直接把 `ptr + g*H` 当成 `B*H` 连续值，仅第一行正确。按行调用一次又会把每步提交数放大到批量大小。

**新增语言入口与验收形状**，见 `examples/GpuGroupedTiles/Kernels.csxx`。`width` 是每个门的特征数，`count=B*width`，组数和第几个组必须是整数字面量。普通 TileLoad 和 TileStore 仍为连续访问。

```csharp
float a = TileLoadGroup(input, width, 3, 0);
float b = TileLoadGroup(input, width, 3, 1);
float c = TileLoadGroup(input, width, 3, 2);
float old = TileLoadGroup(pair, width, 2, 0);
TileStoreGroup(pair, a+b, count, width, 2, 0);
TileStoreGroup(pair, c-old, count, width, 2, 1);
```

**可按下面顺序移植分支实现。**

1. `src/gpu/check.rs` 注入两个 intrinsic，`src/gpu/effects.rs::intrinsic` 分别标读、写。仅凭函数名猜测读写会漏掉原地更新。`GroupMix` 的读集是 0、1，写集是 1、2。
2. `src/gpu/tile.rs` 的 `Op::LoadGroup(arg,Group{groups,index})` 必须把组数和下标都纳入 CSE 键。`MapPlan.row_width_arg` 和 `Store.group` 用可选字段，未使用时不改变旧 JSON。整个入口只有一个 width 形参，同一指针参数只能有一种组数，检查 `0<=index<groups`。校验输出唯一性用 `(output_arg,index)`。所有 load 位于第一条 store 之前，所有 store 的结果保活到最后一条指令之后。
3. `src/gpu/tile/codegen.rs` 先拒绝负 count，空提交直接成功。非空时检查正 width、整行、`count <= INT_MAX / max(groups)`。每个传入地址都以自己的 `4 * count * groups` 字节检查回绕、对齐、物理区间重叠。输出和输入完全同址也需组数相同。两输出实参不允许重叠。单独比较 `4*count` 会漏掉首组以外的覆盖。
4. CPU、CUDA、昇腾 SIMT 的逻辑索引是 `i`，物理地址为 `i + ((i/width)*(G-1)+g)*width`，乘法前扩展至 64 位。A2/A3 设 `K=elements_per_tile`，`segments=(width-1)/K+1`，`tasks=(count/width)*segments`，`row=task/segments`，`col=(task%segments)*K`。按核数跨步遍历 task。连续搬运只覆盖 `min(K,width-col)` 个值，每一行都必须单独截尾。统一维持 64 KiB UB 上限。
5. `src/gpu/tile/mlir.rs` 对每个 memref 校验实际元素数及字节区间，以唯一的 `(G,g)` 生成一次行内索引表达式。空提交给除法临时使用 1 作分母。不能在空值分支选择结果前无条件计算 `0%0`。
6. `cargo test --locked --offline --test gpu -- grouped_tile_` 检查五目标计划、七种源码错误、六种提交错误、非对齐尾行和原值快照。`tools/verify_gpu_mlir.py` 与 `tools/verify_gpu_rows.py --grouped-only` 覆盖 9 组形状，包括 0、1、3、31、64、65、1025、2051、8197 列，使用 13 个哨兵。PTX 验证见 `tools/verify_gpu_ptx.py`。模型验证没有覆盖真实 CANN DMA、硬件带宽和调度开销。

**后续性能建议**。针对 `width << K` 的短行场景，保留同一逻辑计划，在 AIV 选用多段 `DataCopyPad`。输入段间距为 `(G-1)*width*sizeof(float)` 字节。逐型号校验 blockCount、stride 的单位和上限，每段按 32 字节补齐，在槽分配前扣除填充的空间。若单个任务覆盖多行，最后一个任务还要检查剩余行数。先对比每行一个任务的基线，记录实际 DMA 次数和 UB 利用率，再决定阈值。

## P0.65 让遮罩注意力的全屏蔽行在设备归约内得到零

[tile-rs 的行 Softmax 内核](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)分最大值、指数和、归一化三个阶段。训练用 SDPA 还要求全为负无穷的行得到零向量，普通 softmax 必须保留 NaN。原来的 `libraries/TorchSharp/Pointwise.csxx::Normalize` 在提交后读取两次 `.values`，把 logits 和概率都下载到了主机。以 `B=2,H=12,L=S=2048` 为例，两份 FP32 的实际数据量为 768 MiB。单独做一次逐元素 `isnan` 后清零还会错误掩盖输入自带的 NaN。

**复现与实现。** 在 `using (no_grad())` 中执行 `mha.call(t,x,x,blocked,need_weights:false)`，在读取结果前比较 `scope.Downloads`。让一行全被遮挡，另一行只留下一个有效 key，再加一行含 NaN 的被测 logits。编译器按以下顺序处理。

1. `src/gpu/check.rs` 加 `TileSafeSoftmax(float* input, float* output, int rows, int columns)`，入口 `gpu_tile_row_safe_softmax`。`effects.rs` 已用前缀匹配第 1 个参数为写入目标，索引从零开始。`src/gpu/tile/rows.rs` 加 `Kind::SafeSoftmax`，同时加入 `normalize()` 和 `full_output()`，否则只会分配 `rows` 个输出。
2. 每行取 `m=max(max(x),-FLT_MAX)`，`e=exp(x-m)`，`s=sum(e)`，`p=e/(s==0 ? 1 : s)`。有有限元素时至少一个指数恰好为 1。若有 NaN 或正无穷，求和仍得到 NaN。不能用 `!(s>0)` 判断空行。CPU 和 SIMT 仅在安全归一化中给最大值加有限下界。整行恰好占满 32、64、128、256 个 lane 时没有空闲线程自动提供这个下界，必须显式处理。
3. `rows/vector.rs` 的 AIV 在线最大值已从 `-FLT_MAX` 开始，遍历完全部 1024 元素分块后才允许把零分母替换成 1。保留单块的 `exps` 复用。`rows/mlir.rs` 用 `0xFF7FFFFF : f32`、有序比较 `olt`、`oeq` 和 `arith.select`，不要给这些运算启用 `nnan` 或 `ninf`。
4. `libraries/TorchSharp/Attention.csxx` 直接用 `where` 在设备上把布尔允许掩码转成加性偏置。`Device.csxx` 仅在派发时使用 `Op.SafeSoftmax`，求导保留 `Op.Softmax` 的 `z * (g - sum(g*z))`，因此有限上游梯度下全屏蔽行的梯度也为零。普通 softmax、请求返回注意力权重的 MHA 继续走原有路径。
5. 验收时运行 `cargo test --test gpu -- row_tiles_share_a_plan`、`tools/verify_gpu_mlir.py`、`tools/verify_gpu_rows.py --distance-only` 和 `tools/verify_torchsharp.py --group safe_attention --group attention --group multihead_attention`。覆盖 18 种宽度、负无穷前缀及尾块、唯一有效值为最小有限数、NaN、正无穷、输出哨兵和读次数。`tests/gpu/TorchTransformerLayers.csxx` 另检查有遮罩与无掩码两条推理路径的下载计数。真机再用 Nsight Systems 和 msprof 检查 DMA 记录及极值指数行为。

## P0.66 保留重载歧义，同时指出发生冲突的实参和参数名

下面是从 [TorchSharp 的范围工厂](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Factories/Tensor.Factories.cs)缩减的复现。这里最后两个默认参数决定了绑定结果，不能在缩减时删除。

```csharp
R.Range(0,1,0);
enum Kind { Byte, Long }
class S { public static implicit operator S(int value) => new S(); }
class R {
    public static void Range(S a,S b,Kind? dtype=null,string device=null,bool grad=false) {}
    public static void Range(S a,S b,S step,Kind? dtype=null,string device=null,bool grad=false) {}
}
```

Roslyn 5.9、C# 14 诊断 `CS0121`。常量零既可转成 `Kind?`，也可经隐式运算符转成 `S`，两个候选都使用默认参数。去掉两条声明末尾的 `device` 和 `grad` 后，第一条刚好用完形参，反而有唯一结果。这里不应修改 `prefers`、`better` 或给库方法加优先级。实际写法为 `arange(0,1,step:0)`（运行时应拒绝零步长）和 `arange(0,1,dtype:0)`（Byte 类型）。

分支在 `src/sema/overloads.rs::resolve_generic_call_ordered` 的 `CSXX2008` 分支调用 `ambiguity_hint`。它直接读两份 `Applicable.order`，按实参出现次序比较 `formal`，用 `overrides` 还原可见签名后取 `effective_param_name`。两侧形参名必须不同。改用其中一侧的名字后，如果另一侧找不到该名字，或原位置的必填形参会空缺，就能排除另一侧。对两个方向都要检查，避免误导互换可选参数名的重载。已命名参数、展开的 `params` 和扩展方法隐藏的接收者不参与。提示列出第几个实参，起点为 1。该路径不重绑实参、不重跑泛型推断。回归命令为 `cargo test --test overloads -- ambiguous_`。

## P0.67 把共享偏置行作为独立的 Tile 输入布局

[tile-rs 的循环单元和投影示例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)中，同一组参数跨 batch 重用。原来的 `TileLoadGroup` 每行都前进 `G * W`，不能把只有 `G * W` 个数的偏置直接传进去。最小例见 `examples/GpuGroupedTiles/Kernels.csxx::RowBlend`。

```csharp
float x = TileLoad(matrix);
float gain = TileLoadRow(gains,width);
float first = TileLoadGroupRow(bias,width,3,0);
float last = TileLoadGroupRow(bias,width,3,2);
TileStore(output,(x+first)*gain+last,count);
```

1. `src/gpu/check.rs` 加两个签名。`effects.rs` 标记第一个形参只读。`tile.rs::Builder` 复用 `set_width` 和常量分组校验，无组时视作 `G=1,g=0`。把 `LoadRow(arg,Group)` 作为独立值编号，避免与正常按行推进的 `LoadGroup` 合并。
2. `MapPlan::layouts` 的元素为 `(arg,BufferLayout{groups,broadcast})`。同一形参只能对应一种布局。对普通输入及所有写入检查 `count<=INT_MAX/G`，对共享行检查 `width<=INT_MAX/G`。两个上限必须分开。举例，`width=256,count=1<<30` 的普通矩阵和三个偏置行在索引上是合法的，不能用 `3*count` 拒绝。
3. `tile/codegen.rs` 提交入口先处理负数与空提交，再验证整行、4 字节对齐、地址回绕及逐对重叠。普通输入和输出同址可做原地更新。任何可写区间与共享行相交都要拒绝，因为第二个线程块可能尚未读取偏置。紧贴在偏置末尾的缓冲区必须通过。
4. CPU、CUDA 和 SIMT 先求 `row=i/width`、`col=i-row*width`。偏置物理下标为 `g*width+col`。AIV 沿用每行独立分块的 `col` 和 `valid`，`SetGlobalBuffer` 只声明实际的 `G*width`，每段用 `DataCopyPad` 搬入。`tile/mlir.rs` 将空提交的共享行长度置零，除数临时置一，复用同组偏移量。MLIR 用 `arith.remui` 得到列号，按物理长度验证 memref。
5. `tests/gpu.rs` 的 `grouped_tile_` 用例覆盖五种目标、11 个编译期反例和 10 个提交期反例。`tools/verify_gpu_mlir.py::verify_row_blend` 和 `tools/verify_gpu_rows.py --grouped-only` 把 gains、bias、matrix 紧邻放在一个数组里，在长度 0、1、31、65、1025、2051、8197 等场景逐项核对原地结果、只读内容和哨兵。

## P0.68 短矩阵按列直接归约，消除偏置反向的转置

**定位方法。** 用 `csxx gpu run ... --backend cpu --release --trace-launches` 跑 `tests/gpu/TorchRecurrent.csxx` 的 FP32 案例。原来的 `SumTo` 对 `[B,G*H]` 执行 `sum(0)`，`Device.csxx::Rows` 把第 0 轴移到最后，再做 `Gather32 → RowSum`。两个偏置各触发一次。输入宽 17、隐藏宽 65、B=3 时，GRU 反向有 20 次提交及 7 次打包，LSTM 反向有 27 次提交及 8 次打包。

**可移植的实现。**

1. 在 `src/gpu/check.rs` 增加 `TileColumnSum(x,y,columns,rows)` 和 `TileColumnMean`。复用 `rows.rs::RowPlan` 的参数顺序，第三个参数总是输出个数，第四个总是每个输出要读取的数量。物理矩阵的行列和旧 `TileRowSum` 对调。非空时输入长度须为二者之积，输出长度为 columns。乘法溢出、原地归约、部分重叠均须在派发前拒绝。
2. CPU 与两种 SIMT 路径让每个线程负责一列。`col=blockIdx.x*blockDim.x+threadIdx.x`，按网格总线程数递增。读 `x[int64(row)*columns+col]`。相邻线程连续读，没有 shuffle 和跨 warp 通信。`rows/mlir.rs` 外层循环遍历列，内层 `scf.for iter_args` 累加，mean 只在循环外除一次。
3. `rows/vector.rs::column_vector` 将每个 AIV 负责的列分段向上对齐到 8 个 float，每段最多 1024 个，末段按实际长度搬运。输入和累加各占 4096 字节。累加区清零，每次 `DataCopyPad → Add` 后复用输入区，最后可选 `Muls` 再写回。每个 AIV 独占输出列，避免原子加。短列避免多开空块。
4. `libraries/TorchSharp/Device.csxx` 只在连续输入、`stride==numel/width`、`width<=64` 且目标为 sum/mean 时使用。这里 width 是被归约的维度。64 是当前控制线性累加误差及串行深度的策略，后续在真机按 dtype 和列数校准。长矩阵继续走树形归约。空张量在上层处理。`Reverse.csxx` 里 LSTM 两个偏置的梯度共享归约，叶节点累积时各自 clone。GRU 的候选偏置有不同的导数。
5. `tools/verify_gpu_mlir.py::verify_columns` 和 `tools/verify_gpu_rows.py --grouped-only` 测 14 种形状及特殊值。`tools/verify_torchsharp.py --group column_reductions --group recurrent_higher` 检查 64/65 分界、前导单例、低精度、空值和二阶导。上述案例下 GRU 反向变为 18 次提交及 5 次打包，LSTM 为 24 次及 6 次。计数由 CPU 执行器记录，实际带宽和延迟请在设备侧单独采样。

## P0.69 设备代码允许对局部值取址，追踪地址空间和别名写入

**触发样例。** CUDA 的 `uint matched = __match_all_sync(mask, key, &pred);` 需要一个线程私有的 `int` 输出。另一个最小用例是 `int flag = 0; Set(&flag); if (flag != 0) __syncthreads();`，其中 `Set(int* p)` 执行 `*p = threadIdx.x;`。第二例必须在编译时拒绝，否则部分线程无法到达屏障。

1. `src/sema.rs` 已经把 `&local` 绑定成 `ExprKind::Address(slot)`，`sema/pointers.rs` 对返回局部地址和越作用域赋值报 CSXX2015。沿用这条路径。`src/gpu/emit/body.rs::expr` 输出 `(&v{slot})`，保留原本的栈槽。若先拷贝到表达式临时值再取址，写回会丢失。设备端目前拒绝指针的指针，字段/数组的 `Borrow` 另行处理。
2. `gpu/check.rs` 的私有存储检测同时识别 `Address` 和 `StackBytes`，没有 `stackalloc` 也要启动 `gpu/spaces.rs`。`space(Address) = Private`。当 `int* a = data; a = &flag;` 混合 GM 与局部指针时，AIV 保留冲突诊断。由参数推导的模板可以分别实例化，禁止将局部指针强转为 `volatile __gm__ int*`。
3. `gpu/effects.rs::Flow::visit` 把非指针局部值的槽号用作私有来源。沿着赋值、帮助函数返回别名、循环回边反向传播读写位。`Set(&flag)` 不会把所有输入数组都标为读写。`gpu/uniform.rs::expr` 将可被间接写入的槽及取址表达式标成可能随 lane 变化，循环和间接调用的既有不动点计算负责传播。即使初始值固定，别名写入后也不能放心地用它控制屏障。
4. 在 `Flow::solve` 里将非指针槽的写位提取成 `Summary.indirect_writes`，清除这些槽的访问位，再按形参数量截断。按值传入的标量即使在函数内被取址也不能算宿主缓冲区。未知 HIR 保守标记。先让 `blocks::collect` 删掉声明标记，再跑一次 `effects::infer`。结果供只读全局检查、块内访问检查、收敛检查和启动 ABI 共用。回归同时覆盖 `Read(&flag)` 不改变原值和通过返回别名的 `Alias` 写入。下一步可在调用点专门化只读形参，进一步证明 `if (Read(&flag) == 0)` 本身也是一致的。
5. `cargo test --test gpu -- private_arrays aiv_address address_taken_locals` 覆盖 `examples/GpuScratch` 的指针别名读写、AIV C++ 模型、不含数组的私有地址和间接写入后分歧屏障。`tools/verify_gpu_ptx.py` 同时检查设备 PTX 和主机启动器。

## P0.70 Warp 匹配、整数归约与掩码传播

**参考语义。** [CUDA 12.6 匹配](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#warp-match-functions)和[整数归约](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#warp-reduce-functions)确定参数和返回类型。[PTX match](https://docs.nvidia.com/cuda/archive/12.6.0/parallel-thread-execution/index.html#parallel-synchronization-and-communication-instructions-match-sync)只比较掩码中尚未退出的通道。昇腾 950 的 [asc_reduce_add](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/ascendcopapi/docs/en/api/SIMT-API/Warp_functions/Warp_reduce_functions/asc_reduce_add.md)、[asc_reduce_min](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/ascendcopapi/docs/en/api/SIMT-API/Warp_functions/Warp_reduce_functions/asc_reduce_min.md)、[asc_reduce_max](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/910/API/ascendcopapi/docs/en/api/SIMT-API/Warp_functions/Warp_reduce_functions/asc_reduce_max.md)对活跃通道归约，接口没有显式的 CUDA 成员掩码。

```csharp
uint mask = __activemask();
uint peers = __match_any_sync(mask, key);
int equal = 0;
uint unanimous = __match_all_sync(mask, key, &equal);
int sum = __reduce_add_sync(mask, value);
```

1. `src/gpu/warp.rs::declare` 在绑定后区分匹配的 6 种类型和归约的 9 个签名。`int/uint/long/ulong/float/double` 逐位匹配，`-0.0f` 与 `+0.0f` 属于两组，相同 NaN 位型属于同一组。`double` 沿用后端的 FP64 能力检查。加法按模 2³² 回绕，最值按有无符号分别比较，位运算仅声明 `uint`。`gpu/effects.rs::intrinsic` 把 match-all 的参数 2 标为纯写，走 P0.69 的局部地址分析。
2. `src/gpu/check.rs::check_calls` 将 `warp_match_reduce` 自叶子传到调用者。仅使用投票/交换的设备模块不用解析新的 SDK 符号。`warp/masks.rs::Masks::infer` 给每个设备函数的返回值和局部槽分配结点。每条赋值、实参到形参、return 到返回槽都增加一条定义。全 1 和直接 `__activemask()` 是种子。加载和帮助函数返回建立依赖边。未识别写入、复合赋值、宿主传参和 `indirect_writes` 阻断证明。
3. 将有定义、未阻断且待满足边数为零的结点放入队列。弹出结点后，逐个将使用方计数减一。计数归零且未阻断时继续入队。无种子的环无法自证。时间和附加空间均为 O(槽数 + 边数)。这一步只证明掩码来源。`uniform.rs` 另行保证 950 上的调用点收敛，覆盖短路、提前退出、帮助函数和循环。当前按函数合并全部调用点，若同一 `Id(uint)` 分别接收全掩码和普通整数，两个调用都会失去证明。下一步按实参的已知/未知位图特化，限制每个函数的实例数，超限保留保守版本。
4. `runtime/gpu/warp_device.hpp` 在 SM 70 及以上用 `__match_*_sync`，SM 80 及以上用 `__reduce_*_sync`。旧目标先 `__ballot_sync(mask,1)`，所有参与者共同枚举实际成员。950 直接用活跃集合及原生加/最值。其余归约在完整 warp 做 5 轮 XOR 蝶形，尾部按置位枚举，第一项做初始值，避免从未参与线程读取。match-all 只广播第一项再投票。match-any 按成员广播原始位。每个通道都先完成交换，再分支合并结果。
5. `runtime/gpu/cpu.hpp::Barrier::exchange` 先将请求掩码裁到物理尾部。完整发布后，归约只算一次，匹配按每个接收者的 key 枚举。当前锁内快照写完再唤醒，避免下一轮覆盖本轮输入。操作类型、符号或宽度不一致可导致 719。CPU 的动态 `__activemask()` 仍只支持汇合点。950 拒绝未证明掩码和分歧调用。A2/A3 没有这套 SIMT 路径，使用整块归约或显式数据并行算子。
6. `cargo test --test gpu -- simt_collectives warp_` 覆盖 3D 块、37 线程、稀疏掩码、失配、指针读写与证明反例。`tests/gpu/warp_model.cpp` 用独立循环计算期望值，演练 950 和旧版 NVIDIA 的交换算法。`tools/verify_gpu_ptx.py --arch sm_60/sm_75/sm_80` 分别检查无新指令、仅有匹配、匹配加归约三种组合（每次传一个架构）。这两种检查都不能替代在目标卡执行 `examples/GpuCollectives`。

## P0.71 迭代器中对局部对象调用方法

**最小复现。** 在返回 `IEnumerator<int>` 的方法里写 `var local = Make(); int count = local.Count(); for (int i=0; i<count; i++) yield return local.Read(i);`。其中 `Make()` 返回带 `Count()` 和 `Read(int)` 的普通类。原始错误是 `CSXX2008 unknown method 'local.Count'`。将 `var` 换成显式类型或去掉外层类的泛型均无效。

1. `src/functional/expressions.rs::call` 同时处理 `E::Call("local.Count", args)` 和 `E::Invoke(receiver, "Count", args)`。解析器允许第一种紧凑形式。旧逻辑仅在闭包、投影或少数特殊调用时还原接收对象，后续的 `MoveNext` 改写只会遍历第一种形式的参数，无法发现藏在名字里的局部变量。
2. 在 `call_parts` 分离路径后，先调用 `self.variable(first, &at)` 完成词法查找。只有首段确实绑定到值且 `self.in_iterator` 成立，才沿用现有路径构造 `E::Invoke` 或 `E::GenericInvoke`。多级成员按顺序构造 `E::Member`，保留方法类型实参。类型路径如 `Math.Abs` 继续按静态调用解析。不要在字符串上直接替换同名标识符。
3. `src/functional/iterators.rs::rewrite_expr` 把接收对象提升到状态机字段。重写 `E::Name` 和 `E::This` 时只替换 `kind`。如果覆盖整个 `Expr`，`local.Read(second:other,first:i)` 会丢失标签，既可能静默改变参数顺序，又可能选错重载。
4. `cargo test --test phase3_async_generators` 验证普通调用、显式泛型、从参数取字段后调用、逆序命名参数、跨挂起点状态和静态对照。`TensorAccessor<T>.GetEnumerator` 使用这一修复，按逻辑下标访问步长布局，避免每个元素都创建一份 `params long[]`。

## P0.72 枚举器静态释放契约与跨 yield 的清理

**触发场景。** `var it = t.data<float>().GetEnumerator(); it.MoveNext(); it.Dispose();` 在方法绑定时曾报 `CSXX2008`。生成的迭代器类已有 `Dispose` 实现，静态类型 `IEnumerator<T>` 缺少继承边。只改接口声明还会留下悬挂的内部枚举器。

1. `stdlib/Linq.csxx` 的 `IEnumerator<out T> : IDisposable` 与 `src/stdlib.rs` 的 LINQ 依赖同步更新。数组和区间枚举器无需释放资源。组合算子将关闭动作转发给已经获取的输入。先置 `closed`，再调外部代码，防止二次释放。`Zip` 和 `SelectMany` 在 `finally` 中关闭先取得的外层输入。`Concat` 切换源、`SelectMany` 切换内部迭代时先释放旧游标。`Any`、`First` 等手工取枚举器的终端操作使用 `using`，包括短路返回路径。
2. `src/sema/aggregates.rs` 普通 `foreach` 检查 `contracts.accepts(IDisposable, iter_ty)`。若静态继承关系成立，只生成空值判断及调用，无需枚举整个程序的具体类型。模式枚举器没有静态保证时仍保留动态判断。值类型枚举器复用可写槽，避免在副本上调用 `MoveNext` 或 `Dispose`。
3. `src/functional/iterators.rs::SyncStateCompiler` 为含挂起点的 `foreach` 注册与用户 `try/finally` 相同的清理区。`GetEnumerator` 成功后才置标志，`continue` 保留资源，`break` 跳到统一出口。`yield return` 只保存状态。`yield break`、耗尽、抛错和外部 `Dispose` 都从内到外清理。执行清理前清除标志。若内层释放抛错，嵌套的 `finally` 仍执行外层释放。带清理区的 `MoveNext` 在异常时自行展开并重新抛出，即使调用者没有使用 `foreach` 也生效。
4. `tests/phase3_async_generators.rs::suspended_foreach_and_linq_dispose_exactly_once_on_all_exits` 以 2、1 表示内层和外层，检查跨挂起点的自然结束、break、yield break、异常和重复 Dispose。提前释放的轨迹必须是 21，两次完整内层循环为 221。额外覆盖过滤、投影、Any、First、SelectMany、Concat、Zip。

## P0.73 TensorAccessor<T> 的数组基类、任意秩与装箱

**已验证的接口边界。** `libraries/TorchSharp/TensorData.csxx` 和 `TensorAccessor.csxx` 完成了 `data<T>()`、单下标逻辑索引、多坐标索引、Span 与数组复制、枚举、比较及释放。`tests/gpu/TorchData.csxx` 验证 CPU 视图共享，设备存储只下载一次且写入不回传。`src/sema.rs::array_pattern` 为兼容 CLR 允许 `byte[]` 与 `sbyte[]` 等对向匹配，所以必须先用元素级 `default(T) is byte` 核对 dtype。即使张量为空也要核对。

**仍需编译器作者处理的三件事，按依赖顺序排列。** 可用 `tools/probe_gpu_compiler.py` 的 `array_reference`、`array_rank_three`、`boxed_equals` 独立复现。上游 [TensorAccessor<T>](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Utils/TensorAccessor.cs) 在秩 0 时返回长度 1 的向量，其他情况下保留所有维度。

1. **擦除数组引用的静态元素类型。** `Array a = new float[2,3];` 目前报 CSXX2017。`stdlib/ArrayOps.csxx` 仅提供静态 API。建议在 `src/ast.rs` 增加引用类型 `ArrayBase`，解析 `System.Array` 时按类型位置与静态接收者分别绑定。`src/sema/interfaces.rs::convert` 允许向量和矩阵到它的隐式引用转换，重载优先级低于精确匹配。`src/sema/aggregates.rs` 复用 Length、Rank 和 GetLength，`src/llvm.rs` 传原始引用并加入 GC 根。不要将其直接当成普通堆类读取字段。`runtime/csxx.c` 的 `Array` 布局含 `Object` 头、长度、stride、GC 布局和秩，但 stride 和布局不足以区分 int 与 float。给创建点附加稳定元素类型标识，反向转换逐项核对秩与类型，失败抛 `InvalidCastException`，null 原样通过。验收 `float[,] x = (float[,])a;` 必须与原矩阵共享写入，`(int[,])a` 必须失败。
2. **提升矩形数组秩。** `new float[2,0,4]` 目前报 CSXX1002。`src/parser/aggregates.rs` 的 `NewMatrix`、`src/ast.rs` 的 `Matrix` 和 `src/hir.rs` 的 `Matrix(rows,cols,values)` 目前固定两轴。可增设 `Rect(element, rank)`、`NewRect(lengths, values)` 和 `RectIndex(array, coordinates)`，保留现有 1、2 维热路径。`runtime/csxx.c::csxx_matrix` 的后继分配器先验证**每一轴**非负，再算带溢出检查的积，零元素也保留全部轴长。高秩元数据必须随对象移动和释放，不能在外部保存无根托管指针。同步审计 `csxx_dimension`、数组池、worker 代理、GC 扫描、跨模块 ABI 版本和缓存。多下标从左到右只计算一次，逐轴校验后用 `linear = linear*extent[d]+index[d]`，不要只查最终线性地址。用 `[2,0,4]`、`[2,3,4]`、零秩标量转向量、转置矩阵和越界坐标 `[0,3]` 回归。
3. **对象签名。** `object o = new Box();` 目前报 CSXX1002，`System.Object` 报 CSXX2003。先实现引用到根类的恒等转换和虚表中 `Equals(object)`、`GetHashCode()` 槽，随后按 P0.59 补值类型盒子与精确拆箱。`TensorAccessor<T>` 当前提供强类型 `Equals` 和按逻辑顺序的内容哈希。验收时用同值不同步长、异构元素类型、null 及已释放句柄，确保装箱没有重新暴露已失效的存储。实现 `ToNDArray` 时输出独立副本，按张量逻辑顺序写入保留秩的矩形数组。

## P0.74 A2/A3 对同一份 CSharpX 执行 warp 和整块协作

**已实现，待 CANN 真机验收。** 本节更新 P0.70 最后的 A2/A3 限制。参考 [tile-rs 的分块和工作区复用](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)、[CUDA 12.6 线程同步](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#synchronization-functions)以及 [Ascend C 本地张量物理地址接口](https://www.hiascend.com/doc_center/source/zh/CANNCommunityEdition/910beta1/API/ascendcopapi/atlasascendc_api_07_00025.html)。这里的软件分阶段执行由本仓库实现。A2/A3 依旧只派发一个物理 AIV，适合验证语义。吞吐敏感的矩阵、点运算和整行归约继续走 tile 路径。

1. `src/gpu/check.rs::check_calls` 自叶子向上传递 `warp/block/shared`。仅有 warp 的入口每次运行 `min(32, threads-first)` 个逻辑线程。出现块同步、投票或共享数组时为整块保留状态。`src/gpu/uniform.rs` 遇到分歧、早退、循环回边和短路求值时拒绝不收敛的调用。950 仍要求全掩码或者已证明的活跃掩码。AIV 在同一个调用点能处理互斥的奇偶掩码。
2. `src/gpu/emit/body/wave.rs` 递归拆分表达式。按原顺序保存左值地址、复合赋值的旧值、实参和可能被后续调用改写的左操作数。先跑完所有活跃线程的参数，再交换，最后写回。`p[j++] += __reduce_add_sync(mask, p[i]++)` 中两次自增各发生一次。`__match_all_sync` 的谓词指针可以指向 UB 局部值或 GM。辅助函数带协作指令时接收各形参的独立副本和结果槽，普通方法仍走标量 ABI。
3. `src/gpu/effects.rs::Flow` 只给被赋值、取址或经结构体字段修改的入口参数分配逐线程副本。`p[i]=v` 会写缓冲区，变量 `p` 仍能用统一值。`p+=i` 改指针本身，必须按线程单独保存。`GpuReduction.Sum` 的 1024 线程资源从 41088 降到 20608 字节，`GpuCollectives.Vote` 从 63488 降到 55296 字节。数字来自计划，不推断耗时。
4. `src/gpu/emit.rs::Frame::new` 令 `P` 为每个线程的局部空间加单条语句及其嵌套调用的峰值，`S` 为对齐到 32 的共享数组字节数，`M` 为数学工作区。整块可容纳 `min(32, floor((65536-S-M)/(32*P)))` 组，`P=0` 时按 32 组处理。纯 warp 只需一组，可反复用到 1024 个逻辑线程。生成的 `gpu_launch_*` 先校验三维尺寸再检查线程上限，超限返回 9。`gpu plan` 的 `launch_abi.<entry>.aiv_frame` 可直接读取预算。
5. `runtime/gpu/aiv_warp.hpp` 用 `T __ubuf__*` 区分状态槽与 GM 指针。每个有效掩码只做一次归约，match-any 每个不同位型做一次。浮点匹配使用逐位转换以保留 NaN 和负零。掩码按本组剩余线程数截断，位移量保持在 0 到 31 内。整数加法先按无符号回绕。
6. 运行 `cargo test --locked --offline --test gpu -- aiv_collective unsafe_block simt_collectives warp_ reduce_non_multiple`。`tests/gpu/aiv_collectives.cpp` 用独立期望覆盖满块、尾部、1/33/37/45/63/128 线程、嵌套调用、地址空间、原始浮点位和 1003 个元素求和。再对 `examples/GpuCollectives` 和 `examples/GpuReduction` 分别执行 `csxx gpu run <目录> --backend ascend-a2 --release`，A3 使用 `ascend-a3`。应分别打印 `SIMT collectives passed` 和 `Sum: 503506`。Clang 模型不验证毕昇特定地址空间规则、栈、实际 UB 或设备时序。

**适合继续写的编译器优化。** 先给 `Wave::flush` 产生的阶段编号，记录每个 `cN` 的定义与最后使用。对循环回边做逆向活跃性不动点。取址、跨回边、被指针访问的槽延长到最后一次可能访问。仅在同一阶段出现的标量改用栈内局部。跨阶段的槽按区间复用同样大小和对齐的 UB 空间。保留旧布局作差分基准。验收用 `Mixed` 内核比较前后能容纳的线程数，逐项检查别名写回、条件分支和循环末次迭代。要支持条件表达式内的协作调用，先把 `?:`、`&&` 和 `||` 拆成受控基本块，在汇合点写同一结果槽。只有控制流分析证明参与集合不变时才能移动操作。

**验证时抓到的地址空间错误。** 用 `struct Nested { public Unit u; public bool valid; }` 作为入参，改 `d.u.n` 后传入含投票的帮助函数并返回整个结构体。Clang 拒绝 `c1[li] = v1`，因为 C++ 合成赋值运算符的 `this` 限定在普通地址空间。修复在 `records.rs::ub_accessors` 按依赖顺序对每种记录生成 `csxx_ub_read` 和 `csxx_ub_write`，递归到数值字段。读取单个字段仍直接取址，避免读出其他尚未赋值的字段。`wave.rs::read/write` 在实参、结果、局部初值和赋值表达式上共用该转换，写函数返回右值以保留赋值表达式语义。`tests/gpu/aiv_collectives.cpp` 用 Clang 的地址空间 1 和 2 分别模拟 GM、UB。删除两处属性会让错误实现也通过，不能用空宏代替。

## P0.75 乘加融合与 FP32 幂运算

**已实现。** 对照 [CUDA 12.6 powf](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-math-api/cuda_math_api/group__CUDA__MATH__SINGLE.html) 的特殊值语义。`src/gpu/emit.rs::aiv_math` 将 `powf` 交给 `runtime/gpu/aiv_math.hpp::csxx_aiv_powf`。A2/A3 用与 Exp 共用的 64 字节缓冲，不要求双精度指令。

- 先判断 1 的任意次幂、零次幂，再分流 NaN、无穷、负零和负数非整数次幂。只有绝对值小于 2²⁴ 的整数指数才可能是奇数。先检查范围再转 int。
- 规范化底数 `x = m × 2^e`，使 m 接近 1。令 `z=(m-1)/(m+1)`，对 z 使用反双曲正切展开保留到 13 次项。分别保留除法、对数与乘以指数的低位。将最后的指数缩减到接近 0 的区间再调用 AscendC Exp。输出重新组合指数和尾数，包括非正规数的最近偶数舍入。
- **编译器可直接复现的陷阱。** `p=z*d` 紧跟 `num-p` 和一项乘积残差。若只把后一个减法和原乘法融合，残差被计入两次。固定种子 287 的 Clang 模型里，最差误差从 80 ULP 降到 2 ULP 以内。当前用 `csxx_pow::rounded` 在两个需要截断的乘积处强制保留 FP32 中间值。
- **后续优化位置。** 若向 Tile IR 增加高精度算子，给乘法结点保留收缩策略。普通乘加、明确的 `fmaf` 和必须独立舍入的乘法应有不同的 CSE 键。只允许第一类按配置融合。第二类用目标 FMA 或严格等效实现。第三类在 LLVM 不带 `contract` 或 `fast`，生成 C++ 时局部抑制 contraction。不能给整个函数无条件打开快速数学，零符号和 NaN 路径可观察。
- `cargo test --test gpu -- aiv_math_propagates` 同时以 `-ffp-contract=off` 和 `fast` 编译模型，每种模式检查 240 万组幂。有限非零参照允许 5 ULP，NaN 核对类别，零和无穷核对符号。本机模型中的 Exp 用标准数学函数。仍需把相同输入送到设备，单独测毕昇优化和 AscendC Exp 的误差。

## P0.76　可求导视图的原地更新

**本分支已实现。** [ViewUpdates.csxx](../libraries/TorchSharp/ViewUpdates.csxx) 与 [Arithmetic.csxx](../libraries/TorchSharp/Arithmetic.csxx) 对 `x.clone().t().addcmul_(a,b,value)` 这类更新保留基张量、既有兄弟视图及新消费者的梯度。叶张量及其视图、广播重叠写入、部分重叠的另一操作数和依赖目标的另一计算图仍拒绝。`no_grad` 有独立的原地写路径。

1. 沿 `View/Permute/Slice/Diagonal/Expand` 的共享存储边找基张量。复制旧值和既有梯度边，防止写回后的图指回自身。按逻辑坐标生成源偏移。对齐且连续的尾轴合并成一块，未对齐的偏移不能向下取整。
2. 在旧基张量快照上创建 `Take` 边，原地运算转为对快照的可求导运算。先通过原视图写回一次，再对基张量记录 `IndexCopy` 的两个输入，避免再次执行写回。反向中未修改区域沿旧基张量传递，修改区域经 `GatherBlocks` 传给新结果。多个兄弟视图的贡献累加一次。
3. 若 `pow_` 的张量指数需要梯度，计算结果会被保存。写回后继续跟踪用户可见存储的版本，再次修改时反向报错。只校验临时结果的版本会漏掉该错误。
4. 用 `tools/verify_torchsharp.py --group tracked_view_updates --group view_update_higher` 对照 FP32 和 FP64 的原值、别名、空切片、非单位步长、跨轴组合及二阶梯度。`tests/gpu/TorchViewUpdates.csxx` 覆盖拒绝路径。

**进一步优化。** 目前拷贝整个基张量，非连续更新还可能需要逐元素偏移表。建议给设备 IR 提供以 `baseOffset, sizes[], strides[]` 描述的仿射 gather 和 scatter。先证明布局无内部重叠，再将单位连续尾轴合并成块。对仅依赖形状的旧梯度节点保留图快照，按需复制会被原地覆盖的旧输入。不能跳过存储版本检查。用修改 4096 行中 1 行的用例测旧值暂存字节数和传输次数，并对照这里的二阶梯度。

## P0.77　整数内建函数与打包点积

[integer.rs](../src/gpu/integer.rs) 集中声明 32 条整数标量重载、4 条 FP32 位转换和 5 条 FP64 位转换。重载名包含返回类型，`__dp4a(int,int,int)` 与 `__dp4a(uint,uint,uint)` 必须分别绑定。四个后端共享前端声明。`emit/body.rs` 在 AIV 的通用拒绝分支前识别 `gpu_int_`，不分配同步槽或数学工作区。在参数表达式包含自增、原子或函数调用时，依然走已有的单次求值和顺序化路径。

- NVIDIA 直接调用同名内建。对打包点积在 SM 6.1 起使用 PTX `dp4a` 和 `dp2a.lo/hi`，早期架构使用定宽拆包。`__fns` 的 base 也在搜索范围内，偏移为 0 时只检查 base 位。参考 [PTX 的整数指令](https://docs.nvidia.com/cuda/archive/12.6.0/parallel-thread-execution/index.html#integer-arithmetic-instructions-fns)。
- [integer.hpp](../runtime/gpu/integer.hpp) 把每个乘积控制在有符号 32 位内，累加转成无符号模运算。`__umul64hi` 将两项交叉乘积分开求进位，避免用 64 位保存 65 位中间值。`__mul64hi` 根据两个输入的符号从无符号高位中扣除校正项。`__funnelshift_lc/rc` 对 0 和 32 单独分支，不能在 C++ 里移动整个位宽。
- [integer_ops.cpp](../tests/gpu/integer_ops.cpp) 用 128 位参考乘法和逐字节参考索引验证，另用对照向量检查高低字拼接和非数位型。65,537 组输入，34 个输出槽，末块不足 63 线程。主机模型覆盖 CPU、SIMT 和 A2/A3 设备函数。`tools/verify_gpu_ptx.py` 核对两类移位、32/64 位高乘法、位计数和六条有符号与无符号点积。仍需在目标 SDK 组装并实机运行。

## P0.78　纯标量辅助函数内联

同一份 [TileHelpers.csxx](../tests/gpu/TileHelpers.csxx) 中，`Fused` 内联 `Mix → Shift → Square`，普通标量内核 `Scalar` 仍可调用 `Shift` 和 `Square`。TorchSharp 的 `LerpValue` 在连续、末轴广播和普通广播路径共用同一个公式。

1. 在 [Builder::value](../src/gpu/tile.rs) 处理已绑定的 `E::Call`。在调用者上下文从左到右计算实参，将 `(函数编号, Vec<Value>)` 作为缓存键。即使参数未使用，也必须检查实参的效果。缓存限于同一入口中的一次建图。
2. [Expansion](../src/gpu/tile/helpers.rs) 替换当前函数、局部槽映射和源码行号，退出时恢复。内联与调用者共用同一张有向无环图，只放行 `float` 临时量、不可修改的 `float` 形参和最终单次返回。指针、线程索引、屏障、原子、控制流和隐藏的加载均应报错。深度上限 24，辅助函数累计遍历上限 4096，计算图最多 512 个节点。
3. 从非 Tile 入口和其余标量函数反向遍历已检查的调用顺序，保留标量调用链。仅在 Tile 内使用的辅助函数无需生成独立设备代码或 AIV 数学工作区。普通内核中的 `TileRelu` 用临时变量保证单次求值。
4. 用 `cargo test --test gpu -- tile_helpers` 和 `csxx gpu plan tests/gpu/TileHelpers.csxx --backend ascend-a3` 验收。`inline_calls` 记录实际遍历的调用，包含缓存命中。`Mix` 一次、`Shift` 两次、`Square` 一次，图共 10 节点，只有一次加载和一次乘法。五种目标的 MLIR 相同。CPU 生成代码以 1、31、33、255、257、1025 元素和两组偏置运行，校验结果和尾部哨兵。

将 `Lerp` 与 `LerpRow` 的公式提取后，比较 `TorchMatmul` 的 A3 计划，忽略行号和新增的内联计数，183 个 Tile 计划保持一致。两个插值入口各 13 个节点，暂存区各 32,896 字节。该比较不测实际设备性能。

## P0.79　矩阵转置与批偏移

[矩阵计划](../src/gpu/tile/matrix.rs) 保留逻辑维度 M、K、N，另存两个独立的转置位。`TileMatmul` 和 `TileBatchMatmul` 的后缀 `T` 表示仅转置右侧，`LeftT` 仅左侧，`BothT` 两侧。四种布局分别支持 Float32、Float16 和 BFloat16。输入左、右、输出三者必须同类型。

| 物理输入 | A 的读取下标 | B 的读取下标 | SIMT 共享字节 |
|---|---|---|---:|
| [M,K] 和 [K,N] | `r*K+p` | `p*N+j` | 4096 |
| [M,K] 和 [N,K] | `r*K+p` | `j*K+p` | 4224 |
| [K,M] 和 [K,N] | `p*M+r` | `p*N+j` | 4224 |
| [K,M] 和 [N,K] | `p*M+r` | `j*K+p` | 4352 |

- [Device.csxx](../libraries/TorchSharp/Device.csxx) 先检查末两轴和逻辑行数，交换末两轴后仍须连续，保留偏移和物理存储。普通 2D 权重共享路径可合并 M。左操作数以 [B,K,M] 存储时用 [B,1] 两个批个数。复杂广播保留逐批偏移。填充导致内轴不连续时仍可走打包。
- NVIDIA 和昇腾 SIMT 让相邻线程沿物理 M 读取 A，暂存时转回逻辑顺序，行距 17 个 float。MMA 只改变全局读取和写入共享内存的下标，仍以 FP32 累加。M=1 时左侧两种布局地址相同。A2/A3 用 [AscendMm](../runtime/gpu/AscendMm.csxx) 生成 M×K 的逻辑描述符、[1,M] 步长和 K×M 存储形状。
- [TorchMatrixLayouts.csxx](../tests/gpu/TorchMatrixLayouts.csxx) 先用两次乘法让数据驻留。随后带偏移的两种单矩阵与两种批矩阵各提交一次，CPU 设备跟踪无额外 gather 或主机传输。该检查不涵盖 CANN 内部的临时工作区。
- `verify_gpu_mlir.py` 与 `verify_gpu_rows.py --matrices-only` 检查每种布局及数据类型的 15 组矩阵尺寸和 8 组批形状，含零 K、尾块、共享输入和批广播。`ascend_ffi` 检查描述符、执行及清理。`verify_torchsharp.py --group matmul --group matmul_layouts` 的前向和梯度对照共 129 个张量、6794 个值。主机和 CPU 设备模型相对 PyTorch 2.14 的最大绝对误差均为 2.86×10⁻⁶。SM75 与 SM80 各编译检查 373 个 PTX 入口。供应商运行时和真机时延仍待测。

## P0.80　AIV 临时存储复用

[Wave](../src/gpu/emit/body/wave.rs) 两遍沿同一条 HIR 发射路径处理赋值、实参捕获、同步和条件求值。测量阶段保留旧版槽分配，并记录每个局部槽的访问区间。实际发射用[活跃区间分配器](../src/gpu/emit/body/wave/liveness.rs)决定哪些值留在 UB 中。两遍都在编译期完成。

- 一次遍历内用完的标量可以放在普通 C++ 局部变量中。跨遍历的同类型标量按区间起点排序。仅在前一个区间终点严格早于下一个起点时复用。带同步循环包含回边，整段按同一区间处理。形参副本、取过地址的局部量、指针和结构体不参与复用。
- 一个复合表达式的所有捕获与写回作为一个整体。按活跃区间的最大槽号决定该表达式从哪一段空闲后缀取空间。嵌套函数的峰值加到已使用空间上。给局部值取地址后，即使只通过别名读写也不能覆盖这部分存储。
- 归约的掩码只在专用槽的最后一次写入早于当前表达式时借用。第二实参能修改掩码时必须保存快照。`collect<reduce_*>` 每次读完一个互不相交的组再写回，允许在同类型私有输入上原地写结果。shuffle 可能跨 lane 再读旧输入，不能这样复用。
- `gpu plan` 中 `unoptimized_bytes_per_lane` 含旧版嵌套调用所需的字节，`bytes_per_lane` 是优化后峰值。`unoptimized_max_block_threads` 为 0 表示原分配连 32 个线程都放不下。`lane_sweeps` 统计静态发出的循环条数。共享存储按 32 字节对齐，扣除数学工作区后再计算完整 block 的上限。只需 warp 同步时仍按 32 个线程分组执行。

| 测试内核 | 原每线程字节 | 当前每线程字节 | 原逻辑线程上限 | 当前上限 |
|---|---:|---:|---:|---:|
| Groups | 133 | 96 | 1024 | 1024 |
| Warp | 85 | 76 | 1024 | 1024 |
| Mixed | 80 | 64 | 800 | 1024 |
| Recycle | 49 | 41 | 1024 | 1024 |
| Sum | 20 | 16 | 1024 | 1024 |
| Vote | 54 | 54 | 1024 | 1024 |

运行 `cargo test --test gpu -- aiv_collective`。在 [aiv_collectives.cpp](../tests/gpu/aiv_collectives.cpp) 的 AIV 模型中执行 1024 线程、1023 线程尾块、掩码覆盖、嵌套调用、循环回边、别名和条件写。另以 48 KiB 共享缓冲及 130 个局部整数验证三种结果。仅一个跨屏障时支持 1024 个线程，96 个跨屏障时上限 32，130 个全部跨屏障时编译失败。模型按真实发射的代码校验，不模拟设备指令时延。

## P0.81　张量收缩与矩阵原地更新

[Contractions.csxx](../libraries/TorchSharp/Contractions.csxx) 保留 `tensordot` 的整数、两个轴数组、轴对数组三个入口。整数形式遵循 [PyTorch 的收缩方向](https://docs.pytorch.org/docs/2.14/generated/torch.tensordot.html)，修正[固定上游版本](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.LinearAlgebra.cs#L50-L59)循环条件导致的越界。显式轴按调用顺序配对，先对不匹配的单例轴处理归约。其余维度保持输入顺序。单纯的二维转置可以进入 P0.79 的路径。

- `multi_dot` 先用区间动态规划选择标量乘法次数较少的括号化顺序。端点向量分别在首尾补单例维再恢复。`chain_matmul` 还接受一个输入。三张 [65536,1]、[1,65536]、[65536,1] 张量必须优先计算右侧乘积，否则会超出数组上限。
- `linalg.cross`、`linalg.vecdot`、`vdot`、`kron`、`vander` 和 `linalg.vander` 组合已有的视图、乘法、扫描与归约。仅覆盖现有实数存储。`cross` 在两个操作数上都使用 Tensor。上游 `torch.cross` 和实例方法的第二操作数声明为 Scalar，无法表达第二个三维向量，保留为签名差异。
- [Blas.csxx](../libraries/TorchSharp/Blas.csxx) 的 `addmm_`、`addmv_`、`addr_`、`addbmm_` 和扩展 `baddbmm_` 先求积再更新。加数不能在原地扩展，`beta=0` 不读其旧值参与计算，保留零梯度。沿用视图基张量的历史快照和版本检查。部分重叠写入会拒绝。`addmm` 与 `addmv` 保留旧版可省略的缩放参数。`matmul`、`mm`、`mv` 的右参数统一为 `target`，`bmm` 为 `batch2`。命名参数调用需检查。
- [TorchContractions](../tests/gpu/TorchContractions.csxx) 覆盖返回身份、失败不写入、非方阵、轴对、向量端点和长条矩阵。`verify_torchsharp.py` 的 `products`、`product_updates`、`contractions`、`matmul_layouts` 对照 282 个张量、6637 个值，主机与 CPU 设备路径最大绝对误差均为 4.77×10⁻⁷。

## P0.82　嵌套类型引用外层静态方法组

`Outer.Inner` 内部直接写 `Apply(Square)` 与 `Apply(Outer.Square)` 的调用、委托身份和重载选择应一致。旧版在第一种写法报告 CSXX2005。[namespaces.rs](../src/namespaces.rs) 的 `resolve` 收集各分部声明和可继承的方法名，和仅包含导入可见成员的表分开。`static_value_owner` 先检查参数、局部名称及当前类型，之后逐层查找最近的外层声明。`static_value` 使用 `declaring_type` 恢复泛型实参前缀并构造 `Member(TypeName(...), name)`。这样参数预判和闭包转换接收到同一已限定表达式。方法名不能充当点分接收者的字段，也不会授予外层实例访问权。

[TorchSharp 的 addbmm_](../libraries/TorchSharp/Blas.csxx) 将私有静态方法 `SumProducts` 作为更新回调。在 `Tensor` 内部需要写 `torch.bfloat16` 指定类型常量，`bfloat16` 同时是张量方法名。移植后运行 `cargo test --locked --offline --test functional --test inference --test namespaces --test using_static --test objects` 和 `TorchContractions`。参照程序在 Roslyn 5.9 / .NET 10 与 CSharpX 均输出 `49 17 True 25 102 24 35 46 83 nested`，缺少外层实例的反例分别返回 CS0120 和 CSXX2017。

## P0.83　宽整数数组维度与下标

- `torch.tensordot` 直接使用 `new long[dims]`。按 [C# 语言规范的数组访问和创建](https://learn.microsoft.com/en-us/dotnet/csharp/language-reference/language-specification/expressions#12812-element-access) 处理整数目标。在 [array_operand](../src/sema/aggregates.rs) 优先匹配 int、uint、long、ulong 及其隐式转换。不要给一般赋值或字符串索引引入 long 到 int 的隐式窄化。
- 现有运行时的向量和矩形数组使用 32 位非负长度。先检查负常量长度并报告 CSXX2010。动态 uint 的高位对应不可用负下标。ulong 先用 CheckedNumericCast 检查 64 位有符号地址范围。将 long 结果存到临时槽，按无符号数比较是否超过 int.MaxValue，超出时送入非法值 -1。这样多维下标按顺序只计算一次，普通越界仍由访问点检查，长度溢出抛出 OverflowException，下标越界抛出 IndexOutOfRangeException。
- [正例](../tests/compatibility/match/wide_array.csxx) 在 .NET 10.0.16、CSharpX debug 和 release 输出一致。[单独边界测试](../tests/choices.rs) 保留一处已知差异。在本机 arm64 的 Roslyn 5.9 / .NET 10.0.16 上，矩形数组的 `m[4294967297L,0]` 会访问第 1 行，`m[0,long.MinValue]` 访问第 0 列。按规范对每个维度检查完整数值，CSharpX 拒绝这两次越界写入，避免地址截断。向量无此差异。

## P0.84　泛型列表接口与数组视图

[接口索引器](../tests/compatibility/match/interface_index.csxx)、[集合转换](../tests/compatibility/match/list_interfaces.csxx) 及 [TorchSharp 调用](../tests/gpu/TorchListInputs.csxx) 依次验收。前两个程序分别产生 8 行与 33 行输出，与 Roslyn 5.9 和 .NET 10.0.16 对照。

1. [解析器](../src/parser/declarations.rs) 将类和接口的索引器统一交给 `indexer_signature`。getter 参数为下标，setter 在下标之后追加赋值，访问权限、默认值、params 和 ref 规则共享。保留原来的 `store_accessor` 路径，使复合赋值只捕获一次接收者和索引表达式。
2. [语义检查](../src/sema/indexers.rs) 的 `inherited_member` 从接口的实际基接口集合选择最近的声明，菱形继承只看一次公共祖先。在 [成员访问](../src/sema/aggregates.rs) 读取属性及 [方法绑定](../src/sema/objects.rs) 调用索引器时将接收者转换至声明接口，保留真实对象。当前不同父接口各自声明同名成员且没有共同的最近声明时报告 CSXX2008，尚未合并跨接口的不同参数重载。
3. [标准库](../stdlib/ListInterfaces.csxx) 分开实现 [IList<T>](https://learn.microsoft.com/en-us/dotnet/api/system.collections.generic.ilist-1?view=net-10.0)、ICollection<T> 和两个只读接口。仅当源程序需要这些类型时载入额外分部声明。`List<T>` 直接实现接口，枚举器保存版本号。向量由固定长度的 `ArrayListView<T>` 转发读写、Contains、IndexOf 和 CopyTo，Add、Remove、Insert、RemoveAt 与 Clear 抛出 NotSupportedException。null 保持为 null。数组和视图共享元素，转换后视图本身拥有独立引用身份，尚不支持反向强制转换回数组。
4. [函数参数推断](../src/functional/arguments.rs) 先用原始类型选择重载，再为获选的接口插入数组视图，保留命名参数。`IList<int> items = [1,2]` 产生可增删的 List，`IList<int> items = new int[] {1,2}` 使用定长视图。[类型投影](../src/functional/types.rs) 跟随间接继承，并限制未验证泛型图的展开。可变接口保持元素类型不变，只读接口支持引用类型的协变。
5. `torch.autograd` 的四个名称、六条声明均匹配。`grad` 另保留返回数组的数组重载。`torch.concatenate` 使用上游参数名 `axis`。`DisposeScope.Attach(IEnumerable<IDisposable>)` 返回 IReadOnlyList，应通过 Count 读取个数。`IList<Tensor>` 支持矩阵链、拼接、笛卡尔积、广播、多根反向传播和非零索引。

## P0.85　验证张量输入的重载选择与所有权

1. [构造器生成器](../tools/generate_typed_inputs.py) 为十种实数和布尔类型产生具体重载。在改动模板后运行 `python3 tools/generate_typed_inputs.py --write`，再去掉 `--write` 核对。调用端要区分数组恒等转换、到 `IList<T>` 的接口转换及展开 `params`。如果数组被优先绑定到列表，`as_tensor` 就会失去共享写入语义。`long[]` 版本允许上游命名参数 `dataArray:`。保留 float 的旧式形状调用，测试包含命名参数顺序、标量及空矩阵。
2. [实现](../libraries/TorchSharp/TensorInputs.csxx) 把私有输入句柄交给 `BuildInput`。`tensor` 克隆共享数组，类型变换只需一次拷贝，列表快照和矩阵扁平化的私有数组可直接接管。用 `ReferenceEquals` 判断句柄是否重用。`SetNames`、`requires_grad_` 和 `Place` 任一失败，`finally` 都要回收临时句柄并保持调用方数据可用。`as_tensor(Tensor)` 保留梯度图并允许单独释放别名。
3. [运行测试](../tests/gpu/TorchInputs.csxx) 检查十种 dtype、共享写入、复制、维度、梯度、五种异常和作用域计数。按 [接口清单命令](gpu.md#api-inventory) 生成 JSON，追加 `--owner torch --method tensor --method as_tensor --matched-only`，这次在六个编译配置各验证 107 个声明的 697 种调用形式。`clamp` 和 `clamp_` 省略两个边界时 Roslyn 5.9 给出 CS0121，CSharpX 给出 CSXX2008。调用生成器给定至少一个静态类型已知的边界，保留两组重载。
4. 下一步仍需编译器为 `System.Array` 实现跨元素类型和秩的公共表示，补充三维以上矩形数组的解析、索引和布局。保留 `T[]` 的向量布局与 `IList<T>` 特例，矩形数组不能隐式转为 `IList<T>`。先验收 `Array a = new int[2,0,4];` 的 `Rank`、`Length`、`GetLength(2)` 分别为 3、0、4，再补动态 `tensor(Array)`。含引用的 `ReadOnlySpan<Tensor>` 要跟踪根、切片和存活期，不能通过裸地址绕过 GC。

## P0.86　预热 Ascend 默认上下文和调用线程隔离

[运行时](../runtime/gpu/PrimaryContext.csxx) 已在分支实现。可以直接运行 `cargo test --locked --offline --test gpu -- ascend_primary_context ascend_ffi ascend_device_symbols device_cuda_abi`。测试依赖宿主 POSIX 线程和模拟 ACL，仍需用真实 CANN 验证驱动释放的时序。

- [CUDA 12.6 的 cudaInitDevice](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html) 要求保持调用者的当前上下文。CANN 的 [设备引用计数](https://www.hiascend.com/doc_center/source/en/CANNCommunityEdition/900/API/runtimeapi/aclcppdevg_03_0040.html) 需要配对。单纯保存旧设备编号再切回来，会丢失用户显式绑定的不同 Context，还会多取一次设备引用。没有原上下文时也没有可恢复的有效指针。用独立的线程设置设备并读取默认上下文，调用者只有显式选择时才绑定它。
- [测试驱动](../tests/gpu/ascend_primary.c) 用 C11 线程局部变量记录当前设备。测试初始化、获取设备数、选择、上下文读取、绑定、设备重置和引用释放的失败。设备重置先于引用释放。两步分别失败时下次只重试未成功的步骤。`cudaInitDevice` 对已经打开的设备幂等，`cudaInit` 可接管预热引用，之后的每次显式初始化独立计数。
- 编译器若优化反向 FFI，保留 `[UnmanagedCallersOnly] nint(nint)` 的平台调用约定和原生指针返回宽度，线程启动函数不能绑定到调用者的托管闭包槽。`pthread_join` 或备用的 `Interlocked` 完成标记形成发布与获取边界。在此之前不能复用或回收 `PrimarySlot`。同设备串行，不同设备不共享驱动调用期间的锁。
- 实卡上先用两块卡测试。主线程在设备 0 上绑定非默认上下文 A，反复预热设备 1，每次读回原始的 A 指针。第二线程从没有上下文的状态开始预热并检查调用后仍未绑定。再执行显式选择、分配、拷贝、核函数、同步和释放，验证每组初始化引用只释放一次，外部调用者的 A 仍能执行。模拟驱动只证明宿主代码按此顺序调用。

## P0.87　补齐主机反双曲函数

- [Math.Asinh](https://learn.microsoft.com/en-us/dotnet/api/system.math.asinh?view=net-10.0)、[Math.Acosh](https://learn.microsoft.com/en-us/dotnet/api/system.math.acosh?view=net-10.0) 和 [Math.Atanh](https://learn.microsoft.com/en-us/dotnet/api/system.math.atanh?view=net-10.0) 的命名参数是 `d`，`MathF` 的三个对应入口是 `x`。在 [语义绑定](../src/sema/library.rs) 添加 `Math1` 编号 17、18、19，并在 [表达式类型预判](../src/functional/expressions.rs) 返回 double。保留 MathF 包装函数的 float 返回约定。
- [LLVM](../src/llvm/library.rs) 的两套声明都需要 `asinh`、`acosh`、`atanh`。旧通配分支会把新编号当作截断，现已将截断固定为 16，未知编号触发编译器内部错误。沿用宿主 libm 约定及 freestanding 对 libm 的限制。
- [边界程序](../tests/compatibility/match/inverse_hyperbolic.csxx) 与 Roslyn 5.9 / .NET 10.0.16 一致，Debug、Release 各输出 13 行 True。覆盖具名调用、微小数、负零、定义域外、两端无穷值和逆函数复合。回归命令为 `cargo test --locked --offline --test numeric_edges`。

## P0.88　A2/A3 标量内核中的 FP32 数学调用

1. [emit.rs](../src/gpu/emit.rs) 分开登记纯标量和需要向量辅助的符号。[tiling.rs](../src/gpu/tiling.rs) 为 `tanf` 同时登记 Sin 和 Cos，复用同一片高级 API 临时空间。单独使用 `atan2f`、`atanf`、`logbf`、`cbrtf`、`ldexpf` 和 `scalbnf` 不需要 TPipe。
2. [aiv_scalar.hpp](../runtime/gpu/aiv_scalar.hpp) 按二进制位归一化非零有限数。先把缩放参数饱和到 ±300 再与指数求和，避免 INT_MIN 或 INT_MAX 溢出。移入次正规区只做一次就近取偶舍入。立方根先去掉 8 的整数次幂，再在 [1,8) 执行四次 Newton 迭代。`atan2f` 先归约象限，再把角缩到 ±π/8，单独检查两个无穷大及有符号零。
3. [aiv_math.hpp](../runtime/gpu/aiv_math.hpp) 用 `sqrt((1-x)*(1+x))` 和 `atan2f` 计算 asin、acos。反双曲函数使用 log1p 避免小量消失，大输入先改写为 log 和 ln2 的和。sinh、cosh 在 exp(x) 可能提前上溢时先求 exp(x/2)。exp2 的整数指数与剩余部分分开，复用次正规舍入逻辑。
4. [47 个操作的核函数](../tests/gpu/AivMath.csxx) 加上 [宿主模型](../tests/gpu/aiv_math.cpp) 的 175,000 组扩展输入。新增 15 个操作中，logb、ldexp 和 scalbn 按位比较，其余有限非零结果允许至多 5 ULP，同号并单独核对 NaN、无穷和有符号零。分别启用和关闭浮点收缩。实卡还需对照 CANN 的数学原语精度、异常值和非正规数处理。

## P0.89　把 14 个数学函数放进 tile 图

- [入口](../src/gpu/tile.rs) 使用 `Real(Unary, Value)` 表示一元函数，`Atan2(y,x)` 保留两个有序操作数。`operands()` 参与公共子表达式消除和活跃区间统计。CPU、CUDA 和 950 用 FP32 入口。[MLIR](../src/gpu/tile/mlir.rs) 采用 [Math dialect](https://mlir.llvm.org/docs/Dialects/MathOps/)。LLVM 22 的 math-to-libm 会把 `math.rsqrt` 变成外部 `rsqrtf`，在 MLIR 中直接展开为 `1.0f/sqrtf(x)`，可用标准 libm 链接。
- [A2/A3](../src/gpu/tile/real.rs) 在分配槽之前展开所有向量算子。atan2 保留两个参数的有符号零，两个无穷大先归约成斜率 1。acosh 对 x < 1 先构造非法根号，避免极大负数在平方时溢出后产生假阳性。exp2 将 x 限制在 [-150,128]，用整数幂的二进制拆分及两个相同缩放因子处理上下界。最终乘法之前不产生次正规数。
- 模型发现 `asinh(0x1.f02bc8p-4f)` 与 `atanh(0x1.f53826p-5f)` 原先误差达 8 ULP。log1p 的多项式区间从 1/8 扩到 1/4，阶数从 8 提高到 12。单独保留 expm1 的较小区间。默认工作区配置下，这 14 个测试图中最大的 atan2 需要 61,568 字节（预算 65,536）。
- `cargo test --locked --offline --test gpu -- tile_real_maps near_zero_tile_math` 会从生成的 Ascend C 提取向量函数，实际执行宿主模型并检查读字节数、尾部哨兵和原地结果。[MLIR 对照](../tools/verify_gpu_mlir.py) 在每个目标的主机降级结果上各比较 14 × 2,638 对输入和两种输出布局，有限非零结果允许最多 5 ULP。这里没有测量卡上耗时。

## P0.90　从 TorchSharp 实数运算到有序的双输入 tile

- 在 [RealMath.csxx](../libraries/TorchSharp/RealMath.csxx) 和 [Kernels.csxx](../libraries/TorchSharp/Kernels.csxx) 新增 18 个一元入口与三个 `atan2` 入口。`Binary` 完成整数提升之后，`TorchDevice.MapRow` 区分 `atan2(y,row)` 和 `atan2(row,x)`。不允许将其当作可交换运算，广播梯度各自归约到原 shape。`signbit` 与有限值分类在 FP32 路径上直接读位模式，`-0` 与 `+0` 必须可区分。
- 继续优化时，在 IR 为浮点节点保留 `nnan`、`ninf`、`nsz` 的独立状态，默认三个都关闭。只有证明输入有限且不观察零的符号时才合并有符号零或折叠倒数。`atan2(-0,-1)` 的符号必须为负，测试允许不同 libm 在 π 附近相差一个 FP32 ULP。对 `sinc` 的自动求导要保留先除再 `where` 的求值顺序，提前把零输入换成 1 会将二阶导数从 NaN 改为 0。
- `UnaryInPlace` 对可追踪非叶使用版本快照并复用 `FinishUpdate`。先写 `x.atan2_(x)` 再反传应拒绝读取被覆盖的第二个操作数。`x.asinh_()`、`acosh_`、`atanh_` 按 PyTorch 2.14 在反向报错。训练可使用非原地接口。优化别名时，先验证输入版本、偏移、步长和写区间，再消除快照。
- 验收用 [TorchReal.csxx](../tests/gpu/TorchReal.csxx) 和 `verify_torchsharp.py` 的 `real_math`、`real_updates`、`real_derivatives`，合计每条路径 438 个张量、1,950 个值。原生和 CPU 模拟设备分别与 PyTorch 2.14 比较，包含转置选列写回、广播反向、二阶导与整数极值。`row_tiles_share_a_plan_and_emit_checked_reductions` 同时检查展开后访存次数不变及基础算子仍在。实机仍需在 NVIDIA 和昇腾上复跑。

## P0.91　重排张量，保留视图和拷贝的差别

- [Movement.csxx](../libraries/TorchSharp/Movement.csxx) 的 `movedim` 先把移动轴放入目标位置，再按原序填充空位。`flip` 根据物理步长选择拷贝顺序，在物理顺序上执行一次反向读取，再恢复逻辑顺序。所需元数据规模只与秩有关。`roll(long[])` 默认第 0 轴，`roll(long)` 和缺省第二参数的 `ReadOnlySpan<long>` 默认展平，这是参照源码的重载差别。
- [DeviceViews.csxx](../libraries/TorchSharp/DeviceViews.csxx) 中的 `ProjectDevice` 已复用 `Gather8/16/32/64`，只有被翻转的非单例轴取负步长。地址先用已验证的视图算出起点，相邻轴必须满足 `outerStep == innerStep * innerExtent` 才能折叠。高秩分段需逐段重新计算起点。编译器不要给这些有符号索引乘加附加无符号不溢出假设。仅在每一个中间坐标的范围都已证明时，才缩窄成 i32。公开视图仍使用非负步长。
- 在设备上，常数重复通过零步长展开再拷贝。向量重复只读回次数，在主机构造块索引。后续可复用前缀和并增加溢出及 `output_size` 检查。用户提供 `output_size` 时可以提前分配，但计数写入前仍须检查目标范围。`verify_torchsharp.py` 的 `movements`、`movement_layouts` 检查 179 个张量、4,886 个值，反向带位置权重，避免常数种子掩盖反转错误。

## P0.92　任意步长、重叠检测、窗口梯度

- [StridedViews.csxx](../libraries/TorchSharp/StridedViews.csxx) 区分物理存储、逻辑元素和窗口。`empty_strided` 在非空时按 `1 + Σ((size[i] - 1) * stride[i])` 分配元素，零元素时跳过乘法。每一步先检查剩余容量。`as_strided` 使用绝对元素偏移，默认值 0，允许访问原视图以外、底层分配以内的元素。负步长、超出 Int32 容量或秩不一致会拒绝。
- 编译器做并行写入时可以复用 `LayoutInjective` 的证明。除去单例轴后按步长升序，若当前步长大于所有更快维度可到达的最大偏移，当前维度的各段就互不重叠。证明失败再检查真实地址，不能简单判定冲突。例如 `size=[3,2], stride=[2,3]` 仍合法，`stride=[1,1]` 存在冲突。不能证明唯一时，不得向索引写入添加 `noalias`。`slice_scatter` 和 `select_scatter` 对重叠输入先生成独立的连续结果。
- 自动求导中，`unfold` 从窗口位置还原输入的逻辑索引。`as_strided` 按物理地址累加，再将同地址的总和均分给输入别名。超出输入视图的值没有对应的反向边。现有 `GatherGradient` 按稳定顺序做块累加并支持再求导。后续融合应尽量用仿射公式替代主机偏移表。保留 `strided_views` 与 `window_insertions` 两组对照，合计每条路径 165 个张量、1,596 个值，另见 [TorchStrided.csxx](../tests/gpu/TorchStrided.csxx) 的分配、设备驻留、别名和越界测试。

## P0.93　数据别名、形状和自动求导版本

- [MetadataUpdates.csxx](../libraries/TorchSharp/MetadataUpdates.csxx) 中 `transpose_`、`squeeze_`、`unsqueeze_` 只替换当前对象的尺寸、步长和名称。兄弟视图保持原布局。可追踪的非叶保存旧描述符供反向读取，避免为改变形状复制数据。`exp`、`relu` 等需要原输出的节点仍拒绝已被原地修改的值。
- [Autograd.csxx](../libraries/TorchSharp/Autograd.csxx) 将 `MutationClock` 从分配记录中分离。普通视图和 `detach` 共享计数，`set_` 保留接收方的计数并切换到来源分配。模块替换存储时，`Replaced` 使所有别名之前保存的版本失效。优化器必须根据分配判断内存依赖，不能用计数器不同推断两个指针无关。`set_` 只接受类型和设备相同的非量化张量，反向显式报错。
- 生命周期验收见 [TorchMetadata.csxx](../tests/gpu/TorchMetadata.csxx)。跨作用域重绑要先延长设备分配的寿命，再转移句柄引用。子作用域退出后仍需读到正确值。旧别名仍可读旧内容。`metadata_updates` 用带位置权重的反向和 48 个张量、520 个值对照，另需复测 PackedSequence 的顺序向量、模块迁移、优化器状态与掩码缓存。

## P0.94　网格屏障、协作启动和图节点

- **已接入的编译路径**　[check.rs](../src/gpu/check.rs) 对 CSharpX 扩展 `__grid_sync()` 设置 `Sync.grid`，连同 `block` 沿调用边传递。[uniform.rs](../src/gpu/uniform.rs) 多跑一次网格收敛分析，把 `blockIdx.xyz`、块投票结果、依赖它们的局部变量、返回值、循环出口都视为可能跨块不同。第二次只检查需要网格同步的调用。`if (blockIdx.x == 0) __syncthreads();` 合法，换成网格屏障必须报错。不要把两个作用域合成同一个布尔值。
- **NVIDIA**　[emit.rs](../src/gpu/emit.rs) 发射 `cooperative_groups::this_grid().sync()`。普通 `<<<...>>>` 无法保证协作驻留。入口有 `grid_sync` 时按 [CUDA 12.6 启动约定](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__EXECUTION.html) 调 `cudaLaunchCooperativeKernel`，先把主机槽位还原成原始类型，再传局部变量地址数组，空参数传 `nullptr`。例子的指针、byte、bool、short 布局应为 `8112`。不要传四个 64 位槽位的地址蒙混过关。裸函数指针由调用者选择协作入口。
- **可移植运行时**　[Launch.csxx](../runtime/gpu/Launch.csxx) 与图节点更新共用检查。捕获、拷贝属性、替换参数、实例化和重放必须守住驻留上限，检查失败后旧参数、提示和节点数不能改变。固定分区接受共享内存比例偏好，动态分配超过实际能力返回 801。当前 CPU 和昇腾仅保证单块，超过上限返回 720。不能用多块各自的块屏障代替全局屏障，也不能让先驻留的块自旋占满所有核。
- **下一步实现**　给 [wave.rs](../src/gpu/emit/body/wave.rs) 的每个同步点标注 `warp / block / grid`。跨网格阶段切分时先计算跨阶段活跃值，为每个线程及每个块的共享对象分配不同槽位。地址为 `((linearBlock * threads + linearLane) * stride + fieldOffset)`，乘加用检查过的 64 位字节数。一次完成所有块的写入后再读下一阶段。超出本地预算时由主机同一 stream 拆分多次启动，临时区必须活到最后一个阶段，图重放时重新绑定。不能证明阶段次序和活跃值布局时保留 720。
- **验收**　[GpuGridSync](../examples/GpuGridSync) 用 37 线程、两次屏障、私有 helper、跨末尾回绕、两种入口。[GridCapture.csxx](../tests/gpu/GridCapture.csxx) 校验拒绝超额捕获后仍能录制、不能取消强制协作、重放逐元素相等。`cargo test --test gpu -- cooperative_`、`tools/verify_gpu_ptx.py` 对 sm_75 和 sm_80 各检查 409 项入口。设备验证还须跑相邻块读写、超额返回值和超时测试。

## P0.95　一个物理块运行多块网格

这一步扩展了 P0.94 的单块限制。`__grid_sync()`、`Cuda.CooperativeGridCapacity(out int blocks,nint func,int blockSize)` 都是 CSharpX 扩展。[GpuGridSync](../examples/GpuGridSync) 同时演示强类型启动与指针数组启动，未依赖设备型号。

1. [check.rs](../src/gpu/check.rs) 先按被调函数到调用者的顺序合并同步信息，保留 `local_barrier` 和 `grid` 两个位。可打包条件为 `grid && !local_barrier && !shared && !warp`。块内投票属于本地屏障。然后反向遍历调用图，将 `logical_lane` 下传至被打包的入口可达的所有 helper。普通入口若也调用相同 helper，应传入原生坐标。
2. [grid.hpp](../runtime/gpu/grid.hpp) 和 [aiv_warp.hpp](../runtime/gpu/aiv_warp.hpp) 都按 x 最快的顺序解码。把物理线程号依次除余 `bx, by, bz, gx, gy`，取出的余数依次为线程 x/y/z、块 x/y，最后的商为块 z。CPU 和 950 把原六维参数作为隐藏实参传给打包入口。A2/A3 把所有逻辑块放入同一次分阶段执行，网格屏障两侧的活跃数据各按线性线程号隔开。普通 warp 或块执行仍使用原始块原点。
3. [emit.rs](../src/gpu/emit.rs) 的 `packed_lanes` 对 CPU 和 950 取 1024，A2/A3 取 `aiv_frame.max_block_threads`。该值已扣除共享、数学和活跃变量工作区。`gpu plan` 输出 `packed_grid_max_threads`。先验证每个维度以及单块线程数和网格块数，再判断 `gx*gy*gz > limit/bx/by/bz`，通过后才构造六维乘积。容量是整个网格的，不能再乘物理核心数。NVIDIA 继续使用原生网格和 CUDA occupancy。
4. 测试 `cooperative_grid_remaps_3d_indices_only_for_eligible_calls` 在 CPU 和 950 生成代码上运行同一个坐标 helper，覆盖 96 线程打包和普通网格，以及局部屏障对打包的否决。`aiv_collectives_cover_warps_blocks_helpers_and_single_evaluation` 用主机地址空间模型运行 A2/A3 源码，8 块共 384 和 1024 个线程，逐元素检查两次同步与缓冲区哨兵。`GridCapture.csxx` 覆盖 2×37 成功和 28×37 超额。以上均未验证芯片时序。超过片上预算的跨核同步仍需 P0.94 的阶段切分。

## P0.96　按优先级选择设备与初始化失败恢复

- [DeviceControl.csxx](../runtime/gpu/DeviceControl.csxx) 以 [CUDA 12.6 设备管理](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html) 为参照。NVIDIA 直接调用 CUDART。可移植后端把借用的 `int*` 复制到线程静态的 `int[]`，长度为 0 清空。非零空指针、负长度、长度超过设备数返回 1，无效序号返回 101。先检查所有元素再发布，失败后保留旧快照。设置列表不会切换上下文。
- 自动选择走扩展 `cudaInit(out int selected)` 或 `cudaInit()`。显式序号仍然优先。ACL 路径未配置时按设备号从小到大尝试。成功后用返回值调用 `cudaShutdown(selected)`，全部失败时序号保持 -1。内存和流操作仍需要已打开的上下文。TorchSharp 的 `torch.cuda.set_device` 继续按显式序号工作。
- [PrimaryContext.csxx](../runtime/gpu/PrimaryContext.csxx) 给 `StartAscend` 增加 `out bool retry`。只有选择设备失败且回滚完成才允许重试下一项。`aclInit` 失败或回滚未完成时保留错误，下一次打开相同序号先处理遗留的释放阶段。不要跨设备吞掉尚未释放的初始化引用。
- [AscendPrimary.csxx](../tests/gpu/AscendPrimary.csxx) 在 GC 压力下测试指针内容改变、管理线程隔离、候选表原子更新、默认顺序、候选全部失效、单步失败和连续两步失败。C 模型退出时断言初始化计数和每个设备活动计数均为零。未来若做线程池迁移，请确保 `[ThreadStatic]` 引用数组仍由物理宿主线程持有并被 GC 扫描。

## P0.97　命名工厂、精确标量与输出别名

- [TensorFactories.csxx](../libraries/TorchSharp/TensorFactories.csxx) 与 [上游 full.cs](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Factories/full.cs) 的声明对齐。`long / int / long[] / ReadOnlySpan<long>` 和命名可选参数共用一个入口。`full` 对整数和布尔标量默认分配 Int64，显式 dtype 优先。整数经 `Scalar.Integer` 进入整数数组。不要为减少重载数在绑定期把隐式标量统一转成 float。`9007199254740993L` 必须逐位保留。`Byte` 对 -1L 写入 255，256 必须失败。
- `new_*` 继承设备、dtype，创建独立叶子。`*_like` 保留可密集排列的转置步长，对广播和带孔布局分配不重叠的存储。失败的命名或梯度参数要释放刚注册的张量。保留 `torch.ones` 等顶层工厂与同名实例方法的接收者区别。语义测试应检查 `x.new_zeros(2)` 后 x 不变，而 `x.zeros(2)` 会修改 x。
- [FactoryOutput.csxx](../libraries/TorchSharp/FactoryOutput.csxx) 在转换或分配失败前不能修改旧描述符。原地扩容需要更新所有别名共享的 `StorageVersion` 数组并保留版本时钟。切片偏移量前面的元素不能覆盖。`from_array` 捕获的外部数组允许等长写入，拒绝扩容。编译器不能给不同 Tensor 对象的数组访问直接打 `noalias`。优化前须证明底层数组不同或物理访问区间不重叠。
- [TorchFactories.csxx](../tests/gpu/TorchFactories.csxx) 覆盖类型别名、步长、位置、命名参数、异常路径的作用域计数与输出扩容。`tensor_factories` 在两种主机执行模式下各对照 152 个张量、1,402 个值。此时六个编译目标各检查 `torch` 的 634 条声明、2,504 种调用和 `Tensor` 的 568 条声明、1,497 种调用。

## P0.98　三角求解与 Cholesky 分解

- [TriangularSolve.csxx](../libraries/TorchSharp/TriangularSolve.csxx) 按 [solve_triangular](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.solve_triangular.html) 的左、右方向约定处理。右侧系统先转置输入，再对输出转置。每个右端列独占一个线程，求解过程中从同一列读取已写回的值。不允许把这些依赖错误地向量化成同行独立计算。若因子或右端只有一个批次，基址恒为 0。一般广播走原有步长投影。单位对角不读取对角线，未指定的三角也不能参与乘加。`@out` 当前要求形状及 dtype 匹配。
- [Cholesky.csxx](../libraries/TorchSharp/Cholesky.csxx) 对 [cholesky_ex](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.cholesky_ex.html) 返回一个与批次形状相同的 Int32 张量，每批结果独立。`check_errors=false` 时 FP32 的分解与状态均可留在设备。开启检查要读取状态，失败报告从 1 开始的首个非正定顺序主子式。已完成的列保留，失败处的对角线未覆盖。`Kernels.CholeskyFactor` 和 `Kernels.TriangularSolve` 使用同一份 CSharpX 源码，FP64 走主机。
- 反向先求 `dB = solve(Aᵀ,G)`，`dA = -dB Xᵀ` 投影到指定三角、去除隐式对角并按广播轴归约。Cholesky 求解的因子梯度为 `-(dB Xᵀ + X dBᵀ)L`，它是稠密的。若直接对两次三角求解分别求导，会丢失半个矩阵。保存输出及版本，在原地修改后阻止使用过期的求解结果。
- 优化优先级是先按右端列分块，再处理大矩阵。将每个面板的三角求解与其余部分的 `B₂ -= A₂₁ X₁` 拆开，后者复用已有矩阵 tile。每批分解失败状态必须在后继更新前检查。切分前测量 `n`、列数、批次数、步长和临时区预算，保留小矩阵的单次提交。A2/A3 上不得让未对齐的相邻输出共享写回缓存行。
- [TorchTriangular.csxx](../tests/gpu/TorchTriangular.csxx) 使用 NaN 污染禁读位置，检查未同步下载、非连续输出、错误码和保存版本。`triangular_solve` 与 `cholesky_solves` 合计检查 114 个张量、3,688 个值，包括 FP32 与 FP64 反向、空矩阵和非正定批次。sm_75 和 sm_80 分别编译 411 个 PTX 入口。

## P0.99　LU、批量线性方程与矩阵幂

- [LU.csxx](../libraries/TorchSharp/LU.csxx) 与 [LinearSolve.csxx](../libraries/TorchSharp/LinearSolve.csxx) 遵循 [lu_solve](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.lu_solve.html) 的 `A = P L U` 约定。行交换表是从 1 开始的 Int32，长度为 `min(m,n)`。正序交换得到 `Pᵀ B`，逆序交换得到 `P B`。右侧方程转置为左侧并翻转 `adjoint`。多次交换有顺序依赖，不能把它变成并行 gather。只对不同右端列并行。如果要生成 gather，先按顺序生成置换向量，再一次并行读取。
- `solve_ex`、`inv_ex` 保留每个系数矩阵的第一个零主元编号，成功为 0。多个右端批次可重复使用同一分解，不能随结果广播复制 `info`。`check_errors=false` 路径不能插入设备到主机的检查。用户输入的主元表要检查类型、形状和上下界，不能把任意 Int32 读当作合法行号。主机端在索引数组前再次检查，设备端也保护交换地址。
- 反向令 `k=min(m,n)`。先分离左上 k 阶矩阵。高矩阵计算 `D21 = dL2 U1⁻ᵀ`，再更新 `dU1 -= L2ᵀ D21`。宽矩阵计算 `D12 = L1⁻ᵀ dU2`，再更新 `dL1 -= D12 U2ᵀ`。核心梯度为 `L1⁻ᵀ [tril(L1ᵀ dL1,-1) + triu(dU1 U1ᵀ)] U1⁻ᵀ`。拼回额外行列后左乘 P。上述逆均用三角求解实现。假定局部主元顺序固定且核心可逆，奇异点不保证梯度。
- 当前 FP32 每个批次一条线程做分解，每个右端列一条线程换行与求解，FP64 使用主机。下一步可以在编译器增加按面板分解的调度。对 k 维每次取 16 或 32 列，列内做带行号的绝对值最大归约，并列取最小行号，交换整行后求 U12，尾部矩阵用 `A22 -= L21 @ U12` 的 tile 更新。跨核心面板之间拆成同一流中的两次提交，不能假定单个块的屏障能同步整个网格。只有在尾块掩码、临时空间和精度约束都满足时才替换。
- [TorchLU.csxx](../tests/gpu/TorchLU.csxx) 使用两次不对易的行交换检查重建、求解、逆、奇异状态、关闭选主元、非法主元及设备驻留。`lu_factors` 和 `linear_systems` 在原生与 CPU 设备模型上各对照 162 个张量、3,076 个值，涵盖长宽矩阵、左右解、反向、批量广播、张量方程和负整数幂。

## P0.100　符号、对数行列式和释放后的梯度路径

- [Determinants.csxx](../libraries/TorchSharp/Determinants.csxx) 中 `slogdet` 同时产生符号与对数绝对值。仅用交换次数的奇偶性和主元符号计算 sign，对数部分沿主元累加 `log(abs(d))`。保持 `log(0) = -∞`、`det(0×0) = 1`、负行列式 `logdet = NaN`。优化器不能把对数和换成乘积的对数，FP32 的 `1e24 I₃` 与 `1e-24 I₃` 会分别溢出和下溢。
- `DeviceDeterminant` 的输入占第 0 个暂存槽，按流顺序分配 LU、主元表和状态三个互不重叠的暂存区，先分解再读对角。只返回结果。在同一流里复用暂存空间要等最后一次读命令入队，跨流复用需要依赖事件。`logarithm=false` 时 sign 参数与输出参数相同，该分支绝不能写 sign。不要为所有指针统一生成 `noalias`。
- 实矩阵可逆时行列式的梯度是 `g det(A) A⁻ᵀ`，对数绝对值的梯度是 `g A⁻ᵀ`。实数 sign 没有到 A 的梯度边。1 阶 det 直接传回上游梯度，包含零元。多阶零行列式的一阶反向按当前 CPU 对照返回零。奇异点与低精度下溢时不承诺高阶导数。
- [Reverse.csxx](../libraries/TorchSharp/Reverse.csxx) 在释放计算图时保留共享的只含编号和边的路径，不保留已释放节点的张量、设备缓冲或保存值。对 `expired(x) + live(x)` 再求 x 的导数时，不能因为第一条路径已释放而只返回第二条。对与失效路径完全无关的 y 仍能求导。迭代遍历并用访问表去重，避免长链爆栈与共享子图指数展开。生成 GC 布局时保留 `ReleasedRoute[]` 中的托管引用。
- [TorchReverse.csxx](../tests/gpu/TorchReverse.csxx) 和 [TorchDeterminants.csxx](../tests/gpu/TorchDeterminants.csxx) 分别测试分支裁剪、2,048 层链、二阶导数与设备上的下载和流同步计数。`determinants` 组在两种执行模式下各对照 96 个张量、552 个值。

## P0.101　QR 分解和 Householder 反射

- [QR.csxx](../libraries/TorchSharp/QR.csxx) 以 [TorchSharp 的 QRMode](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/LinearAlgebra.cs#L567) 和 [PyTorch 的形状与求导条件](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.qr.html) 为准。设 k 为 m、n 的较小值，Reduced 给 `[m,k]、[k,n]`，Complete 给 `[m,m]、[m,n]`，R 给 `[0]、[k,n]`。前置批量维只加到非占位矩阵。R 模式、Complete 且 m>n、`geqrf` 的反向必须明确报错。`torch.qr` 的上游旧接口声明返回单个 Tensor 且直接抛异常，未用空实现计入进度。
- 每一步先算该列尾部的最大绝对值，若全零，令 tau 为零，保留原对角元。否则将整列缩放后做二范数，`beta = -copysign(norm,diag)`，归一化后存反射向量。首元素为 -0 时也要保留符号，不能把 copysign 变为 `diag < 0` 判断。正向 `Q B` 逆序应用反射，`Qᵀ B` 正序应用。右乘转置输入并翻转顺序。批量维逐项相同，禁止把反射系数按列广播到无关矩阵。
- [反射乘积](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.householder_product.html) 允许比列数更少的 tau。无梯度的 FP32 乘法每线程处理一个输出列。记录梯度时展开为 `Y -= v (tau (vᵀ Y))`，保留反射向量、系数与右端的导数。即使某个 tau 恰好为 0，也不能跳过该次求导。分解主循环仍按批次并行。后续可把多列反射编译成分块 WY 表示，同步点留在面板交界。
- 设 `M = R dRᵀ - dQᵀ Q`，将 M 下三角对称复制得到 S，则 `dA = (dQ + Q S) R⁻ᵀ`。宽矩阵把尾部 `Y` 独立处理，`V = Qᵀ Y` 贡献 `dY = Q dV` 和 `dQ += Y dVᵀ`。Q 和 R 在求导图里是同级输出，互相引用只为保存值与版本，不增加父边。反向遍历只统计父边，作用域迁移则须遍历保存值并去重。
- [TorchQR.csxx](../tests/gpu/TorchQR.csxx) 验证正交性、重建、负零、设备驻留、模式异常与原地修改检测。`qr_factors` 和 `qr_products` 在每种执行方式下合计 256 个张量、3,038 个值。

## P0.102　保留矩形数组的秩与元素类型

- [数组语义与验收](gpu-compiler-tasks.zh-CN.md) 第 1、2 节已经在实验分支落地。`Type::Matrix(element, rank)` 允许 2 到 32 维，静态秩一路传到索引和分配。长度用受检乘法，先逐维验范围再线性化，零元素时仍保留后续轴长。把索引临时区放在函数入口，循环体内部只填入坐标。超出可表示范围的长下标会抛异常。
- `System.Array` 擦除时保留原引用。数组头中的 `element_tag` 与秩共同校验转换。元素标签来自程序内的准确类型，同宽有符号和无符号整型遵循 CLI 数组转换约定，Bool、浮点、枚举、结构体不按字节宽度互转。暂未启用引用数组协变。`Array.CreateInstance` 的元素类型来自编译期可识别的 `typeof(T)`，维度可在运行期确定。
- `TensorAccessor<T>.ToNDArray()` 按视图的逻辑顺序复制并恢复维度，不共享原存储。标量使用一个元素的一维数组。[TorchData](../tests/gpu/TorchData.csxx) 覆盖非连续视图、空维和改写隔离。[TorchInputs](../tests/gpu/TorchInputs.csxx) 验证十种类型新增的 20 个三维和四维 `tensor` 重载。数组遍历、形状和精度分别验证，不能经由 FP32 中转 Int64。
- [调用生成器](../tools/verify_torchsharp_calls.py) 在验证 `torch.linalg` 时也导入其静态成员，确保 `QRMode` 与上游嵌套定义绑定。调用探针仅用于签名与参数绑定，运行值单独通过上述测试与 PyTorch 对照。

## P0.103　可共享内存池与分配的跨进程生命周期

- [CUDA 12.6 内存池](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__MEMORY__POOLS.html) 的导出目标是指向描述符的指针，导入参数是描述符的整数值转 `nint`。64 字节 `cudaMemPoolPtrExportData` 按值复制，传给导入接口时保留 `ref`。不能把文件描述符、设备虚拟地址和导出记录当成同一个值。NVIDIA 走原有 CUDART。
- [PoolSharing.csxx](../runtime/gpu/PoolSharing.csxx) 的池文件只保留一份可写句柄。用 `pread`、`pwrite` 固定位置访问，避免父子进程共享文件偏移。系统层只封装匿名文件、只读复制、按位置读写和关闭，规避 Darwin ARM64 的可变参数调用约定。文件记录含完整 CANN 键，描述符仅交给受信进程，不能仅依赖分配标识符隔离同池的不同接收方。
- 分配记录用文件位置和新生成的标识匹配，销毁时先清空，空位链复用记录。池引用保护底层文件，块上的 `Busy` 防并发释放。全局锁只维护链表和计数，文件 I/O 和驱动调用在锁外。共享块绕过普通缓存。导入方只关闭映射，导出方才释放设备存储。若关闭失败，保留池记录和账目供重试，已撤销的标识不能复用。
- 导入进程通过 `cudaIpcGetProcessId` 提供物理 PID，导出进程在 `IpcRequiresProcessId` 时调用 `cudaMemPoolSetImportPid`。驱动拒绝授权必须原样返回。普通 IPC 和池映射均有角色标记，禁止混用释放函数。CPU 用私有目录和独立进程验证数据更新，不模拟设备 PID 白名单。
- [双进程示例](../examples/GpuPoolIpc/Program.csxx) 验证错误池、旧代、篡改、重复导入、销毁后延迟释放。模拟 CANN 覆盖授权失败和导入、导出双方的首次关闭失败。实机还需测驱动支持、单独分配的映射范围、命名空间中的物理 PID 和异步释放完成顺序。

## P0.104　System.Array 输入与共享窗口

- [ArrayInputs.csxx](../libraries/TorchSharp/ArrayInputs.csxx) 增加 `from_array` 两个重载、`as_tensor(Array)` 和 `frombuffer`。同类型 CPU 数据保留对原数组的读写。转换类型或传到设备时使用独立结果。十种实数、整数和布尔类型均不经 FP32 中转。尚未接入复数和非零下界数组。
- `FlatArrayView` 由标准库内部泛型特化。类型检查只放行受支持的标量和泛型验证阶段的占位符。在布局确定之前检查已绑定的 `System.Array` 函数体，包括从编译缓存加载的函数体。LLVM 与运行时共同选择带存储代理的数组头部。普通本地视图只增加一次存储间接寻址，不强制引入 Task 运行时。GC 仅在最后一个持有者退出后回收实际存储，禁止提前进入复用池。
- 对照 [上游工厂](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Factories/Tensor.Factories.cs#L352) 和 [原生函数](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/Native/LibTorchSharp/THSTensorFactories.cpp#L211)，先按原数组元素校验 `offset` 与 `count`。任何负数数量都取剩余元素，偏移必须小于总长度。转换类型使用源值做数值转换。不能用目标类型宽度推进源指针。
- `StorageVersion.First` 保存可见区域的物理起点，`Length` 为不含在内的结束位置。对外报告的 `storage_offset()` 相对起点计算，`as_strided` 在边界检查前恢复物理下标。模块转换保留其他别名的物理下标，重建前缀时无需读取窗口外数据。部分窗口不能通过 `values` 暴露完整父数组。
- [TorchBuffers.csxx](../tests/gpu/TorchBuffers.csxx) 验证超出 FP64 精确整数区间的内容、共享改写、半精度、命名维、模块转换、移到设备后的隔离与反向传播。配合 [编译器验收程序](gpu-compiler-tasks.zh-CN.md) 第 2.1 节验证 GC、跨线程、Span、MemoryStream 和 Marshal.Copy。

## P0.105　根对象、精确拆箱与访问器虚分派

- [编译器移植清单第 3 节](gpu-compiler-tasks.zh-CN.md#3object-与装箱)列出语义分析、HIR、LLVM、GC 与运行时改动。`ObjectIs` 检查封闭类型，值类型没有数值拓宽。字符串按内容比较，数组保持引用身份。类型擦除后的字符串和数组先检查对象种类，不能直接读取实例字段。按需引入 `System.Object`，不需要根对象的程序保留原先的实例标签读取路径。
- [精确转换](../tests/compatibility/match/boxed_exact.csxx)、[泛型与 GC](../tests/compatibility/match/boxed_gc.csxx)、[容器键](../tests/compatibility/match/boxed_keys.csxx) 与 Roslyn 5.9、.NET 10 的 Debug 和 Release 输出一致。`tests/choices.rs` 还在强制 GC 下执行同一组程序。4 个反例检验栈视图逃逸、ref struct、非空值类型的 `as` 和隐式拆箱。补登记先前遗漏的 9 个兼容性样例后分别重跑。
- `Utils.TensorAccessor` 对齐 10/10 条上游方法声明。`verify_torchsharp_calls.py --owner Utils.TensorAccessor` 使用 `float` 实例及 27 种调用，覆盖默认值与反序命名参数。`TorchData.csxx` 验证不同步长、类型不符、空值、NaN、正负零、访问器生命周期、设备快照和修改后的比较。硬件目标只检查编译。主机探针不再缺少 `boxed_equals`。

## P0.106　矩阵指数与 Fréchet 导数

- [MatrixExp.csxx](../libraries/TorchSharp/MatrixExp.csxx) 共用三个入口。参考 [PyTorch 的矩阵指数定义](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.matrix_exp.html) 和 [Al-Mohy 与 Higham 的缩放平方法](https://eprints.maths.manchester.ac.uk/1442/)。这里固定使用 13 阶对角 Padé，每个矩阵单独选择满足缩放后 1-范数至多为 4 的非负指数。用 A²、A⁴、A⁶ 组合奇偶项，求解 `(V-U)X=V+U`，按批次掩码平方。零元素保持原形状，1×1 走标量指数。
- FP32 路径将每个矩阵的一个范数读回主机，仍有同步。非有限范数不进入缩放循环。FP64 由主机执行。BF16 提升到 FP32 后转换回来。在本机 PyTorch 2.14 的 CPU 上，BF16 的二阶幂零矩阵 `[[0,1],[0,0]]` 对角线约为 -1.30e30。实验实现按 `exp(A)=I+A` 验收。尚未验证非有限输入与上游一致，未覆盖复数。
- 逆向取分块上三角矩阵 `[[Aᵀ,G],[0,Aᵀ]]` 指数的右上角，无需对特征向量求导。[TorchMatrixExp.csxx](../tests/gpu/TorchMatrixExp.csxx) 验证实 Jordan 块的一阶、二阶导数，混合量级输入、空维、修改后再反传与释放作用域。`verify_torchsharp.py --group matrix_exponential` 在 FP32、FP64 上覆盖 28 个张量、448 个数。原生最大绝对误差 1.53e-5，CPU 模拟设备为 6.68e-6。四个硬件目标均仅做编译检查。

## P0.107　按文件拆分设备内核

- [sources.rs](../src/gpu/sources.rs) 用解析结果确认 `Kernels.csxx` 使用 `static unsafe partial class Kernels`，再按文件名顺序添加同目录的 `Kernels.*.csxx`。有项目文件时按项目归属过滤。普通单文件入口不扫描同名子文件。设备源不进入主机编译，条件符号仍由原来的目标选择产生。
- [check.rs](../src/gpu/check.rs) 保留各文件的别名作用域和诊断位置，先合并部分类，再做静态符号检查、泛型特化和 ABI 校验。设备内置函数独立解析，使 `System.Half` 和 `CSharpX.BFloat16` 在 ABI 校验前已绑定。拒绝用户外部方法和额外的主机依赖。合并的静态数组初始化仍只允许原有的固定长度语法。
- [gpu.rs](../src/gpu.rs) 将每个设备文件名和源码计入检查缓存。设备产物仍按生成代码、目标和架构确定。见 `cargo test --locked --offline --test gpu -- partial_device`。验证五种计划、跨文件私有辅助函数、同名别名、修改辅助函数后的产物更新、子文件的错误行号，以及引用项目内多个符号的初始化和图回放。
- 实际拆分为 [Kernels.csxx](../libraries/TorchSharp/Kernels.csxx) 和 [Kernels.Linalg.csxx](../libraries/TorchSharp/Kernels.Linalg.csxx)。QR、反射器、行列式、LU、行置换、Cholesky 和三角求解共七个入口沿用原来的调用参数。单独编译任一子文件不能替代完整模块，使用 `csxx gpu plan libraries/TorchSharp/Kernels.csxx --backend ascend-a2` 可以看到合并后的入口。

## P0.108　分块读改写与批量分解

- 增加 `BlockUpdate(ptr,n)`，同时声明读和写。主机对所有设备检查长度、对齐和区间重叠。编译期拒绝只有读或只有写的错误标记、指针逃逸和间接访问。调用方保证同一可变元素只被一个逻辑线程读写。没有线程间同步，也不把数据竞争自动变成原子操作。
- [staging.hpp](../src/gpu/blocks/staging.hpp) 在 A2/A3 为每个读改写参数预留 4096 字节读页与 1024 字节连续写段。优先从尚未提交的写段转发，换页前刷写，命中读页的写同步更新片上值。只回写实际修改区间，避免覆盖其他核心拥有的相邻列。复合赋值先求地址，再取旧值，再求右操作数。`values[j++]++` 只对下标自增一次。
- [Kernels.Linalg.csxx](../libraries/TorchSharp/Kernels.Linalg.csxx) 的 QR、反射器、LU、行置换、Cholesky、行列式和三角求解均按独立的矩阵或右端列分配。A2/A3 启动时每块一个任务，使少量矩阵也能分给多个核心。单个矩阵分解内部仍为顺序执行。
- [update_model.cpp](../tests/gpu/update_model.cpp) 直接编译 A2 生成体，反序运行 1、2、7、32 个模拟核心。检查 513 批矩阵、交错列、末尾保护值、跨页回读、复合赋值与重复写入所属核心。8 组 PyTorch 差分共 656 个张量、10802 个数，最大绝对误差原生 1.53e-5，CPU 模拟设备 6.68e-6。未测真实 DMA、流水同步和加速比。

## P0.109　主机与设备共用同一份算法

- [sources.rs](../src/gpu/sources.rs) 将显式以 `.Shared.csxx` 结尾的部分类文件与普通设备源分开。设备解析使用 `CSXX_GPU`，主机解析不定义该符号。接口、精度与存储方式可以在文件顶部条件编译，共用后面的数值循环。主机类型名要避开自动生成的 `Kernels` 启动绑定。
- [gpu.rs](../src/gpu.rs) 对已有项目保留文件归属与预处理设置。无项目文件的独立目录只为 `Program.csxx` 添加已选中的共享文件。原来的单文件入口与普通设备分片不进入主机。两条编译路径各自检查声明，设备缓存键覆盖整个共享源。
- `cargo test --test gpu -- shared_device_companion partial_device` 检查五个目标、目录与项目入口、文件级别名、错误位置和缓存失效。共享乘法在主机使用 double，在设备使用 float，对照 2051 个值及 13 个保护元素。

## P0.110　批量 SVD 和奇异值

- [SVD.csxx](../libraries/TorchSharp/SVD.csxx) 对齐 `torch.linalg.svd(input, fullMatrices)` 和 `svdvals(input)`。按 [PyTorch 2.14 SVD 约定](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.svd.html) 返回降序奇异值以及 U、Vh。宽矩阵利用转置复用高矩阵路径。支持多批次、非连续输入、完整和精简形状、零维与秩亏。旧的 `torch.svd` 上游声明只返回单一 Tensor 且直接抛错，未用空实现填充。
- [Kernels.Spectral.Shared.csxx](../libraries/TorchSharp/Kernels.Spectral.Shared.csxx) 共用单边 Jacobi 旋转。每对列分别缩放后求相关系数，按列范数降序交换 U、V。只在多轮递减后相对修正已小到不可表示且相对另一个向量可忽略时清除残留次正规数。已经正交的微小列保留。缺失的正交基用坐标向量投影和两遍正交化补足。非有限输入、溢出和 64 轮未收敛显式报告。
- 主机双精度累加，FP32 设备路径每批只需回读一个状态整数。A2/A3 计划为 `ascend-block-dma`，单核片上缓存合计 20480 字节。当前按矩阵并行，单个大矩阵仍为顺序旋转。将来可用轮转匹配，每阶段只安排互不相交的列对，阶段之间加同步。`svdvals` 目前仍计算完整的精简因子。若无需梯度，可专门省去 V 的累积与正交补。
- U、S、Vh 各自保存同一组输出版本。逆向忽略完整因子的多余列。重奇异值或非满秩矩形的向量导数可能无定义。测试用正交性、重建和符号不变的带权损失核对。`svd_factors` 在原生与 CPU 模拟设备各对照 234 个张量、4830 个数，最大绝对误差 3.81e-6 与 4.29e-6。模型另跑 513 批的 A2 生成体。[TorchSVD.csxx](../tests/gpu/TorchSVD.csxx) 检查二阶导数、保存版本、范围与拒绝路径。

## P0.111　矩阵范数和条件数

- [MatrixNorms.csxx](../libraries/TorchSharp/MatrixNorms.csxx) 增加 `matrix_norm` 的两个重载、`norm` 的四个重载与 `cond` 的四个重载。先用 `ReductionPlan` 验证维度与结果形状，再用 `movedim` 保持用户指定的行列顺序。±1 对每列取绝对值之和，±∞ 对每行求和。±2 和核范数用奇异值。默认无阶数的 `norm` 按元素做 L2。保留非相邻维、负维、`keepdim` 与空矩阵语义。
- 条件数默认使用最大与最小奇异值之比，−2 使用倒数，核范数使用奇异值之和乘其倒数之和。其他阶使用 `inv_ex` 和对应矩阵范数，奇异批次独立标记无穷大。零矩阵上的奇异值比保留 NaN。对半精度矩阵只开放无需奇异值分解的范数。
- [TorchMatrixNorm.csxx](../tests/gpu/TorchMatrixNorm.csxx) 覆盖实数、降精度、逆序维、异常、核范数反向。`matrix_norms` 与 `condition_numbers` 在两条执行路径各跑 166 个张量、2620 个数。原生最大绝对误差 9.54e-7，CPU 模拟设备 1.91e-6。当前 PyTorch 2.14 的部分 `cond` 逆向触发 `LinalgInvEx` 版本异常。对照程序先断言其前向结果与可逆样例的范数乘积一致，再对乘积求导。

## P0.112　实对称矩阵特征分解

- [Eigh.csxx](../libraries/TorchSharp/Eigh.csxx) 支持 `linalg.eigh` 与 `eigvalsh`。按 [PyTorch 2.14 eigh 约定](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.eigh.html) 只使用 `UPLO` 指定的三角数据，返回升序特征值与按列排列的正交特征向量。正向接受大小写 L/U。特征值反向使用 Q diag(g) Qᵀ，向量反向使用对称化后的谱间隙公式。重特征值处不保证向量导数。
- [Kernels.Eigh.Shared.csxx](../libraries/TorchSharp/Kernels.Eigh.Shared.csxx) 使用尺度归一化的对称 Jacobi 旋转。FP32 设备路径从流工作区取得临时矩阵，读回每批一个整数状态。主机使用 double，设备按矩阵分块。A2/A3 计划占用 16384 字节片上缓存。内存模型把未选三角填为 NaN，检查 513 组矩阵上两种 UPLO 的特征方程和单位范数。
- [TorchEigh.csxx](../tests/gpu/TorchEigh.csxx) 覆盖极端尺度、非有限输入、重根、空维与一二阶导数。`symmetric_spectra` 比较非连续批次的值、正交性、重建以及符号不变损失的导数。原生和 CPU 模拟设备分别检查 180 个张量、5212 个数，最大绝对误差为 4.20e-5 和 4.96e-5，均发生在约 51.59 的平方结果。

## P0.113　矩阵秩与 Moore–Penrose 伪逆

- [PseudoInverse.csxx](../libraries/TorchSharp/PseudoInverse.csxx) 实现 `linalg.matrix_rank`、`linalg.pinv` 的标量与张量容差，`torch.pinverse`、`Tensor.pinverse` 和 `torch.matrix_rank`。最后一个旧入口按其参数执行实际运算。上游该旧入口直接抛异常。旧版 `pinverse` 默认 `rcond=1e-15`，新版相对阈值默认是矩阵长边乘元素精度。正的绝对阈值会在未指定相对阈值时关闭默认相对阈值。
- 只保留幅度严格大于两项阈值的谱值。容差按批次广播，支持新增外层维度。一般矩阵用精简 SVD，对称矩阵按下三角求特征分解，用绝对值判定秩，求逆保留符号。伪逆反向直接使用固定秩微分，按形状调整乘法顺序，方阵临时量取较短边。阈值处不承诺可微。
- [TorchPinv.csxx](../tests/gpu/TorchPinv.csxx) 检查四个 Moore–Penrose 条件、重复谱的二阶导数、混合精度阈值、空输入与版本失效。`pseudo_inverses` 在原生与 CPU 模拟设备各对照 116 个张量、1744 个数，最大绝对误差 2.26e-6 与 2.15e-6。六个构建目标各检查 `torch` 2720、`torch.Tensor` 1526、`torch.linalg` 159 种调用。

## P0.114　最小二乘

- [LeastSquares.csxx](../libraries/TorchSharp/LeastSquares.csxx) 实现两个 `linalg.lstsq` 重载。精简 SVD 先算 UᵀB，按阈值倒数缩放，再乘 V。不物化整个伪逆。向量右端、矩阵右端和批次广播共用同一条路径。秩保留原始系数批次，结果取广播后的批次。
- [TorchSharp 绑定](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/Native/LibTorchSharp/THSLinearAlgebra.cpp) 没有传入 driver。[PyTorch 的默认驱动](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.lstsq.html) 因平台而异。为保持跨平台一致，这里以本机 CPU 默认输出布局为准，Residuals 和 SingularValues 均为空向量。近秩亏、极端 rcond 或病态输入的结果可能和列主元 QR 不同。反向使用默认阈值的伪逆，独立验收自定义 `rcond` 截断前向谱值的情况。
- `torch.lstsq(B,A)` 采用旧接口顺序，面向满秩二维矩阵。高矩阵用 QR 返回带变换后残差的完整右端，宽矩阵转置后用 LQ 求最小范数解。此旧入口只做前向。[TorchLeastSquares.csxx](../tests/gpu/TorchLeastSquares.csxx) 单测两条路径，`least_squares` 分别对照 84 个张量、350 个数，原生与 CPU 模拟设备最大绝对误差均为 2.62e-6。

## P0.115　带主元的 LDL 分解和求解

- [LDL.csxx](../libraries/TorchSharp/LDL.csxx) 实现 `ldl_factor`、`ldl_factor_ex`、`ldl_solve`，元组字段保持 TorchSharp 的 `LU` 拼写。仅支持实对称输入，`hermitian` 两种取值相同。参照 [LAPACK 对称分解](https://github.com/Reference-LAPACK/lapack/blob/v3.12.1/SRC/dsytf2.f) 和[求解约定](https://netlib.org/lapack/double/dsytrs.f)，下三角按 Bunch–Kaufman 选择 1×1、2×2 主元。矩阵奇异时记录首个零主元的一基下标，不检查错误时不回读。反向与当前 PyTorch 一样明确拒绝。
- [Kernels.LDL.Shared.csxx](../libraries/TorchSharp/Kernels.LDL.Shared.csxx) 正序交替做置换和前代，解小对角块，再逆序回代和撤销交换。调用者可传任意 Int32 主元。在取负或形成地址之前检查位置、范围以及成对的负编码。`int.MinValue`、不成对编码和已经消去的行号均被拦截。每个右端列独立执行，每个矩阵只有首列写入状态。A2/A3 分解与求解分别使用 11264 和 18432 字节片上缓存。
- [TorchLDL.csxx](../tests/gpu/TorchLDL.csxx) 和生成代码内存模型检查无回读、异常、保护区、批次与列。`ldl_factors` 逐项对比 54 个张量、858 个数，最大绝对误差原生 4.77e-6，CPU 模拟设备 3.81e-6。此机 PyTorch 2.14 在 `[2,1,4,4]` 因子和 `[1,3,4,3]` 右端直接广播时触发 SIGBUS。参考端显式展开 LD、主元和右端，并核对 AX=B。CSharpX 端仍直接传入未展开的批次。

## P0.116　复数标量与显式长度初始化

- [Complex.csxx](../stdlib/Complex.csxx) 实现 `System.Numerics.Complex` 的主机值类型和常用算术、三角、指数、幂、对数操作。模长和平方根按最大分量缩放。范围不含完整的 .NET 泛型数值接口、格式化或全部特殊值规则。[Scalar.csxx](../libraries/TorchSharp/Scalar.csxx) 支持从双精度复数隐式转换、`ToScalar` 和 `ToComplexFloat64`，标量扩展方法清单 25/25。
- `new Complex[2,2] {{…},{…}}` 可以保留显式形状。常量折叠和初始化个数检查分开进行，源代码与移植点见[编译器待办第 3.2 节](gpu-compiler-tasks.zh-CN.md)。两个复数程序、一个数组程序、六个非法数组用例与 Roslyn 5.9 一致。主机标量和张量设备存储需分开验证。

## P0.117　交错复数存储、视图与随机数

- [ComplexInputs.csxx](../libraries/TorchSharp/ComplexInputs.csxx)、[ComplexViews.csxx](../libraries/TorchSharp/ComplexViews.csxx) 与 [TypedInputs.csxx](../libraries/TorchSharp/TypedInputs.csxx) 接入 `Complex`、两种标量元组、数组、矩形数组和列表。`tensor` 复制，`as_tensor` 与 `from_array` 在不转换类型或设备时共享数组。`StorageVersion` 保留物理实数长度。逻辑步幅和元素大小属于每个视图。保留 `frombuffer` 的奇数物理起点，避免修改选定范围外的值。
- [view_as_complex](https://docs.pytorch.org/docs/2.14/generated/torch.view_as_complex.html) 的最后一维长度为 2、步幅为 1。检查其余步幅与相对偏移为偶数。`conj` 切换逻辑符号。`conj().imag` 修改时写入反号，`real` 和 `imag` 的反向传播分别回到对应分量。复数输出要求用户传入复数梯度。`randn` 按两个实数分量各一半方差生成。`complex_views` 对照 PyTorch 2.14 的 65 个张量、6188 个值，包含生成器状态。原生和 CPU 模拟设备最大绝对误差均为 2.38e-7。
- [Kernels.Complex.csxx](../libraries/TorchSharp/Kernels.Complex.csxx) 使用 32/64 位整数通道的 gather 和 scatter。每个线程负责一个逻辑元素，保留有符号零和 NaN 的位模式。`complex128` 可以在设备上做拷贝和转置，不代表昇腾有双精度算术能力。模块迁移按共享物理存储处理，避免先注册的共轭视图把整个权重反号。
- [TorchComplex.csxx](../tests/gpu/TorchComplex.csxx) 验证正反例与回写。`Memory<Complex>` 尚未注册，当前编译器的长期 `Memory` 只支持字节范围。用户态的 `Span<T>` 不能直接作为替代，因为需要跨调用保存所有者。下一步应为通用 `Memory<T>` 保留类型化数组所有者、元素起点和元素数量，应用 `Slice` 时检查偏移相加，生成 `Span` 时才取地址。

## P0.118　复数矩阵乘法和常用复数算术

- [ComplexMath.csxx](../libraries/TorchSharp/ComplexMath.csxx) 在两个实数视图上复用已验证的内核。`matmul(A+iB,C+iD)` 通过 AC−BD 与 AD+BC 组合，每次乘法都支持向量、矩阵和广播批次。`dot` 不共轭，`vdot` 先对左向量共轭。实值目标的反向传播沿实部和虚部两路回传，复数输出仍需同类种子。
- `hypot` 和除法按较大分量缩放。反三角函数通过上半平面反射保持割线的方向。`angle` 保留原点两分量的符号位，原点梯度为零。复数允许相等和近似相等比较，不允许排序。`complex_arithmetic` 原生与 CPU 模拟设备各对照 126 个张量、4408 个值，最大绝对误差 9.54e-7。[复数测试](../tests/gpu/TorchComplexMath.csxx) 额外检查单精度矩阵乘法到损失归约没有回读、共轭点积、FP64 极端模长和负零。
- 四次实数乘法需要中间缓冲区。后续在 Tile IR 中识别来自同一存储、起始偏移相差一、内步长同为二的分量。保持实部和虚部的乘加顺序，将交错读取提到 K 循环内部并复用，尾部用复数逻辑长度掩码。浮点模式允许重新结合之前，不改为仅三次乘法的代数变换。全套超越函数的特殊值、复数分解和性能尚待独立验收。

## P0.119　傅里叶变换和反向传播

- [Fourier.csxx](../libraries/TorchSharp/Fourier.csxx) 逐项对照 [TorchSharp FFT.cs](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/FFT.cs) 的 22 个方法，包括 `fft_` 和三种归一化。长度和轴先做检查，最后一个变换轴负责单边压缩。按 [irfftn 约定](https://docs.pytorch.org/docs/2.14/generated/torch.fft.irfftn.html)，省略长度时从 m 个频点恢复 2(m−1) 个采样点。先逆变换其他轴，再对最后一轴做共轭镜像，避免重复直流和偶数长度的 Nyquist 频点。
- [FourierEngine.csxx](../libraries/TorchSharp/FourierEngine.csxx) 使用 Stockham 混合基变换。因子超过 31 的长度走 Bluestein，卷积长度取不小于 2n−1 的最小二次幂。相位用 64 位整数平方取模。普通阶段只保留一个输出和一个交替写入的工作区。[共享计算体](../libraries/TorchSharp/Kernels.Fourier.Shared.csxx) 每个基二线程算一对输出，其他基数每个线程负责一个输出。反向交换方向与 Forward、Backward 归一化，Ortho 不变。
- [TorchFFT.csxx](../tests/gpu/TorchFFT.csxx) 与 `fourier` 差分组验证奇偶、质数、混合基、裁剪补零、实数、厄米和复数梯度。两条路径各核对 132 个张量、9110 个值。原生最大绝对误差 9.54e-7，CPU 模拟设备 1.43e-6。六个目标各验证 130 种调用。生成的旋转因子仍需上传。FP64 算术走主机，半精度输入显式拒绝。

## P0.120　昇腾 A2/A3 的傅里叶阶段与带步长视图

- [FourierStage](../libraries/TorchSharp/Kernels.Fourier.Shared.csxx) 声明两个只读跨度和一个只写跨度。所有长度按物理标量计，复数输入占两倍元素数。分块缓冲共 9216 字节。
- [DeviceViews](../libraries/TorchSharp/DeviceViews.csxx) 在反向写回时同时交换指针和物理长度。四种位宽的 [Gather](../libraries/TorchSharp/Kernels.Gather.csxx) 与两种 [GatherLanes](../libraries/TorchSharp/Kernels.Complex.csxx) 的源始终只读、目的始终只写，偏移和步长仍描述原始视图。每个入口用 5120 字节。写回要求目标投影互不重叠。
- 五个后端检查读写集合与缓冲预算。A2、A3 的七个入口均为 `ascend-block-dma`。[Clang 模型](../tests/gpu/update_model.cpp) 倒序调度 1、2、7、32 个核，覆盖 513 行混合基直接 DFT 对照、逆步长、符号位、非零起点与写回空洞。复数和傅里叶的三组差分在原生与 CPU 模拟设备各核对 323 个张量、19706 个值。模型不验证芯片时序。连续缓存页在间隔较大的交替访问下仍会重复装载。

## P0.121　交替访存的双窗口

- [声明解析](../src/gpu/blocks.rs) 为 `BlockRead` 和 `BlockWrite` 增加常量参数 `windows`。原写法默认为 1，2 表示两个等分窗口。其他值或运行时参数当场报错。`BlockUpdate` 继续只用一个读页和一个写段。
- [AIV 生成代码](../src/gpu/blocks/staging.hpp) 在缺页时替换最近最少使用的窗口。写入先检查是否已在任一待写段内，再判断是否顺序追加，避免交界地址被后一次冲刷覆盖。总缓冲、主机参数、线程映射和其他后端不变。
- [实测方法与表格](gpu-compiler-tasks.zh-CN.md#44分块读改写和后续优化) 用同一份蝶形源码生成两组代码。2048 点末级单核模型读取 8396800 → 24576 字节，输出均为 16384 字节。测试还覆盖非法窗口、相邻待写段、驱逐后覆盖、尾部哨兵、混合基和倒序分核。此处不推断实卡加速比。

## P0.122　一般复数特征分解

- [eig、eigvals](../libraries/TorchSharp/Eig.csxx) 使本次扫描的 `torch.linalg` 达到 48/48 声明，每个目标核对 180 种调用。支持实数和复数单、双精度矩阵批次。输出为同精度复数，特征向量按列单位化。按 [PyTorch 的 eig 约定](https://docs.pytorch.org/docs/2.14/generated/torch.linalg.eig.html) 不要求返回顺序和相位相同。
- [共享内核](../libraries/TorchSharp/Kernels.Eig.Shared.csxx) 先用复数旋转约化成 Hessenberg 矩阵，再做隐式单移位 QR。每 12 次尝试一次例外移位，每个末端最多 96 次。旋转做一次模长修正，两个对角元采用方向相反的增量。按列倒序回代，复用已经消耗的上三角列，避免再申请整个矩阵。算法参阅 [LAPACK ZLAHQR](https://github.com/Reference-LAPACK/lapack/blob/master/SRC/zlahqr.f) 和 [ZTREVC](https://netlib.org/lapack/complex16/ztrevc.f)。
- `eigvals` 在不记录梯度时省去 Q 和回代。反向对依赖相位的损失报错，通过实数分块求解共轭转置系统。特征向量梯度要求单根，接近缺陷矩阵时仍会病态。单精度设备路径每个矩阵回读一个状态，双精度走主机。A2/A3 的每核分块缓存 16384 字节，每个逻辑线程负责一个矩阵。
- [测试](../tests/gpu/TorchEig.csxx) 覆盖共轭根、循环置换、跨量级缩放、重根迹梯度、非有限输入和版本冲突。`general_spectra` 使用双精度参照谱，双向核对最近距离，同时检查特征方程、列范数和不受排列或相位影响的损失与梯度。原生和 CPU 模拟设备各 164 个张量、4924 个值。最大绝对误差 1.53e-5 出现在约 73.83 的平方和。A2 生成代码模型额外核对 513 个批次的尾部、空 Q 指针及 7、17 阶稠密复数矩阵。

## P0.123　正交多项式、熵与可选输出

- [12 种多项式](../libraries/TorchSharp/Kernels.Orthogonal.Shared.csxx) 共用三项递推。切比雪夫多项式在区间端点直接求值，区间内部的高次项用三角恒等式。[NIST DLMF `18.9](https://dlmf.nist.gov/18.9) 和 [`18.5](https://dlmf.nist.gov/18.5) 给出递推与显式表达式。整数输入提升为 float32，双精度在主机计算。参数和阶数可广播。非有限阶数及正向超出 int32 的阶数返回 NaN，避免无效转换和长时间循环。多项式不追踪梯度。`entr` 单独实现零点、负数和梯度，补齐 `sigmoid` 与 `sigmoid_` 别名。
- [测试](../tests/gpu/TorchPolynomials.csxx) 检查带空洞的 `out`、与原参数别名、调整输出尺寸、非浮点输出拒绝、端点和熵边界。`orthogonal_polynomials` 在原生和模拟设备各核对 60 个张量、2213 个值。原生最大绝对误差 0.0625 位于 −802866.375，约为该位置 float32 的一个相邻间距。模拟设备最大绝对误差 3.58e-7。
- [声明扫描器](../examples/gpu_api.rs) 统一可选参数等号两侧间距，保留字符串字面量的内部空格与等号。重新比对仅改变这 12 个多项式的匹配判定。`torch.special` 的 29 条声明在六个目标各核对 86 种实参与具名调用。

## P0.124　Gamma 函数族和 Hurwitz ζ

- [公开方法](../libraries/TorchSharp/Gamma.csxx) 补 28 条声明。`GammaMap` 把输入和可选第二个参数声明为只读，输出只写。单精度进入设备，半精度和 BF16 在支持的调用上先提升为单精度。双精度走主机。`lgamma`、`digamma`、`polygamma`、`mvlgamma` 支持原地和高阶梯度。按 [PyTorch special](https://docs.pytorch.org/docs/2.14/special.html) 接口，两个正则化不完全 Gamma 和 ζ 的反向只实现第二参数。第一参数求导报错。
- [计算体](../libraries/TorchSharp/Kernels.Gamma.Shared.csxx) 采用 [Gamma 反射](https://dlmf.nist.gov/5.5)、[Stirling 展开](https://dlmf.nist.gov/5.11)、[ζ 的 Euler–Maclaurin 尾项](https://dlmf.nist.gov/25.11)、[上侧连分式](https://dlmf.nist.gov/8.9) 和[大形状参数的统一展开](https://dlmf.nist.gov/8.12)。不完全 Gamma 两侧分别求小尾部。FP32 在大形状过渡区保留 `log1p` 舍入点。`a=10⁸` 时先消去低位再舍入，会与 PyTorch FP32 差约 6.95e-5。连分式和级数设迭代上限，未收敛返回 NaN。
- [独立检查](../tests/gpu/TorchGamma.csxx) 用超过 46 位的 mpmath 值验证双精度小尾部和大参数过渡，另查版本、设备驻留、正负零与极点。`gamma_functions` 和 `incomplete_gamma` 在两条路径各核对 88 个张量、1886 个值。最大 `|误差|/max(1,|参考值|)` 为 3.5e-6。最大绝对差出现在 −3 的三伽马函数，参考实现用有限精度正弦在极点得到约 7.31e31，差一个双精度相邻间距。判定仍用原有的相对和绝对阈值。

## P0.125　昇腾 A2/A3 单次舍入乘加

- [CSharpX 设备实现](../src/gpu/builtins/fma.csxx) 保留 24×24 位乘积。将两个有效数的最高位对齐到位 62，保留移出部分是否非零，抵消后重新规格化，一次舍入到最近偶数。处理相反无穷、零乘无穷、同号零、溢出抵消和次正规数。语义参照 [CUDA 12.6 单精度数学函数](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-math-api/cuda_math_api/group__CUDA__MATH__SINGLE.html)。
- [生成代码验证](../tests/gpu/fused_aiv.cpp) 组合 26 个绝对值与 8 种符号，另加 25 万个随机三元组和 25 万个乘积抵消样例。每种编译模式各 640608 个输入，Clang 的 `-ffp-contract=off` 和 `fast` 均与 `std::fma` 逐位相符，NaN 仅检查类别。NVIDIA 的 PTX 检查保留 `fma.rn.f32`。这项验证不包含芯片执行时间。

## P0.126　同一份 double 内核在三个昇腾目标执行软件运算

- [设备算法](../src/gpu/builtins/soft64.csxx) 将有效数对齐到第 62 位。乘法保留 106 位乘积的信息，除法用 53 轮生成额外舍入位与余数，取余按 11 位分组精确归约。次正规结果直接按最终位宽舍入到最近偶数。比较单独表示无序，位转换保留 NaN 载荷及零的符号。覆盖基本算术和转换，尚未覆盖全部双精度超越函数。
- [生成器](../src/gpu/soft64.rs) 让主机保持原 ABI。SIMT、A2 和 A3 在设备端传递 64 位编码，CPU 和 NVIDIA 仍用原生双精度。`cudaSetDoubleForDevice` 与 `cudaSetDoubleForHost` 在 CPU 和昇腾上都保持位模式。昇腾直接返回 801 的方法由 37 个降至 35 个。`gpu plan` 的 `launch_abi.<name>.software_fp64` 包括私有被调函数内的运算。
- [表达式模型](../tests/gpu/soft_double.cpp) 对 CPU、昇腾 SIMT、A2、A3 各核对 315,876 对输入，包括 26 种输出。另有 [DMA 调度测试](../tests/gpu/binary64_block.cpp)。[端到端精度工具](../tools/verify_gpu_precision.py) 在 CPU 后端通过 131,750 对输入共 1,054,000 个结果。原生和 CPU 各通过 517,383 个 FP32 及 256,007 个 FP64 转换输入。NVIDIA SM80 PTX 已检查双精度加、乘、除。未在 NVIDIA 或昇腾芯片上运行，软件路径的性能待测。

## P0.127　A2/A3 的 tgammaf 与 lgammaf

- [CSharpX 算法](../src/gpu/builtins/gamma.csxx) 用 1/Γ(1+r) 的局部级数和递推计算有限区间内的 Γ。大参数的 log|Γ| 使用 Stirling 展开，反射时先缩到距离整数最近的区间，再乘 π。特殊值按 [CUDA 12.6 单精度接口](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-math-api/cuda_math_api/group__CUDA__MATH__SINGLE.html) 处理。级数参照 [DLMF 5.7](https://dlmf.nist.gov/5.7)。
- [隐式依赖](../src/gpu/check.rs) 从每个调用者指向对应的软件运算函数，进入叶子优先排序。[发射前](../src/gpu/tile/helpers.rs) 只恢复已使用方法的依赖。`tgammaf` 的使用不会带入 `lgammaf` 反射分支，纯 `fmaf` 也不需要软件双精度。
- [模型](../tests/gpu/gamma_scalar.cpp) 为两个函数各产生 117,490 个输入，与主机双精度求值再转单精度对照。对 NaN 核对类别，对符号零和无穷核对位模式。有限非零容许 1 ULP。本机最大距离均为 0 ULP。当前 [MATH](../src/gpu/check.rs) 声明的 47 个函数可在五个目标编译，范围限于当前表。CANN 的真机编译、执行和时延需单独评估。

## P0.128　A2/A3 上不返回旧值的跨网格原子操作

- [约束分析](../src/gpu/atomic.rs) 只放行可证明不读取旧值的 int 加、减、最小、最大和 float 加。使用 [SetAtomicAdd](https://www.hiascend.com/doc_center/source/zh/CANNCommunityEdition/910beta3/API/ascendcopapi/atlasascendc_api_07_0210.html)、[SetAtomicMin](https://www.hiascend.com/doc_center/source/zh/CANNCommunityEdition/82RC1alpha001/API/ascendcopapi/atlasascendc_api_07_0285.html) 和 [SetAtomicMax](https://www.hiascend.com/doc_center/source/zh/CANNCommunityEdition/82RC1alpha001/API/ascendcopapi/atlasascendc_api_07_0284.html)。传输参照华为的[非对齐写回说明](https://www.hiascend.com/zh/developer/techArticles/20250627-1)。[CSharpX 例子](../examples/GpuAtomicScatter/Kernels.csxx) 展示两个流和独占收尾共用嵌套辅助函数。
- [并发模型](../tests/gpu/atomic_dma.cpp) 分别模拟 1、2、7、32 核，每组运行两个网格，检查 49,188 次四字节传输、三维索引、屏障顺序、写回模式复位、边界保护字与收尾旧值。含 9 类拒绝用例。CPU 后端双流示例通过。四个硬件目标各 64/64 探针通过，NVIDIA SM80 已检查 433 个 PTX 入口。型号相关的指令兼容性、极值和竞争行为仍须在真机执行。

## P0.129　Bessel、Airy 和稳定的缩放值

- [16 个 special 入口和 i0 原地更新](../libraries/TorchSharp/Bessel.csxx) 把 `torch.special` 声明匹配数提高到 53/53。`i0`、`i1`、`i0e`、`i1e` 通过组合张量运算保留二阶图，`I1(x)/x` 在原点取极限 1/2。`modified_bessel_i0` 和 `modified_bessel_i1` 和其余十个带 `@out` 的函数不跟踪梯度。对跨步、同存储、零长输出重建分别做了检测。
- [CSharpX 共享实现](../libraries/TorchSharp/Kernels.Bessel.Shared.csxx) 的设备端用 `BlockRead`、`BlockWrite` 和 FP32。主机保留 Double 精度，单精度振荡项按输入精度化简相位。小参数使用 [Bessel 展开](https://dlmf.nist.gov/10.8)、[修改型展开](https://dlmf.nist.gov/10.31) 和 [Airy 级数](https://dlmf.nist.gov/9.4)。大参数先分离 [J/Y 的振幅和相位](https://dlmf.nist.gov/10.17)、[I/K 的指数因子](https://dlmf.nist.gov/10.40) 及 [Ai 的两个分支](https://dlmf.nist.gov/9.7)，直接求缩放值以避免先溢出。
- [系数生成器](../tools/generate_bessel.py) 使用 mpmath 的 58 位十进制精度和 48 个 Chebyshev 节点，分别按单、双精度截断。运行 `python3 tools/generate_bessel.py --check` 可复核系数。运行时是 Clenshaw 递推，无 Python 依赖。若编译器加入乘加收缩，请保留显式窄化位置，尤其在 `Ai(-x)` 的相位、零点附近和 8 附近切换区对照误差。
- PyTorch 2.14 本机 ARM64 CPU 的 BF16 `i0e(0)` 在标量尾部为 0.9921875，在向量区为 1。CSharpX 对 Half、BFloat16 统一采用 FP32 运算后舍入。短输入同时检查上游原始值与提升精度值之间的差距，长输入直接对照上游。`bessel_functions` 两条路径各 140 个张量、8,416 个值，最大 `|误差|/max(1,|参照|)` 为 1.68e-6。最大绝对差 1.56e290 来自 `I0(709)`，参照值约 1.23e306。
- [专项测试](../tests/gpu/TorchBessel.csxx) 同时验证驻留、类型检查、缩放渐近值和导数。四个硬件目标通过生成检查，SM80 检查 434 个 PTX 入口。真机的三角函数误差、次正规数刷新和吞吐量仍待实测。

## P0.130　任意位宽移位和整数公因数

- [Bitwise.csxx](../libraries/TorchSharp/Bitwise.csxx) 先按 `result_type` 选择位宽，零维标量按目标整数类型窄化后再参与计算。支持 UInt8、Int8、Int16、Int32、Int64，同类型内核重用设备上的输入。混合类型转换和部分非连续视图仍可能通过主机。
- [共享实现](../libraries/TorchSharp/Kernels.Bits.Shared.csxx) 按块声明两个只读区和一个不重叠写区。行或标量广播只读取实际长度。负移位和越宽移位须在生成 LLVM 移位之前分支，左移使用无符号数，右移按源值符号扩展。不能改用 C# 默认的移位计数掩码。
- `gcd` 和 `lcm` 通过无符号绝对值避免对 Int64 最小值直接取负。小整数的绝对值在输入宽度内截断，Int8、Int16 最小值可能留负号。用余数来源追踪最终符号，`gcd(-128,127)` 对 Int8 返回 -1。`lcm` 先除后乘，32、64 位在截断后取绝对值。编译器应保持无符号除法、余数和环绕乘法，不能添加 `nsw` 或 `nuw`。
- [回归用例](../tests/gpu/TorchIntegerBits.csxx) 检查设备驻留、同一张量读写、共享存储的两列、部分重叠拒绝、空广播与越宽移位。`integer_bits` 在原生和 CPU 模拟设备上各对照 PyTorch 134 个张量、3,458 个值，逐整数完全相同。

## P0.131　按存储位处理 IEEE 边界

- [三种字宽的设备入口](../libraries/TorchSharp/Kernels.Ieee.Shared.csxx) 直接处理 16、32、64 位数据。FP16 和 BF16 用不同的指数及尾数掩码。复制符号、相邻浮点数、忽略单侧 NaN 的极值、阶跃和无穷替换均无需设备浮点运算。双精度路径也保持驻留，避免硬件对次正规数的冲零。
- [接口与原地更新](../libraries/TorchSharp/Ieee.csxx) 支持 `nan_to_num` 默认有限边界、显式正负无穷替换值和两个复数分量。`nextafter` 的起点导数在相等时为零，其余位置为一。`copysign` 的梯度在零点归零。PyTorch 2.14 的 `fmin/fmax` 对有限相等处平分梯度，在 NaN 处两边都得上游梯度。`heaviside` 在请求反向时抛错。
- [专项用例](../tests/gpu/TorchIeee.csxx) 通过独立的十六进制字面值核对双精度相邻值、负零、原地更新和异常。`tools/verify_torchsharp.py --group ieee_words` 在原生及 CPU 模拟设备上各检查 113 个张量的 4,431 个数值和位模式，差值为零。NaN 只比较类别。SM80 静态验证 442 个 PTX 入口。数据驻留和编译结果不能证明设备端实际带宽。

## P0.132　尾数分解与整数指数缩放

- [CSharpX 入口](../libraries/TorchSharp/Exponents.csxx) 提供 `torch.frexp`、`torch.ldexp`、`torch.ldexp_` 和对应实例方法。[六个设备内核](../libraries/TorchSharp/Kernels.Exponents.Shared.csxx) 按 16/32/64 位存储分组，每次分解保留两个输出的生命周期。已有 Int32 指数直接参与后续计算，其他整数指数先窄化，可能通过主机。折叠两个输出的生产者时必须检查两个消费者，尤其是反向图保存的指数。
- 实数浮点底数配整数指数时直接调整偏置指数。移位前处理 Int32 极值、零、无穷和 NaN，对次正规数先正规化，再按中点和最低保留位做一次最近偶数舍入。`0.125 × 2^1024` 在 Double 中仍有限。整数底数配整数指数则走默认浮点类型的乘法，保留 `0 × inf` 返回 NaN 的行为。非整数指数用 `exp2` 和乘法保留梯度。
- PyTorch 2.14 的 `frexp` 反向除以默认浮点类型下的 `2^exponent`，与把上游梯度直接交给精确位移会有差别。`exp2` 反向先在输入类型舍入梯度乘积，再用计算精度下的 `ln(2)` 相乘。优化不能把系数预先转成 Half。
- [全位模式测试](../tests/gpu/TorchExponents.csxx) 遍历 Half 和 BF16 各 65,536 个编码。非 NaN 输入逐位恢复，NaN 比类别。另测指数被用户改写后反向拒绝、超宽指数与同流设备驻留。`binary_exponents` 原生和 CPU 模拟设备各对照 47 个张量、3,373 项，最大绝对误差 1.11e-16。四个设备目标生成检查通过，SM80 共核查 448 个 PTX 入口。

## P0.133　对数和与双精度幂

- [布尔选择](gpu-compiler-tasks.zh-CN.md#41标量辅助函数进入-tile-ir) 允许同一个 Tile 函数根据启动参数决定对数底数。[实数计算](../libraries/TorchSharp/PairMath.csxx) 先提取较大项，使用 `log1p` 保留较小项。相等的无穷输入直接返回同号无穷。前向和普通反向各有一个 FP32 设备入口，构建高阶导数图时保留组合公式。
- [复数计算](../libraries/TorchSharp/ComplexExponents.csxx) 由实部选择基准，保留基准项相位所在的周期，分开处理两侧同为负无穷或正无穷的情况。`logaddexp2` 只接受实浮点结果。`float_power` 固定提升到 Double 或 ComplexDouble，原地更新要求目标已有所需精度。复数张量幂独立处理零底数及共轭导数。
- [实数样例](../tests/gpu/TorchLogPairs.csxx) 覆盖极端输入、驻留、混合二阶导数和原地幂更新。`log_pairs` 两条路径各 65 个张量、595 个值，最大归一化差值 1.52e-7。`complex_arithmetic` 与 `tensor_powers` 合计 208 个张量、5,224 个值，两条路径最大归一化差值 3.52e-7。静态检查包括 346 个库入口、218 个 Tile 和 452 个 SM80 PTX 入口。四个硬件目标均通过 65 个编译探针。

## P0.134　跨进程信号量、异步回调和图快照

- [导入层](../runtime/gpu/DrmSync.csxx) 对照 [CUDA 12.6 外部资源约定](https://docs.nvidia.com/cuda/archive/12.6.3/cuda-runtime-api/group__CUDART__EXTRES__INTEROP.html) 和 [Linux DRM syncobj](https://docs.kernel.org/gpu/drm-mm.html)。先探测动态库、符号及渲染节点能力，再执行 `drmSyncobjFDToHandle`。失败后调用方保有原 FD，成功后每个导入持有独立的 DRM 文件和句柄。这里不对普通 Vulkan FD、单次 sync_file 栅栏、图形内存或厂商间缓存一致性作保证。
- [批处理](../runtime/gpu/ExternalSemaphores.csxx) 先核对所有键、数量、重复项、标志和时间线值。向上对齐到 8 字节后保存每项的强引用和 64 位数值。CPU 直接执行，昇腾用 [aclrtLaunchHostFunc](https://www.hiascend.com/doc_center/source/zh/canncommercial/900/API/runtimeapi/aclcppdevg_03_1959.html) 排入流。回调只用原生数据和 DRM，最后一次原子写发布完成状态。宿主在设备、流和提交序号都匹配时报告异步错误。销毁仍在使用的句柄返回 600。生产者必须能独立运行，避免等待自身工作线程。
- [图参数](../runtime/gpu/GraphData.csxx) 深复制两个数组。[通用 V2 节点](../runtime/gpu/GraphGeneric.csxx) 和专用入口共用校验。替换时先拷贝再释放，允许将 GetParams 的结果传回 SetParams。可执行图固定数量。昇腾用 `cudaStreamBeginCaptureToGraph` 走显式图，原生 RI 捕获拒绝复用单次回调包。
- 编译器下一步可在动态导入表里按 `(library, EntryPoint, calling convention, ABI signature)` 合并完全相同的声明。现在两份相同的 `csharpx_close_fd` 或两份同库同入口的 `aclrtSynchronizeStream` 会触发 CSXX2011。保留各个 CSharpX 声明的可见性和源码位置，只让 LLVM 声明及动态地址缓存共用。对同名但指针宽度、结构体按值传递、整数位宽或调用约定不同的声明，继续拒绝并给出两处位置。回归用两个类中的私有声明、同名不同库和冲突签名各一例。
- `cargo test --release --test gpu -- external_semaphores external_cuda_abi` 在 [调用侧](../tests/gpu/ExternalSemaphores.csxx) 使用真实文件描述符和 [模拟驱动](../tests/gpu/drm_sync.c)。独立的 [Linux 检查](../tools/verify_gpu_semaphores.py) 用 `drmSyncobjQuery` 在父进程核对点 4,294,967,299，二值对象用零超时确认已复位。无设备时跳过，不计真机通过。

## P0.135　离散采样、数值积分和缺失值归约

- [采样算子](../libraries/TorchSharp/Calculus.csxx) 复用切片、拼接和归约。`diff` 对布尔输入使用异或，零阶返回独立副本，阶数达到采样长度时只构造空视图及其梯度边。`gradient` 支持有符号的整数等距步长、按给定顺序的多轴、中心差分和一阶或二阶单侧边界。上游两个重载均标记为未实现，见 [TorchSharp 源码](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.PointwiseOps.cs#L940)。本库在单轴重载上使用 `OverloadResolutionPriority(1)`，让只传张量、步长或命名参数 `edge_order` 时保持无歧义，显式 `dims` 仍选多轴重载。
- 等距积分扣除两个半端点。变距积分对坐标做差，保持坐标反向边。`nanmean` 以整数统计有效元素，半精度除法前把计数提升到 Float32。只把 NaN 改成零，保留正负无穷。[反向](../libraries/TorchSharp/Autograd.csxx) 乘有效掩码，确保全缺失行中无穷乘零得 NaN。
- [专项用例](../tests/gpu/TorchCalculus.csxx) 核对非等距积分对两组输入的偏导、边界斜率、零阶副本、超长差分和 65,536 个半精度样本。`sample_calculus` 逐项对照四种实浮点格式以及布尔、整数和复数样本。原生与 CPU 模拟设备各通过 103 个张量、944 个值，最大绝对误差为零。

## P0.136　前缀极值、重复索引与宽类型归约

- [极值前向](../libraries/TorchSharp/Kernels.Prefix.Shared.csxx) 在 8、16、32、64 位存储字上决定胜者。整数把符号位翻转后比较无符号大小，浮点单独处理符号、零、无穷和 NaN。相等时取后者。SIMT 使用五次 `__shfl_up_sync` 同步传播值与列号，每 32 列传递一次胜者。末尾不足 32 列时全体线程仍参与同步。
- [反向](../libraries/TorchSharp/PrefixExtrema.csxx) 使用前缀索引的连续性。位置 j 只有在它第一次出现时成为胜者，后续若被替换就不会再次胜出。每个胜者负责一段上游梯度，其余位置写零。总工作量随元素数线性增长。构建高阶导数图时采用可记录的 `scatter_add`。非末轴若将索引整理为另一个连续副本，需要同时保留返回值的版本。
- [宽类型归约](../libraries/TorchSharp/Kernels.WideReduction.csxx) 按最多 512 个元素拆分。输入为 Bool、Byte、Int8、Int16、Int32、Int64 或 Float64。后续轮次按行处理临时数组，交替复用两个工作区。无符号加法保留模 2⁶⁴ 的低位。双精度均值只在最终输出除以原始长度。分段可能改变浮点舍入次序。
- [CSharpX 测试](../tests/gpu/TorchPrefix.csxx) 同时验证驻留、位级边界、跨组重复极值、非末轴改写、二阶反向和多轮整数溢出。[AIV 模型](../tests/gpu/prefix_block.cpp) 执行实际生成的 A2 和 A3 内核，在 1、3、7、32 个核心上逆序调度。`prefix_extrema` 在原生和 CPU 模拟设备各检查 73 个张量、14,802 个值，最大绝对误差为零。SM80 汇编检查覆盖 464 个入口。模型和 PTX 检查不提供真机性能数据。

## P0.137　有序查找、排序索引与条件缓冲区

- [统一入口](../libraries/TorchSharp/Search.csxx) 对一维边界重复使用整表，批量输入按查询所在行选择边界。先按维数和标量规则提升类型。`searchsorted` 允许插入到末端，设备索引的上界必须记录为 `width + 1`。达到 Int32 上限时不附加证明。`argsort` 产生的上界为 `width`，写入索引或共享别名后失效，用户传入的排序索引须先检查范围。
- [四个存储宽度](../libraries/TorchSharp/Kernels.Search.Shared.csxx) 分别生成输入、查询、可选排序索引和三个互斥输出区。校验表长度时读取同一组布尔参数，未选输出允许空指针。整数按符号位次序比较，浮点按位区分无序、相等和严格大小。普通查找越过无序项，成员判定对 NaN 返回假。
- [实测调用端](../tests/gpu/TorchSearch.csxx) 核对 2⁵³ 附近的整数、二维边界、修改后的排序索引与设备下载次数。[AIV 模型](../tests/gpu/prefix_block.cpp) 交替传入三个不同的空指针组合，对照下界、上界和成员位图。`ordered_search` 两条路径各 69 个张量、642 个值，最大绝对误差为零。`torch` 和 `torch.Tensor` 合计 4,762 种实际调用写法通过六个编译目标。

## P0.138　直方图混合读写与跨核心原子更新

- **已实现的数据流检查。** [块分析](../src/gpu/blocks.rs) 新增 `BlockAtomic(int* p, int count)` 和 `BlockAtomic(float* p, int count)`，只和 `BlockRead` 或其他原子目标共存。对每个目标分别统计 `E::Load`、`E::Deref` 和作为原子调用第一参数的指针根。要求 `loads == updates && updates > 0 && derefs == 0`，再检查 [effects](../src/gpu/effects.rs) 只有 `READ | WRITE | ATOMIC`。只看读写位图会错误放过 `atomicAdd(p,p[0])`。传入的实际区间由五个后端的 host wrapper 在启动前查乘加溢出、非空、对齐和重叠。空分支长度为零，可以传空指针。原始指针所指的分配大小与索引界仍由调用方负责。
- **A2/A3 生成。** [跨函数验证](../src/gpu/atomic.rs) 只放行当前入口的直接 `BlockRead`，不把这个结论传给辅助函数。禁止局部地址、任意读写、私有栈、观察旧值、集合通信和资源句柄。[发射器](../src/gpu/emit.rs) 同时准备三个 4096 字节的输入窗口和一个 32 字节 VECOUT 槽。原子目标不分配读写缓存，也没有尾部 Flush。`gpu plan` 报 `ascend-atomic-dma`，block_plans 只计窗口，额外 32 字节从 `effects.atomic_dma_bytes` 计入 UB 预算。一个入口只分配一次更新槽，多种目标复用。`GridExclusive` 仍只适合独占整次启动的地址。
- **运行库与调用。** [同一份内核](../libraries/TorchSharp/Kernels.Histogram.csxx) 负责 Float32 区间和权重。直方图包含最右边界，重复边界选靠右的桶，`histc` 使用缩放公式。`bincount` 无权重时输入元素总数受 Int32 限制，先用 Int32 桶累加，再从同一条流转成 Int64。浮点原子顺序会改变末位。自动范围、动态桶数和其他类型仍可触发主机计算。`out` 返回独立句柄共享结果存储，`histogram(x,0)` 与 Roslyn 5.9 一样会发生枚举与整数重载歧义，非法零桶测试应传 `0L`。具名元组按位置绑定，`(max:2,min:-1)` 仍传 2、-1。Roslyn 警告 CS8123，前端可在元组上下文转换后对比每个显式标签与目标元素名称，并在标签位置给非致命提示，不能重排数值。
- **动态范围优化（下节实现）。** 对 `bincount` 增加基于整数设备归约的上下界检查。保持有符号比较，第一阶段每组输出一对 Int64 最小值和最大值，第二阶段归约到 16 字节。只回传这对数，再核对 `min >= 0 && max < int.MaxValue` 并分配结果。只有缓存携带版本号、精确最大值和非负证明时才能跳过同步。已有的 `IndexLimit` 只是上界，直接用它会把缺了尾部索引的结果错误补长。空输入、超过 2⁵³ 的整数、转置后切片和别名写入都需要单测。
- **验收。** [宿主模型](../tests/gpu/histogram_dma.cpp) 编译 A2、A3 实际生成的范围检查和内核，在 1、3、7、32 个核逆序运行。覆盖一字重叠、边界保护、重复键、空指针分支、NaN 和非零起点。`cargo test --release --test gpu -- block_atomic atomic_dma` 还覆盖反例。`histograms` 数值组两条路径各比对 93 个张量、701 个数值，最大绝对误差 2.22e-16。`torch` 和 `torch.Tensor` 分别以 3,137 和 1,672 种实参写法在原生和五个后端通过编译，含 `out (Tensor hist, Tensor bin_edges)`。SM80 PTX 汇编检查 471 个入口。厂商设备上的原子模式切换、调度与精度还需实测。

## P0.139　只回传生成输出形状所需的 16 字节

- [BoundsWords](../libraries/TorchSharp/Kernels.Bounds.csxx) 每个逻辑线程处理至多 256 个值，写入原始字编码的最小值和最大值。下一轮读取成对的 UInt64，继续按初始位宽和有符号性比较。`1 + (n-1) / 256` 避免了接近 Int32 上限时的加法溢出。遇到 NaN 就写入两个 NaN，避免后续分组误将非法范围变成有限值。窄有符号索引到最后一步才符号扩展。
- [调度](../libraries/TorchSharp/DeviceHistogram.csxx) 使用槽 0 收集切片，槽 1 与 2 交替存放局部结果。最后用 [ReadBounds](../libraries/TorchSharp/DisposeScope.csxx) 同步一次并回传两个 UInt64。条件为设备仍持有更新版本且原存储超过 16 字节。若主机本来就有最新数据，在主机读它。索引已经过范围检查，`BinCount` 可直接读取 8/16/32/64 位输入，无需回主机再转换 Int32。
- [数据量测试](../tests/gpu/TorchHistogram.csxx) 在模拟设备上对步长为 2 的 Int64 切片、Int16 计数和 66,667 个 Float32 的自动范围合计测得 48 字节。负索引、2⁵³ + 1 与 NaN 走拒绝路径。A2/A3 模型验证 3 轮归约与每轮尾部保护。两个 PyTorch 数值组在原生、模拟设备上各检查 162 个张量、1,343 个值，最大绝对误差 2.22e-16。五个后端核对 366 个源码入口，SM80 验证 472 个 PTX 入口。

## P0.140　外部内存的所有权、地址空间与一次性回调

- **支持范围。** [外部内存](../runtime/gpu/ExternalMemory.csxx) 实现 `cudaImportExternalMemory`、`cudaExternalMemoryGetMappedBuffer`、`cudaExternalMemoryGetMappedMipmappedArray` 和 `cudaDestroyExternalMemory` 的主机共享子集。NVIDIA 保持原生 [CUDA 12.6 导入和销毁协议](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__EXTRES__INTEROP.html)。Linux 的模拟器和昇腾需要可读写 [memfd](https://man7.org/linux/man-pages/man2/memfd_create.2.html)，带 [F_SEAL_SHRINK](https://man7.org/linux/man-pages/man2/F_GET_SEALS.2const.html)，并在检查文件封印之后重查长度。Darwin CPU 模型使用已取消链接的私有文件，生产端须保持文件大小。设备私有图形导出、平铺显存与 DMA-BUF 的缓存协议仍未实现。
- **编译器边界。** [平台封装](../runtime/csxx.c) 仅对接 `fstat`、`fcntl`、`mmap` 和 `munmap`。不要给 Darwin arm64 直接生成定长 `fcntl(int,int,int)` 调用，变参第三项与定长参数在这个 ABI 的传递位置不同。映射和解除映射的长度是 64 位无符号整数。检查 `ulong.MaxValue - 16` 处的偏移时用 `offset <= size && span <= size - offset`，先算加法会绕回。`CloseFd` 只发生在映射和设备注册都成功之后，失败时原 fd 仍由发送端持有。
- **内存视图。** 对每个存活区间登记实际设备指针和对应的原始主机指针。允许相邻区间，拒绝重叠，缓冲区和 mipmap 的释放函数分别验证所有权。每个 mip 层的行数据紧密排列，层占用向上对齐 128 字节。图像对象、数组描述、子视图、底层注册按这个顺序销毁。正在使用的导入返回 `cudaErrorNotReady`，解注册失败时须保留宿主映射，防止悬挂地址。设备重置时重试未完成的回滚。共享映射只保证本进程视图生命周期，生产端和消费端仍需要显式约定跨进程读写次序。
- **昇腾。** 遵循 [主机内存注册](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/11-02_host_memory_management.md) 和 [复制与填充接口](https://www.hiascend.com/en-sg/document/detail/en/CANNCommunityEdition/920/API/runtimeapi/docs/en/api_ref/11-03_memory_copy_and_set.md)。仅将映射出的设备地址传给内核。在 `CopyBytes` 和 `CopyRows` 先做指针种类、区间和捕获检查，再将别名还原为主机地址并清除方向码对应的位。两侧都是主机地址时，异步操作交给流回调。`UnmanagedCallersOnly` 的状态只存无托管引用的地址、长度、步长与填充值，提交失败由调用方释放，成功由回调释放。显式图每轮重新构造数据包，原生 RI 捕获拒绝一次性回调。复用已经释放的包会让第二次重放访问失效内存。
- **验收。** [共享文件测试](../tools/verify_gpu_external_memory.py) 在本机 CPU 上通过，独立生产端核对全部 8192 字节、513 个输出和共享文件位置。三个昇腾目标均通过 `--check-only`。[驱动替身](../tests/gpu/external_memory.c) 返回独立的设备地址并注入注册、获取别名、回滚、入队与注销故障。[回归](../tests/gpu/ExternalMemoryProbe.csxx) 覆盖两次图重放、原生捕获拒绝、单字节重叠与 mip 偏移。相关 22 项通过。静态路径表中昇腾所有重载均直接返回 801 的方法由 23 个减为 19 个，CPU 由 26 个减为 22 个。不能据此推算真机支持比例。

## P0.141　协方差和复数无穷范数中的精度边界

- **实现。** [Statistics.csxx](../libraries/TorchSharp/Statistics.csxx) 给 `torch` 和 `Tensor` 各补了 `cov`、`corrcoef`、`renorm`。`cov` 将每一行看作一个变量。设 `w=f*a`、`W=sum(w)`，中心化后计算 `X·(X*w)ᴴ`，有观测权重时用 `W-correction*sum(w*a)/W` 作除数，只有频数时用 `W-correction`。除数非正置为正零，以保留 IEEE 无穷和 NaN。权重校验会读取布尔标量，同步设备。复数相关系数分别裁剪实部与虚部。
- **给编译器的约束。** 扩展实数归约时将 `input_dtype`、`accumulator_dtype` 与 `output_dtype` 分开。先扩宽复数的两个分量再求模，与先求模再扩宽会差一个舍入步骤。CPU 反向参照 [PyTorch 的 renorm_backward 及 norm_backward](https://github.com/pytorch/pytorch/blob/main/torch/csrc/autograd/FunctionsManual.cpp)。`ComplexFloat32` 在求反向范数时扩宽到 `ComplexFloat64`，在构造并列最大值掩码时保持原始精度。以 `5+0.1875i` 为例，分别计算两个模，再把窄值扩宽比较，可能没有任何命中项。设备实数及复数 Float32 走原精度，低精度实数使用 Float32。
- **禁止错误的代数化简。** [RenormAdjoint](../libraries/TorchSharp/Statistics.csxx) 保留 `(dot/count)*mask` 的顺序。没有命中时，缩放行可能得到 `NaN`，被 `where` 选为原梯度的行保持原值。除非证明除数非零且两边有限，否则后端不可加 `nnan`、`ninf`、`reassoc` 或把乘零替换为条件写零。可在 GPU IR 优化前后检查转换节点、比较的两侧类型、除法与乘法顺序。不要从两个张量形状相同推导出数值精度相同。
- **梯度只在最后一次缩窄。** [PyTorch 的前向实现](https://github.com/pytorch/pytorch/blob/main/aten/src/ATen/native/Normalization.cpp) 把比例系数转回输入的实数分量类型再相乘。有限阶反向需要按累加类型合并直接梯度和范数梯度。将 `x=[1,-2,3]`、`p=2`、`maxnorm=1`、上游梯度全 1 的 FP16 用例加入转换优化测试，第二项应为 `0.343505859375`。分别转换再加会得到 `0.34375`。`maxnorm=0` 时全零行保留上游梯度，非零行按比例缩零。
- **版本依赖。** [RenormAdjoint](../libraries/TorchSharp/Statistics.csxx) 重新从输入计算范数。`Op.Renorm` 要检查输入版本，不需要读输出值。保留 [ValidateSaved](../libraries/TorchSharp/Reverse.csxx) 对其他节点的检查。`no_grad()` 下改输出后再 `sum().backward()` 应成功，改输入或在 `square()` 保存输出之后改它应拒绝且不留下部分梯度。保留空轴时输出和梯度可以为空。对空轴求无穷范数必须报错。
- **验证。** `statistics_and_renorm`、`renorm_precision` 和 `renorm_history` 在原生及 CPU 设备执行器分别与 PyTorch 2.14 对照 236 个张量、2964 个值。最大绝对误差分别为 `2.86e-6` 和 `1.67e-6`。含非连续、标量、空输入、复数、权重反向、非单位梯度、同值最大项与未缩放行。[独立测试](../tests/gpu/TorchStatistics.csxx) 另查 18 个非法输入。复数、部分类型转换及矩阵操作会使用主机路径。双卡数值仍待实测。

## P0.142　双批轴矩阵广播与反向保存值

- **取舍。** [TorchTiles](../examples/TorchTiles/Program.csxx) 的第 33 项用一个左向量乘四个预测头。两侧各重复不同批轴时，简单的批总数无法表达来源。采用 tile-rs 公开设计中保留运算语义的思路，把广播和转置留给后端选择。[对照实验](gpu-broadcast-validation.zh-CN.md) 单列训练及错误用例，不把它计成第 34 个 tile-rs 样例。
- **从签名到代码生成。** [Ops.csxx](../libraries/TorchSharp/Ops.csxx) 在计算逐批偏移之前选择 [四个批长度的矩阵入口](../libraries/TorchSharp/Kernels.BroadcastMatmul.csxx)。[类型检查](../src/gpu/check.rs) 接受三种元素类型、四种末轴布局。主机参数先验非负与广播兼容，再验每侧实际存储的大小、地址回绕、输出重叠和对齐。不能用 `max(0,1)` 算广播维。空输出不解引用，空 K 写正零。
- **计算。** [MatrixPlan](../src/gpu/tile/matrix.rs) 的 `batch_shape_args` 记录两个操作数的轴长参数号。SIMT 与 MMA 共享批索引循环，独立 MLIR 循环在 `cf.assert` 校验通过后执行 `divui/remui`。A2/A3 通过 [AscendMm](../runtime/gpu/AscendMm.csxx) 传入逻辑四维形状、元素步长与实际存储形状。按 [aclnnMatmul](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/aolapi/context/ops-nn/aclnnMatmul.md) 查询工作区，再提交到原流。同步之后释放临时资源，保留最早的非零状态。
- **FP64。** 全量 PyTorch 对照暴露出 `cholesky_solve` 的反向会用到 `[2,3]` 与 `[2,1]` 批前缀。原先把 FP64 也列为未支持会拦截该用例。新增 [独立的 CSharpX 双精度实现](../libraries/TorchSharp/Kernels.BroadcastMatmul64.csxx)，从输出坐标和单例标志重建两个输入的实际地址。CUDA 走双精度 SIMT，昇腾的 `launch_abi.software_fp64` 为真。A2/A3 走分块 DMA，计划使用 9,216 字节缓冲，不经过 `aclnnMatmul`。在[主机模型](../tests/gpu/broadcast_double.cpp)检查 6 种前缀、4 种布局、空 K 及保护字。PTX 验证器独立检查双精度入口内的乘加精度。没有由此推断厂商硬件的速度或数值结果。
- **训练。** [SaveBatchOperand](../libraries/TorchSharp/Autograd.csxx) 在逻辑广播后用零代表重复轴的步长。对于非空的两个批轴，若 `outerStride % inner == 0 && outerStride / inner == innerStride`，可按同一视图线性访问原批次。否则 PyTorch 2.14 将展开的前缀合并为单个批轴时需要复制。CSharpX 在对侧求导需要该操作数时只保存未扩展的原值，以恒等梯度边保留高阶导数。物理转置可按底层连续顺序复制再恢复视图。原始稠密视图仍受[版本检查](../libraries/TorchSharp/Reverse.csxx)约束。矩阵反向不读输出的元素值。未改变其他算子的通用版本规则。
- **实测边界。** `[2,1,3,5] @ [1,3,5,7]` 在 CPU 设备执行器上，前向与两个反向矩阵入口由各 6 次变成各 1 次。训练前向另有 2 次流内复制。`LiveDeviceBytes` 增量为 1044，等于输出 504 加两份输入 120 和 420。`no_grad()` 下只有输出分配和 1 次提交。零次主机传输与零次打包仅指已驻留的这次前向。[历史测试](../tests/gpu/TorchBatchHistory.csxx) 核对一次只修改一侧或输出、无梯度推理和单侧求导。[主机替身](../tests/gpu/ascend_abi.c) 检查四维布局、非零基址、两种故障和清理。所有数字均不包含真实设备性能。
