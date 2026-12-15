//! These sources travel inside the compiler. Only referenced templates enter
//! the specialization queue, so programs using neither collection pay no cost.
use crate::{ast::File, parser};
use anyhow::Result;
use std::{collections::HashSet, path::Path};

pub const EXCEPTION: &str = "System.Exception";
pub const PAIR: &str = "System.Collections.Generic.KeyValuePair";
pub const LIST: &str = "System.Collections.Generic.List";
pub const DICTIONARY: &str = "System.Collections.Generic.Dictionary";

pub fn is_pair(name: &str) -> bool {
    name.split('<').next() == Some(PAIR)
}

pub fn collection(name: &str) -> bool {
    matches!(name.split('<').next(), Some(LIST | DICTIONARY))
}

pub fn append(files: &mut Vec<File>, required: &HashSet<String>) -> Result<()> {
    for (name, path, source) in [
        (
            EXCEPTION,
            "stdlib/Exception.csxx",
            include_str!("../stdlib/Exception.csxx"),
        ),
        (
            PAIR,
            "stdlib/KeyValuePair.csxx",
            include_str!("../stdlib/KeyValuePair.csxx"),
        ),
        (
            LIST,
            "stdlib/List.csxx",
            include_str!("../stdlib/List.csxx"),
        ),
        (
            DICTIONARY,
            "stdlib/Dictionary.csxx",
            include_str!("../stdlib/Dictionary.csxx"),
        ),
    ] {
        if !(required.contains(name) || name == PAIR && required.contains(DICTIONARY)) {
            continue;
        }
        // The reserved System namespace cannot be provided by user code.
        // Each embedded template uses only its own parameters and primitives.
        let mut units = parser::parse_units(Path::new(path), source)?;
        for file in &mut units {
            for ty in file
                .classes
                .iter_mut()
                .map(|c| &mut c.name)
                .chain(file.structs.iter_mut().map(|s| &mut s.name))
            {
                *ty = format!("{}.{}", file.namespace, ty);
            }
        }
        files.extend(units);
    }
    Ok(())
}
