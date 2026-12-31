//! A using alias binds a namespace or a complete type once, in the
//! declaration's environment. Never substitute text inside a value path.
use super::is_builtin_type_prefix;
use super::{
    File, HashMap, HashSet, Loc, Resolver, Result, SourceSymbols, Type, ancestors, file_resolver,
    qualify,
};
use crate::{
    ast::{self, Import, UsingAlias},
    stdlib,
};
use anyhow::{bail, ensure};

pub(super) enum Use<'a> {
    Type(&'a Type),
    Namespace,
    Qualified(String),
}

// The resolver sees built-ins before it requests their sources. Apply the
// same arity filter to imports and to never-used aliases.
pub(super) fn builtin_arities(name: &str) -> Option<&'static [usize]> {
    use stdlib::*;
    match name {
        PAIR | DICTIONARY | PRIORITY_QUEUE | GROUPING | LOOKUP => Some(&[2]),
        RESULT => Some(&[0, 2]),
        LIST | HASH_SET | QUEUE | BLOCKING | GENERIC_QUEUE | STACK | CHANNEL_READER
        | CHANNEL_WRITER | NULLABLE | NATIVE_BUFFER | READONLY_SPAN | SPAN | MEMORY
        | READONLY_MEMORY | ARRAY_POOL | MEMORY_POOL | MEMORY_OWNER | JSON_TYPE_INFO | ORDERED
        | SEQUENCE | ITERATOR | ASYNC_SEQUENCE | ASYNC_ITERATOR | "System.Predicate"
        | "System.Comparison" => Some(&[1]),
        IMMUTABLE_ARRAY | OPTION | CHANNEL | VECTOR128 | VECTOR256 | TASK | VALUE_TASK => {
            Some(&[0, 1])
        }
        "System.Func" => Some(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17]),
        "System.Action" => Some(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]),
        // LINQ implementation types are registered before loading the
        // library. A missing arity here lets Generator<T> shadow an
        // unrelated Generator brought in by a using static directive.
        "System.Linq.RangeIterator" | "System.Linq.IndexOrder" | "System.Linq.Enumerable" => {
            Some(&[0])
        }
        "System.Linq.Source"
        | "System.Linq.Generator"
        | "System.Linq.Filter"
        | "System.Linq.Window"
        | "System.Linq.Tail"
        | "System.Linq.Chunks"
        | "System.Linq.Defaulted"
        | "System.Linq.Combined"
        | "System.Linq.LookupKey"
        | "System.Linq.OrderPlan"
        | "System.Linq.PreparedOrder"
        | "System.Linq.Reversed" => Some(&[1]),
        "System.Linq.Projection"
        | "System.Linq.OrderLevel"
        | "System.Linq.Unique"
        | "System.Linq.QueryPair" => Some(&[2]),
        "System.Linq.Flatten"
        | "System.Linq.Zipped"
        | "System.Linq.Grouped"
        | "System.Linq.KeyedFold"
        | "System.Linq.GroupResults" => Some(&[3]),
        "System.Linq.Joined" => Some(&[4]),
        _ if is_builtin_type_prefix(name) && !name.starts_with("System.Linq.") => Some(&[0]),
        _ => None,
    }
}

pub(super) fn intrinsic(name: &str) -> bool {
    matches!(
        name,
        "System.Console"
            | "System.Math"
            | "System.IO.File"
            | "System.IO.Directory"
            | "System.IO.Path"
            | "System.Object"
            | "System.Environment"
            | "System.Array"
    )
}

pub(super) fn owner(t: &Type) -> Option<String> {
    Some(
        match t {
            Type::Struct(n) | Type::Class(n) => return Some(n.clone()),
            Type::Enum(d) => return Some(d.name.clone()),
            Type::Int => "System.Int32",
            Type::Long => "System.Int64",
            Type::UInt => "System.UInt32",
            Type::ULong => "System.UInt64",
            Type::Bool => "System.Boolean",
            Type::Char => "System.Char",
            Type::SByte => "System.SByte",
            Type::Byte => "System.Byte",
            Type::Short => "System.Int16",
            Type::UShort => "System.UInt16",
            Type::Half => "System.Half",
            Type::BFloat16 => "CSharpX.BFloat16",
            Type::Float => "System.Single",
            Type::Double => "System.Double",
            Type::Decimal => "System.Decimal",
            Type::String => "System.String",
            _ => return None,
        }
        .to_owned(),
    )
}

