# 昇腾目标的 CUDA Runtime 失败路径

## 结论与证据范围

实验分支以 CUDA Runtime 12.6 头文件为参照。在 `ascend`、`ascend-a2`、`ascend-a3` 三个目标中，下表 **19 个名字的全部重载都在函数体内直接返回 801**。另外两个占用率接口无条件转调其中的函数。因此至少有 **21 个名字固定失败**。还存在条件失败和间接失败，不能用 `303−19` 或 `303−21` 计算可用率。

1. [路径表](gpu-cuda-routes.zh-CN.md)由 [verify_cuda_routes.py](../tools/verify_cuda_routes.py) 针对 303 个名字和 374 个调用生成。脚本分析未优化主机 LLVM IR 的直接 `ret i32`，检查 `cudart` 或 `ascendcl` 导入可达性。间接导入可能只是查询设备或分配内存。
2. [AscendUnsupported.Verify](../tests/gpu/AscendAbi.csxx) 在 [驱动替身](../tests/gpu/ascend_abi.c) 上执行这 19 个入口及两个转调入口，核对错误码、清零结果和默认值。主机有 `CSXX_ASCEND` 与 `CSXX_ASCEND + CSXX_ASCEND_A2` 两种配置，[A2/A3 共用后者](../src/gpu.rs)。没有在昇腾硬件上执行。对于没有可构造的设备或图形句柄的接口，测试使用占位参数，所有输入都失败的结论还依赖源码与 IR。
3. **平台契约**表示需要 NVIDIA 对象、协议或 CUDA ABI。**硬件语义**表示尚无对应的经验证硬件保证或资源模型。**实现缺口**表示需要增加运行时、资源登记、编译期元数据或调度代码。这些类别可以重叠。单从返回码无法断定某一款芯片永远做不到。

## 逐项复核

