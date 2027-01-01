//! Compare local declarations with caller-supplied CUDA and TorchSharp sources.
//! This deliberately measures source spellings, never behavioral equivalence.
use anyhow::{Context, Result, ensure};
use clap::Parser;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use tree_sitter::Node;

#[derive(Parser)]
struct Options {
    /// Upstream src/TorchSharp directory containing Torch.cs.
    #[arg(long)]
    torchsharp: PathBuf,
    /// Upstream CUDA include/cuda_runtime_api.h file.
    #[arg(long)]
    cuda_runtime: PathBuf,
    /// Include all missing names, overloads and declaration locations in JSON.
    #[arg(long)]
    json: bool,
    /// Generate the method and overload inventory in Markdown.
    #[arg(long, conflicts_with_all = ["json", "find"])]
    markdown: bool,
    /// Show matching source declarations, e.g. torch.randn or Cuda.cudaMalloc.
    #[arg(long)]
    find: Option<String>,
}

#[derive(Clone, Serialize, Ord, PartialOrd, Eq, PartialEq)]
struct Declaration {
    signature: String,
    file: String,
    line: usize,
}

type Methods = BTreeMap<String, BTreeSet<Declaration>>;
type Surfaces = BTreeMap<String, Methods>;

const OWNERS: &[&str] = &[
    "DisposeScope",
    "LifetimeStatistics",
    "ThreadDisposeScopeStatistics",
    "ModuleExtensionMethods",
    "ScalarExtensionMethods",
    "TensorExtensionMethods",
    "Utils.TensorAccessor",
    "torch",
    "torch.Tensor",
    "torch.nn",
    "torch.nn.IModule",
    "torch.nn.Module",
    "torch.nn.functional",
    "torch.nn.init",
    "torch.nn.utils.rnn",
    "torch.nn.utils.rnn.PackedSequence",
    "torch.random",
    "torch.optim",
    "torch.cuda",
    "torch.linalg",
    "torch.fft",
    "torch.special",
    "torch.autograd",
];

fn tokens(text: &str) -> String {
    // Tuple and generic type commas have inconsistent spacing upstream.
    // Preserve spaces and commas in quoted defaults verbatim.
    let mut out = String::with_capacity(text.len());
    let mut quote = None;
    let mut escape = false;
    let mut space = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(delimiter) = quote {
            if !escape && ch == delimiter {
                quote = None;
            }
            escape = !escape && ch == '\\';
        } else if ch.is_whitespace() {
            space = true;
            continue;
        } else {
            // Treat the optional argument delimiter consistently without
            // changing operators or string and char literal contents.
            let default = ch == '='
                && !out.ends_with(['!', '=', '<', '>'])
                && !matches!(chars.peek(), Some('=' | '>'));
            if (space || default) && ch != ',' && !out.is_empty() {
                out.push(' ');
            }
            space = ch == ',' || default;
            if ch == '"' || ch == '\'' {
                quote = Some(ch);
            }
        }
        out.push(ch);
    }
    out
}

