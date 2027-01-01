# 同一份 CSharpX 的两批次维矩阵广播验收

本次只验收一条路径。以 [TorchBatchBroadcast](../examples/TorchBatchBroadcast/Program.csxx) 为入口，调用 [TorchSharp 源码库](../libraries/TorchSharp/Ops.csxx)，经过 [GPU 类型检查](../src/gpu/check.rs) 和 [MatrixPlan](../src/gpu/tile/matrix.rs)，最后进入所选后端。矩阵实现为 `548ba95`，从 TorchSharp 工程生成绑定后接入驱动替身的测试为 `42964df`，训练保存值与回归为 `ee836c9`，FP64 路径为 `2e61cd3`。`282238b` 补齐了 `renorm` 在前向之后修改值的版本测试。本机为 Darwin arm64，**NVIDIA 和昇腾真机验收为 0/2**。没有实测厂商算子的精度、显存峰值、时序或吞吐。

## 为何选这一步

- [tile-rs 公开示例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)的矩阵运算保留了输入布局和形状。CSharpX 可据此在同一个前端决定类型与参数顺序，按目标选择 SIMT、MMA 或厂商算子。设计依据与其余参考见[阅读记录](gpu-references.md)。没有运行 tile-rs 的私有代码生成器。
- [TorchTiles](../examples/TorchTiles/Program.csxx) 在 `no_grad()` 下运行 33 个推理样例。输入由 CPU 确定性生成后移至指定设备。`Check` 会检查编号、非空与有限值，并可导出形状和数值。真正的逐元素对照由 [verify_gpu_tiles.py](../tools/verify_gpu_tiles.py) 独立完成。第 5 项是普通矩阵，第 7 项用转置权重，第 33 项由一个左向量共享四个预测头。三者都不检验两边各自只重复一个批轴的反向传播。
- 原先的两个批总数只能表示相同批次或整侧复用。`[2,1]` 与 `[1,3]` 需要组合出 6 个批次。旧实现把每次乘法拆成 6 次带偏移的矩阵提交。这里直接保留两个批坐标。无须新增 TorchSharp 方法名，即可检验从用户调用到设备布局、错误、梯度的整条路径。

## 验收约定与实际行为