| 序号 | CUDA 入口 | 当前实现 | 主要限制 | 失败影响与后续工作 |
|---:|---|---|---|---|
| 1 | `cudaCtxResetPersistingL2Cache` | [DeviceControl:247](../runtime/gpu/DeviceControl.csxx#L247) | 硬件语义 | 无法把上下文中持久缓存行恢复为普通策略。没有验证等价的缓存控制原语，不能用流同步代替缓存策略复位。 |
| 2 | `cudaDeviceFlushGPUDirectRDMAWrites` | [DeviceControl:274](../runtime/gpu/DeviceControl.csxx#L274) | 平台契约、硬件语义 | 无法向指定范围保证外部 RDMA 写入可见。接入实际互连后需验证写入方、目标设备和可见域。普通事件完成不能给出此保证。 |
| 3 | `cudaDeviceGetNvSciSyncAttributes` | [DeviceControl:273](../runtime/gpu/DeviceControl.csxx#L273) | 平台契约 | 不会填充 NvSciSync 属性列表，无法用其协商等待与信号能力。已有的外部信号量实现不创建这种对象。 |
| 4 | `cudaDeviceGetSharedMemConfig` | [DeviceControl:223](../runtime/gpu/DeviceControl.csxx#L223) | 硬件语义 | 返回默认枚举并报错，不能据此按 4 或 8 字节存储体优化。设置函数仅校验枚举，不改变 UB 布局。可单独提供厂商布局信息。 |
| 5 | `cudaDriverGetVersion` | [DeviceProperties:353](../runtime/gpu/DeviceProperties.csxx#L353) | 平台契约 | 写入 0 并报错，无法依据 CUDA 驱动所支持的最高版本选功能。与 CUDA 缺驱动时可返回版本 0 的行为仍有差异。可以另查实际驱动版本。 |
| 6 | `cudaRuntimeGetVersion` | [DeviceProperties:358](../runtime/gpu/DeviceProperties.csxx#L358) | 平台契约 | 写入 0 并报错。CANN 版本及编译时选用的 12.6 头文件不能证明进程加载了该版本的 CUDA Runtime。 |
| 7 | `cudaGetExportTable` | [DriverInterop:62](../runtime/gpu/DriverInterop.csxx#L62) | 平台契约 | 返回空指针并报错。没有按 NVIDIA UUID 和 ABI 发布的函数表。直接把同名 ACL 符号写进表会造成错误调用。 |
| 8 | `cudaGraphicsUnregisterResource` | [ExternalResources:242](../runtime/gpu/ExternalResources.csxx#L242) | 实现缺口、平台契约 | 没有对应图形 API 的注册句柄和所有权状态，不能释放注册。应先实现受支持的资源导入、引用计数和注销顺序。 |
| 9 | `cudaGraphicsResourceSetMapFlags` | [ExternalResources:244](../runtime/gpu/ExternalResources.csxx#L244) | 实现缺口 | 下一次映射的只读或丢弃写入选项无法保存。注册表需区分已映射状态并拒绝非法变更。 |
| 10 | `cudaGraphicsMapResources` | [ExternalResources:246](../runtime/gpu/ExternalResources.csxx#L246) | 实现缺口、平台契约 | 图形队列未向计算流转交资源。需实现批量检查、等待图形写入、重复句柄检查及失败回滚。 |
| 11 | `cudaGraphicsUnmapResources` | [ExternalResources:248](../runtime/gpu/ExternalResources.csxx#L248) | 实现缺口、平台契约 | 不能向图形端发布计算写入。应等待流中先前的操作并使已发出的映射视图失效。 |
| 12 | `cudaGraphicsResourceGetMappedPointer` | [ExternalResources:250](../runtime/gpu/ExternalResources.csxx#L250) | 实现缺口 | 指针和长度清零。可先对线性缓冲区做受检子集，须验证映射代次、容量、设备及访问权限。 |
| 13 | `cudaGraphicsSubResourceGetMappedArray` | [ExternalResources:252](../runtime/gpu/ExternalResources.csxx#L252) | 实现缺口、硬件语义 | 返回空数组句柄。需要真实图像格式、层号、mip 及平铺信息，不能按普通行主序数组猜地址。 |
| 14 | `cudaGraphicsResourceGetMappedMipmappedArray` | [ExternalResources:254](../runtime/gpu/ExternalResources.csxx#L254) | 实现缺口、硬件语义 | 返回空层级句柄。需提供全 mip 链及每层的布局和失效规则。已导入的共享文件映射没有图形注册语义。 |
| 15 | `cudaFuncGetAttributes` | [Launch:291](../runtime/gpu/Launch.csxx#L291) | 实现缺口、硬件语义 | 属性结构置默认值。编译计划可给部分参数和共享区大小，尚缺真实编译制品的寄存器、资源上限及 CUDA 特有版本数据。用户不能据此选块大小。 |
| 16 | `cudaLaunchCooperativeKernelMultiDevice` | [Launch:331](../runtime/gpu/Launch.csxx#L331) | 实现缺口、硬件语义 | 不会启动任一网格。需要跨设备协作启动、共同驻留和同步保证。依次启动若干普通内核可能导致死锁。 |
| 17 | `cudaOccupancyMaxActiveBlocksPerMultiprocessor` | [Launch:333](../runtime/gpu/Launch.csxx#L333) | 硬件语义、实现缺口 | 活跃块数置零。需要每核寄存器、线程与共享区限制及真实调度粒度。不能用 AI Core 数或逻辑 block 上限估算 CUDA SM 驻留量。 |
| 18 | `cudaOccupancyAvailableDynamicSMemPerBlock` | [Launch:340](../runtime/gpu/Launch.csxx#L340) | 硬件语义、实现缺口 | 可用字节置零。尚不能按目标驻留块数扣除静态分配、预留空间与对齐开销，不能据此调整动态共享区。 |
| 19 | `cudaOccupancyMaxPotentialClusterSize` | [Launch:345](../runtime/gpu/Launch.csxx#L345) | 硬件语义 | 簇大小置零。现有执行模型没有提供经验证的 CUDA block cluster 调度与联合驻留语义。 |

## 直接返回以外的失败

- [cudaOccupancyMaxActiveBlocksPerMultiprocessorWithFlags](../runtime/gpu/Launch.csxx#L338) 当前忽略 `flags` 并转调第 17 项。[cudaOccupancyMaxActiveClusters](../runtime/gpu/Launch.csxx#L350) 转调第 19 项。二者都写零并返回 801，路径表会将它们标为“本地”。
- [cudaGetDriverEntryPoint](../runtime/gpu/DriverInterop.csxx#L51) 对空符号指针返回参数错误，对非空指针返回 801。带版本的入口也走这条路径。[cudaFuncSetAttribute](../runtime/gpu/Launch.csxx#L296) 对合法函数的动态共享内存上限只接受 0，正值返回 801。不能将任一输入能返回成功解读为完整支持。
- [外部内存](../runtime/gpu/ExternalMemory.csxx) 与 [信号量](../runtime/gpu/ExternalSemaphores.csxx) 有各自的受限导入协议，未提供 CUDA 图形资源所有权。任一返回 801 的查询都应终止依赖该能力的操作，避免继续使用占位值。框架需要查询时应走显式能力分支，未实现的分支保留原始错误码。
- 优先补编译期已知的内核信息和可验证的后端能力，使用独立的字段有效性标记。对动态共享区、簇和 RDMA，先在目标平台拿到可验证的语义与资源信息。没有对应驱动对象时保持拒绝，不能伪造成功、版本或句柄。

## 复现

在源码树根目录使用已有的 CUDA 12.6 头文件与编译器。第二条命令只检查源码、调用与 IR。第三条命令用本地 C 编译器构造替身并运行 CSharpX 程序，不需要 GPU。

```sh
cargo build --release --locked --offline
python3 tools/verify_cuda_routes.py target/release/csxx --cuda-include "$CUDA_HOME/include" --check docs/gpu-cuda-routes.zh-CN.md --check-ascend-audit docs/gpu-ascend-unsupported.zh-CN.md
cargo test --release --locked --offline --test gpu -- ascend_ffi_checks_layout_status_codes_and_cleanup_on_failure
```

预期三个昇腾目标各报 19 个直接返回 801 的函数。核对脚本逐项比较函数名、相对路径与行号。替身回归必须在两种主机配置中都打印 `Ascend ABI passed` 才算通过。真实 CANN、nvcc 和两类硬件不在此用例的验证范围内。

## 语义参照

以 CUDA 12.6 的 [设备管理](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html)、[旧版存储体查询](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE__DEPRECATED.html) 和 [L2 策略](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#l2-cache-set-aside-for-persisting-accesses) 核对第 1 至 4 项。[版本管理](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART____VERSION.html) 和 `cuda_runtime_api.h` 的 `cudaGetExportTable` 声明对应第 5 至 7 项。[图形互操作](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__INTEROP.html)、[内核执行控制](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__EXECUTION.html) 与 [占用率](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__OCCUPANCY.html) 对应其余 12 项。这里对昇腾的判断基于本分支实现和验证范围，不构成对其他 CANN 版本或芯片的推断。
