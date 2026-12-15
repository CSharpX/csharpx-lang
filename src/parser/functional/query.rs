//! Translate query syntax into the same operators as method syntax. A
//! range grows as nested pairs. A query continuation resets that scope.
use super::*;
use ExprKind as E;
use StmtKind as S;

struct Range {
    bindings: Vec<(Loc, String)>,
}

impl Range {
    fn new(reader: &Reader, id: Node) -> Result<Self> {
        Ok(Self {
            bindings: vec![(reader.loc(id), reader.local_name(id)?)],
        })
    }

    fn input(&self) -> String {
        if self.bindings.len() == 1 {
            self.bindings[0].1.clone()
        } else {
            "#row".into()
        }
    }

    fn selector(&self, loc: &Loc, second: Option<&str>, value: Expr) -> Expr {
        let mut params = vec![(loc.clone(), None, self.input())];
        if let Some(other) = second {
            params.push((loc.clone(), None, other.to_owned()));
        }
        let mut body = Stmt {
            loc: value.loc.clone(),
            kind: S::Return(Some(value)),
        };
        if self.bindings.len() > 1 {
            // Bind the fields once in the generated lambda. Ordinary lexical
            // binding handles dotted calls and nested closures on these names.
            let mut rows = vec![];
            let mut pair = make(loc, E::Name(self.input()));
            for (i, (at, name)) in self.bindings.iter().enumerate().rev() {
                let component = if i == 0 {
                    pair.clone()
                } else {
                    make(at, E::Member(Box::new(pair.clone()), "Right".into()))
                };
                rows.push(Stmt {
                    loc: at.clone(),
                    kind: S::Local(None, name.clone(), component),
                });
                if i > 0 {
                    let id = format!("#row{i}");
                    let parent = make(at, E::Member(Box::new(pair), "Left".into()));
                    rows.push(Stmt {
                        loc: at.clone(),
                        kind: S::Local(None, id.clone(), parent),
                    });
                    pair = make(at, E::Name(id));
                }
            }
            rows.push(body);
            body = Stmt {
                loc: loc.clone(),
                kind: S::Block(rows),
            };
        }
        make(
            loc,
            E::Lambda(Box::new(Lambda {
                params,
                body,
                expression: true,
                is_static: false,
            })),
        )
    }

    fn extend(&mut self, reader: &Reader, id: Node, value: Option<Expr>) -> Result<Expr> {
        let name = reader.local_name(id)?;
        let loc = reader.loc(id);
        ensure!(
            !self.bindings.iter().any(|(_, n)| *n == name),
            "{loc}: error CSXX2026: duplicate range variable '{name}'"
        );
        let second = value.is_none().then_some(name.as_str());
        let left = make(&loc, E::Name(self.input()));
        let right = value.unwrap_or_else(|| make(&loc, E::Name(name.clone())));
        let pair = make(
            &loc,
            E::Call("System.Linq.Enumerable.Pair".into(), vec![left, right]),
        );
        let selector = self.selector(&loc, second, pair);
        self.bindings.push((loc, name));
        Ok(selector)
    }
}

fn apply(current: Expr, loc: &Loc, method: &str, args: Vec<Expr>) -> Expr {
    make(loc, E::Invoke(Box::new(current), method.into(), args))
}

pub(super) fn translate(reader: &Reader, node: Node) -> Result<ExprKind> {
    let mut clauses = named(node);
    let first = clauses.next().ok_or_else(|| reader.unsupported(node))?;
    let [_, id, _, source] = parts(first)[..] else {
        bail!(
            "{}: error CSXX2026: expected an untyped query range variable",
            reader.loc(first)
        )
    };
    let mut scope = Range::new(reader, id)?;
    let mut current = reader.expr(source)?;
    let mut selected = false;
    for clause in clauses {
        let loc = reader.loc(clause);
        if selected {
            ensure!(
                clause.kind() == "identifier",
                "{loc}: error CSXX2026: expected into after select or group"
            );
            scope = Range::new(reader, clause)?;
            selected = false;
            continue;
        }
        let selector =
            |part| -> Result<Expr> { Ok(scope.selector(&loc, None, reader.expr(part)?)) };
        let (method, args) = match (clause.kind(), parts(clause).as_slice()) {
            ("where_clause", [_, filter]) => ("Where", vec![selector(*filter)?]),
            ("order_by_clause", [_, rest @ ..]) => {
                let mut keys = rest.iter().peekable();
                let mut primary = true;
                while let Some(key) = keys.next() {
                    let desc = match keys.peek().map(|n| n.kind()) {
                        Some("descending" | "ascending") => {
                            keys.next().unwrap().kind() == "descending"
                        }
                        _ => false,
                    };
                    let method = match (primary, desc) {
                        (true, false) => "OrderBy",
                        (true, true) => "OrderByDescending",
                        (false, false) => "ThenBy",
                        (false, true) => "ThenByDescending",
                    };
                    current = apply(current, &loc, method, vec![selector(*key)?]);
                    if let Some(comma) = keys.next() {
                        ensure!(
                            comma.kind() == ",",
                            "{loc}: error CSXX2026: expected comma between sort keys"
                        );
                    }
                    primary = false;
                }
                continue;
            }
            ("from_clause", [_, id, _, source]) => {
                let rows = selector(*source)?;
                ("SelectMany", vec![rows, scope.extend(reader, *id, None)?])
            }
            ("let_clause", [_, id, _, value]) => (
                "Select",
                vec![scope.extend(reader, *id, Some(reader.expr(*value)?))?],
            ),
            ("join_clause", [_, id, _, source, _, left, _, right, rest @ ..]) => {
                let (method, output) = match rest {
                    [] => ("Join", *id),
                    [into] if into.kind() == "join_into_clause" => (
                        "GroupJoin",
                        named(*into)
                            .next()
                            .ok_or_else(|| reader.unsupported(*into))?,
                    ),
                    _ => return Err(reader.unsupported(clause)),
                };
                let inner = Range::new(reader, *id)?;
                let key = inner.selector(&loc, None, reader.expr(*right)?);
                let rows = vec![
                    reader.expr(*source)?,
                    selector(*left)?,
                    key,
                    scope.extend(reader, output, None)?,
                ];
                (method, rows)
            }
            ("group_clause", [_, value, _, key]) => {
                selected = true;
                ("GroupBy", vec![selector(*key)?, selector(*value)?])
            }
            ("select_clause", [_, project]) => {
                selected = true;
                ("Select", vec![selector(*project)?])
            }
            _ => bail!(
                "{loc}: error CSXX2026: unsupported query clause '{}'",
                clause.kind()
            ),
        };
        current = apply(current, &loc, method, args);
    }
    ensure!(
        selected,
        "{}: error CSXX2026: a query must end with select or group",
        reader.loc(node)
    );
    Ok(current.kind)
}
