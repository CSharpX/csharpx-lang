//! Conservative whole-buffer effects for kernel planning. Only entry pointer
//! arguments denote caller storage. Slot assignments carry effects backwards,
//! including across loops. A returned pointer carries its origins to the caller
//! without implying a load of the pointed-to value.
use super::check::Sync;
use crate::hir::{self, Expr, ExprKind as E, Function, Type, walk};
use serde_json::{Value, json};

const READ: u8 = 1;
const WRITE: u8 = 2;
const BOTH: u8 = READ | WRITE;
const ATOMIC: u8 = 4;
const RETURNED: u8 = 8;
const REFERENCED: u8 = 16;

#[derive(Default)]
pub(super) struct Summary {
    params: Vec<u8>,
    globals: Vec<u8>,
    pub(super) indirect_writes: Vec<usize>,
    /// An entry argument can remain uniform unless its own slot changes
    /// or its address escapes. Writing through a pointer does not change it.
    pub(super) lane_params: Vec<bool>,
}

impl Summary {
    pub(super) fn global(&self, i: usize) -> (bool, bool) {
        (self.globals[i] != 0, self.globals[i] & WRITE != 0)
    }

    pub(super) fn global_effects(&self, i: usize) -> Value {
        let bits = self.globals[i];
        json!({"read": bits & READ != 0, "write": bits & WRITE != 0, "atomic": bits & ATOMIC != 0})
    }

    pub(super) fn exact_atomic(&self, index: usize) -> bool {
        self.params[index] == (BOTH | ATOMIC)
    }

    pub(super) fn exact_access(&self, index: usize, read: bool, write: bool) -> bool {
        let mask = (if read { READ } else { 0 }) | (if write { WRITE } else { 0 });
        self.params[index] == mask
    }

    pub(super) fn describe(&self, sync: Sync) -> Value {
        let inputs = |mask| {
            self.params
                .iter()
                .enumerate()
                .filter_map(|(i, &v)| (v & mask != 0).then_some(i))
                .collect::<Vec<_>>()
        };
        json!({
            "reads": inputs(READ), "writes": inputs(WRITE), "atomics": inputs(ATOMIC),
            "block_sync": sync.block, "grid_sync": sync.grid, "warp_collective": sync.warp,
            "grid_exclusive":sync.exclusive,
            "atomic_dma":sync.atomic_dma,
            "atomic_dma_bytes":if sync.atomic_dma {super::atomic::BUFFER_BYTES} else {0},
            "aiv_workspace_bytes":sync.aiv_workspace_bytes,
        })
    }
}

// Effects correspond to the intrinsic signatures in check::prelude. Never
// infer input/output from the names chosen by the kernel author.
fn intrinsic(symbol: &str, index: usize) -> u8 {
    if symbol.starts_with("gpu_atomic_") {
        return BOTH | ATOMIC;
    }
    if symbol.starts_with("gpu_warp_match_all_sync__") && index == 2 {
        return WRITE;
    }
    let inputs = match symbol {
        "gpu_tile_load"
        | "gpu_tile_load_group"
        | "gpu_tile_load_row"
        | "gpu_tile_load_group_row" => return READ,
        "gpu_tile_store" | "gpu_tile_store_group" => return WRITE,
        name if name.starts_with("gpu_tile_triangle_") => 1,
        name if name.starts_with("gpu_tile_cast_") => 1,
        name if name.starts_with("gpu_tile_gather_") => 2,
        name if name.starts_with("gpu_tile_replace_rows_") => 3,
        "gpu_tile_channel_norm" => 3,
        "gpu_tile_channel_eval" | "gpu_tile_channel_grad" => 5,
        "gpu_tile_channel_param_grad" => 4,
        "gpu_tile_l2_finish" if index == 2 => return BOTH,
        "gpu_tile_quantize_weights"
        | "gpu_tile_var_mean"
        | "gpu_tile_std_mean"
        | "gpu_tile_rms_norm"
        | "gpu_tile_layer_norm" => 1,
        "gpu_tile_row_cross_entropy" if index == 4 => return READ,
        name if name.starts_with("gpu_tile_row_") => 1,
        "gpu_tile_l2_distance"
        | "gpu_tile_l2_finish"
        | "gpu_tile_rms_norm_w"
        | "gpu_tile_layer_norm_w" => 2,
        name if name.starts_with("gpu_tile_matmul") => 2,
        "gpu_tile_rotary"
        | "gpu_tile_rotary_interleaved"
        | "gpu_tile_mla_prepare_interleaved"
        | "gpu_tile_mla_prepare"
        | "gpu_tile_silu_projection"
        | "gpu_tile_dequant_linear"
        | "gpu_tile_attention"
        | "gpu_tile_attention_strided"
        | "gpu_tile_add_rms_norm"
        | "gpu_tile_layer_norm_wb" => 3,
        _ => return BOTH | RETURNED,
    };
    if index < inputs { READ } else { WRITE }
}

struct Flow<'a> {
    calls: &'a [Summary],
    locals: usize,
    sources: Vec<Vec<usize>>,
    uses: Vec<u8>,
    lane_params: Vec<bool>,
    unknown: bool,
}

