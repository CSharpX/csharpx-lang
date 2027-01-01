//! Order-independent, line-shift-resilient typed HIR body cache.
//! Reuses typed method bodies across line insertions/deletions and method
//! reorderings within an equivalent declaration graph by remapping HIR
//! function indices and shifting source line markers deterministically.
use super::*;
use crate::cache;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Instant;

type Stamp = [u8; 32];

#[derive(Serialize, Deserialize)]
struct SavedEntry<F = Function> {
    method_key: Stamp,
    body_stamp: Stamp,
    base_line: usize,
    local_line_deltas: Vec<isize>,
    function: F,
}

#[derive(Serialize, Deserialize)]
struct SavedBodies<F = Function> {
    fn_table: Vec<(Stamp, Option<usize>)>,
    entries: Vec<SavedEntry<F>>,
}

pub(super) struct Bodies {
    key: String,
    saved_fn_table: Vec<(Stamp, Option<usize>)>,
    saved_entries: HashMap<Stamp, SavedEntry>,
    current_fn_table: Vec<(Stamp, Option<usize>)>,
    fn_remap: HashMap<usize, usize>,
    needs_fn_remap: bool,
    recorded: Vec<Option<Stamp>>,
    hits: usize,
    start: Instant,
}

fn zero_loc(loc: &mut ast::Loc) {
    loc.line = 0;
    loc.column = 0;
}

fn rel_loc(loc: &mut ast::Loc, base_line: usize) {
    loc.line = loc.line.saturating_sub(base_line);
}

fn normalize_expr_locs(expr: &mut ast::Expr, base_line: Option<usize>) {
    match base_line {
        Some(base) => rel_loc(&mut expr.loc, base),
        None => zero_loc(&mut expr.loc),
    }
    use ast::ExprKind as E;
    match &mut expr.kind {
        E::Lambda(lam) => {
            for (loc, _, _) in &mut lam.params {
                match base_line {
                    Some(base) => rel_loc(loc, base),
                    None => zero_loc(loc),
                }
            }
            normalize_stmt_locs(&mut lam.body, base_line);
        }
        E::Cast(_, inner)
        | E::As(inner, _)
        | E::ByRef(inner, _)
        | E::InRef(inner)
        | E::Throw(inner)
        | E::Group(inner)
        | E::Present(_, inner)
        | E::Position(inner, _, _, _)
        | E::Capture(_, _, inner)
        | E::Unary(_, inner)
        | E::Member(inner, _)
        | E::StackAlloc(_, inner)
        | E::NameOf(inner, _)
        | E::Increment(inner, _, _) => normalize_expr_locs(inner, base_line),
        E::TargetNew(args, fields, inits) => {
            for a in args {
                normalize_expr_locs(a, base_line);
            }
            for (_, v) in fields {
                normalize_expr_locs(v, base_line);
            }
            if let Some(init) = inits {
                for row in &mut init.entries {
                    for e in row {
                        normalize_expr_locs(e, base_line);
                    }
                }
            }
        }
        E::Bind(_, a, b, _)
        | E::Guard(_, a, b)
        | E::Pattern(_, a, b)
        | E::Binary(_, a, b)
        | E::Index(a, b)
        | E::Assign(a, _, b) => {
            normalize_expr_locs(a, base_line);
            normalize_expr_locs(b, base_line);
        }
        E::Cell(base, indices) => {
            normalize_expr_locs(base, base_line);
            for index in indices {
                normalize_expr_locs(index, base_line);
            }
        }
        E::Choice(a, b, c) => {
            normalize_expr_locs(a, base_line);
            normalize_expr_locs(b, base_line);
            normalize_expr_locs(c, base_line);
        }
        E::Switch(arms, fallback) => {
            for (pat, val) in arms {
                normalize_expr_locs(pat, base_line);
                normalize_expr_locs(val, base_line);
            }
            if let Some(fb) = fallback {
                normalize_expr_locs(fb, base_line);
            }
        }
        E::Property(path, term, _) => {
            for (_, e) in path {
                normalize_expr_locs(e, base_line);
            }
            normalize_expr_locs(term, base_line);
        }
        E::NewMatrix(_, extents, values) | E::SizedInit(_, extents, values, _) => {
            for v in extents.iter_mut().chain(values) {
                normalize_expr_locs(v, base_line);
            }
        }
        E::NewArray(_, len, items) => {
            if let Some(l) = len {
                normalize_expr_locs(l, base_line);
            }
            for item in items {
                normalize_expr_locs(item, base_line);
            }
        }
        E::NewInstance(_, args, fields) => {
            for a in args {
                normalize_expr_locs(a, base_line);
            }
            for (_, v) in fields {
                normalize_expr_locs(v, base_line);
            }
        }
        E::With(recv, fields) => {
            normalize_expr_locs(recv, base_line);
            for (_, v) in fields {
                normalize_expr_locs(v, base_line);
            }
        }
        E::CollectionInit(recv, init) => {
            normalize_expr_locs(recv, base_line);
            for row in &mut init.entries {
                for e in row {
                    normalize_expr_locs(e, base_line);
                }
            }
        }
        E::Invoke(recv, _, args) | E::GenericInvoke(recv, _, _, args) => {
            normalize_expr_locs(recv, base_line);
            for a in args {
                normalize_expr_locs(a, base_line);
            }
        }
        E::Sequence(items) | E::Call(_, items) | E::GenericCall(_, _, items) => {
            for e in items {
                normalize_expr_locs(e, base_line);
            }
        }
        E::ScalarConstant(_, _)
        | E::Default(_)
        | E::Integer(_)
        | E::Float(_)
        | E::Decimal(_)
        | E::Null
        | E::Bool(_)
        | E::String(_)
        | E::Name(_)
        | E::This
        | E::Base
        | E::OutVar(_, _)
        | E::TypeName(_)
        | E::TypeEqual(..)
        | E::SizeOf(_) => {}
    }
}

