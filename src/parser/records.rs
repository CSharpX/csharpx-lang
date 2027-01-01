//! Validate positional records and generate members for record classes.
//! Record structs retain inline value storage and are bound in sema.
use crate::ast::{ExprKind as E, StmtKind as S, *};
use anyhow::{Result, ensure};
use std::collections::HashSet;

fn expr(loc: &Loc, kind: E) -> Expr {
    Expr {
        loc: loc.clone(),
        label: None,
        kind,
        qualifier: None,
    }
}

fn binary(loc: &Loc, op: &str, left: Expr, right: Expr) -> Expr {
    expr(loc, E::Binary(op.into(), Box::new(left), Box::new(right)))
}

fn method(loc: &Loc, name: &str, ret: Type, params: Vec<(Loc, Type, String)>, body: S) -> Method {
    Method {
        hides_base: false,
        overload_priority: 0,
        contracts: vec![],
        loc: loc.clone(),
        name: name.into(),
        instance: true,
        external: false,
        ffi: None,
        is_async: false,
        access: Access::Public,
        dispatch: Dispatch::Normal,
        base_args: None,
        this_init: false,
        type_params: vec![],
        rules: vec![],
        ret,
        params,
        param_defaults: vec![],
        param_in: vec![],
        is_params: false,
        body: Stmt {
            loc: loc.clone(),
            kind: body,
        },
        ..Default::default()
    }
}

#[derive(Default)]
pub(super) struct Body {
    pub fields: Vec<ClassField>,
    pub initializers: Vec<(String, Expr)>,
    pub static_initializers: Vec<(String, Expr)>,
    pub static_ctor: Option<Stmt>,
    pub methods: Vec<Method>,
}

fn record_type(name: &str, type_params: &[String]) -> Type {
    if type_params.is_empty() {
        Type::Struct(name.into())
    } else {
        Type::Generic(
            name.into(),
            type_params.iter().cloned().map(Type::Struct).collect(),
        )
    }
}

