//! A2/A3 support atomic DMA writes to GM but cannot fetch the old value.
//! Prove that the complete call graph of an unmarked kernel can use this
//! path. Never infer grid ownership or silently discard an observed result.
use super::{check::Module, emit::name, tile::BUDGET};
use crate::hir::{Builtin, ExprKind as E, walk};
use anyhow::{Result, bail, ensure};

pub(super) const BUFFER_BYTES: usize = 32;

pub(super) fn select(module: &mut Module) -> Result<bool> {
    let mut roots = vec![None; module.program.functions.len()];
    let mut any = false;
    for &id in &module.order {
        let f = &module.program.functions[id];
        let sync = module.sync[id];
        if !sync.atomic || sync.exclusive || !module.entries.contains(name(f)?) {
            continue;
        }
        let entry = name(f)?;
        ensure!(
            !sync.grouped()
                && !module.tiles.contains_key(&id)
                && module.blocks.get(&id).is_none_or(|plan| plan.atomic())
                && module.handles[id].images.is_empty()
                && module.handles[id].conditions.is_empty(),
            "{entry}: cross-grid atomics require an update-only A2/A3 kernel without tiles, block staging, handles or collectives"
        );
        let math = if sync.aiv_math {
            64 + sync.aiv_workspace_bytes
        } else {
            0
        };
        ensure!(
            math + BUFFER_BYTES <= BUDGET,
            "{entry}: atomic transfers and scalar math exceed the AIV scratch budget"
        );
        any = true;
        roots[id] = Some(id);
    }
    if !any {
        return Ok(false);
    }

    // Callers precede callees here. Include helpers without atomic calls:
    // a plain GM store in one of those could dirty the same cache line.
    let external: Vec<_> = module
        .program
        .functions
        .iter()
        .map(|f| f.external.clone())
        .collect();
    for &id in module.order.iter().rev() {
        let Some(root) = roots[id] else {
            continue;
        };
        module.sync[id].atomic_dma = module.sync[id].atomic;
        let plan = module.blocks.get(&id);
        let mut failure = None;
        walk::roots(
            &mut module.program.functions[id].body,
            0,
            &mut |e, line, kind| {
                walk::expr(e, kind == walk::Root::Statement, &mut |expr, discarded| {
                    if failure.is_some() {
                        return;
                    }
                    let why = match &expr.kind {
                        // A BlockRead loads via the per-core DMA reader.
                        // Its checked launch interval excludes every atomic
                        // destination. Helper pointers have no such proof.
                        E::Deref(p) if plan.and_then(|b| b.access(p, false)).is_some() => return,
                        E::Deref(_) => "ordinary pointer loads and stores can alias the DMA target",
                        E::Address(_) | E::Builtin(Builtin::StackBytes(_), _) => {
                            "private storage cannot be an atomic DMA target"
                        }
                        E::Call(callee, args) => match external[*callee].as_deref() {
                            None => {
                                roots[*callee] = Some(root);
                                return;
                            }
                            Some(s) if s.starts_with("gpu_atomic_") => {
                                if !discarded {
                                    "atomic DMA cannot return the previous value"
                                } else if matches!(
                                    s,
                                    "gpu_atomic_add_int"
                                        | "gpu_atomic_sub_int"
                                        | "gpu_atomic_min_int"
                                        | "gpu_atomic_max_int"
                                        | "gpu_atomic_add_float"
                                ) {
                                    return;
                                } else {
                                    "atomic DMA supports int add/sub/min/max and float add only"
                                }
                            }
                            Some(_)
                                if args
                                    .iter()
                                    .any(|a| matches!(a.ty, crate::hir::Type::Pointer(_))) =>
                            {
                                "an intrinsic accesses another pointer"
                            }
                            _ => return,
                        },
                        _ => return,
                    };
                    failure = Some((line, why));
                });
            },
        );
        if let Some((line, why)) = failure {
            let entry = name(&module.program.functions[root])?;
            let method = name(&module.program.functions[id])?;
            bail!(
                "{entry}: cross-grid atomics on A2/A3 in {method} at line {line}: {why}. Use GridExclusive() only for launch-private targets"
            );
        }
    }
    Ok(true)
}
