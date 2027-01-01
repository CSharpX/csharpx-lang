//! Proof that a uint mask covers every active lane at a converged call.
//! A slot must have a definition, and every definition and incoming argument
//! must be proven. Cycles, host inputs and unknown writes stay unproven.
use super::super::{check::Sync, effects::Summary};
use crate::hir::{Expr, ExprKind as E, Program, Type, walk};

#[derive(Default)]
pub(in crate::gpu) struct Masks {
    active: Option<usize>,
    // Each device function has one return slot, then its real locals.
    base: Vec<Option<usize>>,
    full: Vec<bool>,
}

enum Origin {
    Full,
    Slot(usize),
    Unknown,
}

#[derive(Default)]
struct Node {
    assigned: bool,
    blocked: bool,
    needs: usize,
    users: Vec<usize>,
}

fn define(nodes: &mut [Node], dst: usize, origin: Origin) {
    nodes[dst].assigned = true;
    match origin {
        Origin::Full => {}
        Origin::Unknown => nodes[dst].blocked = true,
        Origin::Slot(src) => {
            nodes[src].users.push(dst);
            nodes[dst].needs += 1;
        }
    }
}

impl Masks {
    fn origin(&self, base: usize, e: &Expr) -> Origin {
        match &e.kind {
            E::Const(n) if *n as u32 == u32::MAX => Origin::Full,
            E::Load(i) => Origin::Slot(base + 1 + i),
            E::Call(id, _) if Some(*id) == self.active => Origin::Full,
            E::Call(id, _) => self.base[*id].map_or(Origin::Unknown, Origin::Slot),
            E::Sequence(_, result) => self.origin(base, result),
            _ => Origin::Unknown,
        }
    }

    pub(super) fn covers(&self, id: usize, mask: &Expr) -> bool {
        let Some(base) = self.base.get(id).copied().flatten() else {
            return false;
        };
        match self.origin(base, mask) {
            Origin::Full => true,
            Origin::Slot(i) => self.full[i],
            Origin::Unknown => false,
        }
    }

    pub(in crate::gpu) fn infer(
        program: &mut Program,
        order: &[usize],
        sync: &[Sync],
        effects: &[Summary],
    ) -> Self {
        if !order.iter().any(|&id| sync[id].warp) {
            return Self::default();
        }
        let mut proof = Self {
            active: program.functions.iter().position(|f| {
                f.external
                    .as_deref()
                    .is_some_and(|s| s.starts_with("gpu_warp_activemask__"))
            }),
            base: vec![None; program.functions.len()],
            full: Vec::new(),
        };
        let mut count = 0;
        for &id in order {
            proof.base[id] = Some(count);
            count += 1 + program.functions[id].locals.len();
        }
        let mut nodes = Vec::new();
        let mut called = vec![false; program.functions.len()];
        nodes.resize_with(count, Node::default);
        for &id in order {
            let f = &mut program.functions[id];
            let base = proof.base[id].unwrap();
            let returns_mask = f.ret == Type::UInt;
            for &i in &effects[id].indirect_writes {
                nodes[base + 1 + i].blocked = true;
            }
            walk::roots(&mut f.body, 0, &mut |root, _, kind| {
                if returns_mask && kind == walk::Root::Return {
                    define(&mut nodes, base, proof.origin(base, root));
                }
                walk::expr(root, false, &mut |e, _| match &e.kind {
                    E::Assign {
                        target, value, op, ..
                    } if target.ty == Type::UInt => {
                        if let E::Load(i) = target.kind {
                            let dst = base + 1 + i;
                            let rhs = if op.is_none() {
                                proof.origin(base, value)
                            } else {
                                Origin::Unknown
                            };
                            define(&mut nodes, dst, rhs);
                        }
                    }
                    E::Call(callee, args) => {
                        if let Some(formals) = proof.base[*callee] {
                            called[*callee] = true;
                            for (i, arg) in args.iter().enumerate() {
                                if arg.ty == Type::UInt {
                                    define(&mut nodes, formals + 1 + i, proof.origin(base, arg));
                                }
                            }
                        }
                    }
                    _ => {}
                });
            });
        }
        // Public kernels have no device callers. An assignment to a host
        // parameter (possibly conditional) cannot prove its initial value.
        for &id in order {
            if !called[id] {
                let start = proof.base[id].unwrap() + 1;
                for node in &mut nodes[start..start + program.functions[id].param_count] {
                    node.blocked = true;
                }
            }
        }
        proof.full.resize(count, false);
        let mut work: Vec<_> = nodes
            .iter()
            .enumerate()
            .filter_map(|(i, node)| {
                (node.assigned && !node.blocked && node.needs == 0).then_some(i)
            })
            .collect();
        while let Some(i) = work.pop() {
            proof.full[i] = true;
            for user in std::mem::take(&mut nodes[i].users) {
                let node = &mut nodes[user];
                node.needs -= 1;
                if node.needs == 0 && !node.blocked {
                    work.push(user);
                }
            }
        }
        proof
    }
}
