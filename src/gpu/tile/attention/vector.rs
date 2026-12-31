//! Atlas A2/A3 AIV. Cache Q in UB for the entire row. K and V occupy
//! the same region at different times. Scratch is dead after ReduceSum.
use super::{AttentionPlan, MAX, Result, UB_BYTES, Write, layout::Layout};

impl AttentionPlan {
    pub(super) fn vector(&self, out: &mut String, layout: &Layout) -> Result<()> {
        let params = &layout.params;
        let project = layout.project;
        let [q_size, k_size, v_size] = layout.capacities;
        writeln!(
            out,
            r#"
__global__ __vector__ void gpu_{}(__gm__ float* q, __gm__ float* k, __gm__ float* v, __gm__ float* y, {params}) {{
    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {UB_BYTES});
    auto query = tmp.Get<float>();
    auto kv = query[{MAX}];
    auto prod = query[2 * {MAX}];
    auto scratch = query[3 * {MAX}];
    auto acc = query[4 * {MAX}];
    auto scalar = query[5 * {MAX}];
    auto factors = query[5 * {MAX} + 8];
    AscendC::GlobalTensor<float> Q, K, V, Y;
    Q.SetGlobalBuffer(q, {q_size});
    Y.SetGlobalBuffer(y, heads * rows * width);
    if (keys) {{
        K.SetGlobalBuffer(k, {k_size});
        V.SetGlobalBuffer(v, {v_size});
    }}
    const AscendC::DataCopyExtParams inner{{1, uint32_t(depth)*4u, 0, 0, 0}};
    const AscendC::DataCopyExtParams outer{{1, uint32_t(width)*4u, 0, 0, 0}};
    const AscendC::DataCopyPadExtParams<float> pad{{false, 0, 0, 0.0f}};
    for (int64_t row = AscendC::GetBlockIdx(); row < int64_t(heads)*rows; row += AscendC::GetBlockNum()) {{
{project}
        const int count = causal && row % rows < keys ? int(row % rows) + 1 : keys;
        AscendC::DataCopyPad(query, Q[qBase], inner, pad);
        AscendC::Duplicate<float>(acc, 0.0f, width);
        AscendC::PipeBarrier<PIPE_ALL>();
        float peak = -3.402823466e38f, total = 0.0f;
        for (int j = 0; j < count; ++j) {{
            AscendC::DataCopyPad(kv, K[kBase+j*kStep], inner, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Mul(prod, query, kv, depth);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::ReduceSum<float>(scalar, prod, scratch, depth);
            AscendC::PipeBarrier<PIPE_ALL>();
            const float score = scalar.GetValue(0) * scale;
            const float hi = score > peak ? score : peak;
            scalar.SetValue(0, peak-hi);
            scalar.SetValue(1, score-hi);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Exp(factors, scalar, 2);
            AscendC::DataCopyPad(kv, V[vBase+j*vStep], outer, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
            const float alpha = factors.GetValue(0), weight = factors.GetValue(1);
            total = total * alpha + weight;
            AscendC::Muls(scratch, acc, alpha, width);
            AscendC::Muls(prod, kv, weight, width);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::Add(acc, scratch, prod, width);
            AscendC::PipeBarrier<PIPE_ALL>();
            peak = hi;
        }}
        if (total == 0.0f) AscendC::Duplicate<float>(scratch, 0.0f, width);
        else AscendC::Muls(scratch, acc, 1.0f / total, width);
        AscendC::PipeBarrier<PIPE_ALL>();
        AscendC::DataCopyPad(Y[row*width], scratch, outer);
        AscendC::PipeBarrier<PIPE_ALL>();
    }}
}}"#,
            self.name
        )?;
        Ok(())
    }
}
