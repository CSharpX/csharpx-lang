//! Source signatures used to supply contextual lambda types. The normal
//! checker still resolves overloads and validates every generated call.
use super::*;

pub(super) fn plain(ty: &Type) -> &Type {
    if let Type::Annotated(item) = ty {
        plain(item)
    } else {
        ty
    }
}

pub(super) fn named(id: &str, args: Vec<Type>) -> Type {
    if args.is_empty() {
        Type::Struct(id.into())
    } else {
        Type::Generic(id.into(), args)
    }
}

pub(super) fn parts(ty: &Type) -> Option<(&str, &[Type])> {
    match plain(ty) {
        Type::Struct(s) | Type::Class(s) => Some((s, &[])),
        Type::Generic(s, args) => Some((crate::tuples::storage(s), args)),
        _ => None,
    }
}

pub(super) fn element(ty: &Type) -> Option<Type> {
    match plain(ty) {
        Type::Matrix(t, _) | Type::Array(t) => Some(*t.clone()),
        Type::Generic(n, p)
            if matches!(
                n.as_str(),
                stdlib::LIST
                    | stdlib::ILIST
                    | stdlib::ICOLLECTION
                    | stdlib::READONLY_LIST
                    | stdlib::READONLY_COLLECTION
                    | stdlib::HASH_SET
                    | stdlib::GENERIC_QUEUE
                    | stdlib::STACK
                    | stdlib::ORDERED
                    | stdlib::SEQUENCE
                    | stdlib::ITERATOR
                    | stdlib::ASYNC_SEQUENCE
                    | stdlib::ASYNC_ITERATOR
                    | stdlib::IMMUTABLE_ARRAY
            ) =>
        {
            p.first().cloned()
        }
        Type::Generic(n, p) if n == stdlib::LOOKUP => Some(named(stdlib::GROUPING, p.clone())),
        Type::Generic(n, p) if n == stdlib::GROUPING => p.get(1).cloned(),
        Type::Generic(n, p) if n == stdlib::DICTIONARY => Some(named(stdlib::PAIR, p.clone())),
        _ => None,
    }
}

pub(super) fn delegate(mut args: Vec<Type>, ret: Type) -> Type {
    let kind = if ret == Type::Void {
        "Action"
    } else {
        args.push(ret);
        "Func"
    };
    named(&format!("System.{kind}#{}", args.len()), args)
}

pub(super) fn builtin_signature(ty: &Type) -> Option<(Vec<Type>, Type)> {
    let (id, args) = parts(ty)?;
    let mut args = args.to_vec();
    let ret = match id.split_once('#')?.0 {
        "System.Func" => args.pop()?,
        "System.Action" => Type::Void,
        "System.Predicate" => Type::Bool,
        "System.Comparison" => {
            args.push(args.first()?.clone());
            Type::Int
        }
        _ => return None,
    };
    Some((args, ret))
}

pub(crate) fn substitute(ty: &Type, map: &HashMap<String, Type>) -> Type {
    match ty {
        Type::Struct(n) if map.contains_key(n) => map[n].clone(),
        Type::Generic(n, args) => named(n, args.iter().map(|t| substitute(t, map)).collect()),
        Type::Array(item) => Type::Array(Box::new(substitute(item, map))),
        Type::Pointer(item) => Type::Pointer(Box::new(substitute(item, map))),
        Type::Matrix(item, rank) => Type::Matrix(Box::new(substitute(item, map)), *rank),
        Type::Task(item) => Type::Task(Box::new(substitute(item, map))),
        Type::Annotated(item) => Type::Annotated(Box::new(substitute(item, map))),
        Type::ByRef(item, out) => Type::ByRef(Box::new(substitute(item, map)), *out),
        other => other.clone(),
    }
}

// A null type in a contextual delegate signature marks an output whose
// type will be inferred from a body, including a nested lambda's body.
pub(super) fn pending_output(ty: &Type) -> bool {
    match ty {
        Type::Null => true,
        Type::Generic(_, args) => args.iter().any(pending_output),
        _ => false,
    }
}

