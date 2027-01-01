//! Dense maps, row operations and matrix contractions. Build a typed plan before
//! selecting lanes, vector buffers or MLIR. Only source-proven pure operations
//! enter this graph, so deduplicating repeated reads cannot reorder writes.
mod attention;
mod cast;
mod channel;
mod codegen;
mod distance;
mod helpers;
pub(super) use helpers::inlined_only;
mod matrix;
mod mlir;
mod movement;
mod norm;
mod projection;
mod quantized;
mod real;
mod rotary;
mod rows;
pub(super) use mlir::mlir;

use super::{Backend, check::Module, emit::name};
use crate::hir::{self, Expr, ExprKind as E, Function, Program, Stmt as S, Type};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

type Value = usize;
pub(super) const BUDGET: usize = 64 * 1024;
const MAX_NODES: usize = 512;

#[derive(Clone, Copy, Hash, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Relation {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Op {
    Load(usize),
    LoadGroup(usize, Group),
    LoadRow(usize, Group),
    Splat(usize),
    Constant(u32),
    Neg(Value),
    Relu(Value),
    Abs(Value),
    Sqrt(Value),
    Exp(Value),
    Log(Value),
    Expm1(Value),
    Log1p(Value),
    Erf(Value),
    Erfc(Value),
    Tanh(Value),
    Sin(Value),
    Cos(Value),
    Real(real::Unary, Value),
    Atan2(Value, Value),
    Add(Value, Value),
    Sub(Value, Value),
    Mul(Value, Value),
    Div(Value, Value),
    Uniform(usize, Value, Value),
    Select(Relation, Value, Value, Value, Value),
}

impl Op {
    fn operands(self) -> impl Iterator<Item = Value> {
        use Op::*;
        match self {
            Load(_) | LoadGroup(..) | LoadRow(..) | Splat(_) | Constant(_) => [None; 4],
            Neg(x)
            | Relu(x)
            | Abs(x)
            | Sqrt(x)
            | Exp(x)
            | Log(x)
            | Erf(x)
            | Erfc(x)
            | Tanh(x)
            | Sin(x)
            | Cos(x)
            | Expm1(x)
            | Log1p(x)
            | Real(_, x) => [Some(x), None, None, None],
            Uniform(_, x, y) | Add(x, y) | Sub(x, y) | Mul(x, y) | Div(x, y) | Atan2(x, y) => {
                [Some(x), Some(y), None, None]
            }
            Select(_, a, b, x, y) => [Some(a), Some(b), Some(x), Some(y)],
        }
        .into_iter()
        .flatten()
    }
}

#[derive(Serialize)]
struct Node {
    op: Op,
    line: usize,
    last_use: usize,
    // A uniform choice aliases one of two slots selected at launch.
    slot: Option<usize>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Plan {
    Map(MapPlan),
    Rows(rows::RowPlan),
    Movement(movement::MovementPlan),
    Cast(cast::CastPlan),
    Distance(distance::DistancePlan),
    Quantized(quantized::QuantizedPlan),
    Matrix(matrix::MatrixPlan),
    Channel(channel::ChannelPlan),
    Norm(norm::NormPlan),
    Rotary(rotary::RotaryPlan),
    Projection(projection::ProjectionPlan),
    Attention(attention::AttentionPlan),
}

pub(super) struct AclProduct {
    pub dtype: &'static str,
    pub left: bool,
    pub right: bool,
}

impl Plan {
    pub(super) fn uses_aclnn(&self, backend: Backend) -> bool {
        self.acl_type(backend).is_some()
    }

    pub(super) fn acl_type(&self, backend: Backend) -> Option<AclProduct> {
        match self {
            Plan::Matrix(plan) if backend == Backend::AscendA2 => Some(AclProduct {
                dtype: plan.acl_type(),
                left: plan.left_transposed,
                right: plan.right_transposed,
            }),
            _ => None,
        }
    }

