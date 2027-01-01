# tile-rs 样例调用记录

由 `tools/verify_gpu_dispatch.py` 生成。实际运行目标为 `cpu`。
33 项样例共记录 52 次提交，涉及 32 个不同入口。
其余后端为 `gpu plan` 静态映射。共核对 249 个公开入口的源参数布局及读写集。
此表没有统计 DMA、宿主循环、命令完成时间或厂商库内部调度。
同一项的多组对照结果都计入列出的调用。参考[公式和复现步骤](gpu-tile-rs.zh-CN.md)。

33 项在 A2/A3 的静态计划中均未使用 `ascend-serial` 入口。
其中 `ascend-block-dma` 以 block 为单位分配核心，各核心内部依次执行逻辑线程。
这不表示所有输入尺寸、训练反向和未出现在表中的其他入口均已并行化。

| 项 | 源码入口及次数 | NVIDIA | 昇腾 950 | 昇腾 A2/A3 |
|---:|---|---|---|---|
| 1 | `QuickGelu` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 2 | `RowSoftmax` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 3 | `LayerNormPlain` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 4 | `RmsNorm` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 5 | `Matmul` | `cuda-simt-matmul` | `ascend-simt-matmul` | `aclnnMm` |
| 6 | `Attention` | `cuda-warp-attention` | `ascend-warp-attention` | `ascend-vector-attention` |
| 7 | `MatmulT` × 2、`Mul`、`RowSumSquares` × 2、`L2Finish`、`RowArgMin` | `cuda-simt-matmul`、`cuda-simt` | `ascend-simt-matmul`、`ascend-simt` | `aclnnMm`、`ascend-vector` |
| 8 | `Matmul` | `cuda-simt-matmul` | `ascend-simt-matmul` | `aclnnMm` |
| 9 | `Silu` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 10 | `RotaryInterleaved` × 2 | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 11 | `Triangle32` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 12 | `Index32` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 13 | `RowCrossEntropy` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 14 | 共享视图 | 无提交 | 无提交 | 无提交 |
| 15 | `RmsNorm` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 16 | `Route` | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 17 | `Write32`、`Index32` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 18 | `PackHalf`、`UnpackHalf` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 19 | `Matmul` | `cuda-simt-matmul` | `ascend-simt-matmul` | `aclnnMm` |
| 20 | `RmsNormPlain`、`Matmul`、`MlaPrepareInterleaved` | `cuda-simt`、`cuda-simt-matmul` | `ascend-simt`、`ascend-simt-matmul` | `ascend-vector`、`aclnnMm` |
| 21 | `Matmul`、`MlaPrepareInterleaved` | `cuda-simt-matmul`、`cuda-simt` | `ascend-simt-matmul`、`ascend-simt` | `aclnnMm`、`ascend-vector` |
| 22 | `Attention` × 2 | `cuda-warp-attention` | `ascend-warp-attention` | `ascend-vector-attention` |
| 23 | `Route` | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 24 | `Matmul` × 3、`SiluMul` | `cuda-simt-matmul`、`cuda-simt` | `ascend-simt-matmul`、`ascend-simt` | `aclnnMm`、`ascend-vector` |
| 25 | `ExpertBins`、`ExpertPack`、`ExpertMix` | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 26 | `Attention` | `cuda-warp-attention` | `ascend-warp-attention` | `ascend-vector-attention` |
| 27 | `RmsNormPlain` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 28 | `QuantizeWeights` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 29 | `QuantizeWeights`、`DequantLinear` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 30 | `RowArgMax` | `cuda-simt` | `ascend-simt` | `ascend-vector` |
| 31 | `SampleTopP` | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 32 | `VerifyDraft` × 2 | `cuda-simt` | `ascend-simt` | `ascend-block-dma` |
| 33 | `BatchMatmul` | `cuda-simt-matmul` | `ascend-simt-matmul` | `aclnnBatchMatMul` |
