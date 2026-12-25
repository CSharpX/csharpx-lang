//! Symbolically execute the compiler's raw, non-debug LLVM text. This
//! recognizes the scalar, acyclic subset only. Every instruction, CFG edge,
//! load and phi must be accounted for. Unknown IR fails the check. This is
//! not an LLVM parser and takes only the compiler's own, unoptimized IR.
use super::logic::{Graph, Sort, Term};
use anyhow::{Context, Result, bail, ensure};
use calls::Calls;
use std::collections::{BTreeMap, HashMap, HashSet};

mod calls;

fn word(ty: &str) -> Result<Sort> {
    Ok(match ty {
        "i1" => Sort::Bool,
        "i8" => Sort::Bits(8, false),
        "i32" => Sort::Bits(32, false),
        "i64" => Sort::Bits(64, false),
        _ => bail!("unsupported LLVM type {ty}"),
    })
}

fn width(sort: Sort) -> u32 {
    match sort {
        Sort::Bool => 1,
        Sort::Bits(bits, _) => bits,
    }
}

fn comma(value: &str) -> Result<&str> {
    value.strip_suffix(',').context("expected LLVM comma")
}

fn label(value: &str) -> Result<&str> {
    value.strip_prefix('%').context("expected LLVM label")
}

fn numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
}

// Keep aggregate registers in the same dominance environment as scalars.
// Only extractvalue can consume an overflow pair.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Value {
    Scalar(Term),
    Checked(Term, Term),
}

impl Value {
    fn scalar(self) -> Result<Term> {
        match self {
            Self::Scalar(t) => Ok(t),
            Self::Checked(..) => bail!("expected a scalar LLVM operand"),
        }
    }
}

// An edge carries the values available at the end of its predecessor.
// Only slots (distinct non-escaping entry allocas) may change after definition.
type Values<'a> = BTreeMap<&'a str, Value>;
struct Edge<'a> {
    from: &'a str,
    path: Term,
    values: Values<'a>,
}

// Forward edges arrive in textual order. A backward edge will be left over
// at function end and rejected. After a join only a value defined on every
// edge is directly usable. Phi operands still see their own predecessor.
fn join<'a>(graph: &mut Graph, edges: &[Edge<'a>], values: &mut Values<'a>) -> Result<Term> {
    let [first, tail @ ..] = edges else {
        bail!("missing LLVM predecessor")
    };
    values.clone_from(&first.values);
    let [other] = tail else {
        ensure!(tail.is_empty(), "unsupported LLVM predecessors");
        return Ok(first.path);
    };
    values.retain(|name, _| other.values.contains_key(name));
    for (name, value) in values {
        let alternative = other.values[name];
        if *value != alternative {
            *value = Value::Scalar(graph.ite(first.path, value.scalar()?, alternative.scalar()?));
        }
    }
    Ok(graph.or(first.path, other.path))
}

fn read(graph: &mut Graph, values: &Values, ty: Sort, text: &str) -> Result<Term> {
    if text.starts_with("%arg") || text.starts_with("%v") {
        let value = values
            .get(text)
            .context("invalid or uninitialized LLVM operand")?
            .scalar()?;
        ensure!(
            width(graph.sort(value)) == width(ty),
            "LLVM operand width mismatch"
        );
        return Ok(value);
    }
    let bits = width(ty);
    let n = match text {
        "true" if ty == Sort::Bool => 1,
        "false" if ty == Sort::Bool => 0,
        _ if !text.starts_with('+') => text.parse::<i128>().context("unsupported LLVM operand")?,
        _ => bail!("invalid LLVM integer literal"),
    };
    ensure!(
        (-(1 << (bits - 1))..(1i128 << bits)).contains(&n),
        "invalid LLVM integer literal"
    );
    Ok(graph.lit(ty, n as u64 & (u64::MAX >> (64 - bits))))
}