fn visit(node: Node<'_>, prefix: &str, text: &str, file: &str, out: &mut Surfaces) {
    let spelling = |child: Node<'_>| &text[child.byte_range()];
    let mut owner = prefix.to_owned();
    if node.kind() == "compilation_unit" {
        // File-scoped namespaces apply to the subsequent sibling declarations.
        let mut cursor = node.walk();
        if let Some(name) = node
            .named_children(&mut cursor)
            .find(|n| n.kind() == "file_scoped_namespace_declaration")
            .and_then(|n| n.child_by_field_name("name"))
        {
            owner = spelling(name).to_owned();
        }
    }
    if matches!(
        node.kind(),
        "namespace_declaration"
            | "class_declaration"
            | "struct_declaration"
            | "interface_declaration"
            | "record_declaration"
    ) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        if !owner.is_empty() {
            owner.push('.');
        }
        owner.push_str(spelling(name));
    }
    if node.kind() == "method_declaration" {
        let scope = owner.strip_prefix("TorchSharp.").unwrap_or(&owner);
        if !(OWNERS.contains(&scope) || scope == "Cuda") {
            return;
        }
        let mut cursor = node.walk();
        let modifiers: Vec<_> = node
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "modifier")
            .map(spelling)
            .collect();
        if !modifiers.contains(&"public") {
            return;
        }
        let field = |k| node.child_by_field_name(k).map(spelling).unwrap_or("");
        let name = field("name").trim_start_matches('@');
        if name.is_empty() {
            return;
        }
        let shape = format!(
            "{}{} {}{}{}",
            if modifiers.contains(&"static") {
                "static "
            } else {
                ""
            },
            field("returns"),
            name,
            field("type_parameters"),
            field("parameters")
        );
        out.entry(scope.to_owned())
            .or_default()
            .entry(name.to_owned())
            .or_default()
            .insert(Declaration {
                signature: tokens(&shape),
                file: file.to_owned(),
                line: node.start_position().row + 1,
            });
        return;
    }
    if node.kind() == "block" {
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        visit(child, &owner, text, file, out);
    }
}

fn source(
    parser: &mut tree_sitter::Parser,
    path: &Path,
    base: &Path,
    out: &mut Surfaces,
) -> Result<()> {
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            if entry.file_type()?.is_symlink()
                || matches!(entry.file_name().to_str(), Some("obj" | "bin" | ".git"))
            {
                continue;
            }
            source(parser, &entry.path(), base, out)?;
        }
    } else if matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("cs" | "csxx")
    ) {
        let text = fs::read_to_string(path).with_context(|| path.display().to_string())?;
        let tree = parser
            .parse(&text, None)
            .context("C# syntax tree unavailable")?;
        visit(
            tree.root_node(),
            "",
            &text,
            &path
                .strip_prefix(base)?
                .to_string_lossy()
                .replace('\\', "/"),
            out,
        );
    }
    Ok(())
}

fn cuda(header: &str) -> Methods {
    let mut names = Methods::new();
    // Public host exports only. Exclude e.g. internal PTDS macro aliases,
    // documentation, overload wrappers, cuBLAS and driver entry points.
    // cuda_runtime_api.h appends private versioned and per-stream exports.
    let public = header
        .split_once("\n#if defined(__CUDA_API_VERSION_INTERNAL)")
        .map_or(header, |(api, _)| api);
    let mut offset = 0;
    for (i, raw) in public.split_inclusive('\n').enumerate() {
        let line = raw.trim();
        let rest_of_file = &public[offset..];
        offset += raw.len();
        if !line.starts_with("extern ") {
            continue;
        }
        // cudaGetFuncBySymbol has a public host prototype without the
        // CUDARTAPI calling convention macro in the CUDA 12.6 header.
        let Some(rest) = line
            .split_once("CUDARTAPI ")
            .map(|(_, rest)| rest)
            .or_else(|| line.strip_prefix("extern __host__ cudaError_t "))
        else {
            continue;
        };
        let Some((name, _)) = rest.trim_start().split_once('(') else {
            continue;
        };
        let name = name.trim_end();
        if !name.starts_with("cuda")
            || !name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            continue;
        }
        names
            .entry(name.to_owned())
            .or_default()
            .insert(Declaration {
                file: "cuda_runtime_api.h".into(),
                line: i + 1,
                signature: tokens(
                    rest_of_file
                        .split_once(';')
                        .map_or(line, |(signature, _)| signature),
                ),
            });
    }
    names
}

#[derive(Serialize)]
struct Report<'a> {
    owner: &'a str,
    upstream_names: usize,
    common_names: usize,
    matching_headers: Option<usize>,
    upstream_headers: Option<usize>,
    matched_overloads: Option<usize>,
    unmatched_headers: Option<Vec<&'a str>>,
    missing: Vec<&'a str>,
    common: Vec<&'a str>,
    additional: Vec<&'a str>,
    upstream: &'a Methods,
    csharpx: &'a Methods,
}

