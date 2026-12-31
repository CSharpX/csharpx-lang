//! Keep declaration facts available before layouts are closed. The same
//! predicate filters method candidates and checks explicit type arguments.
use super::*;
use crate::ast::{ParameterRule, Variance};
use crate::functional::substitute;

#[derive(Default)]
pub(super) struct Facts {
    pub params: Vec<String>,
    pub bases: Vec<Type>,
    pub interface: bool,
    pub sealed: bool,
    pub constructor: bool,
    pub variance: Vec<Variance>,
    // Keep explicit class/struct bounds separate from the representation
    // used to expose a validation parameter's interface members.
    pub reference: Option<bool>,
    // Only instance fields matter. Classes, ref-like declarations and
    // unconstrained witnesses deliberately have no structural evidence.
    storage: Option<Vec<(String, Type)>>,
}

impl Template {
    pub(super) fn rules(&self) -> &[ParameterRule] {
        match &self.declaration {
            Declaration::Method { method, .. } => &method.rules,
            Declaration::Struct(s) => &s.rules,
            Declaration::Class(c) => &c.rules,
        }
    }
}

pub(super) fn parts(ty: &Type) -> Option<(&str, &[Type])> {
    match ty {
        Type::Struct(n) | Type::Class(n) => Some((n, &[])),
        Type::Generic(n, args) => Some((n, args)),
        _ => None,
    }
}

impl Class {
    // Overload filtering happens before inherited fields are flattened.
    // A required member on any base prevents satisfying a new() constraint.
    pub(crate) fn required_types(files: &[File]) -> HashSet<&str> {
        let classes = || files.iter().flat_map(|f| &f.classes);
        let mut required: HashSet<_> = classes()
            .filter(|c| c.fields.iter().any(|f| f.required))
            .map(|c| c.name.as_str())
            .collect();
        if required.is_empty() {
            return required;
        }
        let mut derived = HashMap::<_, Vec<_>>::new();
        for c in classes() {
            if let Some((_, ty)) = c.interfaces.first()
                && let Some((base, _)) = parts(ty)
            {
                derived.entry(base).or_default().push(c.name.as_str());
            }
        }
        let mut pending: Vec<_> = required.iter().copied().collect();
        while let Some(name) = pending.pop() {
            for &child in derived.get(name).into_iter().flatten() {
                if required.insert(child) {
                    pending.push(child);
                }
            }
        }
        required
    }

    pub(crate) fn constructible(&self, required: &HashSet<&str>) -> bool {
        let mut ctors = self
            .methods
            .iter()
            .filter(|m| m.name == "<ctor>")
            .peekable();
        !self.abstract_class
            && !self.interface
            && !self.static_class
            && !required.contains(self.name.as_str())
            && (ctors.peek().is_none()
                || ctors.any(|m| m.params.is_empty() && m.access == Access::Public))
    }
}

impl Expansion {
    pub(crate) fn parameter_constraint(&self, name: &str) -> Option<bool> {
        self.facts.get(name).and_then(|facts| facts.reference)
    }

