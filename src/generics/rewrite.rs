//! Lower type references and generic calls throughout a declaration or body.
use super::*;
use crate::ast::{Expr, ExprKind as E, Qualifier, Stmt, StmtKind as S, call_parts};

pub(super) struct Rewrite<'a> {
    constructors: HashSet<String>,
    value_parameters: HashSet<String>,
    expansion: &'a mut Expansion,
    class: &'a str,
    params: &'a [String],
    types: &'a [Type],
}

impl<'a> Rewrite<'a> {
    pub(super) fn new(
        expansion: &'a mut Expansion,
        class: &'a str,
        params: &'a [String],
        types: &'a [Type],
    ) -> Self {
        Self {
            constructors: HashSet::new(),
            value_parameters: HashSet::new(),
            expansion,
            class,
            params,
            types,
        }
    }

    pub(super) fn constraints<'r>(
        mut self,
        rules: impl IntoIterator<Item = &'r crate::ast::ParameterRule>,
    ) -> Self {
        for rule in rules {
            if rule.reference == Some(false) {
                self.value_parameters.insert(rule.name.clone());
            }
            if rule.constructor || rule.reference == Some(false) {
                self.constructors.insert(rule.name.clone());
            }
        }
        self
    }

    fn binding(&self, loc: &Loc, name: &str) -> Result<()> {
        ensure!(
            !self.params.iter().any(|p| p == name),
            "{loc}: error CSXX2014: '{name}' is a type parameter"
        );
        Ok(())
    }

    pub(super) fn method(&mut self, method: &mut Method) -> Result<()> {
        self.ty(&method.loc, &mut method.ret)?;
        for (loc, ty, param) in &mut method.params {
            self.binding(loc, param)?;
            self.ty(loc, ty)?;
        }
        for e in method.param_defaults.iter_mut().flatten() {
            self.expr(e)?;
        }
        if let Some(args) = &mut method.base_args {
            for arg in args {
                self.expr(arg)?;
            }
        }
        self.stmt(&mut method.body)
    }

    pub(super) fn members(
        &mut self,
        interfaces: &mut [(Loc, Type)],
        fields: &mut [crate::ast::ClassField],
        methods: &mut [Method],
    ) -> Result<()> {
        for (loc, ty) in interfaces {
            self.ty(loc, ty)?;
        }
        for field in fields {
            self.ty(&field.loc, &mut field.ty)?;
            if let Some(val) = &mut field.const_value {
                self.expr(val)?;
            }
        }
        for method in methods {
            self.method(method)?;
        }
        Ok(())
    }

    pub(super) fn fields(&mut self, s: &mut Struct) -> Result<()> {
        for (loc, ty) in &mut s.interfaces {
            self.ty(loc, ty)?;
        }
        for (loc, ty, _) in &mut s.fields {
            self.ty(loc, ty)?;
        }
        Ok(())
    }

    // Resolve nested arguments from the inside out. Each argument then has
    // its final identity before the containing signature is interned.
    pub(super) fn ty(&mut self, loc: &Loc, ty: &mut Type) -> Result<()> {
        self.resolve_type(loc, ty, false)
    }

    fn resolve_type(&mut self, loc: &Loc, ty: &mut Type, receiver: bool) -> Result<()> {
        match ty {
            Type::Annotated(inner) => {
                // In C# an unconstrained T? is an annotation on T. When T
                // closes over int it is still int, never Nullable<int>.
                let annotation = if let Type::Struct(p) = inner.as_ref()
                    && self.params.contains(p)
                {
                    !self.value_parameters.contains(p)
                } else {
                    false
                };
                self.ty(loc, inner)?;
                if annotation || inner.reference() {
                    *ty = *inner.clone();
                } else {
                    let mut wrapped =
                        Type::Generic(crate::stdlib::NULLABLE.into(), vec![*inner.clone()]);
                    self.resolve_type(loc, &mut wrapped, receiver)?;
                    *ty = wrapped;
                }
            }
            Type::Task(element)
            | Type::Matrix(element, _)
            | Type::Array(element)
            | Type::Pointer(element)
            | Type::ByRef(element, _) => self.ty(loc, element)?,
            Type::Struct(name) => {
                if let Some(i) = self.params.iter().position(|p| p == name) {
                    *ty = self.types[i].clone();
                } else if self.expansion.classes.contains(name)
                    || (receiver && self.expansion.static_classes.contains(name))
                {
                    *ty = Type::Class(name.clone());
                } else {
                    ensure!(
                        !self.expansion.static_classes.contains(name),
                        "{loc}: error CSXX2017: static class '{name}' cannot be used as a value type"
                    );
                    ensure!(
                        !self.expansion.type_templates.contains_key(name),
                        "{loc}: error CSXX2014: '{name}' requires explicit type arguments"
                    );
                }
            }
            Type::Generic(name, args) => {
                name.truncate(crate::tuples::storage(name).len());
                self.binding(loc, name)?;
                let id = self
                    .expansion
                    .type_templates
                    .get(name)
                    .copied()
                    .ok_or_else(|| {
                        anyhow!("{loc}: error CSXX2014: unknown generic type '{name}'")
                    })?;
                for arg in args.iter_mut() {
                    self.ty(loc, arg)?;
                }
                let concrete = self.expansion.request(id, mem::take(args), loc)?;
                let is_static = self.expansion.static_classes.contains(&concrete);
                ensure!(
                    !is_static || receiver,
                    "{loc}: error CSXX2017: static class '{concrete}' cannot be used as a value type"
                );
                *ty = if is_static || self.expansion.classes.contains(&concrete) {
                    Type::Class(concrete)
                } else {
                    Type::Struct(concrete)
                };
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn stmt(&mut self, stmt: &mut Stmt) -> Result<()> {
        match &mut stmt.kind {
            S::Uninitialized(ty, name) => {
                self.binding(&stmt.loc, name)?;
                self.ty(&stmt.loc, ty)?;
            }
            S::Const(ty, name, init) => {
                self.binding(&stmt.loc, name)?;
                self.ty(&stmt.loc, ty)?;
                self.expr(init)?;
            }
            S::Throw(value) => {
                if let Some(value) = value {
                    self.expr(value)?;
                }
            }
            S::Try {
                body,
                catches,
                finally,
            } => {
                self.stmt(body)?;
                for catch in catches {
                    if let Some(ty) = &mut catch.ty {
                        self.ty(&catch.loc, ty)?;
                    }
                    if let Some(name) = &catch.name {
                        self.binding(&catch.loc, name)?;
                    }
                    self.stmt(&mut catch.body)?;
                }
                if let Some(cleanup) = finally {
                    self.stmt(cleanup)?;
                }
            }
            S::Block(items) => {
                for item in items {
                    self.stmt(item)?;
                }
            }
            S::Local(ty, name, init)
            | S::Using(ty, name, init, _)
            | S::ForEach(ty, name, init, _) => {
                self.binding(&stmt.loc, name)?;
                if let Some(t) = ty {
                    self.ty(&stmt.loc, t)?;
                }
                self.expr(init)?;
                if let S::ForEach(_, _, _, body) = &mut stmt.kind {
                    self.stmt(body)?;
                }
            }
            S::Unsafe(block) | S::Scoped(block) | S::Overflow(_, block) => self.stmt(block)?,
            S::Expr(e) | S::Return(Some(e)) | S::YieldReturn(e) => self.expr(e)?,
            S::Do(cond, body) | S::While(cond, body) => {
                self.expr(cond)?;
                self.stmt(body)?;
            }
            S::If(cond, yes, no) => {
                self.expr(cond)?;
                self.stmt(yes)?;
                if let Some(no) = no {
                    self.stmt(no)?;
                }
            }
            S::For(init, cond, step, body) => {
                if let Some(init) = init {
                    self.stmt(init)?;
                }
                if let Some(cond) = cond {
                    self.expr(cond)?;
                }
                if let Some(step) = step {
                    self.expr(step)?;
                }
                self.stmt(body)?;
            }
            S::Return(None) | S::YieldBreak | S::Break | S::Continue | S::Empty => {}
        }
        Ok(())
    }

    fn expr(&mut self, expr: &mut Expr) -> Result<()> {
        let loc = &expr.loc;
        match &mut expr.kind {
            E::Lambda(_) => bail!("{loc}: error CSXX2025: lambda needs a delegate target"),
            E::Cast(ty, value) | E::As(value, ty) => {
                self.ty(loc, ty)?;
                self.expr(value)?;
            }
            E::ScalarConstant(..) => {}
            E::Default(ty) => {
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
            }
            E::NewMatrix(ty, extents, values) | E::SizedInit(ty, extents, values, _) => {
                self.ty(loc, ty)?;
                for v in extents.iter_mut().chain(values) {
                    self.expr(v)?;
                }
            }
            E::Cell(base, indices) => {
                self.expr(base)?;
                for index in indices {
                    self.expr(index)?;
                }
            }
            E::Choice(test, yes, no) => {
                self.expr(test)?;
                self.expr(yes)?;
                self.expr(no)?;
            }
            E::Property(path, body, _) => {
                for (_, member) in path {
                    self.expr(member)?;
                }
                self.expr(body)?;
            }
            E::Bind(_, init, body, _) | E::Guard(_, init, body) => {
                self.expr(init)?;
                self.expr(body)?;
            }
            E::OutVar(ty, name) => {
                self.binding(loc, name)?;
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
                if let Some(Qualifier::OutCell(cell)) = &mut expr.qualifier {
                    self.ty(loc, cell)?;
                }
            }
            E::Capture(ty, name, value) => {
                if let Some(ty) = ty {
                    if matches!(ty, Type::Struct(p) if self.value_parameters.contains(p)) {
                        expr.qualifier = Some(Qualifier::OpenTypePattern);
                    }
                    self.ty(loc, ty)?;
                }
                self.binding(loc, name)?;
                self.expr(value)?;
            }
            E::Present(ty, value) => {
                if let Some(ty) = ty {
                    if matches!(ty, Type::Struct(p) if self.value_parameters.contains(p)) {
                        expr.qualifier = Some(Qualifier::OpenTypePattern);
                    }
                    self.ty(loc, ty)?;
                }
                self.expr(value)?;
            }
            E::Position(e, ..)
            | E::ByRef(e, _)
            | E::InRef(e)
            | E::Throw(e)
            | E::Group(e)
            | E::Unary(_, e)
            | E::Member(e, _)
            | E::Increment(e, ..) => self.expr(e)?,
            E::Switch(arms, other) => {
                for (test, value) in arms {
                    self.expr(test)?;
                    self.expr(value)?;
                }
                if let Some(other) = other {
                    self.expr(other)?;
                }
            }
            E::Pattern(_, a, b) | E::Binary(_, a, b) | E::Index(a, b) | E::Assign(a, _, b) => {
                self.expr(a)?;
                self.expr(b)?;
            }
            E::TypeEqual(a, b, _) => {
                self.ty(loc, a)?;
                self.ty(loc, b)?;
            }
            E::StackAlloc(element, count) => {
                self.ty(loc, element)?;
                self.expr(count)?;
            }
            E::NewArray(ty, size, values) => {
                if let Some(t) = ty {
                    self.ty(loc, t)?;
                }
                if let Some(n) = size {
                    self.expr(n)?;
                }
                for v in values {
                    self.expr(v)?;
                }
            }
            E::TypeName(ty) => self.resolve_type(loc, ty, true)?,
            E::SizeOf(ty) => self.ty(loc, ty)?,
            E::Sequence(items) => {
                for item in items {
                    self.expr(item)?;
                }
            }
            E::NameOf(target, _) => self.rewrite_nameof(target)?,
            E::GenericInvoke(base, _, parameters, args) => {
                self.expr(base)?;
                for ty in parameters {
                    self.ty(loc, ty)?;
                }
                for arg in args {
                    self.expr(arg)?;
                }
            }
            E::Invoke(base, _, args) => {
                self.expr(base)?;
                for value in args {
                    self.expr(value)?;
                }
            }
            E::With(base, fields) => {
                self.expr(base)?;
                for (_, value) in fields {
                    self.expr(value)?;
                }
            }
            E::CollectionInit(base, elements) => {
                self.expr(base)?;
                for arg in elements.entries.iter_mut().flatten() {
                    self.expr(arg)?;
                }
            }
            E::TargetNew(args, fields, inits) => {
                for arg in args {
                    self.expr(arg)?;
                }
                for (_, value) in fields {
                    self.expr(value)?;
                }
                if let Some(elements) = inits {
                    for arg in elements.entries.iter_mut().flatten() {
                        self.expr(arg)?;
                    }
                }
            }
            E::NewInstance(ty, args, fields) => {
                if let Type::Struct(name) = ty
                    && self.params.contains(name)
                {
                    ensure!(
                        self.constructors.contains(name) && args.is_empty(),
                        "{loc}: error CSXX2014: new {name}() requires a new() or struct constraint"
                    );
                    self.ty(loc, ty)?;
                    if !ty.reference() || matches!(ty,Type::Class(n) if n.starts_with('<')) {
                        ensure!(
                            fields.is_empty(),
                            "{loc}: error CSXX2014: type parameter initializers are unsupported"
                        );
                        expr.kind = E::Default(Some(ty.clone()));
                        return Ok(());
                    }
                } else {
                    for value in args {
                        self.expr(value)?;
                    }
                    self.ty(loc, ty)?;
                }
                for (_, value) in fields {
                    self.expr(value)?;
                }
            }
            E::Call(name, args) | E::GenericCall(name, _, args) => {
                for arg in args.iter_mut() {
                    self.expr(arg)?;
                }
                if (crate::stdlib::collection(self.class)
                    || crate::stdlib::is_queue(self.class)
                    || crate::stdlib::is_native_buffer(self.class)
                    || self.class == crate::stdlib::NATIVE_ARENA
                    || crate::ast::struct_owner(self.class).is_some_and(|n| {
                        crate::stdlib::is_native_buffer(&n) || n == crate::stdlib::NATIVE_ARENA
                    })
                    || matches!(
                        self.class,
                        crate::stdlib::TOKEN_SOURCE
                            | crate::stdlib::NATIVE_MEMORY
                            | crate::stdlib::BYTE_ARRAY_POOL
                            | crate::stdlib::BYTE_MEMORY_OWNER
                            | crate::stdlib::MEMORY_OPS
                            | crate::stdlib::SQLITE
                            | crate::stdlib::POSTGRES
                            | crate::stdlib::LINQ
                            | crate::stdlib::TASK
                            | crate::stdlib::HTTP_CLIENT
                            | crate::stdlib::LISTENER
                            | crate::stdlib::LISTENER_RESPONSE
                            | crate::stdlib::JSON_ELEMENT
                            | crate::stdlib::JSON_SERIALIZER
                    ))
                    && name.starts_with("Intrinsic.")
                {
                    return Ok(());
                }
                let qualified = call_parts(name);
                if qualified.is_none() && self.class.contains("#arity") {
                    self.expansion
                        .request_enclosing_methods(self.class, name, loc)?;
                }

                let spelling = match &expr.qualifier {
                    Some(Qualifier::TaskLambda) => {
                        bail!("{loc}: error CSXX2024: unresolved Task.Run lambda")
                    }
                    Some(
                        Qualifier::Collection
                        | Qualifier::OpenTypePattern
                        | Qualifier::ArrayTypePattern
                        | Qualifier::SharedPool
                        | Qualifier::OutDiscard
                        | Qualifier::OutCell(_)
                        | Qualifier::Deconstruction
                        | Qualifier::IterationDiscard
                        | Qualifier::CaseGuard
                        | Qualifier::IterationElement
                        | Qualifier::UsingGuard,
                    ) => {
                        unreachable!("non-call qualifier on method name")
                    }
                    Some(Qualifier::Value | Qualifier::SpanExtension | Qualifier::Extension(_)) => {
                        if let E::GenericCall(_, types, _) = &mut expr.kind {
                            for ty in types {
                                self.ty(loc, ty)?;
                            }
                        }
                        return Ok(());
                    }
                    Some(Qualifier::Predefined) => {
                        ensure!(
                            matches!(expr.kind, E::Call(..)),
                            "{loc}: error CSXX2008: expected a static generic method"
                        );
                        return Ok(());
                    }
                    Some(Qualifier::Type(original)) => original.as_ref(),
                    Some(Qualifier::StaticImport(_) | Qualifier::ImportedIntrinsic) | None => {
                        name.as_str()
                    }
                };
                let first = spelling.split('.').next().unwrap_or(spelling);
                self.binding(loc, first)?;
                if qualified.is_some() {
                    ensure!(
                        !self.expansion.shadows(loc, self.class, first)?,
                        "{loc}: error CSXX2008: '{first}' refers to a method"
                    );
                }
                let factory = call_parts(name).is_some_and(|(owner, method)| {
                    owner == crate::stdlib::CHANNEL_FACTORY
                        && matches!(method, "CreateBounded" | "CreateUnbounded")
                });
                if let E::GenericCall(name, types, args) = &mut expr.kind {
                    for ty in types.iter_mut() {
                        self.ty(loc, ty)?;
                    }
                    if factory {
                        // Validate the element at the call site, before the
                        // factory's embedded return type is specialized.
                        let Some(&id) = self.expansion.type_templates.get(crate::stdlib::CHANNEL)
                        else {
                            bail!("{loc}: error CSXX2008: unresolved channel factory");
                        };
                        self.expansion.request(id, types.clone(), loc)?;
                    }
                    if name == "System.Text.Json.JsonSerializer.Deserialize" {
                        let suffix = json_target(loc, types, self.expansion)?;
                        expr.kind = E::Call(format!("{name}{suffix}"), mem::take(args));
                    }
                } else if factory {
                    bail!(
                        "{loc}: error CSXX2014: specify the Channel factory's element type explicitly"
                    );
                }
            }
            E::This
            | E::Base
            | E::Integer(_)
            | E::Float(_)
            | E::Decimal(_)
            | E::Null
            | E::Bool(_)
            | E::String(_)
            | E::Name(_) => {}
        }
        Ok(())
    }

    fn rewrite_nameof(&mut self, target: &mut Expr) -> Result<()> {
        let loc = target.loc.clone();
        match &mut target.kind {
            E::TypeName(Type::Generic(name, args)) if args.iter().all(|a| *a == Type::Void) => {
                ensure!(
                    self.expansion
                        .type_templates
                        .get(name)
                        .is_some_and(
                            |&id| self.expansion.templates[id].signature().2.len() == args.len()
                        ),
                    "{loc}: error CSXX2014: unknown generic type '{name}' with arity {} in nameof",
                    args.len()
                );
            }
            E::TypeName(ty) => self.resolve_type(&loc, ty, true)?,
            E::Member(base, _) => self.rewrite_nameof(base)?,
            _ => {}
        }
        Ok(())
    }
}

// Specialize just the supported JSON contracts. Guessing a layout for an
// arbitrary class here would bypass its constructors and access checks.
fn json_target(loc: &Loc, args: &[Type], expansion: &mut Expansion) -> Result<String> {
    let [ty] = args else {
        bail!("{loc}: error CSXX2023: Deserialize requires one type argument");
    };
    let (value, suffix) = match ty {
        Type::Array(item) => (item.as_ref(), "Array"),
        _ => (ty, ""),
    };
    let dictionary = |name: &str, item: Type| {
        suffix.is_empty()
            && expansion
                .type_templates
                .get(crate::stdlib::DICTIONARY)
                .is_some_and(|&id| {
                    expansion
                        .instances
                        .get(&(id, vec![Type::String, item]))
                        .is_some_and(|resolved| resolved == name)
                })
    };
    if let Type::Class(name) | Type::Struct(name) = value {
        // Validation witnesses stand for unknown type arguments. Avoid
        // exposing their internal names in source diagnostics.
        if expansion.contains_witness(value) {
            bail!(
                "{loc}: error CSXX2023: Deserialize requires a concrete JSON type with known type arguments"
            );
        }
        if expansion.record_name(name) || expansion.json_struct_types.contains(name) {
            return Ok(expansion.json_records.request(loc, name, suffix, ty));
        }
    }
    let name = match value {
        Type::Bool => "Boolean",
        Type::Int => "Int32",
        Type::Long => "Int64",
        Type::Double => "Double",
        Type::String => "String",
        Type::Class(name) if name == crate::stdlib::JSON_ELEMENT => "Element",
        Type::Class(name) if dictionary(name, Type::String) => "StringDictionary",
        Type::Class(name) if dictionary(name, Type::Class(crate::stdlib::JSON_ELEMENT.into())) => {
            "ElementDictionary"
        }
        _ => bail!("{loc}: error CSXX2023: unsupported JSON type '{ty}'"),
    };
    Ok(format!("{name}{suffix}"))
}