    pub(super) fn uses_reduced(&self, backend: Backend) -> bool {
        matches!(self, Plan::Cast(_))
            || matches!(self, Plan::Matrix(p) if p.reduced()) && !self.uses_aclnn(backend)
    }
}

pub(super) fn emit(out: &mut String, plan: &Plan, f: &Function, backend: Backend) -> Result<()> {
    match plan {
        Plan::Map(map) => codegen::emit(out, map, f, backend),
        Plan::Rows(row) => row.emit(out, backend),
        Plan::Movement(plan) => plan.emit(out, backend),
        Plan::Cast(plan) => plan.emit(out, backend),
        Plan::Distance(plan) => plan.emit(out, backend),
        Plan::Quantized(plan) => plan.emit(out, backend),
        Plan::Channel(plan) => plan.emit(out, backend),
        Plan::Norm(norm) => norm.emit(out, backend),
        Plan::Rotary(rotary) => rotary.emit(out, backend),
        Plan::Projection(projection) => projection.emit(out, backend),
        Plan::Matrix(product) => product.emit(out, backend),
        Plan::Attention(plan) => plan.emit(out, backend),
    }
}

#[derive(Clone, Copy, Serialize)]
struct Store {
    output_arg: usize,
    result: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<Group>,
}

// Physical [rows, groups, width], logical [rows, width]. Both grouping
// constants are part of the value number. Distinct gates may share a base.
#[derive(Clone, Copy, Hash, PartialEq, Eq, Serialize)]
struct Group {
    groups: usize,
    index: usize,
}

// A shared row is immutable across all logical rows of a launch. It
// occupies width*groups elements, independent of the batch dimension.
#[derive(Clone, Copy, PartialEq, Eq)]
struct BufferLayout {
    groups: usize,
    broadcast: bool,
}

#[derive(Serialize)]
pub(super) struct MapPlan {
    name: String,
    dtype: &'static str,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    inline_calls: BTreeMap<String, usize>,
    #[serde(skip)]
    helpers: HashSet<usize>,
    extent_arg: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    row_width_arg: Option<usize>,
    // Preserve the version 1 single-output JSON fields.
    #[serde(flatten)]
    first: Store,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    additional_stores: Vec<Store>,
    elements_per_tile: usize,
    scratch_bytes: usize,
    math_scratch_bytes: usize,
    mask_bytes: usize,
    nodes: Vec<Node>,
}

impl MapPlan {
    fn stores(&self) -> impl Iterator<Item = Store> + '_ {
        std::iter::once(self.first).chain(self.additional_stores.iter().copied())
    }

    fn buffers(&self) -> BTreeMap<usize, bool> {
        let mut buffers = BTreeMap::new();
        for node in &self.nodes {
            if let Op::Load(i) | Op::LoadGroup(i, _) | Op::LoadRow(i, _) = node.op {
                buffers.insert(i, false);
            }
        }
        for store in self.stores() {
            buffers.insert(store.output_arg, true);
        }
        buffers
    }