// A contextual return type can be supplied by the lambda body or a method
// group. Keep a user-defined delegate's identity and parameter ordering.
pub(super) fn with_return(ty: &Type, ret: &Type) -> Type {
    let Type::Generic(n, args) = plain(ty) else {
        return ty.clone();
    };
    named(
        n,
        args.iter()
            .map(|t| {
                if pending_output(t) {
                    ret.clone()
                } else {
                    t.clone()
                }
            })
            .collect(),
    )
}

pub(super) fn unresolved(ty: &Type, params: &[String], map: &HashMap<String, Type>) -> bool {
    match ty {
        Type::Struct(n) => params.contains(n) && !map.contains_key(n),
        Type::Generic(_, args) => args.iter().any(|t| unresolved(t, params, map)),
        Type::Array(t)
        | Type::Matrix(t, _)
        | Type::Task(t)
        | Type::Annotated(t)
        | Type::ByRef(t, _) => unresolved(t, params, map),
        _ => false,
    }
}

#[derive(Clone)]
pub(super) struct Signature {
    pub declaration_group: usize,
    pub is_override: bool,
    pub overload_priority: i32,
    pub params: Vec<Type>,
    pub param_names: Vec<String>,
    pub has_default: Vec<bool>,
    pub in_flags: Vec<bool>,
    pub is_params: bool,
    pub expanded: bool,
    pub result: Type,
    pub generics: Vec<String>,
    pub rules: Vec<ParameterRule>,
    pub instance: bool,
    pub extension: bool,
    pub depth: usize,
    pub access: Access,
}

impl Signature {
    pub fn formal(&self, p: usize) -> &Type {
        if self.expanded
            && p + 1 == self.params.len()
            && let Type::Array(item) = &self.params[p]
        {
            return item;
        }
        &self.params[p]
    }

    pub fn value_formal(&self, p: usize) -> &Type {
        let f = self.formal(p);
        if self.in_flags.get(p) == Some(&true)
            && let Type::ByRef(inner, false) = f
        {
            return inner;
        }
        f
    }
}

#[derive(Default)]
struct Shape {
    variance: Vec<Variance>,
    reference: bool,
    ref_like: bool,
    record: bool,
    immutable_fields: bool,
    constructor: bool,
    params: Vec<String>,
    bases: Vec<Type>,
    interface: bool,
    stored_fields: Vec<Type>,
    fields: HashMap<String, Type>,
    static_properties: HashMap<String, Type>,
    methods: HashMap<String, Vec<Signature>>,
    delegate: bool,
}

// Keep the evidence that led to a contextual type. An additional upper
// bound can narrow it even if the previous choice was already a base class.
pub(super) struct SourceBounds {
    fixed: HashMap<String, Type>,
    bounds: HashMap<String, Vec<(Type, Variance)>>,
}
impl SourceBounds {
    pub fn new(params: &[String], explicit: &[Type]) -> Self {
        Self {
            fixed: params
                .iter()
                .cloned()
                .zip(explicit.iter().cloned())
                .collect(),
            bounds: HashMap::new(),
        }
    }
}
impl std::ops::Deref for SourceBounds {
    type Target = HashMap<String, Type>;
    fn deref(&self) -> &Self::Target {
        &self.fixed
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    classes: HashMap<String, Shape>,
    linq_sites: HashMap<std::path::PathBuf, HashSet<(usize, usize)>>,
}

impl Catalog {
    pub(super) fn imports_linq(&self, loc: &Loc) -> bool {
        self.linq_sites
            .get(&loc.file)
            .is_some_and(|sites| sites.contains(&(loc.line, loc.column)))
    }

