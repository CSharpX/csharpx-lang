//! Specialize generic declarations using argument types checked by the ordinary binder.
use crate::{
    ast::{Access, Class, File, Loc, Method, Struct, Type},
    sema,
};
use anyhow::{Result, anyhow, bail, ensure};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    mem,
};

mod constraints;
mod dispatch;
mod infer;
mod json_records;
mod variance;
pub(crate) use infer::{Evidence, Required, fix, more_specific};
mod rewrite;
#[cfg(test)]
mod tests;
use rewrite::Rewrite;

#[derive(serde::Serialize)]
enum Declaration {
    Method {
        class: usize,
        method: Box<Method>,
        context: Vec<(String, Type)>,
    },
    Struct(Struct),
    Class(Class),
}

#[derive(serde::Serialize)]
struct Template {
    file: usize,
    declaration: Declaration,
}

impl Template {
    fn signature(&self) -> (&Loc, &str, &[String]) {
        match &self.declaration {
            Declaration::Struct(s) => (&s.loc, &s.name, &s.type_params),
            Declaration::Class(c) => (&c.loc, &c.name, &c.type_params),
            Declaration::Method { method: m, .. } => (&m.loc, &m.name, &m.type_params),
        }
    }
}

// A generic class adds a separate scope for each closed receiver type.
struct MethodScope {
    parent: Option<String>,
    generic: HashMap<String, Vec<usize>>,
}

#[derive(Default)]
pub(crate) struct Expansion {
    templates: Vec<Template>,
    slot_shapes: HashMap<(String, usize, Vec<Type>), usize>,
    slot: HashMap<usize, usize>,
    dispatch: bool,
    facts: HashMap<String, constraints::Facts>,
    // A validation witness can be constrained to a parameter with no class
    // layout, e.g. the conversion T -> U in a method with "where T : U".
    pub(crate) witness_bounds: HashMap<String, HashSet<Type>>,
    scopes: HashMap<String, MethodScope>,
    type_templates: HashMap<String, usize>,
    // An inline record and its private method table share every closed
    // argument list, including validation witnesses for unused records.
    record_peers: HashMap<usize, usize>,
    classes: HashSet<String>,
    static_classes: HashSet<String>,
    pub(crate) ref_structs: HashSet<String>,
    record_types: HashSet<String>,
    pub(super) json_struct_types: HashSet<String>,
    immutable_shapes: HashMap<String, (Vec<String>, Vec<Type>)>,
    json_records: json_records::Contracts,
    // Concrete type names and their type argument nesting depth.
    depths: HashMap<String, usize>,
    instances: HashMap<(usize, Vec<Type>), String>,
    closed: HashMap<String, (usize, Vec<Type>)>,
    pending: VecDeque<(usize, Vec<Type>, String)>,
}

#[allow(dead_code)]
pub fn check(files: Vec<File>, mode: sema::Mode) -> Result<crate::hir::Program> {
    check_with_profile(files, mode, crate::ast::MemoryProfile::Managed)
}

pub fn check_with_profile(
    files: Vec<File>,
    mode: sema::Mode,
    memory_profile: crate::ast::MemoryProfile,
) -> Result<crate::hir::Program> {
    check_instances(files, mode, memory_profile, &|_| Ok(()))
}

// Observe typed instantiations after ordinary overload resolution and before
// the compiler creates witnesses for validating unused generic declarations.
pub(crate) fn check_instances(
    mut files: Vec<File>,
    mode: sema::Mode,
    memory_profile: crate::ast::MemoryProfile,
    observe: &dyn Fn(&Expansion) -> Result<()>,
) -> Result<crate::hir::Program> {
    let mut expansion = crate::cache::measured("generics", || expand(&mut files))?;
    if expansion.templates.is_empty() {
        return crate::cache::measured("check", || {
            sema::check_with_profile(files, mode, &expansion, memory_profile)
        });
    }
    let program = expansion.bind(&mut files, mode, memory_profile)?;
    observe(&expansion)?;
    expansion.validate(files)?;
    Ok(program)
}

// Device entry points have no enclosing generic type or host dependencies.
// Substitute the complete AST, including pointer targets, locals and typeof.
pub(crate) fn specialize_device(method: &Method, types: &[Type]) -> Result<Method> {
    ensure!(
        !types.is_empty() && method.type_params.len() == types.len(),
        "unexpected number of device type arguments"
    );
    let mut result = method.clone();
    Rewrite::new(
        &mut Expansion::default(),
        "Kernels",
        &method.type_params,
        types,
    )
    .constraints(&method.rules)
    .method(&mut result)?;
    result.rules.clear();
    result.type_params.clear();
    Ok(result)
}