fn normalize_stmt_locs(stmt: &mut ast::Stmt, base_line: Option<usize>) {
    match base_line {
        Some(base) => rel_loc(&mut stmt.loc, base),
        None => zero_loc(&mut stmt.loc),
    }
    use ast::StmtKind as K;
    match &mut stmt.kind {
        K::Throw(Some(e))
        | K::Const(_, _, e)
        | K::Local(_, _, e)
        | K::Using(_, _, e, _)
        | K::Expr(e)
        | K::YieldReturn(e)
        | K::Return(Some(e)) => normalize_expr_locs(e, base_line),
        K::Try {
            body,
            catches,
            finally,
        } => {
            normalize_stmt_locs(body, base_line);
            for c in catches {
                match base_line {
                    Some(base) => rel_loc(&mut c.loc, base),
                    None => zero_loc(&mut c.loc),
                }
                normalize_stmt_locs(&mut c.body, base_line);
            }
            if let Some(fin) = finally {
                normalize_stmt_locs(fin, base_line);
            }
        }
        K::Block(items) => {
            for s in items {
                normalize_stmt_locs(s, base_line);
            }
        }
        K::Unsafe(inner) | K::Scoped(inner) | K::Overflow(_, inner) => {
            normalize_stmt_locs(inner, base_line);
        }
        K::If(c, y, n) => {
            normalize_expr_locs(c, base_line);
            normalize_stmt_locs(y, base_line);
            if let Some(alt) = n {
                normalize_stmt_locs(alt, base_line);
            }
        }
        K::While(c, b) | K::Do(c, b) | K::ForEach(_, _, c, b) => {
            normalize_expr_locs(c, base_line);
            normalize_stmt_locs(b, base_line);
        }
        K::For(init, cond, step, body) => {
            if let Some(i) = init {
                normalize_stmt_locs(i, base_line);
            }
            if let Some(c) = cond {
                normalize_expr_locs(c, base_line);
            }
            if let Some(st) = step {
                normalize_expr_locs(st, base_line);
            }
            normalize_stmt_locs(body, base_line);
        }
        K::Throw(None)
        | K::Uninitialized(_, _)
        | K::YieldBreak
        | K::Return(None)
        | K::Break
        | K::Continue
        | K::Empty => {}
    }
}

