//! Bind a child using its enclosing type's captured arguments. A generic
//! segment carries cumulative arity in its symbol. Its concrete arguments
//! always live in Type::Generic and go through ordinary substitution.
use super::{AliasUse, Loc, Resolver, Result, Type, ancestors, ast, qualify};

fn split_arity(name: &str) -> Option<(&str, usize)> {
    let (base, arity) = name.rsplit_once("#arity")?;
    Some((base, arity.parse().ok()?))
}

impl Resolver<'_> {
    /// For an open lexical scope, the captured arguments are exactly the
    /// first N parameters. Method parameters are never part of that prefix.
    fn captured(&self, scope: &str) -> Option<Vec<Type>> {
        let (_, count) = split_arity(scope)?;
        Some(
            self.parameters
                .get(..count)?
                .iter()
                .cloned()
                .map(Type::Struct)
                .collect(),
        )
    }

    pub(super) fn declaring_type(&self, name: String) -> Type {
        if self.static_members.generic_owners.contains(&name)
            && let Some(args) = self.captured(&name)
        {
            return Type::Generic(name, args);
        }
        Type::Struct(name)
    }

    /// A qualified child can itself be an owner. Rebase all intermediate
    /// arities on the captured prefix (e.g. Alias.B<U>.C with Alias=A<int>).
    pub(super) fn child_symbol(
        &self,
        loc: &Loc,
        scope: &str,
        captured: usize,
        path: &str,
        own: usize,
    ) -> Result<Option<String>> {
        let child = self.find_child(scope, captured, path, own);
        if let Some(symbol) = &child {
            self.static_members
                .check_type_access(loc, self.enclosing, symbol)?;
        }
        Ok(child)
    }

    fn find_child(&self, scope: &str, captured: usize, path: &str, own: usize) -> Option<String> {
        if !self.static_members.generic_owners.contains(scope) {
            return None;
        }
        let mut symbol = scope.to_owned();
        let mut rest = path;
        while let Some((segment, tail)) = rest.split_once('.') {
            let (name, relative) = split_arity(segment).unwrap_or((segment, 0));
            symbol = ast::type_owner(&qualify(&symbol, name), captured + relative);
            rest = tail;
        }
        let child = qualify(&symbol, rest);
        let total = captured + own;
        self.static_members
            .arities
            .get(&child)?
            .contains(&total)
            .then(|| self.static_members.symbol(child, total))
    }

    /// The return type contains only the inherited prefix. Explicit
    /// arguments must still be looked up in the caller's environment.
    pub(super) fn nested_type(&self, loc: &Loc, name: &str, own: usize) -> Result<Option<Type>> {
        if self.static_members.generic_owners.is_empty() || self.is_type_param(name) {
            return Ok(None);
        }
        if !self.aliases.is_empty()
            && let Some((first, tail)) = name.split_once('.')
            && let Some(AliasUse::Type(Type::Generic(owner, args))) = self.alias_use(loc, first)?
            && let Some(child) = self.child_symbol(loc, owner, args.len(), tail, own)?
        {
            return Ok(Some(Type::Generic(child, args.clone())));
        }
        if !self.parameters.is_empty()
            && let Some(owner) = self.enclosing
        {
            for scope in ancestors(owner).take_while(|s| *s != self.namespace) {
                if let Some((_, n)) = split_arity(scope)
                    && let Some(child) = self.child_symbol(loc, scope, n, name, own)?
                    && let Some(args) = self.captured(scope)
                {
                    return Ok(Some(Type::Generic(child, args)));
                }
            }
        }
        Ok(None)
    }
}