fn expand(files: &mut [File]) -> Result<Expansion> {
    let mut expansion = Expansion::collect(files)?;
    expansion.json_records = json_records::Contracts::collect(files);
    for file in files.iter_mut() {
        let top_owner = if file
            .classes
            .iter()
            .any(|c| c.name == crate::ast::TOP_LEVEL_CLASS)
        {
            crate::ast::TOP_LEVEL_CLASS
        } else {
            ""
        };
        let mut global = Rewrite::new(&mut expansion, top_owner, &[], &[]);
        for s in &mut file.structs {
            global.fields(s)?;
        }
        for stmt in &mut file.top_level {
            global.stmt(stmt)?;
        }
        for class in &mut file.classes {
            let mut rw = Rewrite::new(&mut expansion, &class.name, &[], &[]);
            if let Some(com) = &mut class.com_import
                && let Some(cc) = &mut com.coclass
            {
                rw.ty(&class.loc, cc)?;
            }
            rw.members(&mut class.interfaces, &mut class.fields, &mut class.methods)?;
        }
    }
    expansion.emit(files)?;
    Ok(expansion)
}

fn simple_name(name: &str) -> &str {
    let last = name.rsplit_once('.').map_or(name, |(_, last)| last);
    last.split_once("#arity")
        .map_or(last, |(original, _)| original)
}

impl Expansion {
    // Only the first identifier of a dotted call can be shadowed by a
    // method. The regular binder handles all candidate and argument checks.
    // Open templates, including unused overloads, affect inference even
    // when the current round emits the very same closed signatures.
    pub(crate) fn dependencies(&self) -> Option<Vec<u8>> {
        let mut instances = self
            .instances
            .iter()
            .map(|entry| postcard::to_allocvec(&entry))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        instances.sort_unstable();
        postcard::to_allocvec(&(&self.templates, instances)).ok()
    }

    pub(crate) fn static_class_exists(&self, ty: &Type) -> bool {
        matches!(ty, Type::Class(name) | Type::Struct(name) if self.static_classes.contains(name))
    }

    pub(crate) fn has_open_member(&self, owner: &str, member: &str) -> bool {
        let getter = crate::ast::getter_name(member);
        if self.methods(owner, member).next().is_some()
            || self.methods(owner, &getter).next().is_some()
        {
            return true;
        }
        if let Some(&id) = self.type_templates.get(owner) {
            match &self.templates[id].declaration {
                Declaration::Class(c) => {
                    return c.fields.iter().any(|f| f.name == member)
                        || c.methods
                            .iter()
                            .any(|m| m.name == member || m.name == getter);
                }
                Declaration::Struct(s) => {
                    if s.fields.iter().any(|(_, _, f)| f == member)
                        || s.record_members().iter().any(|m| m.name == member)
                    {
                        return true;
                    }
                    if let Some(&peer) = self.record_peers.get(&id)
                        && let Declaration::Class(c) = &self.templates[peer].declaration
                    {
                        return c.fields.iter().any(|f| f.name == member)
                            || c.methods
                                .iter()
                                .any(|m| m.name == member || m.name == getter);
                    }
                }
                Declaration::Method { .. } => {}
            }
        }
        false
    }

