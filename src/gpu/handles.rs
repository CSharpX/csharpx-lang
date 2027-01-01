//! Track opaque scalar handles through helpers before portable launches
//! replace those scalars with device addresses. Reject untyped uses, such
//! as storing a substituted address back into application memory.
use super::image;
use crate::hir::{ExprKind as E, Program, Type, walk};
use anyhow::{Result, bail, ensure};
use std::collections::BTreeSet;

#[derive(Clone, Default)]
pub(super) struct Uses {
    pub images: image::Uses,
    pub conditions: BTreeSet<usize>,
}

#[derive(Clone, Copy)]
enum Handle {
    Image(image::Image),
    Condition,
}

impl Handle {
    fn description(self) -> &'static str {
        match self {
            Self::Image(_) => "an image handle",
            Self::Condition => "a graph conditional handle",
        }
    }
}

pub(super) fn collect(program: &mut Program, order: &[usize]) -> Result<Vec<Uses>> {
    let mut uses = vec![Uses::default(); program.functions.len()];
    for (f, usage) in program.functions.iter().zip(&mut uses) {
        if let Some(symbol) = f.external.as_deref() {
            if let Some(name) = symbol.strip_prefix("gpu_image_") {
                let (arg, image) = image::intrinsic(name, f)?;
                usage.images.insert(arg, image);
            } else if symbol == "gpu_graph_set_conditional" {
                usage.conditions.insert(0);
            }
        }
    }
    for &id in order {
        let f = &mut program.functions[id];
        let mut requirements = Vec::new();
        let mut observed = vec![0usize; f.param_count];
        walk::walk(&mut f.body, &mut |e, _| match &e.kind {
            E::Call(callee, args) => {
                let mut record = |arg: usize, handle| {
                    let source = if let E::Load(n) = args[arg].kind {
                        Some(n)
                    } else {
                        None
                    };
                    requirements.push((source, handle));
                };
                for (&arg, &image) in &uses[*callee].images {
                    record(arg, Handle::Image(image));
                }
                for &arg in &uses[*callee].conditions {
                    record(arg, Handle::Condition);
                }
            }
            E::Load(n) | E::Address(n) if *n < f.param_count => observed[*n] += 1,
            _ => {}
        });
        if requirements.is_empty() {
            continue;
        }
        let (name, loc) = f.source.as_ref().expect("bound GPU method");
        let usage = &mut uses[id];
        for (source, handle) in requirements {
            let Some(n) = source.filter(|n| *n < f.param_count && f.locals[*n] == Type::ULong)
            else {
                bail!(
                    "{loc}: {name} requires {} passed directly from a ulong parameter",
                    handle.description()
                );
            };
            match handle {
                Handle::Image(image) => {
                    ensure!(
                        usage.images.entry(n).or_insert(image).merge(image),
                        "{loc}: {name} parameter {n} has conflicting image types"
                    );
                }
                Handle::Condition => {
                    usage.conditions.insert(n);
                }
            }
            ensure!(
                !usage.images.contains_key(&n) || !usage.conditions.contains(&n),
                "{loc}: {name} parameter {n} has conflicting handle types"
            );
            observed[n] -= 1;
        }
        for (&n, handle) in usage
            .images
            .iter()
            .map(|(n, &v)| (n, Handle::Image(v)))
            .chain(usage.conditions.iter().map(|n| (n, Handle::Condition)))
        {
            ensure!(
                observed[n] == 0,
                "{loc}: {name} parameter {n} must be used only as {}",
                handle.description()
            );
        }
    }
    Ok(uses)
}