    pub(super) fn index_bounds(&mut self, files: &[File]) -> Result<()> {
        let required = Class::required_types(files);
        for s in files.iter().flat_map(|f| &f.structs) {
            self.facts.insert(
                s.name.clone(),
                Facts {
                    params: s.type_params.clone(),
                    bases: s.interfaces.iter().map(|(_, t)| t.clone()).collect(),
                    interface: false,
                    sealed: true,
                    constructor: !s.is_ref,
                    variance: vec![],
                    reference: Some(false),
                    storage: (!s.is_ref).then(|| {
                        s.fields
                            .iter()
                            .map(|(_, ty, field)| (field.clone(), ty.clone()))
                            .collect()
                    }),
                },
            );
        }
        for c in files.iter().flat_map(|f| &f.classes) {
            self.facts.insert(
                c.name.clone(),
                Facts {
                    params: c.type_params.clone(),
                    bases: c.interfaces.iter().map(|(_, t)| t.clone()).collect(),
                    interface: c.interface,
                    sealed: c.sealed || c.static_class || c.delegate,
                    constructor: c.constructible(&required),
                    variance: c.declared_variance(),
                    reference: Some(true),
                    storage: None,
                },
            );
        }
        for file in files {
            for s in &file.structs {
                self.check_rules(&s.loc, &s.type_params, &s.rules)?;
            }
            for c in &file.classes {
                self.check_variance(c)?;
                self.check_rules(&c.loc, &c.type_params, &c.rules)?;
                for m in &c.methods {
                    if !m.rules.is_empty() {
                        let mut params = c.type_params.clone();
                        params.extend_from_slice(&m.type_params);
                        self.check_rules(&m.loc, &params, &m.rules)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn check_rules(&self, loc: &Loc, params: &[String], rules: &[ParameterRule]) -> Result<()> {
        for rule in rules {
            for (i, bound) in rule.bounds.iter().enumerate() {
                let Some((n, args)) = parts(bound) else {
                    bail!("{loc}: error CSXX2014: '{bound}' is not a class or interface constraint")
                };
                if params.iter().any(|p| p == n) && args.is_empty() {
                    // Detect cycles of parameter dependencies. Recursive
                    // constructed bounds such as ICompare<T> are valid.
                    let mut todo = vec![n];
                    let mut seen = HashSet::new();
                    while let Some(name) = todo.pop() {
                        ensure!(
                            name != rule.name,
                            "{loc}: error CSXX2014: circular type parameter constraint on '{name}'"
                        );
                        if !seen.insert(name) {
                            continue;
                        }
                        if let Some(r) = rules.iter().find(|r| r.name == name) {
                            for b in &r.bounds {
                                if let Type::Struct(x) = b {
                                    todo.push(x);
                                }
                            }
                        }
                    }
                    continue;
                }
                let Some(facts) = self.facts.get(n) else {
                    bail!("{loc}: error CSXX2014: unknown class or interface constraint '{bound}'")
                };
                ensure!(
                    facts.params.len() == args.len()
                        && !facts.sealed
                        && (facts.interface || (i == 0 && rule.reference.is_none())),
                    "{loc}: error CSXX2014: invalid class or interface constraint '{bound}'"
                );
            }
        }
        Ok(())
    }

    // Compare unspecialized forms. This is also used during validation, when
    // a constraint may itself be a constructed type containing a parameter.
    pub(super) fn derives_shape(&self, actual: &Type, bound: &Type) -> bool {
        // The hierarchy checker runs later. Limit total visits as well as
        // depth so malformed, branching cycles cannot grow exponentially.
        self.derives(actual, bound, 0, &mut 4096)
    }

    fn derives(&self, actual: &Type, bound: &Type, depth: usize, remaining: &mut usize) -> bool {
        if actual == bound {
            return true;
        }
        if depth >= 128 || *remaining == 0 {
            return false;
        }
        *remaining -= 1;
        let Some((name, args)) = parts(actual) else {
            return false;
        };
        let Some(facts) = self.facts.get(name) else {
            return false;
        };
        if facts.interface
            && let Some((dest, target)) = parts(bound)
            && name == dest
            && args.len() == target.len()
        {
            return args
                .iter()
                .zip(target)
                .zip(&facts.variance)
                .all(|((a, b), v)| {
                    a == b
                        || match v {
                            Variance::Out => self.derives(a, b, depth + 1, remaining),
                            Variance::In => self.derives(b, a, depth + 1, remaining),
                            Variance::Invariant => false,
                        }
                });
        }
        let map = facts
            .params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        facts.bases.iter().any(|base| {
            let b = substitute(base, &map);
            b.to_string().len() < 4096 && self.derives(&b, bound, depth + 1, remaining)
        })
    }

    // Pass evidence per type argument instead of recursively expanding generic
    // syntax trees. A bad argument matters only when an instance field uses it.
    // Bound the traversal even for cyclic declarations rejected later by layout.
    fn managed_path(
        &self,
        ty: &Type,
        bindings: &HashMap<String, Option<String>>,
        depth: usize,
        remaining: &mut usize,
    ) -> Option<String> {
        if *remaining == 0 || depth > 64 {
            return Some(" (recursive or excessive layout)".into());
        }
        *remaining -= 1;
        if crate::native_abi::unmanaged_scalar(ty)
            || ty.is_native_int()
            || matches!(ty, Type::Decimal | Type::Pointer(_))
        {
            return None;
        }
        let Some((name, args)) = parts(ty) else {
            return Some(format!(" ({ty})"));
        };
        if args.is_empty()
            && let Some(reason) = bindings.get(name)
        {
            return reason.clone();
        }
        let Some(facts) = self.facts.get(name) else {
            return Some(format!(" (unknown layout '{ty}')"));
        };
        let Some(fields) = &facts.storage else {
            return Some(format!(" ({ty})"));
        };
        if facts.params.len() != args.len() || name == crate::stdlib::NULLABLE {
            return Some(format!(" ({ty})"));
        }
        let mut nested = HashMap::new();
        for (param, arg) in facts.params.iter().zip(args) {
            nested.insert(
                param.clone(),
                self.managed_path(arg, bindings, depth + 1, remaining),
            );
        }
        for (field, ty) in fields {
            if let Some(path) = self.managed_path(ty, &nested, depth + 1, remaining) {
                return Some(format!(".{field}{path}"));
            }
        }
        None
    }

    pub(crate) fn violation(&self, id: usize, types: &[Type]) -> Option<String> {
        let t = &self.templates[id];
        if t.rules().is_empty() {
            return None;
        }
        let (_, _, params) = t.signature();
        let mut map: HashMap<_, _> = params
            .iter()
            .cloned()
            .zip(types.iter().map(|ty| self.shape(ty)))
            .collect();
        if let Declaration::Method { context, .. } = &t.declaration {
            for (p, ty) in context {
                map.entry(p.clone()).or_insert_with(|| self.shape(ty));
            }
        }
        for r in t.rules() {
            let idx = params.iter().position(|p| p == &r.name)?;
            let actual = &types[idx];
            let shape = &map[&r.name];
            let facts = parts(shape).and_then(|(n, _)| self.facts.get(n));
            let is_nullable = parts(shape).is_some_and(|(n, _)| n == crate::stdlib::NULLABLE);
            let value = !actual.reference()
                && !is_nullable
                && facts.is_none_or(|f| f.reference == Some(false));
            let fail = |bound: &str| {
                Some(format!(
                    "type argument '{actual}' does not satisfy '{0} : {bound}'",
                    r.name
                ))
            };
            if r.reference == Some(true) && !actual.reference() {
                return fail("class");
            }
            if r.unmanaged {
                if let Some(path) = self.managed_path(shape, &HashMap::new(), 0, &mut 4096) {
                    return Some(format!(
                        "type argument '{actual}' does not satisfy '{} : unmanaged' at {actual}{path}",
                        r.name
                    ));
                }
                if !value {
                    return fail("unmanaged");
                }
            }
            if r.reference == Some(false) && !value {
                return fail("struct");
            }
            if r.constructor && !(value || is_nullable || facts.is_some_and(|f| f.constructor)) {
                return fail("new()");
            }
            for b in &r.bounds {
                let bound = substitute(b, &map);
                if !self.derives_shape(shape, &bound) {
                    return fail(&bound.to_string());
                }
            }
        }
        None
    }

    // Build abstract reference witnesses for nominal constraints. Their base
    // lists make exactly the guaranteed members visible to the ordinary binder.
    // Opaque structs stand for unconstrained or value-type parameters.
    pub(super) fn witnesses(&mut self, id: usize, files: &mut [File]) -> Result<Vec<Type>> {
        let t = &self.templates[id];
        let (loc, _, params) = t.signature();
        let file = t.file;
        let loc = loc.clone();
        let mut names = params.to_vec();
        let rules = t.rules().to_vec();
        // Bounds inherited by overrides may already include substituted
        // receiver parameters. Distinguish the witnesses on each receiver
        // if its method can have receiver-specific nominal constraints.
        let mut owner = String::new();
        if let Declaration::Method { context, .. } = &t.declaration
            && !context.is_empty()
            && rules.iter().any(|r| !r.bounds.is_empty())
        {
            owner = format!("#{id}");
        }
        let mut types = vec![];
        for p in params {
            let name = format!("<{file}:{}:{}:{p}{owner}>", loc.line, loc.column);
            let reference = rules.iter().any(|r| {
                &r.name == p
                    && (r.reference == Some(true)
                        || (r.reference != Some(false) && !r.bounds.is_empty()))
            });
            types.push(if reference {
                Type::Class(name)
            } else {
                Type::Struct(name)
            });
        }
        let count = types.len();
        if let Declaration::Method { context, .. } = &t.declaration {
            for (name, ty) in context {
                names.push(name.clone());
                types.push(ty.clone());
            }
        }
        // Declare all markers and their open relationships before closing
        // any bound. I<T> where T : I<T> and F<T,U> where T : I<U>
        // both need the entire parameter list at the first request.
        let mut map = HashMap::new();
        for (p, t) in names.iter().zip(&types) {
            map.entry(p.clone()).or_insert_with(|| self.shape(t));
        }
        let mut fresh = vec![];
        for i in 0..count {
            let rule = rules.iter().find(|r| r.name == names[i]);
            let name = parts(&types[i]).unwrap().0.to_owned();
            if self.depths.insert(name.clone(), 0).is_some() {
                continue;
            }
            let bases = rule
                .into_iter()
                .flat_map(|r| &r.bounds)
                .map(|b| substitute(b, &map))
                .collect();
            self.facts.insert(
                name.clone(),
                Facts {
                    constructor: rule.is_some_and(|r| r.constructor),
                    reference: rule.and_then(|r| r.reference),
                    storage: rule.is_some_and(|r| r.unmanaged).then(Vec::new),
                    bases,
                    ..Facts::default()
                },
            );
            fresh.push((i, name, rule));
        }
        for (i, name, rule) in fresh {
            if types[i].reference() {
                let mut interfaces = vec![];
                self.classes.insert(name.clone());
                for bound in &rule.unwrap().bounds {
                    let mut b = bound.clone();
                    Rewrite::new(self, "", &names, &types).ty(&loc, &mut b)?;
                    if matches!(b, Type::Class(_)) {
                        interfaces.push((loc.clone(), b));
                    } else {
                        self.witness_bounds
                            .entry(name.clone())
                            .or_default()
                            .insert(b);
                    }
                }
                files[file].classes.push(Class {
                    loc: loc.clone(),
                    name: name.clone(),
                    delegate: false,
                    record: false,
                    com_import: None,
                    type_params: vec![],
                    rules: vec![],
                    interface: false,
                    static_class: false,
                    abstract_class: true,
                    sealed: false,
                    interfaces,
                    fields: vec![],
                    methods: vec![],
                    ..Default::default()
                });
            } else {
                let mut interfaces = vec![];
                if let Some(r) = rule {
                    for bound in &r.bounds {
                        let mut b = bound.clone();
                        Rewrite::new(self, "", &names, &types).ty(&loc, &mut b)?;
                        if matches!(b, Type::Class(_)) {
                            interfaces.push((loc.clone(), b));
                        } else {
                            self.witness_bounds
                                .entry(name.clone())
                                .or_default()
                                .insert(b);
                        }
                    }
                }
                files[file].structs.push(Struct {
                    loc: loc.clone(),
                    name: name.clone(),
                    unmanaged_witness: rule.is_some_and(|r| r.unmanaged),
                    readonly: false,
                    interfaces,
                    record: None,
                    stored_fields: vec![],
                    type_params: vec![],
                    rules: vec![],
                    fields: vec![],
                    ..Default::default()
                });
            }
        }
        types.truncate(count);
        Ok(types)
    }
}