fn canonicalize_file_for_graph(file: &mut ast::File) {
    zero_loc(&mut file.loc);
    for imp in &mut file.imports {
        zero_loc(&mut imp.loc);
    }
    for alias in &mut file.aliases {
        zero_loc(&mut alias.loc);
    }
    for en in &mut file.enums {
        zero_loc(&mut en.loc);
        for (loc, _, expr) in &mut en.members {
            zero_loc(loc);
            if let Some(e) = expr {
                normalize_expr_locs(e, None);
            }
        }
    }
    for st in &mut file.structs {
        zero_loc(&mut st.loc);
        for (loc, _) in &mut st.interfaces {
            zero_loc(loc);
        }
        for c in &mut st.contracts {
            zero_loc(&mut c.loc);
        }
        for (loc, _, _) in &mut st.fields {
            zero_loc(loc);
        }
    }
    for cls in &mut file.classes {
        zero_loc(&mut cls.loc);
        for (loc, _) in &mut cls.json_serializable {
            zero_loc(loc);
        }
        for (loc, _) in &mut cls.interfaces {
            zero_loc(loc);
        }
        for f in &mut cls.fields {
            zero_loc(&mut f.loc);
            if let Some(cv) = &mut f.const_value {
                normalize_expr_locs(cv, None);
            }
        }
        for m in &mut cls.methods {
            zero_loc(&mut m.loc);
            for c in &mut m.contracts {
                zero_loc(&mut c.loc);
            }
            if let Some(args) = &mut m.base_args {
                for a in args {
                    normalize_expr_locs(a, None);
                }
            }
            for (loc, _, _) in &mut m.params {
                zero_loc(loc);
            }
            for d in m.param_defaults.iter_mut().flatten() {
                normalize_expr_locs(d, None);
            }
            zero_loc(&mut m.body.loc);
        }
        if !cls.interface && cls.com_import.is_none() {
            cls.methods.sort_by(|a, b| {
                a.name
                    .cmp(&b.name)
                    .then_with(|| a.instance.cmp(&b.instance))
                    .then_with(|| a.type_params.len().cmp(&b.type_params.len()))
                    .then_with(|| a.params.len().cmp(&b.params.len()))
                    .then_with(|| {
                        let pa = postcard::to_allocvec(
                            &a.params.iter().map(|p| &p.1).collect::<Vec<_>>(),
                        )
                        .unwrap_or_default();
                        let pb = postcard::to_allocvec(
                            &b.params.iter().map(|p| &p.1).collect::<Vec<_>>(),
                        )
                        .unwrap_or_default();
                        pa.cmp(&pb)
                    })
            });
        }
    }
}

fn method_key(def: &Definition) -> Option<Stamp> {
    let param_types: Vec<&Type> = def.method.params.iter().map(|p| &p.1).collect();
    let sig = postcard::to_allocvec(&(
        &def.class,
        &def.method.name,
        def.method.instance,
        &def.method.type_params,
        &param_types,
        &def.method.ret,
    ))
    .ok()?;
    Some(cache::digest(&[&sig]))
}

fn body_stamp(def: &Definition) -> Option<Stamp> {
    let base_line = def.method.loc.line;
    let mut body = def.method.body.clone();
    normalize_stmt_locs(&mut body, Some(base_line));
    let mut base_args = def.method.base_args.clone();
    if let Some(args) = &mut base_args {
        for a in args {
            normalize_expr_locs(a, Some(base_line));
        }
    }
    let param_names: Vec<&str> = def.method.params.iter().map(|p| p.2.as_str()).collect();
    let payload = postcard::to_allocvec(&(
        &body,
        &base_args,
        def.method.this_init,
        &param_names,
        &def.method.param_in,
        &def.method.param_scoped,
        def.method.is_params,
    ))
    .ok()?;
    Some(cache::digest(&[&payload]))
}

