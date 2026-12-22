//! The common expression graph for Z3 and independent Lean replay.
//! Node names are generated indices. Never splice source text into proofs.
use crate::hir::Type;
use anyhow::{Result, bail};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sort {
    Bool,
    Bits(u32, bool),
} // width and signedness

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Term(pub usize);

#[derive(Debug)]
pub(super) enum Op {
    Input(String), // label for diagnostics only
    Lit(u64),
    App(&'static str, Vec<Term>),
    Extend(bool, Term), // sign extension when true
    Trunc(Term),
}

#[derive(Debug)]
pub(super) struct Node {
    pub sort: Sort,
    pub op: Op,
}

#[derive(Default)]
pub(super) struct Graph {
    pub nodes: Vec<Node>,
}

impl Sort {
    pub fn of(ty: &Type) -> Result<Self> {
        Ok(match ty {
            Type::Bool => Self::Bool,
            Type::SByte => Self::Bits(8, true),
            Type::Byte => Self::Bits(8, false),
            Type::Short => Self::Bits(16, true),
            Type::UShort | Type::Char => Self::Bits(16, false),
            Type::Int => Self::Bits(32, true),
            Type::UInt => Self::Bits(32, false),
            Type::Long => Self::Bits(64, true),
            Type::ULong => Self::Bits(64, false),
            _ => bail!("unsupported proof type {ty:?}"),
        })
    }
    pub fn bits(self) -> Result<(u32, bool)> {
        match self {
            Self::Bool => bail!("expected integer"),
            Self::Bits(w, s) => Ok((w, s)),
        }
    }
    fn smt(self) -> String {
        match self {
            Self::Bool => "Bool".into(),
            Self::Bits(w, _) => format!("(_ BitVec {w})"),
        }
    }
}

impl Graph {
    fn push(&mut self, sort: Sort, op: Op) -> Term {
        let id = self.nodes.len();
        self.nodes.push(Node { sort, op });
        Term(id)
    }
    pub fn sort(&self, t: Term) -> Sort {
        self.nodes[t.0].sort
    }
    pub fn input(&mut self, s: Sort, name: String) -> Term {
        self.push(s, Op::Input(name))
    }
    pub fn lit(&mut self, s: Sort, n: u64) -> Term {
        let n = match s {
            Sort::Bool => n & 1,
            Sort::Bits(w, _) if w < 64 => n & ((1u64 << w) - 1),
            _ => n,
        };
        self.push(s, Op::Lit(n))
    }
    pub fn app(&mut self, s: Sort, op: &'static str, args: &[Term]) -> Term {
        self.push(s, Op::App(op, args.to_vec()))
    }
    pub fn cast(&mut self, t: Term, dst: Sort, signed: bool) -> Term {
        if self.sort(t) == dst {
            return t;
        }
        let (Sort::Bits(w, _), Sort::Bits(d, _)) = (self.sort(t), dst) else {
            unreachable!("integer cast")
        };
        if w == d {
            let zero = self.lit(dst, 0);
            return self.app(dst, "bvor", &[t, zero]);
        }
        self.push(
            dst,
            if w > d {
                Op::Trunc(t)
            } else {
                Op::Extend(signed, t)
            },
        )
    }
    pub fn eq(&mut self, a: Term, b: Term) -> Term {
        self.app(Sort::Bool, "=", &[a, b])
    }
    pub fn not(&mut self, t: Term) -> Term {
        self.app(Sort::Bool, "not", &[t])
    }
    pub fn and(&mut self, a: Term, b: Term) -> Term {
        self.app(Sort::Bool, "and", &[a, b])
    }
    pub fn or(&mut self, a: Term, b: Term) -> Term {
        self.app(Sort::Bool, "or", &[a, b])
    }
    pub fn ite(&mut self, c: Term, a: Term, b: Term) -> Term {
        self.app(self.sort(a), "ite", &[c, a, b])
    }
    pub fn live(&self, goal: Term) -> Vec<Term> {
        let mut used = vec![false; goal.0 + 1];
        used[goal.0] = true;
        let mut result = Vec::new();
        for i in (0..=goal.0).rev() {
            if !used[i] {
                continue;
            }
            result.push(Term(i));
            match &self.nodes[i].op {
                Op::Extend(_, t) | Op::Trunc(t) => used[t.0] = true,
                Op::App(_, args) => {
                    for t in args {
                        used[t.0] = true
                    }
                }
                _ => {}
            }
        }
        result.reverse();
        result
    }
    pub fn script(&self, goal: Term, exists: bool) -> (String, Vec<Term>) {
        use std::fmt::Write;
        let mut out = String::from("(set-logic QF_BV)\n");
        let mut inputs = Vec::new();
        for t in self.live(goal) {
            let i = t.0;
            let Node { sort, op } = &self.nodes[i];
            let ty = sort.smt();
            if matches!(op, Op::Input(_)) {
                inputs.push(t);
                writeln!(out, "(declare-fun v{i} () {ty})").unwrap();
                continue;
            }
            write!(out, "(define-fun v{i} () {ty} ").unwrap();
            match op {
                Op::Input(_) => unreachable!(),
                Op::Lit(n) => match sort {
                    Sort::Bool => write!(out, "{}", *n != 0).unwrap(),
                    Sort::Bits(w, _) => write!(out, "(_ bv{n} {w})").unwrap(),
                },
                Op::App(op, args) => {
                    write!(out, "({op}").unwrap();
                    for t in args {
                        write!(out, " v{}", t.0).unwrap()
                    }
                    out.push(')');
                }
                Op::Extend(sign, t) => {
                    let kind = if *sign { "sign_extend" } else { "zero_extend" };
                    let n = sort.bits().unwrap().0 - self.sort(*t).bits().unwrap().0;
                    write!(out, "((_ {kind} {n}) v{})", t.0).unwrap();
                }
                Op::Trunc(t) => write!(
                    out,
                    "((_ extract {} 0) v{})",
                    sort.bits().unwrap().0 - 1,
                    t.0
                )
                .unwrap(),
            }
            out.push_str(")\n");
        }
        if exists {
            writeln!(out, "(assert v{})", goal.0).unwrap()
        } else {
            writeln!(out, "(assert (not v{}))", goal.0).unwrap()
        }
        (out, inputs)
    }
}
