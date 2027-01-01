//! Infer from the binder's argument types. The pass never evaluates user
//! expressions. An incomplete set of specializations is discarded before IR.
use super::*;
use crate::ast::Variance::{self, In, Invariant, Out};
use std::fmt;

/// Missing specializations in this round of checking. This is an internal
/// restart signal, never a source diagnostic.
#[derive(Debug, Default)]
pub(crate) struct Required(pub Vec<(Loc, usize, Vec<Type>)>);

impl fmt::Display for Required {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("generic overloads need specialization")
    }
}

impl std::error::Error for Required {}

/// A collection expression has no intrinsic array type. Unlike a typed
/// array it supplies lower bounds, separately for each of its elements.
#[derive(Clone, PartialEq)]
pub(crate) enum Evidence {
    Value(Type),
    Elements(Vec<Evidence>),
    None,
}

impl Expansion {
    // Implicit span construction (array.AsSpan or a CopyTo destination)
    // can require a layout with no explicit Span<T> in the input.
    pub(crate) fn nullable_type(&self, loc: &Loc, item: &Type) -> Result<Type> {
        let Some(&id) = self.type_templates.get(crate::stdlib::NULLABLE) else {
            bail!("{loc}: error CSXX2003: missing System.Nullable<T> layout")
        };
        let key = (id, vec![item.clone()]);
        if let Some(name) = self.method_name(&key) {
            return Ok(Type::Struct(name.into()));
        }
        Err(Required(vec![(loc.clone(), id, key.1)]).into())
    }

    pub(crate) fn nullable_inner(&self, ty: &Type) -> Option<Type> {
        if let Type::Struct(s) = ty {
            self.arguments(s, crate::stdlib::NULLABLE)
                .map(|args| args[0].clone())
        } else {
            None
        }
    }

    pub(crate) fn option_inner(&self, ty: &Type) -> Option<Type> {
        if let Type::Struct(s) = ty {
            self.arguments(s, crate::stdlib::OPTION)
                .map(|args| args[0].clone())
        } else {
            None
        }
    }

    pub(crate) fn result_args(&self, ty: &Type) -> Option<(Type, Type)> {
        if let Type::Struct(s) = ty {
            self.arguments(s, crate::stdlib::RESULT)
                .map(|args| (args[0].clone(), args[1].clone()))
        } else {
            None
        }
    }

    pub(crate) fn span_element(&self, ty: &Type) -> Option<Type> {
        if !ty.span_view() {
            return None;
        }
        match ty {
            Type::Generic(_, args) => args.first().cloned(),
            Type::Struct(s) => self
                .closed_args(s)
                .first()
                .cloned()
                .or_else(|| ty.view_element()),
            _ => None,
        }
    }

    pub(crate) fn writable_span(&self, loc: &Loc, item: &Type) -> Result<Type> {
        let Some(&id) = self.type_templates.get(crate::stdlib::SPAN) else {
            bail!("{loc}: error CSXX2028: missing System.Span<T> layout")
        };
        let key = (id, vec![item.clone()]);
        if let Some(name) = self.method_name(&key) {
            return Ok(Type::Struct(name.into()));
        }
        Err(Required(vec![(loc.clone(), id, key.1)]).into())
    }

    pub(crate) fn readonly_span(&self, loc: &Loc, item: &Type) -> Result<Type> {
        let Some(&id) = self.type_templates.get(crate::stdlib::READONLY_SPAN) else {
            bail!("{loc}: error CSXX2028: missing System.ReadOnlySpan<T> layout")
        };
        let key = (id, vec![item.clone()]);
        if let Some(name) = self.method_name(&key) {
            return Ok(Type::Struct(name.into()));
        }
        Err(Required(vec![(loc.clone(), id, key.1)]).into())
    }

    pub(crate) fn simd_vector(&self, loc: &Loc, is_256: bool, lane: &Type) -> Result<Type> {
        let base = if is_256 {
            crate::stdlib::VECTOR256
        } else {
            crate::stdlib::VECTOR128
        };
        let Some(&id) = self.type_templates.get(base) else {
            bail!(
                "{loc}: error CSXX2014: missing '{base}<T>' template (import System.Runtime.Intrinsics)"
            )
        };
        let key = (id, vec![lane.clone()]);
        if let Some(name) = self.method_name(&key) {
            return Ok(Type::Struct(name.into()));
        }
        Err(Required(vec![(loc.clone(), id, key.1)]).into())
    }

