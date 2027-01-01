//! Generate ordinary, statically checked JsonSerializer overloads after name
//! resolution. The generated reader calls the public positional constructor.
//! No runtime metadata or field offsets enter the JSON format.
use crate::ast::{
    Access, Dispatch, Expr, ExprKind as E, File, Loc, Method, Stmt, StmtKind as S, Type,
};
use crate::stdlib::{JSON_ELEMENT, JSON_SERIALIZER};
use anyhow::{Result, bail};
use std::collections::{HashMap, HashSet};

fn reader(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::String => Some("GetString"),
        Type::Bool => Some("GetBoolean"),
        Type::Int => Some("GetInt32"),
        Type::Long => Some("GetInt64"),
        Type::Double => Some("GetDouble"),
        _ => None,
    }
}

// Internal names never overlap source identifiers or built-in targets.
fn suffix(name: &str) -> String {
    format!("#{}", name.replace('.', "#"))
}

// Rewriting a call can request a closed generic record before either it or
// its children have been specialized. Resolve the entire graph after draining
// the specialization queue, when every property has its concrete type.
#[derive(Default)]
pub(super) struct Contracts {
    serializer: Option<(usize, usize)>,
    emitted: HashSet<String>,
    requests: Vec<(Loc, String, Type)>,
}

struct Shape<'a> {
    loc: &'a Loc,
    item: Type,
    name: &'a str,
    fields: Vec<(&'a str, &'a Type)>,
    getters: Vec<(&'a str, &'a Type)>,
    object_init: bool,
}

fn split_array(ty: &Type) -> (&Type, bool) {
    match ty {
        Type::Array(inner) => (inner, true),
        _ => (ty, false),
    }
}

impl Contracts {
    pub(super) fn collect(files: &[File]) -> Self {
        let serializer = files.iter().enumerate().find_map(|(file, f)| {
            f.classes
                .iter()
                .position(|c| c.name == JSON_SERIALIZER)
                .map(|i| (file, i))
        });
        Self {
            serializer,
            ..Self::default()
        }
    }

    pub(super) fn request(&mut self, loc: &Loc, name: &str, shape: &str, ty: &Type) -> String {
        self.requests
            .push((loc.clone(), name.to_owned(), ty.clone()));
        format!("{shape}{}", suffix(name))
    }

