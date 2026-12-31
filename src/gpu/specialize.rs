//! Close device templates before normal HIR binding, then validate that every
//! host use has a device implementation with exactly the same type identity.
use super::{check::Module, emit};
use crate::{
    Snapshot,
    ast::{Access, Class, Method, Type},
    cache, frontend, functional, generics, hir, native_abi, sema,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write,
};

pub(super) type Entries = BTreeMap<String, Entry>;

pub(super) struct Entry {
    // Pointer parameters always use nint on the host. Only scalar T parameters
    // require an exact value extraction after a closed type has been chosen.
    arity: usize,
    scalars: Vec<Option<usize>>,
    variants: Vec<(Vec<Type>, String)>,
}

fn parse(request: &str) -> Result<(&str, Vec<Type>)> {
    let Some((name, arg)) = request.strip_suffix('>').and_then(|x| x.split_once('<')) else {
        bail!("expected --specialize 'Kernel<type>', got '{request}'");
    };
    ensure!(
        !name.trim().is_empty(),
        "missing kernel name in '{request}'"
    );
    let types = arg
        .split(',')
        .map(|arg| {
            Type::scalar_alias(arg.trim())
                .filter(|t| {
                    matches!(
                        t,
                        Type::Int
                            | Type::UInt
                            | Type::Long
                            | Type::ULong
                            | Type::Float
                            | Type::Half
                            | Type::BFloat16
                            | Type::Double
                            | Type::Byte
                            | Type::SByte
                            | Type::Short
                            | Type::UShort
                    )
                })
                .with_context(|| format!("unsupported GPU type in '{request}'"))
        })
        .collect::<Result<_>>()?;
    Ok((name.trim(), types))
}

