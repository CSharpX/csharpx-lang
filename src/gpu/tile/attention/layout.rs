//! Device projections and host validation for contiguous and strided BHSD.
//! Capacity, offset and strides count elements of the original allocation.
use super::{ARGS, AttentionPlan, SHAPE};

pub(super) const VIEW_ARGS: &[&str] = &[
    "kvHeads",
    "qOffset",
    "qBatch",
    "qHead",
    "qRow",
    "qCapacity",
    "kOffset",
    "kBatch",
    "kHead",
    "kRow",
    "kCapacity",
    "vOffset",
    "vBatch",
    "vHead",
    "vRow",
    "vCapacity",
];

pub(super) struct Layout {
    pub params: String,
    pub args: String,
    pub guards: &'static str,
    pub project: &'static str,
    pub q_head: &'static str,
    pub capacities: [&'static str; 3],
}

impl AttentionPlan {
    pub(super) fn layout(&self) -> Layout {
        let Some(fields) = self.view_args else {
            return Layout {
                params: SHAPE.into(),
                args: ARGS.into(),
                guards: "    const int64_t sizes[] = {nq * depth, nk * depth, nk * width};",
                q_head: "depth",
                project: r#"        const int64_t kh = row / rows / groups;
        const int64_t qBase = row * depth, kBase = kh * keys * depth, vBase = kh * keys * width;
        const int kStep = depth, vStep = width;"#,
                capacities: [
                    "heads * rows * depth",
                    "heads / groups * keys * depth",
                    "heads / groups * keys * width",
                ],
            };
        };
        Layout {
            params: format!("{SHAPE}, int32_t {}", fields.join(", int32_t ")),
            args: format!("{ARGS}, {}", fields.join(", ")),
            q_head: "qHead",
            guards: r#"    if (kvHeads < 1 || (heads / groups) % kvHeads) return 1;
    const int batches = (heads / groups) / kvHeads;
    // Bound every product before adding another. Three full i32 products
    // can overflow a signed i64 even though each product fits individually.
    auto required = [batches](int offset, int sb, int sh, int sr, int capacity,
                              int nh, int len, int channels) -> int64_t {
        if (offset < 0 || sb < 0 || sh < 0 || sr < 0 || capacity < 0) return -1;
        if (!len) return 0;
        int64_t need = int64_t(offset) + channels;
        if (need > capacity) return -1;
        need += int64_t(batches - 1) * sb;
        if (need > capacity) return -1;
        need += int64_t(nh - 1) * sh;
        if (need > capacity) return -1;
        need += int64_t(len - 1) * sr;
        return need > capacity ? -1 : need;
    };
    const int64_t sizes[] = {
        required(qOffset, qBatch, qHead, qRow, qCapacity, kvHeads * groups, rows, depth),
        required(kOffset, kBatch, kHead, kRow, kCapacity, kvHeads, keys, depth),
        required(vOffset, vBatch, vHead, vRow, vCapacity, kvHeads, keys, width)
    };"#,
            project: r#"        const int64_t h = row / rows, batch = h / groups / kvHeads;
        const int64_t qh = h % (groups * kvHeads), kh = qh / groups;
        const int64_t qBase = qOffset + batch * qBatch + qh * qHead + (row % rows) * qRow;
        const int64_t kBase = kOffset + batch * kBatch + kh * kHead;
        const int64_t vBase = vOffset + batch * vBatch + kh * vHead;
        const int kStep = kRow, vStep = vRow;"#,
            capacities: ["qCapacity", "kCapacity", "vCapacity"],
        }
    }
}
