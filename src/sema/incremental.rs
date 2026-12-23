//! Reuse typed bodies only within an identical, ordered declaration graph.
//! HIR contains numeric indices into that graph. Never carry indices across
//! changes in overloads, generated types, layouts or generic specializations.
use super::*;
use crate::cache;
use std::time::Instant;

type Stamp = [u8; 32];
type SavedBodies = (Vec<Stamp>, Vec<Function>);

pub(super) struct Bodies {
    key: String,
    old: std::iter::Zip<std::vec::IntoIter<Stamp>, std::vec::IntoIter<Function>>,
    stamps: Vec<Stamp>,
    hits: usize,
    start: Instant,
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
        // Preserve the complete graph including locations and any new
        // signature fields. Move just the executable statements aside.
        fn methods(file: &mut ast::File) -> impl Iterator<Item = &mut Method> {
            file.classes.iter_mut().flat_map(|c| &mut c.methods)
        }
        let bodies: Vec<_> = files
            .iter_mut()
            .flat_map(methods)
            .map(|m| std::mem::replace(&mut m.body.kind, S::Empty))
            .collect();
        let graph = postcard::to_allocvec(&files);
        for (method, body) in files.iter_mut().flat_map(methods).zip(bodies) {
            method.body.kind = body;
        }
        let profile_byte = [memory_profile as u8];
        let key = cache::key(&[&graph.ok()?, &expansion.dependencies()?, &profile_byte]);
        let (stamps, functions) = cache::read::<SavedBodies>("bodies", &key).unwrap_or_default();
        let old = stamps.into_iter().zip(functions);
        Some(Self {
            key,
            old,
            stamps: vec![],
            hits: 0,
            start,
        })
    }

    pub fn lookup(&mut self, def: &Definition) -> Option<Function> {
        let previous = self.old.next();
        let stamp = cache::digest(&[&postcard::to_allocvec(&def.method.body).ok()?]);
        self.stamps.push(stamp);
        let (saved, function) = previous?;
        if saved != stamp {
            return None;
        }
        self.hits += 1;
        Some(function)
    }

    pub fn save(self, functions: &[Function]) {
        if self.stamps.len() != functions.len() {
            return;
        }
        if self.hits != functions.len() {
            cache::write("bodies", &self.key, &(&self.stamps, functions));
        }
        cache::trace_bodies(self.hits, functions.len(), self.start);
    }
}
