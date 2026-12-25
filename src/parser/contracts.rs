//! Bind proof attributes to same-class predicates. Keep the predicate bodies as
//! ordinary methods so the verifier and native compiler see the same typed code.
use super::{Reader, named, parts};
use crate::ast::{Contract, ContractKind, ExprKind, Method, Type};
use anyhow::{Result, anyhow, ensure};
use tree_sitter::Node;

impl Reader<'_> {
    fn contract_kind(&self, attribute: Node) -> Option<ContractKind> {
        let name = attribute.child_by_field_name("name")?;
        let text = self.text(name);
        match text.strip_prefix('@').unwrap_or(text) {
            "Requires" => Some(ContractKind::Requires),
            "Ensures" => Some(ContractKind::Ensures),
            "Invariant" => Some(ContractKind::Invariant),
            "Decreases" => Some(ContractKind::Decreases),
            _ => None,
        }
    }

    // Check placement before lowering. A proof attribute on a parameter or
    // local function must never disappear when we consume selected fields.
    pub(super) fn check_contract_target(&self, attribute: Node) -> Result<()> {
        if let Some(kind) = self.contract_kind(attribute) {
            let target = attribute.parent().and_then(|n| n.parent());
            let owner = target.and_then(|n| n.parent()).and_then(|n| n.parent());
            let on_method = target.is_some_and(|n| n.kind() == "method_declaration")
                && owner.is_some_and(|n| {
                    matches!(n.kind(), "class_declaration" | "struct_declaration")
                });
            let on_struct = kind == ContractKind::Invariant
                && target.is_some_and(|n| n.kind() == "struct_declaration");
            ensure!(
                on_method || on_struct,
                "{}: error CSXX1005: proof attributes belong on static methods in a class/struct, or [Invariant] on a struct",
                self.loc(attribute)
            );
        }
        Ok(())
    }

    pub(super) fn has_contract(&self, list: Node) -> bool {
        named(list).any(|attr| self.contract_kind(attr).is_some())
    }

    pub(super) fn contracts(&self, list: Node, result: &mut Vec<Contract>) -> Result<()> {
        for attr in named(list) {
            let loc = self.loc(attr);
            let kind = self.contract_kind(attr).ok_or_else(|| {
                anyhow!(
                    "{loc}: error CSXX1005: expected a proof attribute without a target specifier"
                )
            })?;
            let predicate = self.predicate_name(attr)?;
            ensure!(
                !result.iter().any(|c| c.kind == kind
                    && (matches!(kind, ContractKind::Invariant | ContractKind::Decreases)
                        || c.predicate == predicate)),
                "{loc}: error CSXX1005: duplicate {kind:?} contract for '{predicate}'"
            );
            result.push(Contract {
                loc,
                kind,
                predicate,
            });
        }
        Ok(())
    }

    fn predicate_name(&self, attr: Node) -> Result<String> {
        // Match the entire syntax, including punctuation and argument wrappers.
        // In particular, do not silently accept named, ref or extra arguments.
        if let [_, args] = parts(attr)[..]
            && let [_, arg, _] = parts(args)[..]
            && let [value] = parts(arg)[..]
        {
            if value.kind() == "invocation_expression"
                && let [function, list] = parts(value)[..]
                && self.text(function) == "nameof"
                && let [_, item, _] = parts(list)[..]
                && let [id] = parts(item)[..]
                && id.kind() == "identifier"
            {
                return self.ident(id);
            }
            if matches!(value.kind(), "string_literal" | "verbatim_string_literal")
                && let ExprKind::String(name) = self.expr(value)?.kind
                && name.starts_with(|c: char| c == '_' || c.is_alphabetic())
                && name.chars().all(|c| c == '_' || c.is_alphanumeric())
            {
                return Ok(name);
            }
        }
        Err(anyhow!(
            "{}: error CSXX1005: expected one predicate name, such as nameof(IsValid) or \"IsValid\"",
            self.loc(attr)
        ))
    }
}

fn ordinary(method: &Method) -> bool {
    !method.instance
        && !method.external
        && !method.is_async
        && method.type_params.is_empty()
        && method.ret != Type::Void
        && !method
            .params
            .iter()
            .any(|(_, ty, _)| matches!(ty, Type::ByRef(..)))
}