    pub(super) fn emit(&mut self, files: &mut [File]) -> Result<()> {
        let Some((file, index)) = self.serializer else {
            return Ok(());
        };
        // Struct getters live in a separate method table. Index them before
        // collecting records so declaration order cannot drop a getter.
        let mut getters = HashMap::<String, Vec<_>>::new();
        for class in files.iter().flat_map(|f| &f.classes) {
            for m in &class.methods {
                if m.access == Access::Public
                    && m.instance
                    && let Some(property) = m.computed_property()
                {
                    let owner =
                        crate::ast::struct_owner(&class.name).unwrap_or_else(|| class.name.clone());
                    getters.entry(owner).or_default().push((property, &m.ret));
                }
            }
        }
        let mut opted_in_structs = HashSet::new();
        for (_, j_ty) in files
            .iter()
            .flat_map(|f| &f.classes)
            .flat_map(|c| &c.json_serializable)
        {
            let (inner, _) = split_array(j_ty);
            if let Type::Struct(name) = inner {
                opted_in_structs.insert(name.clone());
            }
        }
        let mut changed = !opted_in_structs.is_empty();
        while changed {
            changed = false;
            for s in files.iter().flat_map(|f| &f.structs) {
                if opted_in_structs.contains(&s.name) {
                    for (_, fty, _) in &s.fields {
                        let (inner, _) = split_array(fty);
                        if let Type::Struct(child) = inner
                            && opted_in_structs.insert(child.clone())
                        {
                            changed = true;
                        }
                    }
                }
            }
        }
        let mut shapes = Vec::new();
        for f in files.iter() {
            for c in f.classes.iter().filter(|c| c.record) {
                shapes.push(Shape {
                    loc: &c.loc,
                    name: &c.name,
                    item: Type::Class(c.name.clone()),
                    fields: c
                        .fields
                        .iter()
                        .filter(|f| f.property && !f.is_static)
                        .map(|f| (f.name.as_str(), &f.ty))
                        .collect(),
                    getters: getters.remove(&c.name).unwrap_or_default(),
                    object_init: false,
                });
            }
            for s in &f.structs {
                if s.record.is_some() {
                    shapes.push(Shape {
                        loc: &s.loc,
                        name: &s.name,
                        item: Type::Struct(s.name.clone()),
                        fields: s
                            .positional_fields()
                            .iter()
                            .map(|(_, ty, id)| (id.as_str(), ty))
                            .collect(),
                        getters: getters.remove(&s.name).unwrap_or_default(),
                        object_init: false,
                    });
                } else if opted_in_structs.contains(&s.name)
                    && !s.is_ref
                    && s.inline_array.is_none()
                    && s.fixed_buffer.is_none()
                    && s.type_params.is_empty()
                    && !s.name.starts_with("System.")
                    && !s.name.starts_with('#')
                    && !s.fields.is_empty()
                    && (s.stored_fields.is_empty()
                        || (s.stored_fields.len() == s.fields.len()
                            && s.stored_fields.iter().all(|(acc, set)| {
                                *acc == Access::Public && *set == crate::ast::Setter::Public
                            })))
                {
                    shapes.push(Shape {
                        loc: &s.loc,
                        name: &s.name,
                        item: Type::Struct(s.name.clone()),
                        fields: s
                            .fields
                            .iter()
                            .map(|(_, ty, id)| (id.as_str(), ty))
                            .collect(),
                        getters: getters.remove(&s.name).unwrap_or_default(),
                        object_init: true,
                    });
                }
            }
        }

        // Propagate each unsupported property up the graph once. An acyclic
        // chain of forward references stays linear, and a recursive reference
        // contract remains valid as long as every leaf can be converted.
        let names: HashSet<_> = shapes.iter().map(|s| s.name).collect();
        let mut parents = HashMap::<&str, Vec<&str>>::new();
        let mut invalid = HashMap::new();
        let mut pending = Vec::new();
        for shape in &shapes {
            for &(property, ty) in shape.fields.iter().chain(&shape.getters) {
                let (item, _) = split_array(ty);
                if reader(item).is_some() {
                    continue;
                }
                if let Type::Struct(child) | Type::Class(child) = item
                    && names.contains(child.as_str())
                {
                    parents.entry(child).or_default().push(shape.name);
                    continue;
                }
                invalid.insert(shape.name, (shape.name, property, ty));
                pending.push(shape.name);
                break;
            }
        }
        while let Some(child) = pending.pop() {
            let reason = invalid[child];
            for &parent in parents.get(child).into_iter().flatten() {
                if let std::collections::hash_map::Entry::Vacant(entry) = invalid.entry(parent) {
                    entry.insert(reason);
                    pending.push(parent);
                }
            }
        }
        for (loc, name, ty) in self.requests.drain(..) {
            if let Some((owner, property, leaf)) = invalid.get(name.as_str()) {
                bail!(
                    "{loc}: error CSXX2023: unsupported JSON type '{}': property '{}.{property}' has unsupported type '{}'",
                    ty.to_string().replace('@', ""),
                    owner.replace('@', ""),
                    leaf.to_string().replace('@', "")
                );
            }
        }
        let mut methods = Vec::new();
        for shape in shapes {
            if !invalid.contains_key(shape.name) && self.emitted.insert(shape.name.to_owned()) {
                methods.extend(adapters(
                    shape.loc,
                    shape.item,
                    &shape.fields,
                    &shape.getters,
                    &suffix(shape.name),
                    shape.object_init,
                ));
            }
        }
        files[file].classes[index].methods.extend(methods);
        Ok(())
    }
}

fn helper(ty: &Type, operation: &str) -> String {
    let (item, array) = split_array(ty);
    if let Some(name) = reader(item) {
        return match (operation, array) {
            ("#read", true) => format!("Read{}Array", name.strip_prefix("Get").unwrap()),
            ("#write", true) => "SerializeArray".to_owned(),
            _ => unreachable!(),
        };
    }
    let (Type::Class(name) | Type::Struct(name)) = item else {
        unreachable!()
    };
    format!(
        "{operation}{}{}",
        if array { "Array" } else { "" },
        suffix(name)
    )
}