    fn layouts(&self) -> impl Iterator<Item = (usize, BufferLayout)> + '_ {
        let dense = |groups| BufferLayout {
            groups,
            broadcast: false,
        };
        self.nodes
            .iter()
            .filter_map(move |node| match node.op {
                Op::Load(i) => Some((i, dense(1))),
                Op::LoadGroup(i, g) => Some((i, dense(g.groups))),
                Op::LoadRow(i, g) => Some((
                    i,
                    BufferLayout {
                        groups: g.groups,
                        broadcast: true,
                    },
                )),
                _ => None,
            })
            .chain(
                self.stores()
                    .map(move |s| (s.output_arg, dense(s.group.map_or(1, |g| g.groups)))),
            )
    }

    fn layout(&self, arg: usize) -> BufferLayout {
        self.layouts()
            .find(|&(i, _)| i == arg)
            .expect("tile buffer layout")
            .1
    }

    // Bound count and width independently. A large shared row group count
    // must not shrink the maximum legal batch size for ordinary tensors.
    fn extent_cap(&self, broadcast: bool) -> usize {
        let groups = self
            .layouts()
            .filter_map(|(_, l)| (l.broadcast == broadcast).then_some(l.groups))
            .max()
            .unwrap_or(1);
        i32::MAX as usize / groups
    }

    // Equal input and output bases require matching row pitches. Shifted overlap can race
    // across tiles. Two different destinations must always be disjoint.
    fn aliases(&self) -> impl Iterator<Item = (usize, usize, bool)> + '_ {
        let buffers = self.buffers();
        let outputs = buffers
            .iter()
            .filter_map(|(&i, &out)| out.then_some(i))
            .collect::<Vec<_>>();
        outputs.into_iter().flat_map(move |i| {
            let mut pairs = vec![];
            for (&j, &output) in &buffers {
                if !output || j > i {
                    pairs.push((i, j, output || self.layout(i) != self.layout(j)));
                }
            }
            pairs
        })
    }

    fn allocate(&mut self, profile: &super::tiling::Profile) -> Result<()> {
        // A destination never overlaps a live input to the same instruction.
        // Every slot starts at a multiple of 32 bytes even in a short last tile.
        let mut ends: Vec<usize> = Vec::new();
        for i in 0..self.nodes.len() {
            for src in self.nodes[i].op.operands() {
                self.nodes[src].last_use = i;
            }
        }
        // Stores execute after the entire map. In particular, an early
        // accumulator result has to survive all later calculations.
        let end = self.nodes.len();
        self.nodes[self.first.result].last_use = end;
        for store in &self.additional_stores {
            self.nodes[store.result].last_use = end;
        }
        // One scalar decision applies to the whole launch. Both candidate
        // slots stay live until the last consumer of their alias. Descending
        // order propagates liveness through nested and shared choices.
        for i in (0..end).rev() {
            if let Op::Uniform(_, a, b) = self.nodes[i].op {
                let last = self.nodes[i].last_use;
                for source in [a, b] {
                    self.nodes[source].last_use = self.nodes[source].last_use.max(last);
                }
            }
        }
        for (i, node) in self.nodes.iter_mut().enumerate() {
            if matches!(node.op, Op::Uniform(..)) {
                continue;
            }
            node.slot = Some(match ends.iter().position(|&last| last < i) {
                Some(slot) => {
                    ends[slot] = node.last_use;
                    slot
                }
                None => {
                    ends.push(node.last_use);
                    ends.len() - 1
                }
            });
        }
        let mut ops = 0;
        for node in &self.nodes {
            ops |= match node.op {
                Op::Erf(_) => super::tiling::mask("gpu_erff"),
                Op::Erfc(_) => super::tiling::mask("gpu_erfcf"),
                Op::Tanh(_) => super::tiling::mask("gpu_tanhf"),
                Op::Sin(_) => super::tiling::mask("gpu_sinf"),
                Op::Cos(_) => super::tiling::mask("gpu_cosf"),
                _ => 0,
            };
        }
        let needs_mask = self.nodes.iter().any(|n| matches!(n.op, Op::Select(..)));
        let (width, math, mask) = profile.select(ops, ends.len(), needs_mask)?;
        self.math_scratch_bytes = math;
        self.mask_bytes = mask;
        self.scratch_bytes = width * 4 * ends.len() + math + mask;
        self.elements_per_tile = width;
        Ok(())
    }
}

