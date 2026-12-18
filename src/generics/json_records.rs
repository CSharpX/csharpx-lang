//! Generate ordinary, statically checked JsonSerializer overloads after name
//! resolution. The generated reader calls the public positional constructor.
//! No runtime metadata or field offsets enter the JSON format.
use crate::ast::{
    Access, Class, Dispatch, Expr, ExprKind as E, File, Loc, Method, Stmt, StmtKind as S, Struct,
    Type,
};
use crate::stdlib::{JSON_ELEMENT, JSON_SERIALIZER};
use std::collections::HashMap;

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

// Closed generic types are requested while calls are rewritten, sometimes
// before the corresponding record body has been emitted. Register a contract
// at that point and append the overloads before the next binding pass.
#[derive(Default)]
pub(super) struct Contracts {
    serializer: Option<(usize, usize)>,
    names: HashMap<String, String>,
    getters: HashMap<String, Vec<(String, Type)>>,
    methods: Vec<Method>,
}

impl Contracts {
    pub(super) fn collect(files: &[File], templates: &[super::Template]) -> Self {
        let mut result = Self::default();
        for (file, f) in files.iter().enumerate() {
            if let Some(index) = f.classes.iter().position(|c| c.name == JSON_SERIALIZER) {
                result.serializer = Some((file, index));
                break;
            }
        }
        if result.serializer.is_none() {
            return result;
        }
        // Struct getters live in a separate method table. Index them before
        // specializing the record so declaration order cannot drop a getter.
        let generic = templates.iter().filter_map(|t| match &t.declaration {
            super::Declaration::Class(c) => Some(c),
            _ => None,
        });
        for class in files.iter().flat_map(|f| &f.classes).chain(generic) {
            for m in &class.methods {
                if m.access == Access::Public
                    && m.instance
                    && let Some(property) = m.computed_property()
                {
                    let owner =
                        crate::ast::struct_owner(&class.name).unwrap_or_else(|| class.name.clone());
                    result
                        .getters
                        .entry(owner)
                        .or_default()
                        .push((property.to_owned(), m.ret.clone()));
                }
            }
        }
        for file in files {
            for c in &file.classes {
                result.class(c, &c.name, &[]);
            }
            for s in &file.structs {
                result.structure(s, &s.name, &[]);
            }
        }
        result
    }

    pub(super) fn specialize(&mut self, decl: &super::Declaration, name: &str, args: &[Type]) {
        if self.serializer.is_none() || args.iter().any(Type::validation_witness) {
            return;
        }
        match decl {
            super::Declaration::Class(c) => self.class(c, name, args),
            super::Declaration::Struct(s) => self.structure(s, name, args),
            _ => {}
        }
    }

    fn class(&mut self, c: &Class, name: &str, args: &[Type]) {
        if c.record {
            let fields = c.fields.iter().map(|f| (f.name.as_str(), &f.ty));
            self.register(
                &c.loc,
                Type::Class(name.to_owned()),
                fields,
                &c.type_params,
                args,
            );
        }
    }

    fn structure(&mut self, s: &Struct, name: &str, args: &[Type]) {
        if s.record.is_some() {
            let fields = s.fields.iter().map(|(_, ty, id)| (id.as_str(), ty));
            self.register(
                &s.loc,
                Type::Struct(name.to_owned()),
                fields,
                &s.type_params,
                args,
            );
        }
    }

    fn register<'a>(
        &mut self,
        loc: &Loc,
        item: Type,
        fields: impl Iterator<Item = (&'a str, &'a Type)>,
        params: &[String],
        args: &'a [Type],
    ) {
        // Resolve only direct scalar parameters. Reject a whole contract
        // rather than silently dropping an unsupported property.
        let (Type::Class(name) | Type::Struct(name)) = &item else {
            unreachable!()
        };
        let fields: Vec<_> = fields
            .map(|(id, ty)| (id, resolve(ty, params, args)))
            .collect();
        let base = name.split_once('<').map_or(name.as_str(), |(base, _)| base);
        let getters = self.getters.get(base).map_or(&[][..], Vec::as_slice);
        if fields.iter().any(|(_, ty)| reader(ty).is_none())
            || getters
                .iter()
                .any(|(_, ty)| reader(resolve(ty, params, args)).is_none())
        {
            return;
        }
        // '#' cannot occur in source identifiers. Keep scalar and array
        // names distinct even for records named Row and RowArray.
        let suffix = format!("#{}", name.replace('.', "#"));
        self.names.insert(name.clone(), suffix.clone());
        self.methods
            .extend(adapters(loc, item, &fields, getters, &suffix));
    }

    pub(super) fn target(&self, name: &str, shape: &str) -> Option<String> {
        self.names
            .get(name)
            .map(|suffix| format!("{shape}{suffix}"))
    }

    pub(super) fn emit(&mut self, files: &mut [File]) {
        if let Some((file, index)) = self.serializer {
            files[file].classes[index].methods.append(&mut self.methods);
        }
    }
}

fn resolve<'a>(ty: &'a Type, params: &[String], args: &'a [Type]) -> &'a Type {
    let ty = match ty {
        Type::Annotated(inner) => inner.as_ref(),
        _ => ty,
    };
    if let Type::Struct(p) = ty
        && let Some(i) = params.iter().position(|param| param == p)
    {
        return &args[i];
    }
    ty
}

fn adapters(
    loc: &Loc,
    item: Type,
    fields: &[(&str, &Type)],
    getters: &[(String, Type)],
    suffix: &str,
) -> [Method; 7] {
    let reference = matches!(item, Type::Class(_));
    let array = Type::Array(Box::new(item.clone()));
    let element = Type::Class(JSON_ELEMENT.into());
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
    // Public computed getters are evaluated once on write. Only positional
    // properties contribute constructor arguments on read.
    for property in fields
        .iter()
        .map(|&(name, _)| name)
        .chain(getters.iter().map(|(name, _)| name.as_str()))
    {
        // Names have already passed the identifier grammar and contain no
        // quotes, backslashes or control characters. Encode values through
        // the same primitive overloads as an explicit Serialize call.
        let member = field_of("#value", property);
        parts.push(expr(E::Binary(
            "+".into(),
            Box::new(text(&format!("\"{property}\":"))),
            Box::new(call("Serialize", vec![member])),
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
    read.push(ret(expr(E::NewInstance(item.clone(), arguments, vec![]))));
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
    let map = |source: &str, ty: Type, convert: &str| {
        let index = || var("#i");
        let length = || field_of(source, "Length");
        let at = |name| expr(E::Index(Box::new(var(name)), Box::new(index())));
        let assign = expr(E::Assign(
            Box::new(at("#result")),
            "=".into(),
            Box::new(call(convert, vec![at(source)])),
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
    let mut write_array = vec![if_null("#value", text("null"))];
    write_array.extend(map("#value", Type::String, "Serialize"));
    write_array.push(ret(call(
        "Join",
        vec![text("["), var("#result"), text("]")],
    )));
    let mut read_array = vec![
        stmt(S::Local(
            None,
            "#items".into(),
            call("DeserializeElementArray", vec![var("#value")]),
        )),
        if_null("#items", expr(E::Null)),
    ];
    read_array.extend(map("#items", item.clone(), &read_name));
    read_array.push(ret(var("#result")));
    [
        serialize,
        to_element(item),
        decode,
        deserialize,
        method("Serialize", array.clone(), Type::String, write_array),
        to_element(array.clone()),
        method(
            &format!("DeserializeArray{suffix}"),
            Type::String,
            array,
            read_array,
        ),
    ]
}
