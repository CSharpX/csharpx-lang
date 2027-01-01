# Dispatch trace for the tile-rs examples

`tools/verify_gpu_dispatch.py` ran the examples on `cpu`.
The 33 cases submitted 52 calls to 32 distinct entries.
Other targets show static `gpu plan` mappings. The check compared source parameter layouts and memory effects for 379 public entries.
The table excludes DMA, host loops, command completion times and scheduling inside vendor libraries.
Counts include every output checked for each case. See [formulas and reproduction steps](gpu-tile-rs.md).

None of the 33 static A2/A3 plans uses an `ascend-serial` entry.
`ascend-block-dma` distributes blocks across cores. Each core executes the logical threads in its block in sequence.
These mappings do not establish parallel execution for all input shapes, backward passes or other entries.

| Case | Source entries and counts | NVIDIA | Ascend 950 | Ascend A2/A3 |
|---:|---|---|---|---|
| 1 | `QuickGelu` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 2 | `RowSoftmax` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 3 | `LayerNormPlain` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 4 | `RmsNorm` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 5 | `Matmul` | `cuda-simt-matmul` | `ascend-simt-matmul` | `aclnnMm` |
| 6 | `Attention` | `cuda-warp-attention` | `ascend-warp-attention` | `ascend-vector-attention` |
| 7 | `MatmulT` × 2, `Mul`, `RowSumSquares` × 2, `L2Finish`, `RowArgMin` | `cuda-simt-matmul`, `cuda-simt` | `ascend-simt-matmul`, `ascend-simt` | `aclnnMm`, `ascend-vector` |
| 8 | `Matmul` | `cuda-simt-matmul` | `ascend-simt-matmul` | `aclnnMm` |
| 9 | `Silu` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 10 | `RotaryInterleaved` × 2 | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 11 | `Triangle32` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 12 | `Index32` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 13 | `RowCrossEntropy` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 14 | Shared view | No launch | No launch | No launch |
| 15 | `RmsNorm` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 16 | `Route` | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 17 | `Write32`, `Index32` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 18 | `PackHalf`, `UnpackHalf` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 19 | `Matmul` | `cuda-simt-matmul` | `ascend-simt-matmul` | `aclnnMm` |
| 20 | `RmsNormPlain`, `Matmul`, `MlaPrepareInterleaved` | `cuda-simt`, `cuda-simt-matmul` | `ascend-simt`, `ascend-simt-matmul` | `ascend-vector`, `aclnnMm` |
| 21 | `Matmul`, `MlaPrepareInterleaved` | `cuda-simt-matmul`, `cuda-simt` | `ascend-simt-matmul`, `ascend-simt` | `aclnnMm`, `ascend-vector` |
| 22 | `Attention` × 2 | `cuda-warp-attention` | `ascend-warp-attention` | `ascend-vector-attention` |
| 23 | `Route` | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 24 | `Matmul` × 3, `SiluMul` | `cuda-simt-matmul`, `cuda-simt` | `ascend-simt-matmul`, `ascend-simt` | `aclnnMm`, `ascend-vector` |
| 25 | `ExpertBins`, `ExpertPack`, `ExpertMix` | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 26 | `Attention` | `cuda-warp-attention` | `ascend-warp-attention` | `ascend-vector-attention` |
| 27 | `RmsNormPlain` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 28 | `QuantizeWeights` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 29 | `QuantizeWeights`, `DequantLinear` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 30 | `RowArgMax` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 31 | `SampleTopP` | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 32 | `VerifyDraft` × 2 | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 33 | `BatchMatmul` | `cuda-simt-matmul` | `ascend-simt-matmul` | `aclnnBatchMatMul` |