pub(super) fn collect(
    program: &mut Program,
    entries: &HashSet<String>,
    profile: &super::tiling::Profile,
    vector: bool,
) -> Result<BTreeMap<usize, Plan>> {
    let intrinsics: HashSet<_> = program
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| {
            f.external
                .as_deref()
                .is_some_and(|s| s.starts_with("gpu_tile_") && s != "gpu_tile_relu")
        })
        .map(|(id, _)| id)
        .collect();
    let mut tiles = BTreeMap::new();
    for id in 0..program.functions.len() {
        let mut used = false;
        hir::walk::walk(&mut program.functions[id].body, &mut |e, _| {
            if let E::Call(callee, _) = e.kind {
                used |= intrinsics.contains(&callee);
            }
        });
        if used {
            let f = &program.functions[id];
            let (_, loc) = f.source.as_ref().context("missing tile source")?;
            ensure!(
                entries.contains(name(f)?),
                "{loc}: tile operations require a public kernel entry"
            );
            if let Some(plan) = attention::AttentionPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid attention tile"))?
            {
                tiles.insert(id, Plan::Attention(plan));
                continue;
            }
            if let Some(plan) = cast::CastPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid cast tile"))?
            {
                tiles.insert(id, Plan::Cast(plan));
                continue;
            }
            if let Some(plan) = movement::MovementPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid data movement tile"))?
            {
                tiles.insert(id, Plan::Movement(plan));
                continue;
            }
            if let Some(plan) = quantized::QuantizedPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid quantized tile"))?
            {
                tiles.insert(id, Plan::Quantized(plan));
                continue;
            }
            if let Some(plan) = distance::DistancePlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid distance tile"))?
            {
                tiles.insert(id, Plan::Distance(plan));
                continue;
            }
            if let Some(matrix) = matrix::MatrixPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid matrix tile"))?
            {
                tiles.insert(id, Plan::Matrix(matrix));
                continue;
            }
            if let Some(plan) = channel::ChannelPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid channel normalization tile"))?
            {
                tiles.insert(id, Plan::Channel(plan));
                continue;
            }
            if let Some(norm) = norm::NormPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid normalization tile"))?
            {
                tiles.insert(id, Plan::Norm(norm));
                continue;
            }
            if let Some(projection) =
                projection::ProjectionPlan::recognize(f, &program.functions)
                    .with_context(|| format!("{loc}: invalid SiLU projection tile"))?
            {
                tiles.insert(id, Plan::Projection(projection));
                continue;
            }
            if let Some(rotary) = rotary::RotaryPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid rotary tile"))?
            {
                tiles.insert(id, Plan::Rotary(rotary));
                continue;
            }
            if let Some(row) = rows::RowPlan::recognize(f, &program.functions)
                .with_context(|| format!("{loc}: invalid row tile"))?
            {
                tiles.insert(id, Plan::Rows(row));
                continue;
            }
            let mut builder = Builder {
                expansion: helpers::Expansion::default(),
                vector,
                functions: &program.functions,
                function: f,
                values: HashMap::new(),
                locals: HashMap::new(),
                nodes: vec![],
                extent: None,
                row_width: None,
                stores: vec![],
                line: loc.line,
            };
            let plan = builder.build(profile).with_context(|| {
                format!(
                    "{}:{}: invalid tile entry",
                    loc.file.display(),
                    builder.line
                )
            })?;
            tiles.insert(id, Plan::Map(plan));
        }
    }
    Ok(tiles)
}

// Shape-changing intrinsics must be the entire entry. Never drop extra
// statements or look up by spelling alone, even for an expression body.
fn single_call<'a>(
    f: &'a Function,
    functions: &'a [Function],
) -> Option<(usize, &'a str, &'a [Expr])> {
    let mut stmt = &f.body;
    let mut line = 0;
    loop {
        match stmt {
            S::Located(at, inner) => {
                line = *at;
                stmt = inner;
            }
            S::Block(seq) if seq.len() == 1 => stmt = &seq[0],
            _ => break,
        }
    }
    let S::Expr(expr) = stmt else { return None };
    let E::Call(id, args) = &expr.kind else {
        return None;
    };
    Some((line, functions[*id].external.as_deref()?, args))
}

struct Builder<'a> {
    expansion: helpers::Expansion,
    vector: bool,
    functions: &'a [Function],
    function: &'a Function,
    values: HashMap<Op, Value>,
    locals: HashMap<usize, Value>,
    nodes: Vec<Node>,
    extent: Option<usize>,
    row_width: Option<usize>,
    stores: Vec<Store>,
    line: usize,
}

