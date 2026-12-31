//! Search for missing monomorphizations without retaining HIR across rounds.
//! A new specialization can reorder function IDs and change dispatch. The
//! only path to executable HIR is a complete pass over the current graph.
use super::*;
use crate::generics::Required;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

#[derive(Default)]
pub(crate) struct Discovery {
    // Scheduling hints private to this bind(). A collision only defers
    // discovery until the next complete pass. No result is keyed by this.
    done: HashSet<u64>,
}

fn hint(def: &Definition) -> u64 {
    let mut h = DefaultHasher::new();
    let m = &def.method;
    (&def.class, &m.name, m.instance, &m.ret).hash(&mut h);
    for (_, ty, _) in &m.params {
        ty.hash(&mut h);
    }
    h.finish()
}

impl Discovery {
    // A failed call blocks its enclosing body. Revisit only blocked or
    // newly generated declarations while another restart is inevitable.
    pub(super) fn probe<'a>(
        &mut self,
        definitions: &'a [Definition],
        bind: &impl Fn(&'a Definition) -> Result<Function>,
    ) -> Result<()> {
        if self.done.is_empty() {
            return Ok(());
        }
        let start = Instant::now();
        let mut pending = Required::default();
        let mut checked = 0;
        for def in definitions {
            let key = hint(def);
            if self.done.contains(&key) {
                continue;
            }
            checked += 1;
            match bind(def) {
                Ok(_) => {
                    self.done.insert(key);
                }
                Err(error) => match error.downcast::<Required>() {
                    Ok(needed) => pending.0.extend(needed.0),
                    // Never surface a diagnostic from a partial pass. Rebind
                    // in source order, including all previously skipped bodies.
                    Err(_) => break,
                },
            }
        }
        crate::cache::trace_discovery(checked, definitions.len(), pending.0.len(), start);
        if pending.0.is_empty() {
            Ok(())
        } else {
            Err(pending.into())
        }
    }

    pub(super) fn complete<'a>(
        &mut self,
        definitions: &'a [Definition],
        mut bodies: Option<&mut incremental::Bodies>,
        bind: impl Fn(&'a Definition) -> Result<Function>,
    ) -> Result<Vec<Function>> {
        let mut functions = Vec::with_capacity(definitions.len());
        let mut pending = Required::default();
        let mut blocked = Vec::new();
        for (i, def) in definitions.iter().enumerate() {
            if let Some(function) = bodies.as_mut().and_then(|b| b.lookup(def)) {
                functions.push(function);
                continue;
            }
            match bind(def) {
                Ok(f) => functions.push(f),
                Err(error) => match error.downcast::<Required>() {
                    Ok(needed) => {
                        blocked.push(i);
                        pending.0.extend(needed.0);
                    }
                    Err(error) if pending.0.is_empty() => return Err(error),
                    Err(_) => break,
                },
            }
        }
        if pending.0.is_empty() {
            return Ok(functions);
        }
        self.done.clear();
        let mut failures = blocked.iter().copied().peekable();
        for (i, def) in definitions
            .iter()
            .take(functions.len() + blocked.len())
            .enumerate()
        {
            if failures.next_if_eq(&i).is_none() {
                self.done.insert(hint(def));
            }
        }
        Err(pending.into())
    }
}