pub(super) fn check(methods: &[Method], generic_class: bool) -> Result<()> {
    for method in methods.iter().filter(|m| !m.contracts.is_empty()) {
        ensure!(
            !generic_class && ordinary(method),
            "{}: error CSXX1005: a contract requires a static non-generic, synchronous method in a non-generic class, with a return value and no ref or out parameters",
            method.loc
        );
        for contract in &method.contracts {
            let Contract {
                loc,
                kind,
                predicate,
            } = contract;
            let mut candidates = methods.iter().filter(|m| m.name == *predicate);
            let function = candidates.next().ok_or_else(|| {
                anyhow!("{loc}: error CSXX2031: {kind:?} predicate '{predicate}' must be declared in the same class")
            })?;
            ensure!(
                candidates.next().is_none(),
                "{loc}: error CSXX2031: ambiguous {kind:?} predicate '{predicate}', use a unique method name"
            );
            ensure!(
                ordinary(function) && function.contracts.is_empty(),
                "{loc}: error CSXX2031: predicate '{predicate}' must be an unannotated, non-generic, synchronous static method with a body and no ref or out parameters"
            );
            match kind {
                ContractKind::Requires | ContractKind::Ensures => {
                    let post = *kind == ContractKind::Ensures;
                    let expected = method
                        .params
                        .iter()
                        .map(|p| &p.1)
                        .chain(post.then_some(&method.ret));
                    ensure!(
                        function.ret == Type::Bool
                            && function.params.iter().map(|p| &p.1).eq(expected),
                        "{loc}: error CSXX2031: {kind:?} predicate '{predicate}' must return bool and take the method's parameters{}",
                        if post {
                            " followed by the return value"
                        } else {
                            ""
                        }
                    );
                }
                // Parameter types for these predicates depend on the local
                // slots in scope at the loop head, available after binding.
                ContractKind::Invariant => ensure!(
                    function.ret == Type::Bool,
                    "{loc}: error CSXX2031: Invariant predicate '{predicate}' must return bool"
                ),
                ContractKind::Decreases => ensure!(
                    matches!(
                        function.ret,
                        Type::Int | Type::UInt | Type::Long | Type::ULong
                    ),
                    "{loc}: error CSXX2031: Decreases predicate '{predicate}' must return int, uint, long or ulong"
                ),
            }
        }
    }
    Ok(())
}