impl Builder<'_> {
    fn build(&mut self, profile: &super::tiling::Profile) -> Result<MapPlan> {
        self.statement(&self.function.body)?;
        let extent_arg = self
            .extent
            .context("expected at least one final TileStore(output, value, count)")?;
        let mut stores = std::mem::take(&mut self.stores).into_iter();
        for (i, t) in self.function.locals[..self.function.param_count]
            .iter()
            .enumerate()
        {
            ensure!(
                i == extent_arg
                    || Some(i) == self.row_width
                    || matches!(t, Type::Float | Type::Bool)
                    || matches!(t, Type::Pointer(elem) if **elem == Type::Float),
                "tile parameters must be float*, float, bool, the int count or a grouped tile width"
            );
        }
        let mut plan = MapPlan {
            name: name(self.function)?.to_owned(),
            dtype: "f32",
            inline_calls: std::mem::take(&mut self.expansion.calls),
            helpers: std::mem::take(&mut self.expansion.helpers),
            extent_arg,
            row_width_arg: self.row_width,
            first: stores.next().expect("extent recorded with first store"),
            additional_stores: stores.collect(),
            elements_per_tile: 0,
            scratch_bytes: 0,
            math_scratch_bytes: 0,
            mask_bytes: 0,
            nodes: std::mem::take(&mut self.nodes),
        };
        let mut layouts = BTreeMap::new();
        for (arg, layout) in plan.layouts() {
            ensure!(
                layouts
                    .insert(arg, layout)
                    .is_none_or(|previous| previous == layout),
                "each tile buffer must have one consistent group count and row layout"
            );
        }
        plan.allocate(profile)?;
        Ok(plan)
    }

    fn parameter(&self, e: &Expr) -> Result<usize> {
        let E::Load(i) = e.kind else {
            bail!("tile buffer and count arguments must be direct entry parameters")
        };
        ensure!(
            i < self.function.param_count,
            "tile buffer and count arguments must be direct entry parameters"
        );
        Ok(i)
    }

    fn set_width(&mut self, arg: &Expr) -> Result<()> {
        let width = self.parameter(arg)?;
        ensure!(
            *self.row_width.get_or_insert(width) == width,
            "all grouped loads and stores must share one width parameter"
        );
        Ok(())
    }

    fn group(&mut self, args: &[Expr]) -> Result<Option<Group>> {
        if args.is_empty() {
            return Ok(None);
        }
        ensure!(
            args.len() == 3,
            "expected width, group count and group index"
        );
        self.set_width(&args[0])?;
        let (E::Const(groups), E::Const(index)) = (&args[1].kind, &args[2].kind) else {
            bail!("group count and index must be integer literals");
        };
        ensure!(
            *groups > 0 && *groups <= i32::MAX.into() && *index >= 0 && *index < *groups,
            "expected a positive group count and an in-range group index"
        );
        Ok(Some(Group {
            groups: *groups as usize,
            index: *index as usize,
        }))
    }

    fn statement(&mut self, s: &S) -> Result<()> {
        match s {
            S::Located(line, inner) => {
                self.line = *line;
                self.statement(inner)?;
            }
            S::Block(stmts) => {
                for stmt in stmts {
                    self.statement(stmt)?;
                }
            }
            S::Expr(e) => match &e.kind {
                E::Assign {
                    target,
                    op: None,
                    value,
                    postfix: false,
                } if target.ty == Type::Float => {
                    ensure!(
                        self.expansion.depth != 0 || self.stores.is_empty(),
                        "TileStore must be the final operation or a sequence of stores"
                    );
                    let E::Load(local) = target.kind else {
                        bail!("only local tile values may be assigned")
                    };
                    ensure!(
                        local >= self.function.param_count,
                        "cannot modify a tile parameter"
                    );
                    let id = self.value(value)?;
                    self.locals.insert(local, id);
                }
                E::Call(id, args)
                    if matches!(
                        self.functions[*id].external.as_deref(),
                        Some("gpu_tile_store" | "gpu_tile_store_group")
                    ) =>
                {
                    ensure!(args.len() >= 3, "invalid tile store signature");
                    let output = self.parameter(&args[0])?;
                    let result = self.value(&args[1])?;
                    let extent = self.parameter(&args[2])?;
                    let group = self.group(&args[3..])?;
                    ensure!(
                        *self.extent.get_or_insert(extent) == extent,
                        "all TileStore calls must use the same count parameter"
                    );
                    ensure!(
                        !self.stores.iter().any(|s| s.output_arg == output
                            && s.group.map_or(0, |g| g.index) == group.map_or(0, |g| g.index)),
                        "TileStore must be the final operation on each output"
                    );
                    self.stores.push(Store {
                        output_arg: output,
                        result,
                        group,
                    });
                }
                _ => bail!("expected a float temporary or TileStore"),
            },
            _ => bail!("tile entries require straight-line code ending in TileStore"),
        }
        Ok(())
    }

    fn value(&mut self, e: &Expr) -> Result<Value> {
        self.expansion.visit()?;
        ensure!(
            e.ty == Type::Float,
            "tile arithmetic requires float32 operands"
        );
        let op = match &e.kind {
            E::Float(n) if (*n as f32).is_finite() => Op::Constant((*n as f32).to_bits()),
            E::Load(i) if self.expansion.depth == 0 && *i < self.function.param_count => {
                Op::Splat(*i)
            }
            E::Load(i) => {
                return self
                    .locals
                    .get(i)
                    .copied()
                    .context("uninitialized tile temporary");
            }
            E::Unary(op, arg) if op == "-" => Op::Neg(self.value(arg)?),
            // Every leaf is a pure per-lane float operation. No speculative
            // stores, arbitrary pointer reads, or side effects in either arm.
            E::Choice(test, yes, Some(no))
                if self.expansion.depth == 0
                    && test.ty == Type::Bool
                    && matches!(test.kind, E::Load(_) | E::Unary(..)) =>
            {
                let (guard, yes, no) = match &test.kind {
                    E::Unary(op, arg) if op == "!" => (arg, no, yes),
                    _ => (test, yes, no),
                };
                let E::Load(i) = guard.kind else {
                    bail!("a uniform tile condition must be a direct bool parameter");
                };
                ensure!(
                    i < self.function.param_count && self.function.locals[i] == Type::Bool,
                    "a uniform tile condition must be a direct bool parameter"
                );
                Op::Uniform(i, self.value(yes)?, self.value(no)?)
            }
            E::Choice(test, yes, Some(no)) => {
                let E::Binary(op, lhs, rhs) = &test.kind else {
                    bail!("tile condition requires a float comparison");
                };
                let relation = match op.as_str() {
                    "<" => Relation::Lt,
                    "<=" => Relation::Le,
                    ">" => Relation::Gt,
                    ">=" => Relation::Ge,
                    "==" => Relation::Eq,
                    "!=" => Relation::Ne,
                    _ => bail!("tile condition requires a float comparison"),
                };
                Op::Select(
                    relation,
                    self.value(lhs)?,
                    self.value(rhs)?,
                    self.value(yes)?,
                    self.value(no)?,
                )
            }
            E::Binary(op, a, b) => {
                let lhs = self.value(a)?;
                let rhs = self.value(b)?;
                match op.as_str() {
                    "+" => Op::Add(lhs, rhs),
                    "-" => Op::Sub(lhs, rhs),
                    "*" => Op::Mul(lhs, rhs),
                    "/" => Op::Div(lhs, rhs),
                    _ => bail!("unsupported tile operator '{op}'"),
                }
            }
            E::Call(id, args) => match self.functions[*id].external.as_deref() {
                Some(
                    op @ ("gpu_tile_load"
                    | "gpu_tile_load_group"
                    | "gpu_tile_load_row"
                    | "gpu_tile_load_group_row"),
                ) => {
                    ensure!(
                        self.stores.is_empty(),
                        "move every TileLoad before the first TileStore"
                    );
                    ensure!(
                        self.expansion.depth == 0,
                        "tile helpers must receive loaded float values"
                    );
                    ensure!(!args.is_empty(), "invalid tile load signature");
                    let i = self.parameter(&args[0])?;
                    if op == "gpu_tile_load_row" {
                        ensure!(args.len() == 2, "expected source and row width");
                        self.set_width(&args[1])?;
                        Op::LoadRow(
                            i,
                            Group {
                                groups: 1,
                                index: 0,
                            },
                        )
                    } else {
                        match self.group(&args[1..])? {
                            Some(g) if op == "gpu_tile_load_group_row" => Op::LoadRow(i, g),
                            Some(g) => Op::LoadGroup(i, g),
                            None => Op::Load(i),
                        }
                    }
                }
                Some("gpu_tile_relu") => Op::Relu(self.value(&args[0])?),
                Some("gpu_fabsf") => Op::Abs(self.value(&args[0])?),
                Some("gpu_sqrtf") => Op::Sqrt(self.value(&args[0])?),
                Some("gpu_expf") => Op::Exp(self.value(&args[0])?),
                Some("gpu_expm1f") => Op::Expm1(self.value(&args[0])?),
                Some("gpu_log1pf") => Op::Log1p(self.value(&args[0])?),
                Some("gpu_erff") => Op::Erf(self.value(&args[0])?),
                Some("gpu_erfcf") => Op::Erfc(self.value(&args[0])?),
                Some("gpu_tanhf") => Op::Tanh(self.value(&args[0])?),
                Some("gpu_sinf") => Op::Sin(self.value(&args[0])?),
                Some("gpu_cosf") => Op::Cos(self.value(&args[0])?),
                Some("gpu_atan2f") => Op::Atan2(self.value(&args[0])?, self.value(&args[1])?),
                Some("gpu_logf") => Op::Log(self.value(&args[0])?),
                None => return self.inline_helper(*id, args),
                Some(symbol) => {
                    let Some(f) = real::Unary::from_symbol(symbol) else {
                        bail!(
                            "only pure tile intrinsics or straight-line float helpers are allowed in a tile expression"
                        )
                    };
                    Op::Real(f, self.value(&args[0])?)
                }
            },
            _ => bail!("expected TileLoad, a float scalar or pure tile arithmetic"),
        };
        if self.vector {
            match op {
                Op::Expm1(x) | Op::Log1p(x) => {
                    return self.vector_near_zero(x, matches!(op, Op::Log1p(_)));
                }
                Op::Real(f, x) => return self.vector_real(f, x),
                Op::Atan2(y, x) => return self.vector_atan2(y, x),
                _ => (),
            }
        }
        self.intern(op)
    }

    // A2/A3 have vector Exp and Ln. Subtracting 1 after Exp or adding 1
    // before Ln loses tiny inputs. Expand only this target, before register
    // allocation, so that CSE and UB planning see every temporary and mask.
    fn vector_near_zero(&mut self, x: Value, log: bool) -> Result<Value> {
        use Op::*;
        let zero = self.intern(Constant(0.0f32.to_bits()))?;
        let one = self.intern(Constant(1.0f32.to_bits()))?;
        // Near 1/8, rounding 1+x before Ln can cost eight ulps once
        // log1p feeds asinh or atanh. Extend the log series to degree 12.
        let cutoff = self.literal(if log { 0.25 } else { 0.125 })?;
        let abs = self.intern(Abs(x))?;
        // Select is eager. Keep infinities and large magnitudes out of
        // the polynomial even on lanes that will take the ordinary path.
        let u = self.intern(Select(Relation::Lt, abs, cutoff, x, zero))?;
        let coefficients: &[f32] = if log {
            &[
                -0.5,
                1.0 / 3.0,
                -0.25,
                0.2,
                -1.0 / 6.0,
                1.0 / 7.0,
                -0.125,
                1.0 / 9.0,
                -0.1,
                1.0 / 11.0,
                -1.0 / 12.0,
            ]
        } else {
            &[0.5, 1.0 / 6.0, 1.0 / 24.0, 1.0 / 120.0, 1.0 / 720.0]
        };
        let (last, rest) = coefficients.split_last().unwrap();
        let mut p = self.intern(Constant(last.to_bits()))?;
        for c in rest.iter().rev() {
            let term = self.intern(Mul(u, p))?;
            let a = self.intern(Constant(c.to_bits()))?;
            p = self.intern(Add(a, term))?;
        }
        let term = self.intern(Mul(u, p))?;
        let factor = self.intern(Add(one, term))?;
        let small = self.intern(Mul(u, factor))?;
        let large = if log {
            let sum = self.intern(Add(one, x))?;
            self.intern(Log(sum))?
        } else {
            let exp = self.intern(Exp(x))?;
            self.intern(Sub(exp, one))?
        };
        self.intern(Select(Relation::Lt, abs, cutoff, small, large))
    }

    fn intern(&mut self, op: Op) -> Result<Value> {
        if let Some(&id) = self.values.get(&op) {
            return Ok(id);
        }
        let id = self.nodes.len();
        ensure!(
            id < MAX_NODES,
            "tile expression exceeds {MAX_NODES} operations"
        );
        self.nodes.push(Node {
            op,
            line: self.line,
            slot: None,
            last_use: id,
        });
        self.values.insert(op, id);
        Ok(id)
    }
}