    pub fn new(files: &[File]) -> Self {
        let mut catalog = Self::default();
        let required = crate::ast::Class::required_types(files);
        // Classes are merged before the catalog is built. Number each
        // type once instead of cloning its name with every candidate.
        let mut declaration_group = 0;
        for f in files {
            if !f.linq_sites.is_empty() {
                catalog
                    .linq_sites
                    .entry(f.loc.file.clone())
                    .or_default()
                    .extend(f.linq_sites.iter().copied());
            }
            for s in &f.structs {
                declaration_group += 1;
                let mut methods: HashMap<_, Vec<_>> = HashMap::new();
                for member in s.record_members() {
                    let (params, param_names): (Vec<_>, Vec<_>) = member.params.into_iter().unzip();
                    methods
                        .entry(member.name.to_owned())
                        .or_default()
                        .push(Signature {
                            declaration_group,
                            is_override: false,
                            overload_priority: 0,
                            params,
                            param_names,
                            has_default: vec![],
                            in_flags: vec![],
                            is_params: false,
                            expanded: false,
                            result: member.result,
                            generics: vec![],
                            rules: vec![],
                            instance: true,
                            extension: false,
                            depth: 0,
                            access: Access::Public,
                        });
                }
                if s.record.is_none() {
                    let self_ty = if s.type_params.is_empty() {
                        Type::Struct(s.name.clone())
                    } else {
                        Type::Generic(
                            s.name.clone(),
                            s.type_params.iter().cloned().map(Type::Struct).collect(),
                        )
                    };
                    for (name, params, param_names, result) in [
                        ("<ctor>", vec![], vec![], Type::Void),
                        (
                            "Equals",
                            vec![self_ty],
                            vec!["other".to_owned()],
                            Type::Bool,
                        ),
                        ("GetHashCode", vec![], vec![], Type::Int),
                        ("ToString", vec![], vec![], Type::String),
                    ] {
                        methods.entry(name.to_owned()).or_default().push(Signature {
                            declaration_group,
                            is_override: false,
                            overload_priority: 0,
                            params,
                            param_names,
                            has_default: vec![],
                            in_flags: vec![],
                            is_params: false,
                            expanded: false,
                            result,
                            generics: vec![],
                            rules: vec![],
                            instance: true,
                            extension: false,
                            depth: 0,
                            access: Access::Public,
                        });
                    }
                }
                catalog.classes.insert(
                    s.name.clone(),
                    Shape {
                        ref_like: s.is_ref,
                        immutable_fields: true,
                        params: s.type_params.clone(),
                        bases: s.interfaces.iter().map(|(_, ty)| ty.clone()).collect(),
                        methods,
                        stored_fields: s.fields.iter().map(|(_, ty, _)| ty.clone()).collect(),
                        fields: s
                            .fields
                            .iter()
                            .map(|(_, ty, id)| (id.clone(), ty.clone()))
                            .collect(),
                        ..Shape::default()
                    },
                );
            }
            for c in &f.classes {
                declaration_group += 1;
                let mut shape = Shape {
                    variance: c.declared_variance(),
                    reference: true,
                    record: c.record,
                    immutable_fields: c
                        .fields
                        .iter()
                        .filter(|f| !f.is_static)
                        .all(|f| matches!(f.setter, Setter::Constructor | Setter::Init)),
                    constructor: c.constructible(&required),
                    params: c.type_params.clone(),
                    delegate: c.delegate,
                    bases: c.interfaces.iter().map(|(_, ty)| ty.clone()).collect(),
                    interface: c.interface,
                    stored_fields: c
                        .fields
                        .iter()
                        .filter(|f| !f.is_static)
                        .map(|f| f.ty.clone())
                        .collect(),
                    fields: c
                        .fields
                        .iter()
                        .filter(|f| !f.is_static)
                        .map(|f| (f.name.clone(), f.ty.clone()))
                        .collect(),
                    static_properties: c
                        .fields
                        .iter()
                        .filter(|f| f.is_static)
                        .map(|f| (f.name.clone(), f.ty.clone()))
                        .collect(),
                    ..Shape::default()
                };
                for m in &c.methods {
                    if m.name == "#init" || m.name == "#cctor" {
                        continue;
                    }
                    if let Some(id) = m.computed_property() {
                        if m.instance {
                            shape.fields.insert(id.to_owned(), m.ret.clone());
                        } else {
                            shape.static_properties.insert(id.to_owned(), m.ret.clone());
                        }
                        continue;
                    }
                    if m.computed_setter().is_some() {
                        continue;
                    }
                    shape
                        .methods
                        .entry(m.name.clone())
                        .or_default()
                        .push(Signature {
                            declaration_group,
                            is_override: matches!(
                                m.dispatch,
                                Dispatch::Override | Dispatch::SealedOverride
                            ),
                            overload_priority: m.overload_priority,
                            params: m.params.iter().map(|p| p.1.clone()).collect(),
                            param_names: (0..m.params.len())
                                .map(|idx| {
                                    crate::sema::effective_param_name(m, idx)
                                        .unwrap_or("")
                                        .to_owned()
                                })
                                .collect(),
                            has_default: (0..m.params.len())
                                .map(|idx| m.param_default(idx).is_some())
                                .collect(),
                            in_flags: m.param_in.clone(),
                            is_params: m.is_params,
                            expanded: false,
                            result: m.ret.clone(),
                            generics: m.type_params.clone(),
                            rules: m.rules.clone(),
                            instance: m.instance,
                            extension: m.extension,
                            depth: 0,
                            access: m.access,
                        });
                }
                if let Some(owner) = crate::ast::struct_owner(&c.name)
                    && let Some(value) = catalog.classes.get_mut(&owner)
                {
                    value.fields.extend(shape.fields.clone());
                    value
                        .static_properties
                        .extend(shape.static_properties.clone());
                    // Replace only matching synthesized signatures. A secondary
                    // constructor must not hide the implicit zero-argument one.
                    for (id, overloads) in &shape.methods {
                        let methods = value.methods.entry(id.clone()).or_default();
                        methods.retain(|old| !overloads.iter().any(|m| m.params == old.params));
                        methods.extend(overloads.iter().cloned());
                    }
                    shape.fields.clone_from(&value.fields);
                    shape.static_properties.clone_from(&value.static_properties);
                }
                catalog.classes.insert(c.name.clone(), shape);
            }
        }
        catalog
    }