pub(super) fn check_struct_invariants(
    struct_name: &str,
    contracts: &[Contract],
    methods: &[Method],
    generic_struct: bool,
) -> Result<()> {
    if contracts.is_empty() {
        return Ok(());
    }
    for contract in contracts {
        let Contract {
            loc,
            kind,
            predicate,
        } = contract;
        ensure!(
            !generic_struct && *kind == ContractKind::Invariant,
            "{loc}: error CSXX1005: struct [Invariant] requires a non-generic struct"
        );
        let mut candidates = methods.iter().filter(|m| m.name == *predicate);
        let function = candidates.next().ok_or_else(|| {
            anyhow!("{loc}: error CSXX2031: struct Invariant predicate '{predicate}' must be declared as a static method on '{struct_name}'")
        })?;
        ensure!(
            candidates.next().is_none(),
            "{loc}: error CSXX2031: ambiguous struct Invariant predicate '{predicate}', use a unique method name"
        );
        ensure!(
            ordinary(function) && function.contracts.is_empty(),
            "{loc}: error CSXX2031: predicate '{predicate}' must be an unannotated, non-generic, synchronous static method"
        );
        let takes_self = function.params.len() == 1
            && matches!(
                &function.params[0].1,
                Type::Struct(n) if n == struct_name || n.ends_with(&format!(".{struct_name}"))
            );
        ensure!(
            function.ret == Type::Bool && takes_self,
            "{loc}: error CSXX2031: struct Invariant predicate '{predicate}' must return bool and take one '{struct_name}' parameter"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;
    use std::path::Path;

    fn read(source: &str) -> Result<crate::ast::File> {
        parse(Path::new("Contract.csxx"), source)
    }

    #[test]
    fn preserves_proof_metadata_across_cache_round_trips() {
        let file = read(
            r#"static class Count {
    [Requires(nameof(Nonnegative)), Requires("Small")]
    [Invariant(nameof(Holds)), Decreases(nameof(Left))]
    [Ensures( /* comment */ nameof ( /* predicate */ Exact ) )]
    public static int Id(int n) => n;
    static bool Nonnegative(int x) => x >= 0;
    static bool Small(int x) => x < 100;
    static bool Exact(int x, int result) => x == result;
    static bool Holds(int n, int cursor) => cursor <= n;
    static ulong Left(int n, int cursor) => (ulong)(n - cursor);
}"#,
        )
        .unwrap();
        let bytes = postcard::to_allocvec(&file).unwrap();
        let file: crate::ast::File = postcard::from_bytes(&bytes).unwrap();
        let methods = &file.classes[0].methods;
        let clauses = &methods[0].contracts;
        assert_eq!(
            clauses
                .iter()
                .map(|c| (c.kind, c.predicate.as_str(), c.loc.line))
                .collect::<Vec<_>>(),
            [
                (ContractKind::Requires, "Nonnegative", 2),
                (ContractKind::Requires, "Small", 2),
                (ContractKind::Invariant, "Holds", 3),
                (ContractKind::Decreases, "Left", 3),
                (ContractKind::Ensures, "Exact", 4),
            ]
        );
        assert_eq!(clauses[0].loc.column, 6);
        assert!(methods[1..].iter().all(|m| m.contracts.is_empty()));
    }

    #[test]
    fn predicates_can_use_escaped_identifiers_and_parameterless_preconditions() {
        read(
            r#"class Q {
            static bool @class() => true;
            static bool IsOne(int result) => result == 1;
            [Requires(nameof(@class)), Ensures(@"IsOne")]
            static int One() { return 1; }
        }"#,
        )
        .unwrap();
    }

    #[test]
    fn rejects_malformed_duplicate_and_mixed_attributes() {
        for attribute in [
            "[Requires]",
            "[Requires()]",
            "[Requires(P)]",
            "[Requires(P())]",
            "[Requires(nameof(Q.P))]",
            "[Requires(nameof(P, P))]",
            "[Requires(nameof(p: P))]",
            "[Requires(nameof(ref P))]",
            "[Requires(nameof(P), 1)]",
            "[Requires(alias: nameof(P))]",
            "[Requires(alias = nameof(P))]",
            "[Requires(\"Q.P\")]",
            "[Requires(\"\")]",
            "[Requires($\"P\")]",
            "[Requires(\"1P\")]",
            "[Requires(nameof(P))][Requires(\"P\")]",
            "[Invariant(nameof(P)), Invariant(nameof(Q))]",
            "[Decreases(nameof(N)), Decreases(nameof(M))]",
            "[method: Requires(nameof(P))]",
            "[Requires(nameof(P)), Other]",
            "[Other] [Requires(nameof(P))]",
            "[Requires(nameof(P))] [Other]",
            "[Requires(nameof(P)), DllImport(\"__Internal\")]",
            "[DllImport(\"__Internal\")] [Requires(nameof(P))]",
        ] {
            let source = format!(
                "using System.Runtime.InteropServices; class Q {{
                static bool P() => true;
                static int N() => 1;
                static int M() => 2;
                {attribute} static int Run() => 1;
            }}"
            );
            let error = read(&source).expect_err(attribute).to_string();
            assert!(error.contains("error CSXX1"), "{attribute}: {error}");
        }
    }

    #[test]
    fn unsupported_targets_cannot_discard_contracts() {
        for declaration in [
            "class Q<T> { [Requires(nameof(P))] static int F() => 0; }",
            "class Q { [Requires(nameof(P))] static T F<T>(T x) => x; }",
            "class Q { [Requires(nameof(P))] int F() => 0; }",
            "class Q { [Requires(nameof(P))] static void F() {} }",
            "class Q { [Requires(nameof(P))] static async Task<int> F() => 0; }",
            "class Q { [Requires(nameof(P))] static int F(ref int x) => x; }",
            "class Q { [Requires(nameof(P))] Q() {} }",
            "interface Q { [Requires(nameof(P))] int M(); }",
            "record Q(int X) { [Requires(nameof(P))] static int F() => 0; }",
            "class Q { static int F([Requires(nameof(P))] int x) => 0; }",
            "[Requires(nameof(P))] class Q {}",
            "class Q { static int F() { [Requires(nameof(P))] int G() => 0; return G(); } }",
        ] {
            let error = read(declaration).expect_err(declaration).to_string();
            assert!(error.contains("CSXX1005"), "{declaration}: {error}");
        }
    }

    #[test]
    fn predicate_references_must_be_unambiguous_and_match_method_types() {
        for (kind, definition) in [
            ("Requires", ""),
            (
                "Requires",
                "static bool P(int x) => true; static bool P(long x) => true;",
            ),
            ("Requires", "static bool P(uint x) => true;"),
            ("Requires", "static int P(int x) => 0;"),
            ("Requires", "static bool P<T>(int x) => true;"),
            ("Requires", "bool P(int x) => true;"),
            ("Requires", "static bool P(ref int x) => true;"),
            (
                "Requires",
                "[Requires(nameof(P))] static bool P(int x) => true;",
            ),
            ("Ensures", "static bool P(int x) => true;"),
            ("Ensures", "static bool P(long x, int y) => true;"),
            ("Invariant", "static int P(int x) => 1;"),
            ("Decreases", "static bool P(int x) => true;"),
        ] {
            let source = format!(
                "class Q {{ [{kind}(nameof(P))] static long F(int x) => x; {definition} }}"
            );
            let error = read(&source).expect_err(definition).to_string();
            assert!(error.contains("CSXX2031"), "{definition}: {error}");
        }
    }
}
