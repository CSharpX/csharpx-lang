//! Validate positional records and generate members for record classes.
//! Record structs retain inline value storage and are bound in sema.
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

pub(super) fn validate(
    loc: &Loc,
    name: &str,
    params: &[(Loc, Type, String)],
    type_params: &[String],
    value: bool,
    methods: &mut [Method],
) -> Result<()> {
    // Some of the synthesized C# members have no public CSharpX equivalent.
    // Their names still conflict with positional properties in C# source.
    let generated = |id: &str| {
        matches!(
            id,
            "Equals"
                | "GetHashCode"
                | "ToString"
                | "PrintMembers"
                | "op_Equality"
                | "op_Inequality"
        ) || (!value && matches!(id, "EqualityContract" | "get_EqualityContract"))
            || (id == "Deconstruct" && !params.is_empty())
    };
    ensure!(
        !generated(name),
        "{loc}: error CSXX2002: record name '{name}' conflicts with a generated member"
    );
    // C# reserves the generated getter and init setter names, independent
    // of the order in which the corresponding parameters appear.
    let mut properties: HashSet<_> = params.iter().map(|(_, _, id)| id.clone()).collect();
    for member in methods.iter() {
        if let Some(id) = member.computed_property() {
            ensure!(
                properties.insert(id.to_owned()),
                "{}: error CSXX2002: duplicate record property '{id}'",
                member.loc
            );
        }
    }
    let accessor = |id: &str| {
        id.strip_prefix("get_")
            .or_else(|| id.strip_prefix("set_"))
            .is_some_and(|p| properties.contains(p))
    };
    ensure!(
        !accessor(name),
        "{loc}: error CSXX2002: record name '{name}' conflicts with a generated accessor"
    );
    let parameter = |ty: &Type| matches!(ty, Type::Struct(id) if type_params.contains(id));
    for (at, ty, id) in params {
        ensure!(
            ty.numeric()
                || matches!(ty, Type::Bool | Type::String)
                || parameter(ty)
                || matches!(ty, Type::Annotated(inner) if **inner == Type::String || parameter(inner)),
            "{at}: error CSXX1002: positional record properties require numeric, bool or string values"
        );
        ensure!(
            id != name
                && !type_params.contains(id)
                && !generated(id)
                && !accessor(id)
                && (value || id != "set_EqualityContract")
                && !matches!(
                    id.as_str(),
                    "Clone" | "GetType" | "MemberwiseClone" | "ReferenceEquals"
                ),
            "{at}: error CSXX2002: conflicting record property '{id}'"
        );
    }
    for member in methods {
        let at = &member.loc;
        let getter = member.computed_property();
        let id = getter.unwrap_or(&member.name);
        let printer = id == "ToString"
            && getter.is_none()
            && member.dispatch == Dispatch::Override
            && member.access == Access::Public
            && member.ret == Type::String
            && member.params.is_empty()
            && member.type_params.is_empty();
        ensure!(
            id != name
                && !type_params.iter().any(|param| param == id)
                && (getter.is_some() || !properties.contains(id))
                && (!generated(id) || printer)
                && !accessor(id)
                && (value || id != "set_EqualityContract")
                && !matches!(
                    id,
                    "Clone" | "GetType" | "MemberwiseClone" | "ReferenceEquals"
                ),
            "{at}: error CSXX2002: conflicting record member '{id}'"
        );
        ensure!(
            (printer || member.dispatch == Dispatch::Normal)
                && member.access != Access::Protected
                && !member.external,
            "{at}: error CSXX1002: unsupported modifier on record member '{id}'"
        );
        // There is no base object dispatch slot for the generated printer.
        member.dispatch = Dispatch::Normal;
    }
    Ok(())
}

fn public_getters(methods: &[Method]) -> impl Iterator<Item = (&Loc, &str)> {
    methods
        .iter()
        .filter(|m| m.access == Access::Public)
        .filter_map(|m| Some((&m.loc, m.computed_property()?)))
}