    pub(super) fn transferable_value(&self, ty: &Type) -> bool {
        self.transferable_inner(plain(ty), &mut HashSet::new())
    }

    fn transferable_inner(&self, ty: &Type, visited: &mut HashSet<String>) -> bool {
        let ty = plain(ty);
        if ty.numeric() || matches!(ty, Type::Bool | Type::Char | Type::String | Type::Enum(_)) {
            return true;
        }
        if ty.span_view() || ty.byte_memory() {
            return false;
        }
        let Some((name, args)) = parts(ty) else {
            return false;
        };
        if matches!(
            name,
            stdlib::TIME_SPAN | stdlib::DATE_TIME | stdlib::DATE_TIME_OFFSET | stdlib::GUID
        ) {
            return true;
        }
        if name == stdlib::IMMUTABLE_ARRAY {
            return args.len() == 1 && self.transferable_inner(&args[0], visited);
        }
        let Some(shape) = self.classes.get(name) else {
            return false;
        };
        if shape.interface || shape.delegate || shape.ref_like {
            return false;
        }
        if shape.reference {
            if !shape.record || !shape.immutable_fields {
                return false;
            }
            for (other_name, other) in &self.classes {
                if other.reference
                    && other
                        .bases
                        .iter()
                        .any(|b| parts(b).is_some_and(|(bn, _)| bn == name))
                    && (!other.record
                        || !other.immutable_fields
                        || !visited.contains(other_name)
                            && !self.transferable_inner(&Type::Class(other_name.clone()), visited))
                {
                    return false;
                }
            }
        }
        let key = format!("{ty}");
        if !visited.insert(key) {
            return true;
        }
        let map: HashMap<String, Type> = shape
            .params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        if let Some(base) = shape.bases.first() {
            let sub_base = substitute(base, &map);
            if parts(&sub_base)
                .and_then(|(bn, _)| self.classes.get(bn))
                .is_some_and(|bs| !bs.interface)
                && !self.transferable_inner(&sub_base, visited)
            {
                return false;
            }
        }
        shape
            .stored_fields
            .iter()
            .all(|ft| self.transferable_inner(&substitute(ft, &map), visited))
    }

