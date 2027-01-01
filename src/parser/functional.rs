//! Delegate syntax and the query-expression translation. Lambda bodies keep
//! their source locations until the enclosing call supplies a signature.
use super::*;
use anyhow::ensure;

fn make(loc: &Loc, kind: ExprKind) -> Expr {
    Expr {
        loc: loc.clone(),
        label: None,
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
                "modifier" | "attribute_list" => {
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
            hides_base: false,
            overload_priority: 0,
            contracts: vec![],
            is_async: false,
            dispatch: Dispatch::Normal,
            base_args: None,
            this_init: false,
            loc: loc.clone(),
            name: "Invoke".into(),
            instance: true,
            external: false,
            ffi: None,
            access: Access::Public,
            type_params: vec![],
            rules: vec![],
            ret: self.ty(self.field(node, "type")?, true)?,
            params: self.parameters(self.field(node, "parameters")?)?,
            param_defaults: vec![],
            param_in: vec![],
            is_params: false,
            body: Stmt {
                loc: loc.clone(),
                kind: StmtKind::Empty,
            },
            ..Default::default()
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
            record: false,
            com_import: None,
            loc,
            name: self.ident(id)?,
            rules: self.parameter_rules(node, &type_params)?,
            type_params,
            static_class: false,
            abstract_class: false,
            sealed: false,
            interface: true,
            interfaces: vec![],
            fields: vec![],
            methods: vec![invoke],
            ..Default::default()
        })
    }

    pub(super) fn lambda(&self, node: Node) -> Result<ExprKind> {
        self.lambda_parts(node, &parts(node))
    }

    pub(super) fn lambda_parts(&self, node: Node, tokens: &[Node]) -> Result<ExprKind> {
        let loc = self.loc(node);
        let (is_static, items) = match tokens {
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
        query::translate(self, node)
    }
}

mod query;