impl Flow<'_> {
    fn mark(&mut self, slots: &[usize], bits: u8) {
        for &slot in slots {
            self.uses[slot] |= bits;
        }
    }

    // Return the pointer slots that can produce the expression's result.
    // Visit every operand for side effects even if its value is discarded.
    fn visit(&mut self, e: &Expr) -> Vec<usize> {
        let pointer = matches!(e.ty, Type::Pointer(_));
        match &e.kind {
            E::Load(i) if pointer => return vec![*i],
            // A non-pointer slot cannot itself be a cursor. Reuse its
            // index as the origin of a private address, even for a by-value
            // argument. Strip its private effects before publishing the ABI.
            E::Address(i) => {
                if let Some(lane) = self.lane_params.get_mut(*i) {
                    *lane = true;
                }
                return vec![*i];
            }
            E::Static(i) if *i >= 12 => {
                let origin = self.locals + *i - 12;
                self.uses[origin] |= REFERENCED;
                return vec![origin];
            }
            E::Load(_) | E::Const(_) | E::Static(_) | E::Float(_) | E::Null => {}
            E::Deref(base) => {
                let slots = self.visit(base);
                self.mark(&slots, READ);
            }
            E::Assign {
                target, op, value, ..
            } => {
                if let E::Deref(base) = &target.kind {
                    let slots = self.visit(base);
                    self.mark(&slots, if op.is_some() { BOTH } else { WRITE });
                    self.visit(value);
                } else {
                    let mut root = &**target;
                    while let E::Field(parent, _) = &root.kind {
                        root = parent;
                    }
                    if let E::Load(i) = root.kind
                        && let Some(lane) = self.lane_params.get_mut(i)
                    {
                        *lane = true;
                    }
                    let dst = self.visit(target);
                    let src = self.visit(value);
                    if pointer {
                        for &local in &dst {
                            self.sources[local].extend_from_slice(&src);
                        }
                        return dst;
                    }
                }
            }
            E::Choice(cond, yes, no) => {
                self.visit(cond);
                let mut origins = self.visit(yes);
                if let Some(no) = no {
                    origins.extend(self.visit(no));
                }
                return origins;
            }
            E::Binary(_, a, b) => {
                let mut origins = self.visit(a);
                origins.extend(self.visit(b));
                if pointer {
                    return origins;
                }
            }
            E::Sequence(a, b) => {
                self.visit(a);
                return self.visit(b);
            }
            E::Call(id, args) => {
                let mut result = Vec::new();
                for (index, &bits) in self.calls[*id].globals.iter().enumerate() {
                    let origin = self.locals + index;
                    self.uses[origin] |= bits & !RETURNED;
                    if pointer && bits & RETURNED != 0 {
                        result.push(origin);
                    }
                }
                for (i, arg) in args.iter().enumerate() {
                    let actual = self.visit(arg);
                    let bits = self.calls[*id].params[i];
                    self.mark(&actual, bits & !RETURNED);
                    if pointer && bits & RETURNED != 0 {
                        result.extend(actual);
                    }
                }
                return result;
            }
            E::Struct(base, fields) => {
                if let Some(base) = base {
                    self.visit(base);
                }
                for (_, field) in fields {
                    self.visit(field);
                }
            }
            E::Widen(arg) | E::Unary(_, arg) | E::Field(arg, _) => {
                self.visit(arg);
            }
            E::Builtin(hir::Builtin::SizeOf, _) => {}
            E::Builtin(_, args) => {
                let mut origins = Vec::new();
                for arg in args {
                    origins.extend(self.visit(arg));
                }
                if pointer {
                    return origins;
                }
            }
            // Newly accepted HIR must never silently lose a dependence.
            _ => self.unknown = true,
        }
        Vec::new()
    }

    fn solve(mut self, f: &mut Function) -> Summary {
        walk::roots(&mut f.body, 0, &mut |expr, _, kind| {
            let slots = self.visit(expr);
            if kind == walk::Root::Return {
                self.mark(&slots, RETURNED);
            }
        });
        if self.unknown {
            self.lane_params.fill(true);
            for usage in &mut self.uses[self.locals..] {
                *usage |= BOTH | RETURNED;
            }
            for (i, ty) in f.locals[..f.param_count].iter().enumerate() {
                if matches!(ty, Type::Pointer(_)) {
                    self.uses[i] |= BOTH | RETURNED;
                }
            }
        }
        let mut work: Vec<_> = (0..self.uses.len())
            .filter(|&i| self.uses[i] != 0)
            .collect();
        while let Some(i) = work.pop() {
            for &source in &self.sources[i] {
                if self.uses[source] & self.uses[i] != self.uses[i] {
                    self.uses[source] |= self.uses[i];
                    work.push(source);
                }
            }
        }
        let globals = self.uses.split_off(self.locals);
        let mut indirect_writes = Vec::new();
        for (i, ty) in f.locals.iter().enumerate() {
            if !matches!(ty, Type::Pointer(_)) {
                if self.unknown || self.uses[i] & WRITE != 0 {
                    indirect_writes.push(i);
                }
                self.uses[i] = 0;
            }
        }
        self.uses.truncate(f.param_count);
        Summary {
            params: self.uses,
            globals,
            indirect_writes,
            lane_params: self.lane_params,
        }
    }
}

pub(super) fn infer(program: &mut hir::Program, order: &[usize]) -> Vec<Summary> {
    let mut calls: Vec<_> = program
        .functions
        .iter()
        .map(|f| {
            let Some(symbol) = &f.external else {
                return Summary::default();
            };
            Summary {
                params: f.locals[..f.param_count]
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        if matches!(t, Type::Pointer(_)) {
                            intrinsic(symbol, i)
                        } else {
                            0
                        }
                    })
                    .collect(),
                ..Summary::default()
            }
        })
        .collect();
    for &id in order {
        let f = &mut program.functions[id];
        let n = f.locals.len() + program.statics.len().saturating_sub(12);
        calls[id] = Flow {
            calls: &calls,
            locals: f.locals.len(),
            sources: vec![Vec::new(); n],
            uses: vec![0; n],
            lane_params: vec![false; f.param_count],
            unknown: false,
        }
        .solve(f);
    }
    calls
}