    // Source lookups may run before the inheritance graph has been checked.
    // Stop on a repeated declaration even if its type arguments keep growing.
    fn hierarchy<'a>(
        &'a self,
        owner: &Type,
    ) -> impl Iterator<Item = (&'a str, &'a Shape, HashMap<String, Type>)> {
        let mut next = Some(owner.clone());
        let mut seen = HashSet::new();
        std::iter::from_fn(move || {
            let ty = next.take()?;
            let (id, args) = parts(&ty)?;
            let (decl, shape) = self.classes.get_key_value(id)?;
            if seen.len() >= 128 || !seen.insert(id.to_owned()) {
                return None;
            }
            let map = shape
                .params
                .iter()
                .cloned()
                .zip(args.iter().cloned())
                .collect();
            if let Some(parent) = shape.bases.first()
                && let Some((name, _)) = parts(parent)
                && self.classes.get(name).is_some_and(|s| !s.interface)
            {
                let base = substitute(parent, &map);
                // Do not duplicate arguments exponentially along a malformed
                // chain. The specializer reports the type size diagnostic.
                if base.to_string().len() < 4096 {
                    next = Some(base);
                }
            }
            Some((decl.as_str(), shape, map))
        })
    }

    pub fn sequence_element(&self, ty: &Type) -> Option<Type> {
        element(ty).or_else(|| element(&self.projection(ty, stdlib::SEQUENCE)?))
    }

    fn projection(&self, ty: &Type, target: &str) -> Option<Type> {
        let mut found = None;
        // Follow inherited interfaces as well as the ordinary class chain.
        // IList<T> -> ICollection<T> -> IEnumerable<T> is one conversion.
        // Distinct instantiations in a diamond cannot supply a unique bound.
        let mut pending = vec![ty.clone()];
        let mut visited = HashSet::new();
        while let Some(current) = pending.pop() {
            for (_, shape, map) in self.hierarchy(&current) {
                for parent in &shape.bases {
                    let Some((owner, _)) = parts(parent) else {
                        continue;
                    };
                    if owner != target && !self.classes.get(owner).is_some_and(|s| s.interface) {
                        continue;
                    }
                    let concrete = substitute(parent, &map);
                    if owner != target {
                        if concrete.to_string().len() >= 4096 || visited.len() >= 128 {
                            return None;
                        }
                        if visited.insert(concrete.clone()) {
                            pending.push(concrete);
                        }
                        continue;
                    }
                    if found.as_ref().is_some_and(|other| other != &concrete) {
                        return None;
                    }
                    found = Some(concrete);
                }
            }
        }
        found
    }

    pub(super) fn reference(&self, ty: &Type) -> bool {
        ty.reference()
            || parts(ty).is_some_and(|(n, _)| self.classes.get(n).is_some_and(|s| s.reference))
    }

    fn position(&self, name: &str, index: usize) -> Variance {
        self.classes
            .get(name)
            .and_then(|s| s.variance.get(index))
            .copied()
            .unwrap_or_default()
    }

    // The source catalog precedes specialization. Compare nominal types
    // through their declared bases while keeping value arguments invariant.
    pub fn implicit(&self, from: &Type, to: &Type, depth: usize) -> bool {
        if *to == Type::ArrayBase && matches!(plain(from), Type::Array(_) | Type::Matrix(..)) {
            return true;
        }
        if from == to || to.view_of(from) || to.memory_of(from) {
            return true;
        }
        if *from == Type::Null {
            return self.reference(to) || matches!(parts(to), Some((stdlib::NULLABLE, _)));
        }
        if depth >= 128 {
            return false;
        }
        if let Some((stdlib::NULLABLE, [inner])) = parts(to) {
            let src = match parts(from) {
                Some((stdlib::NULLABLE, [from_inner])) => from_inner,
                _ => from,
            };
            return src == inner
                || crate::sema::widens(src, inner)
                || matches!(parts(inner), Some((name,_)) if crate::tuples::is_tuple(name))
                    && self.implicit(src, inner, depth + 1);
        }
        if let Some((target, [item])) = parts(to)
            && stdlib::list_interface(target)
            && let Type::Array(source) = plain(from)
        {
            return source.as_ref() == item
                || matches!(target, stdlib::READONLY_LIST | stdlib::READONLY_COLLECTION)
                    && self.reference(source)
                    && self.reference(item)
                    && self.implicit(source, item, depth + 1);
        }
        if let Some((stdlib::SEQUENCE, [item])) = parts(to)
            && let Some(source) = arguments::adapted_item(from)
        {
            return source == item
                || self.reference(source)
                    && self.reference(item)
                    && self.implicit(source, item, depth + 1);
        }
        let Some((source, original)) = parts(from) else {
            return common(Some(from.clone()), Some(to.clone())).as_ref() == Some(to);
        };
        let Some((target, args)) = parts(to) else {
            return false;
        };
        if crate::tuples::is_tuple(source) && crate::tuples::is_tuple(target) {
            return original.len() == args.len()
                && original
                    .iter()
                    .zip(args)
                    .all(|(a, b)| self.implicit(a, b, depth + 1));
        }
        if source != target {
            return self
                .projection(from, target)
                .is_some_and(|base| self.implicit(&base, to, depth + 1));
        }
        original.len() == args.len()
            && original.iter().zip(args).enumerate().all(|(i, (a, b))| {
                a == b
                    || self.reference(a)
                        && self.reference(b)
                        && match self.position(source, i) {
                            Variance::Out => self.implicit(a, b, depth + 1),
                            Variance::In => self.implicit(b, a, depth + 1),
                            Variance::Invariant => false,
                        }
            })
    }

