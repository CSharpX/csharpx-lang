# CUDA Runtime failures on Ascend

## Scope and evidence

The experiment uses CUDA Runtime 12.6 headers as a reference. On `ascend`, `ascend-a2` and `ascend-a3`,
**all overloads of the following 19 functions return 801 directly**. Two occupancy wrappers always
call one of them. That gives **at least 21 names that always fail**. Conditional and indirect failures
also exist. Neither `303 - 19` nor `303 - 21` measures how much of the API works.

1. [verify_cuda_routes.py](../tools/verify_cuda_routes.py) generates the [call path table](gpu-cuda-routes.md)
   from 303 names and 374 calls. It inspects direct `ret i32` instructions in unoptimized host LLVM IR
   and checks reachability of `cudart` and `ascendcl` imports. An indirect import may only query a device
   or allocate memory.
2. [AscendUnsupported.Verify](../tests/gpu/AscendAbi.csxx) calls all 19 entries and both wrappers against
   a [driver test double](../tests/gpu/ascend_abi.c). It checks return codes, cleared outputs and default
   values with `CSXX_ASCEND` and with `CSXX_ASCEND + CSXX_ASCEND_A2`.
   [A2 and A3 share the latter configuration](../src/gpu.rs). No Ascend hardware ran these tests.
   Where no valid device or graphics handle can be constructed, the tests pass placeholders.
   The conclusion for all inputs also relies on source and IR inspection.
3. A **platform contract** requires an NVIDIA object, protocol or CUDA ABI. A **hardware requirement**
   lacks a verified equivalent guarantee or resource model. An **implementation gap** needs runtime,
   resource tracking, compiler metadata or scheduler work. Categories can overlap.
   A return code alone cannot establish that a chip will never support the operation.

## Per-function audit