fn compare<'a>(owner: &'a str, upstream: &'a Methods, local: &'a Methods) -> Report<'a> {
    let (common, missing): (Vec<_>, Vec<_>) = upstream
        .keys()
        .map(String::as_str)
        .partition(|k| local.contains_key(*k));
    let exact = common
        .iter()
        .filter(|key| {
            upstream[**key]
                .iter()
                .any(|r| local[**key].iter().any(|l| l.signature == r.signature))
        })
        .count();
    // A common name can hide a missing overload. Count each distinct
    // upstream header once even if several source files repeat it.
    let comparable = owner != "Cuda";
    let all = upstream
        .values()
        .flatten()
        .map(|d| d.signature.as_str())
        .collect::<BTreeSet<_>>();
    let available = local
        .values()
        .flatten()
        .map(|d| d.signature.as_str())
        .collect::<BTreeSet<_>>();
    let missing_signatures = all.difference(&available).copied().collect::<Vec<_>>();
    Report {
        owner,
        upstream_names: upstream.len(),
        common_names: common.len(),
        matching_headers: comparable.then_some(exact),
        upstream_headers: comparable.then_some(all.len()),
        matched_overloads: comparable.then_some(all.len() - missing_signatures.len()),
        unmatched_headers: comparable.then_some(missing_signatures),
        missing,
        common,
        additional: local
            .keys()
            .filter(|k| !upstream.contains_key(*k))
            .map(String::as_str)
            .collect(),
        upstream,
        csharpx: local,
    }
}

#[derive(Default)]
struct Counts {
    owners: usize,
    names: usize,
    common: usize,
    headers: usize,
    matched: usize,
    no_name: usize,
}

fn percent(n: usize, total: usize) -> String {
    if total == 0 {
        return "—".to_owned();
    }
    format!("{:.1}%", n as f64 * 100.0 / total as f64)
}