pub(super) fn validate(
    loc: &Loc,
    name: &str,
    params: &[(Loc, Type, String)],
    type_params: &[String],
    value: bool,
    sealed: bool,
    body: &mut Body,
) -> Result<()> {
    let methods = &mut body.methods;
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
    for (at, ty, id) in params {
        // Name resolution and generic specialization distinguish records
        // from ordinary classes. Here only check the source shape.
        fn unannotated(t: &Type) -> &Type {
            match t {
                Type::Annotated(inner) => inner.as_ref(),
                _ => t,
            }
        }
        let element = match unannotated(ty) {
            Type::Array(inner) => unannotated(inner),
            t => t,
        };
        ensure!(
            element.numeric()
                || matches!(
                    element,
                    Type::Bool | Type::Char | Type::String | Type::Struct(_) | Type::Generic(..)
                ),
            "{at}: error CSXX1002: positional record properties require scalars, records or one-dimensional arrays"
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
    let mut names = properties.clone();
    for field in &body.fields {
        let id = &field.name;
        ensure!(
            field.access != Access::Protected && !field.required,
            "{}: error CSXX1002: protected or required record fields are not supported",
            field.loc
        );
        ensure!(
            id != name
                && !type_params.contains(id)
                && !generated(id)
                && !accessor(id)
                && !matches!(
                    id.as_str(),
                    "Clone" | "GetType" | "MemberwiseClone" | "ReferenceEquals"
                )
                && names.insert(id.clone()),
            "{}: error CSXX2002: conflicting record field '{id}'",
            field.loc
        );
    }
    let receiver = record_type(name, type_params);
    let same_type = |ty: &Type| {
        *ty == receiver || (!value && matches!(ty, Type::Annotated(t) if **t == receiver))
    };
    ensure!(
        value || !matches!(params, [(_, ty, _)] if same_type(ty)),
        "{loc}: error CSXX2002: the primary constructor conflicts with the record copy constructor"
    );
    let explicit_zero = methods
        .iter()
        .any(|m| m.name == "<ctor>" && m.params.is_empty());
    for ctor in methods.iter().filter(|m| m.name == "<ctor>") {
        ensure!(
            !value || !ctor.params.is_empty() || ctor.access == Access::Public,
            "{}: error CSXX2017: a parameterless record struct constructor must be public",
            ctor.loc
        );
        ensure!(
            !value
                || params.is_empty()
                || explicit_zero
                || !ctor.base_args.as_ref().is_some_and(Vec::is_empty),
            "{}: error CSXX2020: a record struct constructor must delegate to its primary or an explicit constructor",
            ctor.loc
        );
        let copy_parameter = matches!(ctor.params.as_slice(), [(_, ty, _)] if same_type(ty));
        ensure!(
            value || !copy_parameter,
            "{}: error CSXX1002: custom record copy constructors are not supported",
            ctor.loc
        );
    }
    let mut equality = false;
    let mut hash = false;
    for member in methods {
        let at = &member.loc;
        let getter = member.computed_property();
        let id = getter.unwrap_or(&member.name);
        let public_instance = getter.is_none()
            && member.instance
            && !member.is_async
            && member.access == Access::Public
            && member.type_params.is_empty();
        let replacement = match id {
            "Equals" => {
                let dispatch = if value || sealed {
                    Dispatch::Normal
                } else {
                    Dispatch::Virtual
                };
                let modifier = if dispatch == Dispatch::Virtual {
                    "virtual "
                } else {
                    ""
                };
                ensure!(
                    !equality
                        && public_instance
                        && member.dispatch == dispatch
                        && member.ret == Type::Bool
                        && matches!(member.params.as_slice(), [(_, ty, _)] if same_type(ty)),
                    "{at}: error CSXX2002: expected one public {modifier}bool Equals({receiver} other) on record '{name}'"
                );
                equality = true;
                true
            }
            "GetHashCode" => {
                ensure!(
                    !hash
                        && public_instance
                        && member.dispatch == Dispatch::Override
                        && member.ret == Type::Int
                        && member.params.is_empty(),
                    "{at}: error CSXX2002: expected one public override int GetHashCode() on record '{name}'"
                );
                hash = true;
                true
            }
            "ToString" => {
                public_instance
                    && member.dispatch == Dispatch::Override
                    && member.ret == Type::String
                    && member.params.is_empty()
            }
            _ => false,
        };
        ensure!(
            id != name
                && !type_params.iter().any(|param| param == id)
                && (getter.is_some() || !names.contains(id))
                && (!generated(id) || replacement)
                && !accessor(id)
                && (value || id != "set_EqualityContract")
                && !matches!(
                    id,
                    "Clone" | "GetType" | "MemberwiseClone" | "ReferenceEquals"
                ),
            "{at}: error CSXX2002: conflicting record member '{id}'"
        );
        ensure!(
            (replacement || member.dispatch == Dispatch::Normal)
                && member.access != Access::Protected
                && !member.external,
            "{at}: error CSXX1002: unsupported modifier on record member '{id}'"
        );
        // Records cannot be derived in this subset. Bind replacements directly.
        member.dispatch = Dispatch::Normal;
    }
    ensure!(
        equality == hash,
        "{loc}: error CSXX2002: record '{name}' must define Equals and GetHashCode together"
    );
    Ok(())
}

fn public_getters(methods: &[Method]) -> impl Iterator<Item = (&Loc, &str)> {
    methods
        .iter()
        .filter(|m| m.instance && m.access == Access::Public)
        .filter_map(|m| Some((&m.loc, m.computed_property()?)))
}

// Include public fields and properties in declaration order. Computed values
// have no backing field and never enter equality, copying or deconstruction.
fn printer(
    loc: &Loc,
    name: &str,
    params: &[(Loc, Type, String)],
    methods: &[Method],
    fields: &[ClassField],
) -> Method {
    let text = || expr(loc, E::Name("#recordText".into()));
    let mut format = vec![Stmt {
        loc: loc.clone(),
        kind: S::Local(
            Some(Type::String),
            "#recordText".into(),
            expr(loc, E::String(format!("{name} {{ "))),
        ),
    }];
    let mut members: Vec<_> = public_getters(methods)
        .chain(
            fields
                .iter()
                .filter(|f| !f.is_static && f.access == Access::Public)
                .map(|f| (&f.loc, f.name.as_str())),
        )
        .collect();
    members.sort_by_key(|(at, _)| (at.line, at.column));
    let properties = params
        .iter()
        .map(|(at, _, id)| (at, id.as_str()))
        .chain(members);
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

// Bind the same primary constructor body against a class receiver or a
// by-reference struct receiver. Initializers run once, before any delegating
// constructor body. A with-expression copies the complete layout directly.
fn primary(
    loc: &Loc,
    params: Vec<(Loc, Type, String)>,
    initializers: Vec<(String, Expr)>,
) -> Method {
    let mut assignments = vec![];
    let mut assign = |at: &Loc, id: &str, value| {
        let member = expr(at, E::Member(Box::new(expr(at, E::This)), id.into()));
        assignments.push(Stmt {
            loc: at.clone(),
            kind: S::Expr(expr(
                at,
                E::Assign(Box::new(member), "=".into(), Box::new(value)),
            )),
        });
    };
    for (at, _, id) in &params {
        assign(at, id, expr(at, E::Name(id.clone())));
    }
    for (id, value) in initializers {
        assign(&value.loc.clone(), &id, value);
    }
    method(loc, "<ctor>", Type::Void, params, S::Block(assignments))
}

pub(super) fn struct_table(
    loc: &Loc,
    name: &str,
    params: &[(Loc, Type, String)],
    type_params: &[String],
    rules: &[ParameterRule],
    body: &mut Body,
) -> Class {
    let mut methods = std::mem::take(&mut body.methods);
    if !body.initializers.is_empty() || methods.iter().any(|m| m.name == "<ctor>") {
        methods.push(primary(
            loc,
            params.to_vec(),
            std::mem::take(&mut body.initializers),
        ));
    }
    if (body.fields.iter().any(|f| !f.is_static) || public_getters(&methods).next().is_some())
        && !methods.iter().any(|m| m.name == "ToString")
    {
        methods.push(printer(loc, name, params, &methods, &body.fields));
    }
    Class {
        loc: loc.clone(),
        name: struct_members(name),
        delegate: false,
        record: false,
        com_import: None,
        type_params: type_params.to_owned(),
        rules: rules.to_owned(),
        static_class: false,
        abstract_class: false,
        sealed: true,
        interface: false,
        interfaces: vec![],
        fields: vec![],
        methods,
        ..Default::default()
    }
}

pub(super) fn lower(
    loc: Loc,
    name: String,
    params: Vec<(Loc, Type, String)>,
    type_params: Vec<String>,
    rules: Vec<ParameterRule>,
    body: Body,
) -> Result<Class> {
    let Body {
        fields: storage,
        initializers,
        static_initializers,
        static_ctor,
        methods: mut custom,
    } = body;
    let mut fields = vec![];
    let text = if let Some(index) = custom.iter().position(|m| m.name == "ToString") {
        custom.remove(index)
    } else {
        printer(&loc, &name, &params, &custom, &storage)
    };
    for (at, ty, id) in &params {
        fields.push(ClassField {
            loc: at.clone(),
            name: id.clone(),
            ty: ty.clone(),
            access: Access::Public,
            property: true,
            required: false,
            is_static: false,
            is_const: false,
            const_value: None,
            setter: Setter::Init,
            ..Default::default()
        });
    }
    let other = expr(&loc, E::Name("#other".into()));
    let same = binary(&loc, "==", expr(&loc, E::This), other);
    let hash = expr(
        &loc,
        E::Call("#recordHash".into(), vec![expr(&loc, E::This)]),
    );
    let self_type = record_type(&name, &type_params);
    let mut methods = vec![
        primary(&loc, params, initializers),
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
    fields.extend(storage);
    if custom.iter().any(|m| m.name == "Equals") {
        methods.retain(|m| !matches!(m.name.as_str(), "Equals" | "GetHashCode"));
    }
    methods.extend(custom);
    if !static_initializers.is_empty() || static_ctor.is_some() {
        methods.push(super::Reader::static_init_method(
            &loc,
            static_initializers,
            static_ctor,
        ));
    }
    Ok(Class {
        loc,
        name,
        delegate: false,
        record: true,
        com_import: None,
        type_params,
        rules,
        static_class: false,
        abstract_class: false,
        sealed: true,
        interface: false,
        interfaces: vec![],
        fields,
        methods,
        ..Default::default()
    })
}
