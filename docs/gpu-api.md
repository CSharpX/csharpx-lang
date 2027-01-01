# CUDA Runtime and TorchSharp API inventory

**Across 23 TorchSharp types, 1530 / 1640 (93.3%) method names match within their declaring type and 2103 / 2364 (89.0%) distinct declarations match as text.**

Of the 261 unmatched declarations, 120 have no method of the same name. The other 141 require a review of overloads, parameter names, defaults and type spellings.

CUDA Runtime matches 303 / 303 (100.0%) function names in the supplied header. The [backend call paths](gpu-cuda-routes.md) identify methods that return 801 directly. Device support, errors, precision and performance need separate tests.

`cargo run --example gpu_api` scans the supplied source trees. See [reference versions and reproduction steps](gpu.md#api-inventory).
Each row counts unique public method names. A name match only establishes that a declaration exists.
A signature match requires at least one overload with the same return type, static modifier, type parameters and formal parameter list.
The comparison normalizes whitespace outside quotes, including spacing around commas and default argument assignments. It does not compare C and CSharpX signatures.
The declaration match rate divides exact textual matches by distinct upstream declarations. The scan combines conditional branches and excludes properties, constructors, operators, other types, binary interfaces and hardware behavior.

| Declaring type | Reference names | Matching names | Missing names | Names with a matching signature | Matched / total declarations | Declaration match rate |
|---|---:|---:|---:|---:|---:|---:|
| `Cuda` | 303 | 303 | 0 | — | — | — |
| `DisposeScope` | 9 | 9 | 0 | 9 | 26 / 27 | 96.3% |
| `LifetimeStatistics` | 2 | 2 | 0 | 2 | 2 / 2 | 100.0% |
| `ModuleExtensionMethods` | 15 | 13 | 2 | 13 | 18 / 20 | 90.0% |
| `ScalarExtensionMethods` | 14 | 14 | 0 | 14 | 25 / 25 | 100.0% |
| `TensorExtensionMethods` | 27 | 17 | 10 | 15 | 16 / 32 | 50.0% |
| `ThreadDisposeScopeStatistics` | 2 | 2 | 0 | 2 | 2 / 2 | 100.0% |
| `Utils.TensorAccessor` | 8 | 8 | 0 | 8 | 10 / 10 | 100.0% |
| `torch` | 539 | 470 | 69 | 453 | 788 / 908 | 86.8% |
| `torch.Tensor` | 561 | 532 | 29 | 510 | 644 / 733 | 87.9% |
| `torch.autograd` | 4 | 4 | 0 | 4 | 6 / 6 | 100.0% |
| `torch.cuda` | 6 | 6 | 0 | 5 | 5 / 6 | 83.3% |
| `torch.fft` | 22 | 22 | 0 | 22 | 22 / 22 | 100.0% |
| `torch.linalg` | 38 | 38 | 0 | 38 | 48 / 48 | 100.0% |
| `torch.nn` | 134 | 134 | 0 | 134 | 195 / 195 | 100.0% |
| `torch.nn.IModule` | 1 | 1 | 0 | 1 | 6 / 6 | 100.0% |
| `torch.nn.Module` | 31 | 31 | 0 | 16 | 24 / 45 | 53.3% |
| `torch.nn.functional` | 131 | 131 | 0 | 131 | 157 / 157 | 100.0% |
| `torch.nn.init` | 18 | 18 | 0 | 18 | 18 / 18 | 100.0% |
| `torch.nn.utils.rnn` | 4 | 4 | 0 | 4 | 4 / 4 | 100.0% |
| `torch.nn.utils.rnn.PackedSequence` | 4 | 4 | 0 | 4 | 5 / 5 | 100.0% |
| `torch.optim` | 12 | 12 | 0 | 12 | 24 / 35 | 68.6% |
| `torch.random` | 5 | 5 | 0 | 5 | 5 / 5 | 100.0% |
| `torch.special` | 53 | 53 | 0 | 53 | 53 / 53 | 100.0% |

## `Cuda`

### Matching names (303)

- `cudaArrayGetInfo`, `cudaArrayGetMemoryRequirements`, `cudaArrayGetPlane`, `cudaArrayGetSparseProperties`, `cudaChooseDevice`, `cudaCreateChannelDesc`, `cudaCreateSurfaceObject`, `cudaCreateTextureObject`
- `cudaCtxResetPersistingL2Cache`, `cudaDestroyExternalMemory`, `cudaDestroyExternalSemaphore`, `cudaDestroySurfaceObject`, `cudaDestroyTextureObject`, `cudaDeviceCanAccessPeer`, `cudaDeviceDisablePeerAccess`, `cudaDeviceEnablePeerAccess`
- `cudaDeviceFlushGPUDirectRDMAWrites`, `cudaDeviceGetAttribute`, `cudaDeviceGetByPCIBusId`, `cudaDeviceGetCacheConfig`, `cudaDeviceGetDefaultMemPool`, `cudaDeviceGetGraphMemAttribute`, `cudaDeviceGetLimit`, `cudaDeviceGetMemPool`
- `cudaDeviceGetNvSciSyncAttributes`, `cudaDeviceGetP2PAttribute`, `cudaDeviceGetPCIBusId`, `cudaDeviceGetSharedMemConfig`, `cudaDeviceGetStreamPriorityRange`, `cudaDeviceGetTexture1DLinearMaxWidth`, `cudaDeviceGraphMemTrim`, `cudaDeviceRegisterAsyncNotification`
- `cudaDeviceReset`, `cudaDeviceSetCacheConfig`, `cudaDeviceSetGraphMemAttribute`, `cudaDeviceSetLimit`, `cudaDeviceSetMemPool`, `cudaDeviceSetSharedMemConfig`, `cudaDeviceSynchronize`, `cudaDeviceUnregisterAsyncNotification`
- `cudaDriverGetVersion`, `cudaEventCreate`, `cudaEventCreateWithFlags`, `cudaEventDestroy`, `cudaEventElapsedTime`, `cudaEventQuery`, `cudaEventRecord`, `cudaEventRecordWithFlags`
- `cudaEventSynchronize`, `cudaExternalMemoryGetMappedBuffer`, `cudaExternalMemoryGetMappedMipmappedArray`, `cudaFree`, `cudaFreeArray`, `cudaFreeAsync`, `cudaFreeHost`, `cudaFreeMipmappedArray`
- `cudaFuncGetAttributes`, `cudaFuncGetName`, `cudaFuncGetParamInfo`, `cudaFuncSetAttribute`, `cudaFuncSetCacheConfig`, `cudaFuncSetSharedMemConfig`, `cudaGetChannelDesc`, `cudaGetDevice`
- `cudaGetDeviceCount`, `cudaGetDeviceFlags`, `cudaGetDeviceProperties`, `cudaGetDriverEntryPoint`, `cudaGetDriverEntryPointByVersion`, `cudaGetErrorName`, `cudaGetErrorString`, `cudaGetExportTable`
- `cudaGetFuncBySymbol`, `cudaGetKernel`, `cudaGetLastError`, `cudaGetMipmappedArrayLevel`, `cudaGetSurfaceObjectResourceDesc`, `cudaGetSymbolAddress`, `cudaGetSymbolSize`, `cudaGetTextureObjectResourceDesc`
- `cudaGetTextureObjectResourceViewDesc`, `cudaGetTextureObjectTextureDesc`, `cudaGraphAddChildGraphNode`, `cudaGraphAddDependencies`, `cudaGraphAddDependencies_v2`, `cudaGraphAddEmptyNode`, `cudaGraphAddEventRecordNode`, `cudaGraphAddEventWaitNode`
- `cudaGraphAddExternalSemaphoresSignalNode`, `cudaGraphAddExternalSemaphoresWaitNode`, `cudaGraphAddHostNode`, `cudaGraphAddKernelNode`, `cudaGraphAddMemAllocNode`, `cudaGraphAddMemFreeNode`, `cudaGraphAddMemcpyNode`, `cudaGraphAddMemcpyNode1D`
- `cudaGraphAddMemcpyNodeFromSymbol`, `cudaGraphAddMemcpyNodeToSymbol`, `cudaGraphAddMemsetNode`, `cudaGraphAddNode`, `cudaGraphAddNode_v2`, `cudaGraphChildGraphNodeGetGraph`, `cudaGraphClone`, `cudaGraphConditionalHandleCreate`
- `cudaGraphCreate`, `cudaGraphDebugDotPrint`, `cudaGraphDestroy`, `cudaGraphDestroyNode`, `cudaGraphEventRecordNodeGetEvent`, `cudaGraphEventRecordNodeSetEvent`, `cudaGraphEventWaitNodeGetEvent`, `cudaGraphEventWaitNodeSetEvent`
- `cudaGraphExecChildGraphNodeSetParams`, `cudaGraphExecDestroy`, `cudaGraphExecEventRecordNodeSetEvent`, `cudaGraphExecEventWaitNodeSetEvent`, `cudaGraphExecExternalSemaphoresSignalNodeSetParams`, `cudaGraphExecExternalSemaphoresWaitNodeSetParams`, `cudaGraphExecGetFlags`, `cudaGraphExecHostNodeSetParams`
- `cudaGraphExecKernelNodeSetParams`, `cudaGraphExecMemcpyNodeSetParams`, `cudaGraphExecMemcpyNodeSetParams1D`, `cudaGraphExecMemcpyNodeSetParamsFromSymbol`, `cudaGraphExecMemcpyNodeSetParamsToSymbol`, `cudaGraphExecMemsetNodeSetParams`, `cudaGraphExecNodeSetParams`, `cudaGraphExecUpdate`
- `cudaGraphExternalSemaphoresSignalNodeGetParams`, `cudaGraphExternalSemaphoresSignalNodeSetParams`, `cudaGraphExternalSemaphoresWaitNodeGetParams`, `cudaGraphExternalSemaphoresWaitNodeSetParams`, `cudaGraphGetEdges`, `cudaGraphGetEdges_v2`, `cudaGraphGetNodes`, `cudaGraphGetRootNodes`
- `cudaGraphHostNodeGetParams`, `cudaGraphHostNodeSetParams`, `cudaGraphInstantiate`, `cudaGraphInstantiateWithFlags`, `cudaGraphInstantiateWithParams`, `cudaGraphKernelNodeCopyAttributes`, `cudaGraphKernelNodeGetAttribute`, `cudaGraphKernelNodeGetParams`
- `cudaGraphKernelNodeSetAttribute`, `cudaGraphKernelNodeSetParams`, `cudaGraphLaunch`, `cudaGraphMemAllocNodeGetParams`, `cudaGraphMemFreeNodeGetParams`, `cudaGraphMemcpyNodeGetParams`, `cudaGraphMemcpyNodeSetParams`, `cudaGraphMemcpyNodeSetParams1D`
- `cudaGraphMemcpyNodeSetParamsFromSymbol`, `cudaGraphMemcpyNodeSetParamsToSymbol`, `cudaGraphMemsetNodeGetParams`, `cudaGraphMemsetNodeSetParams`, `cudaGraphNodeFindInClone`, `cudaGraphNodeGetDependencies`, `cudaGraphNodeGetDependencies_v2`, `cudaGraphNodeGetDependentNodes`
- `cudaGraphNodeGetDependentNodes_v2`, `cudaGraphNodeGetEnabled`, `cudaGraphNodeGetType`, `cudaGraphNodeSetEnabled`, `cudaGraphNodeSetParams`, `cudaGraphReleaseUserObject`, `cudaGraphRemoveDependencies`, `cudaGraphRemoveDependencies_v2`
- `cudaGraphRetainUserObject`, `cudaGraphUpload`, `cudaGraphicsMapResources`, `cudaGraphicsResourceGetMappedMipmappedArray`, `cudaGraphicsResourceGetMappedPointer`, `cudaGraphicsResourceSetMapFlags`, `cudaGraphicsSubResourceGetMappedArray`, `cudaGraphicsUnmapResources`
- `cudaGraphicsUnregisterResource`, `cudaHostAlloc`, `cudaHostGetDevicePointer`, `cudaHostGetFlags`, `cudaHostRegister`, `cudaHostUnregister`, `cudaImportExternalMemory`, `cudaImportExternalSemaphore`
- `cudaInitDevice`, `cudaIpcCloseMemHandle`, `cudaIpcGetEventHandle`, `cudaIpcGetMemHandle`, `cudaIpcOpenEventHandle`, `cudaIpcOpenMemHandle`, `cudaLaunchCooperativeKernel`, `cudaLaunchCooperativeKernelMultiDevice`
- `cudaLaunchHostFunc`, `cudaLaunchKernel`, `cudaLaunchKernelExC`, `cudaMalloc`, `cudaMalloc3D`, `cudaMalloc3DArray`, `cudaMallocArray`, `cudaMallocAsync`
- `cudaMallocFromPoolAsync`, `cudaMallocHost`, `cudaMallocManaged`, `cudaMallocMipmappedArray`, `cudaMallocPitch`, `cudaMemAdvise`, `cudaMemAdvise_v2`, `cudaMemGetInfo`
- `cudaMemPoolCreate`, `cudaMemPoolDestroy`, `cudaMemPoolExportPointer`, `cudaMemPoolExportToShareableHandle`, `cudaMemPoolGetAccess`, `cudaMemPoolGetAttribute`, `cudaMemPoolImportFromShareableHandle`, `cudaMemPoolImportPointer`
- `cudaMemPoolSetAccess`, `cudaMemPoolSetAttribute`, `cudaMemPoolTrimTo`, `cudaMemPrefetchAsync`, `cudaMemPrefetchAsync_v2`, `cudaMemRangeGetAttribute`, `cudaMemRangeGetAttributes`, `cudaMemcpy`
- `cudaMemcpy2D`, `cudaMemcpy2DArrayToArray`, `cudaMemcpy2DAsync`, `cudaMemcpy2DFromArray`, `cudaMemcpy2DFromArrayAsync`, `cudaMemcpy2DToArray`, `cudaMemcpy2DToArrayAsync`, `cudaMemcpy3D`
- `cudaMemcpy3DAsync`, `cudaMemcpy3DPeer`, `cudaMemcpy3DPeerAsync`, `cudaMemcpyArrayToArray`, `cudaMemcpyAsync`, `cudaMemcpyFromArray`, `cudaMemcpyFromArrayAsync`, `cudaMemcpyFromSymbol`
- `cudaMemcpyFromSymbolAsync`, `cudaMemcpyPeer`, `cudaMemcpyPeerAsync`, `cudaMemcpyToArray`, `cudaMemcpyToArrayAsync`, `cudaMemcpyToSymbol`, `cudaMemcpyToSymbolAsync`, `cudaMemset`
- `cudaMemset2D`, `cudaMemset2DAsync`, `cudaMemset3D`, `cudaMemset3DAsync`, `cudaMemsetAsync`, `cudaMipmappedArrayGetMemoryRequirements`, `cudaMipmappedArrayGetSparseProperties`, `cudaOccupancyAvailableDynamicSMemPerBlock`
- `cudaOccupancyMaxActiveBlocksPerMultiprocessor`, `cudaOccupancyMaxActiveBlocksPerMultiprocessorWithFlags`, `cudaOccupancyMaxActiveClusters`, `cudaOccupancyMaxPotentialClusterSize`, `cudaPeekAtLastError`, `cudaPointerGetAttributes`, `cudaRuntimeGetVersion`, `cudaSetDevice`
- `cudaSetDeviceFlags`, `cudaSetDoubleForDevice`, `cudaSetDoubleForHost`, `cudaSetValidDevices`, `cudaSignalExternalSemaphoresAsync`, `cudaStreamAddCallback`, `cudaStreamAttachMemAsync`, `cudaStreamBeginCapture`
- `cudaStreamBeginCaptureToGraph`, `cudaStreamCopyAttributes`, `cudaStreamCreate`, `cudaStreamCreateWithFlags`, `cudaStreamCreateWithPriority`, `cudaStreamDestroy`, `cudaStreamEndCapture`, `cudaStreamGetAttribute`
- `cudaStreamGetCaptureInfo`, `cudaStreamGetCaptureInfo_v3`, `cudaStreamGetFlags`, `cudaStreamGetId`, `cudaStreamGetPriority`, `cudaStreamIsCapturing`, `cudaStreamQuery`, `cudaStreamSetAttribute`
- `cudaStreamSynchronize`, `cudaStreamUpdateCaptureDependencies`, `cudaStreamUpdateCaptureDependencies_v2`, `cudaStreamWaitEvent`, `cudaThreadExchangeStreamCaptureMode`, `cudaThreadExit`, `cudaThreadGetCacheConfig`, `cudaThreadGetLimit`
- `cudaThreadSetCacheConfig`, `cudaThreadSetLimit`, `cudaThreadSynchronize`, `cudaUserObjectCreate`, `cudaUserObjectRelease`, `cudaUserObjectRetain`, `cudaWaitExternalSemaphoresAsync`

### Missing names (0)

## `DisposeScope`

### Matching names (9)

- `Attach`, `Contains`, `Detach`, `Dispose`, `DisposeEverything`, `DisposeEverythingBut`, `MarkAsDisposed`, `MoveToOther`
- `MoveToOuter`

### Missing names (0)

## `LifetimeStatistics`

### Matching names (2)

- `Reset`, `ToString`

### Missing names (0)

## `ModuleExtensionMethods`

### Matching names (13)

- `bfloat16`, `bool`, `byte`, `char`, `cpu`, `cuda`, `double`, `float`
- `half`, `int`, `long`, `short`, `to`

### Missing names (2)

- `cdouble`, `cfloat`

## `ScalarExtensionMethods`

### Matching names (14)

- `ToBFloat16`, `ToBFloat16Scalar`, `ToBoolean`, `ToByte`, `ToComplexFloat32`, `ToComplexFloat64`, `ToDouble`, `ToHalf`
- `ToInt16`, `ToInt32`, `ToInt64`, `ToSByte`, `ToScalar`, `ToSingle`

### Missing names (0)

## `TensorExtensionMethods`

### Matching names (17)

- `AsParameter`, `ElementSize`, `IntShape`, `Load`, `Save`, `ToBFloat16`, `ToBoolean`, `ToByte`
- `ToDouble`, `ToHalf`, `ToInt16`, `ToInt32`, `ToInt64`, `ToSByte`, `ToSingle`, `ToTensor`
- `TotalSize`

### Missing names (10)

- `ToComplex32`, `ToComplex64`, `ToComplexFloat32`, `ToComplexFloat64`, `cstr`, `jlstr`, `metastr`, `npstr`
- `print`, `str`

## `ThreadDisposeScopeStatistics`

### Matching names (2)

- `Reset`, `ToString`

### Missing names (0)

## `Utils.TensorAccessor`

### Matching names (8)

- `CopyFrom`, `CopyTo`, `Dispose`, `Equals`, `GetEnumerator`, `GetHashCode`, `ToArray`, `ToNDArray`

### Missing names (0)

## `torch`

### Matching names (470)

- `BoolTensor`, `ByteTensor`, `DoubleTensor`, `FloatTensor`, `IntTensor`, `LongTensor`, `NewDisposeScope`, `ShortTensor`
- `WrappedTensorDisposeScope`, `abs`, `abs_`, `absolute`, `absolute_`, `acos`, `acos_`, `acosh`
- `acosh_`, `add`, `add_`, `addbmm`, `addbmm_`, `addcdiv`, `addcdiv_`, `addcmul`
- `addcmul_`, `addmm`, `addmm_`, `addmv`, `addmv_`, `addr`, `addr_`, `adjoint`
- `all`, `allclose`, `amax`, `amin`, `aminmax`, `angle`, `any`, `arange`
- `arccos`, `arccos_`, `arccosh`, `arccosh_`, `arcsin`, `arcsin_`, `arcsinh`, `arcsinh_`
- `arctan`, `arctan2`, `arctan2_`, `arctan_`, `arctanh`, `arctanh_`, `argmax`, `argmin`
- `argsort`, `argwhere`, `as_tensor`, `asin`, `asin_`, `asinh`, `asinh_`, `atan`
- `atan2`, `atan2_`, `atan_`, `atanh`, `atanh_`, `atleast_1d`, `atleast_2d`, `atleast_3d`
- `baddbmm`, `bernoulli`, `bincount`, `bitwise_and`, `bitwise_and_`, `bitwise_left_shift`, `bitwise_left_shift_`, `bitwise_not`
- `bitwise_not_`, `bitwise_or`, `bitwise_or_`, `bitwise_right_shift`, `bitwise_right_shift_`, `bitwise_xor`, `bitwise_xor_`, `block_diag`
- `bmm`, `broadcast_shapes`, `broadcast_tensors`, `broadcast_to`, `bucketize`, `can_cast`, `cartesian_prod`, `cat`
- `cdist`, `ceil`, `ceil_`, `chain_matmul`, `cholesky`, `cholesky_inverse`, `cholesky_solve`, `chunk`
- `clamp`, `clamp_`, `clamp_max`, `clamp_max_`, `clamp_min`, `clamp_min_`, `clip`, `clone`
- `column_stack`, `complex`, `concat`, `concatenate`, `conj`, `conj_physical`, `conj_physical_`, `copysign`
- `copysign_`, `corrcoef`, `cos`, `cos_`, `cosh`, `cosh_`, `count_nonzero`, `cov`
- `cross`, `cuda_is_available`, `cummax`, `cummin`, `cumprod`, `cumsum`, `cumulative_trapezoid`, `deg2rad`
- `deg2rad_`, `dequantize`, `det`, `device`, `diag`, `diag_embed`, `diagflat`, `diagonal`
- `diagonal_scatter`, `diff`, `digamma`, `digamma_`, `dist`, `div`, `div_`, `divide`
- `divide_`, `dot`, `dsplit`, `dstack`, `empty`, `empty_like`, `empty_strided`, `enable_grad`
- `eq`, `equal`, `erf`, `erf_`, `erfc`, `erfc_`, `erfinv`, `erfinv_`
- `exp`, `exp2`, `exp2_`, `exp_`, `expm1`, `expm1_`, `eye`, `fake_quantize_per_channel_affine`
- `fake_quantize_per_tensor_affine`, `fix`, `fix_`, `flatten`, `flip`, `fliplr`, `flipud`, `float_power`
- `float_power_`, `floor`, `floor_`, `floor_divide`, `floor_divide_`, `fmax`, `fmin`, `fmod`
- `fmod_`, `frac`, `frac_`, `frexp`, `from_array`, `frombuffer`, `full`, `full_like`
- `gather`, `gcd`, `gcd_`, `ge`, `geqrf`, `ger`, `get_rng_state`, `gradient`
- `greater`, `greater_equal`, `gt`, `heaviside`, `heaviside_`, `histc`, `histogram`, `hsplit`
- `hstack`, `hypot`, `i0`, `i0_`, `igamma`, `igammac`, `imag`, `index_add`
- `index_add_`, `index_copy`, `index_copy_`, `index_fill`, `index_fill_`, `index_select`, `initial_seed`, `inner`
- `inverse`, `is_complex`, `is_conj`, `is_floating_point`, `is_grad_enabled`, `is_integral`, `is_neg`, `is_nonzero`
- `is_quantized`, `isclose`, `isfinite`, `isin`, `isinf`, `isnan`, `isneginf`, `isposinf`
- `isreal`, `kron`, `kthvalue`, `lcm`, `lcm_`, `ldexp`, `ldexp_`, `le`
- `lerp`, `less`, `less_equal`, `lgamma`, `lgamma_`, `linspace`, `log`, `log10`
- `log10_`, `log1p`, `log1p_`, `log2`, `log2_`, `log_`, `logaddexp`, `logaddexp2`
- `logcumsumexp`, `logdet`, `logical_and`, `logical_and_`, `logical_not`, `logical_or`, `logical_or_`, `logical_xor`
- `logical_xor_`, `logit`, `logit_`, `logspace`, `logsumexp`, `lstsq`, `lt`, `lu`
- `lu_solve`, `lu_unpack`, `manual_seed`, `masked_select`, `matmul`, `matrix_exp`, `matrix_power`, `matrix_rank`
- `max`, `max_int_value`, `maximum`, `mean`, `median`, `meshgrid`, `min`, `minimum`
- `mm`, `mode`, `moveaxis`, `movedim`, `msort`, `mul`, `mul_`, `multinomial`
- `multiply`, `multiply_`, `mv`, `mvlgamma`, `mvlgamma_`, `nan_to_num`, `nan_to_num_`, `nanmean`
- `nanmedian`, `nanquantile`, `nansum`, `narrow`, `ne`, `neg`, `neg_`, `negative`
- `negative_`, `nextafter`, `nextafter_`, `no_grad`, `nonzero`, `norm`, `normal`, `not_equal`
- `numel`, `ones`, `ones_like`, `orgqr`, `ormqr`, `outer`, `permute`, `pinverse`
- `poisson`, `polar`, `polygamma`, `polygamma_`, `positive`, `pow`, `pow_`, `prod`
- `promote_types`, `quantile`, `quantize_per_channel`, `quantize_per_tensor`, `rad2deg`, `rad2deg_`, `rand`, `rand_like`
- `randint`, `randint_like`, `randn`, `randn_like`, `randperm`, `ravel`, `real`, `reciprocal`
- `reciprocal_`, `remainder`, `remainder_`, `renorm`, `repeat_interleave`, `reshape`, `resolve_conj`, `resolve_neg`
- `result_type`, `roll`, `rot90`, `round`, `round_`, `row_stack`, `rsqrt`, `rsqrt_`
- `scatter`, `scatter_`, `scatter_add`, `scatter_add_`, `searchsorted`, `seed`, `select`, `select_scatter`
- `set_grad_enabled`, `set_rng_state`, `sgn`, `sgn_`, `sigmoid`, `sigmoid_`, `sign`, `sign_`
- `signbit`, `sin`, `sin_`, `sinc`, `sinc_`, `sinh`, `sinh_`, `slice_scatter`
- `slogdet`, `softmax`, `sort`, `split`, `sqrt`, `sqrt_`, `square`, `squeeze`
- `squeeze_`, `stack`, `std`, `std_mean`, `sub`, `sub_`, `subtract`, `subtract_`
- `sum`, `swapaxes`, `swapdims`, `t`, `take`, `take_along_dim`, `tan`, `tan_`
- `tanh`, `tanh_`, `tensor`, `tensor_split`, `tensordot`, `tile`, `topk`, `trace`
- `transpose`, `trapezoid`, `trapz`, `tril`, `tril_`, `tril_indices`, `triu`, `triu_`
- `triu_indices`, `true_divide`, `true_divide_`, `trunc`, `trunc_`, `unbind`, `unflatten`, `unsqueeze`
- `unsqueeze_`, `vander`, `var`, `var_mean`, `vdot`, `view_as_complex`, `view_as_real`, `vsplit`
- `vstack`, `where`, `xlogy`, `xlogy_`, `zeros`, `zeros_like`

### Missing names (69)

- `CheckForErrors`, `InitializeDevice`, `InitializeDeviceType`, `NormalizeNuGetVersion`, `TryInitializeDeviceType`, `_assert`, `_sample_dirichlet`, `_standard_gamma`
- `are_deterministic_algorithms_enabled`, `bartlett_window`, `binomial`, `blackman_window`, `combinations`, `compiled_with_cxx11_abi`, `eig`, `einsum`
- `finfo`, `from_file`, `get_default_device`, `get_default_dtype`, `get_deterministic_debug_mode`, `get_float32_matmul_precision`, `get_num_interop_threads`, `get_num_threads`
- `hamming_window`, `hann_window`, `index_reduce`, `inference_mode`, `is_deterministic_algorithms_warn_only_enabled`, `is_inference_mode_enabled`, `is_storage`, `is_tensor`
- `is_warn_always_enabled`, `istft`, `kaiser_window`, `load`, `mps_is_available`, `pca_lowrank`, `qr`, `quantized_batch_norm`
- `quantized_max_pool1d`, `quantized_max_pool2d`, `rand_float`, `rand_out`, `randint_bool`, `randint_int`, `randint_long`, `randint_out`
- `randn_float`, `randperm_out`, `save`, `set_default_device`, `set_default_dtype`, `set_default_tensor_type`, `set_deterministic_debug_mode`, `set_float32_matmul_precision`
- `set_num_interop_threads`, `set_num_threads`, `set_printoptions`, `set_warn_always`, `sparse`, `sparse_coo_tensor`, `stft`, `svd`
- `svd_lowrank`, `symeig`, `unique`, `unique_consecutive`, `use_deterministic_algorithms`

## `torch.Tensor`

### Matching names (532)

- `DetachFromDisposeScope`, `DetatchFromDisposeScope`, `Dispose`, `Load`, `MoveToOtherDisposeScope`, `MoveToOuterDisposeScope`, `ReadBytesFromStream`, `ReadCpuBFloat16`
- `ReadCpuBool`, `ReadCpuByte`, `ReadCpuDouble`, `ReadCpuFloat16`, `ReadCpuInt16`, `ReadCpuInt32`, `ReadCpuInt64`, `ReadCpuSByte`
- `ReadCpuSingle`, `ReadCpuValue`, `ToScalar`, `WriteBytesToStream`, `abs`, `abs_`, `absolute`, `absolute_`
- `acos`, `acos_`, `acosh`, `acosh_`, `add`, `add_`, `addbmm`, `addbmm_`
- `addcdiv`, `addcdiv_`, `addcmul`, `addcmul_`, `addmm`, `addmm_`, `addmv`, `addmv_`
- `addr`, `addr_`, `adjoint`, `alias`, `align_as`, `align_to`, `all`, `allclose`
- `amax`, `amin`, `aminmax`, `angle`, `any`, `arccos`, `arccos_`, `arccosh`
- `arccosh_`, `arcsin`, `arcsin_`, `arcsinh`, `arcsinh_`, `arctan`, `arctan2`, `arctan2_`
- `arctan_`, `arctanh`, `arctanh_`, `argmax`, `argmin`, `argsort`, `argwhere`, `as_strided`
- `asin`, `asin_`, `asinh`, `asinh_`, `atan`, `atan2`, `atan2_`, `atan_`
- `atanh`, `atanh_`, `atleast_1d`, `atleast_2d`, `atleast_3d`, `backward`, `baddbmm`, `bernoulli`
- `bernoulli_`, `bfloat16`, `bincount`, `bitwise_and`, `bitwise_and_`, `bitwise_left_shift`, `bitwise_left_shift_`, `bitwise_not`
- `bitwise_not_`, `bitwise_or`, `bitwise_or_`, `bitwise_right_shift`, `bitwise_right_shift_`, `bitwise_xor`, `bitwise_xor_`, `block_diag`
- `bmm`, `bool`, `broadcast_to`, `bucketize`, `byte`, `cauchy_`, `ceil`, `ceil_`
- `celu`, `celu_`, `channel_shuffle`, `char`, `cholesky`, `cholesky_inverse`, `cholesky_solve`, `chunk`
- `clamp`, `clamp_`, `clamp_max`, `clamp_max_`, `clamp_min`, `clamp_min_`, `clip`, `clone`
- `conj`, `conj_physical`, `conj_physical_`, `contiguous`, `copy_`, `copysign`, `copysign_`, `corrcoef`
- `cos`, `cos_`, `cosh`, `cosh_`, `count_nonzero`, `cov`, `cpu`, `cross`
- `cuda`, `cummax`, `cummin`, `cumprod`, `cumsum`, `cumulative_trapezoid`, `data`, `deg2rad`
- `deg2rad_`, `dequantize`, `det`, `detach`, `detach_`, `diag`, `diag_embed`, `diagflat`
- `diagonal`, `diagonal_scatter`, `diff`, `digamma`, `digamma_`, `dim`, `dist`, `div`
- `div_`, `divide`, `divide_`, `dot`, `double`, `dsplit`, `element_size`, `elu`
- `elu_`, `empty`, `empty_like`, `eq`, `eq_`, `equal`, `erf`, `erf_`
- `erfc`, `erfc_`, `erfinv`, `erfinv_`, `exp`, `exp2`, `exp2_`, `exp_`
- `expand`, `expand_as`, `expm1`, `expm1_`, `exponential_`, `eye`, `fill_`, `fix`
- `fix_`, `flatten`, `flip`, `fliplr`, `flipud`, `float`, `float_power`, `float_power_`
- `floor`, `floor_`, `floor_divide`, `floor_divide_`, `fmax`, `fmin`, `fmod`, `fmod_`
- `frac`, `frac_`, `frexp`, `full`, `full_like`, `gather`, `gcd`, `gcd_`
- `ge`, `ge_`, `gelu`, `gelu_`, `geometric_`, `geqrf`, `ger`, `glu`
- `greater`, `greater_equal`, `gt`, `gt_`, `half`, `hardsigmoid`, `hardsigmoid_`, `hardswish`
- `hardswish_`, `hardtanh`, `hardtanh_`, `has_names`, `heaviside`, `heaviside_`, `histc`, `hsplit`
- `hypot`, `i0`, `i0_`, `igamma`, `igammac`, `index`, `index_add`, `index_add_`
- `index_copy`, `index_copy_`, `index_fill`, `index_fill_`, `index_put_`, `index_select`, `inner`, `int`
- `int_repr`, `inverse`, `is_complex`, `is_conj`, `is_contiguous`, `is_cpu`, `is_floating_point`, `is_integral`
- `is_neg`, `is_nonzero`, `is_quantized`, `isclose`, `isfinite`, `isin`, `isinf`, `isnan`
- `isneginf`, `isposinf`, `isreal`, `item`, `kron`, `kthvalue`, `lcm`, `lcm_`
- `ldexp`, `ldexp_`, `le`, `le_`, `leaky_relu`, `leaky_relu_`, `lerp`, `lerp_`
- `less`, `less_equal`, `less_equal_`, `lgamma`, `lgamma_`, `log`, `log10`, `log10_`
- `log1p`, `log1p_`, `log2`, `log2_`, `log_`, `log_normal_`, `log_sigmoid`, `log_softmax`
- `logaddexp`, `logaddexp2`, `logcumsumexp`, `logdet`, `logical_and`, `logical_and_`, `logical_not`, `logical_not_`
- `logical_or`, `logical_or_`, `logical_xor`, `logical_xor_`, `logit`, `logit_`, `logsumexp`, `long`
- `lt`, `lt_`, `masked_fill`, `masked_fill_`, `masked_select`, `matmul`, `matrix_exp`, `matrix_power`
- `max`, `maximum`, `mean`, `median`, `min`, `minimum`, `mm`, `mode`
- `moveaxis`, `movedim`, `msort`, `mul`, `mul_`, `multinomial`, `multiply`, `mv`
- `mvlgamma`, `mvlgamma_`, `nan_to_num`, `nan_to_num_`, `nanmean`, `nanmedian`, `nanquantile`, `nansum`
- `narrow`, `ne`, `ne_`, `neg`, `neg_`, `negative`, `new_empty`, `new_full`
- `new_ones`, `new_zeros`, `nextafter`, `nextafter_`, `nonzero`, `nonzero_as_list`, `norm`, `normal_`
- `not_equal`, `not_equal_`, `numel`, `ones`, `ones_like`, `ormqr`, `outer`, `permute`
- `pinverse`, `poisson`, `polygamma`, `polygamma_`, `positive`, `pow`, `pow_`, `prelu`
- `prod`, `q_per_channel_axis`, `q_per_channel_scales`, `q_per_channel_zero_points`, `q_scale`, `q_zero_point`, `quantile`, `rad2deg`
- `rad2deg_`, `rand_like`, `randint_like`, `randn_like`, `random_`, `ravel`, `reciprocal`, `reciprocal_`
- `refine_names`, `relu`, `relu6`, `relu6_`, `relu_`, `remainder`, `remainder_`, `rename`
- `rename_`, `renorm`, `repeat`, `repeat_interleave`, `requires_grad_`, `reshape`, `resolve_conj`, `resolve_neg`
- `retain_grad`, `roll`, `rot90`, `round`, `round_`, `rrelu`, `rrelu_`, `rsqrt`
- `rsqrt_`, `scatter`, `scatter_`, `scatter_add`, `scatter_add_`, `select`, `select_scatter`, `selu`
- `selu_`, `set_`, `sgn`, `sgn_`, `short`, `sigmoid`, `sigmoid_`, `sign`
- `sign_`, `signbit`, `silu`, `silu_`, `sin`, `sin_`, `sinc`, `sinc_`
- `sinh`, `sinh_`, `size`, `slice`, `slice_scatter`, `softmax`, `softplus`, `sort`
- `split`, `sqrt`, `sqrt_`, `square`, `squeeze`, `squeeze_`, `std`, `std_mean`
- `storage_offset`, `stride`, `sub`, `sub_`, `subtract`, `subtract_`, `sum`, `swapaxes`
- `swapdims`, `t`, `take`, `take_along_dim`, `tan`, `tan_`, `tanh`, `tanh_`
- `tensor_split`, `tensordot`, `threshold`, `threshold_`, `tile`, `to`, `to_type`, `topk`
- `trace`, `transpose`, `transpose_`, `trapezoid`, `tril`, `tril_`, `triu`, `triu_`
- `true_divide`, `true_divide_`, `trunc`, `trunc_`, `type`, `type_as`, `unbind`, `unflatten`
- `unfold`, `uniform_`, `unsqueeze`, `unsqueeze_`, `vander`, `var`, `var_mean`, `vdot`
- `view`, `view_as`, `view_as_complex`, `view_as_real`, `vsplit`, `where`, `with_requires_grad`, `xlogy`
- `xlogy_`, `zero_`, `zeros`, `zeros_like`

### Missing names (29)

- `DecoupleFromNativeHandle`, `Equals`, `GetHashCode`, `ToString`, `UnsafeCreateTensor`, `arange_out`, `binomial`, `cdouble`
- `cfloat`, `is_pinned`, `istft`, `load`, `masked_scatter`, `masked_scatter_`, `mps`, `op_MinusMinusGreater`
- `pin_memory`, `rand_out`, `randint_out`, `randn_out`, `randperm_out`, `save`, `stft`, `storage`
- `to_dense`, `to_sparse`, `tolist`, `unique`, `unique_consecutive`

## `torch.autograd`

### Matching names (4)

- `backward`, `detect_anomaly`, `grad`, `set_detect_anomaly`

### Missing names (0)

## `torch.cuda`

### Matching names (6)

- `device_count`, `is_available`, `is_cudnn_available`, `manual_seed`, `manual_seed_all`, `synchronize`

### Missing names (0)

## `torch.fft`

### Matching names (22)

- `fft2`, `fft_`, `fftfreq`, `fftn`, `fftshift`, `hfft`, `hfft2`, `hfftn`
- `ifft`, `ifft2`, `ifftn`, `ifftshift`, `ihfft`, `ihfft2`, `ihfftn`, `irfft`
- `irfft2`, `irfftn`, `rfft`, `rfft2`, `rfftfreq`, `rfftn`

### Missing names (0)

## `torch.linalg`

### Matching names (38)

- `cholesky`, `cholesky_ex`, `cond`, `cross`, `det`, `diagonal`, `eig`, `eigh`
- `eigvals`, `eigvalsh`, `householder_product`, `inv`, `inv_ex`, `ldl_factor`, `ldl_factor_ex`, `ldl_solve`
- `lstsq`, `lu`, `lu_factor`, `lu_solve`, `matrix_exp`, `matrix_norm`, `matrix_rank`, `multi_dot`
- `norm`, `pinv`, `qr`, `slogdet`, `solve`, `solve_ex`, `solve_triangular`, `svd`
- `svdvals`, `tensorinv`, `tensorsolve`, `vander`, `vecdot`, `vector_norm`

### Missing names (0)

## `torch.nn`

### Matching names (134)

- `AdaptiveAvgPool1d`, `AdaptiveAvgPool2d`, `AdaptiveAvgPool3d`, `AdaptiveMaxPool1d`, `AdaptiveMaxPool2d`, `AdaptiveMaxPool3d`, `AlphaDropout`, `AvgPool1d`
- `AvgPool2d`, `AvgPool3d`, `BCELoss`, `BCEWithLogitsLoss`, `BatchNorm1d`, `BatchNorm2d`, `BatchNorm3d`, `Bilinear`
- `CELU`, `CTCLoss`, `ChannelShuffle`, `ConstantPad1d`, `ConstantPad2d`, `ConstantPad3d`, `Conv1d`, `Conv2d`
- `Conv3d`, `ConvTranspose1d`, `ConvTranspose2d`, `ConvTranspose3d`, `CosineEmbeddingLoss`, `CosineSimilarity`, `CrossEntropyLoss`, `Dropout`
- `Dropout1d`, `Dropout2d`, `Dropout3d`, `ELU`, `Embedding`, `EmbeddingBag`, `EmbeddingBag_from_pretrained`, `Embedding_from_pretrained`
- `FeatureAlphaDropout`, `Flatten`, `Fold`, `FractionalMaxPool2d`, `FractionalMaxPool3d`, `GELU`, `GLU`, `GRU`
- `GRUCell`, `GaussianNLLLoss`, `GroupNorm`, `Hardshrink`, `Hardsigmoid`, `Hardswish`, `Hardtanh`, `HingeEmbeddingLoss`
- `HuberLoss`, `Identity`, `InstanceNorm1d`, `InstanceNorm2d`, `InstanceNorm3d`, `KLDivLoss`, `L1Loss`, `LPPool1d`
- `LPPool2d`, `LSTM`, `LSTMCell`, `LayerNorm`, `LeakyReLU`, `Linear`, `LocalResponseNorm`, `LogSigmoid`
- `LogSoftmax`, `MSELoss`, `MarginRankingLoss`, `MaxPool1d`, `MaxPool2d`, `MaxPool3d`, `MaxUnpool1d`, `MaxUnpool2d`
- `MaxUnpool3d`, `Mish`, `ModuleDict`, `ModuleList`, `MultiLabelMarginLoss`, `MultiLabelSoftMarginLoss`, `MultiMarginLoss`, `MultiheadAttention`
- `NLLLoss`, `PReLU`, `PairwiseDistance`, `Parameter`, `ParameterDict`, `ParameterList`, `PixelShuffle`, `PixelUnshuffle`
- `PoissonNLLLoss`, `RNN`, `RNNCell`, `RReLU`, `ReLU`, `ReLU6`, `ReflectionPad1d`, `ReflectionPad2d`
- `ReflectionPad3d`, `ReplicationPad1d`, `ReplicationPad2d`, `ReplicationPad3d`, `SELU`, `Sequential`, `SiLU`, `Sigmoid`
- `SmoothL1Loss`, `SoftMarginLoss`, `Softmax`, `Softmax2d`, `Softmin`, `Softplus`, `Softshrink`, `Softsign`
- `Tanh`, `Tanhshrink`, `Threshold`, `Transformer`, `TransformerDecoder`, `TransformerDecoderLayer`, `TransformerEncoder`, `TransformerEncoderLayer`
- `TripletMarginLoss`, `TripletMarginWithDistanceLoss`, `Unflatten`, `Unfold`, `Upsample`, `ZeroPad2d`

### Missing names (0)

## `torch.nn.IModule`

### Matching names (1)

- `call`

### Missing names (0)

## `torch.nn.Module`

### Matching names (31)

- `Create`, `Dispose`, `GetName`, `_to`, `add_module`, `apply`, `buffers`, `call`
- `children`, `eval`, `forward`, `get_buffer`, `get_parameter`, `has_buffer`, `has_parameter`, `load`
- `load_state_dict`, `modules`, `named_buffers`, `named_children`, `named_modules`, `named_parameters`, `parameters`, `register_buffer`
- `register_module`, `register_parameter`, `save`, `save_state_dict`, `state_dict`, `train`, `zero_grad`

### Missing names (0)

## `torch.nn.functional`

### Matching names (131)

- `Hardshrink`, `Hardtanh`, `Mish`, `SiLU`, `Softshrink`, `Softsign`, `Tanhshrink`, `Threshold`
- `adaptive_avg_pool1d`, `adaptive_avg_pool2d`, `adaptive_avg_pool3d`, `adaptive_avg_pool3d_backward`, `adaptive_max_pool1d`, `adaptive_max_pool1d_with_indices`, `adaptive_max_pool2d`, `adaptive_max_pool2d_with_indices`
- `adaptive_max_pool3d`, `adaptive_max_pool3d_with_indices`, `affine_grid`, `alpha_dropout`, `avg_pool1d`, `avg_pool2d`, `avg_pool2d_backward`, `avg_pool3d`
- `avg_pool3d_backward`, `batch_norm`, `bilinear`, `binary_cross_entropy`, `binary_cross_entropy_with_logits`, `celu`, `conv1d`, `conv1d_padding`
- `conv2d`, `conv2d_padding`, `conv3d`, `conv3d_padding`, `conv_transpose1d`, `conv_transpose2d`, `conv_transpose3d`, `cosine_embedding_loss`
- `cosine_similarity`, `cross_entropy`, `ctc_loss`, `dropout`, `dropout1d`, `dropout2d`, `dropout3d`, `elu`
- `feature_alpha_dropout`, `fold`, `fractional_max_pool2d`, `fractional_max_pool2d_with_indices`, `fractional_max_pool3d`, `fractional_max_pool3d_with_indices`, `gaussian_nll_loss`, `gelu`
- `glu`, `grid_sample`, `group_norm`, `hardshrink`, `hardsigmoid`, `hardswish`, `hardtanh`, `hinge_embedding_loss`
- `huber_loss`, `instance_norm`, `interpolate`, `kl_div`, `l1_loss`, `layer_norm`, `leaky_relu`, `linear`
- `local_response_norm`, `log_softmax`, `logsigmoid`, `lp_pool1d`, `lp_pool2d`, `margin_ranking_loss`, `max_pool1d`, `max_pool1d_with_indices`
- `max_pool2d`, `max_pool2d_with_indices`, `max_pool3d`, `max_pool3d_with_indices`, `max_unpool1d`, `max_unpool2d`, `max_unpool3d`, `mish`
- `mse_loss`, `multi_label_margin_loss`, `multi_margin_loss`, `multilabel_soft_margin_loss`, `nll_loss`, `normalize`, `one_hot`, `pad`
- `pairwise_distance`, `pixel_shuffle`, `pixel_unshuffle`, `poisson_nll_loss`, `prelu`, `relu`, `relu6`, `rrelu`
- `scaled_dot_product_attention`, `selu`, `sigmoid`, `silu`, `smooth_l1_loss`, `soft_margin_loss`, `softmax`, `softmax2d`
- `softmin`, `softplus`, `softshrink`, `softsign`, `tanh`, `tanhshrink`, `threshold`, `triplet_margin_loss`
- `triplet_margin_with_distance_loss`, `unfold`, `upsample`, `upsample_bilinear`, `upsample_nearest`, `upsample_nearest1d`, `upsample_nearest1d_backward`, `upsample_nearest2d`
- `upsample_nearest2d_backward`, `upsample_nearest3d`, `upsample_nearest3d_backward`

### Missing names (0)

## `torch.nn.init`

### Matching names (18)

- `CalculateFanInAndFanOut`, `calculate_gain`, `constant_`, `dirac_`, `eye_`, `glorot_normal_`, `glorot_uniform_`, `kaiming_normal_`
- `kaiming_uniform_`, `normal_`, `ones_`, `orthogonal_`, `sparse_`, `trunc_normal_`, `uniform_`, `xavier_normal_`
- `xavier_uniform_`, `zeros_`

### Missing names (0)

## `torch.nn.utils.rnn`

### Matching names (4)

- `pack_padded_sequence`, `pack_sequence`, `pad_packed_sequence`, `pad_sequence`

### Missing names (0)

## `torch.nn.utils.rnn.PackedSequence`

### Matching names (4)

- `DetachFromDisposeScope`, `Dispose`, `MoveToOtherDisposeScope`, `MoveToOuterDisposeScope`

### Missing names (0)

## `torch.optim`

### Matching names (12)

- `ASGD`, `Adadelta`, `Adagrad`, `Adam`, `AdamW`, `Adamax`, `LBFGS`, `NAdam`
- `RAdam`, `RMSProp`, `Rprop`, `SGD`

### Missing names (0)

## `torch.random`

### Matching names (5)

- `get_rng_state`, `initial_seed`, `manual_seed`, `seed`, `set_rng_state`

### Missing names (0)

## `torch.special`

### Matching names (53)

- `airy_ai`, `bessel_j0`, `bessel_j1`, `bessel_y0`, `bessel_y1`, `chebyshev_polynomial_t`, `chebyshev_polynomial_u`, `chebyshev_polynomial_v`
- `chebyshev_polynomial_w`, `digamma`, `entr`, `erf`, `erfc`, `erfcx`, `erfinv`, `exp2`
- `expit`, `expm1`, `gammainc`, `gammaincc`, `gammaln`, `hermite_polynomial_h`, `hermite_polynomial_he`, `i0`
- `i0e`, `i1`, `i1e`, `laguerre_polynomial_l`, `legendre_polynomial_p`, `log_softmax`, `logit`, `modified_bessel_i0`
- `modified_bessel_i1`, `modified_bessel_k0`, `modified_bessel_k1`, `multigammaln`, `ndtr`, `ndtri`, `polygamma`, `psi`
- `scaled_modified_bessel_k0`, `scaled_modified_bessel_k1`, `shifted_chebyshev_polynomial_t`, `shifted_chebyshev_polynomial_u`, `shifted_chebyshev_polynomial_v`, `shifted_chebyshev_polynomial_w`, `sigmoid`, `sigmoid_`
- `sinc`, `softmax`, `spherical_bessel_j0`, `xlog1py`, `zeta`

### Missing names (0)
