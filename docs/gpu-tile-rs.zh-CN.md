# 一套 CSharpX 源码运行 tile-rs 公开的 33 个计算样例

[程序](../examples/TorchTiles/Program.csxx)用 `TorchSharp.torch` 和 `torch.nn.functional` 组合计算。
[数值参照](../tools/verify_gpu_tiles.py)用 PyTorch 重新写公式。
[调用表](gpu-tile-dispatch.zh-CN.md)展示 CPU 模拟运行实测入口、次数及各设备的计划。
[当前编译器任务](gpu-compiler-tasks.zh-CN.md)与[分项记录](gpu-compiler-next.zh-CN.md)给出参数、地址、缓冲区和反向传播的改动位置。

## 复现

在仓库根目录编译后运行，SDK 用户可把 `target/release/csxx` 换成 `bin/csxx`。
程序本身只依赖 CSharpX，最后的数值对照需要 Python、NumPy 和 PyTorch。
运行时显式选择设备，指定的硬件缺失时应失败。

```sh
cargo build --locked --release
target/release/csxx run examples/TorchTiles --release
target/release/csxx gpu run examples/TorchTiles --backend cpu --release --trace-launches
python3 tools/verify_gpu_dispatch.py target/release/csxx --check docs/gpu-tile-dispatch.zh-CN.md
python3 tools/verify_gpu_tiles.py target/release/csxx
```

在各自已配置 SDK 的 Linux 机器执行相同的项目。`ascend` 选择 950 SIMT，
`ascend-a2` 和 `ascend-a3` 共用 dav-2201。选择与设备匹配的一条命令。

```sh
python3 tools/verify_gpu_tiles.py target/release/csxx --backend nvidia
python3 tools/verify_gpu_tiles.py target/release/csxx --backend ascend
python3 tools/verify_gpu_tiles.py target/release/csxx --backend ascend-a2
python3 tools/verify_gpu_tiles.py target/release/csxx --backend ascend-a3
```

`--trace` 是样例参数，会读回每个输出。`--trace-launches` 是编译器选项，
在生成的宿主绑定中打印调用和返回值，不读取参数。两者都不适合测吞吐。
`gpu check` 与 `gpu plan` 验证编译器和布局。真机运行进一步覆盖驱动、CANN/nvcc、
执行顺序、硬件浮点行为与设备错误。验收性能时要关闭 trace 并在计时区间两端完成同步。

## 对照定义

