//! Liveness for software warps. Measure accesses using the actual lane
//! sweeps, including split expressions and writes in helper arguments.
//! Two lanes may observe different values at every sweep boundary.
use super::Type;
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
};

#[derive(Default)]
struct Interval {
    first: Option<usize>,
    last: usize,
    in_loop: bool,
    addressed: bool,
    last_write: Option<usize>,
}

pub(super) struct Trace {
    intervals: Vec<Interval>,
    epoch: usize,
    loops: usize,
    scopes: Vec<(usize, usize)>,
}

impl Trace {
    pub(super) fn new(count: usize) -> Self {
        Self {
            intervals: (0..count).map(|_| Interval::default()).collect(),
            epoch: 0,
            loops: 0,
            scopes: Vec::new(),
        }
    }

    pub(super) fn touch(&mut self, i: usize, address: bool) {
        let span = &mut self.intervals[i];
        span.first.get_or_insert(self.epoch);
        span.last = self.epoch;
        span.in_loop |= self.loops != 0;
        span.addressed |= address;
    }

    pub(super) fn write(&mut self, local: usize) {
        self.intervals[local].last_write = Some(self.epoch);
    }

    pub(super) fn start_scope(&mut self) {
        self.scopes.push((self.epoch, self.epoch));
    }

    pub(super) fn end_scope(&mut self) {
        let (first, last) = self.scopes.last_mut().unwrap();
        *last = self.epoch.saturating_sub(1).max(*first);
    }

    pub(super) fn flush(&mut self) {
        if self.loops == 0 {
            self.epoch += 1;
        }
    }

    // Treat a repeated region as one indivisible interval. In particular
    // the final write can feed the first read on the next iteration.
    pub(super) fn enter_loop(&mut self) {
        self.loops += 1;
    }

    pub(super) fn exit_loop(&mut self) {
        self.loops -= 1;
        if self.loops == 0 {
            self.epoch += 1;
        }
    }

    pub(super) fn allocate(self, types: &[Type], parameters: usize) -> Layout {
        let mut layout = vec![Storage::Own; types.len()];
        let mut candidates = Vec::new();
        for (i, span) in self.intervals.iter().enumerate().skip(parameters) {
            let Some(first) = span.first else { continue };
            // A pointer can outlive the expression that took the address.
            // Keep pointers, aggregates (including interior pointers) and
            // parameter copies out of the scalar allocator.
            if span.addressed || matches!(types[i], Type::Pointer(_) | Type::Struct(_)) {
                continue;
            }
            if first == span.last && !span.in_loop {
                layout[i] = Storage::Scalar;
            } else {
                candidates.push((first, i, span.last));
            }
        }

        // Equal endpoint epochs overlap. Scanning by lifetime start and
        // reusing the earliest finishing slot is optimal per scalar type
        // for these conservative intervals. Break ties by declaration id.
        candidates.sort_unstable();
        let mut pools: HashMap<&Type, BinaryHeap<Reverse<(usize, usize)>>> = HashMap::new();
        for (first, i, last) in candidates {
            let heap = pools.entry(&types[i]).or_default();
            let slot = if let Some(&Reverse((end, slot))) = heap.peek()
                && end < first
            {
                heap.pop();
                layout[i] = Storage::Reuse(slot);
                slot
            } else {
                i
            };
            heap.push(Reverse((last, slot)));
        }
        // An expression can temporarily use the suffix above its highest
        // live slot. Include destination writes and all phases of the
        // expression, not just the sweep that performs the collective.
        let mut events = Vec::new();
        let mut final_writes = vec![None; types.len()];
        for (i, span) in self.intervals.iter().enumerate() {
            let slot = match layout[i] {
                Storage::Scalar => continue,
                Storage::Own => i,
                Storage::Reuse(slot) => slot,
            };
            if i < parameters
                || span.addressed
                || matches!(types[i], Type::Pointer(_) | Type::Struct(_))
            {
                events.push((0, slot, usize::MAX));
            } else if let Some(first) = span.first {
                events.push((first, slot, span.last));
                final_writes[i] = span.last_write;
            }
        }
        // Borrow only a dedicated read-only mask. A slot shared with any
        // other interval could be overwritten by a subsequent argument.
        for (i, storage) in layout.iter().enumerate() {
            if let Storage::Reuse(slot) = *storage {
                final_writes[slot] = None;
                final_writes[i] = None;
            }
        }
        events.sort_unstable();
        let mut events = events.into_iter().peekable();
        let mut live = BinaryHeap::new();
        let mut scopes = Vec::with_capacity(self.scopes.len());
        for (first, last) in self.scopes {
            while let Some((_, slot, end)) = events.next_if(|e| e.0 <= last) {
                live.push((slot, end));
            }
            while live.peek().is_some_and(|(_, end)| *end < first) {
                live.pop();
            }
            scopes.push(Scope {
                first,
                prefix: live.peek().map_or(0, |&(slot, _)| slot + 1),
            });
        }
        Layout {
            storage: layout,
            scopes,
            final_writes,
        }
    }
}

#[derive(Default)]
pub(super) struct Layout {
    pub(super) storage: Vec<Storage>,
    pub(super) scopes: Vec<Scope>,
    final_writes: Vec<Option<usize>>,
}

pub(super) struct Scope {
    first: usize,
    pub(super) prefix: usize,
}

impl Layout {
    pub(super) fn baseline(count: usize) -> Self {
        Self {
            storage: vec![Storage::Own; count],
            ..Self::default()
        }
    }

    pub(super) fn mask_is_stable(&self, scope: usize, local: usize) -> bool {
        self.final_writes[local].is_some_and(|last| last < self.scopes[scope].first)
    }
}

#[derive(Copy, Clone, PartialEq)]
pub(super) enum Storage {
    Own,
    Scalar,
    Reuse(usize),
}
