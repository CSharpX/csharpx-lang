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

impl Expansion {
    pub(super) fn bind(
        &mut self,
        files: &mut [File],
        mode: sema::Mode,
    ) -> Result<crate::hir::Program> {
        // A round always adds at least one concrete method. request() bounds
        // both specialization count and nested type growth. The normal checker
        // sees the resulting layouts, interfaces, overloads and dispatchers.
        loop {
            match sema::check(files.to_vec(), mode, self) {
                Ok(program) => return Ok(program),
                Err(error) => {
                    let needed = error.downcast::<Required>()?;
                    for (loc, id, types) in needed.0 {
                        self.request(id, types, &loc)?;
                    }
                    self.emit(files)?;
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
            Type::Byte
            | Type::Int
            | Type::Long
            | Type::Float
            | Type::Double
            | Type::Bool
            | Type::String => {
                name.push_str(&ty.to_string());
                Ok(0)
            }
            Type::Array(inner) | Type::Matrix(inner) => {
                let depth = self.spell(inner, name, loc)?;
                name.push_str(if matches!(ty, Type::Matrix(_)) {
                    "[,]"
                } else {
                    "[]"
                });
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
        (self.templates[*id].signature().1 == target).then_some(args.as_slice())
    }

    pub(crate) fn infer(
        &self,
        method: &Method,
        args: &[Option<Type>],
        bases: &HashMap<String, HashSet<String>>,
        implicit: impl Fn(&Type, &Type) -> bool,
    ) -> Option<Vec<Type>> {
        let mut inference = Inference {
            expansion: self,
            bases,
            parameters: &method.type_params,
            bounds: vec![vec![]; method.type_params.len()],
        };
        for ((_, formal, _), actual) in method.params.iter().zip(args) {
            if let Some(actual) = actual {
                inference.collect(formal, actual, Out);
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
    fn collect(&mut self, formal: &Type, actual: &Type, direction: Variance) {
        if matches!(actual, Type::Null | Type::Void | Type::Pointer(_)) {
            return;
        }
        match (formal, actual) {
            (Type::Annotated(inner), _) => self.collect(inner, actual, direction),
            (Type::Struct(name), _) if !matches!(actual, Type::ByRef(..)) => {
                if let Some(i) = self.parameters.iter().position(|p| p == name) {
                    self.bounds[i].push((actual.clone(), direction));
                }
            }
            (Type::Array(a), Type::Array(b))
            | (Type::Matrix(a), Type::Matrix(b))
            | (Type::Task(a), Type::Task(b)) => self.collect(a, b, Invariant),
            (Type::ByRef(a, out), Type::ByRef(b, other)) if out == other => {
                self.collect(a, b, Invariant)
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
            Type::Array(t) => Type::Array(nested(t)),
            Type::Matrix(t) => Type::Matrix(nested(t)),
            Type::Task(t) => Type::Task(nested(t)),
            Type::Generic(n, args) => Type::Generic(
                n.clone(),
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
