//! Delegate syntax and the query-expression translation. Lambda bodies keep
//! their source locations until the enclosing call supplies a signature.
use super::*;
use anyhow::ensure;

fn make(loc: &Loc, kind: ExprKind) -> Expr {
    Expr {
        loc: loc.clone(),
        qualifier: None,
        kind,
    }
}

impl Reader<'_> {
    pub(super) fn delegate(&self, node: Node) -> Result<Class> {
        let id = self.field(node, "name")?;
        let loc = self.loc(id);
        let mut access = false;
        for part in named(node) {
            match part.kind() {
                "modifier" if !access && matches!(self.text(part), "public" | "internal") => {
                    access = true
                }
                "modifier" | "attribute_list" | "type_parameter_constraints_clause" => {
                    return Err(self.unsupported(part));
                }
                _ => {}
            }
        }
        let type_params = node
            .child_by_field_name("type_parameters")
            .map(|p| self.type_params(p))
            .transpose()?
            .unwrap_or_default();
        let invoke = Method {
            is_async: false,
            dispatch: Dispatch::Normal,
            base_args: None,
            loc: loc.clone(),
            name: "Invoke".into(),
            instance: true,
            external: false,
            access: Access::Public,
            type_params: vec![],
            ret: self.ty(self.field(node, "type")?, true)?,
            params: self.parameters(self.field(node, "parameters")?)?,
            body: Stmt {
                loc: loc.clone(),
                kind: StmtKind::Empty,
            },
        };
        ensure!(
            !invoke
                .params
                .iter()
                .any(|p| matches!(p.1, Type::ByRef(..) | Type::Pointer(_))),
            "{loc}: error CSXX2025: delegate parameters must be passed by value"
        );
        Ok(Class {
            delegate: true,
            loc,
            name: self.ident(id)?,
            type_params,
            static_class: false,
            abstract_class: false,
            sealed: false,
            interface: true,
            interfaces: vec![],
            fields: vec![],
            methods: vec![invoke],
        })
    }

    pub(super) fn lambda(&self, node: Node) -> Result<ExprKind> {
        let loc = self.loc(node);
        let tokens = parts(node);
        let (is_static, items) = match tokens.as_slice() {
            [modifier, rest @ ..]
                if modifier.kind() == "modifier" && self.text(*modifier) == "static" =>
            {
                (true, rest)
            }
            other => (false, other),
        };
        let (args, body) = match items {
            [args, arrow, body] if arrow.kind() == "=>" => (*args, *body),
            [keyword, args, body] if keyword.kind() == "delegate" => (*args, *body),
            _ => {
                bail!("{loc}: error CSXX2025: expected a synchronous lambda with a parameter list")
            }
        };
        let mut params = vec![];
        if args.kind() == "implicit_parameter" {
            let name = self.text(args).trim_start_matches('@');
            ensure!(
                !name.contains('\\'),
                "{loc}: error CSXX1002: Unicode escapes in identifiers are unsupported"
            );
            params.push((self.loc(args), None, name.to_owned()));
        } else if args.kind() == "parameter_list" {
            for arg in named(args) {
                let (ty, id) = match parts(arg).as_slice() {
                    [id] => (None, *id),
                    [ty, id] => (Some(self.ty(*ty, false)?), *id),
                    _ => bail!("{loc}: error CSXX2025: expected a value parameter in the lambda"),
                };
                params.push((self.loc(id), ty, self.local_name(id)?));
            }
            ensure!(
                params.iter().all(|(_, ty, _)| ty.is_some())
                    || params.iter().all(|(_, ty, _)| ty.is_none()),
                "{loc}: error CSXX2025: use either all typed or all inferred lambda parameters"
            );
        } else {
            return Err(self.unsupported(args));
        }
        let expression = body.kind() != "block" && body.kind() != "throw_expression";
        let body = match body.kind() {
            "block" => self.stmt(body)?,
            "throw_expression" => Stmt {
                loc: self.loc(body),
                kind: self.throw_stmt(body)?,
            },
            _ => Stmt {
                loc: self.loc(body),
                kind: StmtKind::Return(Some(self.expr(body)?)),
            },
        };
        Ok(ExprKind::Lambda(Box::new(Lambda {
            params,
            body,
            expression,
            is_static,
        })))
    }

    pub(super) fn query(&self, node: Node) -> Result<ExprKind> {
        let clauses: Vec<_> = named(node).collect();
        let [first, rest @ ..] = clauses.as_slice() else {
            return Err(self.unsupported(node));
        };
        let [_, id, _, source] = parts(*first)[..] else {
            return Err(self.unsupported(*first));
        };
        let name = self.local_name(id)?;
        let mut current = self.expr(source)?;
        let mut selected = false;
        for clause in rest {
            let loc = self.loc(*clause);
            ensure!(
                !selected,
                "{loc}: error CSXX2026: query continuations are unsupported"
            );
            let mut element = None;
            let (method, part) = match (clause.kind(), parts(*clause).as_slice()) {
                ("where_clause", [_, filter]) => ("Where", *filter),
                ("order_by_clause", [_, key]) => ("OrderBy", *key),
                ("order_by_clause", [_, key, direction])
                    if matches!(direction.kind(), "ascending" | "descending") =>
                {
                    (
                        if direction.kind() == "descending" {
                            "OrderByDescending"
                        } else {
                            "OrderBy"
                        },
                        *key,
                    )
                }
                ("group_clause", [_, value, _, key]) => {
                    selected = true;
                    element = Some(*value);
                    ("GroupBy", *key)
                }
                ("select_clause", [_, project]) => {
                    selected = true;
                    ("Select", *project)
                }
                _ => bail!(
                    "{loc}: error CSXX2026: expected where, a single orderby key, group or select after from"
                ),
            };
            let mut args = vec![];
            for part in std::iter::once(part).chain(element) {
                let body = Stmt {
                    loc: self.loc(part),
                    kind: StmtKind::Return(Some(self.expr(part)?)),
                };
                let lambda = Lambda {
                    params: vec![(self.loc(id), None, name.clone())],
                    body,
                    expression: true,
                    is_static: false,
                };
                args.push(make(&loc, ExprKind::Lambda(Box::new(lambda))));
            }
            current = make(
                &loc,
                ExprKind::Invoke(Box::new(current), method.to_owned(), args),
            );
        }
        ensure!(
            selected,
            "{}: error CSXX2026: a query must end with select or group",
            self.loc(node)
        );
        Ok(current.kind)
    }
}
