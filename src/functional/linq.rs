//! Lower supported extension calls to closed System.Linq.Enumerable methods.
//! Inputs are evaluated once. Iterator state and delegates live on the GC heap.
use super::*;

fn sequence(item: &Type) -> Type {
    named(stdlib::SEQUENCE, vec![item.clone()])
}

pub(super) fn source(at: &Loc, mut value: Expr, ty: &Type, item: &Type) -> Result<Expr> {
    if matches!(
        parts(ty),
        Some((
            stdlib::SEQUENCE
                | stdlib::GROUPING
                | stdlib::ORDERED
                | stdlib::LOOKUP
                | stdlib::ILIST
                | stdlib::ICOLLECTION
                | stdlib::READONLY_LIST
                | stdlib::READONLY_COLLECTION,
            _
        ))
    ) {
        return Ok(value);
    }
    let adapter = if matches!(plain(ty), Type::Array(_)) {
        "FromArray"
    } else if matches!(parts(ty), Some((stdlib::LIST, _))) {
        "FromList"
    } else if matches!(parts(ty), Some((stdlib::HASH_SET, _))) {
        "FromSet"
    } else if matches!(parts(ty), Some((stdlib::GENERIC_QUEUE, _))) {
        "FromQueue"
    } else if matches!(parts(ty), Some((stdlib::STACK, _))) {
        "FromStack"
    } else {
        bail!(
            "{at}: error CSXX2026: expected a vector, List<T>, HashSet<T> or IEnumerable<T> source"
        )
    };
    // An argument name belongs to the outer call, never to the synthetic
    // FromList/FromArray/etc. method used to adapt its value.
    let label = value.label.take();
    let mut adapted = call(at, adapter, vec![item.clone()], vec![value]);
    adapted.label = label;
    Ok(adapted)
}