// Weight every distinct (owner, declaration) equally. A missing
// overload on a present name needs different work from an absent API.
fn counts(report: &[Report<'_>]) -> Counts {
    let mut c = Counts::default();
    for r in report {
        let (Some(total), Some(matched)) = (r.upstream_headers, r.matched_overloads) else {
            continue;
        };
        c.owners += 1;
        c.names += r.upstream_names;
        c.common += r.common_names;
        c.headers += total;
        c.matched += matched;
        c.no_name += r
            .missing
            .iter()
            .flat_map(|&name| &r.upstream[name])
            .map(|d| &d.signature)
            .collect::<BTreeSet<_>>()
            .len();
    }
    c
}

fn markdown(report: &[Report<'_>]) {
    println!("# CUDA Runtime and TorchSharp API inventory\n");
    let t = counts(report);
    let different = t.headers - t.matched - t.no_name;
    println!(
        "**Across {} TorchSharp types, {} / {} ({}) method names match within their declaring type and {} / {} ({}) distinct declarations match as text.**\n",
        t.owners,
        t.common,
        t.names,
        percent(t.common, t.names),
        t.matched,
        t.headers,
        percent(t.matched, t.headers)
    );
    println!(
        "Of the {} unmatched declarations, {} have no method of the same name. The other {} require a review of overloads, parameter names, defaults and type spellings.\n",
        t.headers - t.matched,
        t.no_name,
        different
    );
    if let Some(c) = report.iter().find(|r| r.owner == "Cuda") {
        println!(
            "CUDA Runtime matches {} / {} ({}) function names in the supplied header. The [backend call paths](gpu-cuda-routes.md) identify methods that return 801 directly. Device support, errors, precision and performance need separate tests.\n",
            c.common_names,
            c.upstream_names,
            percent(c.common_names, c.upstream_names)
        );
    }
    println!(
        "`cargo run --example gpu_api` scans the supplied source trees. See [reference versions and reproduction steps](gpu.md#api-inventory)."
    );
    println!(
        "Each row counts unique public method names. A name match only establishes that a declaration exists."
    );
    println!(
        "A signature match requires at least one overload with the same return type, static modifier, type parameters and formal parameter list."
    );
    println!(
        "The comparison normalizes whitespace outside quotes, including spacing around commas and default argument assignments. It does not compare C and CSharpX signatures."
    );
    println!(
        "The declaration match rate divides exact textual matches by distinct upstream declarations. The scan combines conditional branches and excludes properties, constructors, operators, other types, binary interfaces and hardware behavior.\n"
    );
    println!(
        "| Declaring type | Reference names | Matching names | Missing names | Names with a matching signature | Matched / total declarations | Declaration match rate |\n|---|---:|---:|---:|---:|---:|---:|"
    );
    for r in report {
        println!(
            "| `{}` | {} | {} | {} | {} | {} | {} |",
            r.owner,
            r.upstream_names,
            r.common_names,
            r.missing.len(),
            r.matching_headers
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".into()),
            r.matched_overloads
                .zip(r.upstream_headers)
                .map(|(matches, total)| format!("{matches} / {total}"))
                .unwrap_or_else(|| "—".into()),
            r.matched_overloads
                .zip(r.upstream_headers)
                .map_or_else(|| "—".into(), |(matches, total)| percent(matches, total))
        );
    }
    for r in report {
        println!("\n## `{}`\n", r.owner);
        for (heading, names) in [("Matching names", &r.common), ("Missing names", &r.missing)] {
            println!("### {heading} ({})", names.len());
            if !names.is_empty() {
                println!();
            }
            for chunk in names.chunks(8) {
                println!("- `{}`", chunk.join("`, `"));
            }
            if heading == "Matching names" {
                println!();
            }
        }
    }
}

fn main() -> Result<()> {
    let options = Options::parse();
    ensure!(
        options.torchsharp.join("Torch.cs").is_file(),
        "--torchsharp must point to src/TorchSharp"
    );
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_c_sharp::LANGUAGE.into())?;
    let mut upstream = Surfaces::new();
    let mut local = Surfaces::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    source(
        &mut parser,
        &options.torchsharp,
        &options.torchsharp,
        &mut upstream,
    )?;
    source(
        &mut parser,
        &root.join("libraries/TorchSharp"),
        root,
        &mut local,
    )?;
    source(&mut parser, &root.join("runtime/gpu"), root, &mut local)?;
    let header = fs::read_to_string(&options.cuda_runtime)?;
    let runtime = cuda(&header);
    ensure!(
        runtime.contains_key("cudaMalloc"),
        "expected cuda_runtime_api.h"
    );
    ensure!(
        upstream
            .get("torch")
            .is_some_and(|t| t.contains_key("matmul")),
        "missing upstream torch.matmul"
    );
    ensure!(
        local
            .get("torch.Tensor")
            .is_some_and(|t| t.contains_key("item")),
        "missing local torch.Tensor.item"
    );
    upstream.insert("Cuda".into(), runtime);
    let empty = Methods::new();
    let report = upstream
        .iter()
        .map(|(k, v)| compare(k, v, local.get(k).unwrap_or(&empty)))
        .collect::<Vec<_>>();
    if let Some(what) = options.find {
        let (owner, method) = what.rsplit_once('.').context("expected OWNER.METHOD")?;
        let surface = report
            .iter()
            .find(|r| r.owner == owner)
            .context("unknown API owner")?;
        for (label, methods) in [("Upstream", surface.upstream), ("CSharpX", surface.csharpx)] {
            if let Some(overloads) = methods.get(method) {
                for d in overloads {
                    println!("{label} {}:{}  {}", d.file, d.line, d.signature);
                }
            } else {
                println!("{label}  (absent)");
            }
        }
    } else if options.markdown {
        markdown(&report);
    } else if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let t = counts(&report);
        println!(
            "TorchSharp ({} types)    names {}/{} ({})    overloads {}/{} ({})",
            t.owners,
            t.common,
            t.names,
            percent(t.common, t.names),
            t.matched,
            t.headers,
            percent(t.matched, t.headers)
        );
        println!(
            "Owner                     Upstream    Common   Missing   Matched header    Overloads"
        );
        for r in report {
            println!(
                "{:<25} {:>8} {:>9} {:>9} {:>9} {:>18}",
                r.owner,
                r.upstream_names,
                r.common_names,
                r.missing.len(),
                r.matching_headers
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "-".into()),
                r.matched_overloads
                    .zip(r.upstream_headers)
                    .map(|(matches, total)| format!("{matches}/{total}"))
                    .unwrap_or_else(|| "-".into())
            );
        }
        println!(
            "Distinct names and exact overload headers across conditional branches. No behavioral checks."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cuda_signatures_can_span_lines_and_exclude_internal_exports() {
        let methods = cuda(
            "extern CUDARTAPI cudaCopy(int a,\n int b);\n#if defined(__CUDA_API_VERSION_INTERNAL)\nextern CUDARTAPI cudaCopy_ptsz();",
        );
        assert_eq!(methods.len(), 1);
        assert_eq!(
            methods["cudaCopy"].first().unwrap().signature,
            "extern CUDARTAPI cudaCopy(int a, int b)"
        );
    }

    #[test]
    fn header_normalization_preserves_quoted_defaults() {
        assert_eq!(
            tokens(r#"f(Tensor? @out =null,int n=4,string s="a=b",char c='=')"#),
            r#"f(Tensor? @out = null, int n = 4, string s = "a=b", char c = '=')"#
        );
        assert_eq!(tokens("flag==true"), "flag==true");
        assert_eq!(
            tokens(r#"f((long,long) a ,string b = "a,  b",char c = ',')"#),
            r#"f((long, long) a, string b = "a,  b", char c = ',')"#
        );
    }

    #[test]
    fn declarations_preserve_owners_overloads_and_exclude_private_code() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        let mut table = Surfaces::new();
        for src in [
            "namespace TorchSharp; public partial class torch { public static int op(int x) => x; private void secret() {} }",
            "namespace TorchSharp; public partial class torch { public interface INested { public int other(); } }",
            "namespace TorchSharp {public partial class torch { public void op() {} public class Tensor {public T op<T>() => default;}}}",
        ] {
            let tree = parser.parse(src, None).unwrap();
            visit(tree.root_node(), "", src, "api.cs", &mut table);
        }
        assert_eq!(table["torch"].len(), 1);
        assert_eq!(table["torch"]["op"].len(), 2);
        assert!(
            table["torch"]["op"]
                .iter()
                .any(|d| d.signature == "static int op(int x)")
        );
        assert_eq!(
            table["torch.Tensor"]["op"].first().unwrap().signature,
            "T op<T>()"
        );
        let mut subset = table["torch"].clone();
        let removed = subset.get_mut("op").unwrap().pop_last().unwrap();
        let report = compare("torch", &table["torch"], &subset);
        assert_eq!(report.matching_headers, Some(1));
        assert_eq!(report.upstream_headers, Some(2));
        assert_eq!(report.matched_overloads, Some(1));
        assert_eq!(
            report.unmatched_headers,
            Some(vec![removed.signature.as_str()])
        );
        let api = cuda(
            "// CUDARTAPI cudaFake()\nextern __host__ cudaError_t CUDARTAPI cudaMalloc(void**,size_t);\nextern x CUDARTAPI cudaMalloc();\nextern __host__ cudaError_t cudaGetFuncBySymbol(cudaFunction_t*, const void*);",
        );
        assert_eq!(api.len(), 2);
        assert!(compare("Cuda", &api, &api).matched_overloads.is_none());
        assert!(api.contains_key("cudaGetFuncBySymbol"));
        let empty = Methods::new();
        let t = counts(&[
            compare("Cuda", &api, &api),
            report,
            compare("torch.Tensor", &table["torch.Tensor"], &empty),
        ]);
        assert_eq!((t.owners, t.common, t.names), (2, 1, 2));
        assert_eq!((t.matched, t.headers, t.no_name), (1, 3, 1));
        assert_eq!(percent(t.matched, t.headers), "33.3%");
        assert_eq!(percent(0, 0), "—");
    }
}