    fn shadows(&self, loc: &Loc, class: &str, name: &str) -> Result<bool> {
        let owner = class.split_once('<').map_or(class, |(base, _)| base);
        let chain = std::iter::successors(Some(owner), |owner| {
            self.scopes.get(*owner)?.parent.as_deref()
        });
        for (depth, owner) in chain.enumerate() {
            ensure!(
                depth < 128,
                "{loc}: error CSXX2020: cyclic or excessively deep inheritance at '{owner}'"
            );
            if self
                .methods(owner, name)
                .any(|(_, m)| depth == 0 || m.access != Access::Private)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // Collect declarations from every file first so forward references and
    // cross-project references follow the same rules.
    fn collect(files: &mut [File]) -> Result<Self> {
        let mut this = Self::default();
        this.index_bounds(files)?;
        let mut opted_in_json_structs = HashSet::new();
        for (_, j_ty) in files
            .iter()
            .flat_map(|f| &f.classes)
            .flat_map(|c| &c.json_serializable)
        {
            let mut inner = j_ty;
            while let Type::Array(elem) = inner {
                inner = elem;
            }
            if let Type::Struct(name) = inner {
                opted_in_json_structs.insert(name.clone());
            }
        }
        let mut changed = !opted_in_json_structs.is_empty();
        while changed {
            changed = false;
            for s in files.iter().flat_map(|f| &f.structs) {
                if opted_in_json_structs.contains(&s.name) {
                    for (_, fty, _) in &s.fields {
                        let mut inner = fty;
                        while let Type::Array(elem) = inner {
                            inner = elem;
                        }
                        if let Type::Struct(child) = inner
                            && opted_in_json_structs.insert(child.clone())
                        {
                            changed = true;
                        }
                    }
                }
            }
        }
        let mut declared = HashSet::new();
        for file in files.iter() {
            this.record_types.extend(
                file.classes
                    .iter()
                    .filter(|c| c.record)
                    .map(|c| c.name.clone()),
            );
            this.record_types.extend(
                file.structs
                    .iter()
                    .filter(|s| s.record.is_some())
                    .map(|s| s.name.clone()),
            );
            this.json_struct_types.extend(
                file.structs
                    .iter()
                    .filter(|s| {
                        s.record.is_none()
                            && opted_in_json_structs.contains(&s.name)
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
                                        *acc == crate::ast::Access::Public
                                            && *set == crate::ast::Setter::Public
                                    })))
                    })
                    .map(|s| s.name.clone()),
            );
        }
        let all_classes: HashMap<&str, &Class> = files
            .iter()
            .flat_map(|f| &f.classes)
            .map(|c| (c.name.as_str(), c))
            .collect();
        let mut derived_map: HashMap<&str, Vec<&str>> = HashMap::new();
        for c in all_classes.values() {
            if let Some((_, base)) = c.interfaces.first()
                && let Some((bn, _)) = constraints::parts(base)
                && all_classes.get(bn).is_some_and(|bc| !bc.interface)
            {
                derived_map.entry(bn).or_default().push(c.name.as_str());
            }
        }
        for c in all_classes.values() {
            if !c.record {
                continue;
            }
            let mut ok = true;
            let mut all_fields = Vec::new();
            let mut stack = vec![c.name.as_str()];
            let mut seen_sub = HashSet::new();
            while let Some(cur_name) = stack.pop() {
                if !seen_sub.insert(cur_name) {
                    continue;
                }
                let Some(cur) = all_classes.get(cur_name) else {
                    continue;
                };
                if !cur.record
                    || cur.fields.iter().filter(|f| !f.is_static).any(|f| {
                        !matches!(
                            f.setter,
                            crate::ast::Setter::Constructor | crate::ast::Setter::Init
                        )
                    })
                {
                    ok = false;
                    break;
                }
                all_fields.extend(
                    cur.fields
                        .iter()
                        .filter(|f| !f.is_static)
                        .map(|f| f.ty.clone()),
                );
                if let Some(subs) = derived_map.get(cur_name) {
                    stack.extend(subs.iter().copied());
                }
            }
            let mut anc = c
                .interfaces
                .first()
                .and_then(|(_, b)| constraints::parts(b).map(|(n, _)| n));
            let mut seen_anc = HashSet::new();
            while let Some(an) = anc {
                if !seen_anc.insert(an) {
                    break;
                }
                let Some(ac) = all_classes.get(an) else {
                    break;
                };
                if ac.interface {
                    break;
                }
                if !ac.record
                    || ac.fields.iter().filter(|f| !f.is_static).any(|f| {
                        !matches!(
                            f.setter,
                            crate::ast::Setter::Constructor | crate::ast::Setter::Init
                        )
                    })
                {
                    ok = false;
                    break;
                }
                all_fields.extend(
                    ac.fields
                        .iter()
                        .filter(|f| !f.is_static)
                        .map(|f| f.ty.clone()),
                );
                anc = ac
                    .interfaces
                    .first()
                    .and_then(|(_, b)| constraints::parts(b).map(|(n, _)| n));
            }
            if ok {
                this.immutable_shapes
                    .insert(c.name.clone(), (c.type_params.clone(), all_fields));
            }
        }
        for s in files.iter().flat_map(|f| &f.structs) {
            if s.is_ref {
                this.ref_structs.insert(s.name.clone());
                continue;
            }
            let builtin_immutable = matches!(
                s.name.as_str(),
                crate::stdlib::NULLABLE
                    | crate::stdlib::OPTION
                    | crate::stdlib::RESULT
                    | crate::stdlib::PAIR
                    | crate::stdlib::TIME_SPAN
                    | crate::stdlib::DATE_TIME
                    | crate::stdlib::DATE_TIME_OFFSET
                    | crate::stdlib::GUID
            );
            if !Type::span_layout(&s.name)
                && !matches!(
                    s.name.as_str(),
                    crate::stdlib::MEMORY
                        | crate::stdlib::READONLY_MEMORY
                        | crate::stdlib::WRITABLE_MEMORY
                        | crate::stdlib::BYTE_MEMORY
                )
                && (builtin_immutable
                    || s.readonly
                    || s.record == Some(crate::ast::RecordStruct::ReadOnly))
            {
                this.immutable_shapes.insert(
                    s.name.clone(),
                    (
                        s.type_params.clone(),
                        s.fields.iter().map(|(_, ty, _)| ty.clone()).collect(),
                    ),
                );
            }
        }
        let classes: HashSet<_> = files
            .iter()
            .flat_map(|file| &file.classes)
            .filter(|c| !c.interface && !c.static_class)
            .map(|c| c.name.clone())
            .collect();
        for (i, file) in files.iter_mut().enumerate() {
            for s in mem::take(&mut file.structs) {
                ensure!(
                    declared.insert(s.name.clone())
                        && !matches!(s.name.as_str(), "System" | "Console" | "var"),
                    "{}: error CSXX2002: conflicting type '{}'",
                    s.loc,
                    s.name
                );
                if s.type_params.is_empty() {
                    this.depths.insert(s.name.clone(), 0);
                    file.structs.push(s);
                    continue;
                }
                for (loc, _, name) in &s.fields {
                    ensure!(
                        !s.type_params.contains(name),
                        "{loc}: error CSXX2002: conflicting field '{name}'"
                    );
                }
                this.type_templates
                    .insert(s.name.clone(), this.templates.len());
                this.templates.push(Template {
                    file: i,
                    declaration: Declaration::Struct(s),
                });
            }
            for class in mem::take(&mut file.classes) {
                ensure!(
                    declared.insert(class.name.clone()),
                    "{}: error CSXX2002: conflicting type '{}'",
                    class.loc,
                    class.name
                );
                ensure!(
                    !matches!(class.name.as_str(), "System" | "Console" | "var"),
                    "{}: error CSXX2002: conflicting type '{}'",
                    class.loc,
                    class.name
                );
                // Only a class in the first base-list position participates
                // in static method lookup. Implemented interfaces never do.
                let parent = match class.interfaces.first() {
                    Some((_, Type::Struct(name) | Type::Class(name) | Type::Generic(name, _)))
                        if classes.contains(name) =>
                    {
                        Some(name.clone())
                    }
                    _ => None,
                };
                this.scopes
                    .entry(class.name.clone())
                    .or_insert_with(|| MethodScope {
                        parent,
                        generic: HashMap::new(),
                    });
                if !class.type_params.is_empty() {
                    ensure!(
                        class.methods.iter().all(|m| !m.external),
                        "{}: error CSXX2014: generic classes cannot contain extern methods",
                        class.loc
                    );
                    for method in &class.methods {
                        ensure!(
                            !class.type_params.contains(&method.name),
                            "{}: error CSXX2002: conflicting method '{}'",
                            method.loc,
                            method.name
                        );
                    }
                    for field in &class.fields {
                        ensure!(
                            !class.type_params.contains(&field.name),
                            "{}: error CSXX2002: conflicting field '{}'",
                            field.loc,
                            field.name
                        );
                    }
                    this.type_templates
                        .insert(class.name.clone(), this.templates.len());
                    this.templates.push(Template {
                        file: i,
                        declaration: Declaration::Class(class),
                    });
                    continue;
                }
                if class.static_class {
                    this.static_classes.insert(class.name.clone());
                } else {
                    this.depths.insert(class.name.clone(), 0);
                    this.classes.insert(class.name.clone());
                }
                let mut class = class;
                this.collect_methods(i, file.classes.len(), &mut class, &[], &[])?;
                file.classes.push(class);
            }
        }
        for (id, template) in this.templates.iter().enumerate() {
            if !matches!(template.declaration, Declaration::Method { .. }) {
                let (loc, name, params) = template.signature();
                Self::check_params(loc, name, params)?;
            }
            if let Declaration::Struct(s) = &template.declaration
                && let Some(&table) = this
                    .type_templates
                    .get(&crate::ast::struct_members(&s.name))
            {
                this.record_peers.insert(id, table);
                this.record_peers.insert(table, id);
            }
        }
        Ok(this)
    }

    fn check_params(loc: &Loc, name: &str, params: &[String]) -> Result<()> {
        let mut seen = HashSet::new();
        for p in params {
            ensure!(
                seen.insert(p) && p != "var" && p != simple_name(name),
                "{loc}: error CSXX2014: duplicate or unsupported type parameter '{p}'"
            );
        }
        Ok(())
    }

    fn collect_methods(
        &mut self,
        file: usize,
        index: usize,
        class: &mut Class,
        params: &[String],
        types: &[Type],
    ) -> Result<()> {
        let mut signatures = HashSet::new();
        for method in mem::take(&mut class.methods) {
            if method.type_params.is_empty() {
                class.methods.push(method);
                continue;
            }
            let mut map = HashMap::new();
            for (p, t) in params.iter().zip(types) {
                if !method.type_params.contains(p) {
                    map.insert(p.clone(), self.shape(t));
                }
            }
            let signature = infer::signature(&method, &map);
            let name = &method.name;
            Self::check_params(&method.loc, name, &method.type_params)?;
            ensure!(
                name != simple_name(class.name.split('<').next().unwrap())
                    && signatures.insert(signature.clone()),
                "{}: error CSXX2002: conflicting method '{name}'",
                method.loc
            );
            self.dispatch |= class.interface || method.dispatch != crate::ast::Dispatch::Normal;
            let slot = self.slot_shapes.len();
            let canonical = *self.slot_shapes.entry(signature).or_insert(slot);
            self.slot.insert(self.templates.len(), canonical);
            let scope = self
                .scopes
                .entry(class.name.clone())
                .or_insert_with(|| MethodScope {
                    parent: None,
                    generic: HashMap::new(),
                });
            scope
                .generic
                .entry(name.clone())
                .or_default()
                .push(self.templates.len());
            let context = params.iter().cloned().zip(types.iter().cloned()).collect();
            self.templates.push(Template {
                file,
                declaration: Declaration::Method {
                    class: index,
                    method: Box::new(method),
                    context,
                },
            });
        }
        Ok(())
    }

    // Record a signature before visiting its body. Direct and mutual recursion
    // then reuse the same instance, without a recursive walk of declarations.
    fn request(&mut self, id: usize, types: Vec<Type>, loc: &Loc) -> Result<String> {
        let key = (id, types);
        if let Some(name) = self.instances.get(&key) {
            return Ok(name.clone());
        }
        let template = &self.templates[id];
        let (_, base, params) = template.signature();
        ensure!(
            params.len() == key.1.len(),
            "{loc}: error CSXX2014: '{base}' expects {} type arguments",
            params.len()
        );
        ensure!(
            !key.1.iter().any(|t| self.contains_ref_like(t)),
            "{loc}: error CSXX2028: a span or ref struct cannot be used as a generic type argument"
        );
        if matches!(base, crate::stdlib::SPAN | crate::stdlib::READONLY_SPAN) {
            let item = &key.1[0];
            ensure!(
                self.is_valid_span_element(item),
                "{loc}: error CSXX2028: unsupported span element '{item}'; Span<T> requires a non-ref value type (struct, enum, or scalar)"
            );
        }
        if matches!(base, crate::stdlib::VECTOR128 | crate::stdlib::VECTOR256) {
            let item = &key.1[0];
            let valid_lane = matches!(
                item,
                Type::Byte
                    | Type::SByte
                    | Type::Short
                    | Type::UShort
                    | Type::Int
                    | Type::UInt
                    | Type::Long
                    | Type::ULong
                    | Type::Float
                    | Type::Double
            ) || item.validation_witness();
            ensure!(
                valid_lane,
                "{loc}: error CSXX2014: unsupported SIMD lane type '{item}' for '{base}<T>'; supported lane types are byte, sbyte, short, ushort, int, uint, long, ulong, float, and double"
            );
        }
        if base == crate::stdlib::NATIVE_BUFFER {
            let item = &key.1[0];
            ensure!(
                item.span_scalar(),
                "{loc}: error CSXX2028: unsupported NativeBuffer element '{item}'. Use bool, char, sbyte, byte, short, ushort, int, uint, long, ulong, float, double or decimal"
            );
        }
        if base == crate::stdlib::VALUE_TASK
            && let Some(item) = key.1.first()
        {
            ensure!(
                !(item.native_buffer() || item.native_arena()),
                "{loc}: error CSXX2024: inline ValueTask<{item}> would copy a native owner. Use Task<{item}> and take its result once"
            );
        }
        if let Some(reason) = self.violation(id, &key.1) {
            bail!("{loc}: error CSXX2014: {reason}");
        }
        if crate::stdlib::is_queue(base) {
            // Unused open bodies are checked against compiler-only witness
            // types. The actual element is rechecked at specialization.
            let item = &key.1[0];
            ensure!(
                item.native_buffer()
                    || item.native_arena()
                    || self.is_immutable_payload(item, &mut HashSet::new()),
                "{loc}: error CSXX2027: {base}<{item}> requires a scalar, enum, string, T?, readonly struct or immutable record element"
            );
        }
        // Nested types can grow even if the number of templates is small.
        // Bound depth (Box<T>), spelling size (Pair<T,T>) and permutations.
        ensure!(
            self.instances.len() < 4096,
            "{loc}: error CSXX2014: generic specialization limit exceeded"
        );
        let mut depth = 1;
        let mut name = format!("{base}<");
        for (i, ty) in key.1.iter().enumerate() {
            if i > 0 {
                name.push_str(", ");
            }
            depth = depth.max(1 + self.spell(ty, &mut name, loc)?);
            ensure!(
                depth <= 64 && name.len() < 4096,
                "{loc}: error CSXX2014: generic type exceeds nesting or size limit"
            );
        }
        name.push('>');
        if matches!(template.declaration, Declaration::Method { .. }) {
            // An overload such as F<T>(T) can have the same closed signature
            // as F<T>(int). Preserve template identity through specialization.
            name.push_str(&format!("#{}", self.slot[&id]));
        } else {
            self.depths.insert(name.clone(), depth);
            self.closed.insert(name.clone(), key.clone());
        }
        if let Declaration::Struct(s) = &template.declaration
            && s.is_ref
        {
            self.ref_structs.insert(name.clone());
        }
        if let Declaration::Class(class) = &template.declaration {
            if class.static_class {
                self.static_classes.insert(name.clone());
            } else {
                self.classes.insert(name.clone());
            }
        }
        self.pending.push_back((id, key.1.clone(), name.clone()));
        if let Some(&peer) = self.record_peers.get(&id) {
            // Intern the first half before requesting its partner.
            self.instances.insert(key.clone(), name.clone());
            self.request(peer, key.1, loc)?;
        } else {
            self.instances.insert(key, name.clone());
        }
        Ok(name)
    }

    fn emit(&mut self, files: &mut [File]) -> Result<()> {
        loop {
            while let Some((id, types, name)) = self.pending.pop_front() {
                let t = &self.templates[id];
                let file = &mut files[t.file];
                match &t.declaration {
                    Declaration::Struct(s) => {
                        let mut s = s.clone();
                        s.name = name;
                        let params = mem::take(&mut s.type_params);
                        Rewrite::new(self, "", &params, &types)
                            .constraints(&s.rules)
                            .fields(&mut s)?;
                        file.structs.push(s);
                    }
                    Declaration::Class(c) => {
                        let mut class = c.clone();
                        class.name = name;
                        let params = mem::take(&mut class.type_params);
                        self.collect_methods(
                            t.file,
                            file.classes.len(),
                            &mut class,
                            &params,
                            &types,
                        )?;
                        Rewrite::new(self, &class.name, &params, &types)
                            .constraints(&class.rules)
                            .members(
                                &mut class.interfaces,
                                &mut class.fields,
                                &mut class.methods,
                            )?;
                        file.classes.push(class);
                    }
                    Declaration::Method {
                        class,
                        method,
                        context,
                    } => {
                        let class = &mut file.classes[*class];
                        let mut method = Method::clone(method);
                        method.name = name;
                        let mut params = mem::take(&mut method.type_params);
                        let mut types = types;
                        let method_arity = params.len();
                        // Method parameters shadow enclosing type parameters.
                        for (param, ty) in context {
                            params.push(param.clone());
                            types.push(ty.clone());
                        }
                        Rewrite::new(self, &class.name, &params, &types)
                            .constraints(
                                class
                                    .rules
                                    .iter()
                                    .filter(|r| !params[..method_arity].contains(&r.name)),
                            )
                            .constraints(&method.rules)
                            .method(&mut method)?;
                        class.methods.push(method);
                    }
                }
            }
            self.validate_record_properties(files)?;
            self.json_records.emit(files)?;
            self.complete_slots(files)?;
            if self.pending.is_empty() {
                return Ok(());
            }
        }
    }

    pub(crate) fn closed_args(&self, name: &str) -> &[Type] {
        self.closed
            .get(name)
            .map_or(&[], |(_, args)| args.as_slice())
    }

    // The lexical path is the open declaration. Preserve the caller's
    // captured prefix even in a generic method, whose own arguments are
    // unrelated. Do not instantiate an outer type just for naming a child.
    fn enclosing_key(&self, class: &str, outer: &str) -> Option<(usize, Vec<Type>)> {
        let id = *self.type_templates.get(outer)?;
        let n = self.templates[id].signature().2.len();
        Some((id, self.closed_args(class).get(..n)?.to_vec()))
    }

    pub(crate) fn enclosing_instance<'a>(&'a self, class: &str, outer: &'a str) -> &'a str {
        if outer.contains("#arity")
            && let Some(key) = self.enclosing_key(class, outer)
            && let Some(instance) = self.instances.get(&key)
        {
            return instance;
        }
        outer
    }

    fn request_enclosing_methods(&mut self, class: &str, member: &str, loc: &Loc) -> Result<()> {
        let mut scope = class.split('<').next().unwrap();
        while let Some((outer, _)) = scope.rsplit_once('.') {
            if !outer.contains("#arity") {
                break;
            }
            if let Some((id, arguments)) = self.enclosing_key(class, outer)
                && let Declaration::Class(c) = &self.templates[id].declaration
                && (!c.interfaces.is_empty() || c.methods.iter().any(|m| m.name == member))
            {
                self.request(id, arguments, loc)?;
            }
            scope = outer;
        }
        Ok(())
    }

    fn contains_witness(&self, ty: &Type) -> bool {
        match ty {
            Type::Array(item) | Type::Matrix(item, _) | Type::Task(item) => {
                self.contains_witness(item)
            }
            Type::Struct(name) | Type::Class(name) => {
                ty.validation_witness()
                    || self
                        .closed_args(name)
                        .iter()
                        .any(|arg| self.contains_witness(arg))
            }
            _ => false,
        }
    }

    fn record_name(&self, name: &str) -> bool {
        self.record_types.contains(name.split('<').next().unwrap())
    }

    // Check both direct and specialized positional types after rewriting.
    // Only one-dimensional arrays are supported. A type parameter must
    // not introduce jagged arrays or ordinary objects at specialization.
    fn validate_record_properties(&self, files: &[File]) -> Result<()> {
        if self.record_types.is_empty() {
            return Ok(());
        }
        let valid_leaf = |item: &Type| -> bool {
            matches!(item, Type::Struct(n) | Type::Class(n) if self.record_name(n))
                || matches!(
                    item,
                    Type::Struct(n)
                        if self.immutable_shapes.contains_key(n.as_str())
                            || self
                                .closed
                                .get(n.as_str())
                                .is_some_and(|&(tid, _)| {
                                    self.immutable_shapes
                                        .contains_key(self.templates[tid].signature().1)
                                })
                )
                || item.shareable_element()
                || matches!(item, Type::Decimal | Type::String)
                || item.validation_witness()
        };
        let check = |owner: &str, loc: &Loc, property: &str, ty: &Type| -> Result<()> {
            let element = match ty {
                Type::Array(inner) => inner.as_ref(),
                _ => ty,
            };
            let ok = valid_leaf(element)
                || self
                    .nullable_inner(element)
                    .is_some_and(|inner| valid_leaf(&inner));
            let base = owner.split('<').next().unwrap();
            ensure!(
                ok,
                "{loc}: error CSXX2014: record property '{base}.{property}' requires a scalar, record or one-dimensional array, found '{ty}'"
            );
            Ok(())
        };
        for file in files {
            for c in file.classes.iter().filter(|c| c.record) {
                for f in c.fields.iter().filter(|f| f.property && !f.is_static) {
                    check(&c.name, &f.loc, &f.name, &f.ty)?;
                }
            }
            for s in file.structs.iter().filter(|s| s.record.is_some()) {
                for (loc, ty, id) in s.positional_fields() {
                    check(&s.name, loc, id, ty)?;
                }
            }
        }
        Ok(())
    }

    // Check unused bodies against types exposing only the declared constraints.
    // These validation-only declarations never reach LLVM.
    fn validate(mut self, mut files: Vec<File>) -> Result<()> {
        let mut checked = 0;
        while checked < self.templates.len() {
            let start = std::time::Instant::now();
            let end = self.templates.len();
            for id in checked..end {
                let t = &self.templates[id];
                // Only the compiler can instantiate these helpers. Their parameters
                // are always a delegate and its generated invocation-list class.
                // Check each requested specialization with its actual members.
                if let Declaration::Method { class, .. } = &t.declaration
                    && files[t.file].classes[*class].name == "#Delegate"
                {
                    continue;
                }
                let loc = t.signature().0.clone();
                let types = self.witnesses(id, &mut files)?;
                self.request(id, types, &loc)?;
            }
            self.emit(&mut files)?;
            crate::cache::trace("generics", "measured", start);
            self.bind(
                &mut files,
                sema::Mode::Validation,
                crate::ast::MemoryProfile::Managed,
            )?;
            checked = end;
        }
        Ok(())
    }

    pub(crate) fn is_ref_like(&self, ty: &Type) -> bool {
        ty.span_view()
            || match ty {
                Type::Struct(n) | Type::Generic(n, _) => {
                    self.ref_structs.contains(n)
                        || n.split('<')
                            .next()
                            .is_some_and(|b| self.ref_structs.contains(b))
                }
                _ => false,
            }
    }

    pub(crate) fn contains_ref_like(&self, ty: &Type) -> bool {
        match ty {
            Type::ByRef(t, _)
            | Type::Pointer(t)
            | Type::Annotated(t)
            | Type::Task(t)
            | Type::Matrix(t, _)
            | Type::Array(t) => self.contains_ref_like(t),
            Type::Generic(_, args) => {
                self.is_ref_like(ty) || args.iter().any(|a| self.contains_ref_like(a))
            }
            Type::Struct(name) => {
                self.is_ref_like(ty)
                    || self
                        .closed_args(name)
                        .iter()
                        .any(|a| self.contains_ref_like(a))
            }
            _ => false,
        }
    }

    pub(crate) fn is_valid_span_element(&self, item: &Type) -> bool {
        if item.reference() || self.contains_ref_like(item) {
            return false;
        }
        if item.numeric()
            || item.reduced_float()
            || matches!(item, Type::Bool | Type::Char | Type::Enum(_))
        {
            return true;
        }
        if let Type::Struct(name) = item {
            if item.validation_witness() {
                return true;
            }
            return !self.classes.contains(name) && !self.static_classes.contains(name);
        }
        false
    }

    pub(crate) fn is_immutable_payload(&self, ty: &Type, visited: &mut HashSet<String>) -> bool {
        if self.contains_ref_like(ty) || ty.native_arena() || ty.native_buffer() {
            return false;
        }
        if ty.shareable_element()
            || matches!(ty, Type::Char | Type::Decimal | Type::String)
            || ty.validation_witness()
        {
            return true;
        }
        if ty.span_view() || ty.byte_memory() {
            return false;
        }
        match ty {
            Type::Generic(base, args) => {
                if base == crate::stdlib::IMMUTABLE_ARRAY {
                    return args.len() == 1 && self.is_immutable_payload(&args[0], visited);
                }
                let Some((params, fields)) = self.immutable_shapes.get(base) else {
                    return false;
                };
                let key = format!("{ty}");
                if !visited.insert(key) {
                    return true;
                }
                let map: HashMap<String, Type> =
                    params.iter().cloned().zip(args.iter().cloned()).collect();
                fields.iter().all(|f| {
                    self.is_immutable_payload(&crate::functional::substitute(f, &map), visited)
                })
            }
            Type::Struct(name) | Type::Class(name) => {
                if let Some(&(tid, ref args)) = self.closed.get(name) {
                    let (_, base_name, _) = self.templates[tid].signature();
                    if base_name == crate::stdlib::IMMUTABLE_ARRAY {
                        return args.len() == 1 && self.is_immutable_payload(&args[0], visited);
                    }
                    let Some((params, fields)) = self.immutable_shapes.get(base_name) else {
                        return false;
                    };
                    if !visited.insert(name.clone()) {
                        return true;
                    }
                    let map: HashMap<String, Type> =
                        params.iter().cloned().zip(args.iter().cloned()).collect();
                    return fields.iter().all(|f| {
                        self.is_immutable_payload(&crate::functional::substitute(f, &map), visited)
                    });
                }
                let Some((_, fields)) = self.immutable_shapes.get(name) else {
                    return false;
                };
                if !visited.insert(name.clone()) {
                    return true;
                }
                fields.iter().all(|f| self.is_immutable_payload(f, visited))
            }
            _ => false,
        }
    }
}
