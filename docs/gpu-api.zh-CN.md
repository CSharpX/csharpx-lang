# CUDA Runtime 与 TorchSharp 方法差距表

由 `cargo run --example gpu_api` 扫描用户提供的源码生成。见[参照版本与重现步骤](gpu.md#api-inventory)。
每行按公开方法名去重。名称相同只代表存在同名声明。签名列统计至少一条返回类型、
静态标志、泛型参数及形参列表文本匹配的名称。C 语言与 CSharpX 的签名不直接比较。
统计合并各条件分支，未统计属性、构造函数、运算符、其他类型、二进制接口或硬件行为。

| 所属类型 | 参照方法名 | 已同名 | 缺少 | 至少一个签名匹配 |
|---|---:|---:|---:|---:|
| `Cuda` | 303 | 218 | 85 | — |
| `DisposeScope` | 9 | 9 | 0 | 9 |
| `LifetimeStatistics` | 2 | 2 | 0 | 2 |
| `ModuleExtensionMethods` | 15 | 13 | 2 | 13 |
| `ScalarExtensionMethods` | 14 | 13 | 1 | 13 |
| `TensorExtensionMethods` | 27 | 17 | 10 | 15 |
| `ThreadDisposeScopeStatistics` | 2 | 2 | 0 | 2 |
| `torch` | 539 | 242 | 297 | 201 |
| `torch.Tensor` | 561 | 289 | 272 | 256 |
| `torch.autograd` | 4 | 4 | 0 | 2 |
| `torch.cuda` | 6 | 6 | 0 | 5 |
| `torch.fft` | 22 | 0 | 22 | 0 |
| `torch.linalg` | 38 | 1 | 37 | 0 |
| `torch.nn` | 135 | 42 | 93 | 40 |
| `torch.nn.Module` | 31 | 31 | 0 | 16 |
| `torch.nn.functional` | 131 | 35 | 96 | 27 |
| `torch.nn.init` | 18 | 18 | 0 | 18 |
| `torch.optim` | 12 | 3 | 9 | 0 |
| `torch.random` | 5 | 5 | 0 | 5 |
| `torch.special` | 53 | 9 | 44 | 9 |

## `Cuda`

### 已同名（218）

- `cudaArrayGetInfo`、`cudaArrayGetMemoryRequirements`、`cudaArrayGetPlane`、`cudaArrayGetSparseProperties`、`cudaChooseDevice`、`cudaCreateChannelDesc`、`cudaCtxResetPersistingL2Cache`、`cudaDeviceCanAccessPeer`
- `cudaDeviceDisablePeerAccess`、`cudaDeviceEnablePeerAccess`、`cudaDeviceFlushGPUDirectRDMAWrites`、`cudaDeviceGetAttribute`、`cudaDeviceGetByPCIBusId`、`cudaDeviceGetCacheConfig`、`cudaDeviceGetDefaultMemPool`、`cudaDeviceGetGraphMemAttribute`
- `cudaDeviceGetLimit`、`cudaDeviceGetMemPool`、`cudaDeviceGetNvSciSyncAttributes`、`cudaDeviceGetP2PAttribute`、`cudaDeviceGetPCIBusId`、`cudaDeviceGetSharedMemConfig`、`cudaDeviceGetStreamPriorityRange`、`cudaDeviceGetTexture1DLinearMaxWidth`
- `cudaDeviceGraphMemTrim`、`cudaDeviceReset`、`cudaDeviceSetCacheConfig`、`cudaDeviceSetGraphMemAttribute`、`cudaDeviceSetLimit`、`cudaDeviceSetMemPool`、`cudaDeviceSetSharedMemConfig`、`cudaDeviceSynchronize`
- `cudaDriverGetVersion`、`cudaEventCreate`、`cudaEventCreateWithFlags`、`cudaEventDestroy`、`cudaEventElapsedTime`、`cudaEventQuery`、`cudaEventRecord`、`cudaEventRecordWithFlags`
- `cudaEventSynchronize`、`cudaFree`、`cudaFreeArray`、`cudaFreeAsync`、`cudaFreeHost`、`cudaFreeMipmappedArray`、`cudaFuncGetAttributes`、`cudaFuncGetName`
- `cudaFuncGetParamInfo`、`cudaFuncSetAttribute`、`cudaFuncSetCacheConfig`、`cudaFuncSetSharedMemConfig`、`cudaGetChannelDesc`、`cudaGetDevice`、`cudaGetDeviceCount`、`cudaGetDeviceFlags`
- `cudaGetDeviceProperties`、`cudaGetErrorName`、`cudaGetErrorString`、`cudaGetFuncBySymbol`、`cudaGetKernel`、`cudaGetLastError`、`cudaGetMipmappedArrayLevel`、`cudaGraphAddDependencies`
- `cudaGraphAddDependencies_v2`、`cudaGraphAddEmptyNode`、`cudaGraphAddEventRecordNode`、`cudaGraphAddEventWaitNode`、`cudaGraphAddHostNode`、`cudaGraphAddKernelNode`、`cudaGraphAddMemcpyNode`、`cudaGraphAddMemcpyNode1D`
- `cudaGraphAddMemsetNode`、`cudaGraphClone`、`cudaGraphCreate`、`cudaGraphDestroy`、`cudaGraphDestroyNode`、`cudaGraphEventRecordNodeGetEvent`、`cudaGraphEventRecordNodeSetEvent`、`cudaGraphEventWaitNodeGetEvent`
- `cudaGraphEventWaitNodeSetEvent`、`cudaGraphExecDestroy`、`cudaGraphExecEventRecordNodeSetEvent`、`cudaGraphExecEventWaitNodeSetEvent`、`cudaGraphExecGetFlags`、`cudaGraphExecHostNodeSetParams`、`cudaGraphExecKernelNodeSetParams`、`cudaGraphExecMemcpyNodeSetParams`
- `cudaGraphExecMemcpyNodeSetParams1D`、`cudaGraphExecMemsetNodeSetParams`、`cudaGraphGetEdges`、`cudaGraphGetEdges_v2`、`cudaGraphGetNodes`、`cudaGraphGetRootNodes`、`cudaGraphHostNodeGetParams`、`cudaGraphHostNodeSetParams`
- `cudaGraphInstantiate`、`cudaGraphInstantiateWithFlags`、`cudaGraphKernelNodeGetParams`、`cudaGraphKernelNodeSetParams`、`cudaGraphLaunch`、`cudaGraphMemcpyNodeGetParams`、`cudaGraphMemcpyNodeSetParams`、`cudaGraphMemcpyNodeSetParams1D`
- `cudaGraphMemsetNodeGetParams`、`cudaGraphMemsetNodeSetParams`、`cudaGraphNodeFindInClone`、`cudaGraphNodeGetDependencies`、`cudaGraphNodeGetDependencies_v2`、`cudaGraphNodeGetDependentNodes`、`cudaGraphNodeGetDependentNodes_v2`、`cudaGraphNodeGetEnabled`
- `cudaGraphNodeGetType`、`cudaGraphNodeSetEnabled`、`cudaGraphRemoveDependencies`、`cudaGraphRemoveDependencies_v2`、`cudaGraphUpload`、`cudaHostAlloc`、`cudaHostGetDevicePointer`、`cudaHostGetFlags`
- `cudaHostRegister`、`cudaHostUnregister`、`cudaInitDevice`、`cudaLaunchCooperativeKernel`、`cudaLaunchCooperativeKernelMultiDevice`、`cudaLaunchHostFunc`、`cudaLaunchKernel`、`cudaLaunchKernelExC`
- `cudaMalloc`、`cudaMalloc3D`、`cudaMalloc3DArray`、`cudaMallocArray`、`cudaMallocAsync`、`cudaMallocFromPoolAsync`、`cudaMallocHost`、`cudaMallocManaged`
- `cudaMallocMipmappedArray`、`cudaMallocPitch`、`cudaMemAdvise`、`cudaMemAdvise_v2`、`cudaMemGetInfo`、`cudaMemPoolCreate`、`cudaMemPoolDestroy`、`cudaMemPoolExportPointer`
- `cudaMemPoolExportToShareableHandle`、`cudaMemPoolGetAccess`、`cudaMemPoolGetAttribute`、`cudaMemPoolImportFromShareableHandle`、`cudaMemPoolImportPointer`、`cudaMemPoolSetAccess`、`cudaMemPoolSetAttribute`、`cudaMemPoolTrimTo`
- `cudaMemPrefetchAsync`、`cudaMemPrefetchAsync_v2`、`cudaMemRangeGetAttribute`、`cudaMemRangeGetAttributes`、`cudaMemcpy`、`cudaMemcpy2D`、`cudaMemcpy2DArrayToArray`、`cudaMemcpy2DAsync`
- `cudaMemcpy2DFromArray`、`cudaMemcpy2DFromArrayAsync`、`cudaMemcpy2DToArray`、`cudaMemcpy2DToArrayAsync`、`cudaMemcpy3D`、`cudaMemcpy3DAsync`、`cudaMemcpy3DPeer`、`cudaMemcpy3DPeerAsync`
- `cudaMemcpyArrayToArray`、`cudaMemcpyAsync`、`cudaMemcpyFromArray`、`cudaMemcpyFromArrayAsync`、`cudaMemcpyPeer`、`cudaMemcpyPeerAsync`、`cudaMemcpyToArray`、`cudaMemcpyToArrayAsync`
- `cudaMemset`、`cudaMemset2D`、`cudaMemset2DAsync`、`cudaMemset3D`、`cudaMemset3DAsync`、`cudaMemsetAsync`、`cudaMipmappedArrayGetMemoryRequirements`、`cudaMipmappedArrayGetSparseProperties`
- `cudaOccupancyAvailableDynamicSMemPerBlock`、`cudaOccupancyMaxActiveBlocksPerMultiprocessor`、`cudaOccupancyMaxActiveBlocksPerMultiprocessorWithFlags`、`cudaOccupancyMaxActiveClusters`、`cudaOccupancyMaxPotentialClusterSize`、`cudaPeekAtLastError`、`cudaPointerGetAttributes`、`cudaRuntimeGetVersion`
- `cudaSetDevice`、`cudaSetDeviceFlags`、`cudaSetValidDevices`、`cudaStreamAddCallback`、`cudaStreamBeginCapture`、`cudaStreamCreate`、`cudaStreamCreateWithFlags`、`cudaStreamCreateWithPriority`
- `cudaStreamDestroy`、`cudaStreamEndCapture`、`cudaStreamGetCaptureInfo`、`cudaStreamGetCaptureInfo_v3`、`cudaStreamGetFlags`、`cudaStreamGetId`、`cudaStreamGetPriority`、`cudaStreamIsCapturing`
- `cudaStreamQuery`、`cudaStreamSynchronize`、`cudaStreamWaitEvent`、`cudaThreadExchangeStreamCaptureMode`、`cudaThreadExit`、`cudaThreadGetCacheConfig`、`cudaThreadGetLimit`、`cudaThreadSetCacheConfig`
- `cudaThreadSetLimit`、`cudaThreadSynchronize`

### 缺少（85）

- `cudaCreateSurfaceObject`、`cudaCreateTextureObject`、`cudaDestroyExternalMemory`、`cudaDestroyExternalSemaphore`、`cudaDestroySurfaceObject`、`cudaDestroyTextureObject`、`cudaDeviceRegisterAsyncNotification`、`cudaDeviceUnregisterAsyncNotification`
- `cudaExternalMemoryGetMappedBuffer`、`cudaExternalMemoryGetMappedMipmappedArray`、`cudaGetDriverEntryPoint`、`cudaGetDriverEntryPointByVersion`、`cudaGetExportTable`、`cudaGetSurfaceObjectResourceDesc`、`cudaGetSymbolAddress`、`cudaGetSymbolSize`
- `cudaGetTextureObjectResourceDesc`、`cudaGetTextureObjectResourceViewDesc`、`cudaGetTextureObjectTextureDesc`、`cudaGraphAddChildGraphNode`、`cudaGraphAddExternalSemaphoresSignalNode`、`cudaGraphAddExternalSemaphoresWaitNode`、`cudaGraphAddMemAllocNode`、`cudaGraphAddMemFreeNode`
- `cudaGraphAddMemcpyNodeFromSymbol`、`cudaGraphAddMemcpyNodeToSymbol`、`cudaGraphAddNode`、`cudaGraphAddNode_v2`、`cudaGraphChildGraphNodeGetGraph`、`cudaGraphConditionalHandleCreate`、`cudaGraphDebugDotPrint`、`cudaGraphExecChildGraphNodeSetParams`
- `cudaGraphExecExternalSemaphoresSignalNodeSetParams`、`cudaGraphExecExternalSemaphoresWaitNodeSetParams`、`cudaGraphExecMemcpyNodeSetParamsFromSymbol`、`cudaGraphExecMemcpyNodeSetParamsToSymbol`、`cudaGraphExecNodeSetParams`、`cudaGraphExecUpdate`、`cudaGraphExternalSemaphoresSignalNodeGetParams`、`cudaGraphExternalSemaphoresSignalNodeSetParams`
- `cudaGraphExternalSemaphoresWaitNodeGetParams`、`cudaGraphExternalSemaphoresWaitNodeSetParams`、`cudaGraphInstantiateWithParams`、`cudaGraphKernelNodeCopyAttributes`、`cudaGraphKernelNodeGetAttribute`、`cudaGraphKernelNodeSetAttribute`、`cudaGraphMemAllocNodeGetParams`、`cudaGraphMemFreeNodeGetParams`
- `cudaGraphMemcpyNodeSetParamsFromSymbol`、`cudaGraphMemcpyNodeSetParamsToSymbol`、`cudaGraphNodeSetParams`、`cudaGraphReleaseUserObject`、`cudaGraphRetainUserObject`、`cudaGraphicsMapResources`、`cudaGraphicsResourceGetMappedMipmappedArray`、`cudaGraphicsResourceGetMappedPointer`
- `cudaGraphicsResourceSetMapFlags`、`cudaGraphicsSubResourceGetMappedArray`、`cudaGraphicsUnmapResources`、`cudaGraphicsUnregisterResource`、`cudaImportExternalMemory`、`cudaImportExternalSemaphore`、`cudaIpcCloseMemHandle`、`cudaIpcGetEventHandle`
- `cudaIpcGetMemHandle`、`cudaIpcOpenEventHandle`、`cudaIpcOpenMemHandle`、`cudaMemcpyFromSymbol`、`cudaMemcpyFromSymbolAsync`、`cudaMemcpyToSymbol`、`cudaMemcpyToSymbolAsync`、`cudaSetDoubleForDevice`
- `cudaSetDoubleForHost`、`cudaSignalExternalSemaphoresAsync`、`cudaStreamAttachMemAsync`、`cudaStreamBeginCaptureToGraph`、`cudaStreamCopyAttributes`、`cudaStreamGetAttribute`、`cudaStreamSetAttribute`、`cudaStreamUpdateCaptureDependencies`
- `cudaStreamUpdateCaptureDependencies_v2`、`cudaUserObjectCreate`、`cudaUserObjectRelease`、`cudaUserObjectRetain`、`cudaWaitExternalSemaphoresAsync`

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

## `torch`

### 已同名（242）

- `NewDisposeScope`、`WrappedTensorDisposeScope`、`abs`、`abs_`、`absolute`、`absolute_`、`add`、`addbmm`
- `addmm`、`addmv`、`addr`、`all`、`allclose`、`amax`、`amin`、`aminmax`
- `any`、`arange`、`argmax`、`argmin`、`argsort`、`argwhere`、`as_tensor`、`atleast_1d`
- `atleast_2d`、`atleast_3d`、`baddbmm`、`bernoulli`、`bitwise_and`、`bitwise_and_`、`bitwise_not`、`bitwise_not_`
- `bitwise_or`、`bitwise_or_`、`bitwise_xor`、`bitwise_xor_`、`block_diag`、`bmm`、`broadcast_shapes`、`broadcast_tensors`
- `broadcast_to`、`can_cast`、`cartesian_prod`、`cat`、`cdist`、`ceil`、`ceil_`、`chunk`
- `clone`、`column_stack`、`concat`、`concatenate`、`cos`、`cos_`、`count_nonzero`、`cuda_is_available`
- `cumprod`、`cumsum`、`dequantize`、`device`、`dist`、`div`、`dot`、`dsplit`
- `dstack`、`empty`、`empty_like`、`enable_grad`、`eq`、`equal`、`erf`、`erf_`
- `erfc`、`erfc_`、`erfinv`、`erfinv_`、`exp`、`exp_`、`eye`、`fake_quantize_per_channel_affine`
- `fake_quantize_per_tensor_affine`、`fix`、`fix_`、`flatten`、`floor`、`floor_`、`frac`、`frac_`
- `from_array`、`full`、`full_like`、`gather`、`ge`、`ger`、`get_rng_state`、`greater`
- `greater_equal`、`gt`、`hsplit`、`hstack`、`index_add`、`index_add_`、`index_copy`、`index_copy_`
- `index_fill`、`index_fill_`、`index_select`、`initial_seed`、`inner`、`is_complex`、`is_floating_point`、`is_grad_enabled`
- `is_integral`、`is_nonzero`、`is_quantized`、`isclose`、`isfinite`、`isinf`、`isnan`、`isneginf`
- `isposinf`、`isreal`、`kthvalue`、`le`、`less`、`less_equal`、`linspace`、`log`
- `log_`、`logcumsumexp`、`logical_and`、`logical_and_`、`logical_not`、`logical_or`、`logical_or_`、`logical_xor`
- `logical_xor_`、`logspace`、`lt`、`manual_seed`、`masked_select`、`matmul`、`max`、`max_int_value`
- `maximum`、`mean`、`median`、`meshgrid`、`min`、`minimum`、`mm`、`mode`
- `msort`、`mul`、`multinomial`、`mv`、`nanmedian`、`nanquantile`、`narrow`、`ne`
- `neg`、`neg_`、`negative`、`negative_`、`no_grad`、`nonzero`、`norm`、`normal`
- `not_equal`、`numel`、`ones`、`ones_like`、`outer`、`permute`、`poisson`、`pow`
- `prod`、`promote_types`、`quantile`、`quantize_per_channel`、`quantize_per_tensor`、`rand`、`rand_like`、`randint`
- `randint_like`、`randn`、`randn_like`、`randperm`、`reciprocal`、`reshape`、`result_type`、`round`
- `round_`、`row_stack`、`rsqrt`、`scatter`、`scatter_`、`scatter_add`、`scatter_add_`、`seed`
- `select`、`set_grad_enabled`、`set_rng_state`、`sigmoid`、`sigmoid_`、`sin`、`sin_`、`softmax`
- `sort`、`split`、`sqrt`、`sqrt_`、`square`、`squeeze`、`stack`、`std`
- `std_mean`、`sub`、`sum`、`swapaxes`、`swapdims`、`t`、`take`、`take_along_dim`
- `tanh`、`tanh_`、`tensor`、`tensor_split`、`topk`、`transpose`、`trunc`、`trunc_`
- `unbind`、`unflatten`、`unsqueeze`、`var`、`var_mean`、`vsplit`、`vstack`、`where`
- `zeros`、`zeros_like`

### 缺少（297）

- `BoolTensor`、`ByteTensor`、`CheckForErrors`、`DoubleTensor`、`FloatTensor`、`InitializeDevice`、`InitializeDeviceType`、`IntTensor`
- `LongTensor`、`NormalizeNuGetVersion`、`ShortTensor`、`TryInitializeDeviceType`、`_assert`、`_sample_dirichlet`、`_standard_gamma`、`acos`
- `acos_`、`acosh`、`acosh_`、`add_`、`addbmm_`、`addcdiv`、`addcdiv_`、`addcmul`
- `addcmul_`、`addmm_`、`addmv_`、`addr_`、`adjoint`、`angle`、`arccos`、`arccos_`
- `arccosh`、`arccosh_`、`arcsin`、`arcsin_`、`arcsinh`、`arcsinh_`、`arctan`、`arctan2`
- `arctan2_`、`arctan_`、`arctanh`、`arctanh_`、`are_deterministic_algorithms_enabled`、`asin`、`asin_`、`asinh`
- `asinh_`、`atan`、`atan2`、`atan2_`、`atan_`、`atanh`、`atanh_`、`bartlett_window`
- `bincount`、`binomial`、`bitwise_left_shift`、`bitwise_left_shift_`、`bitwise_right_shift`、`bitwise_right_shift_`、`blackman_window`、`bucketize`
- `chain_matmul`、`cholesky`、`cholesky_inverse`、`cholesky_solve`、`clamp`、`clamp_`、`clamp_max`、`clamp_max_`
- `clamp_min`、`clamp_min_`、`clip`、`combinations`、`compiled_with_cxx11_abi`、`complex`、`conj`、`conj_physical`
- `conj_physical_`、`copysign`、`copysign_`、`corrcoef`、`cosh`、`cosh_`、`cov`、`cross`
- `cummax`、`cummin`、`cumulative_trapezoid`、`deg2rad`、`deg2rad_`、`det`、`diag`、`diag_embed`
- `diagflat`、`diagonal`、`diagonal_scatter`、`diff`、`digamma`、`digamma_`、`div_`、`divide`
- `divide_`、`eig`、`einsum`、`empty_strided`、`exp2`、`exp2_`、`expm1`、`expm1_`
- `finfo`、`flip`、`fliplr`、`flipud`、`float_power`、`float_power_`、`floor_divide`、`floor_divide_`
- `fmax`、`fmin`、`fmod`、`fmod_`、`frexp`、`from_file`、`frombuffer`、`gcd`
- `gcd_`、`geqrf`、`get_default_device`、`get_default_dtype`、`get_deterministic_debug_mode`、`get_float32_matmul_precision`、`get_num_interop_threads`、`get_num_threads`
- `gradient`、`hamming_window`、`hann_window`、`heaviside`、`heaviside_`、`histc`、`histogram`、`hypot`
- `i0`、`i0_`、`igamma`、`igammac`、`imag`、`index_reduce`、`inference_mode`、`inverse`
- `is_conj`、`is_deterministic_algorithms_warn_only_enabled`、`is_inference_mode_enabled`、`is_neg`、`is_storage`、`is_tensor`、`is_warn_always_enabled`、`isin`
- `istft`、`kaiser_window`、`kron`、`lcm`、`lcm_`、`ldexp`、`ldexp_`、`lerp`
- `lgamma`、`lgamma_`、`load`、`log10`、`log10_`、`log1p`、`log1p_`、`log2`
- `log2_`、`logaddexp`、`logaddexp2`、`logdet`、`logit`、`logit_`、`logsumexp`、`lstsq`
- `lu`、`lu_solve`、`lu_unpack`、`matrix_exp`、`matrix_power`、`matrix_rank`、`moveaxis`、`movedim`
- `mps_is_available`、`mul_`、`multiply`、`multiply_`、`mvlgamma`、`mvlgamma_`、`nan_to_num`、`nan_to_num_`
- `nanmean`、`nansum`、`nextafter`、`nextafter_`、`orgqr`、`ormqr`、`pca_lowrank`、`pinverse`
- `polar`、`polygamma`、`polygamma_`、`positive`、`pow_`、`qr`、`quantized_batch_norm`、`quantized_max_pool1d`
- `quantized_max_pool2d`、`rad2deg`、`rad2deg_`、`rand_float`、`rand_out`、`randint_bool`、`randint_int`、`randint_long`
- `randint_out`、`randn_float`、`randperm_out`、`ravel`、`real`、`reciprocal_`、`remainder`、`remainder_`
- `renorm`、`repeat_interleave`、`resolve_conj`、`resolve_neg`、`roll`、`rot90`、`rsqrt_`、`save`
- `searchsorted`、`select_scatter`、`set_default_device`、`set_default_dtype`、`set_default_tensor_type`、`set_deterministic_debug_mode`、`set_float32_matmul_precision`、`set_num_interop_threads`
- `set_num_threads`、`set_printoptions`、`set_warn_always`、`sgn`、`sgn_`、`sign`、`sign_`、`signbit`
- `sinc`、`sinc_`、`sinh`、`sinh_`、`slice_scatter`、`slogdet`、`sparse`、`sparse_coo_tensor`
- `squeeze_`、`stft`、`sub_`、`subtract`、`subtract_`、`svd`、`svd_lowrank`、`symeig`
- `tan`、`tan_`、`tensordot`、`tile`、`trace`、`trapezoid`、`trapz`、`tril`
- `tril_`、`tril_indices`、`triu`、`triu_`、`triu_indices`、`true_divide`、`true_divide_`、`unique`
- `unique_consecutive`、`unsqueeze_`、`use_deterministic_algorithms`、`vander`、`vdot`、`view_as_complex`、`view_as_real`、`xlogy`
- `xlogy_`

## `torch.Tensor`

### 已同名（289）

- `DetachFromDisposeScope`、`DetatchFromDisposeScope`、`Dispose`、`Load`、`MoveToOtherDisposeScope`、`MoveToOuterDisposeScope`、`ReadBytesFromStream`、`ReadCpuBFloat16`
- `ReadCpuBool`、`ReadCpuByte`、`ReadCpuDouble`、`ReadCpuFloat16`、`ReadCpuInt16`、`ReadCpuInt32`、`ReadCpuInt64`、`ReadCpuSByte`
- `ReadCpuSingle`、`ReadCpuValue`、`ToScalar`、`WriteBytesToStream`、`abs`、`abs_`、`absolute`、`absolute_`
- `add`、`addbmm`、`addmm`、`addmv`、`addr`、`adjoint`、`alias`、`align_as`
- `align_to`、`all`、`allclose`、`amax`、`amin`、`aminmax`、`any`、`argmax`
- `argmin`、`argsort`、`argwhere`、`atleast_1d`、`atleast_2d`、`atleast_3d`、`backward`、`baddbmm`
- `bernoulli`、`bernoulli_`、`bfloat16`、`bitwise_and`、`bitwise_and_`、`bitwise_not`、`bitwise_not_`、`bitwise_or`
- `bitwise_or_`、`bitwise_xor`、`bitwise_xor_`、`block_diag`、`bmm`、`bool`、`broadcast_to`、`byte`
- `cauchy_`、`ceil`、`ceil_`、`char`、`chunk`、`clone`、`conj`、`contiguous`
- `copy_`、`cos`、`cos_`、`count_nonzero`、`cpu`、`cuda`、`cumprod`、`cumsum`
- `dequantize`、`detach`、`dim`、`dist`、`div`、`dot`、`double`、`dsplit`
- `element_size`、`eq`、`eq_`、`equal`、`erf`、`erf_`、`erfc`、`erfc_`
- `erfinv`、`erfinv_`、`exp`、`exp_`、`expand`、`expand_as`、`exponential_`、`fill_`
- `fix`、`fix_`、`flatten`、`float`、`floor`、`floor_`、`frac`、`frac_`
- `gather`、`ge`、`ge_`、`gelu`、`gelu_`、`geometric_`、`ger`、`glu`
- `greater`、`greater_equal`、`gt`、`gt_`、`half`、`has_names`、`hsplit`、`index`
- `index_add`、`index_add_`、`index_copy`、`index_copy_`、`index_fill`、`index_fill_`、`index_put_`、`index_select`
- `inner`、`int`、`int_repr`、`is_complex`、`is_contiguous`、`is_cpu`、`is_floating_point`、`is_integral`
- `is_nonzero`、`is_quantized`、`isclose`、`isfinite`、`isinf`、`isnan`、`isneginf`、`isposinf`
- `isreal`、`item`、`kthvalue`、`le`、`le_`、`less`、`less_equal`、`log`
- `log_`、`log_normal_`、`log_sigmoid`、`log_softmax`、`logcumsumexp`、`logical_and`、`logical_and_`、`logical_not`
- `logical_not_`、`logical_or`、`logical_or_`、`logical_xor`、`logical_xor_`、`long`、`lt`、`lt_`
- `masked_fill`、`masked_fill_`、`masked_select`、`matmul`、`max`、`maximum`、`mean`、`median`
- `min`、`minimum`、`mm`、`mode`、`msort`、`mul`、`multinomial`、`mv`
- `nanmedian`、`nanquantile`、`narrow`、`ne`、`ne_`、`neg`、`neg_`、`negative`
- `nonzero`、`norm`、`normal_`、`not_equal`、`numel`、`outer`、`permute`、`poisson`
- `pow`、`prod`、`q_per_channel_axis`、`q_per_channel_scales`、`q_per_channel_zero_points`、`q_scale`、`q_zero_point`、`quantile`
- `rand_like`、`randint_like`、`randn_like`、`random_`、`reciprocal`、`refine_names`、`relu`、`relu_`
- `rename`、`rename_`、`repeat`、`requires_grad_`、`reshape`、`retain_grad`、`round`、`round_`
- `rsqrt`、`scatter`、`scatter_`、`scatter_add`、`scatter_add_`、`select`、`short`、`sigmoid`
- `sigmoid_`、`silu`、`silu_`、`sin`、`sin_`、`size`、`slice`、`softmax`
- `softplus`、`sort`、`split`、`sqrt`、`sqrt_`、`square`、`squeeze`、`std`
- `std_mean`、`storage_offset`、`stride`、`sub`、`sum`、`swapaxes`、`swapdims`、`t`
- `take`、`take_along_dim`、`tanh`、`tanh_`、`tensor_split`、`to`、`to_type`、`topk`
- `transpose`、`trunc`、`trunc_`、`type`、`type_as`、`unbind`、`unflatten`、`uniform_`
- `unsqueeze`、`var`、`var_mean`、`view`、`view_as`、`vsplit`、`where`、`with_requires_grad`
- `zero_`

### 缺少（272）

- `DecoupleFromNativeHandle`、`Equals`、`GetHashCode`、`ToString`、`UnsafeCreateTensor`、`acos`、`acos_`、`acosh`
- `acosh_`、`add_`、`addbmm_`、`addcdiv`、`addcdiv_`、`addcmul`、`addcmul_`、`addmm_`
- `addmv_`、`addr_`、`angle`、`arange_out`、`arccos`、`arccos_`、`arccosh`、`arccosh_`
- `arcsin`、`arcsin_`、`arcsinh`、`arcsinh_`、`arctan`、`arctan2`、`arctan2_`、`arctan_`
- `arctanh`、`arctanh_`、`as_strided`、`asin`、`asin_`、`asinh`、`asinh_`、`atan`
- `atan2`、`atan2_`、`atan_`、`atanh`、`atanh_`、`bincount`、`binomial`、`bitwise_left_shift`
- `bitwise_left_shift_`、`bitwise_right_shift`、`bitwise_right_shift_`、`bucketize`、`cdouble`、`celu`、`celu_`、`cfloat`
- `channel_shuffle`、`cholesky`、`cholesky_inverse`、`cholesky_solve`、`clamp`、`clamp_`、`clamp_max`、`clamp_max_`
- `clamp_min`、`clamp_min_`、`clip`、`conj_physical`、`conj_physical_`、`copysign`、`copysign_`、`corrcoef`
- `cosh`、`cosh_`、`cov`、`cross`、`cummax`、`cummin`、`cumulative_trapezoid`、`data`
- `deg2rad`、`deg2rad_`、`det`、`detach_`、`diag`、`diag_embed`、`diagflat`、`diagonal`
- `diagonal_scatter`、`diff`、`digamma`、`digamma_`、`div_`、`divide`、`divide_`、`elu`
- `elu_`、`empty`、`empty_like`、`exp2`、`exp2_`、`expm1`、`expm1_`、`eye`
- `flip`、`fliplr`、`flipud`、`float_power`、`float_power_`、`floor_divide`、`floor_divide_`、`fmax`
- `fmin`、`fmod`、`fmod_`、`frexp`、`full`、`full_like`、`gcd`、`gcd_`
- `geqrf`、`hardsigmoid`、`hardsigmoid_`、`hardswish`、`hardswish_`、`hardtanh`、`hardtanh_`、`heaviside`
- `heaviside_`、`histc`、`hypot`、`i0`、`i0_`、`igamma`、`igammac`、`inverse`
- `is_conj`、`is_neg`、`is_pinned`、`isin`、`istft`、`kron`、`lcm`、`lcm_`
- `ldexp`、`ldexp_`、`leaky_relu`、`leaky_relu_`、`lerp`、`lerp_`、`less_equal_`、`lgamma`
- `lgamma_`、`load`、`log10`、`log10_`、`log1p`、`log1p_`、`log2`、`log2_`
- `logaddexp`、`logaddexp2`、`logdet`、`logit`、`logit_`、`logsumexp`、`masked_scatter`、`masked_scatter_`
- `matrix_exp`、`matrix_power`、`moveaxis`、`movedim`、`mps`、`mul_`、`multiply`、`mvlgamma`
- `mvlgamma_`、`nan_to_num`、`nan_to_num_`、`nanmean`、`nansum`、`new_empty`、`new_full`、`new_ones`
- `new_zeros`、`nextafter`、`nextafter_`、`nonzero_as_list`、`not_equal_`、`ones`、`ones_like`、`op_MinusMinusGreater`
- `ormqr`、`pin_memory`、`pinverse`、`polygamma`、`polygamma_`、`positive`、`pow_`、`prelu`
- `rad2deg`、`rad2deg_`、`rand_out`、`randint_out`、`randn_out`、`randperm_out`、`ravel`、`reciprocal_`
- `relu6`、`relu6_`、`remainder`、`remainder_`、`renorm`、`repeat_interleave`、`resolve_conj`、`resolve_neg`
- `roll`、`rot90`、`rrelu`、`rrelu_`、`rsqrt_`、`save`、`select_scatter`、`selu`
- `selu_`、`set_`、`sgn`、`sgn_`、`sign`、`sign_`、`signbit`、`sinc`
- `sinc_`、`sinh`、`sinh_`、`slice_scatter`、`squeeze_`、`stft`、`storage`、`sub_`
- `subtract`、`subtract_`、`tan`、`tan_`、`tensordot`、`threshold`、`threshold_`、`tile`
- `to_dense`、`to_sparse`、`tolist`、`trace`、`transpose_`、`trapezoid`、`tril`、`tril_`
- `triu`、`triu_`、`true_divide`、`true_divide_`、`unfold`、`unique`、`unique_consecutive`、`unsqueeze_`
- `vander`、`vdot`、`view_as_complex`、`view_as_real`、`xlogy`、`xlogy_`、`zeros`、`zeros_like`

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

### 已同名（1）

- `vector_norm`

### 缺少（37）

- `cholesky`、`cholesky_ex`、`cond`、`cross`、`det`、`diagonal`、`eig`、`eigh`
- `eigvals`、`eigvalsh`、`householder_product`、`inv`、`inv_ex`、`ldl_factor`、`ldl_factor_ex`、`ldl_solve`
- `lstsq`、`lu`、`lu_factor`、`lu_solve`、`matrix_exp`、`matrix_norm`、`matrix_rank`、`multi_dot`
- `norm`、`pinv`、`qr`、`slogdet`、`solve`、`solve_ex`、`solve_triangular`、`svd`
- `svdvals`、`tensorinv`、`tensorsolve`、`vander`、`vecdot`

## `torch.nn`

### 已同名（42）

- `ConstantPad1d`、`ConstantPad2d`、`ConstantPad3d`、`Conv1d`、`Conv2d`、`Conv3d`、`ConvTranspose1d`、`ConvTranspose2d`
- `ConvTranspose3d`、`CosineSimilarity`、`CrossEntropyLoss`、`Dropout`、`Embedding`、`Embedding_from_pretrained`、`Flatten`、`Fold`
- `GELU`、`GLU`、`L1Loss`、`LayerNorm`、`Linear`、`LogSigmoid`、`LogSoftmax`、`MSELoss`
- `Mish`、`PairwiseDistance`、`Parameter`、`ReLU`、`ReflectionPad1d`、`ReflectionPad2d`、`ReflectionPad3d`、`ReplicationPad1d`
- `ReplicationPad2d`、`ReplicationPad3d`、`Sequential`、`SiLU`、`Sigmoid`、`Softmax`、`Tanh`、`Unflatten`
- `Unfold`、`ZeroPad2d`

### 缺少（93）

- `AdaptiveAvgPool1d`、`AdaptiveAvgPool2d`、`AdaptiveAvgPool3d`、`AdaptiveMaxPool1d`、`AdaptiveMaxPool2d`、`AdaptiveMaxPool3d`、`AlphaDropout`、`AvgPool1d`
- `AvgPool2d`、`AvgPool3d`、`BCELoss`、`BCEWithLogitsLoss`、`BatchNorm1d`、`BatchNorm2d`、`BatchNorm3d`、`Bilinear`
- `CELU`、`CTCLoss`、`ChannelShuffle`、`CosineEmbeddingLoss`、`Dropout1d`、`Dropout2d`、`Dropout3d`、`ELU`
- `EmbeddingBag`、`EmbeddingBag_from_pretrained`、`FeatureAlphaDropout`、`FractionalMaxPool2d`、`FractionalMaxPool3d`、`GRU`、`GRUCell`、`GaussianNLLLoss`
- `GroupNorm`、`Hardshrink`、`Hardsigmoid`、`Hardswish`、`Hardtanh`、`HingeEmbeddingLoss`、`HuberLoss`、`Identity`
- `InstanceNorm1d`、`InstanceNorm2d`、`InstanceNorm3d`、`KLDivLoss`、`LPPool1d`、`LPPool2d`、`LSTM`、`LSTMCell`
- `LeakyReLU`、`LocalResponseNorm`、`MarginRankingLoss`、`MaxPool1d`、`MaxPool2d`、`MaxPool3d`、`MaxUnpool1d`、`MaxUnpool2d`
- `MaxUnpool3d`、`ModuleDict`、`ModuleList`、`MultiLabelMarginLoss`、`MultiLabelSoftMarginLoss`、`MultiMarginLoss`、`MultiheadAttention`、`NLLLoss`
- `PReLU`、`ParameterDict`、`ParameterList`、`PixelShuffle`、`PixelUnshuffle`、`PoissonNLLLoss`、`RNN`、`RNNCell`
- `RReLU`、`ReLU6`、`SELU`、`SmoothL1Loss`、`SoftMarginLoss`、`Softmax2d`、`Softmin`、`Softplus`
- `Softshrink`、`Softsign`、`Tanhshrink`、`Threshold`、`Transformer`、`TransformerDecoder`、`TransformerDecoderLayer`、`TransformerEncoder`
- `TransformerEncoderLayer`、`TripletMarginLoss`、`TripletMarginWithDistanceLoss`、`Upsample`、`call`

## `torch.nn.Module`

### 已同名（31）

- `Create`、`Dispose`、`GetName`、`_to`、`add_module`、`apply`、`buffers`、`call`
- `children`、`eval`、`forward`、`get_buffer`、`get_parameter`、`has_buffer`、`has_parameter`、`load`
- `load_state_dict`、`modules`、`named_buffers`、`named_children`、`named_modules`、`named_parameters`、`parameters`、`register_buffer`
- `register_module`、`register_parameter`、`save`、`save_state_dict`、`state_dict`、`train`、`zero_grad`

### 缺少（0）

## `torch.nn.functional`

### 已同名（35）

- `Mish`、`SiLU`、`binary_cross_entropy_with_logits`、`conv1d`、`conv1d_padding`、`conv2d`、`conv2d_padding`、`conv3d`
- `conv3d_padding`、`conv_transpose1d`、`conv_transpose2d`、`conv_transpose3d`、`cosine_similarity`、`cross_entropy`、`dropout`、`fold`
- `gelu`、`glu`、`l1_loss`、`layer_norm`、`linear`、`log_softmax`、`logsigmoid`、`mish`
- `mse_loss`、`normalize`、`pad`、`pairwise_distance`、`relu`、`scaled_dot_product_attention`、`sigmoid`、`silu`
- `softmax`、`tanh`、`unfold`

### 缺少（96）

- `Hardshrink`、`Hardtanh`、`Softshrink`、`Softsign`、`Tanhshrink`、`Threshold`、`adaptive_avg_pool1d`、`adaptive_avg_pool2d`
- `adaptive_avg_pool3d`、`adaptive_avg_pool3d_backward`、`adaptive_max_pool1d`、`adaptive_max_pool1d_with_indices`、`adaptive_max_pool2d`、`adaptive_max_pool2d_with_indices`、`adaptive_max_pool3d`、`adaptive_max_pool3d_with_indices`
- `affine_grid`、`alpha_dropout`、`avg_pool1d`、`avg_pool2d`、`avg_pool2d_backward`、`avg_pool3d`、`avg_pool3d_backward`、`batch_norm`
- `bilinear`、`binary_cross_entropy`、`celu`、`cosine_embedding_loss`、`ctc_loss`、`dropout1d`、`dropout2d`、`dropout3d`
- `elu`、`feature_alpha_dropout`、`fractional_max_pool2d`、`fractional_max_pool2d_with_indices`、`fractional_max_pool3d`、`fractional_max_pool3d_with_indices`、`gaussian_nll_loss`、`grid_sample`
- `group_norm`、`hardshrink`、`hardsigmoid`、`hardswish`、`hardtanh`、`hinge_embedding_loss`、`huber_loss`、`instance_norm`
- `interpolate`、`kl_div`、`leaky_relu`、`local_response_norm`、`lp_pool1d`、`lp_pool2d`、`margin_ranking_loss`、`max_pool1d`
- `max_pool1d_with_indices`、`max_pool2d`、`max_pool2d_with_indices`、`max_pool3d`、`max_pool3d_with_indices`、`max_unpool1d`、`max_unpool2d`、`max_unpool3d`
- `multi_label_margin_loss`、`multi_margin_loss`、`multilabel_soft_margin_loss`、`nll_loss`、`one_hot`、`pixel_shuffle`、`pixel_unshuffle`、`poisson_nll_loss`
- `prelu`、`relu6`、`rrelu`、`selu`、`smooth_l1_loss`、`soft_margin_loss`、`softmax2d`、`softmin`
- `softplus`、`softshrink`、`softsign`、`tanhshrink`、`threshold`、`triplet_margin_loss`、`triplet_margin_with_distance_loss`、`upsample`
- `upsample_bilinear`、`upsample_nearest`、`upsample_nearest1d`、`upsample_nearest1d_backward`、`upsample_nearest2d`、`upsample_nearest2d_backward`、`upsample_nearest3d`、`upsample_nearest3d_backward`

## `torch.nn.init`

### 已同名（18）

- `CalculateFanInAndFanOut`、`calculate_gain`、`constant_`、`dirac_`、`eye_`、`glorot_normal_`、`glorot_uniform_`、`kaiming_normal_`
- `kaiming_uniform_`、`normal_`、`ones_`、`orthogonal_`、`sparse_`、`trunc_normal_`、`uniform_`、`xavier_normal_`
- `xavier_uniform_`、`zeros_`

### 缺少（0）

## `torch.optim`

### 已同名（3）

- `Adam`、`AdamW`、`SGD`

### 缺少（9）

- `ASGD`、`Adadelta`、`Adagrad`、`Adamax`、`LBFGS`、`NAdam`、`RAdam`、`RMSProp`
- `Rprop`

## `torch.random`

### 已同名（5）

- `get_rng_state`、`initial_seed`、`manual_seed`、`seed`、`set_rng_state`

### 缺少（0）

## `torch.special`

### 已同名（9）

- `erf`、`erfc`、`erfcx`、`erfinv`、`expit`、`log_softmax`、`ndtr`、`ndtri`
- `softmax`

### 缺少（44）

- `airy_ai`、`bessel_j0`、`bessel_j1`、`bessel_y0`、`bessel_y1`、`chebyshev_polynomial_t`、`chebyshev_polynomial_u`、`chebyshev_polynomial_v`
- `chebyshev_polynomial_w`、`digamma`、`entr`、`exp2`、`expm1`、`gammainc`、`gammaincc`、`gammaln`
- `hermite_polynomial_h`、`hermite_polynomial_he`、`i0`、`i0e`、`i1`、`i1e`、`laguerre_polynomial_l`、`legendre_polynomial_p`
- `logit`、`modified_bessel_i0`、`modified_bessel_i1`、`modified_bessel_k0`、`modified_bessel_k1`、`multigammaln`、`polygamma`、`psi`
- `scaled_modified_bessel_k0`、`scaled_modified_bessel_k1`、`shifted_chebyshev_polynomial_t`、`shifted_chebyshev_polynomial_u`、`shifted_chebyshev_polynomial_v`、`shifted_chebyshev_polynomial_w`、`sigmoid`、`sigmoid_`
- `sinc`、`spherical_bessel_j0`、`xlog1py`、`zeta`
