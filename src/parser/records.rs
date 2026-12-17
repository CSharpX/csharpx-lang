//! Lower positional records to ordinary classes with init-only properties.
//! Keep a nominal marker so LLVM can compare and hash their inline payloads.
use crate::ast::{ExprKind as E, StmtKind as S, *};
use anyhow::{Result, ensure};
use std::collections::HashSet;

fn expr(loc: &Loc, kind: E) -> Expr {
    Expr {
        loc: loc.clone(),
        kind,
        qualifier: None,
    }
}

fn binary(loc: &Loc, op: &str, left: Expr, right: Expr) -> Expr {
    expr(loc, E::Binary(op.into(), Box::new(left), Box::new(right)))
}

fn method(loc: &Loc, name: &str, ret: Type, params: Vec<(Loc, Type, String)>, body: S) -> Method {
    Method {
        loc: loc.clone(),
        name: name.into(),
        instance: true,
        external: false,
        is_async: false,
        access: Access::Public,
        dispatch: Dispatch::Normal,
        base_args: None,
        type_params: vec![],
        rules: vec![],
        ret,
        params,
        body: Stmt {
            loc: loc.clone(),
            kind: body,
        },
    }
}

fn check_names(loc: &Loc, name: &str, params: &[(Loc, Type, String)]) -> Result<()> {
    // Some of the synthesized C# members have no public CSharpX equivalent.
    // Their names still conflict with positional properties in C# source.
    let generated = |id: &str| {
        matches!(
            id,
            "EqualityContract"
                | "get_EqualityContract"
                | "Equals"
                | "GetHashCode"
                | "ToString"
                | "PrintMembers"
                | "op_Equality"
                | "op_Inequality"
        ) || (id == "Deconstruct" && !params.is_empty())
    };
    ensure!(
        !generated(name),
        "{loc}: error CSXX2002: record name '{name}' conflicts with a generated member"
    );
    // C# reserves the generated getter and init setter names, independent
    // of the order in which the corresponding parameters appear.
    let properties: HashSet<_> = params.iter().map(|(_, _, id)| id.as_str()).collect();
    let accessor = |id: &str| {
        id.strip_prefix("get_")
            .or_else(|| id.strip_prefix("set_"))
            .is_some_and(|p| properties.contains(p))
    };
    ensure!(
        !accessor(name),
        "{loc}: error CSXX2002: record name '{name}' conflicts with a generated accessor"
    );
    for (at, _, id) in params {
        ensure!(
            id != name
                && !generated(id)
                && !accessor(id)
                && !matches!(
                    id.as_str(),
                    "Clone"
                        | "set_EqualityContract"
                        | "GetType"
                        | "MemberwiseClone"
                        | "ReferenceEquals"
                ),
            "{at}: error CSXX2002: conflicting record property '{id}'"
        );
    }
    Ok(())
}

pub(super) fn lower(loc: Loc, name: String, mut params: Vec<(Loc, Type, String)>) -> Result<Class> {
    check_names(&loc, &name, &params)?;
    let mut fields = vec![];
    let mut assignments = vec![];
    let text = || expr(&loc, E::Name("#recordText".into()));
    let mut format = vec![Stmt {
        loc: loc.clone(),
        kind: S::Local(
            Some(Type::String),
            "#recordText".into(),
            expr(&loc, E::String(format!("{name} {{ "))),
        ),
    }];
    for (at, ty, param) in &mut params {
        // Use a private parameter name so even a property named @this
        // cannot hide the implicit receiver in the synthesized body.
        let id = std::mem::take(param);
        *param = format!("#arg{id}");
        ensure!(
            ty.numeric()
                || matches!(ty, Type::Bool | Type::String)
                || matches!(ty, Type::Annotated(inner) if **inner == Type::String),
            "{at}: error CSXX1002: positional record properties require numeric, bool or string values"
        );
        let member = expr(at, E::Member(Box::new(expr(at, E::This)), id.clone()));
        let value = expr(at, E::Name(param.clone()));
        assignments.push(Stmt {
            loc: at.clone(),
            kind: S::Expr(expr(
                at,
                E::Assign(Box::new(member.clone()), "=".into(), Box::new(value)),
            )),
        });
        // Keep each expression shallow even for many positional properties.
        let separator = if fields.is_empty() { "" } else { ", " };
        let label = expr(at, E::String(format!("{separator}{id} = ")));
        let part = binary(at, "+", label, member);
        format.push(Stmt {
            loc: at.clone(),
            kind: S::Expr(expr(
                at,
                E::Assign(Box::new(text()), "+=".into(), Box::new(part)),
            )),
        });
        fields.push(ClassField {
            loc: at.clone(),
            name: id,
            ty: ty.clone(),
            access: Access::Public,
            property: true,
            required: false,
            setter: Setter::Init,
        });
    }
    let suffix = if fields.is_empty() { "}" } else { " }" };
    let end = binary(&loc, "+", text(), expr(&loc, E::String(suffix.into())));
    format.push(Stmt {
        loc: loc.clone(),
        kind: S::Return(Some(end)),
    });
    let other = expr(&loc, E::Name("other".into()));
    let same = binary(&loc, "==", expr(&loc, E::This), other);
    let hash = expr(
        &loc,
        E::Call("#recordHash".into(), vec![expr(&loc, E::This)]),
    );
    let mut methods = vec![
        method(&loc, "<ctor>", Type::Void, params, S::Block(assignments)),
        method(
            &loc,
            "Equals",
            Type::Bool,
            vec![(loc.clone(), Type::Struct(name.clone()), "other".into())],
            S::Return(Some(same)),
        ),
        method(
            &loc,
            "GetHashCode",
            Type::Int,
            vec![],
            S::Return(Some(hash)),
        ),
        method(&loc, "ToString", Type::String, vec![], S::Block(format)),
    ];
    if !fields.is_empty() {
        let mut outputs = Vec::with_capacity(fields.len());
        let mut stores = Vec::with_capacity(fields.len());
        for field in &fields {
            let at = &field.loc;
            let id = format!("#out{}", field.name);
            outputs.push((
                at.clone(),
                Type::ByRef(Box::new(field.ty.clone()), true),
                id.clone(),
            ));
            let value = expr(
                at,
                E::Member(Box::new(expr(at, E::This)), field.name.clone()),
            );
            let target = expr(at, E::Name(id));
            stores.push(Stmt {
                loc: at.clone(),
                kind: S::Expr(expr(
                    at,
                    E::Assign(Box::new(target), "=".into(), Box::new(value)),
                )),
            });
        }
        methods.push(method(
            &loc,
            "Deconstruct",
            Type::Void,
            outputs,
            S::Block(stores),
        ));
    }
    Ok(Class {
        loc,
        name,
        delegate: false,
        record: true,
        type_params: vec![],
        rules: vec![],
        static_class: false,
        abstract_class: false,
        sealed: true,
        interface: false,
        interfaces: vec![],
        fields,
        methods,
    })
}