// llvm.{s,u}{add,sub,mul}.with.overflow returns a wrapped result and
// a flag. The operation itself is total. Whether the flag actually
// triggers the failure path depends on the emitted branch instruction.
fn checked(graph: &mut Graph, values: &Values, expr: &[&str]) -> Result<Value> {
    let ["call", "{", ty, "i1", "}", callee, x, right_ty, y] = expr else {
        bail!("unsupported LLVM call")
    };
    let ty = comma(ty)?;
    let (operation, signature) = callee
        .strip_prefix("@llvm.")
        .and_then(|s| s.split_once(".with.overflow."))
        .context("unsupported LLVM intrinsic")?;
    ensure!(
        matches!(ty, "i32" | "i64")
            && ty == *right_ty
            && signature.split_once('(') == Some((ty, ty)),
        "invalid LLVM overflow signature"
    );
    let op = match operation {
        "sadd" | "uadd" => "bvadd",
        "ssub" | "usub" => "bvsub",
        "smul" | "umul" => "bvmul",
        _ => bail!("unsupported LLVM overflow operation"),
    };
    let ty = word(ty)?;
    let a = read(graph, values, ty, comma(x)?)?;
    let b = read(
        graph,
        values,
        ty,
        y.strip_suffix(')').context("invalid LLVM call")?,
    )?;
    let signed = operation.starts_with('s');
    let wide = Sort::Bits(2 * width(ty), signed);
    let left = graph.cast(a, wide, signed);
    let right = graph.cast(b, wide, signed);
    let exact = graph.app(wide, op, &[left, right]);
    let low = graph.cast(exact, ty, false);
    let back = graph.cast(low, wide, signed);
    let fits = graph.eq(back, exact);
    Ok(Value::Checked(low, graph.not(fits)))
}

fn binary(
    graph: &mut Graph,
    safe: &mut Term,
    path: Term,
    op: &str,
    ty: Sort,
    left: Term,
    right: Term,
) -> Result<Term> {
    let boolean = ty == Sort::Bool;
    let symbol = match op {
        "and" if boolean => "and",
        "or" if boolean => "or",
        "xor" if boolean => "xor",
        _ if boolean => bail!("unsupported LLVM Boolean operation"),
        "and" => "bvand",
        "or" => "bvor",
        "xor" => "bvxor",
        "add" => "bvadd",
        "sub" => "bvsub",
        "mul" => "bvmul",
        "shl" => "bvshl",
        "lshr" => "bvlshr",
        "ashr" => "bvashr",
        "udiv" => "bvudiv",
        "urem" => "bvurem",
        "sdiv" => "bvsdiv",
        "srem" => "bvsrem",
        _ => bail!("unsupported LLVM operation {op}"),
    };
    let valid = match op {
        "shl" | "lshr" | "ashr" => {
            // LLVM shifts do not mask a large count. Reject a missing mask
            // unless it is provably unnecessary on the current path.
            let bound = graph.lit(ty, width(ty) as u64);
            graph.app(Sort::Bool, "bvult", &[right, bound])
        }
        "udiv" | "urem" | "sdiv" | "srem" => {
            // Check the operation itself even if a lowering bug has removed
            // the preceding CSharpX exception path. SMT division is total.
            let zero = graph.lit(ty, 0);
            let nonzero = compare(graph, "ne", ty, right, zero)?;
            if matches!(op, "sdiv" | "srem") {
                let min = graph.lit(ty, 1 << (width(ty) - 1));
                let minus_one = graph.lit(ty, u64::MAX >> (64 - width(ty)));
                let x = compare(graph, "ne", ty, left, min)?;
                let y = compare(graph, "ne", ty, right, minus_one)?;
                let fits = graph.or(x, y);
                graph.and(nonzero, fits)
            } else {
                nonzero
            }
        }
        _ => return Ok(graph.app(ty, symbol, &[left, right])),
    };
    let skip = graph.not(path);
    let check = graph.or(skip, valid);
    *safe = graph.and(*safe, check);
    Ok(graph.app(ty, symbol, &[left, right]))
}

fn compare(graph: &mut Graph, op: &str, ty: Sort, left: Term, right: Term) -> Result<Term> {
    let symbol = match op {
        "eq" | "ne" => "=",
        _ if ty == Sort::Bool => bail!("unsupported LLVM Boolean comparison"),
        "slt" => "bvslt",
        "sle" => "bvsle",
        "sgt" => "bvsgt",
        "sge" => "bvsge",
        "ult" => "bvult",
        "ule" => "bvule",
        "ugt" => "bvugt",
        "uge" => "bvuge",
        _ => bail!("unknown LLVM comparison {op}"),
    };
    let cmp = graph.app(Sort::Bool, symbol, &[left, right]);
    Ok(if op == "ne" { graph.not(cmp) } else { cmp })
}

fn parameters<'a>(
    graph: &Graph,
    header: &'a str,
    name: &str,
    inputs: &[Term],
    ret: Sort,
) -> Result<Values<'a>> {
    let (head, params) = header
        .strip_prefix("define internal ")
        .and_then(|s| {
            s.strip_suffix(") {")
                .or_else(|| s.strip_suffix(") nounwind {"))
        })
        .and_then(|s| s.split_once(name))
        .context("unexpected LLVM function header")?;
    ensure!(
        width(word(head)?) == width(ret),
        "LLVM return type mismatch"
    );
    let mut vals = Values::new();
    ensure!(!params.ends_with(", "), "invalid LLVM argument list");
    let mut params = params.split_terminator(", ");
    for (i, &arg) in inputs.iter().enumerate() {
        let (ty, name) = params
            .next()
            .and_then(|s| s.split_once(' '))
            .context("missing LLVM parameter")?;
        ensure!(
            name == format!("%arg{i}") && width(word(ty)?) == width(graph.sort(arg)),
            "LLVM parameter mismatch"
        );
        vals.insert(name, Value::Scalar(arg));
    }
    ensure!(params.next().is_none(), "extra LLVM parameters");
    Ok(vals)
}

