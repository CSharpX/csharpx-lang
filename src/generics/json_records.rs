//! Generate ordinary, statically checked JsonSerializer overloads after name
//! resolution. The generated reader calls the public positional constructor.
//! No runtime metadata or field offsets enter the JSON format.
use crate::ast::{
    Access, Dispatch, Expr, ExprKind as E, File, Loc, Method, Stmt, StmtKind as S, Type,
};
use crate::stdlib::{JSON_ELEMENT, JSON_SERIALIZER};
use std::collections::HashMap;

fn reader(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::String => Some("GetString"),
        Type::Annotated(t) if **t == Type::String => Some("GetString"),
        Type::Bool => Some("GetBoolean"),
        Type::Int => Some("GetInt32"),
        Type::Long => Some("GetInt64"),
        Type::Double => Some("GetDouble"),
        _ => None,
    }
}

pub(super) fn generate(files: &mut [File]) -> HashMap<String, String> {
    let classes = || files.iter().flat_map(|f| &f.classes);
    let mut names = HashMap::new();
    if !classes().any(|c| c.name == JSON_SERIALIZER) {
        return names;
    }
    let mut methods = vec![];
    let mut register = |loc: &Loc, name: &str, reference: bool, fields: Vec<(&str, &Type)>| {
        if !fields.iter().all(|(_, ty)| reader(ty).is_some()) {
            return;
        }
        // Neither '#' nor a namespace separator can occur in a user
        // identifier. Keep same-named contracts from different namespaces apart.
        let suffix = format!("#{}", name.replace('.', "#"));
        methods.extend(adapters(loc, name, reference, &fields, &suffix));
        names.insert(name.to_owned(), suffix);
    };
    for record in classes().filter(|c| c.record) {
        let fields = record.fields.iter().map(|f| (f.name.as_str(), &f.ty));
        register(&record.loc, &record.name, true, fields.collect());
    }
    for record in files
        .iter()
        .flat_map(|f| &f.structs)
        .filter(|s| s.record.is_some())
    {
        let fields = record.fields.iter().map(|(_, ty, id)| (id.as_str(), ty));
        register(&record.loc, &record.name, false, fields.collect());
    }
    for class in files.iter_mut().flat_map(|f| &mut f.classes) {
        if class.name == JSON_SERIALIZER {
            class.methods.extend(methods);
            break;
        }
    }
    names
}

fn adapters(
    loc: &Loc,
    name: &str,
    reference: bool,
    fields: &[(&str, &Type)],
    suffix: &str,
) -> [Method; 3] {
    let item = Type::Struct(name.to_owned());
    let element = Type::Struct(JSON_ELEMENT.into());
    let expr = |kind| Expr {
        loc: loc.clone(),
        kind,
        qualifier: None,
    };
    let var = |id: &str| expr(E::Name(id.into()));
    let text = |s: &str| expr(E::String(s.into()));
    let call = |name: &str, args| expr(E::Call(name.into(), args));
    let stmt = |kind| Stmt {
        loc: loc.clone(),
        kind,
    };
    let ret = |e| stmt(S::Return(Some(e)));
    let if_null = |name: &str, result| {
        stmt(S::If(
            expr(E::Binary(
                "==".into(),
                Box::new(var(name)),
                Box::new(expr(E::Null)),
            )),
            Box::new(ret(result)),
            None,
        ))
    };
    let method = |id: &str, param: Type, result, body| Method {
        loc: loc.clone(),
        name: id.into(),
        instance: false,
        external: false,
        is_async: false,
        access: Access::Public,
        dispatch: Dispatch::Normal,
        base_args: None,
        type_params: vec![],
        rules: vec![],
        ret: result,
        params: vec![(loc.clone(), param, "#value".into())],
        body: stmt(S::Block(body)),
    };
    let mut parts = Vec::new();
    let mut arguments = Vec::new();
    let field_of = |id: &str, name: &str| expr(E::Member(Box::new(var(id)), name.into()));
    let equals = |lhs, rhs| expr(E::Binary("==".into(), Box::new(lhs), Box::new(rhs)));
    let mut serialize_body = vec![];
    let mut read = vec![stmt(S::Local(
        None,
        "#root".into(),
        call("Deserialize", vec![var("#value")]),
    ))];
    // Struct values have no null representation. EnumerateObject below
    // rejects JSON null with the same JsonException as any non-object root.
    if reference {
        serialize_body.push(if_null("#value", text("null")));
        read.push(stmt(S::If(
            equals(field_of("#root", "ValueKind"), text("Null")),
            Box::new(ret(expr(E::Null))),
            None,
        )));
    }
    let mut matches = vec![];
    for (i, &(property, ty)) in fields.iter().enumerate() {
        // Names have already passed the identifier grammar and contain no
        // quotes, backslashes or control characters. Encode values through
        // the same primitive overloads as an explicit Serialize call.
        let member = field_of("#value", property);
        parts.push(expr(E::Binary(
            "+".into(),
            Box::new(text(&format!("\"{property}\":"))),
            Box::new(call("Serialize", vec![member])),
        )));
        let slot = format!("#property{i}");
        read.push(stmt(S::Local(
            None,
            slot.clone(),
            expr(E::Default(Some(ty.clone()))),
        )));
        let get = expr(E::Invoke(
            Box::new(field_of("#pair", "Value")),
            reader(ty).unwrap().into(),
            vec![],
        ));
        let write = expr(E::Assign(Box::new(var(&slot)), "=".into(), Box::new(get)));
        matches.push(stmt(S::If(
            equals(field_of("#pair", "Key"), text(property)),
            Box::new(stmt(S::Block(vec![
                stmt(S::Expr(write)),
                stmt(S::Continue),
            ]))),
            None,
        )));
        arguments.push(var(&slot));
    }
    let parts = expr(E::NewArray(Some(Type::String), None, parts));
    let json = call("Join", vec![text("{"), parts, text("}")]);
    serialize_body.push(ret(json));
    let serialize = method("Serialize", item.clone(), Type::String, serialize_body);
    let to_element = method(
        "SerializeToElement",
        item.clone(),
        element,
        vec![ret(call(
            "Deserialize",
            vec![call("Serialize", vec![var("#value")])],
        ))],
    );
    // Check every occurrence in wire order. A later valid duplicate must
    // not hide an earlier conversion error. EnumerateObject checks the
    // root kind even when the positional constructor takes no arguments.
    let pairs = expr(E::Invoke(
        Box::new(var("#root")),
        "EnumerateObject".into(),
        vec![],
    ));
    read.push(stmt(S::ForEach(
        None,
        "#pair".into(),
        pairs,
        Box::new(stmt(S::Block(matches))),
    )));
    read.push(ret(expr(E::NewInstance(item.clone(), arguments, vec![]))));
    let deserialize = method(&format!("Deserialize{suffix}"), Type::String, item, read);
    [serialize, to_element, deserialize]
}