pub(crate) fn is_linq_method(method: &str) -> bool {
    matches!(
        method,
        "Where"
            | "TakeWhile"
            | "SkipWhile"
            | "Select"
            | "SelectMany"
            | "GroupBy"
            | "Join"
            | "LeftJoin"
            | "RightJoin"
            | "GroupJoin"
            | "ToDictionary"
            | "ToLookup"
            | "CountBy"
            | "AggregateBy"
            | "Chunk"
            | "AsEnumerable"
            | "Any"
            | "All"
            | "Count"
            | "LongCount"
            | "Zip"
            | "DefaultIfEmpty"
            | "ElementAt"
            | "ElementAtOrDefault"
            | "SequenceEqual"
            | "Order"
            | "OrderDescending"
            | "MinBy"
            | "MaxBy"
            | "Append"
            | "Prepend"
            | "TakeLast"
            | "SkipLast"
            | "Sum"
            | "Average"
            | "Min"
            | "Max"
            | "Take"
            | "Skip"
            | "Concat"
            | "Distinct"
            | "DistinctBy"
            | "Except"
            | "ExceptBy"
            | "Intersect"
            | "IntersectBy"
            | "Union"
            | "UnionBy"
            | "ThenBy"
            | "ThenByDescending"
            | "Reverse"
            | "Contains"
            | "ToArray"
            | "ToList"
            | "ToHashSet"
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

pub(super) fn extension(ty: &Type, method: &str) -> bool {
    if matches!(parts(ty), Some((stdlib::IMMUTABLE_ARRAY, _))) && method == "ToArray" {
        return false;
    }
    if matches!(parts(ty), Some((stdlib::LOOKUP, _))) && method == "Contains" {
        return false;
    }
    if matches!(
        parts(ty),
        Some((
            stdlib::LIST | stdlib::HASH_SET | stdlib::GENERIC_QUEUE | stdlib::STACK,
            _
        ))
    ) && matches!(method, "ToArray" | "Contains")
    {
        return false;
    }
    is_linq_method(method)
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
        let test =
            |op: &str, left, right| expr(at, E::Binary(op.into(), Box::new(left), Box::new(right)));
        let choose = |condition, yes, no| {
            expr(
                at,
                E::Choice(Box::new(condition), Box::new(yes), Box::new(no)),
            )
        };
        let negative = || expr(at, E::Unary("-".into(), Box::new(n("1"))));
        let body = match plain(ty) {
            Type::String => expr(at, E::Call("string.CompareOrdinal".into(), vec![a(), b()])),
            Type::Bool => choose(
                a(),
                choose(b(), n("0"), n("1")),
                choose(b(), negative(), n("0")),
            ),
            Type::Char
            | Type::SByte
            | Type::Byte
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::Float
            | Type::Double
            | Type::Decimal
            | Type::Enum(_) => {
                let high = choose(test(">", a(), b()), n("1"), n("0"));
                let numeric = choose(test("<", a(), b()), negative(), high);
                // Order all NaNs before any number. A pair of NaNs ties.
                if matches!(plain(ty), Type::Float | Type::Double) {
                    let nan_b = || test("!=", b(), b());
                    choose(
                        test("!=", a(), a()),
                        choose(nan_b(), n("0"), negative()),
                        choose(nan_b(), n("1"), numeric),
                    )
                } else {
                    numeric
                }
            }
            Type::Struct(name)
                if matches!(
                    name.as_str(),
                    stdlib::TIME_SPAN | stdlib::DATE_TIME | stdlib::DATE_TIME_OFFSET | stdlib::GUID
                ) =>
            {
                expr(at, E::Invoke(Box::new(a()), "CompareTo".into(), vec![b()]))
            }
            _ => bail!(
                "{at}: error CSXX2026: expected a numeric, bool, enum or string ordering key, found '{ty}'"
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
            false,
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
            let first_name = if method == "Range" {
                "start"
            } else {
                "element"
            };
            let second_is_first = matches!(
                (args[0].label.as_deref(), args[1].label.as_deref()),
                (Some("count"), Some(n)) if n == first_name || (method == "Repeat" && n == "value")
            );
            let first_idx = if second_is_first { 1 } else { 0 };
            if method == "Repeat" && args[first_idx].label.as_deref() == Some("element") {
                args[first_idx].label = Some("value".into());
            }
            let l0 = args[0].label.take();
            let l1 = args[1].label.take();
            let actual = if first_idx == 0 {
                let a = self.expr(&mut args[0], explicit.first())?;
                self.expr(&mut args[1], Some(&Type::Int))?;
                a
            } else {
                self.expr(&mut args[0], Some(&Type::Int))?;
                self.expr(&mut args[1], explicit.first())?
            };
            args[0].label = l0;
            args[1].label = l1;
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
        self.result_type(selector, vec![item.clone()], expected, method)
    }

    fn result_type(
        &mut self,
        selector: &mut Expr,
        inputs: Vec<Type>,
        expected: Option<&Type>,
        method: &str,
    ) -> Result<Type> {
        let hint = delegate(inputs, expected.cloned().unwrap_or(Type::Null));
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

    fn arity(&self, selector: &Expr) -> Option<usize> {
        match &selector.kind {
            E::Lambda(lambda) => Some(lambda.params.len()),
            E::Group(inner) => self.arity(inner),
            E::Cast(ty, _) | E::As(_, ty) => self.catalog.signature(ty).map(|s| s.0.len()),
            E::Name(id) if self.vars.contains_key(id) => {
                let ty = self.vars.get(id)?.ty.as_ref()?;
                self.catalog.signature(ty).map(|s| s.0.len())
            }
            E::Name(id) => self.method_arity(&Type::Struct(self.owner.into()), id),
            E::Member(base, id) => {
                let ty = match &base.kind {
                    E::Name(owner) => self
                        .vars
                        .get(owner)
                        .and_then(|v| v.ty.clone())
                        .unwrap_or_else(|| Type::Struct(owner.clone())),
                    E::TypeName(ty) | E::NewInstance(ty, ..) => ty.clone(),
                    _ => return None,
                };
                self.method_arity(&ty, id)
            }
            _ => None,
        }
    }

    fn method_arity(&self, owner: &Type, name: &str) -> Option<usize> {
        if let Some(field) = self.catalog.field(owner, name) {
            return self.catalog.signature(&field).map(|s| s.0.len());
        }
        let methods = self.catalog.methods(owner, name);
        let count = methods.first()?.params.len();
        if methods.iter().all(|m| m.params.len() == count) {
            Some(count)
        } else {
            None
        }
    }

    fn identity(&mut self, at: &Loc, item: &Type, outer: Option<&Type>) -> Result<Expr> {
        let mut params = vec![];
        if let Some(t) = outer {
            params.push((at.clone(), Some(t.clone()), "#outer".into()));
        }
        params.push((at.clone(), Some(item.clone()), "#value".into()));
        let identity = Lambda {
            params,
            body: Stmt {
                loc: at.clone(),
                kind: S::Return(Some(name(at, "#value"))),
            },
            expression: true,
            is_static: true,
        };
        let mut lambda = expr(at, E::Null);
        self.lambda(&mut lambda, identity, None, None, false)?;
        Ok(lambda)
    }

    fn query_pair(
        &mut self,
        at: &Loc,
        input: Expr,
        item: Type,
        explicit: &[Type],
        method: &str,
        mut args: Vec<Expr>,
    ) -> Result<(Expr, Type)> {
        let zipped = method == "Zip";
        if zipped {
            ensure!(
                args.len() == 2,
                "{at}: error CSXX2026: Zip expects another sequence and a result selector"
            );
        } else {
            ensure!(
                args.len() == 4,
                "{at}: error CSXX2026: {method} expects an inner sequence, two keys and a result selector"
            );
        }
        let right = &mut args[0];
        let actual = self
            .expr(right, None)?
            .ok_or_else(|| anyhow!("{at}: error CSXX2026: cannot infer {method} inner sequence"))?;
        let inner = self
            .catalog
            .sequence_element(&actual)
            .ok_or_else(|| anyhow!("{at}: error CSXX2026: {method} expects an inner sequence"))?;
        ensure!(
            explicit.get(1).is_none_or(|ty| plain(ty) == plain(&inner)),
            "{at}: error CSXX2026: incompatible {method} inner type '{inner}'"
        );
        if element(&actual).is_some() {
            *right = source(at, right.clone(), &actual, &inner)?;
        }
        let mut params = vec![item.clone(), inner.clone()];
        if !zipped {
            let key = self.selector_type(&mut args[1], &item, explicit.get(2), method)?;
            self.selector_type(&mut args[2], &inner, Some(&key), method)?;
            params.push(key);
        }
        let second = if method == "GroupJoin" {
            sequence(&inner)
        } else {
            inner
        };
        let out = self.result_type(
            args.last_mut().unwrap(),
            vec![item, second],
            explicit.get(params.len()),
            method,
        )?;
        params.push(out.clone());
        let mut values = vec![input];
        values.extend(args);
        Ok((call(at, method, params, values), sequence(&out)))
    }

    fn query_set(
        &mut self,
        at: &Loc,
        input: Expr,
        item: Type,
        explicit: &[Type],
        method: &str,
        mut args: Vec<Expr>,
    ) -> Result<(Expr, Type)> {
        let by_key = method.ends_with("By");
        let binary = !method.starts_with("Distinct");
        ensure!(
            args.len() == usize::from(by_key) + usize::from(binary),
            "{at}: error CSXX2026: unsupported {method} overload"
        );
        let (selector, key) = if by_key {
            let mut selector = args.pop().unwrap();
            let key = self.selector_type(&mut selector, &item, explicit.get(1), method)?;
            (selector, key)
        } else {
            (self.identity(at, &item, None)?, item.clone())
        };
        let mut values = vec![input];
        let mut operation = "DistinctBy";
        if let Some(mut other) = args.pop() {
            if method.starts_with("Union") {
                self.expr(&mut other, Some(&sequence(&item)))?;
                values.push(other);
                values = vec![call(at, "Concat", vec![item.clone()], values)];
            } else {
                self.expr(&mut other, Some(&sequence(&key)))?;
                operation = "SetBy";
                values.push(other);
            }
        }
        values.push(selector);
        if operation == "SetBy" {
            values.push(expr(at, E::Bool(method.starts_with("Intersect"))));
        }
        Ok((
            call(at, operation, vec![item.clone(), key], values),
            sequence(&item),
        ))
    }

    fn query_flatten(
        &mut self,
        at: &Loc,
        input: Expr,
        item: Type,
        explicit: &[Type],
        method: &str,
        mut args: Vec<Expr>,
    ) -> Result<(Expr, Type)> {
        ensure!(
            matches!(args.len(), 1 | 2),
            "{at}: error CSXX2026: SelectMany expects a collection selector and an optional result selector"
        );
        let mut selector = args.remove(0);
        let indexed = self.arity(&selector) == Some(2);
        let mut inputs = vec![item.clone()];
        if indexed {
            inputs.push(Type::Int);
        }
        let result = self.result_type(&mut selector, inputs, None, method)?;
        let (slot, inner) = match plain(&result) {
            Type::Array(inner) => (1, inner.as_ref()),
            Type::Generic(name, params) if params.len() == 1 && name == stdlib::LIST => {
                (2, &params[0])
            }
            Type::Generic(name, params)
                if params.len() == 1
                    && (matches!(name.as_str(), stdlib::SEQUENCE | stdlib::ORDERED)
                        || stdlib::list_interface(name)) =>
            {
                (3, &params[0])
            }
            Type::Generic(name, params) if params.len() == 2 && name == stdlib::GROUPING => {
                (3, &params[1])
            }
            _ => bail!(
                "{at}: error CSXX2026: SelectMany selector must return a vector, List<T> or IEnumerable<T>, found '{result}'"
            ),
        };
        ensure!(
            explicit.get(1).is_none_or(|ty| plain(ty) == plain(inner)),
            "{at}: error CSXX2026: SelectMany element type '{inner}' does not match the requested result type"
        );
        let mut values = vec![expr(at, E::Null); 7];
        values[0] = input;
        values[slot + if indexed { 3 } else { 0 }] = selector;
        let result = if let Some(mut project) = args.pop() {
            let out = self.result_type(
                &mut project,
                vec![item.clone(), inner.clone()],
                explicit.get(2),
                method,
            )?;
            values.push(project);
            out
        } else {
            values.push(self.identity(at, inner, Some(&item))?);
            inner.clone()
        };
        Ok((
            call(
                at,
                method,
                vec![item, inner.clone(), result.clone()],
                values,
            ),
            sequence(&result),
        ))
    }

    fn query_group(
        &mut self,
        at: &Loc,
        input: Expr,
        item: Type,
        explicit: &[Type],
        method: &str,
        mut args: Vec<Expr>,
    ) -> Result<(Expr, Type)> {
        let project = if method == "GroupBy"
            && (args.len() == 3 || (args.len() == 2 && self.arity(&args[1]) == Some(2)))
        {
            args.pop()
        } else {
            None
        };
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
            if matches!(method, "GroupBy" | "ToLookup") {
                args.push(self.identity(at, &item, None)?);
                params.push(item.clone());
            }
            item
        };
        let mut values = vec![input];
        values.extend(args);
        if let Some(mut selector) = project {
            let out = self.result_type(
                &mut selector,
                vec![key, sequence(&value)],
                explicit.last(),
                method,
            )?;
            values.push(selector);
            params.push(out.clone());
            return Ok((call(at, "GroupResults", params, values), sequence(&out)));
        }
        let ty = if method == "GroupBy" {
            sequence(&named(stdlib::GROUPING, vec![key, value]))
        } else if method == "ToLookup" {
            named(stdlib::LOOKUP, vec![key, value])
        } else {
            named(stdlib::DICTIONARY, vec![key, value])
        };
        Ok((call(at, method, params, values), ty))
    }

    fn query_fold_by(
        &mut self,
        at: &Loc,
        input: Expr,
        item: Type,
        explicit: &[Type],
        method: &str,
        mut args: Vec<Expr>,
    ) -> Result<(Expr, Type)> {
        if method == "CountBy" {
            ensure!(
                args.len() == 1,
                "{at}: error CSXX2026: CountBy expects a key selector"
            );
            // CountBy is AggregateBy with a checked increment for every row.
            let increment = call(at, "NextCount", vec![], vec![name(at, "#count")]);
            let step = Lambda {
                params: vec![
                    (at.clone(), None, "#count".into()),
                    (at.clone(), None, "#ignored".into()),
                ],
                body: Stmt {
                    loc: at.clone(),
                    kind: S::Return(Some(increment)),
                },
                expression: true,
                is_static: true,
            };
            args.push(expr(at, E::Integer("0".into())));
            args.push(expr(at, E::Lambda(Box::new(step))));
        }
        let [selector, seed, reduce] = args.as_mut_slice() else {
            bail!(
                "{at}: error CSXX2026: AggregateBy expects a key selector, seed or seed selector, and accumulator"
            );
        };
        let key = self.selector_type(selector, &item, explicit.get(1), method)?;
        let (op, acc) = if self.arity(seed) == Some(1) {
            (
                "FoldByKey",
                self.selector_type(seed, &key, explicit.get(2), method)?,
            )
        } else {
            let actual = self.expr(seed, explicit.get(2))?;
            let ty = explicit
                .get(2)
                .cloned()
                .or(actual)
                .filter(|t| !matches!(t, Type::Null | Type::Void))
                .ok_or_else(|| {
                    anyhow!("{at}: error CSXX2026: cannot infer {method} accumulator type")
                })?;
            ("FoldBy", ty)
        };
        self.expr(
            reduce,
            Some(&delegate(vec![acc.clone(), item.clone()], acc.clone())),
        )?;
        let result = sequence(&named(stdlib::PAIR, vec![key.clone(), acc.clone()]));
        let mut values = vec![input];
        values.extend(args);
        Ok((call(at, op, vec![item, key, acc], values), result))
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
        let mut item = self
            .catalog
            .sequence_element(ty)
            .ok_or_else(|| anyhow!("{at}: error CSXX2026: expected an enumerable source"))?;
        if let Some(first) = explicit.first() {
            let arity = match method {
                "OrderBy" | "OrderByDescending" | "ThenBy" | "ThenByDescending" | "DistinctBy"
                | "ExceptBy" | "IntersectBy" | "UnionBy" | "Select" | "MinBy" | "MaxBy" => 2,
                "SelectMany" | "ToDictionary" | "ToLookup" | "GroupBy" => args.len() + 1,
                "Join" | "LeftJoin" | "RightJoin" | "GroupJoin" => 4,
                "CountBy" => 2,
                "Zip" | "AggregateBy" => 3,
                "Aggregate" if matches!(args.len(), 2 | 3) => args.len(),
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
        // Custom classes already implement the projected IEnumerable<T>.
        // Let the binder convert it directly, with no array/list wrapper.
        let mut input = if element(ty).is_some() {
            source(at, receiver, ty, &item)?
        } else {
            receiver
        };
        if matches!(
            method,
            "Join" | "LeftJoin" | "RightJoin" | "GroupJoin" | "Zip"
        ) {
            return self.query_pair(at, input, item, explicit, method, args);
        }
        if matches!(
            method,
            "Distinct"
                | "DistinctBy"
                | "Union"
                | "UnionBy"
                | "Intersect"
                | "IntersectBy"
                | "Except"
                | "ExceptBy"
        ) {
            return self.query_set(at, input, item, explicit, method, args);
        }
        if method == "SelectMany" {
            return self.query_flatten(at, input, item, explicit, method, args);
        }
        if matches!(method, "CountBy" | "AggregateBy") {
            return self.query_fold_by(at, input, item, explicit, method, args);
        }
        if matches!(method, "ToDictionary" | "ToLookup" | "GroupBy") {
            return self.query_group(at, input, item, explicit, method, args);
        }
        if matches!(method, "Order" | "OrderDescending") {
            ensure!(
                args.is_empty(),
                "{at}: error CSXX2026: unsupported {method} overload"
            );
            let selector = self.identity(at, &item, None)?;
            let cmp = self.comparator(at, &item)?;
            let desc = expr(at, E::Bool(method == "OrderDescending"));
            return Ok((
                call(
                    at,
                    "SortBy",
                    vec![item.clone(), item.clone()],
                    vec![input, selector, cmp, desc],
                ),
                named(stdlib::ORDERED, vec![item]),
            ));
        }
        if matches!(method, "MinBy" | "MaxBy") {
            ensure!(
                args.len() == 1,
                "{at}: error CSXX2026: {method} expects one key selector"
            );
            let mut selector = args.remove(0);
            let key = self.selector_type(&mut selector, &item, explicit.get(1), method)?;
            let cmp = self.comparator(at, &key)?;
            let max = expr(at, E::Bool(method == "MaxBy"));
            return Ok((
                call(
                    at,
                    "ExtremeBy",
                    vec![item.clone(), key],
                    vec![input, selector, cmp, max],
                ),
                item,
            ));
        }
        let mut fallback = None;
        if matches!(
            method,
            "FirstOrDefault" | "LastOrDefault" | "SingleOrDefault"
        ) {
            if args.len() == 2 || (args.len() == 1 && self.arity(&args[0]).is_none()) {
                let mut value = args.pop().unwrap();
                self.expr(&mut value, Some(&item))?;
                fallback = Some(value);
            } else {
                fallback = Some(expr(at, E::Default(Some(item.clone()))));
            }
        }
        let predicate = matches!(
            method,
            "Any"
                | "Count"
                | "LongCount"
                | "First"
                | "FirstOrDefault"
                | "Last"
                | "LastOrDefault"
                | "Single"
                | "SingleOrDefault"
        );
        let scalar = matches!(method, "Sum" | "Average" | "Min" | "Max");
        let secondary = matches!(method, "ThenBy" | "ThenByDescending");
        let order = secondary || matches!(method, "OrderBy" | "OrderByDescending");
        ensure!(
            !secondary || matches!(parts(ty), Some((stdlib::ORDERED, _))),
            "{at}: error CSXX2026: {method} requires an ordered source. Use OrderBy first"
        );
        let filtering = matches!(method, "Where" | "TakeWhile" | "SkipWhile");
        if filtering || method == "All" || (predicate && !args.is_empty()) {
            ensure!(
                args.len() == 1,
                "{at}: error CSXX2026: {method} needs one predicate"
            );
            let mut filter = args.remove(0);
            let indexed = filtering && self.arity(&filter) == Some(2);
            let mut inputs = vec![item.clone()];
            if indexed {
                inputs.push(Type::Int);
            }
            self.expr(&mut filter, Some(&delegate(inputs, Type::Bool)))?;
            if method == "All" {
                return Ok((call(at, "All", vec![item], vec![input, filter]), Type::Bool));
            }
            let mut values = vec![
                input,
                expr(at, E::Null),
                expr(at, E::Null),
                expr(at, E::Bool(method == "SkipWhile")),
                expr(at, E::Bool(method == "TakeWhile")),
            ];
            values[if indexed { 2 } else { 1 }] = filter;
            input = call(at, "ApplyFilter", vec![item.clone()], values);
            if filtering {
                return Ok((input, sequence(&item)));
            }
        }
        if method == "Select" || order || (scalar && !args.is_empty()) {
            ensure!(
                args.len() == 1,
                "{at}: error CSXX2026: {method} needs one selector"
            );
            let mut selector = args.remove(0);
            let indexed = method == "Select" && self.arity(&selector) == Some(2);
            let mut inputs = vec![item.clone()];
            if indexed {
                inputs.push(Type::Int);
            }
            let out = self.result_type(&mut selector, inputs, explicit.get(1), method)?;
            if order {
                let cmp = self.comparator(at, &out)?;
                let desc = expr(at, E::Bool(method.ends_with("Descending")));
                let op = call(
                    at,
                    if secondary { "SortThen" } else { "SortBy" },
                    vec![item.clone(), out],
                    vec![input, selector, cmp, desc],
                );
                return Ok((op, named(stdlib::ORDERED, vec![item])));
            }
            input = call(
                at,
                if indexed { "SelectAt" } else { "Select" },
                vec![item, out.clone()],
                vec![input, selector],
            );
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
            ("LongCount", []) => Type::Long,
            ("DefaultIfEmpty", []) => {
                values.push(expr(at, E::Default(Some(item.clone()))));
                sequence(&item)
            }
            ("DefaultIfEmpty" | "Append" | "Prepend", [value]) => {
                self.expr(value, Some(&item))?;
                sequence(&item)
            }
            ("SequenceEqual", [other]) => {
                self.expr(other, Some(&sequence(&item)))?;
                Type::Bool
            }
            ("ElementAt" | "ElementAtOrDefault", [index]) => {
                op = "At";
                self.expr(index, Some(&Type::Int))?;
                args.push(expr(at, E::Bool(method == "ElementAtOrDefault")));
                item
            }
            ("Any", []) => Type::Bool,
            (
                "First" | "FirstOrDefault" | "Last" | "LastOrDefault" | "Single"
                | "SingleOrDefault",
                [],
            ) => item,
            ("AsEnumerable" | "Reverse", []) => sequence(&item),
            ("ToArray", []) => Type::Array(Box::new(item)),
            ("ToList", []) => named(stdlib::LIST, vec![item]),
            ("ToHashSet", []) => named(stdlib::HASH_SET, vec![item]),
            ("Chunk", [n]) => {
                self.expr(n, Some(&Type::Int))?;
                sequence(&Type::Array(Box::new(item)))
            }
            ("Skip" | "Take" | "TakeLast" | "SkipLast", [n]) => {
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
            ("Aggregate", [seed, reduce, rest @ ..]) if rest.len() <= 1 => {
                let actual = self.expr(seed, explicit.get(1))?;
                let acc = explicit.get(1).cloned().or(actual).ok_or_else(|| {
                    anyhow!("{at}: error CSXX2026: cannot infer accumulator type")
                })?;
                params.push(acc.clone());
                self.expr(
                    reduce,
                    Some(&delegate(vec![acc.clone(), item], acc.clone())),
                )?;
                if let [project] = rest {
                    op = "Fold";
                    let result = self.selector_type(project, &acc, explicit.get(2), method)?;
                    params.push(result.clone());
                    result
                } else {
                    acc
                }
            }
            ("Sum" | "Average", []) => {
                ensure!(
                    matches!(
                        item,
                        Type::Int | Type::Long | Type::Float | Type::Double | Type::Decimal
                    ),
                    "{at}: error CSXX2026: expected a numeric sequence"
                );
                params.clear();
                if op == "Average" && !matches!(item, Type::Float | Type::Decimal) {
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
        values.extend(fallback);
        Ok((call(at, op, params, values), result))
    }
}
