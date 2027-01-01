//! Stable arg reduction. The comparison orders valid elements before idle
//! lanes, NaNs before numbers and the lower logical index before any tie.
use super::{Backend, RowPlan, WARP, WARPS, WIDTH};
use anyhow::Result;
use std::fmt::Write;

impl RowPlan {
    fn update(&self) -> String {
        let cmp = if self.maximum() { ">" } else { "<" };
        // The -1 sentinel keeps an all-infinite row distinct from an empty
        // lane. Never perform the two shuffles in a short-circuit condition.
        format!(
            "if (at >= 0 && (index < 0 || (value != value ? (best == best || at < index) : (value {cmp} best || (value == best && at < index))))) {{ best = value; index = at; }}"
        )
    }

    fn write_result(&self) -> &'static str {
        if self.pair() {
            "v1[row] = index; v4[row] = best;"
        } else if self.index_dtype.is_some() {
            "v1[row] = index;"
        } else {
            "v1[row] = best;"
        }
    }

    pub(super) fn index_cpu(&self, out: &mut String) -> Result<()> {
        let update = self.update();
        let result = self.write_result();
        writeln!(
            out,
            r#"    (void)stream;
    for (int64_t row = 0; row < v2; ++row) {{
        float best = 0.0f;
        int index = -1;
        for (int at = 0; at < v3; ++at) {{
            const float value = v0[row * v3 + at];
            {update}
        }}
        {result}
    }}
    return 0;"#
        )?;
        Ok(())
    }

    pub(super) fn index_simt(&self, out: &mut String, backend: Backend) -> Result<()> {
        let (shared, sync) = if backend == Backend::Nvidia {
            ("__shared__", "__syncthreads()")
        } else {
            ("__ubuf__", "asc_syncthreads()")
        };
        let shuffle = |v: &str| {
            if backend == Backend::Nvidia {
                format!("__shfl_xor_sync(0xffffffffu, {v}, stride)")
            } else {
                format!("asc_shfl({v}, warpLane ^ stride, {WARP})")
            }
        };
        let peer_value = shuffle("best");
        let peer_index = shuffle("index");
        let update = self.update();
        let result = self.write_result();
        let half = WARP / 2;
        writeln!(
            out,
            r#"    {shared} float values[{WARPS}];
    {shared} int32_t indices[{WARPS}];
    const int lane = int(threadIdx.x);
    const int warpLane = lane % {WARP};
    const int warps = int(blockDim.x) / {WARP};
    for (int64_t row = blockIdx.x; row < v2; row += gridDim.x) {{
        float best = 0.0f;
        int index = -1;
        for (int64_t j = lane; j < v3; j += blockDim.x) {{
            const float value = v0[row * v3 + j];
            const int at = int(j);
            {update}
        }}
        for (int stride = {half}; stride; stride >>= 1) {{
            const float value = {peer_value};
            const int at = {peer_index};
            {update}
        }}
        if (warps > 1) {{
            if (warpLane == 0) {{
                values[lane / {WARP}] = best;
                indices[lane / {WARP}] = index;
            }}
            {sync};
            best = values[warpLane & (warps - 1)];
            index = indices[warpLane & (warps - 1)];
            {sync};
            for (int stride = warps / 2; stride; stride >>= 1) {{
                const float value = {peer_value};
                const int at = {peer_index};
                {update}
            }}
        }}
        if (lane == 0) {{ {result} }}
    }}"#
        )?;
        Ok(())
    }

    pub(super) fn index_vector(&self, out: &mut String) -> Result<()> {
        let name = &self.name;
        let bytes = WIDTH * 4;
        let update = self.update();
        let (ty, size, value) = if self.index_dtype.is_some() {
            ("int64_t", 8, "int64_t(index)")
        } else {
            ("float", 4, "best")
        };
        let (extra, storage, write) = if self.pair() {
            (
                ", __gm__ float* v4",
                r#"    AscendC::TBuf<AscendC::TPosition::VECCALC> winners;
    pipe.InitBuffer(winners, 32);
    auto yv = winners.Get<float>();
    AscendC::GlobalTensor<float> values;
    values.SetGlobalBuffer(v4, v2);
"#,
                r#"        yv.SetValue(0, best);
        AscendC::PipeBarrier<PIPE_ALL>();
        const AscendC::DataCopyExtParams scalar{1, 4, 0, 0, 0};
        AscendC::DataCopyPad(values[row], yv, scalar);
        AscendC::PipeBarrier<PIPE_ALL>();
"#,
            )
        } else {
            ("", "", "")
        };
        // A2/A3: transfer exact chunks to UB. Scalar comparison in UB keeps
        // ordering for NaNs and signed zero independent of ReduceMax modes.
        writeln!(
            out,
            r#"
__global__ __vector__ void gpu_{name}(__gm__ float* v0, __gm__ {ty}* v1, int32_t v2, int32_t v3{extra}) {{
    AscendC::TPipe pipe;
    AscendC::TBuf<AscendC::TPosition::VECCALC> tmp, result;
    pipe.InitBuffer(tmp, {bytes});
    pipe.InitBuffer(result, 32);
    auto x = tmp.Get<float>();
    auto y = result.Get<{ty}>();
    AscendC::GlobalTensor<float> input;
    AscendC::GlobalTensor<{ty}> output;
    input.SetGlobalBuffer(v0, v2 * v3);
    output.SetGlobalBuffer(v1, v2);
{storage}    for (int64_t row = AscendC::GetBlockIdx(); row < v2; row += AscendC::GetBlockNum()) {{
        float best = 0.0f;
        int index = -1;
        for (int64_t pos = 0; pos < v3; pos += {WIDTH}) {{
            const int valid = v3 - pos < {WIDTH} ? int(v3 - pos) : {WIDTH};
            const AscendC::DataCopyExtParams src{{1, uint32_t(valid) * 4u, 0, 0, 0}};
            AscendC::DataCopyPad(x, input[row * v3 + pos], src, AscendC::DataCopyPadExtParams<float>{{false, 0, 0, 0.0f}});
            AscendC::PipeBarrier<PIPE_ALL>();
            for (int j = 0; j < valid; ++j) {{
                const int at = int(pos) + j;
                const float value = x.GetValue(j);
                {update}
            }}
            AscendC::PipeBarrier<PIPE_ALL>();
        }}
        y.SetValue(0, {value});
        AscendC::PipeBarrier<PIPE_ALL>();
        const AscendC::DataCopyExtParams dst{{1, {size}, 0, 0, 0}};
        AscendC::DataCopyPad(output[row], y, dst);
        AscendC::PipeBarrier<PIPE_ALL>();
{write}    }}
}}"#
        )?;
        Ok(())
    }
}
