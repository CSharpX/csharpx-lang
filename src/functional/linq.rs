//! Lower supported extension calls to closed System.Linq.Enumerable methods.
//! Inputs are evaluated once. Iterator state and delegates live on the GC heap.
use super::*;

fn sequence(item: &Type) -> Type {
    named(stdlib::SEQUENCE, vec![item.clone()])
}

pub(super) fn source(at: &Loc, value: Expr, ty: &Type, item: &Type) -> Result<Expr> {
    if matches!(parts(ty), Some((stdlib::SEQUENCE | stdlib::GROUPING, _))) {
        return Ok(value);
    }
    let adapter = if matches!(plain(ty), Type::Array(_)) {
        "FromArray"
    } else if matches!(parts(ty), Some((stdlib::LIST, _))) {
        "FromList"
    } else {
        bail!("{at}: error CSXX2026: expected a vector, List<T> or IEnumerable<T> source")
    };
    Ok(call(at, adapter, vec![item.clone()], vec![value]))
}

pub(super) fn extension(ty: &Type, method: &str) -> bool {
    if matches!(parts(ty), Some((stdlib::LIST, _))) && matches!(method, "ToArray" | "Contains") {
        return false;
    }
    matches!(
        method,
        "Where"
            | "Select"
            | "SelectMany"
            | "GroupBy"
            | "ToDictionary"
            | "AsEnumerable"
            | "Any"
            | "All"
            | "Count"
            | "Sum"
            | "Average"
            | "Min"
            | "Max"
            | "Take"
            | "Skip"
            | "Concat"
            | "Distinct"
            | "Reverse"
            | "Contains"
            | "ToArray"
            | "ToList"
            | "First"
            | "Last"
            | "Single"
            | "FirstOrDefault"
            | "LastOrDefault"
            | "SingleOrDefault"
            | "OrderBy"
            | "OrderByDescending"
            | "Aggregate"
    )
}

fn call(at: &Loc, method: &str, params: Vec<Type>, args: Vec<Expr>) -> Expr {
    let method = format!("{}.{method}", stdlib::LINQ);
    let kind = if params.is_empty() {
        E::Call(method, args)
    } else {
        E::GenericCall(method, params, args)
    };
    let mut value = expr(at, kind);
    value.qualifier = Some(Qualifier::Type(stdlib::LINQ.into()));
    value
}