fn resolve_import(
    import: &mut Import,
    types: &HashSet<String>,
    value_types: &HashSet<String>,
    namespaces: &HashSet<String>,
    required: &mut HashSet<String>,
) -> Result<()> {
    let absolute = import.path.starts_with("global::");
    if absolute {
        import.path = import.path["global::".len()..].to_owned();
    }
    let import_scope = if absolute { "" } else { &import.scope };
    if import.is_static {
        let owner = ancestors(import_scope)
            .map(|scope| qualify(scope, &import.path))
            .find(|candidate| types.contains(candidate));
        let Some(owner) = owner else {
            bail!(
                "{}: error CSXX2016: unknown type '{}' in using static",
                import.loc,
                import.path
            );
        };
        ensure!(
            !is_builtin_type_prefix(&owner),
            "{}: error CSXX2016: using static requires a source-defined type, found '{owner}'",
            import.loc
        );
        import.path = if value_types.contains(&owner) {
            ast::struct_members(&owner)
        } else {
            owner
        };
        return Ok(());
    }
    if matches!(
        import.path.as_str(),
        "System"
            | "System.IO"
            | "System.Buffers"
            | "System.Runtime.CompilerServices"
            | "System.Runtime.InteropServices"
            | "System.Runtime.Intrinsics"
            | "System.Runtime.Intrinsics.X86"
            | "System.Runtime.Intrinsics.Arm"
    ) {
        return Ok(());
    }
    let Some(path) = ancestors(import_scope)
        .map(|scope| qualify(scope, &import.path))
        .find(|candidate| namespaces.contains(candidate))
    else {
        bail!(
            "{}: error CSXX2016: unknown namespace '{}'",
            import.loc,
            import.path
        );
    };
    if path == "System.Linq" && !import.implicit {
        required.insert(stdlib::LINQ.into());
    }
    import.path = path;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    file: &mut File,
    required: &mut HashSet<String>,
    types: &HashSet<String>,
    values: &HashSet<String>,
    refs: &HashSet<String>,
    enums: &HashMap<String, Type>,
    namespaces: &HashSet<String>,
    symbols: &SourceSymbols,
    nested: bool,
) -> Result<()> {
    // Outer scopes precede inner ones. Peers are never visible on a RHS,
    // even if an earlier directive has already been bound.
    file.aliases.sort_by_key(|a| a.scope.len());
    if !file.aliases.is_empty() {
        file.imports.sort_by_key(|u| u.scope.len());
    }
    let mut imported = 0;
    for i in 0..=file.aliases.len() {
        while imported < file.imports.len()
            && (i == file.aliases.len()
                || file.imports[imported].scope.len() < file.aliases[i].scope.len())
        {
            let (prior, pending) = file.imports.split_at_mut(imported);
            let u = &mut pending[0];
            let outer = file.aliases[..i].partition_point(|a| a.scope.len() < u.scope.len());
            if outer != 0 || (u.path.contains("::") && !u.path.starts_with("global::")) {
                let count = prior.partition_point(|v| v.scope.len() < u.scope.len());
                let mut r = file_resolver(
                    required,
                    types,
                    values,
                    refs,
                    enums,
                    namespaces,
                    &u.scope,
                    &prior[..count],
                    symbols,
                    nested,
                );
                r.aliases = &file.aliases[..outer];
                let resolved = match r.alias_use(&u.loc, &u.path)? {
                    Some(Use::Qualified(path)) => Some(path),
                    Some(Use::Namespace) => r.namespace_alias(&u.path).map(str::to_owned),
                    Some(Use::Type(t)) => owner(t),
                    None => None,
                };
                if let Some(path) = resolved {
                    u.path = format!("global::{path}");
                }
            }
            resolve_import(u, types, values, namespaces, required)?;
            if u.is_static {
                symbols.check_type_access(&u.loc, None, &u.path)?;
            }
            imported += 1;
        }
        if i == file.aliases.len() {
            break;
        }
        let (earlier, pending) = file.aliases.split_at_mut(i);
        let current = &mut pending[0];
        let loc = &current.loc;
        ensure!(
            !earlier
                .iter()
                .any(|a| a.scope == current.scope && a.name == current.name),
            "{loc}: error CSXX2016: duplicate using alias '{}'",
            current.name
        );
        let outer = earlier.partition_point(|a| a.scope.len() < current.scope.len());
        let imports = &file.imports[..imported];
        let mut r = file_resolver(
            required,
            types,
            values,
            refs,
            enums,
            namespaces,
            &current.scope,
            imports,
            symbols,
            nested,
        );
        r.aliases = &earlier[..outer];
        r.alias_rhs = true;
        if let Type::Struct(path) = &current.target {
            // A namespace has no value type. Keep it distinct to make N::T
            // unambiguous even when N is also the name of a local variable.
            let prefix = match r.alias_use(loc, path)? {
                Some(Use::Qualified(n)) => Some(n),
                Some(Use::Namespace) => r.namespace_alias(path).map(str::to_owned),
                Some(Use::Type(_)) => None,
                None => ancestors(&current.scope)
                    .map(|s| qualify(s, path))
                    .find(|n| r.known_namespace_exact(n) || types.contains(n) || intrinsic(n)),
            };
            if let Some(canonical) = prefix {
                if r.known_namespace_exact(&canonical) {
                    current.namespace = true;
                    current.target = Type::Struct(canonical);
                    continue;
                }
                if intrinsic(&canonical) {
                    current.target = Type::Struct(canonical);
                    continue;
                }
            }
        }
        r.ty(loc, &mut current.target)?;
        ensure!(
            !matches!(current.target, Type::Annotated(_)),
            "{loc}: error CSXX2016: a using alias cannot name a nullable reference type"
        );
    }
    Ok(())
}