fn remap_expr_fns(expr: &mut Expr, map: &HashMap<usize, usize>) {
    match &mut expr.kind {
        E::Call(id, args) => {
            if let Some(&new_id) = map.get(id) {
                *id = new_id;
            }
            for a in args {
                remap_expr_fns(a, map);
            }
        }
        E::InstanceCall(id, recv, args) => {
            if let Some(&new_id) = map.get(id) {
                *id = new_id;
            }
            remap_expr_fns(recv, map);
            for a in args {
                remap_expr_fns(a, map);
            }
        }
        E::NewObject {
            constructor,
            args,
            fields,
        } => {
            if let Some(id) = constructor
                && let Some(&new_id) = map.get(id)
            {
                *id = new_id;
            }
            for a in args {
                remap_expr_fns(a, map);
            }
            for (_, v) in fields {
                remap_expr_fns(v, map);
            }
        }
        E::CollectionInit(recv, entries) => {
            remap_expr_fns(recv, map);
            for (id, args) in entries {
                if let Some(&new_id) = map.get(id) {
                    *id = new_id;
                }
                for a in args {
                    remap_expr_fns(a, map);
                }
            }
        }
        E::Item {
            receiver,
            index,
            get,
            set,
        } => {
            if let Some(&new_get) = map.get(get) {
                *get = new_get;
            }
            if let Some(&new_set) = map.get(set) {
                *set = new_set;
            }
            remap_expr_fns(receiver, map);
            remap_expr_fns(index, map);
        }
        E::Builtin(b, args) => {
            match b {
                crate::hir::Builtin::Spawn { id, .. }
                | crate::hir::Builtin::CallbackPtr(id)
                | crate::hir::Builtin::DelegatePtr(Some(id)) => {
                    if let Some(&new_id) = map.get(id) {
                        *id = new_id;
                    }
                }
                _ => {}
            }
            for a in args {
                remap_expr_fns(a, map);
            }
        }
        E::Borrow(x)
        | E::Deref(x)
        | E::Widen(x)
        | E::Unary(_, x)
        | E::Length(x)
        | E::Field(x, _)
        | E::ObjectField(x, _)
        | E::AsInterface(x)
        | E::IsInstance(x, _) => remap_expr_fns(x, map),
        E::Sequence(a, b)
        | E::Binary(_, a, b)
        | E::Index(a, b)
        | E::Assign {
            target: a,
            value: b,
            ..
        } => {
            remap_expr_fns(a, map);
            remap_expr_fns(b, map);
        }
        E::Choice(a, b, c) => {
            remap_expr_fns(a, map);
            remap_expr_fns(b, map);
            if let Some(alt) = c {
                remap_expr_fns(alt, map);
            }
        }
        E::Cell(base, indices) => {
            remap_expr_fns(base, map);
            for index in indices {
                remap_expr_fns(index, map);
            }
        }
        E::Matrix(extents, values) => {
            for v in extents.iter_mut().chain(values) {
                remap_expr_fns(v, map);
            }
        }
        E::Array(len, items) => {
            remap_expr_fns(len, map);
            for item in items {
                remap_expr_fns(item, map);
            }
        }
        E::Struct(base, fields) => {
            if let Some(b) = base {
                remap_expr_fns(b, map);
            }
            for (_, v) in fields {
                remap_expr_fns(v, map);
            }
        }
        E::RecordCopy(base, fields) => {
            remap_expr_fns(base, map);
            for (_, v) in fields {
                remap_expr_fns(v, map);
            }
        }
        E::Const(_)
        | E::Float(_)
        | E::Decimal(_)
        | E::String(_)
        | E::Null
        | E::Load(_)
        | E::Static(_)
        | E::Address(_) => {}
    }
}