    // Rule out known failures before choosing a lambda's input type.
    // The ordinary binder verifies every rule again after specialization,
    // including rules on opaque parameters in a surrounding generic method.
    pub fn satisfies(&self, sig: &Signature, map: &SourceBounds) -> bool {
        sig.rules.iter().all(|rule| {
            let Some(actual) = map.get(&rule.name) else {
                return true;
            };
            let shape = parts(actual).and_then(|(name, _)| self.classes.get(name));
            if parts(actual).is_some() && shape.is_none() {
                return true;
            }
            let reference = self.reference(actual);
            rule.reference.is_none_or(|required| required == reference)
                && (!rule.constructor || !reference || shape.is_some_and(|s| s.constructor))
                && rule.bounds.iter().all(|bound| {
                    if unresolved(bound, &sig.generics, map) {
                        return true;
                    }
                    let target = substitute(bound, map);
                    let target_is_iface = parts(&target)
                        .and_then(|(tn, _)| self.classes.get(tn))
                        .is_some_and(|s| s.interface);
                    target == *actual
                        || (reference || target_is_iface) && self.implicit(actual, &target, 0)
                })
        })
    }

    pub fn bind(
        &self,
        formal: &Type,
        actual: &Type,
        params: &[String],
        map: &mut SourceBounds,
        direction: Variance,
    ) {
        match (plain(formal), plain(actual)) {
            (Type::Struct(n), value) if params.contains(n) && *value != Type::Null => {
                let bounds = map.bounds.entry(n.clone()).or_default();
                let evidence = (value.clone(), direction);
                if bounds.contains(&evidence) {
                    return;
                }
                bounds.push(evidence);
                if let Some(fixed) = crate::generics::fix(bounds, |a, b| self.implicit(a, b, 0)) {
                    map.fixed.insert(n.clone(), fixed);
                } else {
                    map.fixed.remove(n);
                }
            }
            (Type::Matrix(a, r), Type::Matrix(b, s)) if r == s => {
                self.bind(a, b, params, map, Variance::Invariant)
            }
            (Type::Array(a), Type::Array(b)) | (Type::Task(a), Type::Task(b)) => {
                self.bind(a, b, params, map, Variance::Invariant)
            }
            (Type::ByRef(a, _), b) => self.bind(a, b, params, map, Variance::Invariant),
            (a @ Type::Generic(_, left), b) if a.span_view() => {
                if let Some(element) = a.infer_view_element(b, direction == Variance::Out) {
                    self.bind(&left[0], &element, params, map, Variance::Invariant);
                }
            }
            (Type::Generic(a, left), b) => {
                let Some((name, _)) = parts(b) else {
                    return;
                };
                let projected;
                let cand = if name == crate::tuples::storage(a) {
                    b
                } else if direction == Variance::Out {
                    projected = self.projection(b, a);
                    let Some(ref supertype) = projected else {
                        return;
                    };
                    supertype
                } else {
                    return;
                };
                let Some((_, right)) = parts(cand) else {
                    return;
                };
                for (i, (f, t)) in left.iter().zip(right).enumerate() {
                    let bound = if self.reference(t) {
                        direction.compose(self.position(a, i))
                    } else {
                        Variance::Invariant
                    };
                    self.bind(f, t, params, map, bound);
                }
            }
            _ => {}
        }
    }