| 验收点 | 预期和本地实测 |
|---|---|
| 调用 | 按 TorchSharp `8f4def0` 的[静态方法](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.BlasAndLapackOperations.cs#L295)和[实例方法](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.LinearAlgebra.cs#L171)核对 `torch.matmul(Tensor input, Tensor target)` 与 `Tensor.matmul(Tensor target)`，包括具名实参。两者都返回新张量。这个版本没有 `matmul_`。`bmm` 仍要求同批数的两份三维张量。 |
| 形状与数据 | 将 `[3,1,3,5]` 的左输入按第 0 轴切掉首片。`[2,1,3,5] @ [1,3,5,7] → [2,3,3,7]`。逐个核对 126 个 FP32 输出、45 个左梯度和 105 个右梯度，切掉的 15 个元素梯度为零。输入内容不变。 |
| 布局和类型 | 非空双批轴部分广播使用相同类型的实数矩阵。FP32、FP16、BF16 走矩阵 tile，FP64 走独立的 CSharpX 内核。稠密输入可直接借用，末两轴任一侧转置或同时转置可保留物理布局。低秩输入按前导 1 对齐。其他非连续视图可能先打包。带行填充的二阶梯度用例不承诺免打包。 |
| 边界与错误 | 批长度 0 和 1 广播得到 0。空批、空 M/N 无输出元素，K 为零的非空结果全部为零。冲突的外批或内批、K 不同、混合 dtype、Bool、四维 `bmm` 都抛参数异常。非空双批轴部分广播的整数设备调用抛 `NotSupportedException`，不提交矩阵。实测 Int64 显式 `cpu()` 后可以计算。底层启动器还拒绝负轴、乘积溢出、地址回绕、未对齐及输出与输入部分重叠。 |
| 一阶及二阶导数 | `dA = G @ Bᵀ` 沿 A 重复的轴求和，`dB = Aᵀ @ G` 沿 B 重复的轴求和。非均匀种子、切片回填、原输入和混合二阶导数均与 PyTorch 2.14 CPU 对照。矩阵乘本身不会原地修改输入。 |
| 前向后的就地写入 | [版本测试](../tests/gpu/TorchBatchHistory.csxx) 分别修改左、右或输出。两侧都需复制时三种操作均成功。只有一侧需复制时，修改另一侧且反向依赖其值会报错。7 次按前向原值计算梯度，另 2 次拒绝且没有提交部分梯度。此结论限于受测布局与写入方法。 |
| 矩阵调用 | 在 CPU 设备执行器比较 `a320cf2` 与当前实现。旧的 `Matmul`、`MatmulT`、`MatmulLeftT` 各 6 次。现在 `BroadcastMatmul`、`BroadcastMatmulT`、`BroadcastMatmulLeftT` 各 1 次。**18 → 3 只统计矩阵入口**。反向求和、切片收集、内存复制和厂商内部调度另计。 |
| 数据移动 | 两侧已驻留的本例在训练前向的 `Uploads`、`Downloads`、`DevicePacks` 增量均为零。`Dispatches` 增量为 3，含 1 次矩阵提交与 2 次设备内复制。`LiveDeviceBytes` 增量为 1,044，包含输出 504 和两份未展开的输入 120、420。若重复为 6 批，单是输入就需 1,200 字节。`no_grad()` 用例只分配 504 字节输出、提交 1 次。此数值来自 CSharpX 作用域计数，不含厂商工作区。 |

前向广播的通用形状规则参照 [PyTorch 2.14 matmul](https://docs.pytorch.org/docs/2.14/generated/torch.matmul.html)。[Autograd.csxx](../libraries/TorchSharp/Autograd.csxx) 在对侧需要梯度且广播后的批步长无法合并成等差序列时，保存未展开的矩阵。保存过程有恒等梯度边，避免切断二阶求导。[Reverse.csxx](../libraries/TorchSharp/Reverse.csxx) 只对该路径检查反向依赖的输入版本。其他算子保留原来的版本检查。高于两条批轴的部分广播仍可能逐矩阵发射，打开跟踪能看到 `CSXX_MATMUL_OFFSETS`。其他算子、复数分解和宽类型可能使用主机数据，不能由该样例推论整个框架全程在设备上。

## 后端证据

| 目标 | 选用的实现 | 本机可证实的范围 |
|---|---|---|
| 原生 CPU | CSharpX 数值循环 | 实际运行、数值与梯度对照 |
| `--backend cpu` | 生成的主机循环和显式设备内存模型 | 实际运行、形状、数值、梯度、错误、复制计数和提交顺序。逻辑 `CUDA` 设备名不会把这条路径变成 NVIDIA 执行 |
| `nvidia` | FP32 和 FP64 使用 SIMT。指定 SM80 及以上时 FP16/BF16 计划选择 MMA | 类型检查和生成。宿主模型执行 108 个 SIMT、72 个 MMA 广播样例。Clang 用 CUDA 12.6 头文件对 SM75、SM80 分别生成并核对 489 个 PTX 入口，包含其他项目。单独检查双精度入口的 FP64 乘加指令和参数位宽。未运行 nvcc、ptxas 或 NVIDIA 设备 |
| `ascend` | 950PR/950DT 的 SIMT 计划 | 生成设备源与启动器。宿主模型执行 108 个广播样例。未运行 Bisheng 或昇腾设备 |
| `ascend-a2`、`ascend-a3` | 两者共用 A2 代码生成配置。三种 tile 存储类型用四维 ND 描述符调用 [aclnnMatmul](https://www.hiascend.com/document/detail/en/CANNCommunityEdition/920/API/aolapi/context/ops-nn/aclnnMatmul.md) | 静态映射和主机绑定测试。用[替身](../tests/gpu/ascend_abi.c)核验 3 种存储 × 4 种转置、非零偏移、保护字、流、错误与清理。低精度采用独热行选取原始位，未模拟 CANN 舍入。未加载真实 CANN |
| 独立 MLIR | 标准方言降至本机 LLVM | 108 个广播样例经编译并在本机执行。使用 64 位 `index`，对容量和批次范围做断言。该路径用于数值参照 |

**双精度单独验证。** [BroadcastMatmulDouble](../libraries/TorchSharp/Kernels.BroadcastMatmul64.csxx) 保留 FP64 乘法和累加。CUDA 生成 SIMT，昇腾 950 生成使用软件双精度的 SIMT，A2/A3 生成使用同一套软件双精度的分块 DMA 代码，计划缓冲大小为 9,216 字节。该内核不使用矩阵 tile、MLIR 矩阵参照或 ACLNN。用 [C++ 主机模型](../tests/gpu/broadcast_double.cpp) 执行五个目标生成的计算体。每轮按位核对 6 种批前缀 × 4 种转置和 1 个空 K 案例，各含 126 个输出，网格只有 24 条逻辑线程。A2/A3 分别在 1、3、7、32 个模拟核上逆序执行，检查越界、重复写、尾部保护值和空 K 零读取。CPU 额外经过完整启动器，拒绝空输入指针、部分重叠、负数、乘积溢出，接受空输出。厂商目标的模型移除了厂商头文件和启动器，只检验逻辑与数值。

[AscendMm](../runtime/gpu/AscendMm.csxx) 送出逻辑形状、步长和物理存储形状，采用 `KEEP_DTYPE`。工作区查询及执行失败分别注入 872、873，验证原始状态传播、借用流存活与临时对象释放。两段式 API 的可用性和精度需要在部署版本上实测。纯矩阵示例 `GpuMatmul` 在 A2/A3 仅需主机绑定。完整 TorchSharp 项目还包含其他自定义内核，仍需要 Bisheng。

### 与总体目标的距离

- [CUDA 路径](gpu-cuda-routes.zh-CN.md)核对 12.6 的 303 个 Runtime 名称、374 种调用。三个昇腾目标均有 [19 个直接 801 和两个固定转调](gpu-ascend-unsupported.zh-CN.md)，其中逐项列出文件、行号、原因、语义影响和可实施的部分。图形资源登记与映射生命周期可以补，依赖具体外部协议的导入要单独验证。缓存、占用率、集群、跨设备协作、RDMA 等需要可证明的平台语义。不能伪造 NVIDIA 版本、UUID 表或占用率。还有条件失败，不能从名称数反推支持百分比。
- [TorchSharp 差距表](gpu-api.zh-CN.md)覆盖 23 个类型，完整声明匹配 2,103 / 2,364（89.0%），尚差 261 个。这个比例不衡量行为等价。该库用 CSharpX 实现，运行无需 LibTorch 或 Python。PyTorch 只用于独立对照。
- [TorchTiles 调用表](gpu-tile-dispatch.zh-CN.md)核对 379 个入口的源参数、读写集合和 230 个 tile 计划。CPU 的 33 项实测 52 次提交、32 种入口。A2/A3 静态计划中这些样例没有命中 `ascend-serial`，这不足以说明所有计算都并行或设备端无主机读回。

## 本机复现

在源码根目录运行。本次隔离构建用了 `CARGO_TARGET_DIR="$PWD/target/active"`，实际编译器是 `target/active/release/csxx`。下列写法也适用于默认构建目录。`PY` 指向已有 PyTorch 2.14 和 NumPy 的解释器。本机用 `target/reference/bin/python`。这些命令没有安装依赖。

```sh
set -e
cargo build --locked --offline --release
bin="${CARGO_TARGET_DIR:-target}/release/csxx"
PY="${PY:-python3}"
"$bin" run examples/TorchMatmul --release
"$bin" gpu run examples/TorchMatmul --backend cpu --release --trace-launches
"$bin" run examples/TorchBatchBroadcast --release
"$bin" gpu run examples/GpuMatmul --backend cpu --release
python3 tools/verify_gpu_broadcast.py "$bin" --backend cpu
for b in nvidia ascend ascend-a2 ascend-a3
do
  python3 tools/verify_gpu_broadcast.py "$bin" --backend "$b" --check-only
done
cargo test --locked --offline --release --test gpu --test torchsharp -- \
  matrix_tile_chooses_the_target_and_bounds_every_extent \
  torch_broadcast_matmul_submits_one_product_per_contraction \
  ascend_ffi_checks_layout_status_codes_and_cleanup_on_failure \
  broadcast_double_runs_generated_products_without_narrowing \
  matmul_broadcasts_leading_axes_and_bmm_requires_matching_batches \
  matrix_layouts_preserve_transposed_batch_offsets \
  broadcast_matrix_operands_keep_both_axes_and_reduce_their_gradients \
  statistics_weighted_covariance_renorm_and_checked_observations --test-threads=2
```

- 用户的 [TorchMatmul](../examples/TorchMatmul/Program.csxx) 两次均打印 `matmul: 1024 x 1024`。样例只核对形状和左上角一个点积，不代表整张矩阵已逐项验证。
- 上述 8 个回归用例通过。底层单独检查末块保护、重叠、错序形参、空输出、K 为零和失败清理。主机替身跑了 `CSXX_ASCEND` 与 `CSXX_ASCEND + CSXX_ASCEND_A2` 两种配置，均使用从真实 TorchSharp 项目生成的 A2 绑定。950 的实际规划是 SIMT。
- `--check-only` 输出 `"execution": "not-run"`。去掉此选项，本机的 NVIDIA 目标因找不到 `nvcc` 失败，三个昇腾目标均因找不到 `bisheng` 失败。四次均以非零状态退出。
- 通过 `python3 tools/probe_gpu_compiler.py "$bin" --backend "$b" --json` 检查四个设备目标，每个目标 65/65。该结果只覆盖这一组主机语义和设备检查探针。

### 数值对照

```sh
"$PY" tools/verify_torchsharp.py "$bin" --backend native \
  --group statistics_and_renorm --group renorm_precision --group renorm_history
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA --scoped \
  --group statistics_and_renorm --group renorm_precision --group renorm_history
"$PY" tools/verify_torchsharp.py "$bin" --backend native \
  --group matmul_two_batch_axes --group matmul_broadcast_history
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA --scoped \
  --group matmul_two_batch_axes --group matmul_broadcast_history
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA \
  --group matmul_two_batch_axes --group matmul_broadcast_history
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA --scoped --group cholesky_solves
"$PY" tools/verify_gpu_tiles.py "$bin" --backend native --backend cpu
python3 tools/verify_gpu_dispatch.py "$bin" --check docs/gpu-tile-dispatch.zh-CN.md
```

| 分组 | 每条路径的规模 | 结果 |
|---|---|---|
| `statistics_and_renorm`、`renorm_precision` 和 `renorm_history` | 236 个张量，2,964 个值 | 原生 CPU 最大绝对误差 `2.86e-6`，CPU 设备执行器 `1.67e-6`。最大误差均来自加权协方差梯度 |
| `matmul_two_batch_axes` | 133 个张量，15,322 个值 | 原生 CPU、CPU 设备执行器均为零误差。含左右交换、四种转置、两侧切片、四种精度、低秩补轴、四类空尺寸以及 6 个逐位核对的双精度结果 |
| `matmul_broadcast_history` | 28 个张量，2,643 个值 | 原生 CPU、CPU 设备执行器均为零误差。核对就地写入的成功和失败以及有填充切片的混合二阶导数 |
| `cholesky_solves` | 62 个张量，1,170 个值 | 两种 CPU 执行方式下最大绝对误差均为 `1.91e-6`，出现在 FP32 梯度。FP64 广播不再触发未支持错误 |
| `TorchTiles` | 33 个样例，49 个张量，121,757 个值 | 原生 CPU 和 CPU 设备执行器的最大绝对误差分别为 `1.19e-5`、`1.72e-5`，均在 `vq_distance` |

两组广播测试合计 161 个张量、17,965 个比较值，含 6 次对浮点位模式的额外比较。原生 CPU、带作用域和不带作用域的 CPU 设备执行器均为零误差。全量对照中 [Cholesky 反向](../libraries/TorchSharp/Cholesky.csxx) 的批前缀 `[2,3]` 与 `[2,1]` 暴露出最初拒绝 FP64 会破坏已有功能。专用双精度路径保留了设备提交。令 `ε = 2⁻⁴⁰`，用 `[1+ε,-1]` 和 `[1+3ε,-1]` 分别点乘 `[1,1]`、`[2,2]`、`[-4,-4]`。预期为 `[1,2,-4,3,6,-12] × ε`。任何一次按 FP32 读取或累加都会导致该组测试失败。

`verify_torchsharp.py` 与 `verify_gpu_tiles.py` 对普通浮点值均设置 `rtol=2e-5` 和 `atol=5e-6`，前者调用 `math.isclose`，后者调用 `numpy.isclose`，逐值判断，整数精确比较。对照会检查返回的秩、每轴长度和 dtype。此处的零误差限于选定数据。对空观测和非正自由度，PyTorch 会给出协方差警告，仍核对 NaN 与无穷的分类。

完整回归另用下面的命令。脚本默认每组保持在同一工程内，按检查数分批编译。完整数值回归覆盖的操作超出本次切片。请同时查看失败坐标及归一化误差。极大值会使绝对误差很大。

```sh
"$PY" tools/verify_torchsharp.py "$bin" --backend native
"$PY" tools/verify_torchsharp.py "$bin" --backend cpu --device CUDA --scoped
```

### renorm 的先行修正

[Statistics.csxx](../libraries/TorchSharp/Statistics.csxx) 及其反向路径先于本切片提交。按 [TorchSharp 静态声明](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/torch.OtherOperations.cs#L572) 和 [Tensor 实例声明](https://github.com/dotnet/TorchSharp/blob/8f4def03b641b6753f18076aa5438f8eaaef2d30/src/TorchSharp/Tensor/Tensor.cs#L4740) 保留 `float p, long dim, float maxnorm`。保留指定轴，沿其余轴求范数，结果与原输入同 shape、dtype，返回新张量。有限阶反向将直接项和投影项合并后只缩窄一次。FP16 的 `[1,-2,3]`、`p=2`、`maxnorm=1`、上游全 1，第二个梯度为 `0.343505859375`。复数无穷范数保留宽精度范数、原精度比较和并列最大值的规则。`maxnorm=0` 时零行仍保留上游梯度。[独立错误测试](../tests/gpu/TorchStatistics.csxx) 合计覆盖 18 个统计与范数非法输入，包括非正或 NaN 阶数、负值或 NaN 上限、整数、越界轴及对空轴求无穷范数。复杂类型和部分复合运算可能读回主机。此处没有验证真机反向。

对 `x=[[1,2,3],[0,0,0]]`，令 `y=x.renorm(2,0,1)`。[版本检查](../libraries/TorchSharp/Reverse.csxx) 现在按导数的读取依赖处理 `renorm`。在 `no_grad()` 下修改 `y` 后再调用 `y.sum().backward()`，输入不变，首个梯度为 `0.1527207`，零行梯度全为 1。修改 `x` 或先建立 `y.square().sum()` 再修改 `y`，都必须拒绝反向且不产生部分梯度。这三例按 PyTorch 2.14 的实际成功或报错逐项核对。另核对四个空形状的前向和反向，包括无穷范数保留长度 0 的轴。对照用例覆盖静态和实例调用，所选 TorchSharp 版本未声明 `renorm_`。

### 代码生成和 ABI 检查

需要已有的 CUDA 12.6 头文件、带 NVPTX 的 Clang 以及 LLVM/MLIR 工具。设置 `CUDA_HOME` 与 `LLVM_BIN`。可用时另外运行完整 Rust 回归。回环网络用例需要本机允许监听本地端口。

```sh
python3 tools/verify_gpu_rows.py "$bin" --batch-only
python3 tools/verify_gpu_mlir.py "$bin" --llvm-bin "$LLVM_BIN"
for arch in sm_75 sm_80
do
  python3 tools/verify_gpu_ptx.py "$bin" --clang "$LLVM_BIN/clang++" \
    --cuda-path "$CUDA_HOME" --sdk-version 12.6 --arch "$arch"
done
python3 tools/verify_cuda_layout.py "$bin" --cuda-include "$CUDA_HOME/include"
python3 tools/verify_cuda_bindings.py "$bin" --cuda-include "$CUDA_HOME/include"
python3 tools/verify_cuda_routes.py "$bin" --cuda-include "$CUDA_HOME/include" \
  --check docs/gpu-cuda-routes.zh-CN.md --check-ascend-audit docs/gpu-ascend-unsupported.zh-CN.md
CSXX_TEST_CUDA_INCLUDE="$CUDA_HOME/include" RUST_TEST_THREADS=2 CARGO_BUILD_JOBS=2 \
  cargo test --release --locked --offline --no-fail-fast
```

本机 Debug 和 Release 各通过 57 种布局、392 个字段、513 个常量的检查，并用测试替身核对 296 个导入调用、6 个线程别名和一个构造入口。真实 CUDA 驱动、跨设备协议与错误码全集仍未验证。

## 双后端真机复现

两台机器使用相同的实验分支提交、[同一个项目](../examples/TorchBatchBroadcast/TorchBatchBroadcast.csxxproj)和同一份源码库。建议在已配置好主机工具链和厂商 SDK 的 Linux 上操作。下列命令按 Bash 写。源码包解压后进入 `CSharpX-<提交号>`。按[构建说明](../README.md)准备支持 2024 edition 的 Rust、Cargo、Clang 15 以上、系统链接器和 Linux 的 libcurl、libsqlite3 开发头文件。`cargo build --offline` 要求锁文件中的依赖已在本机缓存。也可以设置 `bin` 指向同一提交构建的 Linux 编译器。macOS 的 SDK 压缩包不能直接拿去 Linux 运行。脚本不会安装依赖。

```sh
set -euo pipefail
if [ -d .git ] || [ -f .git ]
then
  git rev-parse HEAD
else
  pwd    # 源码压缩包以实验分支提交号标记目录
fi
cargo build --locked --offline --release
bin="${CARGO_TARGET_DIR:-target}/release/csxx"
"$bin" --version
```

**NVIDIA 机器**需要可用的驱动、CUDA Toolkit、`nvcc` 和共享 `libcudart.so`。示例采用 SM80，其他卡请换成实际架构，或使用 `opts=()` 由 nvcc 选择默认值。

```sh
nvidia-smi
nvcc --version
backend=nvidia
opts=(--cuda-arch sm_80)
```

**华为机器**需要已加载 CANN 9.2 工具链环境、驱动、`libascendcl.so` 和 `bisheng`。Atlas A2 或 A3 还需要 `libnnopbase.so` 与 `libopapi_nn.so`。选择实际机型的一项。`ascend-a3` 复用 A2 的 `dav-2201` 配置，`ascend` 是 950PR/950DT 的 SIMT 配置，三者不可随意互换。

```sh
npu-smi info
bisheng --version
backend=ascend-a2     # A3 选 ascend-a3，950PR/950DT 选 ascend
opts=()
```

**两机共用以下命令。** `verify_gpu_broadcast.py` 只用 Python 标准库，先检查全部 12 个矩阵 tile 组合及 FP64 内核的计划，再以所选后端实际构建运行 FP32 项目。JSON 的 `planned_engines` 包含四种精度，跟踪和数值断言仅覆盖本次实际提交的入口。若没有 Python，可用下面的直接调用手动检查跟踪。

```sh
python3 tools/verify_gpu_broadcast.py "$bin" --backend "$backend" "${opts[@]}" \
  | tee "broadcast-$backend.json"
"$bin" gpu run examples/TorchBatchBroadcast --backend "$backend" "${opts[@]}" \
  --trace-launches --release 2>&1 | tee "broadcast-$backend.log"
"$bin" gpu run examples/GpuMatmul --backend "$backend" "${opts[@]}" --release
"$bin" gpu run examples/TorchMatmul --backend "$backend" "${opts[@]}" --release
```

通过条件如下。

1. 所有命令退出码为零。JSON 中 `execution` 为 `vendor-backend`，`backend` 与选择一致。A3 的 `profile` 会显示 `ascend-a2`。`check-only`、`cpu-reference`、缺编译器、缺共享库、算子非零状态都不能记作通过。
2. 标记 `CSXX_PRODUCT_BEGIN` 与 `CSXX_PRODUCT_END` 之间只有 `CSXX_GPU_LAUNCH|BroadcastMatmul|0`。整个跟踪的另外两个矩阵调用为 `BroadcastMatmulT` 和 `BroadcastMatmulLeftT`，状态均为零。没有 `CSXX_MATMUL_OFFSETS`。当前预期 `CSXX_PRODUCT_STORAGE|1044|3`。不要把这些数字当作驱动内核数。
3. 示例逐值检查后输出 `Broadcast matmul passed (126 outputs, 150 gradients)`。底层样例输出 `Matmul 33x17 by 17x35, empty sum and guards passed`。原始 TorchSharp 示例输出 `matmul: 1024 x 1024`。
4. 若已有 PyTorch 2.14 CPU 和 NumPy，用下列命令追加四种精度、双侧偏移、空形状、修改版本及二阶梯度对照。参考值来自 CPU，CSharpX 的计算目标由 `--backend` 选择。`--device CUDA` 是框架统一的逻辑设备名，昇腾也用该名称。实际运行需检查 `161 tensors, 17965 values` 及误差。不能仅凭 GPU 计划判断其它复合操作是否访问过主机。

```sh
PY="${PY:-python3}"
"$PY" tools/verify_torchsharp.py "$bin" --backend "$backend" "${opts[@]}" \
  --device CUDA --scoped --group matmul_two_batch_axes --group matmul_broadcast_history
CSXX_TEST_GPU="$backend" cargo test --locked --offline --release --test gpu -- \
  torch_broadcast_matmul_submits_one_product_per_contraction
```

可另行核验 `renorm`。这条命令将所选设备的框架行为与 PyTorch CPU 比较。CPU 版复数无穷范数使用宽精度重算范数，实际设备在判定并列最大项时可能产生差异。请保留具体失败的下标、实部与虚部、是否为 NaN。该对照尚未在真机执行。

```sh
"$PY" tools/verify_torchsharp.py "$bin" --backend "$backend" "${opts[@]}" \
  --device CUDA --scoped --group statistics_and_renorm --group renorm_precision --group renorm_history
```

Rust 集成测试走工具链默认架构，额外检查 `no_grad`、单侧梯度、就地写入及双精度抵消。该测试要求 `BroadcastMatmulDouble` 恰好成功提交 1 次，读取结果前无下载。显式 SM 目标以传入 `--cuda-arch` 的两条 Python 命令为准。若失败，保留提交号、机型、驱动与 SDK 版本、编译器输出、完整跟踪、首个失败坐标和实际值。先复核 A2/A3 的 60 字节左侧偏移、转置步长、BF16 精度及借用流同步，再考虑性能优化。计时需关闭跟踪，在测量边界同步，单独记录厂商工作区、传输量和耗时分布。

## 编译器优先级

现有用例可直接用实验分支编译。移植点、算式和下一轮反例在[编译器任务第 4.2 节](gpu-compiler-tasks.zh-CN.md#42矩阵布局与广播)。具体实现见[分项记录 P0.142](gpu-compiler-next.zh-CN.md#p0142双批轴矩阵广播与反向保存值)。

1. 先用两类真机核对设备上可接受的布局和 dtype，尤其是 A2/A3 的非零切片偏移。把实测限制落实到启动前诊断，保留厂商错误码。
2. 后续为带行填充的矩阵增加可验证的物理容量、偏移和步长，保留稠密入口。用第 4.2 节的带保护区输入检查越界、别名、反向及打包次数。
3. 随后再处理多于两个批轴的部分广播。不要在解决可见性、共同驻留或驱动 ABI 前伪造 CUDA 能力。
