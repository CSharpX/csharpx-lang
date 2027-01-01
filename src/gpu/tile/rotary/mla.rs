//! Packed [content | rotary] projections. Query content is already
//! normalized before expansion. Key content needs one row reduction.
use super::Backend;
use std::fmt::Write;

pub(super) const EXTRA: &str = ", int32_t content, int32_t normalize, float eps";
pub(super) const CHECK: &str = r#"    if (content < 1 || content > 256 || width > 2147483647 - content ||
        (normalize != 0 && normalize != 1) || !(eps >= 0.0f && eps <= 0x1.fffffep127f)) return 1;
"#;

fn rotate(out: &mut String, interleaved: bool) {
    out.push_str(if interleaved {
        "            const int left = base + content + 2*j, right = left + 1;\n"
    } else {
        "            const int left = base + content + j, right = left + span;\n"
    });
    out.push_str(
        r#"            const float a = x[left], b = x[right];
            const float c = cs[table + j], s = sn[table + j];
            y[left] = a*c - b*s;
            y[right] = a*s + b*c;
        }
    }
"#,
    );
}

pub(super) fn cpu(out: &mut String, interleaved: bool) {
    out.push_str(
        r#"    const int span = width / 2;
    for (int row = 0; row < rows; ++row) {
        const int base = row * (content + width), table = row % seq * span;
        float scale = 1.0f;
        if (normalize) {
            float squares = 0.0f;
            for (int j = 0; j < content; ++j) squares += x[base+j] * x[base+j];
            scale = 1.0f / sqrtf(squares / float(content) + eps);
        }
        for (int j = 0; j < content; ++j) y[base+j] = x[base+j] * scale;
        for (int j = 0; j < span; ++j) {
"#,
    );
    rotate(out, interleaved);
}

pub(super) fn simt(out: &mut String, backend: Backend, interleaved: bool) -> std::fmt::Result {
    let exchange = if backend == Backend::Nvidia {
        "__shfl_xor_sync(0xffffffffu, squares, step)"
    } else {
        "asc_shfl(squares, lane ^ step, 32)"
    };
    // One full warp per row. No shared state or barriers across rows.
    writeln!(
        out,
        r#"    const int lane = threadIdx.x & 31, span = width / 2;
    const int64_t start = (int64_t(blockIdx.x)*blockDim.x + threadIdx.x) / 32;
    for (int64_t row = start; row < rows; row += int64_t(gridDim.x)*blockDim.x/32) {{
        const int base = int(row) * (content + width), table = int(row) % seq * span;
        float held[8], squares = 0.0f;
        #pragma unroll
        for (int h = 0; h < 8; ++h) {{
            const int j = lane + 32*h;
            if (j < content) {{
                held[h] = x[base+j];
                if (normalize) squares += held[h] * held[h];
            }}
        }}
        float scale = 1.0f;
        if (normalize) {{
            for (int step = 16; step; step >>= 1) squares += {exchange};
            scale = 1.0f / sqrtf(squares / float(content) + eps);
        }}
        #pragma unroll
        for (int h = 0; h < 8; ++h) {{
            const int j = lane + 32*h;
            if (j < content) y[base+j] = held[h] * scale;
        }}
        for (int j = lane; j < span; j += 32) {{"#
    )?;
    rotate(out, interleaved);
    Ok(())
}

// Reuse the rotary TBuf before fetching the first pair. a, b, c, s, u, v
// are disjoint 1024-float segments. Each operation is bounded by content.
pub(super) const VECTOR: &str = r#"        {
            const int base = int(row) * (content + width);
            const AscendC::DataCopyExtParams n{1, uint32_t(content)*4u, 0, 0, 0};
            const AscendC::DataCopyPadExtParams<float> pad{false, 0, 0, 0.0f};
            AscendC::DataCopyPad(a, input[base], n, pad);
            AscendC::PipeBarrier<PIPE_ALL>();
            if (normalize) {
                AscendC::Mul(b, a, a, content);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::ReduceSum<float>(s, b, c, content);
                AscendC::PipeBarrier<PIPE_ALL>();
                const float variance = s.GetValue(0) / float(content) + eps;
                AscendC::PipeBarrier<PIPE_ALL>();
                s.SetValue(0, variance);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::Sqrt(v, s, 1);
                AscendC::PipeBarrier<PIPE_ALL>();
                const float scale = 1.0f / v.GetValue(0);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::Muls(u, a, scale, content);
                AscendC::PipeBarrier<PIPE_ALL>();
                AscendC::DataCopyPad(output[base], u, n);
            } else {
                AscendC::DataCopyPad(output[base], a, n);
            }
            AscendC::PipeBarrier<PIPE_ALL>();
        }
"#;
