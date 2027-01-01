//! Tuples share an ordinary mutable structure per arity. Until closure
//! conversion has resolved field references, a source type also carries its
//! positional aliases. Both delimiters are illegal in source identifiers.
use crate::ast::{Access, File, Loc, Setter, Struct, Type};
use anyhow::{Result, ensure};
use std::collections::{HashMap, HashSet};

const PREFIX: &str = "#ValueTuple";

pub(crate) fn is_tuple(name: &str) -> bool {
    name.starts_with(PREFIX)
}

pub(crate) fn value(ty: &Type) -> bool {
    matches!(ty, Type::Struct(n) if is_tuple(n))
}

pub(crate) fn storage(name: &str) -> &str {
    if is_tuple(name) {
        name.split('|').next().unwrap()
    } else {
        name
    }
}

fn reserved(name: &str, pos: usize) -> bool {
    matches!(
        name,
        "Rest" | "ToString" | "Equals" | "GetHashCode" | "Deconstruct" | "CompareTo"
    ) || name.strip_prefix("Item").is_some_and(|s| {
        s.parse::<usize>()
            .is_ok_and(|i| i > 0 && i != pos + 1 && i.to_string() == s)
    })
}

// Explicit names take priority over inferred names. Two equal inferred
// names both disappear, leaving the ordinary ItemN members available.
pub(crate) fn signature(loc: &Loc, fields: &[(Option<String>, bool)]) -> Result<String> {
    ensure!(
        fields.len() >= 2,
        "{loc}: error CSXX1003: a tuple requires two or more elements"
    );
    let mut explicit = HashSet::new();
    let mut inferred = HashMap::new();
    for (i, (field, written)) in fields.iter().enumerate() {
        if let Some(name) = field {
            if *written {
                ensure!(
                    !reserved(name, i),
                    "{loc}: error CSXX1003: invalid tuple element name '{name}' at position {}",
                    i + 1
                );
                ensure!(
                    explicit.insert(name),
                    "{loc}: error CSXX1003: duplicate tuple element name '{name}'"
                );
            } else {
                *inferred.entry(name).or_insert(0usize) += 1;
            }
        }
    }
    let mut name = format!("{PREFIX}{}", fields.len());
    for (i, (field, written)) in fields.iter().enumerate() {
        name.push('|');
        if let Some(key) = field
            && (*written || (!reserved(key, i) && !explicit.contains(key) && inferred[key] == 1))
        {
            name.push_str(key);
        }
    }
    Ok(name)
}

pub(crate) fn field(owner: &str, alias: &str) -> Option<String> {
    if !is_tuple(owner) || alias.is_empty() {
        return None;
    }
    let index = owner.split('|').skip(1).position(|s| s == alias)?;
    Some(format!("Item{}", index + 1))
}

pub(crate) fn templates(first: &mut File, required: &HashSet<String>) {
    let mut names: Vec<_> = required.iter().filter(|n| is_tuple(n)).collect();
    names.sort();
    for name in names {
        let arity = name[PREFIX.len()..]
            .parse::<usize>()
            .expect("generated tuple arity");
        let params: Vec<_> = (1..=arity).map(|i| format!("T{i}")).collect();
        let fields = params
            .iter()
            .enumerate()
            .map(|(i, t)| {
                (
                    first.loc.clone(),
                    Type::Struct(t.clone()),
                    format!("Item{}", i + 1),
                )
            })
            .collect();
        first.structs.push(Struct {
            loc: first.loc.clone(),
            name: name.clone(),
            type_params: params,
            fields,
            stored_fields: vec![(Access::Public, Setter::Public); arity],
            ..Default::default()
        });
    }
}