| No. | CUDA entry | Implementation | Constraint | Effect and next step |
|---:|---|---|---|---|
| 1 | `cudaCtxResetPersistingL2Cache` | [DeviceControl:247](../runtime/gpu/DeviceControl.csxx#L247) | Hardware requirement | The context cannot reset persisting cache lines to the normal policy. Stream synchronization cannot substitute for a verified cache control primitive. |
| 2 | `cudaDeviceFlushGPUDirectRDMAWrites` | [DeviceControl:274](../runtime/gpu/DeviceControl.csxx#L274) | Platform contract, Hardware requirement | The requested scope cannot be guaranteed to observe external RDMA writes. Verify the writer, receiving device and visibility domain on the actual interconnect. Ordinary event completion is insufficient. |
| 3 | `cudaDeviceGetNvSciSyncAttributes` | [DeviceControl:273](../runtime/gpu/DeviceControl.csxx#L273) | Platform contract | The NvSciSync attribute list remains empty, so peers cannot negotiate wait and signal capabilities. The existing external semaphore path does not create this object. |
| 4 | `cudaDeviceGetSharedMemConfig` | [DeviceControl:223](../runtime/gpu/DeviceControl.csxx#L223) | Hardware requirement | The output is the default enum with an error. Do not use it to choose four- or eight-byte bank access. The setter only validates the enum and leaves UB layout unchanged. Expose vendor layout information separately. |
| 5 | `cudaDriverGetVersion` | [DeviceProperties:353](../runtime/gpu/DeviceProperties.csxx#L353) | Platform contract | Writes zero and reports an error. Clients cannot select features by the maximum CUDA version supported by the driver. CUDA can report version zero when no driver is present. Query the actual platform driver separately. |
| 6 | `cudaRuntimeGetVersion` | [DeviceProperties:358](../runtime/gpu/DeviceProperties.csxx#L358) | Platform contract | Writes zero and reports an error. Neither the CANN version nor the 12.6 header used during compilation establishes the loaded CUDA Runtime version. |
| 7 | `cudaGetExportTable` | [DriverInterop:62](../runtime/gpu/DriverInterop.csxx#L62) | Platform contract | Returns a null pointer and an error. No function table implements the NVIDIA UUID and ABI. Substituting similarly named ACL symbols would call the wrong functions. |
| 8 | `cudaGraphicsUnregisterResource` | [ExternalResources:242](../runtime/gpu/ExternalResources.csxx#L242) | Implementation gap, Platform contract | No graphics API registration handle or ownership record exists to release. Implement supported imports, reference counts and ordered unregistration first. |
| 9 | `cudaGraphicsResourceSetMapFlags` | [ExternalResources:244](../runtime/gpu/ExternalResources.csxx#L244) | Implementation gap | The resource cannot retain read-only or write-discard flags for the next mapping. Track mapping state and reject illegal changes. |
| 10 | `cudaGraphicsMapResources` | [ExternalResources:246](../runtime/gpu/ExternalResources.csxx#L246) | Implementation gap, Platform contract | The graphics queue cannot hand resources to a compute stream. Validate the full batch, reject duplicates, wait for graphics writes and roll back on failure. |
| 11 | `cudaGraphicsUnmapResources` | [ExternalResources:248](../runtime/gpu/ExternalResources.csxx#L248) | Implementation gap, Platform contract | Compute writes cannot be published to the graphics client. Wait for prior stream work and invalidate issued mapped views. |
| 12 | `cudaGraphicsResourceGetMappedPointer` | [ExternalResources:250](../runtime/gpu/ExternalResources.csxx#L250) | Implementation gap | Clears the pointer and length. Start with linear buffers and validate the mapping generation, capacity, device and permissions. |
| 13 | `cudaGraphicsSubResourceGetMappedArray` | [ExternalResources:252](../runtime/gpu/ExternalResources.csxx#L252) | Implementation gap, Hardware requirement | Returns a null array handle. Resolve the image format, layer, mip level and tiling before calculating an address. Row-major arithmetic is unsafe here. |
| 14 | `cudaGraphicsResourceGetMappedMipmappedArray` | [ExternalResources:254](../runtime/gpu/ExternalResources.csxx#L254) | Implementation gap, Hardware requirement | Returns a null hierarchy handle. Track the full mip chain, the layout of each level and invalidation rules. |
| 15 | `cudaFuncGetAttributes` | [Launch:291](../runtime/gpu/Launch.csxx#L291) | Implementation gap, Hardware requirement | Resets attributes to defaults. A compiler plan can supply some parameter and shared storage sizes. Register use, resource limits from the compiled image and CUDA version fields remain unknown. Do not derive a block size from these defaults. |
| 16 | `cudaLaunchCooperativeKernelMultiDevice` | [Launch:331](../runtime/gpu/Launch.csxx#L331) | Implementation gap, Hardware requirement | Launches no grid. Cooperative launch requires joint residency and synchronization across devices. Launching ordinary kernels sequentially can deadlock. |
| 17 | `cudaOccupancyMaxActiveBlocksPerMultiprocessor` | [Launch:333](../runtime/gpu/Launch.csxx#L333) | Hardware requirement, Implementation gap | Writes zero active blocks. Actual per-core register, thread and shared storage budgets and scheduling granularity are required. AI Core counts and logical block limits cannot predict CUDA SM residency. |
| 18 | `cudaOccupancyAvailableDynamicSMemPerBlock` | [Launch:340](../runtime/gpu/Launch.csxx#L340) | Hardware requirement, Implementation gap | Writes zero available bytes. The requested occupancy calculation must account for static allocations, reservations and alignment before clients tune dynamic shared storage. |
| 19 | `cudaOccupancyMaxPotentialClusterSize` | [Launch:345](../runtime/gpu/Launch.csxx#L345) | Hardware requirement | Writes zero cluster size. The execution model supplies no verified CUDA block cluster scheduling or co-residency guarantee. |

## Failures beyond direct returns

- [cudaOccupancyMaxActiveBlocksPerMultiprocessorWithFlags](../runtime/gpu/Launch.csxx#L338) ignores `flags` and calls entry 17.
  [cudaOccupancyMaxActiveClusters](../runtime/gpu/Launch.csxx#L350) calls entry 19.
  Both write zero and return 801. The static path table classifies them as **Local**.
- [cudaGetDriverEntryPoint](../runtime/gpu/DriverInterop.csxx#L51) returns an argument error for a null symbol
  pointer and 801 otherwise. The versioned form follows the same path.
  [cudaFuncSetAttribute](../runtime/gpu/Launch.csxx#L296) only accepts a maximum dynamic shared memory size
  of zero for a valid function. Positive sizes return 801. A single accepted input cannot establish general support.
- [External memory](../runtime/gpu/ExternalMemory.csxx) and [semaphores](../runtime/gpu/ExternalSemaphores.csxx)
  have restricted import protocols of their own. They do not confer ownership of CUDA graphics resources.
  Stop an operation if a required query returns 801. Branch on explicit capabilities and preserve the original
  failure code so callers never consume a placeholder.
- Expose known kernel metadata and verified backend capabilities first, with validity flags per field.
  Verify platform semantics and resource data for dynamic shared storage, clusters and RDMA before supporting them.
  Keep returning an error when the required driver object is absent. Never fabricate versions or handles.

## Reproduce the checks

From the repository root, use the existing compiler and CUDA 12.6 headers.
The second command checks source, calls and IR only. The third builds a host C test double and
runs the CSharpX test without a GPU.

```sh
cargo build --release --locked --offline
python3 tools/verify_cuda_routes.py target/release/csxx --cuda-include "$CUDA_HOME/include" --check docs/gpu-cuda-routes.md --check-ascend-audit docs/gpu-ascend-unsupported.md
cargo test --release --locked --offline --test gpu -- ascend_ffi_checks_layout_status_codes_and_cleanup_on_failure
```

Expect 19 direct 801 returns on each Ascend target. The script compares each function name,
relative path and line number. Both host configurations must print `Ascend ABI passed`.
This test does not run CANN, nvcc or either type of hardware.

## Reference semantics

CUDA 12.6 covers entries 1 through 4 in [device management](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE.html), the [deprecated bank configuration query](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__DEVICE__DEPRECATED.html)
and [L2 policy](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-c-programming-guide/index.html#l2-cache-set-aside-for-persisting-accesses). See [version management](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART____VERSION.html) and the `cudaGetExportTable` declaration in
`cuda_runtime_api.h` for entries 5 through 7. The remaining twelve concern [graphics interoperability](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__INTEROP.html),
[execution control](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__EXECUTION.html) and [occupancy](https://docs.nvidia.com/cuda/archive/12.6.0/cuda-runtime-api/group__CUDART__OCCUPANCY.html). The Ascend analysis is limited to this implementation
and these tests. Other CANN versions and devices need separate assessment.