    pub fn contextual(
        &self,
        formal: &Type,
        params: &[String],
        map: &HashMap<String, Type>,
    ) -> Option<Type> {
        if !unresolved(formal, params, map) {
            return Some(substitute(formal, map));
        }
        let (inputs, result) = self.signature(formal)?;
        if inputs.iter().any(|t| unresolved(t, params, map)) {
            return None;
        }
        if let Type::Struct(name) = plain(&result)
            && params.contains(name)
            && !map.contains_key(name)
        {
            let mut pending = map.clone();
            pending.insert(name.clone(), Type::Null);
            return Some(substitute(formal, &pending));
        }
        // A compound output such as Func<int, Box<U>> is inferred from
        // the full lambda body. The next bind() extracts its nested bounds.
        if builtin_signature(formal).is_some() && unresolved(&result, params, map) {
            // For a returned delegate, pass its already known inputs down
            // so the inner lambda can infer its own parameter types.
            let output = self.contextual(&result, params, map).unwrap_or(Type::Null);
            return Some(delegate(
                inputs.iter().map(|ty| substitute(ty, map)).collect(),
                output,
            ));
        }
        None
    }

    pub fn known(&self, id: &str) -> bool {
        self.classes.contains_key(id)
    }

    pub fn arity(&self, id: &str) -> usize {
        self.classes.get(id).map_or(0, |s| s.params.len())
    }

    pub fn signature(&self, ty: &Type) -> Option<(Vec<Type>, Type)> {
        if let Some(sig) = builtin_signature(ty) {
            return Some(sig);
        }
        let (id, _) = parts(ty)?;
        if !self.classes.get(id)?.delegate {
            return None;
        }
        let sig = self.methods(ty, "Invoke").into_iter().next()?;
        Some((sig.params, sig.result))
    }

    pub fn field(&self, owner: &Type, id: &str) -> Option<Type> {
        if id == "Memory"
            && matches!(plain(owner), Type::Struct(n) | Type::Class(n) if n == stdlib::BYTE_MEMORY_OWNER)
        {
            return Some(Type::Struct(stdlib::WRITABLE_MEMORY.into()));
        }
        if owner.span_view() || owner.byte_memory() {
            return match id {
                "Span" if owner.byte_memory() => Some(Type::Struct(
                    if owner.writable_memory() {
                        stdlib::WRITABLE_VIEW
                    } else {
                        stdlib::BYTE_VIEW
                    }
                    .into(),
                )),
                "Length" => Some(Type::Int),
                "IsEmpty" => Some(Type::Bool),
                _ => None,
            };
        }
        if let Some((class, _)) = parts(owner)
            && let Some((_, ty)) = stdlib::queue_property(class, id)
        {
            return Some(ty);
        }
        if (id == "Length" && *plain(owner) == Type::String)
            || (matches!(id, "Length" | "Rank")
                && matches!(
                    plain(owner),
                    Type::Array(_) | Type::Matrix(..) | Type::ArrayBase
                ))
        {
            return Some(Type::Int);
        }
        if id == "Result"
            && let Type::Task(t) = owner
        {
            return Some(*t.clone());
        }
        self.hierarchy(owner)
            .find_map(|(_, shape, map)| Some(substitute(shape.fields.get(id)?, &map)))
    }

    pub fn static_property(&self, owner: &Type, id: &str) -> Option<Type> {
        self.hierarchy(owner).find_map(|(_, shape, map)| {
            if let Some(prop) = shape.static_properties.get(id) {
                return Some(substitute(prop, &map));
            }
            shape.bases.iter().find_map(|base| {
                let iface = substitute(base, &map);
                let (iname, iargs) = parts(&iface)?;
                let ishape = self.classes.get(iname)?;
                if !ishape.interface {
                    return None;
                }
                let imap: HashMap<String, Type> = ishape
                    .params
                    .iter()
                    .cloned()
                    .zip(iargs.iter().cloned())
                    .collect();
                Some(substitute(ishape.static_properties.get(id)?, &imap))
            })
        })
    }

