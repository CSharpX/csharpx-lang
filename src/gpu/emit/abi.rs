//! The plan, raw launchers and portable capture packets share one scalar ABI.
//! A descriptor's byte offset inside its record is unrelated to the offset
//! of the corresponding scalar in a kernel parameter area.
use super::{Backend, Function, Module, Type, host_type, name, widen_integer};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(in crate::gpu) fn width(ty: &Type) -> Result<usize> {
    Ok(match ty {
        Type::Bool | Type::Byte | Type::SByte => 1,
        Type::Half | Type::BFloat16 | Type::Short | Type::UShort => 2,
        Type::Float | Type::Int | Type::UInt => 4,
        Type::Pointer(_) | Type::Long | Type::ULong | Type::Double => 8,
        _ => bail!("unsupported GPU parameter '{ty}'"),
    })
}

pub(super) fn bridge_type(ty: &Type) -> &Type {
    if *ty == Type::Bool || widen_integer(ty) {
        &Type::Int
    } else {
        ty
    }
}

pub(super) fn access(module: &Module, name: &str, f: &Function) -> &'static str {
    if super::super::specialize::is_closed(&module.generic, name) {
        "private"
    } else {
        module.records.host_access(f)
    }
}

pub(in crate::gpu) fn launch_abi<'a>(
    module: &'a Module,
    backend: Backend,
    effects: &[super::super::effects::Summary],
) -> Result<BTreeMap<&'a str, Value>> {
    let mut entries = BTreeMap::new();
    for (id, f) in module.program.functions.iter().enumerate() {
        if f.external.is_some() || !module.entries.contains(name(f)?) {
            continue;
        }
        let entry = name(f)?;
        let access = access(module, entry, f);
        let tile = module.tiles.get(&id);
        let aclnn = tile.is_some_and(|p| p.uses_aclnn(backend));
        let raw = tile.is_none() && access == "public";
        let abi = module.records.entry(f)?;
        let mut params = Vec::with_capacity(abi.params.len());
        let mut end = 0;
        let mut layout = String::new();
        let slots = if tile.is_some() { 0 } else { 6 };
        for (index, p) in abi.params.iter().enumerate() {
            let root = f
                .local_names
                .iter()
                .find(|(slot, _, _)| *slot == p.input)
                .map(|(_, n, _)| n.clone())
                .unwrap_or_else(|| format!("v{}", p.input));
            let path = std::iter::once(&root).chain(&p.fields).collect::<Vec<_>>();
            let pointer = matches!(p.ty, Type::Pointer(_));
            let bytes = width(&p.ty)?;
            let host = bridge_type(&p.ty);
            let offset = usize::next_multiple_of(end, bytes);
            end = offset + bytes;
            layout.push_str(&bytes.to_string());
            params.push(json!({
                "index":index, "input":p.input, "field_path":path,
                "record_offset":p.record_offset, "symbol":p.name,
                "type":p.ty.to_string(), "host_type":host_type(host),
                "is_pointer":pointer, "address_space":if pointer {"global"} else {"value"},
                "raw_bytes":bytes, "align":bytes, "raw_offset":raw.then_some(offset),
                "host_bytes":width(host)?,
                "host_index":(!aclnn).then_some(index + if tile.is_some() {0} else {7}),
                "cpu_capture_offset":(backend == Backend::Cpu).then_some(8*(slots+index)),
                "portable_capture_offset":(backend != Backend::Nvidia).then_some(8*(slots+index)),
            }));
        }
        entries.insert(
            entry,
            json!({
                "kind":if aclnn {"aclnn"} else if tile.is_some() {"tile"} else {"kernel"},
                "access":access, "raw_launch":raw, "layout":raw.then_some(layout),
                "raw_extent":raw.then_some(end), "source_count":f.param_count,
                "launcher":(!aclnn).then(||format!("gpu_launch_{entry}")),
                "stream_index":(!aclnn).then_some(if tile.is_some() {params.len()} else {6}),
                "cpu_capture_bytes":(backend == Backend::Cpu).then_some(8*(slots+params.len())),
                "portable_capture_bytes":(backend != Backend::Nvidia).then_some(8*(slots+params.len())),
                "software_fp64": module.sync[id].software_fp64,
                "effects":effects[id].describe(module.sync[id]),
                "globals":module.globals.used(id).iter().enumerate().map(|(position,&i)| {
                    let symbol = &module.globals.fields[i];
                    json!({"name":symbol.name,"type":symbol.ty.to_string(),"bytes":symbol.bytes,
                        "count":symbol.count, "constant":symbol.constant,
                        "host_index":(backend != Backend::Nvidia).then_some(7+params.len()+position),
                        "effects":effects[id].global_effects(i)})
                }).collect::<Vec<_>>(),
                "images":super::super::image::describe(&module.handles[id].images),
                "conditional_handles":module.handles[id].conditions,
                "parameters":params
            }),
        );
        if let Some(frame) = module.sync[id].frame {
            entries.get_mut(entry).unwrap()["aiv_frame"] = serde_json::to_value(frame)?;
        }
        if let Some(max) = super::packed_lanes(module.sync[id], backend) {
            entries.get_mut(entry).unwrap()["packed_grid_max_threads"] = json!(max);
        }
    }
    Ok(entries)
}
