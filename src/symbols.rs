//! Emit source-level declarations, even while a sibling file is being edited.
use crate::{ast::Loc, cache, frontend::Snapshot, project::Project};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    path::Path,
    time::Instant,
};

fn display_path(file: &Path) -> String {
    let path = file.to_string_lossy();
    if cfg!(windows) {
        if let Some(share) = path.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{share}");
        }
        if let Some(drive) = path.strip_prefix(r"\\?\") {
            return drive.into();
        }
    }
    path.into_owned()
}

pub fn print(project: &Project) -> Result<()> {
    let snapshot = Snapshot::load(project)?;
    let start = Instant::now();
    if let Some(json) = cache::get("symbols", &snapshot.id) {
        cache::trace("symbols", "hit", start);
        io::stdout().lock().write_all(&json)?;
        return Ok(());
    }
    let mut entries = vec![];
    for (input, result) in snapshot.sources.iter().zip(snapshot.trees()) {
        let path = input.path;
        let source = &input.text;
        // An unfinished statement in the open document should not hide library declarations.
        let Ok(units) = result else {
            continue;
        };
        let lines: Vec<_> = source.split('\n').collect();
        let file = display_path(path);
        for unit in units {
            let symbol = |name: &str, kind: &str, owner: &str, loc: &Loc| {
                // Compiler diagnostics count Unicode scalar values. The wire
                // format uses UTF-8 byte columns, including a possible BOM.
                let text = lines[loc.line - 1];
                let bom = usize::from(loc.line == 1 && text.starts_with('\u{feff}'));
                let column = text
                    .char_indices()
                    .nth(loc.column - 1 + bom)
                    .map_or(text.len(), |(byte, _)| byte)
                    + 1;
                json!({
                    "name": name, "kind": kind, "owner": owner, "namespace": unit.namespace,
                    "file": file, "line": loc.line, "column":column,
                    "type": "", "params": [], "typeParams": [], "public": true
                })
            };
            for decl in unit.enums {
                let mut item = symbol(&decl.name, "enum", "", &decl.loc);
                item["type"] = json!(decl.repr.ty().to_string());
                entries.push(item);
                for (loc, name, _) in decl.members {
                    let mut field = symbol(&name, "field", &decl.name, &loc);
                    field["type"] = json!(decl.name);
                    field["instance"] = json!(false);
                    field["setter"] = json!("readonly");
                    entries.push(field);
                }
            }
            let struct_methods: std::collections::HashMap<_, _> = unit
                .classes
                .iter()
                .filter_map(|c| Some((crate::ast::struct_owner(&c.name)?, &c.methods)))
                .collect();
            for s in unit.structs {
                let mut item = symbol(&s.name, "struct", "", &s.loc);
                item["typeParams"] = json!(s.type_params);
                let readonly = s.record == Some(crate::ast::RecordStruct::ReadOnly);
                if s.record.is_some() {
                    item["record"] = json!(true);
                    if readonly {
                        item["readonly"] = json!(true);
                    }
                }
                entries.push(item);
                for (index, (loc, ty, name)) in s.fields.iter().enumerate() {
                    let stored = s.stored_field(index);
                    let kind = if s.record.is_some() && stored.is_none() {
                        "property"
                    } else {
                        "field"
                    };
                    let mut field = symbol(name, kind, &s.name, loc);
                    field["type"] = Value::String(ty.to_string());
                    if let Some((access, setter)) = stored {
                        field["instance"] = json!(true);
                        field["public"] = json!(access.visible());
                        field["access"] = json!(format!("{access:?}").to_ascii_lowercase());
                        field["setter"] = json!(format!("{setter:?}").to_ascii_lowercase());
                    } else if s.record.is_some() {
                        field["instance"] = json!(true);
                        field["access"] = json!("public");
                        field["setter"] = json!(if readonly { "init" } else { "public" });
                    }
                    entries.push(field);
                }
                for member in s.record_members() {
                    if struct_methods.get(&s.name).is_some_and(|methods| {
                        methods.iter().any(|m| {
                            m.name == member.name
                                && (m.name != "<ctor>" || m.base_args.is_some())
                                && m.params.len() == member.params.len()
                                && m.params
                                    .iter()
                                    .zip(&member.params)
                                    .all(|((_, a, _), (b, _))| a == b)
                        })
                    }) {
                        continue;
                    }
                    let mut item = if member.name == "<ctor>" {
                        symbol(&s.name, "constructor", &s.name, &s.loc)
                    } else {
                        symbol(member.name, "method", &s.name, &s.loc)
                    };
                    item["instance"] = json!(true);
                    item["access"] = json!("public");
                    item["type"] = json!(member.result.to_string());
                    item["params"] = Value::Array(
                        member
                            .params
                            .into_iter()
                            .map(|(ty, name)| json!({"name":name, "type":ty.to_string()}))
                            .collect(),
                    );
                    entries.push(item);
                }
            }
            for class in unit.classes {
                let owner = crate::ast::struct_owner(&class.name);
                let kind = if class.delegate {
                    "delegate"
                } else if class.interface {
                    "interface"
                } else {
                    "class"
                };
                let mut item = symbol(&class.name, kind, "", &class.loc);
                item["interfaces"] = json!(
                    class
                        .interfaces
                        .iter()
                        .map(|(_, name)| name.to_string())
                        .collect::<Vec<_>>()
                );
                item["typeParams"] = json!(class.type_params);
                item["static"] = Value::Bool(class.static_class);
                item["abstract"] = json!(class.abstract_class);
                item["sealed"] = json!(class.sealed);
                if class.record {
                    item["record"] = Value::Bool(true);
                }
                let is_top_class = class.name == crate::ast::TOP_LEVEL_CLASS;
                if owner.is_none() && !class.name.is_empty() && !is_top_class {
                    entries.push(item);
                }
                let field_owner = if is_top_class {
                    ""
                } else {
                    owner.as_deref().unwrap_or(&class.name)
                };
                for field in &class.fields {
                    let kind = if field.property { "property" } else { "field" };
                    let mut item = symbol(&field.name, kind, field_owner, &field.loc);
                    item["type"] = Value::String(field.ty.to_string());
                    item["instance"] = Value::Bool(!field.is_static);
                    if field.is_const {
                        item["const"] = Value::Bool(true);
                    }
                    if field.required {
                        item["required"] = Value::Bool(true);
                    }
                    item["public"] = Value::Bool(field.access.visible());
                    item["access"] = json!(format!("{:?}", field.access).to_ascii_lowercase());
                    item["setter"] = json!(if field.is_const {
                        "readonly"
                    } else {
                        match field.setter {
                            crate::ast::Setter::Constructor => "constructor",
                            crate::ast::Setter::Init => "init",
                            crate::ast::Setter::Private => "private",
                            crate::ast::Setter::Protected => "protected",
                            crate::ast::Setter::Public => "public",
                            crate::ast::Setter::Internal => "internal",
                        }
                    });
                    entries.push(item);
                }
                for method in class.methods {
                    if matches!(method.name.as_str(), "#init" | "#cctor") {
                        continue;
                    }
                    // Positional struct constructors are already listed with
                    // the source declaration, before user-defined overloads.
                    if owner.is_some() && method.name == "<ctor>" && method.base_args.is_none() {
                        continue;
                    }
                    let owner = if is_top_class {
                        ""
                    } else {
                        owner.as_deref().unwrap_or(&class.name)
                    };
                    let mut item = if let Some(property) = method.computed_property() {
                        let mut item = symbol(property, "property", owner, &method.loc);
                        item["setter"] = json!("readonly");
                        item
                    } else if method.name == "<ctor>" {
                        symbol(owner, "constructor", owner, &method.loc)
                    } else {
                        symbol(&method.name, "method", owner, &method.loc)
                    };
                    item["instance"] = Value::Bool(method.instance);
                    item["async"] = Value::Bool(method.is_async);
                    item["external"] = Value::Bool(method.external);
                    item["access"] = json!(format!("{:?}", method.access).to_ascii_lowercase());
                    item["dispatch"] = json!(match method.dispatch {
                        crate::ast::Dispatch::Normal => "normal",
                        crate::ast::Dispatch::Virtual => "virtual",
                        crate::ast::Dispatch::Abstract => "abstract",
                        crate::ast::Dispatch::Override => "override",
                        crate::ast::Dispatch::SealedOverride => "sealed override",
                    });
                    item["type"] = Value::String(method.ret.to_string());
                    item["public"] = Value::Bool(method.access.visible());
                    item["typeParams"] = json!(method.type_params);
                    let param_len = method.params.len();
                    let is_params = method.is_params;
                    let param_in = method.param_in.clone();
                    let has_defaults: Vec<bool> =
                        method.param_defaults.iter().map(Option::is_some).collect();
                    item["params"] = Value::Array(
                        method
                            .params
                            .into_iter()
                            .enumerate()
                            .map(|(index, (_, ty, name))| {
                                // Deconstruct uses private output names internally.
                                // Show the original positional property names.
                                let name = if class.record && method.name == "Deconstruct" {
                                    class
                                        .fields
                                        .iter()
                                        .filter(|f| !f.is_static)
                                        .nth(index)
                                        .map_or(name.as_str(), |f| f.name.as_str())
                                } else if name == "#other" {
                                    "other"
                                } else {
                                    &name
                                };
                                let ty_str = if param_in.get(index).copied().unwrap_or(false)
                                    && let crate::ast::Type::ByRef(inner, false) = &ty
                                {
                                    format!("in {inner}")
                                } else if is_params && index + 1 == param_len {
                                    format!("params {ty}")
                                } else {
                                    ty.to_string()
                                };
                                let mut obj = json!({"name":name, "type":ty_str});
                                if has_defaults.get(index).copied().unwrap_or(false) {
                                    obj["optional"] = Value::Bool(true);
                                }
                                obj
                            })
                            .collect(),
                    );
                    entries.push(item);
                }
            }
        }
    }
    let bytes = serde_json::to_vec(&entries)?;
    cache::put("symbols", &snapshot.id, &bytes);
    cache::trace(
        "symbols",
        if cache::enabled() { "miss" } else { "disabled" },
        start,
    );
    io::stdout().lock().write_all(&bytes)?;
    Ok(())
}