fn transform_hir_stmt(
    stmt: &mut crate::hir::Stmt,
    map: Option<&HashMap<usize, usize>>,
    line_delta: isize,
) {
    use crate::hir::Stmt as H;
    match stmt {
        H::Located(line, inner) => {
            if line_delta != 0 {
                *line = (*line as isize + line_delta).max(1) as usize;
            }
            transform_hir_stmt(inner, map, line_delta);
        }
        H::Block(items) => {
            for s in items {
                transform_hir_stmt(s, map, line_delta);
            }
        }
        H::Throw(e) | H::Expr(e) | H::Return(Some(e)) => {
            if let Some(m) = map {
                remap_expr_fns(e, m);
            }
        }
        H::Try {
            body,
            catches,
            finally,
        } => {
            transform_hir_stmt(body, map, line_delta);
            for c in catches {
                transform_hir_stmt(&mut c.body, map, line_delta);
            }
            if let Some(fin) = finally {
                transform_hir_stmt(fin, map, line_delta);
            }
        }
        H::If(cond, yes, no) => {
            if let Some(m) = map {
                remap_expr_fns(cond, m);
            }
            transform_hir_stmt(yes, map, line_delta);
            if let Some(alt) = no {
                transform_hir_stmt(alt, map, line_delta);
            }
        }
        H::While(cond, body) | H::Do(cond, body) => {
            if let Some(m) = map {
                remap_expr_fns(cond, m);
            }
            transform_hir_stmt(body, map, line_delta);
        }
        H::For(init, cond, step, body) => {
            if let Some(i) = init {
                transform_hir_stmt(i, map, line_delta);
            }
            if let Some(m) = map {
                if let Some(c) = cond {
                    remap_expr_fns(c, m);
                }
                if let Some(st) = step {
                    remap_expr_fns(st, m);
                }
            }
            transform_hir_stmt(body, map, line_delta);
        }
        H::TypeSwitch { receiver, cases } => {
            if let Some(m) = map {
                remap_expr_fns(receiver, m);
            }
            for (_, body) in cases {
                transform_hir_stmt(body, map, line_delta);
            }
        }
        H::Return(None) | H::Break | H::Continue | H::Unreachable => {}
    }
}

impl Bodies {
    pub fn open(
        files: &mut [ast::File],
        mode: Mode,
        expansion: &crate::generics::Expansion,
        memory_profile: ast::MemoryProfile,
    ) -> Option<Self> {
        // Witness-only specializations may have additional implicit bounds.
        if !cache::enabled() || matches!(mode, Mode::Validation) {
            return None;
        }
        let start = Instant::now();
        fn methods(file: &mut ast::File) -> impl Iterator<Item = &mut Method> {
            file.classes.iter_mut().flat_map(|c| &mut c.methods)
        }
        let top_shapes: Vec<u8> = files
            .iter()
            .flat_map(|f| {
                [
                    u8::from(!f.top_level.is_empty()),
                    u8::from(f.top_level.iter().any(super::returns_value)),
                ]
            })
            .collect();
        let saved_tops: Vec<_> = files
            .iter_mut()
            .map(|f| std::mem::take(&mut f.top_level))
            .collect();
        let bodies: Vec<_> = files
            .iter_mut()
            .flat_map(methods)
            .map(|m| std::mem::replace(&mut m.body.kind, S::Empty))
            .collect();
        let mut canonical: Vec<ast::File> = files.to_vec();
        for ((file, top), ()) in files.iter_mut().zip(saved_tops).zip(std::iter::repeat(())) {
            file.top_level = top;
        }
        for (method, body) in files.iter_mut().flat_map(methods).zip(bodies) {
            method.body.kind = body;
        }
        for f in &mut canonical {
            canonicalize_file_for_graph(f);
        }
        let graph = postcard::to_allocvec(&canonical).ok()?;
        let profile_byte = [memory_profile as u8, 2]; // v2 order-independent schema
        let key = cache::key(&[
            &graph,
            &top_shapes,
            &expansion.dependencies()?,
            &profile_byte,
        ]);
        let saved = cache::read::<SavedBodies>("bodies", &key).unwrap_or_else(|| SavedBodies {
            fn_table: Vec::new(),
            entries: Vec::new(),
        });
        let mut saved_entries = HashMap::with_capacity(saved.entries.len());
        for entry in saved.entries {
            saved_entries.insert(entry.method_key, entry);
        }
        Some(Self {
            key,
            saved_fn_table: saved.fn_table,
            saved_entries,
            current_fn_table: Vec::new(),
            fn_remap: HashMap::new(),
            needs_fn_remap: false,
            recorded: Vec::new(),
            hits: 0,
            start,
        })
    }

