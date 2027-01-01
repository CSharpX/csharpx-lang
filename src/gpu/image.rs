//! GPU-only typed texture and surface intrinsics. The source is parsed as
//! ordinary declarations. Only compiler-owned methods get generic forms.
use crate::ast::{Method, ParameterRule, Type};
use anyhow::Result;
use std::{collections::HashMap, fmt::Write, path::Path};

pub(super) fn declare(out: &mut String) -> Result<()> {
    for (op, tail) in [
        ("tex1Dfetch", "int x"),
        ("tex1D", "float x"),
        ("tex2D", "float x, float y"),
        ("tex3D", "float x, float y, float z"),
        ("tex1DLayered", "float x, int layer"),
        ("tex2DLayered", "float x, float y, int layer"),
        ("tex1DLod", "float x, float level"),
        ("tex2DLod", "float x, float y, float level"),
        ("tex3DLod", "float x, float y, float z, float level"),
        ("tex1DLayeredLod", "float x, int layer, float level"),
        (
            "tex2DLayeredLod",
            "float x, float y, int layer, float level",
        ),
    ] {
        writeln!(
            out,
            r#"[DllImport("__Internal", EntryPoint = "gpu_image_{op}")]
    static extern float {op}(ulong image, {tail});"#
        )?;
    }
    for (shape, coords) in [
        ("1D", "int x"),
        ("2D", "int x, int y"),
        ("3D", "int x, int y, int z"),
        ("1DLayered", "int x, int layer"),
        ("2DLayered", "int x, int y, int layer"),
    ] {
        for (mode, ret, prefix) in [("read", "float", ""), ("write", "void", "float value, ")] {
            let name = format!("surf{shape}{mode}");
            for boundary in ["", ", int boundaryMode"] {
                let suffix = if boundary.is_empty() { "" } else { "_mode" };
                writeln!(
                    out,
                    r#"[DllImport("__Internal", EntryPoint = "gpu_image_{name}{suffix}")]
    static extern {ret} {name}({prefix}ulong image, {coords}{boundary});"#
                )?;
            }
        }
    }
    Ok(())
}

pub(super) type Intrinsics = HashMap<(usize, usize), String>;

pub(super) fn templates(methods: &mut Vec<Method>) -> Intrinsics {
    let mut intrinsics = HashMap::new();
    let mut templates = Vec::new();
    for method in methods
        .iter()
        .filter(|m| m.name.starts_with("tex") || m.name.starts_with("surf"))
    {
        let mut m = method.clone();
        // A generic device intrinsic has no host linker symbol. Binding it
        // as a P/Invoke would collide across its closed type arguments.
        let Some(crate::ast::FfiAttr::Import {
            entry_point: Some(symbol),
            ..
        }) = m.ffi.take()
        else {
            unreachable!()
        };
        intrinsics.insert((m.loc.line, m.loc.column), symbol);
        let param = Type::Struct("T".into());
        if m.name.ends_with("write") {
            m.params[0].1 = param;
        } else {
            m.ret = param;
        }
        m.type_params.push("T".into());
        m.rules.push(ParameterRule {
            name: "T".into(),
            unmanaged: true,
            reference: Some(false),
            ..Default::default()
        });
        templates.push(m);
    }
    methods.extend(templates);
    intrinsics
}

pub(super) fn resolve(program: &mut crate::hir::Program, intrinsics: &Intrinsics) {
    for f in &mut program.functions {
        if let Some((_, loc)) = &f.source
            && loc.file == Path::new("<gpu>")
            && let Some(symbol) = intrinsics.get(&(loc.line, loc.column))
        {
            f.external = Some(symbol.clone());
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Image {
    pub surface: bool,
    pub rank: u8,
    pub layered: bool,
    pub kind: u8,
    read: bool,
    pub write: bool,
}

pub(super) type Uses = std::collections::BTreeMap<usize, Image>;

pub(super) fn describe(uses: &Uses) -> Vec<serde_json::Value> {
    uses.iter().map(|(input, image)| serde_json::json!({
        "input":input, "kind":if image.surface {"surface"} else {"texture"},
        "rank":image.rank, "layered":image.layered,
        "x_unit":if image.surface {"bytes"} else if image.rank==0 {"elements"} else {"sampler"},
        "element":(["int","uint","float"][image.kind as usize]),
        "access":if !image.write {"read"} else if image.read {"read_write"} else {"write"},
    })).collect()
}

pub(super) fn element(f: &crate::hir::Function) -> &Type {
    if f.ret == Type::Void {
        &f.locals[0]
    } else {
        &f.ret
    }
}

fn intrinsic(name: &str, f: &crate::hir::Function) -> anyhow::Result<(usize, Image)> {
    let surface = name.starts_with("surf");
    let rank = if name == "tex1Dfetch" {
        0
    } else if name.contains("1D") {
        1
    } else if name.contains("2D") {
        2
    } else {
        3
    };
    let layered = name.contains("Layered");
    let kind = match element(f) {
        Type::Int => 0,
        Type::UInt => 1,
        Type::Float => 2,
        _ => anyhow::bail!("{name}: expected float, int or uint image elements"),
    };
    Ok((
        usize::from(f.ret == Type::Void),
        Image {
            surface,
            rank,
            layered,
            kind,
            read: f.ret != Type::Void,
            write: f.ret == Type::Void,
        },
    ))
}

// Propagate access requirements from device helpers towards each entry.
// A portable launch substitutes a device descriptor for a handle, so the
// handle cannot also be observed as an integer, modified or copied to GM.
pub(super) fn collect(program: &mut crate::hir::Program, order: &[usize]) -> Result<Vec<Uses>> {
    use crate::hir::{ExprKind as E, walk};
    use anyhow::ensure;
    let mut uses = vec![Uses::new(); program.functions.len()];
    for (i, f) in program.functions.iter().enumerate() {
        if let Some(name) = f
            .external
            .as_deref()
            .and_then(|s| s.strip_prefix("gpu_image_"))
        {
            let (arg, image) = intrinsic(name, f)?;
            uses[i].insert(arg, image);
        }
    }
    for &id in order {
        let f = &mut program.functions[id];
        let mut requirements = Vec::new();
        let mut observed = vec![0usize; f.param_count];
        walk::walk(&mut f.body, &mut |e, _| match &e.kind {
            E::Call(callee, args) => {
                for (&arg, &image) in &uses[*callee] {
                    let source = if let E::Load(n) = args[arg].kind {
                        Some(n)
                    } else {
                        None
                    };
                    requirements.push((source, image));
                }
            }
            E::Load(n) | E::Address(n) if *n < f.param_count => observed[*n] += 1,
            _ => {}
        });
        if requirements.is_empty() {
            continue;
        }
        let (name, loc) = f.source.as_ref().expect("bound GPU method");
        for (source, image) in requirements {
            let Some(n) = source.filter(|n| *n < f.param_count && f.locals[*n] == Type::ULong)
            else {
                anyhow::bail!(
                    "{loc}: {name} requires an image handle passed directly from a ulong parameter"
                );
            };
            let prior = uses[id].entry(n).or_insert(image);
            ensure!(
                prior.surface == image.surface
                    && prior.rank == image.rank
                    && prior.layered == image.layered
                    && prior.kind == image.kind,
                "{loc}: {name} parameter {n} has conflicting image types"
            );
            prior.read |= image.read;
            prior.write |= image.write;
            observed[n] -= 1;
        }
        for n in uses[id].keys() {
            ensure!(
                observed[*n] == 0,
                "{loc}: {name} parameter {n} must be used only as an image handle"
            );
        }
    }
    Ok(uses)
}
