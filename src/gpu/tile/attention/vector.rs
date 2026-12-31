//! Atlas A2/A3 AIV. Cache one or two queries in UB for the entire row.
//! K and V reuse a single region. Paired heads consume both before the
//! next copy. No cross-core barrier or intermediate GM allocation.
use super::{AttentionPlan, MAX, MIN_SPLIT, Result, UB_BYTES, Write, layout::Layout};

impl AttentionPlan {
    pub(super) fn vector(&self, out: &mut String, layout: &Layout) -> Result<()> {
        let params = &layout.params;
        let project = layout.project;
        let next = layout.q_head;
        let [q_size, k_size, v_size] = layout.capacities;
        writeln!(
            out,
            r#"
__global__ __vector__ void gpu_{}(__gm__ float* q, __gm__ float* k, __gm__ float* v, __gm__ float* y, {params}) {{
    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp;
    pipe.InitBuffer(tmp, {UB_BYTES});
    auto query = tmp.Get<float>();
    auto kv = query[2 * {MAX}];
    auto prod = query[3 * {MAX}];
    auto scratch = query[4 * {MAX}];
    auto acc = query[5 * {MAX}];
    auto dot = query[7 * {MAX}];
    auto scalar = dot[8];
    auto factors = dot[16];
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
    const bool decode = rows == 1 && !causal && keys >= {MIN_SPLIT};
    const int pairs = (groups - 1) / 2 + 1;
    const int jobs = decode ? (heads / groups) * pairs : heads * rows;
    for (int64_t job = AscendC::GetBlockIdx(); job < jobs; job += AscendC::GetBlockNum()) {{
        const int within = int(job % pairs) * 2;
        const int64_t row = decode ? (job / pairs) * groups + within : job;
        const int active = decode && within + 1 < groups ? 2 : 1;
{project}
        const int count = causal == 2 ? keys - rows + int(row % rows) + 1
                        : causal && row % rows < keys ? int(row % rows) + 1 : keys;
        float peak[2] = {{-3.402823466e38f, -3.402823466e38f}};
        float total[2] = {{}};
        for (int a = 0; a < active; ++a) {{
            AscendC::DataCopyPad(query[a*{MAX}], Q[qBase+int64_t(a)*{next}], inner, pad);
            AscendC::Duplicate<float>(acc[a*{MAX}], 0.0f, width);
        }}
        AscendC::PipeBarrier<PIPE_ALL>();
        for (int j = 0; j < count; ++j) {{
            AscendC::DataCopyPad(kv, K[kBase+j*kStep], inner, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
            for (int a = 0; a < active; ++a) {{
                AscendC::Mul(prod, query[a*{MAX}], kv, depth);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::ReduceSum<float>(dot, prod, scratch, depth);
                AscendC::PipeBarrier<PIPE_ALL>();
                const float score = dot.GetValue(0) * scale;
                const float hi = score > peak[a] ? score : peak[a];
                scalar.SetValue(2*a, peak[a]-hi);
                scalar.SetValue(2*a+1, score-hi);
                peak[a] = hi;
                AscendC::PipeBarrier<PIPE_ALL>();
            }}
            AscendC::Exp(factors, scalar, 2*active);
            AscendC::DataCopyPad(kv, V[vBase+j*vStep], outer, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
            for (int a = 0; a < active; ++a) {{
                const float alpha = factors.GetValue(2*a), weight = factors.GetValue(2*a+1);
                total[a] = total[a] * alpha + weight;
                AscendC::Muls(scratch, acc[a*{MAX}], alpha, width);
                AscendC::Muls(prod, kv, weight, width);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::Add(acc[a*{MAX}], scratch, prod, width);
                AscendC::PipeBarrier<PIPE_ALL>();
            }}
        }}
        for (int a = 0; a < active; ++a) {{
            if (total[a] == 0.0f) AscendC::Duplicate<float>(scratch, 0.0f, width);
            else AscendC::Muls(scratch, acc[a*{MAX}], 1.0f / total[a], width);
            AscendC::PipeBarrier<PIPE_ALL>();
            AscendC::DataCopyPad(Y[(row+a)*width], scratch, outer);
            AscendC::PipeBarrier<PIPE_ALL>();
        }}
    }}
}}"#,
            self.name
        )?;
        Ok(())
    }
}