    pub(super) fn bind(
        &mut self,
        files: &mut [File],
        mode: sema::Mode,
        memory_profile: crate::ast::MemoryProfile,
    ) -> Result<crate::hir::Program> {
        // A round always adds at least one concrete method. request() bounds
        // both specialization count and nested type growth. The normal checker
        // sees the resulting layouts, interfaces, overloads and dispatchers.
        let mut progress = sema::Discovery::default();
        loop {
            match crate::cache::measured("check", || {
                sema::check_round(files.to_vec(), mode, self, memory_profile, &mut progress)
            }) {
                Ok(program) => return Ok(program),
                Err(error) => {
                    let needed = error.downcast::<Required>()?;
                    let start = std::time::Instant::now();
                    for (loc, id, types) in needed.0 {
                        self.request(id, types, &loc)?;
                    }
                    self.emit(files)?;
                    crate::cache::trace("generics", "measured", start);
                }
            }
        }
    }

    pub(crate) fn methods(
        &self,
        owner: &str,
        name: &str,
    ) -> impl Iterator<Item = (usize, &Method)> {
        self.scopes
            .get(owner)
            .and_then(|s| s.generic.get(name))
            .into_iter()
            .flatten()
            .map(|&id| {
                let Declaration::Method { method, .. } = &self.templates[id].declaration else {
                    unreachable!("only methods are in the method table")
                };
                (id, method.as_ref())
            })
    }

    pub(crate) fn requested_types(&self, owner: &str, method: &str) -> Vec<&[Type]> {
        let ids: Vec<_> = self.methods(owner, method).map(|(id, _)| id).collect();
        self.instances
            .keys()
            .filter(|(id, _)| ids.contains(id))
            .map(|(_, args)| args.as_slice())
            .collect()
    }

    pub(crate) fn method_name(&self, key: &(usize, Vec<Type>)) -> Option<&str> {
        self.instances.get(key).map(String::as_str)
    }

    // User-defined @int is distinct from int, including inside nested array
    // arguments. No specialization logic relies on parsing this spelling.
    pub(super) fn spell(&self, ty: &Type, name: &mut String, loc: &Loc) -> Result<usize> {
        match ty {
            Type::Struct(s) | Type::Class(s) => {
                let depth = self
                    .depths
                    .get(s)
                    .ok_or_else(|| anyhow!("{loc}: error CSXX2014: unknown type argument '{s}'"))?;
                if !s.contains('<') {
                    name.push('@');
                }
                name.push_str(s);
                Ok(*depth)
            }
            Type::Enum(def) => {
                name.push('@');
                name.push_str(&def.name);
                Ok(0)
            }
            Type::Char
            | Type::SByte
            | Type::Byte
            | Type::Short
            | Type::UShort
            | Type::Half
            | Type::BFloat16
            | Type::Int
            | Type::UInt
            | Type::Long
            | Type::ULong
            | Type::Float
            | Type::Double
            | Type::Decimal
            | Type::Bool
            | Type::ArrayBase
            | Type::String => {
                name.push_str(&ty.to_string());
                Ok(0)
            }
            Type::Array(inner) | Type::Matrix(inner, _) => {
                let depth = self.spell(inner, name, loc)?;
                name.push('[');
                if let Type::Matrix(_, rank) = ty {
                    name.push_str(&",".repeat(rank - 1));
                }
                name.push(']');
                Ok(depth + 1)
            }
            Type::Task(inner) => {
                name.push_str("#Task<");
                let depth = if **inner == Type::Void {
                    0
                } else {
                    self.spell(inner, name, loc)?
                };
                name.push('>');
                Ok(depth + 1)
            }
            _ => bail!("{loc}: error CSXX2014: unsupported type argument '{ty}'"),
        }
    }

    fn arguments(&self, actual: &str, target: &str) -> Option<&[Type]> {
        let (id, args) = self.closed.get(actual)?;
        (self.templates[*id].signature().1 == crate::tuples::storage(target))
            .then_some(args.as_slice())
    }

