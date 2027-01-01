//! Optional host-side CANN sizing facts for dav-2201. Files contain only
//! data, never shell commands or C++ expressions. Query every possible tail
//! instead of assuming that minimum workspace is monotone in calCount.
use super::tile::BUDGET;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub(super) const OPERATIONS: [&str; 5] = ["Erf", "Erfc", "Tanh", "Sin", "Cos"];
pub(super) const WIDTH: usize = 512;
const STATIC_BYTES: usize = 32 * 1024;
const LIMIT: u64 = 256 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    schema: u32,
    arch: String,
    soc: String,
    cann: String,
    dtype: String,
    reuse_source: bool,
    // [min, max] bytes in ascending order of valid lengths 1 through WIDTH.
    ops: BTreeMap<String, Vec<[u32; 2]>>,
}

#[derive(Default)]
pub(super) struct Profile {
    pub label: Option<String>,
    // Each slot holds prefix maxima rounded up to a full UB block.
    ranges: Vec<Vec<[usize; 2]>>,
}

pub(super) fn mask(symbol: &str) -> u8 {
    match symbol {
        "gpu_erff" => 1,
        "gpu_erfcf" => 2,
        "gpu_tanhf" => 4,
        "gpu_sinf" => 8,
        "gpu_cosf" => 16,
        // The scalar quotient shares the workspace of Sin and Cos.
        "gpu_tanf" => 8 | 16,
        _ => 0,
    }
}

impl Profile {
    pub fn read(file: &Path) -> Result<Self> {
        ensure!(
            std::fs::metadata(file)?.len() <= LIMIT,
            "math profile exceeds 256 KiB"
        );
        let data = std::fs::read(file)?;
        Self::parse(&data).with_context(|| format!("invalid math profile {}", file.display()))
    }

    fn parse(data: &[u8]) -> Result<Self> {
        let mut input: Input = serde_json::from_slice(data)?;
        ensure!(
            input.schema == 1
                && input.arch == "dav-2201"
                && input.dtype == "f32"
                && !input.reuse_source,
            "expected schema 1, dav-2201 FP32 and reuse_source=false"
        );
        for word in [&input.soc, &input.cann] {
            ensure!(
                (1..=64).contains(&word.len())
                    && word
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b)),
                "invalid CANN or SoC name"
            );
        }
        ensure!(
            input.soc.starts_with("Ascend910B") || input.soc.starts_with("Ascend910_93"),
            "expected an Atlas A2/A3 SoC such as Ascend910B1 or Ascend910_9391"
        );
        let mut ranges = Vec::new();
        for op in OPERATIONS {
            let values = input
                .ops
                .remove(op)
                .with_context(|| format!("missing {op} table"))?;
            ensure!(values.len() == WIDTH, "{op} requires {WIDTH} valid lengths");
            let mut prefix = Vec::with_capacity(WIDTH);
            let mut pair = [32, 32];
            for (i, [min, max]) in values.into_iter().enumerate() {
                ensure!(
                    min <= max && max != 0 && max <= u32::MAX - 31,
                    "{op}: invalid workspace range [{min},{max}] at length {}",
                    i + 1
                );
                pair[0] = pair[0].max((min as usize).next_multiple_of(32));
                pair[1] = pair[1].max((max as usize).next_multiple_of(32));
                prefix.push(pair);
            }
            ranges.push(prefix);
        }
        ensure!(input.ops.is_empty(), "unexpected CANN operation table");
        let id = crate::cache::key(&[data]);
        let label = Some(format!("{} CANN-{} {}", input.soc, input.cann, &id[..16]));
        Ok(Self { label, ranges })
    }

    fn range(&self, ops: u8, width: usize) -> [usize; 2] {
        if ops == 0 {
            return [0, 0];
        }
        if self.ranges.is_empty() {
            return [STATIC_BYTES, STATIC_BYTES];
        }
        let mut result = [0, 0];
        for (i, table) in self.ranges.iter().enumerate() {
            if ops & (1 << i) != 0 {
                let [min, max] = table[width - 1];
                result[0] = result[0].max(min);
                result[1] = result[1].max(max);
            }
        }
        result
    }

    // Try each preferred size before choosing the widest legal minimal
    // configuration. A single stream of operations shares one workspace.
    pub fn select(&self, ops: u8, slots: usize, needs_mask: bool) -> Result<(usize, usize, usize)> {
        let mut fallback = None;
        for width in [1024, 512, 256, 128, 64] {
            if ops != 0 && width > WIDTH {
                continue;
            }
            // A compare writes one bit per lane. All selects in this
            // straight-line expression share one 32-byte aligned mask.
            let mask = if needs_mask { (width / 8).max(32) } else { 0 };
            let base = slots * width * 4 + mask;
            let [min, max] = self.range(ops, width);
            if base <= BUDGET && max <= BUDGET - base {
                return Ok((width, max, mask));
            }
            if base <= BUDGET && min <= BUDGET - base {
                fallback.get_or_insert((width, min, mask));
            }
        }
        fallback.with_context(|| format!(
            "tile expression exceeds 64 KiB of planned buffer space at width 64 ({} bytes of slots, {} bytes of masks and {} bytes of math workspace)",
            slots * 64 * 4, if needs_mask {32} else {0}, self.range(ops, 64)[0]))
    }

    pub fn scalar(&self, ops: u8) -> Result<usize> {
        let [min, max] = self.range(ops, 1);
        ensure!(
            min <= BUDGET - 64,
            "scalar math requires {min} bytes in addition to its 64 byte input/output"
        );
        Ok(if max <= BUDGET - 64 { max } else { min })
    }
}