/// Return (defined and returns, return value). The caller must prove the
/// first term as well as equality of the second to the source semantics.
pub(super) fn execute(
    graph: &mut Graph,
    ir: &str,
    id: usize,
    inputs: &[Term],
    ret: Sort,
) -> Result<(Term, Term)> {
    Calls::new(ir)?.call(graph, id, inputs, ret)
}

fn body(
    graph: &mut Graph,
    calls: &mut Calls,
    definition: &str,
    id: usize,
    inputs: &[Term],
    ret: Sort,
) -> Result<(Term, Term)> {
    let name = format!(" @csxx.{id}(");
    let mut lines = definition.lines();
    let header = lines.next().context("missing LLVM header")?;
    let mut vals = parameters(graph, header, &name, inputs, ret)?;
    let mut path = graph.lit(Sort::Bool, 1);
    let mut safe = path;
    let mut result = graph.lit(ret, 0);
    let mut coverage = graph.lit(Sort::Bool, 0);
    let mut current = None;
    let mut incoming = HashMap::<&str, Vec<Edge>>::new();
    let mut seen = HashSet::new();
    let mut slots = HashMap::new();
    let mut registers = HashSet::new();
    let mut edges = vec![];
    let mut allow_phi = false;
    let mut failing = false;
    for (count, line) in lines.enumerate() {
        calls.tick()?;
        ensure!(
            count < 4096 && incoming.len() <= 128 && incoming.values().all(|e| e.len() <= 2),
            "LLVM validation budget exceeded"
        );
        if failing {
            // A fail edge contributes nothing to normal return coverage, so
            // the caller must prove that it cannot be taken.
            ensure!(line == "  unreachable", "invalid LLVM failure path");
            current = None;
            failing = false;
            continue;
        }
        if line == "}" {
            ensure!(
                current.is_none() && !seen.is_empty() && incoming.is_empty(),
                "unterminated block, missing edge or loop in LLVM function"
            );
            return Ok((graph.and(safe, coverage), result));
        }
        if let Some(block) = line.strip_suffix(':') {
            ensure!(
                current.is_none()
                    && seen.insert(block)
                    && block.contains('.')
                    && block
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'.'),
                "invalid LLVM block"
            );
            current = Some(block);
            if seen.len() == 1 {
                ensure!(block == "entry.0", "unexpected LLVM entry block");
            } else {
                edges = incoming.remove(block).context("unreachable LLVM block")?;
                path = join(graph, &edges, &mut vals)?;
                allow_phi = true;
            }
            continue;
        }
        let block = current.context("LLVM instruction outside block")?;
        let items = line.split_ascii_whitespace().collect::<Vec<_>>();
        if !matches!(items.as_slice(), [_, "=", "phi", ..]) {
            allow_phi = false;
        }
        match items.as_slice() {
            ["br", "label", to] => {
                incoming.entry(label(to)?).or_default().push(Edge {
                    from: block,
                    path,
                    values: std::mem::take(&mut vals),
                });
                current = None;
            }
            ["br", "i1", cond, "label", yes, "label", no]
            | ["br", "i1", cond, "label", yes, "label", no, "!prof", _] => {
                let cond = read(graph, &vals, Sort::Bool, comma(cond)?)?;
                let yes = label(comma(yes)?)?;
                let no = label(no.strip_suffix(',').unwrap_or(no))?;
                ensure!(yes != no, "unsupported same-label LLVM branch");
                let neg = graph.not(cond);
                incoming.entry(yes).or_default().push(Edge {
                    from: block,
                    path: graph.and(path, cond),
                    values: vals.clone(),
                });
                incoming.entry(no).or_default().push(Edge {
                    from: block,
                    path: graph.and(path, neg),
                    values: std::mem::take(&mut vals),
                });
                current = None;
            }
            ["ret", ty, what] => {
                ensure!(width(word(ty)?) == width(ret), "LLVM return width mismatch");
                let value = read(graph, &vals, ret, what)?;
                let value = graph.cast(value, ret, false);
                result = graph.ite(path, value, result);
                coverage = graph.or(coverage, path);
                current = None;
            }
            [
                "call",
                "void",
                "@csxx_fail(ptr",
                "getelementptr",
                "(%csxx.text,",
                "ptr",
                text,
                "i32",
                "0,",
                "i32",
                "3))",
            ] if numbered(block, "check.fail.") && numbered(comma(text)?, "@.str.") => {
                failing = true;
            }
            [slot, "=", "alloca", ty] => {
                ensure!(
                    seen.len() == 1
                        && numbered(slot, "%slot")
                        && slots.insert(*slot, word(ty)?).is_none(),
                    "invalid LLVM local"
                );
            }
            ["store", ty, value, "ptr", slot] => {
                let ty = word(ty)?;
                ensure!(slots.get(slot) == Some(&ty), "invalid LLVM store");
                let val = read(graph, &vals, ty, comma(value)?)?;
                vals.insert(slot, Value::Scalar(val));
            }
            [dest, "=", expr @ ..] => {
                ensure!(
                    numbered(dest, "%v") && registers.insert(*dest),
                    "invalid LLVM register"
                );
                let value = match expr {
                    ["call", "{", ..] => {
                        let pair = checked(graph, &vals, expr)?;
                        vals.insert(dest, pair);
                        continue;
                    }
                    ["call", ..] => {
                        let call = line
                            .trim_start()
                            .strip_prefix(*dest)
                            .and_then(|s| s.strip_prefix(" = call "))
                            .context("malformed direct LLVM call")?;
                        // Validate even statically untaken arms. Safety is a
                        // semantic obligation only where this call executes.
                        let (defined, result) = calls.direct(graph, &vals, call)?;
                        let skip = graph.not(path);
                        let valid = graph.or(skip, defined);
                        safe = graph.and(safe, valid);
                        result
                    }
                    ["extractvalue", "{", ty, "i1", "}", name, index] => {
                        let Some(&Value::Checked(low, overflow)) = vals.get(comma(name)?) else {
                            bail!("expected a dominating LLVM overflow pair")
                        };
                        ensure!(
                            word(comma(ty)?)? == graph.sort(low),
                            "wrong LLVM overflow pair type"
                        );
                        match *index {
                            "0" => low,
                            "1" => overflow,
                            _ => bail!("invalid LLVM overflow pair index"),
                        }
                    }
                    ["load", ty, "ptr", slot] => {
                        ensure!(
                            slots.get(slot) == Some(&word(comma(ty)?)?),
                            "invalid LLVM load"
                        );
                        vals.get(slot)
                            .context("uninitialized LLVM load")?
                            .scalar()?
                    }
                    ["phi", ty, "[", a, from_a, "],", "[", b, from_b, "]"] if allow_phi => {
                        let ty = word(ty)?;
                        let x = label(from_a)?;
                        let y = label(from_b)?;
                        ensure!(edges.len() == 2 && x != y, "invalid LLVM phi");
                        let edge = |src| {
                            edges
                                .iter()
                                .find(|e| e.from == src)
                                .context("missing LLVM predecessor")
                        };
                        let x = edge(x)?;
                        let y = edge(y)?;
                        let a = read(graph, &x.values, ty, comma(a)?)?;
                        let b = read(graph, &y.values, ty, comma(b)?)?;
                        graph.ite(x.path, a, b)
                    }
                    ["icmp", op, ty, a, b] => {
                        let ty = word(ty)?;
                        let a = read(graph, &vals, ty, comma(a)?)?;
                        let b = read(graph, &vals, ty, b)?;
                        compare(graph, op, ty, a, b)?
                    }
                    [op, source, value, "to", target] => {
                        let src = word(source)?;
                        let dst = word(target)?;
                        ensure!(
                            src != Sort::Bool
                                && dst != Sort::Bool
                                && match *op {
                                    "trunc" => width(src) > width(dst),
                                    "sext" | "zext" => width(src) < width(dst),
                                    _ => false,
                                },
                            "unsupported LLVM conversion"
                        );
                        let val = read(graph, &vals, src, value)?;
                        graph.cast(val, dst, *op == "sext")
                    }
                    [op, ty, a, b] => {
                        let ty = word(ty)?;
                        let a = read(graph, &vals, ty, comma(a)?)?;
                        let b = read(graph, &vals, ty, b)?;
                        binary(graph, &mut safe, path, op, ty, a, b)?
                    }
                    _ => bail!("unsupported LLVM instruction {line}"),
                };
                vals.insert(dest, Value::Scalar(value));
            }
            _ => bail!("unsupported LLVM instruction {line}"),
        }
    }
    bail!("unterminated LLVM function")
}

#[cfg(test)]
mod tests;