impl Resolver<'_> {
    pub(super) fn known_namespace_exact(&self, name: &str) -> bool {
        matches!(name, "System" | "System.IO") || self.namespaces.contains(name)
    }

    fn namespace_alias(&self, name: &str) -> Option<&str> {
        self.aliases
            .iter()
            .rev()
            .find(|a| a.name == name)
            .and_then(|a| match &a.target {
                Type::Struct(n) if a.namespace => Some(n.as_str()),
                _ => None,
            })
    }

    pub(super) fn alias_use(&self, loc: &Loc, name: &str) -> Result<Option<Use<'_>>> {
        if let Some((prefix, rest)) = name.split_once("::") {
            if prefix == "global" {
                return Ok(Some(Use::Qualified(rest.to_owned())));
            }
            let Some(target) = self.namespace_alias(prefix) else {
                bail!(
                    "{loc}: error CSXX2016: '{}' is not a namespace alias",
                    prefix
                );
            };
            return Ok(Some(Use::Qualified(qualify(target, rest))));
        }
        if self.aliases.is_empty() {
            return Ok(None);
        }
        let (first, tail) = name.split_once('.').unwrap_or((name, ""));
        if !self.aliases.iter().any(|a| a.name == first) || self.is_type_param(first) {
            return Ok(None);
        }
        if let Some(owner) = self.enclosing
            && ancestors(owner)
                .take_while(|s| *s != self.namespace)
                .any(|s| self.types.contains(&qualify(s, first)))
        {
            return Ok(None);
        }
        for scope in ancestors(self.namespace) {
            let local = qualify(scope, first);
            let declared = self.types.contains(&local) || self.known_namespace_exact(&local);
            if let Some(UsingAlias {
                target, namespace, ..
            }) = self
                .aliases
                .iter()
                .find(|a| a.name == first && a.scope == scope)
            {
                ensure!(
                    !declared,
                    "{loc}: error CSXX2016: using alias '{first}' conflicts with a declaration in the same scope"
                );
                if tail.is_empty() {
                    return Ok(Some(if *namespace {
                        Use::Namespace
                    } else {
                        Use::Type(target)
                    }));
                }
                if let Type::Struct(owner) = target {
                    return Ok(Some(Use::Qualified(qualify(owner, tail))));
                }
                return Ok(None);
            }
            if declared
                || self
                    .imports
                    .iter()
                    .any(|u| u.scope == scope && self.types.contains(&qualify(&u.path, first)))
            {
                break;
            }
        }
        Ok(None)
    }
}