fn adapters(
    loc: &Loc,
    item: Type,
    fields: &[(&str, &Type)],
    getters: &[(&str, &Type)],
    suffix: &str,
    object_init: bool,
) -> [Method; 10] {
    let reference = matches!(item, Type::Class(_));
    let array = Type::Array(Box::new(item.clone()));
    let element = Type::Class(JSON_ELEMENT.into());
    let expr = |kind| Expr {
        loc: loc.clone(),
        label: None,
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
    // A serializer null guard must never dispatch the user's Equals.
    let if_null = |name: &str, result| {
        stmt(S::If(
            expr(E::Binary(
                "ref==".into(),
                Box::new(var(name)),
                Box::new(expr(E::Null)),
            )),
            Box::new(ret(result)),
            None,
        ))
    };
    let method = |id: &str, param: Type, result, body| Method {
        hides_base: false,
        overload_priority: 0,
        contracts: vec![],
        loc: loc.clone(),
        name: id.into(),
        instance: false,
        external: false,
        ffi: None,
        is_async: false,
        access: Access::Public,
        dispatch: Dispatch::Normal,
        base_args: None,
        this_init: false,
        type_params: vec![],
        rules: vec![],
        ret: result,
        params: vec![(loc.clone(), param, "#value".into())],
        param_defaults: vec![],
        param_in: vec![],
        is_params: false,
        body: stmt(S::Block(body)),
        ..Default::default()
    };
    let mut parts = Vec::new();
    let mut arguments = Vec::new();
    let field_of = |id: &str, name: &str| expr(E::Member(Box::new(var(id)), name.into()));
    let equals = |lhs, rhs| expr(E::Binary("==".into(), Box::new(lhs), Box::new(rhs)));
    let mut serialize_body = vec![];
    let mut read = vec![];
    // Struct values have no null representation. EnumerateObject below
    // rejects JSON null with the same JsonException as any non-object root.
    if reference {
        serialize_body.push(if_null("#value", text("null")));
        read.push(stmt(S::If(
            equals(field_of("#value", "ValueKind"), text("Null")),
            Box::new(ret(expr(E::Null))),
            None,
        )));
    }
    let zero = || expr(E::Integer("0".into()));
    let next_depth = || {
        expr(E::Binary(
            "+".into(),
            Box::new(var("#depth")),
            Box::new(expr(E::Integer("1".into()))),
        ))
    };
    let depth_guard = || stmt(S::Expr(call("CheckDepth", vec![var("#depth")])));
    serialize_body.push(depth_guard());
    // Public computed getters are evaluated once on write. Only positional
    // properties contribute constructor arguments on read.
    for &(property, ty) in fields.iter().chain(getters) {
        // Names have already passed the identifier grammar and contain no
        // quotes, backslashes or control characters. Encode values through
        // the same primitive overloads as an explicit Serialize call.
        let member = field_of("#value", property);
        parts.push(expr(E::Binary(
            "+".into(),
            Box::new(text(&format!("\"{property}\":"))),
            Box::new(if reader(ty).is_some() {
                call("Serialize", vec![member])
            } else {
                call(&helper(ty, "#write"), vec![member, next_depth()])
            }),
        )));
    }
    let mut matches = vec![];
    for (i, &(property, ty)) in fields.iter().enumerate() {
        let slot = format!("#property{i}");
        read.push(stmt(S::Local(
            None,
            slot.clone(),
            expr(E::Default(Some(ty.clone()))),
        )));
        let value = field_of("#pair", "Value");
        let get = if let Some(name) = reader(ty) {
            expr(E::Invoke(Box::new(value), name.into(), vec![]))
        } else {
            call(&helper(ty, "#read"), vec![value])
        };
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
    let writer = |ty: Type, body| {
        let name = helper(&ty, "#write");
        let mut write = method(&name, ty.clone(), Type::String, body);
        write.access = Access::Private;
        write.params.push((loc.clone(), Type::Int, "#depth".into()));
        let wrapper = method(
            "Serialize",
            ty,
            Type::String,
            vec![ret(call(&name, vec![var("#value"), zero()]))],
        );
        (write, wrapper)
    };
    let (encode, serialize) = writer(item.clone(), serialize_body);
    let to_element = |ty| {
        method(
            "SerializeToElement",
            ty,
            element.clone(),
            vec![ret(call(
                "Deserialize",
                vec![call("Serialize", vec![var("#value")])],
            ))],
        )
    };
    // Check every occurrence in wire order. A later valid duplicate must
    // not hide an earlier conversion error. EnumerateObject checks the
    // root kind even when the positional constructor takes no arguments.
    let pairs = expr(E::Invoke(
        Box::new(var("#value")),
        "EnumerateObject".into(),
        vec![],
    ));
    read.push(stmt(S::ForEach(
        None,
        "#pair".into(),
        pairs,
        Box::new(stmt(S::Block(matches))),
    )));
    let construct_expr = if object_init {
        let inits: Vec<(String, Expr)> = fields
            .iter()
            .zip(arguments)
            .map(|(&(prop, _), val)| (prop.to_owned(), val))
            .collect();
        expr(E::NewInstance(item.clone(), vec![], inits))
    } else {
        expr(E::NewInstance(item.clone(), arguments, vec![]))
    };
    read.push(ret(construct_expr));
    // The scalar and array readers share a single JsonElement decoder.
    // Parse the input once, preserving the root's depth and size limits.
    let read_name = format!("#read{suffix}");
    let mut decode = method(&read_name, element.clone(), item.clone(), read);
    decode.access = Access::Private;
    let deserialize = method(
        &format!("Deserialize{suffix}"),
        Type::String,
        item.clone(),
        vec![ret(call(
            &read_name,
            vec![call("Deserialize", vec![var("#value")])],
        ))],
    );
    // One allocation for the output array. The ordinary index loop keeps
    // both arrays and partially constructed results rooted across GC polls.
    let map = |source: &str, ty: Type, convert: &str, write: bool| {
        let index = || var("#i");
        let length = || field_of(source, "Length");
        let at = |name| expr(E::Index(Box::new(var(name)), Box::new(index())));
        let assign = expr(E::Assign(
            Box::new(at("#result")),
            "=".into(),
            Box::new(call(
                convert,
                if write {
                    vec![at(source), next_depth()]
                } else {
                    vec![at(source)]
                },
            )),
        ));
        [
            stmt(S::Local(
                None,
                "#result".into(),
                expr(E::NewArray(Some(ty), Some(Box::new(length())), vec![])),
            )),
            stmt(S::For(
                Some(Box::new(stmt(S::Local(
                    Some(Type::Int),
                    "#i".into(),
                    expr(E::Integer("0".into())),
                )))),
                Some(expr(E::Binary(
                    "<".into(),
                    Box::new(index()),
                    Box::new(length()),
                ))),
                Some(expr(E::Increment(Box::new(index()), true, false))),
                Box::new(stmt(S::Expr(assign))),
            )),
        ]
    };
    let mut write_array = vec![if_null("#value", text("null")), depth_guard()];
    write_array.extend(map("#value", Type::String, &helper(&item, "#write"), true));
    write_array.push(ret(call(
        "Join",
        vec![text("["), var("#result"), text("]")],
    )));
    let mut read_array = vec![
        stmt(S::Local(
            None,
            "#items".into(),
            call("ReadElementArray", vec![var("#value")]),
        )),
        if_null("#items", expr(E::Null)),
    ];
    read_array.extend(map("#items", item.clone(), &read_name, false));
    read_array.push(ret(var("#result")));
    let (encode_array, serialize_array) = writer(array.clone(), write_array);
    let array_name = helper(&array, "#read");
    let mut decode_array = method(&array_name, element.clone(), array.clone(), read_array);
    decode_array.access = Access::Private;
    [
        encode,
        serialize,
        to_element(item),
        decode,
        deserialize,
        encode_array,
        serialize_array,
        to_element(array.clone()),
        decode_array,
        method(
            &format!("DeserializeArray{suffix}"),
            Type::String,
            array,
            vec![ret(call(
                &array_name,
                vec![call("Deserialize", vec![var("#value")])],
            ))],
        ),
    ]
}