按 [tile-rs 公开书中的 tile_kernel 示例](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)
编号。该书中部分程序只演示分解步骤，部分名称对应的公式在实现里有省略。
以下按公开的形状和数学目标验证。[公开仓库](https://github.com/yijunyu/tile-rs)
可供查看发行和使用方式。这里没有运行私有的 Rust 代码生成器，不能据此宣称二进制或性能相同。

| 编号 | 形状与操作 | 在 CSharpX 验证的内容 |
|---:|---|---|
| 1 | 1×4096 GELU | `quick_gelu` 用 `x*sigmoid(1.702*x)`。普通 `gelu` 仍默认 erf。 |
| 2 | 1×1024 Softmax | 减行最大值后求指数和。 |
| 3 | 1×768 LayerNorm | 按均值和总体方差做归一化，eps=1e-5。公开示例体只调用了 softmax。 |
| 4 | 1×4096 RMSNorm | 使用每通道 gamma 和完整的均方根缩放，eps=1e-5。 |
| 5 | 32×32 乘 32×32 | FP32 行主序矩阵乘。 |
| 6 | S=64，D=128 | 非因果 SDPA，缩放为 1/√128。 |
| 7 | N=K=32，D=64 | 先验证 `-2XCᵀ`，再以直接差分的平方和验证完整距离与 argmin。 |
| 8 | BL=32，Ci=Co=64 | 点卷积从 [4,8,64] 转为 [4,64,8] 视图，按公开示例与 [32,64] 矩阵乘对照。 |
| 9 | 1×4096 SiLU | `x*sigmoid(x)`。 |
| 10 | 1×128 RoPE | 相邻通道配对。除位置 0 外再测位置 7，避免遗漏旋转也通过。 |
| 11 | 64×64 因果掩码 | 保留主对角线及以下，严格上三角为负无穷。 |
| 12 | V=32000，D=128，N=32 | 用 32 个 int64 ID 查表，包含首行和末行。 |
| 13 | N=32，V=32000 | `nn.Reduction.None` 保留每个样本的损失，输出 [32,1]。 |
| 14 | 32×64 转置 | 共享存储视图，读取时核对所有逻辑坐标。 |
| 15 | 1×4096 仿射 RMSNorm | 填完整行规约、rsqrt 广播及 gamma，eps=1e-6。 |
| 16 | 32×256 取前 8 | 稳定选择，再在选中的 8 列上做 softmax。验证索引和权重。 |
| 17 | 32×128 → 256×128 | 用互异位置 scatter，检查全部空位，再 gather 验证可逆。 |
| 18 | 1×1024 | 分别验证 FP16 存储及还原的 FP32，不能直接返回原输入。 |
| 19 | 32×128 乘 128×64 | MLA 压缩查询。 |
| 20 | 32×64 乘 64×40 | 上投影前做 RMSNorm，投影后拆为 32 维内容和 8 维相邻旋转对。 |
| 21 | 32×128 乘 128×40 | 只归一化前 32 维 KV，后 8 维单独做 RoPE。 |
| 22 | B=S=32，内容 32，旋转 8 | 分离两段点积后相加，做因果注意力。分别对照 1/√32 与示例里的 1/5.657。 |
| 23 | N=32，D=64，E=32，K=8 | 投影、选专家及归一化，验证顺序。 |
| 24 | 32×64，FFN=128 | `SiLU(xWg) * (xWu)` 后乘 Wd。 |
| 25 | 32×64 → 256×64 | 按专家稳定分桶。验证 packed、逆映射、33 个桶边界及加权还原。 |
| 26 | B=S=32，D=64 | 单块 SDPA，以 PyTorch SDPA 对照在线归一化。 |
| 27 | 32×128 RMSNorm | 不带 gamma，eps=1e-6。 |
| 28 | 32×128 对称量化 | 实际生成有符号 int8 编码、每行一份 FP32 刻度。公开示例体只存 absmax。 |
| 29 | B=N=32，K=64 | 按输出通道存 [N,K]，消费真实 int8 权重和刻度。公开演示对浮点权重先除再乘 127。 |
| 30 | 8×256 贪心 | 每行 argmax，保留 [8,1]。 |
| 31 | 8×256 top-p | 温度 0.7，p=0.9，种子 42，稳定排序并用截断分布逆 CDF 采样。 |
| 32 | 4×256 验证草稿 | 每个位置单独计算目标概率，阈值 0.5，检查接受位和替代 token。不包含残差重采样或缓存提交。 |
| 33 | 1×64，四个 64×256 预测头 | 左侧广播到四个预测头，一次 `BatchMatmul` 提交。用 `einsum` 独立验证四行 logits。 |

## 允许误差和基线

每个输入独立固定种子，先生成有界整数，再按二的幂缩放。
检查输出名、dtype、形状和全部 121,757 个值，覆盖 49 个张量。整数、布尔值要求精确相等，
浮点值要求 `abs(actual-reference) <= 5e-6 + 2e-5*abs(reference)`，无穷值必须同号。
第 31 项只保证在指定的 MT19937 随机流和上述取样规则下对齐，不要求不同厂商的随机数实现位相同。

最初的 CPU 模拟调用基线为 55 次提交、31 种入口，A2/A3 计划中第 11、12、16、17、18、
23、25、31、32 项至少包含一个串行入口。该基线用于确定优化次序，当前结果见
[自动生成表](gpu-tile-dispatch.zh-CN.md)。完整对照不代表整个 CUDA 或 TorchSharp API 一致。

## 训练更新

[公开书](https://yijunyu.github.io/ascend-rs-docs/zh/print.html)在优化器分类中列出
SGD、带动量 SGD、Adagrad、RMSprop、Adam 和扩展变体，并说明使用原地缓冲区运算。
这部分另做验证，不计入前面的 33 项推理样例。

- [GpuOptimizer](../examples/GpuOptimizer/Kernels.csxx) 给出最小三输出写回。
  [TorchOptimizer](../examples/TorchOptimizer/Program.csxx) 从 `optim.AdamW` 进入四输出版本，
  2,051 个权重跨过两个完整的 1,024 元素块和一个尾块。
- [15 个内核](../libraries/TorchSharp/Kernels.csxx)共用 `TileLoad` 和 `TileStore`，
  同一入口分别生成 SIMT 或 AIV 向量指令。一次更新内参数和各个状态只读写一遍，梯度只读。
  缺梯度的参数既不提交，也不推进该参数的偏置校正。
- 用 `csxx gpu run examples/TorchOptimizer --backend cpu --release -- --profile`
  在模拟后端检查 8 步共 8 次提交、零下载和零显式流等待。初始化状态仍会上传。
  最后的数值读取和资源释放在计数区间之外。执行期间没有测量硬件吞吐。
- [编译器验收](gpu-compiler-next.zh-CN.md)中的 P0.37 和 P0.41 分别给出多输出约束、
  15 个状态转移、梯度别名和对照测试方法。
