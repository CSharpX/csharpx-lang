//! Resolve reference objects separately from inline struct values.
use super::*;
use ast::{Class, ClassField, Setter, Struct};

pub(super) type Members = HashMap<String, Vec<ClassField>>;

pub(super) fn register(
    class: &Class,
    members: &mut Members,
    layouts: &mut Vec<Struct>,
) -> Result<()> {
    let name = &class.name;
    if class.static_class {
        ensure!(
            class.fields.is_empty() && class.methods.iter().all(|m| !m.instance),
            "{}: error CSXX2017: static class '{name}' cannot contain instance members",
            class.loc
        );
        return Ok(());
    }
    let methods: HashSet<_> = class
        .methods
        .iter()
        .filter_map(|m| m.name.split('<').next())
        .collect();
    for field in &class.fields {
        ensure!(
            !methods.contains(field.name.as_str()),
            "{}: error CSXX2002: conflicting member '{}.{}'",
            field.loc,
            name,
            field.name
        );
    }
    // The LLVM payload and the corresponding GC map follow field order.
    // Source references to this class always use Type::Class, even recursively.
    layouts.push(Struct {
        loc: class.loc.clone(),
        name: name.clone(),
        type_params: vec![],
        fields: class
            .fields
            .iter()
            .map(|f| (f.loc.clone(), f.ty.clone(), f.name.clone()))
            .collect(),
    });
    members.insert(name.clone(), class.fields.clone());
    Ok(())
}

impl Checker<'_> {
    // Access applies to a generic declaration across all of its closed types.
    fn same_declaration(&self, class: &str) -> bool {
        self.definition.class.split('<').next() == class.split('<').next()
    }

    pub(super) fn this(&self, loc: &Loc) -> Result<Expr> {
        ensure!(
            self.definition.method.instance,
            "{loc}: error CSXX2017: an instance member requires an object in a static context"
        );
        Ok(local(0, Type::Class(self.definition.class.clone())))
    }

    pub(super) fn has_member(&self, name: &str) -> bool {
        self.objects
            .get(&self.definition.class)
            .is_some_and(|fields| fields.iter().any(|f| f.name == name))
    }

    pub(super) fn variable(&self, loc: &Loc, name: &str) -> Result<Expr> {
        if let Some(slot) = self.find(name) {
            return Ok(local(slot, self.locals[slot].clone()));
        }
        if self.has_member(name) && !self.scopes.iter().any(|s| s.declared.contains(name)) {
            return self.member(loc, self.this(loc)?, name);
        }
        bail!("{loc}: error CSXX2005: unknown local '{name}'")
    }

    pub(super) fn object_field(
        &self,
        loc: &Loc,
        class: &str,
        name: &str,
    ) -> Result<(usize, &ClassField)> {
        let (index, field) = self
            .objects
            .get(class)
            .and_then(|fields| fields.iter().enumerate().find(|(_, f)| f.name == name))
            .ok_or_else(|| {
                anyhow!("{loc}: error CSXX2017: '{class}' has no field or property '{name}'")
            })?;
        ensure!(
            field.access.visible() || self.same_declaration(class),
            "{loc}: error CSXX2017: '{class}.{name}' is private"
        );
        Ok((index, field))
    }

    fn writable(
        &self,
        loc: &Loc,
        class: &str,
        field: &ClassField,
        own_receiver: bool,
    ) -> Result<()> {
        let allowed = match field.setter {
            Setter::Public => true,
            Setter::Private => self.same_declaration(class),
            Setter::Constructor => {
                own_receiver
                    && self.definition.class == class
                    && self.definition.method.name == "<ctor>"
            }
        };
        ensure!(
            allowed,
            "{loc}: error CSXX2017: '{}.{}' is read-only or its setter is private",
            class,
            field.name
        );
        Ok(())
    }

    pub(super) fn check_write(
        &self,
        loc: &Loc,
        owner: &Expr,
        index: usize,
        through_value: bool,
    ) -> Result<()> {
        let Type::Class(class) = &owner.ty else {
            unreachable!("object field requires a class")
        };
        let field = &self.objects[class][index];
        // Reading a value-type property produces a copy, not assignable storage.
        ensure!(
            !through_value || !field.property,
            "{loc}: error CSXX2017: cannot mutate a field of the value returned by property '{}'",
            field.name
        );
        self.writable(
            loc,
            class,
            field,
            self.definition.method.instance && matches!(owner.kind, E::Load(0)),
        )
    }

    pub(super) fn arguments(
        &self,
        loc: &Loc,
        class: &str,
        method: &Method,
        args: &[ast::Expr],
    ) -> Result<Vec<Expr>> {
        let label = if method.name == "<ctor>" {
            class.to_owned()
        } else {
            format!("{class}.{}", method.name)
        };
        ensure!(
            method.access.visible() || self.same_declaration(class),
            "{loc}: error CSXX2008: '{label}' is private"
        );
        ensure!(
            args.len() == method.params.len(),
            "{loc}: error CSXX2008: '{label}' expects {} arguments",
            method.params.len()
        );
        args.iter()
            .zip(&method.params)
            .map(|(arg, (_, ty, _))| self.convert(&arg.loc, self.expr(arg)?, ty.clone()))
            .collect()
    }

    pub(super) fn invoke(
        &self,
        loc: &Loc,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let Type::Class(class) = &receiver.ty else {
            bail!(
                "{loc}: error CSXX2017: '{}' has no instance method '{name}'",
                receiver.ty
            )
        };
        let &(index, method) = self
            .symbols
            .get(&(class, name))
            .ok_or_else(|| anyhow!("{loc}: error CSXX2008: unknown method '{class}.{name}'"))?;
        ensure!(
            method.instance,
            "{loc}: error CSXX2017: static method '{class}.{name}' requires a type name"
        );
        let args = self.arguments(loc, class, method, args)?;
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::InstanceCall(index, Box::new(receiver), args),
        })
    }

    pub(super) fn new_object(
        &self,
        loc: &Loc,
        class: &str,
        args: &[ast::Expr],
        fields: &[(String, ast::Expr)],
    ) -> Result<Expr> {
        ensure!(
            self.objects.contains_key(class) && !self.contracts.is_interface(class),
            "{loc}: error CSXX2017: cannot instantiate '{class}'"
        );
        let (constructor, args) = if let Some(&(id, method)) = self.symbols.get(&(class, "<ctor>"))
        {
            (Some(id), self.arguments(loc, class, method, args)?)
        } else {
            ensure!(
                args.is_empty(),
                "{loc}: error CSXX2017: '{class}' has only a parameterless constructor"
            );
            (None, vec![])
        };
        let mut seen = HashSet::new();
        let mut values = vec![];
        for (name, value) in fields {
            let (index, field) = self.object_field(&value.loc, class, name)?;
            self.writable(&value.loc, class, field, false)?;
            ensure!(
                seen.insert(index),
                "{}: error CSXX2002: duplicate initialization of '{name}'",
                value.loc
            );
            values.push((
                index,
                self.convert(&value.loc, self.expr(value)?, field.ty.clone())?,
            ));
        }
        Ok(Expr {
            ty: Type::Class(class.into()),
            kind: E::NewObject {
                constructor,
                args,
                fields: values,
            },
        })
    }
}