impl Context<'_> {
    fn comparator(&mut self, at: &Loc, ty: &Type) -> Result<Expr> {
        let a = || name(at, "#a");
        let b = || name(at, "#b");
        let n = |i: &str| expr(at, E::Integer(i.into()));
        let body = match plain(ty) {
            Type::String => expr(at, E::Call("string.CompareOrdinal".into(), vec![a(), b()])),
            Type::Int | Type::Long | Type::Float | Type::Double | Type::Enum(_) => {
                let test = |op: &str| {
                    Box::new(expr(at, E::Binary(op.into(), Box::new(a()), Box::new(b()))))
                };
                let negative = expr(at, E::Unary("-".into(), Box::new(n("1"))));
                let high = expr(at, E::Choice(test(">"), Box::new(n("1")), Box::new(n("0"))));
                expr(at, E::Choice(test("<"), Box::new(negative), Box::new(high)))
            }
            _ => bail!(
                "{at}: error CSXX2026: expected a numeric, enum or string ordering key, found '{ty}'"
            ),
        };
        let lambda = Lambda {
            params: ["#a", "#b"]
                .map(|id| (at.clone(), Some(ty.clone()), id.into()))
                .to_vec(),
            body: Stmt {
                loc: at.clone(),
                kind: S::Return(Some(body)),
            },
            expression: true,
            is_static: true,
        };
        let mut out = expr(at, E::Null);
        self.lambda(
            &mut out,
            lambda,
            Some(&named("System.Comparison#1", vec![ty.clone()])),
            None,
        )?;
        Ok(out)
    }

    pub(super) fn static_query(
        &mut self,
        at: &Loc,
        method: &str,
        args: &mut Vec<Expr>,
        explicit: &[Type],
    ) -> Result<Option<(Expr, Type)>> {
        if method == "Empty"
            && args.is_empty()
            && let [item] = explicit
        {
            return Ok(Some((
                call(at, "Empty", explicit.to_vec(), vec![]),
                sequence(item),
            )));
        }
        if method == "Range" || method == "Repeat" {
            ensure!(
                args.len() == 2,
                "{at}: error CSXX2026: {method} needs two arguments"
            );
            ensure!(
                explicit.len() <= 1,
                "{at}: error CSXX2026: {method} takes at most one type argument"
            );
            let actual = self.expr(&mut args[0], explicit.first())?;
            self.expr(&mut args[1], Some(&Type::Int))?;
            let (params, item) = if method == "Range" {
                ensure!(
                    explicit.is_empty(),
                    "{at}: error CSXX2026: Range is not generic"
                );
                (vec![], Type::Int)
            } else {
                let ty = explicit.first().cloned().or(actual).ok_or_else(|| {
                    anyhow!("{at}: error CSXX2026: cannot infer repeated element type")
                })?;
                (vec![ty.clone()], ty)
            };
            return Ok(Some((
                call(at, method, params, std::mem::take(args)),
                sequence(&item),
            )));
        }
        if !extension(&sequence(&Type::Int), method) || args.is_empty() {
            return Ok(None);
        }
        let mut receiver = args.remove(0);
        let ty = self
            .expr(&mut receiver, None)?
            .ok_or_else(|| anyhow!("{at}: error CSXX2026: cannot infer query source"))?;
        let result = self.query_call(at, receiver, &ty, explicit, method, std::mem::take(args))?;
        Ok(Some(result))
    }

    fn selector_type(
        &mut self,
        selector: &mut Expr,
        item: &Type,
        expected: Option<&Type>,
        method: &str,
    ) -> Result<Type> {
        let hint = delegate(vec![item.clone()], expected.cloned().unwrap_or(Type::Null));
        let actual = self.expr(selector, Some(&hint))?;
        if matches!(actual, Some(Type::Null))
            && let Some(ty) = expected
        {
            return Ok(ty.clone());
        }
        let result = actual
            .as_ref()
            .and_then(|ty| self.catalog.signature(ty))
            .map(|sig| sig.1)
            .filter(|out| !matches!(out, Type::Null | Type::Void))
            .ok_or_else(|| {
                anyhow!(
                    "{}: error CSXX2026: cannot infer {method} result. Use a typed Func delegate",
                    selector.loc
                )
            })?;
        ensure!(
            expected.is_none_or(|ty| plain(ty) == plain(&result)),
            "{}: error CSXX2026: incompatible {method} selector result '{result}'",
            selector.loc
        );
        Ok(result)
    }

    pub(super) fn query_call(
        &mut self,
        at: &Loc,
        receiver: Expr,
        ty: &Type,
        explicit: &[Type],
        method: &str,
        mut args: Vec<Expr>,
    ) -> Result<(Expr, Type)> {
        let mut item = element(ty)
            .ok_or_else(|| anyhow!("{at}: error CSXX2026: expected an enumerable source"))?;
        if let Some(first) = explicit.first() {
            let arity = match method {
                "OrderBy" | "OrderByDescending" | "Select" | "SelectMany" => 2,
                "ToDictionary" | "GroupBy" => args.len() + 1,
                "Aggregate" if args.len() == 2 => 2,
                "Sum" | "Average" if args.is_empty() => 0,
                "Min" | "Max" if args.len() == 1 && explicit.len() == 2 => 2,
                _ => 1,
            };
            ensure!(
                explicit.len() == arity,
                "{at}: error CSXX2026: {method} expects {arity} type arguments for this overload"
            );
            ensure!(
                plain(first) == plain(&item),
                "{at}: error CSXX2026: {method} expects a source of '{first}', found '{item}'"
            );
        }
        let mut input = source(at, receiver, ty, &item)?;
        if method == "SelectMany" {
            let [selector] = args.as_mut_slice() else {
                bail!(
                    "{at}: error CSXX2026: SelectMany supports one collection selector without an index or result selector"
                );
            };
            let result = self.selector_type(selector, &item, None, method)?;
            let (slot, inner) = match plain(&result) {
                Type::Array(inner) => (1, inner.as_ref()),
                Type::Generic(name, params) if params.len() == 1 && name == stdlib::LIST => {
                    (2, &params[0])
                }
                Type::Generic(name, params) if params.len() == 1 && name == stdlib::SEQUENCE => {
                    (3, &params[0])
                }
                _ => bail!(
                    "{at}: error CSXX2026: SelectMany selector must return a vector, List<T> or IEnumerable<T>, found '{result}'"
                ),
            };
            ensure!(
                explicit.get(1).is_none_or(|ty| plain(ty) == plain(inner)),
                "{at}: error CSXX2026: SelectMany element type '{inner}' does not match the requested result type"
            );
            let mut values = vec![
                input,
                expr(at, E::Null),
                expr(at, E::Null),
                expr(at, E::Null),
            ];
            values[slot] = args.remove(0);
            return Ok((
                call(at, method, vec![item, inner.clone()], values),
                sequence(inner),
            ));
        }
        if matches!(method, "ToDictionary" | "GroupBy") {
            ensure!(
                matches!(args.len(), 1 | 2),
                "{at}: error CSXX2026: {method} expects a key selector and an optional value selector"
            );
            let key = self.selector_type(&mut args[0], &item, explicit.get(1), method)?;
            let mut params = vec![item.clone(), key.clone()];
            let value = if let Some(selector) = args.get_mut(1) {
                let ty = self.selector_type(selector, &item, explicit.get(2), method)?;
                params.push(ty.clone());
                ty
            } else {
                if method == "GroupBy" {
                    let identity = Lambda {
                        params: vec![(at.clone(), Some(item.clone()), "#value".into())],
                        body: Stmt {
                            loc: at.clone(),
                            kind: S::Return(Some(name(at, "#value"))),
                        },
                        expression: true,
                        is_static: true,
                    };
                    let mut lambda = expr(at, E::Null);
                    self.lambda(&mut lambda, identity, None, None)?;
                    args.push(lambda);
                    params.push(item.clone());
                }
                item
            };
            let mut values = vec![input];
            values.extend(args);
            let ty = if method == "GroupBy" {
                sequence(&named(stdlib::GROUPING, vec![key, value]))
            } else {
                named(stdlib::DICTIONARY, vec![key, value])
            };
            return Ok((call(at, method, params, values), ty));
        }
        let predicate = matches!(
            method,
            "Any"
                | "Count"
                | "First"
                | "FirstOrDefault"
                | "Last"
                | "LastOrDefault"
                | "Single"
                | "SingleOrDefault"
        );
        let scalar = matches!(method, "Sum" | "Average" | "Min" | "Max");
        let order = matches!(method, "OrderBy" | "OrderByDescending");
        if method == "Where" || method == "All" || (predicate && !args.is_empty()) {
            ensure!(
                args.len() == 1,
                "{at}: error CSXX2026: {method} needs one predicate"
            );
            let mut filter = args.remove(0);
            self.expr(&mut filter, Some(&delegate(vec![item.clone()], Type::Bool)))?;
            if method == "All" {
                return Ok((call(at, "All", vec![item], vec![input, filter]), Type::Bool));
            }
            input = call(at, "Where", vec![item.clone()], vec![input, filter]);
            if method == "Where" {
                return Ok((input, sequence(&item)));
            }
        }
        if method == "Select" || order || (scalar && !args.is_empty()) {
            ensure!(
                args.len() == 1,
                "{at}: error CSXX2026: {method} needs one selector"
            );
            let mut selector = args.remove(0);
            let out = self.selector_type(&mut selector, &item, explicit.get(1), method)?;
            if order {
                let cmp = self.comparator(at, &out)?;
                let desc = expr(at, E::Bool(method == "OrderByDescending"));
                let op = call(
                    at,
                    "SortBy",
                    vec![item.clone(), out],
                    vec![input, selector, cmp, desc],
                );
                return Ok((op, sequence(&item)));
            }
            input = call(at, "Select", vec![item, out.clone()], vec![input, selector]);
            item = out;
            if method == "Select" {
                return Ok((input, sequence(&item)));
            }
        }
        let mut params = vec![item.clone()];
        let mut op = method;
        let mut values = vec![input];
        let result = match (method, args.as_mut_slice()) {
            ("Count", []) => Type::Int,
            ("Any", []) => Type::Bool,
            (
                "First" | "FirstOrDefault" | "Last" | "LastOrDefault" | "Single"
                | "SingleOrDefault",
                [],
            ) => item,
            ("AsEnumerable" | "Distinct" | "Reverse", []) => sequence(&item),
            ("ToArray", []) => Type::Array(Box::new(item)),
            ("ToList", []) => named(stdlib::LIST, vec![item]),
            ("Skip" | "Take", [n]) => {
                self.expr(n, Some(&Type::Int))?;
                sequence(&item)
            }
            ("Concat", [other]) => {
                self.expr(other, Some(&sequence(&item)))?;
                sequence(&item)
            }
            ("Contains", [value]) => {
                self.expr(value, Some(&item))?;
                Type::Bool
            }
            ("Aggregate", [reduce]) => {
                op = "Reduce";
                self.expr(
                    reduce,
                    Some(&delegate(vec![item.clone(), item.clone()], item.clone())),
                )?;
                item
            }
            ("Aggregate", [seed, reduce]) => {
                let actual = self.expr(seed, explicit.get(1))?;
                let acc = explicit.get(1).cloned().or(actual).ok_or_else(|| {
                    anyhow!("{at}: error CSXX2026: cannot infer accumulator type")
                })?;
                params.push(acc.clone());
                self.expr(
                    reduce,
                    Some(&delegate(vec![acc.clone(), item], acc.clone())),
                )?;
                acc
            }
            ("Sum" | "Average", []) => {
                ensure!(
                    matches!(item, Type::Int | Type::Long | Type::Float | Type::Double),
                    "{at}: error CSXX2026: expected a numeric sequence"
                );
                params.clear();
                if op == "Average" && item != Type::Float {
                    Type::Double
                } else {
                    item
                }
            }
            ("Min" | "Max", []) => {
                if plain(&item) == &Type::String {
                    params.clear();
                    op = "ExtremeText";
                } else {
                    op = "Extreme";
                }
                values.push(self.comparator(at, &item)?);
                values.push(expr(at, E::Bool(method == "Max")));
                item
            }
            _ => bail!("{at}: error CSXX2026: unsupported {method} overload"),
        };
        values.extend(args);
        Ok((call(at, op, params, values), result))
    }
}