pub(super) fn describe(
    module: &mut Module,
    backend: Backend,
    cuda_arch: Option<&super::CudaArch>,
) -> Result<String> {
    let lowering = match backend {
        Backend::Cpu => "host-loop",
        Backend::Nvidia => "cuda-simt",
        Backend::Ascend => "ascend-simt",
        Backend::AscendA2 => "ascend-vector",
    };
    let mut dispatch = BTreeMap::new();
    let launch_abi = super::emit::launch_abi(module, backend, &module.effects)?;
    let scalar = if backend == Backend::AscendA2 {
        "ascend-serial"
    } else {
        lowering
    };
    for (entry, abi) in &launch_abi {
        let mode = if abi["effects"]["atomic_dma"] == true {
            "ascend-atomic-dma"
        } else if abi.get("aiv_frame").is_none() {
            scalar
        } else if abi["effects"]["block_sync"] == true || abi["aiv_frame"]["shared_bytes"] != 0 {
            "ascend-serial-block"
        } else {
            "ascend-serial-warp"
        };
        dispatch.insert(*entry, mode);
    }
    let mut blocks = BTreeMap::new();
    for (&id, plan) in &module.blocks {
        let entry = name(&module.program.functions[id])?;
        blocks.insert(entry, plan);
        if backend == Backend::AscendA2 {
            dispatch.insert(
                entry,
                if plan.atomic() {
                    "ascend-atomic-dma"
                } else {
                    "ascend-block-dma"
                },
            );
        }
    }
    for (&id, plan) in &module.tiles {
        let engine = match plan {
            Plan::Attention(_) => attention::lowering(backend),
            Plan::Matrix(matrix) if matrix.broadcast() && backend == Backend::AscendA2 => {
                "aclnnMatmul"
            }
            Plan::Matrix(matrix) if matrix.batched() && backend == Backend::AscendA2 => {
                "aclnnBatchMatMul"
            }
            Plan::Matrix(matrix) => {
                if backend == Backend::Nvidia && matrix.reduced() {
                    match cuda_arch {
                        Some(target) if target.capability >= 80 => "cuda-mma-m16n8k16",
                        None => "cuda-arch-matmul",
                        _ => matrix::lowering(backend),
                    }
                } else {
                    matrix::lowering(backend)
                }
            }
            _ => lowering,
        };
        dispatch.insert(name(&module.program.functions[id])?, engine);
    }
    let lowering = dispatch
        .values()
        .copied()
        .reduce(|a, b| if a == b { a } else { "mixed" })
        .unwrap_or(lowering);
    let tiles = module.tiles.values().collect::<Vec<_>>();
    Ok(serde_json::to_string_pretty(&serde_json::json!({
        "version": 1, "backend":backend.name(), "lowering":lowering, "dispatch":dispatch,
        "cuda_arch": cuda_arch.map(|arch| arch.name.as_str()), "block_plans":blocks,
        "ascend_math_profile": &module.math_profile,
        "value_layouts": &module.records.layouts, "launch_abi":launch_abi,
        "scratch_space": "ascend-vector-ub", "scratch_budget": BUDGET, "tiles":tiles,
    }))?)
}