fn spell(args: &[Type]) -> String {
    args.iter()
        .map(Type::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn unmanaged_params(m: &Method) -> bool {
    m.rules.len() == m.type_params.len()
        && m.type_params.iter().all(|p| {
            m.rules
                .iter()
                .any(|r| r.name == *p && r.unmanaged && r.bounds.is_empty())
        })
}

pub(super) fn close(
    class: &mut Class,
    requests: &[String],
    intrinsics: &[Method],
) -> Result<Entries> {
    let mut selected = BTreeMap::<&str, Vec<Vec<Type>>>::new();
    for request in requests {
        let (name, ty) = parse(request)?;
        let types = selected.entry(name).or_default();
        ensure!(
            !types.contains(&ty),
            "duplicate GPU specialization '{request}'"
        );
        types.push(ty);
    }
    let mut entries = Entries::new();
    let mut names: HashSet<String> = intrinsics.iter().map(|m| m.name.clone()).collect();
    let mut helpers = HashSet::new();
    for method in std::mem::take(&mut class.methods) {
        let private = method.access == Access::Private;
        ensure!(
            native_abi::valid_symbol(&method.name)
                && (names.insert(method.name.clone())
                    || (private && helpers.contains(&method.name))),
            "{}: GPU method '{}' conflicts with a reserved name or another entry",
            method.loc,
            method.name
        );
        if private {
            helpers.insert(method.name.clone());
        }
        if private || method.type_params.is_empty() {
            class.methods.push(method);
            continue;
        }
        let arity = method.type_params.len();
        ensure!(
            method.access == Access::Public
                && method.ret == Type::Void
                && unmanaged_params(&method),
            "{}: a generic GPU entry requires public static void and an unmanaged constraint on each type parameter",
            method.loc
        );
        let targets: Vec<_> = method
            .type_params
            .iter()
            .cloned()
            .map(Type::Struct)
            .collect();
        for (param, target) in method.type_params.iter().zip(&targets) {
            let pointer = Type::Pointer(Box::new(target.clone()));
            ensure!(
                method
                    .params
                    .iter()
                    .any(|(_, t, _)| t == target || *t == pointer),
                "{}: GPU type parameter '{param}' must occur in the entry signature",
                method.loc
            );
        }
        // Diagonal defaults keep the variant count bounded even for kernels with
        // many type parameters. Mixed tuples must be requested as a unit.
        let mut types = selected.remove(method.name.as_str()).unwrap_or_else(|| {
            [Type::Float, Type::Int, Type::UInt]
                .into_iter()
                .map(|t| vec![t; arity])
                .collect()
        });
        for args in &types {
            ensure!(
                args.len() == arity,
                "{}: GPU entry '{}' expects {arity} type arguments, got {}",
                method.loc,
                method.name,
                args.len()
            );
        }
        types.sort_by_cached_key(|args| spell(args));
        let mut entry = Entry {
            arity,
            scalars: method
                .params
                .iter()
                .map(|(_, t, _)| targets.iter().position(|target| t == target))
                .collect(),
            variants: Vec::new(),
        };
        for args in types {
            let mut closed = generics::specialize_device(&method, &args)?;
            closed.name = format!(
                "{}__{}",
                method.name,
                spell(&args).replace('.', "_").replace(',', "__")
            );
            ensure!(
                names.insert(closed.name.clone()),
                "{}: generated GPU entry '{}' conflicts with an existing method",
                method.loc,
                closed.name
            );
            entry.variants.push((args, closed.name.clone()));
            class.methods.push(closed);
        }
        entries.insert(method.name, entry);
    }
    if let Some((name, _)) = selected.first_key_value() {
        bail!("no generic GPU entry named '{name}'");
    }
    Ok(entries)
}

pub(super) fn analyze_host(snapshot: &Snapshot, entries: &Entries) -> Result<hir::Program> {
    if entries.is_empty() {
        return snapshot.analyze(sema::Mode::Application);
    }
    let mut files = snapshot.resolve()?;
    cache::measured("lower", || functional::lower(&mut files))?;
    let mut program = generics::check_instances(
        files,
        sema::Mode::Application,
        snapshot.memory_profile,
        &|expansion| {
            for (name, entry) in entries {
                for args in expansion.requested_types("Kernels", name) {
                    if !entry.variants.iter().any(|(t, _)| t == args) {
                        let ty = spell(args);
                        bail!(
                            "Kernels.{name}<{ty}> has no device specialization. Add --specialize '{name}<{ty}>' for a supported device type"
                        );
                    }
                }
            }
            Ok(())
        },
    )?;
    cache::measured("optimize", || frontend::optimize(&mut program));
    Ok(program)
}

pub(super) fn is_closed(entries: &Entries, name: &str) -> bool {
    entries
        .values()
        .any(|entry| entry.variants.iter().any(|(_, n)| n == name))
}

pub(super) fn bindings(out: &mut String, module: &Module) -> Result<()> {
    if module
        .generic
        .values()
        .any(|e| e.scalars.iter().any(Option::is_some))
    {
        out.push_str("    private static U csxx_scalar<T,U>(T v) where T : unmanaged where U : unmanaged\n    {\n        if (v is U item) return item;\n        throw new InvalidOperationException(\"Incorrect GPU scalar specialization.\");\n    }\n");
    }
    for (name, entry) in &module.generic {
        let type_names: Vec<_> = (0..entry.arity)
            .map(|i| {
                if entry.arity == 1 {
                    "T".to_owned()
                } else {
                    format!("T{i}")
                }
            })
            .collect();
        let constraints = type_names
            .iter()
            .map(|t| format!("where {t} : unmanaged"))
            .collect::<Vec<_>>()
            .join(" ");
        let mut layout = None;
        let mut decl = vec![];
        for (_, variant) in &entry.variants {
            let (id, f) = module
                .program
                .functions
                .iter()
                .enumerate()
                .find(|(_, f)| f.external.is_none() && emit::name(f).ok() == Some(variant.as_str()))
                .context("missing closed GPU entry")?;
            let tile = module.tiles.contains_key(&id);
            ensure!(
                layout.is_none_or(|t| t == tile),
                "inconsistent launch shapes for '{name}'"
            );
            layout = Some(tile);
            if decl.is_empty() {
                for (i, ty) in f.locals[..f.param_count].iter().enumerate() {
                    let host = if let Some(index) = entry.scalars[i] {
                        type_names[index].clone()
                    } else if matches!(ty, Type::Pointer(_)) {
                        "nint".into()
                    } else {
                        ty.to_string()
                    };
                    decl.push(format!("{host} v{i}"));
                }
            }
        }
        let shapes: &[&str] = if layout == Some(true) {
            &[""]
        } else {
            &["int", "Dim3"]
        };
        for &dim in shapes {
            for stream in [false, true] {
                let mut params = vec![];
                if !dim.is_empty() {
                    params.push(format!("{dim} grid, {dim} block"));
                }
                params.extend(decl.iter().cloned());
                if stream {
                    params.push("nint stream".to_owned());
                }
                writeln!(
                    out,
                    "    public static int @{name}<{}>({}) {constraints}\n    {{",
                    type_names.join(", "),
                    params.join(", ")
                )?;
                for (types, variant) in &entry.variants {
                    let condition = type_names
                        .iter()
                        .zip(types)
                        .map(|(p, t)| format!("typeof({p}) == typeof({t})"))
                        .collect::<Vec<_>>()
                        .join(" && ");
                    let mut args = vec![];
                    if !dim.is_empty() {
                        args.push("grid, block".to_owned());
                    }
                    for (i, &scalar) in entry.scalars.iter().enumerate() {
                        args.push(if let Some(index) = scalar {
                            format!("csxx_scalar<{},{}>(v{i})", type_names[index], types[index])
                        } else {
                            format!("v{i}")
                        });
                    }
                    if stream {
                        args.push("stream".to_owned());
                    }
                    writeln!(
                        out,
                        "        if ({condition}) return @{variant}({});",
                        args.join(", ")
                    )?;
                }
                out.push_str("        throw new InvalidOperationException(\"Missing GPU specialization.\");\n    }\n");
            }
        }
    }
    Ok(())
}
