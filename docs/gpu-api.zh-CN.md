# CUDA Runtime 与 TorchSharp 方法差距表

**TorchSharp 的 23 个类型中，按类型和方法名匹配 1108 / 1640（67.6%），按完整方法声明文本匹配 1517 / 2364（64.2%）。**

还差 847 条声明。其中 607 条缺少同名方法，240 条已有同名方法，需核对重载、参数名、默认值和类型写法。

CUDA Runtime 同名方法 303 / 303（100.0%）。这个数字仅覆盖指定头文件的函数名。[后端调用路径](gpu-cuda-routes.zh-CN.md)逐项列出直接返回 801 的方法。实际设备支持、错误码、数值精度与性能需单独验证。

由 `cargo run --example gpu_api` 扫描用户提供的源码生成。见[参照版本与重现步骤](gpu.md#api-inventory)。
每行按公开方法名去重。名称相同只代表存在同名声明。签名列统计至少一条返回类型、
静态标志、泛型参数及形参列表文本匹配的名称。C 语言与 CSharpX 的签名不直接比较。
声明匹配率按不同的上游声明计算，分子为文本匹配数，分母为参照总数。重复声明仅算一次。
统计合并各条件分支，未统计属性、构造函数、运算符、其他类型、二进制接口或硬件行为。

| 所属类型 | 参照方法名 | 已同名 | 缺少 | 至少一个签名匹配 | 已匹配声明 / 总声明 | 声明匹配率 |
|---|---:|---:|---:|---:|---:|---:|
| `Cuda` | 303 | 303 | 0 | — | — | — |
| `DisposeScope` | 9 | 9 | 0 | 9 | 26 / 27 | 96.3% |
| `LifetimeStatistics` | 2 | 2 | 0 | 2 | 2 / 2 | 100.0% |
| `ModuleExtensionMethods` | 15 | 13 | 2 | 13 | 18 / 20 | 90.0% |
| `ScalarExtensionMethods` | 14 | 13 | 1 | 13 | 23 / 25 | 92.0% |
| `TensorExtensionMethods` | 27 | 17 | 10 | 15 | 16 / 32 | 50.0% |
| `ThreadDisposeScopeStatistics` | 2 | 2 | 0 | 2 | 2 / 2 | 100.0% |
| `Utils.TensorAccessor` | 8 | 7 | 1 | 6 | 8 / 10 | 80.0% |
| `torch` | 539 | 305 | 234 | 278 | 500 / 908 | 55.1% |
| `torch.Tensor` | 561 | 372 | 189 | 350 | 455 / 733 | 62.1% |
| `torch.autograd` | 4 | 4 | 0 | 4 | 6 / 6 | 100.0% |
| `torch.cuda` | 6 | 6 | 0 | 5 | 5 / 6 | 83.3% |
| `torch.fft` | 22 | 0 | 22 | 0 | 0 / 22 | 0.0% |
| `torch.linalg` | 38 | 6 | 32 | 6 | 6 / 48 | 12.5% |
| `torch.nn` | 134 | 134 | 0 | 134 | 195 / 195 | 100.0% |
| `torch.nn.IModule` | 1 | 1 | 0 | 1 | 6 / 6 | 100.0% |
| `torch.nn.Module` | 31 | 31 | 0 | 16 | 24 / 45 | 53.3% |
| `torch.nn.functional` | 131 | 131 | 0 | 131 | 157 / 157 | 100.0% |
| `torch.nn.init` | 18 | 18 | 0 | 18 | 18 / 18 | 100.0% |
| `torch.nn.utils.rnn` | 4 | 4 | 0 | 4 | 4 / 4 | 100.0% |
| `torch.nn.utils.rnn.PackedSequence` | 4 | 4 | 0 | 4 | 5 / 5 | 100.0% |
| `torch.optim` | 12 | 12 | 0 | 12 | 24 / 35 | 68.6% |
| `torch.random` | 5 | 5 | 0 | 5 | 5 / 5 | 100.0% |
| `torch.special` | 53 | 12 | 41 | 12 | 12 / 53 | 22.6% |

## `Cuda`

### 已同名（303）

- `cudaArrayGetInfo`、`cudaArrayGetMemoryRequirements`、`cudaArrayGetPlane`、`cudaArrayGetSparseProperties`、`cudaChooseDevice`、`cudaCreateChannelDesc`、`cudaCreateSurfaceObject`、`cudaCreateTextureObject`
- `cudaCtxResetPersistingL2Cache`、`cudaDestroyExternalMemory`、`cudaDestroyExternalSemaphore`、`cudaDestroySurfaceObject`、`cudaDestroyTextureObject`、`cudaDeviceCanAccessPeer`、`cudaDeviceDisablePeerAccess`、`cudaDeviceEnablePeerAccess`
- `cudaDeviceFlushGPUDirectRDMAWrites`、`cudaDeviceGetAttribute`、`cudaDeviceGetByPCIBusId`、`cudaDeviceGetCacheConfig`、`cudaDeviceGetDefaultMemPool`、`cudaDeviceGetGraphMemAttribute`、`cudaDeviceGetLimit`、`cudaDeviceGetMemPool`
- `cudaDeviceGetNvSciSyncAttributes`、`cudaDeviceGetP2PAttribute`、`cudaDeviceGetPCIBusId`、`cudaDeviceGetSharedMemConfig`、`cudaDeviceGetStreamPriorityRange`、`cudaDeviceGetTexture1DLinearMaxWidth`、`cudaDeviceGraphMemTrim`、`cudaDeviceRegisterAsyncNotification`
- `cudaDeviceReset`、`cudaDeviceSetCacheConfig`、`cudaDeviceSetGraphMemAttribute`、`cudaDeviceSetLimit`、`cudaDeviceSetMemPool`、`cudaDeviceSetSharedMemConfig`、`cudaDeviceSynchronize`、`cudaDeviceUnregisterAsyncNotification`
- `cudaDriverGetVersion`、`cudaEventCreate`、`cudaEventCreateWithFlags`、`cudaEventDestroy`、`cudaEventElapsedTime`、`cudaEventQuery`、`cudaEventRecord`、`cudaEventRecordWithFlags`
- `cudaEventSynchronize`、`cudaExternalMemoryGetMappedBuffer`、`cudaExternalMemoryGetMappedMipmappedArray`、`cudaFree`、`cudaFreeArray`、`cudaFreeAsync`、`cudaFreeHost`、`cudaFreeMipmappedArray`
- `cudaFuncGetAttributes`、`cudaFuncGetName`、`cudaFuncGetParamInfo`、`cudaFuncSetAttribute`、`cudaFuncSetCacheConfig`、`cudaFuncSetSharedMemConfig`、`cudaGetChannelDesc`、`cudaGetDevice`
- `cudaGetDeviceCount`、`cudaGetDeviceFlags`、`cudaGetDeviceProperties`、`cudaGetDriverEntryPoint`、`cudaGetDriverEntryPointByVersion`、`cudaGetErrorName`、`cudaGetErrorString`、`cudaGetExportTable`
- `cudaGetFuncBySymbol`、`cudaGetKernel`、`cudaGetLastError`、`cudaGetMipmappedArrayLevel`、`cudaGetSurfaceObjectResourceDesc`、`cudaGetSymbolAddress`、`cudaGetSymbolSize`、`cudaGetTextureObjectResourceDesc`
- `cudaGetTextureObjectResourceViewDesc`、`cudaGetTextureObjectTextureDesc`、`cudaGraphAddChildGraphNode`、`cudaGraphAddDependencies`、`cudaGraphAddDependencies_v2`、`cudaGraphAddEmptyNode`、`cudaGraphAddEventRecordNode`、`cudaGraphAddEventWaitNode`
- `cudaGraphAddExternalSemaphoresSignalNode`、`cudaGraphAddExternalSemaphoresWaitNode`、`cudaGraphAddHostNode`、`cudaGraphAddKernelNode`、`cudaGraphAddMemAllocNode`、`cudaGraphAddMemFreeNode`、`cudaGraphAddMemcpyNode`、`cudaGraphAddMemcpyNode1D`
- `cudaGraphAddMemcpyNodeFromSymbol`、`cudaGraphAddMemcpyNodeToSymbol`、`cudaGraphAddMemsetNode`、`cudaGraphAddNode`、`cudaGraphAddNode_v2`、`cudaGraphChildGraphNodeGetGraph`、`cudaGraphClone`、`cudaGraphConditionalHandleCreate`
- `cudaGraphCreate`、`cudaGraphDebugDotPrint`、`cudaGraphDestroy`、`cudaGraphDestroyNode`、`cudaGraphEventRecordNodeGetEvent`、`cudaGraphEventRecordNodeSetEvent`、`cudaGraphEventWaitNodeGetEvent`、`cudaGraphEventWaitNodeSetEvent`
- `cudaGraphExecChildGraphNodeSetParams`、`cudaGraphExecDestroy`、`cudaGraphExecEventRecordNodeSetEvent`、`cudaGraphExecEventWaitNodeSetEvent`、`cudaGraphExecExternalSemaphoresSignalNodeSetParams`、`cudaGraphExecExternalSemaphoresWaitNodeSetParams`、`cudaGraphExecGetFlags`、`cudaGraphExecHostNodeSetParams`
- `cudaGraphExecKernelNodeSetParams`、`cudaGraphExecMemcpyNodeSetParams`、`cudaGraphExecMemcpyNodeSetParams1D`、`cudaGraphExecMemcpyNodeSetParamsFromSymbol`、`cudaGraphExecMemcpyNodeSetParamsToSymbol`、`cudaGraphExecMemsetNodeSetParams`、`cudaGraphExecNodeSetParams`、`cudaGraphExecUpdate`
- `cudaGraphExternalSemaphoresSignalNodeGetParams`、`cudaGraphExternalSemaphoresSignalNodeSetParams`、`cudaGraphExternalSemaphoresWaitNodeGetParams`、`cudaGraphExternalSemaphoresWaitNodeSetParams`、`cudaGraphGetEdges`、`cudaGraphGetEdges_v2`、`cudaGraphGetNodes`、`cudaGraphGetRootNodes`
- `cudaGraphHostNodeGetParams`、`cudaGraphHostNodeSetParams`、`cudaGraphInstantiate`、`cudaGraphInstantiateWithFlags`、`cudaGraphInstantiateWithParams`、`cudaGraphKernelNodeCopyAttributes`、`cudaGraphKernelNodeGetAttribute`、`cudaGraphKernelNodeGetParams`
- `cudaGraphKernelNodeSetAttribute`、`cudaGraphKernelNodeSetParams`、`cudaGraphLaunch`、`cudaGraphMemAllocNodeGetParams`、`cudaGraphMemFreeNodeGetParams`、`cudaGraphMemcpyNodeGetParams`、`cudaGraphMemcpyNodeSetParams`、`cudaGraphMemcpyNodeSetParams1D`
- `cudaGraphMemcpyNodeSetParamsFromSymbol`、`cudaGraphMemcpyNodeSetParamsToSymbol`、`cudaGraphMemsetNodeGetParams`、`cudaGraphMemsetNodeSetParams`、`cudaGraphNodeFindInClone`、`cudaGraphNodeGetDependencies`、`cudaGraphNodeGetDependencies_v2`、`cudaGraphNodeGetDependentNodes`
- `cudaGraphNodeGetDependentNodes_v2`、`cudaGraphNodeGetEnabled`、`cudaGraphNodeGetType`、`cudaGraphNodeSetEnabled`、`cudaGraphNodeSetParams`、`cudaGraphReleaseUserObject`、`cudaGraphRemoveDependencies`、`cudaGraphRemoveDependencies_v2`
- `cudaGraphRetainUserObject`、`cudaGraphUpload`、`cudaGraphicsMapResources`、`cudaGraphicsResourceGetMappedMipmappedArray`、`cudaGraphicsResourceGetMappedPointer`、`cudaGraphicsResourceSetMapFlags`、`cudaGraphicsSubResourceGetMappedArray`、`cudaGraphicsUnmapResources`
- `cudaGraphicsUnregisterResource`、`cudaHostAlloc`、`cudaHostGetDevicePointer`、`cudaHostGetFlags`、`cudaHostRegister`、`cudaHostUnregister`、`cudaImportExternalMemory`、`cudaImportExternalSemaphore`
- `cudaInitDevice`、`cudaIpcCloseMemHandle`、`cudaIpcGetEventHandle`、`cudaIpcGetMemHandle`、`cudaIpcOpenEventHandle`、`cudaIpcOpenMemHandle`、`cudaLaunchCooperativeKernel`、`cudaLaunchCooperativeKernelMultiDevice`
- `cudaLaunchHostFunc`、`cudaLaunchKernel`、`cudaLaunchKernelExC`、`cudaMalloc`、`cudaMalloc3D`、`cudaMalloc3DArray`、`cudaMallocArray`、`cudaMallocAsync`
- `cudaMallocFromPoolAsync`、`cudaMallocHost`、`cudaMallocManaged`、`cudaMallocMipmappedArray`、`cudaMallocPitch`、`cudaMemAdvise`、`cudaMemAdvise_v2`、`cudaMemGetInfo`
- `cudaMemPoolCreate`、`cudaMemPoolDestroy`、`cudaMemPoolExportPointer`、`cudaMemPoolExportToShareableHandle`、`cudaMemPoolGetAccess`、`cudaMemPoolGetAttribute`、`cudaMemPoolImportFromShareableHandle`、`cudaMemPoolImportPointer`
- `cudaMemPoolSetAccess`、`cudaMemPoolSetAttribute`、`cudaMemPoolTrimTo`、`cudaMemPrefetchAsync`、`cudaMemPrefetchAsync_v2`、`cudaMemRangeGetAttribute`、`cudaMemRangeGetAttributes`、`cudaMemcpy`
- `cudaMemcpy2D`、`cudaMemcpy2DArrayToArray`、`cudaMemcpy2DAsync`、`cudaMemcpy2DFromArray`、`cudaMemcpy2DFromArrayAsync`、`cudaMemcpy2DToArray`、`cudaMemcpy2DToArrayAsync`、`cudaMemcpy3D`
- `cudaMemcpy3DAsync`、`cudaMemcpy3DPeer`、`cudaMemcpy3DPeerAsync`、`cudaMemcpyArrayToArray`、`cudaMemcpyAsync`、`cudaMemcpyFromArray`、`cudaMemcpyFromArrayAsync`、`cudaMemcpyFromSymbol`
- `cudaMemcpyFromSymbolAsync`、`cudaMemcpyPeer`、`cudaMemcpyPeerAsync`、`cudaMemcpyToArray`、`cudaMemcpyToArrayAsync`、`cudaMemcpyToSymbol`、`cudaMemcpyToSymbolAsync`、`cudaMemset`
- `cudaMemset2D`、`cudaMemset2DAsync`、`cudaMemset3D`、`cudaMemset3DAsync`、`cudaMemsetAsync`、`cudaMipmappedArrayGetMemoryRequirements`、`cudaMipmappedArrayGetSparseProperties`、`cudaOccupancyAvailableDynamicSMemPerBlock`
- `cudaOccupancyMaxActiveBlocksPerMultiprocessor`、`cudaOccupancyMaxActiveBlocksPerMultiprocessorWithFlags`、`cudaOccupancyMaxActiveClusters`、`cudaOccupancyMaxPotentialClusterSize`、`cudaPeekAtLastError`、`cudaPointerGetAttributes`、`cudaRuntimeGetVersion`、`cudaSetDevice`
- `cudaSetDeviceFlags`、`cudaSetDoubleForDevice`、`cudaSetDoubleForHost`、`cudaSetValidDevices`、`cudaSignalExternalSemaphoresAsync`、`cudaStreamAddCallback`、`cudaStreamAttachMemAsync`、`cudaStreamBeginCapture`
- `cudaStreamBeginCaptureToGraph`、`cudaStreamCopyAttributes`、`cudaStreamCreate`、`cudaStreamCreateWithFlags`、`cudaStreamCreateWithPriority`、`cudaStreamDestroy`、`cudaStreamEndCapture`、`cudaStreamGetAttribute`
- `cudaStreamGetCaptureInfo`、`cudaStreamGetCaptureInfo_v3`、`cudaStreamGetFlags`、`cudaStreamGetId`、`cudaStreamGetPriority`、`cudaStreamIsCapturing`、`cudaStreamQuery`、`cudaStreamSetAttribute`
- `cudaStreamSynchronize`、`cudaStreamUpdateCaptureDependencies`、`cudaStreamUpdateCaptureDependencies_v2`、`cudaStreamWaitEvent`、`cudaThreadExchangeStreamCaptureMode`、`cudaThreadExit`、`cudaThreadGetCacheConfig`、`cudaThreadGetLimit`
- `cudaThreadSetCacheConfig`、`cudaThreadSetLimit`、`cudaThreadSynchronize`、`cudaUserObjectCreate`、`cudaUserObjectRelease`、`cudaUserObjectRetain`、`cudaWaitExternalSemaphoresAsync`

### 缺少（0）

## `DisposeScope`

### 已同名（9）

- `Attach`、`Contains`、`Detach`、`Dispose`、`DisposeEverything`、`DisposeEverythingBut`、`MarkAsDisposed`、`MoveToOther`
- `MoveToOuter`

### 缺少（0）

## `LifetimeStatistics`

### 已同名（2）

- `Reset`、`ToString`

### 缺少（0）

## `ModuleExtensionMethods`

### 已同名（13）

- `bfloat16`、`bool`、`byte`、`char`、`cpu`、`cuda`、`double`、`float`
- `half`、`int`、`long`、`short`、`to`

### 缺少（2）

- `cdouble`、`cfloat`

## `ScalarExtensionMethods`

### 已同名（13）

- `ToBFloat16`、`ToBFloat16Scalar`、`ToBoolean`、`ToByte`、`ToComplexFloat32`、`ToDouble`、`ToHalf`、`ToInt16`
- `ToInt32`、`ToInt64`、`ToSByte`、`ToScalar`、`ToSingle`

### 缺少（1）

- `ToComplexFloat64`

## `TensorExtensionMethods`

### 已同名（17）

- `AsParameter`、`ElementSize`、`IntShape`、`Load`、`Save`、`ToBFloat16`、`ToBoolean`、`ToByte`
- `ToDouble`、`ToHalf`、`ToInt16`、`ToInt32`、`ToInt64`、`ToSByte`、`ToSingle`、`ToTensor`
- `TotalSize`

### 缺少（10）

- `ToComplex32`、`ToComplex64`、`ToComplexFloat32`、`ToComplexFloat64`、`cstr`、`jlstr`、`metastr`、`npstr`
- `print`、`str`

## `ThreadDisposeScopeStatistics`

### 已同名（2）

- `Reset`、`ToString`

### 缺少（0）

## `Utils.TensorAccessor`

### 已同名（7）

- `CopyFrom`、`CopyTo`、`Dispose`、`Equals`、`GetEnumerator`、`GetHashCode`、`ToArray`

### 缺少（1）

- `ToNDArray`

## `torch`

### 已同名（305）

- `NewDisposeScope`、`WrappedTensorDisposeScope`、`abs`、`abs_`、`absolute`、`absolute_`、`add`、`add_`
- `addbmm`、`addbmm_`、`addcdiv`、`addcdiv_`、`addcmul`、`addcmul_`、`addmm`、`addmm_`
- `addmv`、`addmv_`、`addr`、`addr_`、`adjoint`、`all`、`allclose`、`amax`
- `amin`、`aminmax`、`any`、`arange`、`argmax`、`argmin`、`argsort`、`argwhere`
- `as_tensor`、`atleast_1d`、`atleast_2d`、`atleast_3d`、`baddbmm`、`bernoulli`、`bitwise_and`、`bitwise_and_`
- `bitwise_not`、`bitwise_not_`、`bitwise_or`、`bitwise_or_`、`bitwise_xor`、`bitwise_xor_`、`block_diag`、`bmm`
- `broadcast_shapes`、`broadcast_tensors`、`broadcast_to`、`can_cast`、`cartesian_prod`、`cat`、`cdist`、`ceil`
- `ceil_`、`chain_matmul`、`chunk`、`clamp`、`clamp_`、`clamp_max`、`clamp_max_`、`clamp_min`
- `clamp_min_`、`clip`、`clone`、`column_stack`、`concat`、`concatenate`、`cos`、`cos_`
- `count_nonzero`、`cross`、`cuda_is_available`、`cumprod`、`cumsum`、`dequantize`、`device`、`diag`
- `diag_embed`、`diagflat`、`diagonal`、`diagonal_scatter`、`dist`、`div`、`div_`、`divide`
- `divide_`、`dot`、`dsplit`、`dstack`、`empty`、`empty_like`、`enable_grad`、`eq`
- `equal`、`erf`、`erf_`、`erfc`、`erfc_`、`erfinv`、`erfinv_`、`exp`
- `exp_`、`expm1`、`expm1_`、`eye`、`fake_quantize_per_channel_affine`、`fake_quantize_per_tensor_affine`、`fix`、`fix_`
- `flatten`、`floor`、`floor_`、`floor_divide`、`floor_divide_`、`fmod`、`fmod_`、`frac`
- `frac_`、`from_array`、`full`、`full_like`、`gather`、`ge`、`ger`、`get_rng_state`
- `greater`、`greater_equal`、`gt`、`hsplit`、`hstack`、`index_add`、`index_add_`、`index_copy`
- `index_copy_`、`index_fill`、`index_fill_`、`index_select`、`initial_seed`、`inner`、`is_complex`、`is_floating_point`
- `is_grad_enabled`、`is_integral`、`is_nonzero`、`is_quantized`、`isclose`、`isfinite`、`isinf`、`isnan`
- `isneginf`、`isposinf`、`isreal`、`kron`、`kthvalue`、`le`、`lerp`、`less`
- `less_equal`、`linspace`、`log`、`log1p`、`log1p_`、`log_`、`logcumsumexp`、`logical_and`
- `logical_and_`、`logical_not`、`logical_or`、`logical_or_`、`logical_xor`、`logical_xor_`、`logit`、`logit_`
- `logspace`、`logsumexp`、`lt`、`manual_seed`、`masked_select`、`matmul`、`max`、`max_int_value`
- `maximum`、`mean`、`median`、`meshgrid`、`min`、`minimum`、`mm`、`mode`
- `msort`、`mul`、`mul_`、`multinomial`、`multiply`、`multiply_`、`mv`、`nanmedian`
- `nanquantile`、`narrow`、`ne`、`neg`、`neg_`、`negative`、`negative_`、`no_grad`
- `nonzero`、`norm`、`normal`、`not_equal`、`numel`、`ones`、`ones_like`、`outer`
- `permute`、`poisson`、`pow`、`pow_`、`prod`、`promote_types`、`quantile`、`quantize_per_channel`
- `quantize_per_tensor`、`rand`、`rand_like`、`randint`、`randint_like`、`randn`、`randn_like`、`randperm`
- `reciprocal`、`remainder`、`remainder_`、`reshape`、`result_type`、`round`、`round_`、`row_stack`
- `rsqrt`、`scatter`、`scatter_`、`scatter_add`、`scatter_add_`、`seed`、`select`、`set_grad_enabled`
- `set_rng_state`、`sigmoid`、`sigmoid_`、`sin`、`sin_`、`softmax`、`sort`、`split`
- `sqrt`、`sqrt_`、`square`、`squeeze`、`stack`、`std`、`std_mean`、`sub`
- `sub_`、`subtract`、`subtract_`、`sum`、`swapaxes`、`swapdims`、`t`、`take`
- `take_along_dim`、`tanh`、`tanh_`、`tensor`、`tensor_split`、`tensordot`、`topk`、`trace`
- `transpose`、`tril`、`tril_`、`tril_indices`、`triu`、`triu_`、`triu_indices`、`true_divide`
- `true_divide_`、`trunc`、`trunc_`、`unbind`、`unflatten`、`unsqueeze`、`vander`、`var`
- `var_mean`、`vdot`、`vsplit`、`vstack`、`where`、`xlogy`、`xlogy_`、`zeros`
- `zeros_like`

### 缺少（234）

- `BoolTensor`、`ByteTensor`、`CheckForErrors`、`DoubleTensor`、`FloatTensor`、`InitializeDevice`、`InitializeDeviceType`、`IntTensor`
- `LongTensor`、`NormalizeNuGetVersion`、`ShortTensor`、`TryInitializeDeviceType`、`_assert`、`_sample_dirichlet`、`_standard_gamma`、`acos`
- `acos_`、`acosh`、`acosh_`、`angle`、`arccos`、`arccos_`、`arccosh`、`arccosh_`
- `arcsin`、`arcsin_`、`arcsinh`、`arcsinh_`、`arctan`、`arctan2`、`arctan2_`、`arctan_`
- `arctanh`、`arctanh_`、`are_deterministic_algorithms_enabled`、`asin`、`asin_`、`asinh`、`asinh_`、`atan`
- `atan2`、`atan2_`、`atan_`、`atanh`、`atanh_`、`bartlett_window`、`bincount`、`binomial`
- `bitwise_left_shift`、`bitwise_left_shift_`、`bitwise_right_shift`、`bitwise_right_shift_`、`blackman_window`、`bucketize`、`cholesky`、`cholesky_inverse`
- `cholesky_solve`、`combinations`、`compiled_with_cxx11_abi`、`complex`、`conj`、`conj_physical`、`conj_physical_`、`copysign`
- `copysign_`、`corrcoef`、`cosh`、`cosh_`、`cov`、`cummax`、`cummin`、`cumulative_trapezoid`
- `deg2rad`、`deg2rad_`、`det`、`diff`、`digamma`、`digamma_`、`eig`、`einsum`
- `empty_strided`、`exp2`、`exp2_`、`finfo`、`flip`、`fliplr`、`flipud`、`float_power`
- `float_power_`、`fmax`、`fmin`、`frexp`、`from_file`、`frombuffer`、`gcd`、`gcd_`
- `geqrf`、`get_default_device`、`get_default_dtype`、`get_deterministic_debug_mode`、`get_float32_matmul_precision`、`get_num_interop_threads`、`get_num_threads`、`gradient`
- `hamming_window`、`hann_window`、`heaviside`、`heaviside_`、`histc`、`histogram`、`hypot`、`i0`
- `i0_`、`igamma`、`igammac`、`imag`、`index_reduce`、`inference_mode`、`inverse`、`is_conj`
- `is_deterministic_algorithms_warn_only_enabled`、`is_inference_mode_enabled`、`is_neg`、`is_storage`、`is_tensor`、`is_warn_always_enabled`、`isin`、`istft`
- `kaiser_window`、`lcm`、`lcm_`、`ldexp`、`ldexp_`、`lgamma`、`lgamma_`、`load`
- `log10`、`log10_`、`log2`、`log2_`、`logaddexp`、`logaddexp2`、`logdet`、`lstsq`
- `lu`、`lu_solve`、`lu_unpack`、`matrix_exp`、`matrix_power`、`matrix_rank`、`moveaxis`、`movedim`
- `mps_is_available`、`mvlgamma`、`mvlgamma_`、`nan_to_num`、`nan_to_num_`、`nanmean`、`nansum`、`nextafter`
- `nextafter_`、`orgqr`、`ormqr`、`pca_lowrank`、`pinverse`、`polar`、`polygamma`、`polygamma_`
- `positive`、`qr`、`quantized_batch_norm`、`quantized_max_pool1d`、`quantized_max_pool2d`、`rad2deg`、`rad2deg_`、`rand_float`
- `rand_out`、`randint_bool`、`randint_int`、`randint_long`、`randint_out`、`randn_float`、`randperm_out`、`ravel`
- `real`、`reciprocal_`、`renorm`、`repeat_interleave`、`resolve_conj`、`resolve_neg`、`roll`、`rot90`
- `rsqrt_`、`save`、`searchsorted`、`select_scatter`、`set_default_device`、`set_default_dtype`、`set_default_tensor_type`、`set_deterministic_debug_mode`
- `set_float32_matmul_precision`、`set_num_interop_threads`、`set_num_threads`、`set_printoptions`、`set_warn_always`、`sgn`、`sgn_`、`sign`
- `sign_`、`signbit`、`sinc`、`sinc_`、`sinh`、`sinh_`、`slice_scatter`、`slogdet`
- `sparse`、`sparse_coo_tensor`、`squeeze_`、`stft`、`svd`、`svd_lowrank`、`symeig`、`tan`
- `tan_`、`tile`、`trapezoid`、`trapz`、`unique`、`unique_consecutive`、`unsqueeze_`、`use_deterministic_algorithms`
- `view_as_complex`、`view_as_real`

## `torch.Tensor`

### 已同名（372）

- `DetachFromDisposeScope`、`DetatchFromDisposeScope`、`Dispose`、`Load`、`MoveToOtherDisposeScope`、`MoveToOuterDisposeScope`、`ReadBytesFromStream`、`ReadCpuBFloat16`
- `ReadCpuBool`、`ReadCpuByte`、`ReadCpuDouble`、`ReadCpuFloat16`、`ReadCpuInt16`、`ReadCpuInt32`、`ReadCpuInt64`、`ReadCpuSByte`
- `ReadCpuSingle`、`ReadCpuValue`、`ToScalar`、`WriteBytesToStream`、`abs`、`abs_`、`absolute`、`absolute_`
- `add`、`add_`、`addbmm`、`addbmm_`、`addcdiv`、`addcdiv_`、`addcmul`、`addcmul_`
- `addmm`、`addmm_`、`addmv`、`addmv_`、`addr`、`addr_`、`adjoint`、`alias`
- `align_as`、`align_to`、`all`、`allclose`、`amax`、`amin`、`aminmax`、`any`
- `argmax`、`argmin`、`argsort`、`argwhere`、`atleast_1d`、`atleast_2d`、`atleast_3d`、`backward`
- `baddbmm`、`bernoulli`、`bernoulli_`、`bfloat16`、`bitwise_and`、`bitwise_and_`、`bitwise_not`、`bitwise_not_`
- `bitwise_or`、`bitwise_or_`、`bitwise_xor`、`bitwise_xor_`、`block_diag`、`bmm`、`bool`、`broadcast_to`
- `byte`、`cauchy_`、`ceil`、`ceil_`、`celu`、`celu_`、`channel_shuffle`、`char`
- `chunk`、`clamp`、`clamp_`、`clamp_max`、`clamp_max_`、`clamp_min`、`clamp_min_`、`clip`
- `clone`、`conj`、`contiguous`、`copy_`、`cos`、`cos_`、`count_nonzero`、`cpu`
- `cross`、`cuda`、`cumprod`、`cumsum`、`data`、`dequantize`、`detach`、`diag`
- `diag_embed`、`diagflat`、`diagonal`、`diagonal_scatter`、`dim`、`dist`、`div`、`div_`
- `divide`、`divide_`、`dot`、`double`、`dsplit`、`element_size`、`elu`、`elu_`
- `eq`、`eq_`、`equal`、`erf`、`erf_`、`erfc`、`erfc_`、`erfinv`
- `erfinv_`、`exp`、`exp_`、`expand`、`expand_as`、`expm1`、`expm1_`、`exponential_`
- `fill_`、`fix`、`fix_`、`flatten`、`float`、`floor`、`floor_`、`floor_divide`
- `floor_divide_`、`fmod`、`fmod_`、`frac`、`frac_`、`gather`、`ge`、`ge_`
- `gelu`、`gelu_`、`geometric_`、`ger`、`glu`、`greater`、`greater_equal`、`gt`
- `gt_`、`half`、`hardsigmoid`、`hardsigmoid_`、`hardswish`、`hardswish_`、`hardtanh`、`hardtanh_`
- `has_names`、`hsplit`、`index`、`index_add`、`index_add_`、`index_copy`、`index_copy_`、`index_fill`
- `index_fill_`、`index_put_`、`index_select`、`inner`、`int`、`int_repr`、`is_complex`、`is_contiguous`
- `is_cpu`、`is_floating_point`、`is_integral`、`is_nonzero`、`is_quantized`、`isclose`、`isfinite`、`isinf`
- `isnan`、`isneginf`、`isposinf`、`isreal`、`item`、`kron`、`kthvalue`、`le`
- `le_`、`leaky_relu`、`leaky_relu_`、`lerp`、`lerp_`、`less`、`less_equal`、`log`
- `log1p`、`log1p_`、`log_`、`log_normal_`、`log_sigmoid`、`log_softmax`、`logcumsumexp`、`logical_and`
- `logical_and_`、`logical_not`、`logical_not_`、`logical_or`、`logical_or_`、`logical_xor`、`logical_xor_`、`logit`
- `logit_`、`logsumexp`、`long`、`lt`、`lt_`、`masked_fill`、`masked_fill_`、`masked_select`
- `matmul`、`max`、`maximum`、`mean`、`median`、`min`、`minimum`、`mm`
- `mode`、`msort`、`mul`、`mul_`、`multinomial`、`multiply`、`mv`、`nanmedian`
- `nanquantile`、`narrow`、`ne`、`ne_`、`neg`、`neg_`、`negative`、`nonzero`
- `nonzero_as_list`、`norm`、`normal_`、`not_equal`、`numel`、`outer`、`permute`、`poisson`
- `pow`、`pow_`、`prelu`、`prod`、`q_per_channel_axis`、`q_per_channel_scales`、`q_per_channel_zero_points`、`q_scale`
- `q_zero_point`、`quantile`、`rand_like`、`randint_like`、`randn_like`、`random_`、`reciprocal`、`refine_names`
- `relu`、`relu6`、`relu6_`、`relu_`、`remainder`、`remainder_`、`rename`、`rename_`
- `repeat`、`requires_grad_`、`reshape`、`retain_grad`、`round`、`round_`、`rrelu`、`rrelu_`
- `rsqrt`、`scatter`、`scatter_`、`scatter_add`、`scatter_add_`、`select`、`selu`、`selu_`
- `short`、`sigmoid`、`sigmoid_`、`silu`、`silu_`、`sin`、`sin_`、`size`
- `slice`、`softmax`、`softplus`、`sort`、`split`、`sqrt`、`sqrt_`、`square`
- `squeeze`、`std`、`std_mean`、`storage_offset`、`stride`、`sub`、`sub_`、`subtract`
- `subtract_`、`sum`、`swapaxes`、`swapdims`、`t`、`take`、`take_along_dim`、`tanh`
- `tanh_`、`tensor_split`、`tensordot`、`threshold`、`threshold_`、`to`、`to_type`、`topk`
- `trace`、`transpose`、`tril`、`tril_`、`triu`、`triu_`、`true_divide`、`true_divide_`
- `trunc`、`trunc_`、`type`、`type_as`、`unbind`、`unflatten`、`uniform_`、`unsqueeze`
- `vander`、`var`、`var_mean`、`vdot`、`view`、`view_as`、`vsplit`、`where`
- `with_requires_grad`、`xlogy`、`xlogy_`、`zero_`

### 缺少（189）

- `DecoupleFromNativeHandle`、`Equals`、`GetHashCode`、`ToString`、`UnsafeCreateTensor`、`acos`、`acos_`、`acosh`
- `acosh_`、`angle`、`arange_out`、`arccos`、`arccos_`、`arccosh`、`arccosh_`、`arcsin`
- `arcsin_`、`arcsinh`、`arcsinh_`、`arctan`、`arctan2`、`arctan2_`、`arctan_`、`arctanh`
- `arctanh_`、`as_strided`、`asin`、`asin_`、`asinh`、`asinh_`、`atan`、`atan2`
- `atan2_`、`atan_`、`atanh`、`atanh_`、`bincount`、`binomial`、`bitwise_left_shift`、`bitwise_left_shift_`
- `bitwise_right_shift`、`bitwise_right_shift_`、`bucketize`、`cdouble`、`cfloat`、`cholesky`、`cholesky_inverse`、`cholesky_solve`
- `conj_physical`、`conj_physical_`、`copysign`、`copysign_`、`corrcoef`、`cosh`、`cosh_`、`cov`
- `cummax`、`cummin`、`cumulative_trapezoid`、`deg2rad`、`deg2rad_`、`det`、`detach_`、`diff`
- `digamma`、`digamma_`、`empty`、`empty_like`、`exp2`、`exp2_`、`eye`、`flip`
- `fliplr`、`flipud`、`float_power`、`float_power_`、`fmax`、`fmin`、`frexp`、`full`
- `full_like`、`gcd`、`gcd_`、`geqrf`、`heaviside`、`heaviside_`、`histc`、`hypot`
- `i0`、`i0_`、`igamma`、`igammac`、`inverse`、`is_conj`、`is_neg`、`is_pinned`
- `isin`、`istft`、`lcm`、`lcm_`、`ldexp`、`ldexp_`、`less_equal_`、`lgamma`
- `lgamma_`、`load`、`log10`、`log10_`、`log2`、`log2_`、`logaddexp`、`logaddexp2`
- `logdet`、`masked_scatter`、`masked_scatter_`、`matrix_exp`、`matrix_power`、`moveaxis`、`movedim`、`mps`
- `mvlgamma`、`mvlgamma_`、`nan_to_num`、`nan_to_num_`、`nanmean`、`nansum`、`new_empty`、`new_full`
- `new_ones`、`new_zeros`、`nextafter`、`nextafter_`、`not_equal_`、`ones`、`ones_like`、`op_MinusMinusGreater`
- `ormqr`、`pin_memory`、`pinverse`、`polygamma`、`polygamma_`、`positive`、`rad2deg`、`rad2deg_`
- `rand_out`、`randint_out`、`randn_out`、`randperm_out`、`ravel`、`reciprocal_`、`renorm`、`repeat_interleave`
- `resolve_conj`、`resolve_neg`、`roll`、`rot90`、`rsqrt_`、`save`、`select_scatter`、`set_`
- `sgn`、`sgn_`、`sign`、`sign_`、`signbit`、`sinc`、`sinc_`、`sinh`
- `sinh_`、`slice_scatter`、`squeeze_`、`stft`、`storage`、`tan`、`tan_`、`tile`
- `to_dense`、`to_sparse`、`tolist`、`transpose_`、`trapezoid`、`unfold`、`unique`、`unique_consecutive`
- `unsqueeze_`、`view_as_complex`、`view_as_real`、`zeros`、`zeros_like`

## `torch.autograd`

### 已同名（4）

- `backward`、`detect_anomaly`、`grad`、`set_detect_anomaly`

### 缺少（0）

## `torch.cuda`

### 已同名（6）

- `device_count`、`is_available`、`is_cudnn_available`、`manual_seed`、`manual_seed_all`、`synchronize`

### 缺少（0）

## `torch.fft`

### 已同名（0）

### 缺少（22）

- `fft2`、`fft_`、`fftfreq`、`fftn`、`fftshift`、`hfft`、`hfft2`、`hfftn`
- `ifft`、`ifft2`、`ifftn`、`ifftshift`、`ihfft`、`ihfft2`、`ihfftn`、`irfft`
- `irfft2`、`irfftn`、`rfft`、`rfft2`、`rfftfreq`、`rfftn`

## `torch.linalg`

### 已同名（6）

- `cross`、`diagonal`、`multi_dot`、`vander`、`vecdot`、`vector_norm`

### 缺少（32）

- `cholesky`、`cholesky_ex`、`cond`、`det`、`eig`、`eigh`、`eigvals`、`eigvalsh`
- `householder_product`、`inv`、`inv_ex`、`ldl_factor`、`ldl_factor_ex`、`ldl_solve`、`lstsq`、`lu`
- `lu_factor`、`lu_solve`、`matrix_exp`、`matrix_norm`、`matrix_rank`、`norm`、`pinv`、`qr`
- `slogdet`、`solve`、`solve_ex`、`solve_triangular`、`svd`、`svdvals`、`tensorinv`、`tensorsolve`

## `torch.nn`

### 已同名（134）

- `AdaptiveAvgPool1d`、`AdaptiveAvgPool2d`、`AdaptiveAvgPool3d`、`AdaptiveMaxPool1d`、`AdaptiveMaxPool2d`、`AdaptiveMaxPool3d`、`AlphaDropout`、`AvgPool1d`
- `AvgPool2d`、`AvgPool3d`、`BCELoss`、`BCEWithLogitsLoss`、`BatchNorm1d`、`BatchNorm2d`、`BatchNorm3d`、`Bilinear`
- `CELU`、`CTCLoss`、`ChannelShuffle`、`ConstantPad1d`、`ConstantPad2d`、`ConstantPad3d`、`Conv1d`、`Conv2d`
- `Conv3d`、`ConvTranspose1d`、`ConvTranspose2d`、`ConvTranspose3d`、`CosineEmbeddingLoss`、`CosineSimilarity`、`CrossEntropyLoss`、`Dropout`
- `Dropout1d`、`Dropout2d`、`Dropout3d`、`ELU`、`Embedding`、`EmbeddingBag`、`EmbeddingBag_from_pretrained`、`Embedding_from_pretrained`
- `FeatureAlphaDropout`、`Flatten`、`Fold`、`FractionalMaxPool2d`、`FractionalMaxPool3d`、`GELU`、`GLU`、`GRU`
- `GRUCell`、`GaussianNLLLoss`、`GroupNorm`、`Hardshrink`、`Hardsigmoid`、`Hardswish`、`Hardtanh`、`HingeEmbeddingLoss`
- `HuberLoss`、`Identity`、`InstanceNorm1d`、`InstanceNorm2d`、`InstanceNorm3d`、`KLDivLoss`、`L1Loss`、`LPPool1d`
- `LPPool2d`、`LSTM`、`LSTMCell`、`LayerNorm`、`LeakyReLU`、`Linear`、`LocalResponseNorm`、`LogSigmoid`
- `LogSoftmax`、`MSELoss`、`MarginRankingLoss`、`MaxPool1d`、`MaxPool2d`、`MaxPool3d`、`MaxUnpool1d`、`MaxUnpool2d`
- `MaxUnpool3d`、`Mish`、`ModuleDict`、`ModuleList`、`MultiLabelMarginLoss`、`MultiLabelSoftMarginLoss`、`MultiMarginLoss`、`MultiheadAttention`
- `NLLLoss`、`PReLU`、`PairwiseDistance`、`Parameter`、`ParameterDict`、`ParameterList`、`PixelShuffle`、`PixelUnshuffle`
- `PoissonNLLLoss`、`RNN`、`RNNCell`、`RReLU`、`ReLU`、`ReLU6`、`ReflectionPad1d`、`ReflectionPad2d`
- `ReflectionPad3d`、`ReplicationPad1d`、`ReplicationPad2d`、`ReplicationPad3d`、`SELU`、`Sequential`、`SiLU`、`Sigmoid`
- `SmoothL1Loss`、`SoftMarginLoss`、`Softmax`、`Softmax2d`、`Softmin`、`Softplus`、`Softshrink`、`Softsign`
- `Tanh`、`Tanhshrink`、`Threshold`、`Transformer`、`TransformerDecoder`、`TransformerDecoderLayer`、`TransformerEncoder`、`TransformerEncoderLayer`
- `TripletMarginLoss`、`TripletMarginWithDistanceLoss`、`Unflatten`、`Unfold`、`Upsample`、`ZeroPad2d`

### 缺少（0）

## `torch.nn.IModule`

### 已同名（1）

- `call`

### 缺少（0）

## `torch.nn.Module`

### 已同名（31）

- `Create`、`Dispose`、`GetName`、`_to`、`add_module`、`apply`、`buffers`、`call`
- `children`、`eval`、`forward`、`get_buffer`、`get_parameter`、`has_buffer`、`has_parameter`、`load`
- `load_state_dict`、`modules`、`named_buffers`、`named_children`、`named_modules`、`named_parameters`、`parameters`、`register_buffer`
- `register_module`、`register_parameter`、`save`、`save_state_dict`、`state_dict`、`train`、`zero_grad`

### 缺少（0）

## `torch.nn.functional`

### 已同名（131）

- `Hardshrink`、`Hardtanh`、`Mish`、`SiLU`、`Softshrink`、`Softsign`、`Tanhshrink`、`Threshold`
- `adaptive_avg_pool1d`、`adaptive_avg_pool2d`、`adaptive_avg_pool3d`、`adaptive_avg_pool3d_backward`、`adaptive_max_pool1d`、`adaptive_max_pool1d_with_indices`、`adaptive_max_pool2d`、`adaptive_max_pool2d_with_indices`
- `adaptive_max_pool3d`、`adaptive_max_pool3d_with_indices`、`affine_grid`、`alpha_dropout`、`avg_pool1d`、`avg_pool2d`、`avg_pool2d_backward`、`avg_pool3d`
- `avg_pool3d_backward`、`batch_norm`、`bilinear`、`binary_cross_entropy`、`binary_cross_entropy_with_logits`、`celu`、`conv1d`、`conv1d_padding`
- `conv2d`、`conv2d_padding`、`conv3d`、`conv3d_padding`、`conv_transpose1d`、`conv_transpose2d`、`conv_transpose3d`、`cosine_embedding_loss`
- `cosine_similarity`、`cross_entropy`、`ctc_loss`、`dropout`、`dropout1d`、`dropout2d`、`dropout3d`、`elu`
- `feature_alpha_dropout`、`fold`、`fractional_max_pool2d`、`fractional_max_pool2d_with_indices`、`fractional_max_pool3d`、`fractional_max_pool3d_with_indices`、`gaussian_nll_loss`、`gelu`
- `glu`、`grid_sample`、`group_norm`、`hardshrink`、`hardsigmoid`、`hardswish`、`hardtanh`、`hinge_embedding_loss`
- `huber_loss`、`instance_norm`、`interpolate`、`kl_div`、`l1_loss`、`layer_norm`、`leaky_relu`、`linear`
- `local_response_norm`、`log_softmax`、`logsigmoid`、`lp_pool1d`、`lp_pool2d`、`margin_ranking_loss`、`max_pool1d`、`max_pool1d_with_indices`
- `max_pool2d`、`max_pool2d_with_indices`、`max_pool3d`、`max_pool3d_with_indices`、`max_unpool1d`、`max_unpool2d`、`max_unpool3d`、`mish`
- `mse_loss`、`multi_label_margin_loss`、`multi_margin_loss`、`multilabel_soft_margin_loss`、`nll_loss`、`normalize`、`one_hot`、`pad`
- `pairwise_distance`、`pixel_shuffle`、`pixel_unshuffle`、`poisson_nll_loss`、`prelu`、`relu`、`relu6`、`rrelu`
- `scaled_dot_product_attention`、`selu`、`sigmoid`、`silu`、`smooth_l1_loss`、`soft_margin_loss`、`softmax`、`softmax2d`
- `softmin`、`softplus`、`softshrink`、`softsign`、`tanh`、`tanhshrink`、`threshold`、`triplet_margin_loss`
- `triplet_margin_with_distance_loss`、`unfold`、`upsample`、`upsample_bilinear`、`upsample_nearest`、`upsample_nearest1d`、`upsample_nearest1d_backward`、`upsample_nearest2d`
- `upsample_nearest2d_backward`、`upsample_nearest3d`、`upsample_nearest3d_backward`

### 缺少（0）

## `torch.nn.init`

### 已同名（18）

- `CalculateFanInAndFanOut`、`calculate_gain`、`constant_`、`dirac_`、`eye_`、`glorot_normal_`、`glorot_uniform_`、`kaiming_normal_`
- `kaiming_uniform_`、`normal_`、`ones_`、`orthogonal_`、`sparse_`、`trunc_normal_`、`uniform_`、`xavier_normal_`
- `xavier_uniform_`、`zeros_`

### 缺少（0）

## `torch.nn.utils.rnn`

### 已同名（4）

- `pack_padded_sequence`、`pack_sequence`、`pad_packed_sequence`、`pad_sequence`

### 缺少（0）

## `torch.nn.utils.rnn.PackedSequence`

### 已同名（4）

- `DetachFromDisposeScope`、`Dispose`、`MoveToOtherDisposeScope`、`MoveToOuterDisposeScope`

### 缺少（0）

## `torch.optim`

### 已同名（12）

- `ASGD`、`Adadelta`、`Adagrad`、`Adam`、`AdamW`、`Adamax`、`LBFGS`、`NAdam`
- `RAdam`、`RMSProp`、`Rprop`、`SGD`

### 缺少（0）

## `torch.random`

### 已同名（5）

- `get_rng_state`、`initial_seed`、`manual_seed`、`seed`、`set_rng_state`

### 缺少（0）

## `torch.special`

### 已同名（12）

- `erf`、`erfc`、`erfcx`、`erfinv`、`expit`、`expm1`、`log_softmax`、`logit`
- `ndtr`、`ndtri`、`softmax`、`xlog1py`

### 缺少（41）

- `airy_ai`、`bessel_j0`、`bessel_j1`、`bessel_y0`、`bessel_y1`、`chebyshev_polynomial_t`、`chebyshev_polynomial_u`、`chebyshev_polynomial_v`
- `chebyshev_polynomial_w`、`digamma`、`entr`、`exp2`、`gammainc`、`gammaincc`、`gammaln`、`hermite_polynomial_h`
- `hermite_polynomial_he`、`i0`、`i0e`、`i1`、`i1e`、`laguerre_polynomial_l`、`legendre_polynomial_p`、`modified_bessel_i0`
- `modified_bessel_i1`、`modified_bessel_k0`、`modified_bessel_k1`、`multigammaln`、`polygamma`、`psi`、`scaled_modified_bessel_k0`、`scaled_modified_bessel_k1`
- `shifted_chebyshev_polynomial_t`、`shifted_chebyshev_polynomial_u`、`shifted_chebyshev_polynomial_v`、`shifted_chebyshev_polynomial_w`、`sigmoid`、`sigmoid_`、`sinc`、`spherical_bessel_j0`
- `zeta`