    pub fn prepare(&mut self, definitions: &[Definition], virtuals: &HashMap<usize, usize>) {
        let mut current = Vec::with_capacity(definitions.len());
        let mut new_index_by_key = HashMap::with_capacity(definitions.len());
        for (idx, def) in definitions.iter().enumerate() {
            let Some(mkey) = method_key(def) else {
                self.saved_entries.clear();
                return;
            };
            if new_index_by_key.insert(mkey, idx).is_some() {
                self.saved_entries.clear();
                return;
            }
            current.push((mkey, virtuals.get(&idx).copied()));
        }
        self.current_fn_table = current;
        if self.saved_fn_table.len() != self.current_fn_table.len() {
            self.saved_entries.clear();
            return;
        }
        let mut remap = HashMap::with_capacity(self.saved_fn_table.len() * 2);
        let mut any_changed = false;
        for (old_idx, &(old_key, old_virt)) in self.saved_fn_table.iter().enumerate() {
            let Some(&new_idx) = new_index_by_key.get(&old_key) else {
                self.saved_entries.clear();
                return;
            };
            let new_virt = self.current_fn_table[new_idx].1;
            if old_virt.is_some() != new_virt.is_some() {
                self.saved_entries.clear();
                return;
            }
            if old_idx != new_idx {
                any_changed = true;
            }
            remap.insert(old_idx, new_idx);
            if let (Some(ov), Some(nv)) = (old_virt, new_virt) {
                if ov != nv {
                    any_changed = true;
                }
                remap.insert(ov, nv);
            }
        }
        self.fn_remap = remap;
        self.needs_fn_remap = any_changed;
    }

    pub fn lookup(&mut self, def: &Definition) -> Option<Function> {
        // prepare() already computed the signature in definition order.
        // Cold rounds can request more specializations and restart. Avoid
        // cloning, normalizing and hashing every body until it is needed.
        let (mkey, _) = *self.current_fn_table.get(self.recorded.len())?;
        self.recorded.push(None);
        let mut entry = self.saved_entries.remove(&mkey)?;
        let bstamp = body_stamp(def)?;
        *self.recorded.last_mut()? = Some(bstamp);
        let cur_line = def.method.loc.line;
        if entry.body_stamp != bstamp {
            return None;
        }
        let line_delta = cur_line as isize - entry.base_line as isize;
        if self.needs_fn_remap || line_delta != 0 {
            transform_hir_stmt(
                &mut entry.function.body,
                self.needs_fn_remap.then_some(&self.fn_remap),
                line_delta,
            );
        }
        if let Some((_, loc)) = &mut entry.function.source {
            loc.file.clone_from(&def.method.loc.file);
            loc.line = def.method.loc.line;
            loc.column = def.method.loc.column;
        }
        if entry.local_line_deltas.len() == entry.function.local_names.len() {
            for ((_, _, line), &delta) in entry
                .function
                .local_names
                .iter_mut()
                .zip(&entry.local_line_deltas)
            {
                *line = (cur_line as isize + delta).max(1) as usize;
            }
        }
        self.hits += 1;
        Some(entry.function)
    }

    pub fn save(self, defs: &[Definition], functions: &[Function]) {
        if self.recorded.len() != functions.len() || self.current_fn_table.len() != functions.len()
        {
            return;
        }
        if self.hits != functions.len() || self.needs_fn_remap {
            // Serialize HIR by reference. The on-disk schema is identical
            // to SavedBodies<Function>, without a postcard round trip per body.
            let mut entries = Vec::with_capacity(functions.len());
            for (i, (def, f)) in defs.iter().zip(functions).enumerate() {
                let Some(stamp) = self.recorded[i].or_else(|| body_stamp(def)) else {
                    return;
                };
                let base_line = def.method.loc.line;
                let local_line_deltas = f
                    .local_names
                    .iter()
                    .map(|&(_, _, line)| line as isize - base_line as isize)
                    .collect();
                entries.push(SavedEntry {
                    method_key: self.current_fn_table[i].0,
                    body_stamp: stamp,
                    base_line,
                    local_line_deltas,
                    function: f,
                });
            }
            let payload = SavedBodies {
                fn_table: self.current_fn_table,
                entries,
            };
            cache::write("bodies", &self.key, &payload);
        }
        cache::trace_bodies(self.hits, functions.len(), self.start);
    }
}