    pub fn base(&self, owner: &Type) -> Option<Type> {
        let (_, shape, map) = self.hierarchy(owner).next()?;
        let base = shape.bases.first()?;
        let (name, _) = parts(base)?;
        (!self.classes.get(name)?.interface).then(|| substitute(base, &map))
    }

    pub fn methods(&self, owner: &Type, id: &str) -> Vec<Signature> {
        self.overloads(owner, id, None)
    }

    // A derived declaration only hides applicable base overloads once
    // arity, constraints, argument conversions and lambda bodies are known.
    pub fn overloads(&self, owner: &Type, id: &str, caller: Option<&str>) -> Vec<Signature> {
        let mut result = vec![];
        let mut overrides: Vec<Signature> = vec![];
        for (depth, (decl, shape, map)) in self.hierarchy(owner).enumerate() {
            if depth > 0 && id == "<ctor>" {
                break;
            }
            let Some(methods) = shape.methods.get(id) else {
                continue;
            };
            for method in methods {
                if let Some(caller) = caller
                    && !method.access.visible()
                    && decl != caller
                    && !(method.access == Access::Protected
                        && self
                            .hierarchy(&Type::Struct(caller.into()))
                            .any(|(name, _, _)| name == decl))
                {
                    continue;
                }
                let mut sig = method.clone();
                sig.depth = depth;
                if !map.is_empty() {
                    let mut map = map.clone();
                    map.retain(|k, _| !sig.generics.contains(k));
                    for param in &mut sig.params {
                        *param = substitute(param, &map);
                    }
                    sig.result = substitute(&sig.result, &map);
                    for rule in &mut sig.rules {
                        for bound in &mut rule.bounds {
                            *bound = substitute(bound, &map);
                        }
                    }
                }
                // Associate overrides after substitution so Base<T>.F(T)
                // and Derived : Base<int>.F(int) identify the same slot.
                let same_slot = |other: &Signature| {
                    sig.instance == other.instance
                        && sig.params == other.params
                        && sig.generics.len() == other.generics.len()
                        && (0..sig.params.len()).all(|p| {
                            (sig.in_flags.get(p) == Some(&true))
                                == (other.in_flags.get(p) == Some(&true))
                        })
                };
                if sig.is_override {
                    if !overrides.iter().any(same_slot) {
                        overrides.push(sig);
                    }
                    continue;
                }
                if let Some(idx) = overrides.iter().position(same_slot) {
                    let visible = overrides.remove(idx);
                    sig.param_names = visible.param_names;
                    sig.has_default = visible.has_default;
                }
                result.push(sig);
            }
        }
        result
    }
}

pub(super) fn common(a: Option<Type>, b: Option<Type>) -> Option<Type> {
    match (a, b) {
        (Some(a), Some(b)) if a != b => {
            use Type::*;
            if a == Null || b.view_of(&a) || b.memory_of(&a) {
                return Some(b);
            }
            if b == Null || a.view_of(&b) || a.memory_of(&b) {
                return Some(a);
            }
            if let (Task(x), Task(y)) = (&a, &b)
                && (**x == Void || **y == Void)
            {
                return Some(Task(Box::new(Void)));
            }
            if let Some((stdlib::NULLABLE, [inner])) = parts(&b)
                && (a == *inner || crate::sema::widens(&a, inner))
            {
                return Some(b);
            }
            if let Some((stdlib::NULLABLE, [inner])) = parts(&a)
                && (b == *inner || crate::sema::widens(&b, inner))
            {
                return Some(a);
            }
            if let (Some((stdlib::NULLABLE, [x])), Some((stdlib::NULLABLE, [y]))) =
                (parts(&a), parts(&b))
            {
                if crate::sema::widens(x, y) {
                    return Some(b);
                }
                if crate::sema::widens(y, x) {
                    return Some(a);
                }
            }
            if crate::sema::widens(&a, &b) {
                Some(b)
            } else if crate::sema::widens(&b, &a) {
                Some(a)
            } else {
                None
            }
        }
        (a, b) => a.or(b),
    }
}
