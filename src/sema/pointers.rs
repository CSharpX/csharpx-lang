//! Raw pointer lifetimes in unsafe methods. Each assignment adds a dependency,
//! even when control reaches the source through a loop back-edge. A successful
//! method check therefore never depends on the order of visits to its branches.
use super::*;
use crate::hir::Builtin;
use std::collections::VecDeque;

#[derive(Clone, Default)]
pub(super) struct PointerFlow {
    stores: Vec<Store>,
}

#[derive(Clone)]
struct Store {
    target: Option<usize>, // no slot for a return
    loc: Loc,
    limit: usize, // 0 = caller, larger numbers are shorter lexical lifetimes
    direct: usize,
    inputs: Vec<usize>,
}

impl PointerFlow {
    pub(super) fn validate(&self, slots: usize) -> Result<()> {
        if !self.stores.iter().any(|s| s.direct != 0) {
            return Ok(());
        }
        let mut uses = vec![Vec::new(); slots];
        let mut depth = vec![0; slots];
        let mut pending = VecDeque::new();
        for (i, store) in self.stores.iter().enumerate() {
            for &src in &store.inputs {
                uses[src].push(i);
            }
            if store.direct != 0 {
                pending.push_back((i, store.direct));
            }
        }
        while let Some((i, from)) = pending.pop_front() {
            let store = &self.stores[i];
            let Some(slot) = store.target else {
                bail!(
                    "{}: error CSXX2015: cannot return the address of a local variable",
                    store.loc
                );
            };
            ensure!(
                from <= store.limit,
                "{}: error CSXX2015: pointer assignment would outlive the addressed local",
                store.loc
            );
            if from > depth[slot] {
                depth[slot] = from;
                pending.extend(uses[slot].iter().map(|&next| (next, from)));
            }
        }
        Ok(())
    }
}

impl Checker<'_> {
    fn lexical_depth(&self, slot: usize) -> usize {
        self.scopes
            .iter()
            .rposition(|s| s.slots.values().any(|&id| id == slot))
            .map_or(self.scopes.len(), |i| i + 1)
    }

    fn collect_origins(&self, value: &Expr, store: &mut Store) {
        match &value.kind {
            E::Address(id) => store.direct = store.direct.max(self.lexical_depth(*id)),
            E::Builtin(Builtin::StackBytes(_), _) => {
                store.direct = store.direct.max(self.scopes.len());
            }
            E::Load(id) => store.inputs.push(*id),
            E::Borrow(target) => {
                let mut base = target.as_ref();
                while let E::Field(owner, _) | E::Index(owner, _) = &base.kind {
                    base = owner;
                }
                match &base.kind {
                    E::Load(id) => store.direct = store.direct.max(self.lexical_depth(*id)),
                    E::Deref(ptr) => self.collect_origins(ptr, store),
                    _ => {}
                }
            }
            // A pointer-returning helper may forward any of its pointer inputs.
            E::Call(_, args) | E::InstanceCall(_, _, args) => {
                for arg in args {
                    if matches!(arg.ty, Type::Pointer(_)) || arg.ty.is_native_int() {
                        self.collect_origins(arg, store);
                    }
                }
            }
            E::Builtin(Builtin::PtrCast, args) => self.collect_origins(&args[0], store),
            E::Binary(op, a, b) => {
                if op != "revptr+" {
                    self.collect_origins(a, store);
                }
                if !matches!(op.as_str(), "ptr+" | "ptr-") {
                    self.collect_origins(b, store);
                }
            }
            E::Widen(x) | E::Unary(_, x) | E::Sequence(_, x) | E::Field(x, _) => {
                self.collect_origins(x, store);
            }
            E::Struct(_, fields) if value.ty.is_native_int() => {
                for (_, x) in fields {
                    self.collect_origins(x, store);
                }
            }
            E::Assign { target, .. } => self.collect_origins(target, store),
            E::Choice(_, yes, no) => {
                self.collect_origins(yes, store);
                if let Some(no) = no {
                    self.collect_origins(no, store);
                }
            }
            _ => {}
        }
    }

    pub(super) fn pointer_store(&mut self, loc: &Loc, slot: Option<usize>, value: &Expr) {
        let raw = matches!(value.ty, Type::Pointer(_));
        // Track explicit integer bridges to a later typed pointer as well.
        // Integer handles alone have no promise of being dereferenceable.
        if !raw
            && !(slot.is_some()
                && self.unsafe_depth > 0
                && (value.ty.is_native_int() || matches!(value.ty, Int | UInt | Long | ULong)))
        {
            return;
        }
        let mut store = Store {
            loc: loc.clone(),
            target: slot,
            limit: if raw {
                slot.map_or(0, |id| self.lexical_depth(id))
            } else {
                usize::MAX
            },
            direct: 0,
            inputs: Vec::new(),
        };
        self.collect_origins(value, &mut store);
        if store.direct > 0 || !store.inputs.is_empty() {
            self.pointer_flow.stores.push(store);
        }
    }

    pub(super) fn pointer_step(&self, loc: &Loc, ptr: &Type, rhs: Expr) -> Result<Expr> {
        ensure!(
            self.unsafe_depth > 0,
            "{loc}: error CSXX2015: pointer arithmetic requires an unsafe block"
        );
        ensure!(
            matches!(ptr, Type::Pointer(t) if **t != Void),
            "{loc}: error CSXX2015: pointer arithmetic requires a typed non-void pointer"
        );
        let step = promote_narrow(loc, rhs)?;
        ensure!(
            step.ty.integral(),
            "{loc}: error CSXX2007: pointer arithmetic requires an integer offset"
        );
        enums::cast(loc, step, Long, Overflow::Unchecked)
    }

    pub(super) fn pointer_binary(&self, loc: &Loc, op: &str, lhs: Expr, rhs: Expr) -> Result<Expr> {
        let (ty, opcode, left, right) = match (&lhs.ty, &rhs.ty) {
            (Type::Pointer(elem), Type::Pointer(_)) => {
                ensure!(
                    self.unsafe_depth > 0 && op == "-" && lhs.ty == rhs.ty && **elem != Void,
                    "{loc}: error CSXX2015: pointer subtraction requires two identical non-void pointer types in unsafe code"
                );
                (Long, "ptrdiff", lhs, rhs)
            }
            (Type::Pointer(_), _) => {
                let step = self.pointer_step(loc, &lhs.ty, rhs)?;
                (
                    lhs.ty.clone(),
                    if op == "+" { "ptr+" } else { "ptr-" },
                    lhs,
                    step,
                )
            }
            _ => {
                ensure!(
                    op == "+",
                    "{loc}: error CSXX2007: cannot subtract a pointer from an integer"
                );
                let step = self.pointer_step(loc, &rhs.ty, lhs)?;
                // Preserve left-to-right evaluation even for index++ + cursor++.
                (rhs.ty.clone(), "revptr+", step, rhs)
            }
        };
        Ok(Expr {
            ty,
            kind: E::Binary(opcode.into(), Box::new(left), Box::new(right)),
        })
    }

    pub(super) fn pointer_update(
        &self,
        loc: &Loc,
        target: Expr,
        op: &str,
        rhs: Expr,
        postfix: bool,
    ) -> Result<Expr> {
        ensure!(
            matches!(op, "+" | "-"),
            "{loc}: error CSXX2007: invalid pointer update '{op}'"
        );
        let step = self.pointer_step(loc, &target.ty, rhs)?;
        Ok(assign(target, Some(format!("ptr{op}")), step, postfix))
    }
}
