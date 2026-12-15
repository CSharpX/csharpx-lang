//! Lower type references and generic calls throughout a declaration or body.
use super::*;
use crate::ast::{Expr, ExprKind as E, Qualifier, Stmt, StmtKind as S, call_parts};

pub(super) struct Rewrite<'a> {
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
            expansion,
            class,
            params,
            types,
        }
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
        }
        for method in methods {
            self.method(method)?;
        }
        Ok(())
    }

    pub(super) fn fields(&mut self, s: &mut Struct) -> Result<()> {
        for (loc, ty, _) in &mut s.fields {
            self.ty(loc, ty)?;
        }
        Ok(())
    }

    // Resolve nested arguments from the inside out. Each argument then has
    // its final identity before the containing signature is interned.
    fn ty(&mut self, loc: &Loc, ty: &mut Type) -> Result<()> {
        match ty {
            Type::Array(element) | Type::Pointer(element) | Type::ByRef(element, _) => {
                self.ty(loc, element)?
            }
            Type::Struct(name) => {
                if let Some(i) = self.params.iter().position(|p| p == name) {
                    *ty = self.types[i].clone();
                } else if self.expansion.classes.contains(name) {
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
                *ty = if self.expansion.classes.contains(&concrete) {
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
            S::Local(ty, name, init) | S::ForEach(ty, name, init, _) => {
                self.binding(&stmt.loc, name)?;
                if let Some(t) = ty {
                    self.ty(&stmt.loc, t)?;
                }
                self.expr(init)?;
                if let S::ForEach(_, _, _, body) = &mut stmt.kind {
                    self.stmt(body)?;
                }
            }
            S::Unsafe(block) => self.stmt(block)?,
            S::Expr(e) | S::Return(Some(e)) => self.expr(e)?,
            S::While(cond, body) => {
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
            S::Return(None) | S::Break | S::Continue | S::Empty => {}
        }
        Ok(())
    }

    fn expr(&mut self, expr: &mut Expr) -> Result<()> {
        let loc = &expr.loc;
        let arity = match &expr.kind {
            E::GenericCall(_, types, _) => Some(types.len()),
            _ => None,
        };
        match &mut expr.kind {
            E::OutVar(ty, name) => {
                self.binding(loc, name)?;
                if let Some(ty) = ty {
                    self.ty(loc, ty)?;
                }
            }
            E::ByRef(e, _)
            | E::Group(e)
            | E::Unary(_, e)
            | E::Member(e, _)
            | E::Increment(e, ..) => self.expr(e)?,
            E::Binary(_, a, b) | E::Index(a, b) | E::Assign(a, _, b) => {
                self.expr(a)?;
                self.expr(b)?;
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
            E::Invoke(base, _, args) => {
                self.expr(base)?;
                for value in args {
                    self.expr(value)?;
                }
            }
            E::CollectionInit(base, elements) => {
                self.expr(base)?;
                for arg in elements.entries.iter_mut().flatten() {
                    self.expr(arg)?;
                }
            }
            E::NewInstance(ty, args, fields) => {
                for value in args {
                    self.expr(value)?;
                }
                if let Type::Struct(name) = ty {
                    self.binding(loc, name)?; // new T() would require a constructor constraint.
                }
                self.ty(loc, ty)?;
                for (_, value) in fields {
                    self.expr(value)?;
                }
            }
            E::Call(name, args) | E::GenericCall(name, _, args) => {
                for arg in args.iter_mut() {
                    self.expr(arg)?;
                }
                if (crate::stdlib::collection(self.class)
                    || self.class == crate::stdlib::HTTP_CLIENT)
                    && name.starts_with("Intrinsic.")
                {
                    return Ok(());
                }
                let qualified = call_parts(name);
                let (owner, method) = qualified.unwrap_or((self.class, name));
                let spelling = match &expr.qualifier {
                    Some(Qualifier::Value | Qualifier::Predefined) => {
                        ensure!(
                            matches!(expr.kind, E::Call(..)),
                            "{loc}: error CSXX2008: expected a static generic method"
                        );
                        return Ok(());
                    }
                    Some(Qualifier::Type(original)) => original.as_ref(),
                    None => name.as_str(),
                };
                let first = spelling.split('.').next().unwrap_or(spelling);
                self.binding(loc, first)?;
                if qualified.is_some() {
                    ensure!(
                        self.expansion
                            .generic_method(loc, self.class, first, None)?
                            .is_none(),
                        "{loc}: error CSXX2008: '{first}' refers to a method"
                    );
                }
                let id = self.expansion.generic_method(loc, owner, method, arity)?;
                if let E::GenericCall(name, types, args) = &mut expr.kind {
                    let id = id.ok_or_else(|| {
                        anyhow!("{loc}: error CSXX2014: unknown generic method '{name}'")
                    })?;
                    for ty in types.iter_mut() {
                        self.ty(loc, ty)?;
                    }
                    let mut target = self.expansion.request(id, mem::take(types), loc)?;
                    if let Some((class, _)) = call_parts(name) {
                        // Keep the receiver as written. Semantic lookup checks
                        // access to the specialization in its declaring class.
                        target = format!("{class}.{target}");
                    }
                    expr.kind = E::Call(target, mem::take(args));
                } else {
                    ensure!(
                        id.is_none(),
                        "{loc}: error CSXX2014: explicit type arguments required"
                    );
                }
            }
            E::This
            | E::Base
            | E::Integer(_)
            | E::Float(_)
            | E::Null
            | E::Bool(_)
            | E::String(_)
            | E::Name(_) => {}
        }
        Ok(())
    }
}