    pub(crate) fn infer(
        &self,
        method: &Method,
        args: &[Evidence],
        bases: &HashMap<String, HashSet<String>>,
        implicit: impl Fn(&Type, &Type) -> bool,
    ) -> Option<Vec<Type>> {
        let mut inference = Inference {
            expansion: self,
            bases,
            parameters: &method.type_params,
            bounds: vec![vec![]; method.type_params.len()],
        };
        for (idx, ((_, formal, _), actual)) in method.params.iter().zip(args).enumerate() {
            match actual {
                Evidence::Value(value) => {
                    if method.is_in_param(idx)
                        && !matches!(value, Type::ByRef(..))
                        && let Type::ByRef(inner, false) = formal
                    {
                        inference.collect(inner, value, Out);
                    } else {
                        inference.collect(formal, value, Out);
                    }
                }
                Evidence::Elements(values) => inference.elements(formal, values),
                Evidence::None => {}
            }
        }
        inference
            .bounds
            .into_iter()
            .map(|bounds| fix(&bounds, &implicit))
            .collect()
    }
}

// Both contextual lambda typing and the final overload binder choose among
// argument bounds. Never invent a common parent or infer from the assignment.
pub(crate) fn fix(
    bounds: &[(Type, Variance)],
    implicit: impl Fn(&Type, &Type) -> bool,
) -> Option<Type> {
    if let [(only, _)] = bounds {
        return Some(only.clone());
    }
    let viable: Vec<_> = bounds
        .iter()
        .map(|(ty, _)| ty)
        .filter(|ty| {
            bounds.iter().all(|(from, direction)| match direction {
                Invariant => from == *ty,
                Out => implicit(from, ty),
                In => implicit(ty, from),
            })
        })
        .collect();
    viable
        .iter()
        .copied()
        .find(|ty| viable.iter().all(|other| implicit(other, ty)))
        .cloned()
}

struct Inference<'a> {
    expansion: &'a Expansion,
    bases: &'a HashMap<String, HashSet<String>>,
    parameters: &'a [String],
    bounds: Vec<Vec<(Type, Variance)>>,
}

impl Inference<'_> {
    fn elements(&mut self, formal: &Type, values: &[Evidence]) {
        // A nested collection expression is not a typed array. Infer
        // against its elements only if this formal supplies a row type.
        let formal = match formal {
            Type::Annotated(inner) | Type::ByRef(inner, false) => inner.as_ref(),
            other => other,
        };
        if let Type::Array(item) = formal {
            for value in values {
                match value {
                    Evidence::Value(t) => self.collect(item, t, Out),
                    Evidence::Elements(items) => self.elements(item, items),
                    Evidence::None => {}
                }
            }
        }
    }

    fn collect(&mut self, formal: &Type, actual: &Type, direction: Variance) {
        // Infer the pointed-to type invariantly. A raw pointer is never
        // itself the generic argument, including for an unconstrained T.
        if let (Type::Pointer(a), Type::Pointer(b)) = (formal, actual) {
            self.collect(a, b, Invariant);
            return;
        }
        if matches!(actual, Type::Null | Type::Void | Type::Pointer(_)) {
            return;
        }
        match (formal, actual) {
            (Type::Annotated(inner), _) => self.collect(inner, actual, direction),
            (Type::Struct(name), _) if !matches!(actual, Type::ByRef(..)) => {
                if let Some(i) = self.parameters.iter().position(|p| p == name) {
                    let evidence = (actual.clone(), direction);
                    if !self.bounds[i].contains(&evidence) {
                        self.bounds[i].push(evidence);
                    }
                }
            }
            (Type::Matrix(a, r), Type::Matrix(b, s)) if r == s => self.collect(a, b, Invariant),
            (Type::Array(a), Type::Array(b)) | (Type::Task(a), Type::Task(b)) => {
                self.collect(a, b, Invariant)
            }
            (Type::ByRef(a, out), Type::ByRef(b, other)) if out == other => {
                self.collect(a, b, Invariant)
            }
            (Type::Generic(name, params), _)
                if matches!(
                    name.as_str(),
                    crate::stdlib::SPAN | crate::stdlib::READONLY_SPAN
                ) =>
            {
                let element = if direction == Out
                    && let Type::Array(item) = actual
                {
                    Some(*item.clone())
                } else if formal.writable_view() == actual.writable_view()
                    || (direction == Out && !formal.writable_view())
                {
                    self.expansion.span_element(actual)
                } else {
                    None
                };
                if let Some(element) = element {
                    self.collect(&params[0], &element, Invariant);
                }
            }
            (Type::Generic(name, params), _)
                if name == crate::stdlib::NULLABLE
                    && !actual.reference()
                    && !matches!(actual, Type::Struct(s) if self.expansion.arguments(s, name).is_some()) =>
            {
                self.collect(&params[0], actual, Invariant);
            }
            (Type::Generic(name, params), Type::Struct(ty) | Type::Class(ty)) => {
                let mut args = self.expansion.arguments(ty, name);
                if direction == Out
                    && args.is_none()
                    && let Some(bases) = self.bases.get(ty)
                {
                    // A class may implement the same interface for several
                    // closed types. Only a unique construction supplies bounds.
                    let mut matches = bases
                        .iter()
                        .filter_map(|base| self.expansion.arguments(base, name));
                    args = matches.next();
                    if matches.next().is_some() {
                        return;
                    }
                }
                if let Some(args) = args {
                    for (i, (a, b)) in params.iter().zip(args).enumerate() {
                        let nested = if b.reference() {
                            direction.compose(self.expansion.position(name, i))
                        } else {
                            Invariant
                        };
                        self.collect(a, b, nested);
                    }
                }
            }
            _ => {}
        }
    }
}