// Include readable public properties in declaration order. Computed values
// have no backing field and never enter equality, copying or deconstruction.
fn printer(loc: &Loc, name: &str, params: &[(Loc, Type, String)], methods: &[Method]) -> Method {
    let text = || expr(loc, E::Name("#recordText".into()));
    let mut format = vec![Stmt {
        loc: loc.clone(),
        kind: S::Local(
            Some(Type::String),
            "#recordText".into(),
            expr(loc, E::String(format!("{name} {{ "))),
        ),
    }];
    let properties = params
        .iter()
        .map(|(at, _, id)| (at, id.as_str()))
        .chain(public_getters(methods));
    for (index, (at, id)) in properties.enumerate() {
        let separator = if index == 0 { "" } else { ", " };
        let label = expr(at, E::String(format!("{separator}{id} = ")));
        let member = expr(at, E::Member(Box::new(expr(at, E::This)), id.into()));
        let member = expr(at, E::Call("#recordValue".into(), vec![member]));
        let part = binary(at, "+", label, member);
        format.push(Stmt {
            loc: at.clone(),
            kind: S::Expr(expr(
                at,
                E::Assign(Box::new(text()), "+=".into(), Box::new(part)),
            )),
        });
    }
    let suffix = if format.len() == 1 { "}" } else { " }" };
    let end = binary(loc, "+", text(), expr(loc, E::String(suffix.into())));
    format.push(Stmt {
        loc: loc.clone(),
        kind: S::Return(Some(end)),
    });
    method(loc, "ToString", Type::String, vec![], S::Block(format))
}

pub(super) fn struct_table(
    loc: &Loc,
    name: &str,
    params: &[(Loc, Type, String)],
    type_params: &[String],
    rules: &[ParameterRule],
    mut methods: Vec<Method>,
) -> Class {
    if public_getters(&methods).next().is_some() && !methods.iter().any(|m| m.name == "ToString") {
        methods.push(printer(loc, name, params, &methods));
    }
    Class {
        loc: loc.clone(),
        name: struct_members(name),
        delegate: false,
        record: false,
        type_params: type_params.to_owned(),
        rules: rules.to_owned(),
        static_class: false,
        abstract_class: false,
        sealed: true,
        interface: false,
        interfaces: vec![],
        fields: vec![],
        methods,
    }
}

pub(super) fn lower(
    loc: Loc,
    name: String,
    mut params: Vec<(Loc, Type, String)>,
    type_params: Vec<String>,
    rules: Vec<ParameterRule>,
    mut custom: Vec<Method>,
) -> Result<Class> {
    let mut fields = vec![];
    let mut assignments = vec![];
    let text = if let Some(index) = custom.iter().position(|m| m.name == "ToString") {
        custom.remove(index)
    } else {
        printer(&loc, &name, &params, &custom)
    };
    for (at, ty, param) in &mut params {
        // Use a private parameter name so even a property named @this
        // cannot hide the implicit receiver in the synthesized body.
        let id = std::mem::take(param);
        *param = format!("#arg{id}");
        let member = expr(at, E::Member(Box::new(expr(at, E::This)), id.clone()));
        let value = expr(at, E::Name(param.clone()));
        assignments.push(Stmt {
            loc: at.clone(),
            kind: S::Expr(expr(
                at,
                E::Assign(Box::new(member), "=".into(), Box::new(value)),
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
    let other = expr(&loc, E::Name("#other".into()));
    let same = binary(&loc, "==", expr(&loc, E::This), other);
    let hash = expr(
        &loc,
        E::Call("#recordHash".into(), vec![expr(&loc, E::This)]),
    );
    let self_type = if type_params.is_empty() {
        Type::Struct(name.clone())
    } else {
        Type::Generic(
            name.clone(),
            type_params.iter().cloned().map(Type::Struct).collect(),
        )
    };
    let mut methods = vec![
        method(&loc, "<ctor>", Type::Void, params, S::Block(assignments)),
        method(
            &loc,
            "Equals",
            Type::Bool,
            vec![(loc.clone(), self_type, "#other".into())],
            S::Return(Some(same)),
        ),
        method(
            &loc,
            "GetHashCode",
            Type::Int,
            vec![],
            S::Return(Some(hash)),
        ),
        text,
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
    methods.extend(custom);
    Ok(Class {
        loc,
        name,
        delegate: false,
        record: true,
        type_params,
        rules,
        static_class: false,
        abstract_class: false,
        sealed: true,
        interface: false,
        interfaces: vec![],
        fields,
        methods,
    })
}
