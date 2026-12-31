//! Split a single noncausal decode query over the four warps of a CTA.
//! Two adjacent queries can share K/V only inside the same GQA group.
//! The temporary Q cache and the partial accumulators have disjoint lifetimes.
use super::{Backend, MAX, MIN_SPLIT, Result, WARP, WARPS, Write, layout::Layout};

const SLOT: usize = MAX + 8;
pub(super) const SHARED: usize = 2 * WARPS * SLOT * 4;
const _: () = assert!(MIN_SPLIT >= WARPS && SHARED <= super::super::BUDGET);

pub(super) fn simt(out: &mut String, backend: Backend, layout: &Layout) -> Result<()> {
    let project = layout.project;
    let next = layout.q_head;
    let nvidia = backend == Backend::Nvidia;
    let (shared, sync) = if nvidia {
        ("__shared__", "__syncthreads()")
    } else {
        ("__ubuf__", "asc_syncthreads()")
    };
    let shuffle = |v: &str| {
        if nvidia {
            format!("__shfl_xor_sync(0xffffffffu, {v}, stride)")
        } else {
            format!("asc_shfl({v}, lane ^ stride, 32)")
        }
    };
    writeln!(
        out,
        r#"    if (rows == 1 && !causal && keys >= {MIN_SPLIT}) {{
        constexpr int W = {WARP}, N = {}, P = {WARPS}, D = {MAX}, S = {SLOT};
        {shared} float parts[2 * P * S];
        const int tid = threadIdx.x, lane = tid % W, warp = tid / W;
        const int pairs = (groups - 1) / 2 + 1, jobs = (heads / groups) * pairs;
        const int first = int(int64_t(keys) * warp / P);
        const int last = int(int64_t(keys) * (warp + 1) / P);
        for (int64_t job = blockIdx.x; job < jobs; job += gridDim.x) {{
            const int within = int(job % pairs) * 2;
            const int64_t row = (job / pairs) * groups + within;
            const bool second = within + 1 < groups;
{project}
            for (int c = tid; c < depth; c += P*W) {{
                parts[c] = q[qBase + c];
                if (second) parts[D+c] = q[qBase + {next} + c];
            }}
            {sync};
            float qa[N], qb[N], a[N], b[N];
            #pragma unroll
            for (int t = 0; t < N; ++t) {{
                const int c = lane + t*W;
                qa[t] = c < depth ? parts[c] : 0.0f;
                qb[t] = second && c < depth ? parts[D+c] : 0.0f;
                a[t] = 0.0f;
                b[t] = 0.0f;
            }}
            {sync};
            float ma = -3.402823466e38f, mb = ma, la = 0.0f, lb = 0.0f;
            for (int j = first; j < last; ++j) {{
                float sa = 0.0f, sb = 0.0f;
                #pragma unroll
                for (int t = 0; t < N; ++t) {{
                    const int c = lane + t*W;
                    if (c < depth) {{
                        const float key = k[kBase+j*kStep+c];
                        sa += qa[t] * key;
                        if (second) sb += qb[t] * key;
                    }}
                }}
                #pragma unroll
                for (int stride = W/2; stride; stride /= 2) {{
                    sa += {};
                    if (second) sb += {};
                }}
                sa *= scale;
                const float ha = sa > ma ? sa : ma;
                const float aa = expf(ma-ha), wa = expf(sa-ha);
                la = la * aa + wa;
                ma = ha;
                float ab = 0.0f, wb = 0.0f;
                if (second) {{
                    sb *= scale;
                    const float hb = sb > mb ? sb : mb;
                    ab = expf(mb-hb);
                    wb = expf(sb-hb);
                    lb = lb * ab + wb;
                    mb = hb;
                }}
                #pragma unroll
                for (int t = 0; t < N; ++t) {{
                    const int c = lane + t*W;
                    if (c < width) {{
                        const float value = v[vBase+j*vStep+c];
                        a[t] = a[t] * aa + wa * value;
                        if (second) b[t] = b[t] * ab + wb * value;
                    }}
                }}
            }}
            const int pa = warp*S, pb = (P+warp)*S;
            if (!lane) {{
                parts[pa+D] = ma;
                parts[pa+D+1] = la;
                if (second) {{
                    parts[pb+D] = mb;
                    parts[pb+D+1] = lb;
                }}
            }}
            #pragma unroll
            for (int t = 0; t < N; ++t) {{
                const int c = lane + t*W;
                if (c < width) {{
                    parts[pa+c] = a[t];
                    if (second) parts[pb+c] = b[t];
                }}
            }}
            {sync};
            if (!warp || (warp == 1 && second)) {{
                const int base = warp * P * S;
                float peak = parts[base+D];
                #pragma unroll
                for (int p = 1; p < P; ++p)
                    if (parts[base+p*S+D] > peak) peak = parts[base+p*S+D];
                float weights[P], denom = 0.0f;
                #pragma unroll
                for (int p = 0; p < P; ++p) {{
                    const int at = base+p*S+D;
                    weights[p] = expf(parts[at]-peak);
                    denom += weights[p] * parts[at+1];
                }}
                for (int c = lane; c < width; c += W) {{
                    float sum = 0.0f;
                    #pragma unroll
                    for (int p = 0; p < P; ++p) sum += weights[p] * parts[base+p*S+c];
                    y[(row+warp)*width+c] = sum / denom;
                }}
            }}
            {sync};
        }}
        return;
    }}"#,
        MAX / WARP,
        shuffle("sa"),
        shuffle("sb")
    )?;
    Ok(())
}