// If all closed parameter types tie, a non-generic method wins. Otherwise
// compare the original parameter shapes, e.g. T[] is more specific than T.
pub(crate) fn more_specific<'a>(
    left: &[String],
    right: &[String],
    pairs: impl Iterator<Item = (&'a Type, &'a Type)>,
) -> bool {
    fn compare(a: &Type, b: &Type, left: &[String], right: &[String], seen: &mut [bool; 2]) {
        match (a, b) {
            (Type::Annotated(inner), other) => compare(inner, other, left, right, seen),
            (other, Type::Annotated(inner)) => compare(other, inner, left, right, seen),
            (Type::Matrix(a, r), Type::Matrix(b, s)) if r == s => compare(a, b, left, right, seen),
            (Type::Array(a), Type::Array(b))
            | (Type::Pointer(a), Type::Pointer(b))
            | (Type::ByRef(a, _), Type::ByRef(b, _))
            | (Type::Task(a), Type::Task(b)) => compare(a, b, left, right, seen),
            (Type::Generic(_, a), Type::Generic(_, b)) => {
                for (a, b) in a.iter().zip(b) {
                    compare(a, b, left, right, seen);
                }
            }
            _ => {
                let ap = matches!(a,Type::Struct(name) if left.contains(name));
                let bp = matches!(b,Type::Struct(name) if right.contains(name));
                seen[0] |= !ap && bp;
                seen[1] |= ap && !bp;
            }
        }
    }
    let mut seen = [false, false];
    for (a, b) in pairs {
        compare(a, b, left, right, &mut seen);
    }
    seen == [true, false]
}

// A generic signature is independent of its type parameter spellings and
// return type. As for ordinary overloads, ref and out share signature space.
pub(super) fn signature(
    method: &Method,
    context: &HashMap<String, Type>,
) -> (String, usize, Vec<Type>) {
    fn canonical(ty: &Type, params: &[String]) -> Type {
        let nested = |t: &Type| Box::new(canonical(t, params));
        match ty {
            Type::Struct(name) => params
                .iter()
                .position(|p| p == name)
                .map_or_else(|| ty.clone(), |i| Type::Struct(format!("#param{i}"))),
            Type::Annotated(ty) => canonical(ty, params),
            Type::ByRef(t, _) => Type::ByRef(nested(t), false),
            Type::Pointer(t) => Type::Pointer(nested(t)),
            Type::Array(t) => Type::Array(nested(t)),
            Type::Matrix(t, rank) => Type::Matrix(nested(t), *rank),
            Type::Task(t) => Type::Task(nested(t)),
            Type::Generic(n, args) => Type::Generic(
                crate::tuples::storage(n).to_owned(),
                args.iter().map(|a| canonical(a, params)).collect(),
            ),
            _ => ty.clone(),
        }
    }
    let types = method
        .params
        .iter()
        .map(|(_, ty, _)| {
            crate::functional::substitute(&canonical(ty, &method.type_params), context)
        })
        .collect();
    (method.name.clone(), method.type_params.len(), types)
}
