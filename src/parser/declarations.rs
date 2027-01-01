//! Type declarations, class members, interface signatures and native imports.
use super::{Reader, named, parts};
use crate::ast::*;
use anyhow::{Result, bail, ensure};
use tree_sitter::Node;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParameterAttrs {
    Reject,
    Managed,
    Com,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Enclosing<'a> {
    pub(super) path: &'a str,
    parameters: &'a [String],
    rules: &'a [ParameterRule],
}

impl Enclosing<'_> {
    pub(super) fn capture(
        self,
        loc: &Loc,
        parameters: &mut Vec<String>,
        rules: &mut Vec<ParameterRule>,
    ) -> Result<()> {
        if self.parameters.is_empty() {
            return Ok(());
        }
        for p in parameters.iter() {
            ensure!(
                !self.parameters.contains(p),
                "{loc}: error CSXX2014: use a distinct name for nested type parameter '{p}'"
            );
        }
        parameters.splice(0..0, self.parameters.iter().cloned());
        rules.splice(0..0, self.rules.iter().cloned());
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Modifiers {
    pub(super) is_async: bool,
    pub(super) is_unsafe: bool,
    pub(super) is_ref: bool,
    pub(super) is_partial: bool,
    pub(super) is_fixed: bool,
    pub(super) is_volatile: bool,
    pub(super) access: Access,
    pub(super) explicit_access: bool,
    pub(super) is_static: bool,
    pub(super) is_const: bool,
    pub(super) abstract_class: bool,
    pub(super) sealed: bool,
    pub(super) hides_base: bool,
    pub(super) dispatch: Dispatch,
    pub(super) external: bool,
    pub(super) readonly: bool,
    pub(super) required: bool,
}

#[derive(Default)]
pub(super) struct ParsedTypeAttrs {
    pub(super) com_import: Option<ComImportAttr>,
    pub(super) must_dispose: bool,
    pub(super) layout: Option<StructLayoutAttr>,
    pub(super) inline_array: Option<u32>,
    pub(super) contracts: Vec<Contract>,
    pub(super) json_serializable: Vec<(Loc, Type)>,
}

pub(super) struct TypeHeader<'t> {
    pub(super) declared_access: Option<Access>,
    pub(super) name: String,
    pub(super) type_params: Vec<String>,
    pub(super) body: Node<'t>,
    pub(super) readonly: bool,
    pub(super) is_ref: bool,
    pub(super) is_partial: bool,
    pub(super) is_unsafe: bool,
    pub(super) must_dispose: bool,
    pub(super) layout: Option<StructLayoutAttr>,
    pub(super) inline_array: Option<u32>,
    pub(super) contracts: Vec<Contract>,
    pub(super) com_import: Option<ComImportAttr>,
    pub(super) json_serializable: Vec<(Loc, Type)>,
    static_class: bool,
    abstract_class: bool,
    sealed: bool,
    pub(super) interfaces: Vec<(Loc, Type)>,
}

impl Modifiers {
    fn setter(&self) -> Setter {
        if self.readonly {
            Setter::Constructor
        } else if self.access == Access::Protected {
            Setter::Protected
        } else if self.access.visible() {
            Setter::Public
        } else {
            Setter::Private
        }
    }
}

impl Reader<'_> {
    fn modifiers<'s, 't>(
        &self,
        node: Node,
        mut decl: &'s [Node<'t>],
    ) -> Result<(Modifiers, &'s [Node<'t>])> {
        let kind = node.kind();
        let class_property = kind == "property_declaration"
            && node
                .parent()
                .and_then(|n| n.parent())
                .is_some_and(|n| n.kind() == "class_declaration");
        let mut access = None;
        let mut flags = Modifiers::default();
        while let [modifier, rest @ ..] = decl
            && (modifier.kind() == "modifier"
                || (kind == "struct_declaration" && modifier.kind() == "ref")
                || modifier.kind() == "partial")
        {
            let word = self.text(*modifier);
            match word {
                "new"
                    if kind == "method_declaration"
                        && !flags.hides_base
                        && node
                            .parent()
                            .and_then(|n| n.parent())
                            .is_some_and(|c| c.kind() == "class_declaration") =>
                {
                    flags.hides_base = true;
                }
                "static"
                    if !flags.is_static
                        && !flags.is_const
                        && matches!(
                            kind,
                            "class_declaration"
                                | "method_declaration"
                                | "operator_declaration"
                                | "conversion_operator_declaration"
                                | "constructor_declaration"
                                | "property_declaration"
                                | "field_declaration"
                                | "local_function_statement"
                        ) =>
                {
                    flags.is_static = true
                }
                "const"
                    if kind == "field_declaration"
                        && !flags.is_const
                        && !flags.is_static
                        && !flags.readonly
                        && !flags.required
                        && !flags.is_unsafe =>
                {
                    flags.is_const = true
                }
                "async"
                    if matches!(kind, "method_declaration" | "local_function_statement")
                        && !flags.is_async =>
                {
                    flags.is_async = true
                }
                "extern"
                    if matches!(
                        kind,
                        "method_declaration"
                            | "local_function_statement"
                            | "constructor_declaration"
                    ) && !flags.external =>
                {
                    flags.external = true
                }
                "unsafe"
                    if !flags.is_unsafe
                        && !flags.is_const
                        && matches!(
                            kind,
                            "class_declaration"
                                | "struct_declaration"
                                | "method_declaration"
                                | "local_function_statement"
                                | "constructor_declaration"
                                | "field_declaration"
                        ) =>
                {
                    flags.is_unsafe = true
                }
                "abstract" if kind == "class_declaration" && !flags.abstract_class => {
                    flags.abstract_class = true
                }
                "sealed"
                    if (class_property
                        || matches!(
                            kind,
                            "class_declaration" | "method_declaration" | "record_declaration"
                        ))
                        && !flags.sealed =>
                {
                    flags.sealed = true
                }
                "virtual" | "abstract" | "override"
                    if (kind == "method_declaration" || class_property)
                        && flags.dispatch == Dispatch::Normal =>
                {
                    flags.dispatch = match word {
                        "virtual" => Dispatch::Virtual,
                        "abstract" => Dispatch::Abstract,
                        _ => Dispatch::Override,
                    }
                }
                "readonly"
                    if matches!(
                        kind,
                        "field_declaration" | "record_declaration" | "struct_declaration"
                    ) && !flags.readonly
                        && !flags.is_const =>
                {
                    flags.readonly = true
                }
                "ref" if kind == "struct_declaration" && !flags.is_ref => flags.is_ref = true,
                "partial"
                    if matches!(
                        kind,
                        "class_declaration"
                            | "struct_declaration"
                            | "record_declaration"
                            | "interface_declaration"
                            | "method_declaration"
                    ) && !flags.is_partial =>
                {
                    flags.is_partial = true
                }
                "required"
                    if matches!(kind, "property_declaration" | "field_declaration")
                        && !flags.required
                        && !flags.is_const =>
                {
                    flags.required = true
                }
                "fixed"
                    if kind == "field_declaration"
                        && !flags.is_fixed
                        && !flags.is_static
                        && !flags.is_const
                        && !flags.readonly
                        && !flags.required =>
                {
                    flags.is_fixed = true
                }
                "volatile"
                    if kind == "field_declaration"
                        && !flags.is_volatile
                        && !flags.is_const
                        && !flags.readonly =>
                {
                    flags.is_volatile = true
                }
                "public" if access.is_none() && kind != "local_function_statement" => {
                    access = Some(Access::Public)
                }
                "internal" if access.is_none() && kind != "local_function_statement" => {
                    access = Some(Access::Internal)
                }
                "private"
                    if access.is_none()
                        && matches!(
                            kind,
                            "class_declaration" | "struct_declaration" | "interface_declaration"
                        )
                        && node
                            .parent()
                            .and_then(|p| p.parent())
                            .is_some_and(|parent| parent.kind() == "class_declaration") =>
                {
                    access = Some(Access::Private)
                }
                "private" | "protected"
                    if access.is_none()
                        && !matches!(
                            kind,
                            "class_declaration"
                                | "struct_declaration"
                                | "interface_declaration"
                                | "record_declaration"
                                | "local_function_statement"
                        ) =>
                {
                    access = Some(if word == "protected" {
                        Access::Protected
                    } else {
                        Access::Private
                    })
                }
                _ => bail!(
                    "{}: error CSXX1003: invalid, repeated or unsupported modifier '{word}'",
                    self.loc(*modifier)
                ),
            }
            decl = rest;
        }
        ensure!(
            !flags.hides_base || flags.dispatch != Dispatch::Override,
            "{}: error CSXX1003: 'new' and 'override' are mutually exclusive",
            self.loc(node)
        );
        flags.explicit_access = access.is_some();
        flags.access = access.unwrap_or_default();
        if kind == "class_declaration" {
            ensure!(
                !(flags.is_static && (flags.abstract_class || flags.sealed)
                    || flags.abstract_class && flags.sealed),
                "{}: error CSXX1003: a class can only be one of static, abstract or sealed",
                self.loc(node)
            );
        }
        if (kind == "method_declaration" || class_property) && flags.sealed {
            ensure!(
                flags.dispatch == Dispatch::Override,
                "{}: error CSXX1003: a sealed method requires override",
                self.loc(node)
            );
            flags.dispatch = Dispatch::SealedOverride;
        }
        ensure!(
            flags.dispatch == Dispatch::Normal
                || !(flags.is_static || flags.external || flags.access == Access::Private),
            "{}: error CSXX1003: virtual, abstract and override methods must be non-private instance methods",
            self.loc(node)
        );
        Ok((flags, decl))
    }

    pub(super) fn type_params(&self, list: Node) -> Result<Vec<String>> {
        named(list)
            .map(|p| self.ident(self.field(p, "name")?))
            .collect()
    }

    pub(super) fn parameter_rules(
        &self,
        node: Node,
        params: &[String],
    ) -> Result<Vec<ParameterRule>> {
        let mut rules = vec![];
        let mut clauses = std::collections::HashSet::new();
        for child in named(node) {
            if child.kind() == "type_parameter_list" {
                for p in named(child) {
                    let variance = match parts(p).as_slice() {
                        [_] => continue,
                        [v, _] if v.kind() == "in" => Variance::In,
                        [v, _] if v.kind() == "out" => Variance::Out,
                        _ => return Err(self.unsupported(p)),
                    };
                    ensure!(
                        matches!(
                            node.kind(),
                            "interface_declaration" | "delegate_declaration"
                        ),
                        "{}: error CSXX1003: variance is only valid on interface and delegate type parameters",
                        self.loc(p)
                    );
                    rules.push(ParameterRule {
                        name: self.ident(self.field(p, "name")?)?,
                        variance,
                        ..Default::default()
                    });
                }
            }
            if child.kind() != "type_parameter_constraints_clause" {
                continue;
            }
            let mut items = named(child);
            let id = items.next().ok_or_else(|| self.unsupported(child))?;
            let name = self.ident(id)?;
            let loc = self.loc(id);
            ensure!(
                params.contains(&name) && clauses.insert(name.clone()),
                "{loc}: error CSXX2014: unknown or repeated constrained parameter '{name}'"
            );
            let mut rule = ParameterRule {
                name: name.clone(),
                ..Default::default()
            };
            for (i, item) in items.enumerate() {
                let v = self.only_child(item)?;
                ensure!(
                    !rule.constructor,
                    "{loc}: error CSXX2014: new() must be the last constraint"
                );
                match v.kind() {
                    "class" | "struct" | "unmanaged" => {
                        ensure!(
                            i == 0,
                            "{loc}: error CSXX2014: class or struct must be the first constraint and cannot be combined with unmanaged"
                        );
                        rule.reference = Some(v.kind() == "class");
                        rule.unmanaged = v.kind() == "unmanaged";
                    }
                    "constructor_constraint" => {
                        ensure!(
                            rule.reference != Some(false),
                            "{loc}: error CSXX1003: struct already guarantees new()"
                        );
                        rule.constructor = true;
                    }
                    "identifier" | "qualified_name" | "generic_name" => {
                        let ty = self.named_type(v)?;
                        ensure!(
                            ty != Type::Struct(name.clone()) && !rule.bounds.contains(&ty),
                            "{loc}: error CSXX2014: circular or repeated constraint '{ty}'"
                        );
                        rule.bounds.push(ty);
                    }
                    _ => return Err(self.unsupported(v)),
                }
            }
            if let Some(previous) = rules.iter_mut().find(|r| r.name == name) {
                rule.variance = previous.variance;
                *previous = rule;
            } else {
                rules.push(rule);
            }
        }
        Ok(rules)
    }

    fn interfaces(&self, node: Node) -> Result<Vec<(Loc, Type)>> {
        let children = parts(node);
        let (pairs, remainder) = children.as_chunks::<2>();
        if pairs.is_empty() || !remainder.is_empty() {
            return Err(self.unsupported(node));
        }
        let mut interfaces = Vec::with_capacity(pairs.len());
        for &[punctuation, item] in pairs {
            let separator = if interfaces.is_empty() { ":" } else { "," };
            if punctuation.kind() != separator
                || !matches!(
                    item.kind(),
                    "identifier" | "qualified_name" | "generic_name"
                )
            {
                return Err(self.unsupported(node));
            }
            interfaces.push((self.loc(item), self.named_type(item)?));
        }
        Ok(interfaces)
    }

    fn parse_interop_attr_name<'a>(
        &self,
        name_node: Node,
        raw: &'a str,
        using_interop: bool,
    ) -> Result<&'a str> {
        let short = if let Some(rest) = raw.strip_prefix("System.Runtime.InteropServices.") {
            rest
        } else {
            ensure!(
                using_interop,
                "{}: error CSXX1003: '{raw}' requires 'using System.Runtime.InteropServices;'",
                self.loc(name_node)
            );
            raw
        };
        Ok(short.strip_suffix("Attribute").unwrap_or(short))
    }

    fn parse_unmanaged_type_arg(&self, node: Node) -> Result<ComMarshalAs> {
        let text = self.callee(node)?;
        let member = text
            .strip_prefix("System.Runtime.InteropServices.UnmanagedType.")
            .or_else(|| text.strip_prefix("UnmanagedType."))
            .ok_or_else(|| self.unsupported(node))?;
        Ok(match member {
            "Bool" => ComMarshalAs::Bool,
            "VariantBool" => ComMarshalAs::VariantBool,
            "LPStr" => ComMarshalAs::LPStr,
            "LPWStr" => ComMarshalAs::LPWStr,
            "LPUTF8Str" => ComMarshalAs::LPUTF8Str,
            "BStr" => ComMarshalAs::BStr,
            "IUnknown" => ComMarshalAs::IUnknown,
            "Interface" => ComMarshalAs::Interface,
            "I1" | "U1" | "I2" | "U2" | "I4" | "U4" | "I8" | "U8" | "R4" | "R8" | "SysInt"
            | "SysUInt" => ComMarshalAs::Scalar,
            _ => bail!(
                "{}: error CSXX1002: unsupported UnmanagedType '{member}'",
                self.loc(node)
            ),
        })
    }

    fn parse_nonneg_u32_arg(&self, node: Node) -> Result<u32> {
        let raw = self.text(node).trim().replace('_', "");
        if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
            u32::from_str_radix(hex, 16).map_err(|_| {
                anyhow::anyhow!(
                    "{}: error CSXX1004: invalid non-negative 32-bit integer '{raw}'",
                    self.loc(node)
                )
            })
        } else {
            raw.parse::<u32>().map_err(|_| {
                anyhow::anyhow!(
                    "{}: error CSXX1004: invalid non-negative 32-bit integer '{raw}'",
                    self.loc(node)
                )
            })
        }
    }

    fn parse_type_attributes(
        &self,
        node: Node,
        attr_lists: &[Node],
        using_interop: bool,
        using_compiler_services: bool,
    ) -> Result<ParsedTypeAttrs> {
        if attr_lists.is_empty() {
            return Ok(ParsedTypeAttrs::default());
        }
        let kind = node.kind();
        let mut has_com_import = false;
        let mut guid: Option<[u8; 16]> = None;
        let mut iface_kind: Option<ComInterfaceKind> = None;
        let mut coclass: Option<Type> = None;
        let mut layout: Option<StructLayoutAttr> = None;
        let mut inline_array: Option<u32> = None;
        let mut must_dispose = false;
        let mut contracts: Vec<Contract> = Vec::new();
        let mut json_serializable: Vec<(Loc, Type)> = Vec::new();

        for &list in attr_lists {
            if kind == "struct_declaration" && self.has_contract(list) {
                self.contracts(list, &mut contracts)?;
                for c in &contracts {
                    ensure!(
                        c.kind == ContractKind::Invariant,
                        "{}: error CSXX1003: structs only support [Invariant(\"...\")] contracts",
                        c.loc
                    );
                }
                continue;
            }
            for item in named(list) {
                if item.kind() != "attribute" {
                    return Err(self.unsupported(item));
                }
                let attr_parts = parts(item);
                let (name_node, args_node) = match attr_parts.as_slice() {
                    [n] => (*n, None),
                    [n, a] if a.kind() == "attribute_argument_list" => (*n, Some(*a)),
                    _ => return Err(self.unsupported(item)),
                };
                let raw_name = self.callee(name_node)?;
                if matches!(
                    raw_name.as_str(),
                    "MustDispose"
                        | "MustDisposeAttribute"
                        | "System.MustDispose"
                        | "System.MustDisposeAttribute"
                ) && matches!(kind, "struct_declaration" | "record_declaration")
                    && !must_dispose
                {
                    ensure!(
                        args_node.is_none_or(|a| named(a).next().is_none()),
                        "{}: error CSXX1002: MustDispose takes no arguments",
                        self.loc(item)
                    );
                    must_dispose = true;
                    continue;
                }
                if matches!(
                    raw_name.as_str(),
                    "JsonSerializable"
                        | "JsonSerializableAttribute"
                        | "System.Text.Json.Serialization.JsonSerializable"
                        | "System.Text.Json.Serialization.JsonSerializableAttribute"
                ) && kind == "class_declaration"
                {
                    let Some(args) = args_node else {
                        bail!(
                            "{}: error CSXX1002: [JsonSerializable] expects typeof(T)",
                            self.loc(item)
                        );
                    };
                    let arg_nodes: Vec<_> = named(args).collect();
                    ensure!(
                        !arg_nodes.is_empty() && self.named_attr_arg(arg_nodes[0])?.is_none(),
                        "{}: error CSXX1002: [JsonSerializable] expects typeof(T)",
                        self.loc(item)
                    );
                    let inner = self.only_child(arg_nodes[0])?;
                    ensure!(
                        inner.kind() == "typeof_expression",
                        "{}: error CSXX1002: [JsonSerializable] expects typeof(T)",
                        self.loc(inner)
                    );
                    let target_ty = self.ty(self.field(inner, "type")?, false)?;
                    json_serializable.push((self.loc(item), target_ty));
                    continue;
                }
                if matches!(
                    raw_name.as_str(),
                    "InlineArray"
                        | "InlineArrayAttribute"
                        | "System.Runtime.CompilerServices.InlineArray"
                        | "System.Runtime.CompilerServices.InlineArrayAttribute"
                ) && kind == "struct_declaration"
                    && inline_array.is_none()
                {
                    let is_qualified = raw_name.starts_with("System.Runtime.CompilerServices.");
                    ensure!(
                        is_qualified || using_compiler_services,
                        "{}: error CSXX1003: '{raw_name}' requires 'using System.Runtime.CompilerServices;'",
                        self.loc(name_node)
                    );
                    let Some(args) = args_node else {
                        bail!(
                            "{}: error CSXX2038: [InlineArray] requires a positive integer length",
                            self.loc(item)
                        );
                    };
                    let arg_nodes: Vec<_> = named(args).collect();
                    ensure!(
                        arg_nodes.len() == 1 && self.named_attr_arg(arg_nodes[0])?.is_none(),
                        "{}: error CSXX2038: [InlineArray] expects one positional integer length argument",
                        self.loc(item)
                    );
                    let raw_len = self
                        .text(self.only_child(arg_nodes[0])?)
                        .trim()
                        .replace('_', "");
                    let parsed_len = raw_len.parse::<i64>().unwrap_or(-1);
                    ensure!(
                        parsed_len > 0 && parsed_len <= i64::from(u32::MAX / 2),
                        "{}: error CSXX2038: [InlineArray] length must be greater than zero",
                        self.loc(arg_nodes[0])
                    );
                    inline_array = Some(parsed_len as u32);
                    continue;
                }
                let short = self.parse_interop_attr_name(name_node, &raw_name, using_interop)?;
                match short {
                    "StructLayout" if kind == "struct_declaration" && layout.is_none() => {
                        let Some(args) = args_node else {
                            return Err(self.unsupported(item));
                        };
                        let arg_nodes: Vec<_> = named(args).collect();
                        ensure!(
                            !arg_nodes.is_empty() && self.named_attr_arg(arg_nodes[0])?.is_none(),
                            "{}: error CSXX1002: StructLayout expects LayoutKind.Sequential or LayoutKind.Explicit",
                            self.loc(item)
                        );
                        let val_text = self.callee(self.only_child(arg_nodes[0])?)?;
                        let lk = val_text
                            .strip_prefix("System.Runtime.InteropServices.LayoutKind.")
                            .or_else(|| val_text.strip_prefix("LayoutKind."))
                            .unwrap_or("");
                        let layout_kind = match lk {
                            "Sequential" => StructLayoutKind::Sequential,
                            "Explicit" => StructLayoutKind::Explicit,
                            _ => bail!(
                                "{}: error CSXX1002: only LayoutKind.Sequential and LayoutKind.Explicit are supported on StructLayout",
                                self.loc(arg_nodes[0])
                            ),
                        };
                        let mut pack = None;
                        let mut saw_pack = false;
                        let mut size = None;
                        for &extra in &arg_nodes[1..] {
                            let Some((key, val)) = self.named_attr_arg(extra)? else {
                                bail!(
                                    "{}: error CSXX1002: StructLayout extra arguments must be named (Pack = ..., Size = ...)",
                                    self.loc(extra)
                                );
                            };
                            match key.as_str() {
                                "Pack" => {
                                    ensure!(
                                        !saw_pack,
                                        "{}: error CSXX1002: duplicate StructLayout Pack",
                                        self.loc(extra)
                                    );
                                    saw_pack = true;
                                    let p = self.parse_nonneg_u32_arg(val)?;
                                    ensure!(
                                        matches!(p, 0 | 1 | 2 | 4 | 8 | 16 | 32 | 64 | 128),
                                        "{}: error CSXX1002: StructLayout Pack must be 0, 1, 2, 4, 8, 16, 32, 64, or 128",
                                        self.loc(val)
                                    );
                                    if p > 0 {
                                        pack = Some(p);
                                    }
                                }
                                "Size" => {
                                    ensure!(
                                        size.is_none(),
                                        "{}: error CSXX1002: duplicate StructLayout Size",
                                        self.loc(extra)
                                    );
                                    let sz = self.parse_nonneg_u32_arg(val)?;
                                    ensure!(
                                        sz <= 64 * 1024 * 1024,
                                        "{}: error CSXX2010: StructLayout Size exceeds 64 MiB limit",
                                        self.loc(val)
                                    );
                                    size = Some(sz);
                                }
                                _ => bail!(
                                    "{}: error CSXX1002: unsupported StructLayout argument '{key}'",
                                    self.loc(extra)
                                ),
                            }
                        }
                        layout = Some(StructLayoutAttr {
                            kind: layout_kind,
                            pack,
                            size,
                        });
                    }
                    "ComImport"
                        if matches!(kind, "interface_declaration" | "class_declaration")
                            && !has_com_import =>
                    {
                        ensure!(
                            args_node.is_none_or(|a| named(a).next().is_none()),
                            "{}: error CSXX1002: ComImport takes no arguments",
                            self.loc(item)
                        );
                        has_com_import = true;
                    }
                    "Guid"
                        if matches!(kind, "interface_declaration" | "class_declaration")
                            && guid.is_none() =>
                    {
                        let Some(args) = args_node else {
                            return Err(self.unsupported(item));
                        };
                        let arg_nodes: Vec<_> = named(args).collect();
                        ensure!(
                            arg_nodes.len() == 1 && self.named_attr_arg(arg_nodes[0])?.is_none(),
                            "{}: error CSXX1002: Guid attribute expects one string literal",
                            self.loc(item)
                        );
                        let text = self.string_arg(self.only_child(arg_nodes[0])?)?;
                        let Some(parsed) = parse_guid_bytes(&text) else {
                            bail!(
                                "{}: error CSXX1004: invalid GUID literal '{text}'",
                                self.loc(arg_nodes[0])
                            );
                        };
                        guid = Some(parsed);
                    }
                    "InterfaceType" if kind == "interface_declaration" && iface_kind.is_none() => {
                        let Some(args) = args_node else {
                            return Err(self.unsupported(item));
                        };
                        let arg_nodes: Vec<_> = named(args).collect();
                        ensure!(
                            arg_nodes.len() == 1 && self.named_attr_arg(arg_nodes[0])?.is_none(),
                            "{}: error CSXX1002: InterfaceType expects one ComInterfaceType argument",
                            self.loc(item)
                        );
                        let val_text = self.callee(self.only_child(arg_nodes[0])?)?;
                        let member = val_text
                            .strip_prefix("System.Runtime.InteropServices.ComInterfaceType.")
                            .or_else(|| val_text.strip_prefix("ComInterfaceType."))
                            .unwrap_or("");
                        iface_kind = Some(match member {
                            "InterfaceIsDual" => ComInterfaceKind::Dual,
                            "InterfaceIsIUnknown" => ComInterfaceKind::IUnknown,
                            "InterfaceIsIDispatch" => ComInterfaceKind::IDispatch,
                            "InterfaceIsIInspectable" => ComInterfaceKind::IInspectable,
                            _ => bail!(
                                "{}: error CSXX1002: unsupported ComInterfaceType '{val_text}'",
                                self.loc(arg_nodes[0])
                            ),
                        });
                    }
                    "CoClass" if kind == "interface_declaration" && coclass.is_none() => {
                        let Some(args) = args_node else {
                            return Err(self.unsupported(item));
                        };
                        let arg_nodes: Vec<_> = named(args).collect();
                        ensure!(
                            arg_nodes.len() == 1 && self.named_attr_arg(arg_nodes[0])?.is_none(),
                            "{}: error CSXX1002: CoClass expects typeof(TCoClass)",
                            self.loc(item)
                        );
                        let inner = self.only_child(arg_nodes[0])?;
                        ensure!(
                            inner.kind() == "typeof_expression",
                            "{}: error CSXX1002: CoClass expects typeof(TCoClass)",
                            self.loc(inner)
                        );
                        let target_ty = self.ty(self.field(inner, "type")?, false)?;
                        ensure!(
                            matches!(target_ty, Type::Struct(_)),
                            "{}: error CSXX1002: CoClass requires a non-generic class type",
                            self.loc(inner)
                        );
                        coclass = Some(target_ty);
                    }
                    _ => return Err(self.unsupported(item)),
                }
            }
        }

        if matches!(kind, "struct_declaration" | "record_declaration") {
            return Ok(ParsedTypeAttrs {
                com_import: None,
                must_dispose,
                layout,
                inline_array,
                contracts,
                json_serializable: vec![],
            });
        }
        if !json_serializable.is_empty() && !has_com_import {
            return Ok(ParsedTypeAttrs {
                com_import: None,
                must_dispose: false,
                layout: None,
                inline_array: None,
                contracts: vec![],
                json_serializable,
            });
        }
        ensure!(
            has_com_import,
            "{}: error CSXX1003: COM interop attributes require [ComImport] on '{}'",
            self.loc(node),
            self.ident(self.field(node, "name")?)?
        );
        Ok(ParsedTypeAttrs {
            com_import: Some(ComImportAttr {
                guid,
                interface_kind: iface_kind.unwrap_or(ComInterfaceKind::IUnknown),
                coclass,
            }),
            must_dispose: false,
            layout: None,
            inline_array: None,
            contracts: vec![],
            json_serializable: vec![],
        })
    }

    pub(super) fn type_decl<'t>(
        &self,
        node: Node<'t>,
        using_interop: bool,
    ) -> Result<TypeHeader<'t>> {
        self.type_decl_ex(node, using_interop, false)
    }

    pub(super) fn type_decl_ex<'t>(
        &self,
        node: Node<'t>,
        using_interop: bool,
        using_compiler_services: bool,
    ) -> Result<TypeHeader<'t>> {
        let children = parts(node);
        let attr_count = children.partition_point(|n| n.kind() == "attribute_list");
        let (attr_lists, rest_children) = children.split_at(attr_count);
        let attrs =
            self.parse_type_attributes(node, attr_lists, using_interop, using_compiler_services)?;
        let (flags, decl) = self.modifiers(node, rest_children)?;
        let [kw, id, tail @ .., body] = decl else {
            return Err(self.unsupported(node));
        };
        if !matches!(kw.kind(), "class" | "struct" | "interface")
            || body.kind() != "declaration_list"
        {
            return Err(self.unsupported(node));
        }
        let (type_params, tail) = match tail {
            [list, rest @ ..] if list.kind() == "type_parameter_list" => {
                (self.type_params(*list)?, rest)
            }
            _ => (vec![], tail),
        };
        let end = tail
            .iter()
            .position(|n| n.kind() == "type_parameter_constraints_clause")
            .unwrap_or(tail.len());
        let interfaces = match &tail[..end] {
            [] => vec![],
            [list]
                if ((kw.kind() == "class" && !flags.is_static)
                    || (kw.kind() == "struct" && !flags.is_ref)
                    || kw.kind() == "interface")
                    && list.kind() == "base_list" =>
            {
                self.interfaces(*list)?
            }
            _ => return Err(self.unsupported(node)),
        };
        Ok(TypeHeader {
            declared_access: flags.explicit_access.then_some(flags.access),
            name: self.type_name(*id)?,
            type_params,
            body: *body,
            readonly: flags.readonly,
            is_ref: flags.is_ref,
            is_partial: flags.is_partial,
            is_unsafe: flags.is_unsafe,
            must_dispose: attrs.must_dispose,
            layout: attrs.layout,
            inline_array: attrs.inline_array,
            contracts: attrs.contracts,
            com_import: attrs.com_import,
            json_serializable: attrs.json_serializable,
            static_class: flags.is_static,
            abstract_class: flags.abstract_class,
            sealed: flags.sealed,
            interfaces,
        })
    }

    fn type_name(&self, id: Node) -> Result<String> {
        let name = self.ident(id)?;
        if matches!(
            self.text(id),
            "file" | "required" | "scoped" | "extension" | "closed"
        ) {
            bail!(
                "{}: error CSXX1002: unsupported type name '{name}'",
                self.loc(id)
            );
        }
        Ok(name)
    }

    pub(super) fn class(
        &self,
        node: Node,
        using_interop: bool,
        owner: Enclosing<'_>,
        file: &mut File,
    ) -> Result<Class> {
        let TypeHeader {
            declared_access,
            name,
            mut type_params,
            readonly: _,
            is_ref: _,
            is_partial,
            is_unsafe: _,
            must_dispose: _,
            layout: _,
            inline_array: _,
            contracts: _,
            com_import,
            json_serializable,
            static_class,
            abstract_class,
            sealed,
            interfaces,
            body,
        } = self.type_decl(node, using_interop)?;
        let interface = node.kind() == "interface_declaration";
        let services = file
            .imports
            .iter()
            .any(|i| i.path == "System.Runtime.CompilerServices");
        let loc = self.loc(self.field(node, "name")?);
        let declared_name = if owner.path.is_empty() {
            name.clone()
        } else {
            format!("{}.{name}", owner.path)
        };
        let mut rules = self.parameter_rules(node, &type_params)?;
        owner.capture(&loc, &mut type_params, &mut rules)?;
        let path = type_owner(&declared_name, type_params.len());
        let enclosing = Enclosing {
            path: &path,
            parameters: &type_params,
            rules: &rules,
        };
        if com_import.is_some() {
            ensure!(
                type_params.is_empty() && !static_class && !abstract_class && interfaces.is_empty(),
                "{loc}: error CSXX2032: [ComImport] type '{name}' cannot be generic, static, abstract, or declare base types"
            );
        }
        let mut fields = vec![];
        let mut methods = vec![];
        let mut instance_inits = vec![];
        let mut static_inits = vec![];
        let mut static_ctor: Option<Stmt> = None;
        for member in named(body) {
            match member.kind() {
                "method_declaration" if interface => methods.push(self.interface_method(
                    member,
                    com_import.is_some(),
                    using_interop,
                    services,
                )?),
                "property_declaration" | "indexer_declaration"
                    if interface && com_import.is_none() =>
                {
                    self.interface_property(member, &mut methods)?;
                }
                _ if interface => return Err(self.unsupported(member)),
                "class_declaration" | "interface_declaration" if com_import.is_none() => {
                    let child = self.class(member, using_interop, enclosing, file)?;
                    ensure!(
                        self.text(self.field(member, "name")?) != name,
                        "{}: error CSXX2002: a nested {} cannot have its enclosing type's name",
                        child.loc,
                        if child.interface {
                            "interface"
                        } else {
                            "class"
                        }
                    );
                    file.classes.push(child);
                }
                "struct_declaration" if com_import.is_none() => {
                    ensure!(
                        self.text(self.field(member, "name")?) != name,
                        "{}: error CSXX2002: a nested struct cannot have its enclosing type's name",
                        self.loc(member)
                    );
                    self.struct_decl(member, file, using_interop, services, enclosing)?;
                }
                "enum_declaration" if type_params.is_empty() && com_import.is_none() => {
                    let mut decl = self.enum_decl(member)?;
                    ensure!(
                        decl.name != name,
                        "{}: error CSXX2002: a nested enum cannot have its enclosing type's name",
                        decl.loc
                    );
                    decl.name = format!("{declared_name}.{}", decl.name);
                    file.enums.push(decl);
                }
                "constructor_declaration" if com_import.is_some() => {
                    let c_parts = parts(member);
                    let (c_flags, c_decl) = self.modifiers(member, &c_parts)?;
                    ensure!(
                        c_flags.external && !c_flags.is_static,
                        "{}: error CSXX2032: a [ComImport] CoClass constructor must be 'public extern {name}();'",
                        self.loc(member)
                    );
                    let [id, list, semi] = c_decl else {
                        return Err(self.unsupported(member));
                    };
                    ensure!(
                        self.ident(*id)? == name
                            && semi.kind() == ";"
                            && self.parameters(*list)?.is_empty(),
                        "{}: error CSXX2032: a [ComImport] CoClass constructor must be parameterless 'extern {name}();'",
                        self.loc(member)
                    );
                }
                _ if com_import.is_some() => {
                    bail!(
                        "{}: error CSXX2032: a [ComImport] CoClass '{name}' cannot declare fields, properties, or method bodies",
                        self.loc(member)
                    );
                }
                "method_declaration"
                | "constructor_declaration"
                | "operator_declaration"
                | "conversion_operator_declaration" => {
                    let parsed =
                        self.method(member, &name, using_interop, services, false, false)?;
                    ensure!(
                        !parsed.extension
                            || (owner.path.is_empty() && static_class && type_params.is_empty()),
                        "{}: error CSXX1003: extension methods require a top-level non-generic static class",
                        parsed.loc
                    );
                    if parsed.name == "#cctor" {
                        ensure!(
                            static_ctor.is_none(),
                            "{}: error CSXX2002: duplicate static constructor on '{name}'",
                            parsed.loc
                        );
                        static_ctor = Some(parsed.body);
                    } else {
                        methods.push(parsed);
                    }
                }
                "field_declaration" => self.class_fields(
                    member,
                    &mut fields,
                    Some(&mut instance_inits),
                    &mut static_inits,
                    using_interop,
                    false,
                    false,
                )?,
                "indexer_declaration" if !static_class => {
                    self.computed_property(member, &mut methods, true)?
                }
                "property_declaration" => {
                    if self.is_computed_property(member)
                        || named(member)
                            .any(|m| m.kind() == "modifier" && self.text(m) == "abstract")
                    {
                        self.computed_property(member, &mut methods, true)?;
                    } else {
                        fields.push(self.property(
                            member,
                            Some(&mut instance_inits),
                            &mut static_inits,
                        )?);
                    }
                }
                _ => return Err(self.unsupported(member)),
            }
        }
        for field in fields.iter().filter(|field| field.required) {
            ensure!(
                field.access == Access::Public
                    && matches!(field.setter, Setter::Public | Setter::Init),
                "{}: error CSXX2017: a required member must be a public writable field or a public property with set or init",
                field.loc
            );
        }
        super::contracts::check(&methods, !type_params.is_empty())?;
        if !instance_inits.is_empty() {
            methods.push(Self::instance_init_method(&loc, instance_inits));
        }
        if !static_inits.is_empty() || static_ctor.is_some() {
            methods.push(Self::static_init_method(&loc, static_inits, static_ctor));
        }
        Ok(Class {
            declared_access,
            delegate: false,
            record: false,
            is_partial,
            com_import,
            json_serializable,
            loc,
            name: declared_name,
            rules,
            type_params,
            static_class,
            abstract_class,
            sealed,
            interface,
            interfaces,
            fields,
            methods,
        })
    }

    pub(super) fn record(&self, node: Node, file: &mut File) -> Result<()> {
        let children = parts(node);
        let attr_count = children.partition_point(|n| n.kind() == "attribute_list");
        let (attr_lists, rest_children) = children.split_at(attr_count);
        let attrs = self.parse_type_attributes(node, attr_lists, false, false)?;
        let (flags, decl) = self.modifiers(node, rest_children)?;
        let [keyword, items @ ..] = decl else {
            return Err(self.unsupported(node));
        };
        if keyword.kind() != "record" {
            return Err(self.unsupported(node));
        }
        let (middle, body) = match items {
            [middle @ .., body, semi]
                if body.kind() == "declaration_list" && semi.kind() == ";" =>
            {
                (middle, Some(*body))
            }
            [middle @ .., body] if body.kind() == "declaration_list" => (middle, Some(*body)),
            [middle @ .., semi] if semi.kind() == ";" => (middle, None),
            _ => return Err(self.unsupported(node)),
        };
        let (value, rest) = match middle {
            [kind, rest @ ..] if matches!(kind.kind(), "class" | "struct") => {
                (kind.kind() == "struct", rest)
            }
            _ => (false, middle),
        };
        if !value && attrs.must_dispose {
            bail!(
                "{}: error CSXX1003: [MustDispose] is only supported on struct or record struct types",
                self.loc(node)
            );
        }
        let (id, type_params, list, tail) = match rest {
            [id, generics, list, tail @ ..] if generics.kind() == "type_parameter_list" => {
                (*id, self.type_params(*generics)?, *list, tail)
            }
            [id, list, tail @ ..] => (*id, vec![], *list, tail),
            _ => return Err(self.unsupported(node)),
        };
        if list.kind() != "parameter_list" {
            return Err(self.unsupported(node));
        }
        let end = tail
            .iter()
            .position(|n| n.kind() == "type_parameter_constraints_clause")
            .unwrap_or(tail.len());
        if tail[end..]
            .iter()
            .any(|n| n.kind() != "type_parameter_constraints_clause")
        {
            return Err(self.unsupported(node));
        }
        let record_interfaces = match &tail[..end] {
            [] => vec![],
            [base_list] if value && base_list.kind() == "base_list" => {
                self.interfaces(*base_list)?
            }
            _ => return Err(self.unsupported(node)),
        };
        let rules = self.parameter_rules(node, &type_params)?;
        let loc = self.loc(id);
        let name = self.type_name(id)?;
        let mut fields = self.parameters(list)?;
        let mut members = super::records::Body::default();
        if let Some(body) = body {
            for member in named(body) {
                match member.kind() {
                    "method_declaration"
                    | "constructor_declaration"
                    | "operator_declaration"
                    | "conversion_operator_declaration" => {
                        let services = file
                            .imports
                            .iter()
                            .any(|i| i.path == "System.Runtime.CompilerServices");
                        let interop = file
                            .imports
                            .iter()
                            .any(|i| i.path == "System.Runtime.InteropServices");
                        let parsed = self.method(member, &name, interop, services, true, false)?;
                        if parsed.name == "#cctor" {
                            ensure!(
                                members.static_ctor.is_none(),
                                "{}: error CSXX2002: duplicate static constructor on '{name}'",
                                parsed.loc
                            );
                            members.static_ctor = Some(parsed.body);
                        } else {
                            members.methods.push(parsed);
                        }
                    }
                    "field_declaration" => self.class_fields(
                        member,
                        &mut members.fields,
                        Some(&mut members.initializers),
                        &mut members.static_initializers,
                        false,
                        false,
                        false,
                    )?,
                    "property_declaration" => {
                        if self.is_computed_property(member) {
                            members.methods.push(self.record_getter(member)?);
                        } else {
                            let prop = self.property(
                                member,
                                Some(&mut members.initializers),
                                &mut members.static_initializers,
                            )?;
                            ensure!(
                                prop.is_static,
                                "{}: error CSXX1002: a custom record property requires a getter body",
                                prop.loc
                            );
                            members.fields.push(prop);
                        }
                    }
                    _ => return Err(self.unsupported(member)),
                }
            }
        }
        super::records::validate(
            &loc,
            &name,
            &fields,
            &type_params,
            value,
            flags.sealed,
            &mut members,
        )?;
        if value {
            ensure!(
                !flags.sealed,
                "{loc}: error CSXX1003: a record struct cannot be declared sealed"
            );
            let mut stored_fields = vec![];
            let mut auto_properties = vec![];
            if !members.methods.is_empty()
                || !members.fields.is_empty()
                || !members.static_initializers.is_empty()
                || members.static_ctor.is_some()
                || !record_interfaces.is_empty()
            {
                let mut table = super::records::struct_table(
                    &loc,
                    &name,
                    &fields,
                    &type_params,
                    &rules,
                    &mut members,
                );
                table.is_partial = flags.is_partial;
                for field in members.fields {
                    if field.is_static {
                        table.fields.push(field);
                        continue;
                    }
                    ensure!(
                        !flags.readonly
                            || matches!(field.setter, Setter::Constructor | Setter::Init),
                        "{}: error CSXX2017: fields in a readonly record struct must be readonly",
                        field.loc
                    );
                    stored_fields.push((field.access, field.setter));
                    if field.property {
                        auto_properties.push(field.name.clone());
                    }
                    fields.push((field.loc, field.ty, field.name));
                }
                if !members.static_initializers.is_empty() || members.static_ctor.is_some() {
                    table.methods.push(Self::static_init_method(
                        &loc,
                        std::mem::take(&mut members.static_initializers),
                        members.static_ctor.take(),
                    ));
                }
                file.classes.push(table);
            }
            file.structs.push(Struct {
                loc,
                name,
                readonly: flags.readonly,
                is_partial: flags.is_partial,
                must_dispose: attrs.must_dispose,
                interfaces: record_interfaces,
                stored_fields,
                auto_properties,
                record: Some(if flags.readonly {
                    RecordStruct::ReadOnly
                } else {
                    RecordStruct::Mutable
                }),
                type_params,
                rules,
                fields,
                ..Default::default()
            });
        } else {
            ensure!(
                !flags.readonly,
                "{loc}: error CSXX1003: readonly requires a record struct"
            );
            file.classes.push(super::records::lower(
                loc,
                name,
                fields,
                type_params,
                rules,
                members,
            )?);
        }
        Ok(())
    }

    pub(super) fn is_computed_property(&self, node: Node) -> bool {
        named(node).any(|n| n.kind() == "arrow_expression_clause")
            || named(node)
                .find(|n| n.kind() == "accessor_list")
                .is_some_and(|list| {
                    named(list).any(|acc| {
                        named(acc).any(|c| matches!(c.kind(), "block" | "arrow_expression_clause"))
                    })
                })
    }

    pub(super) fn computed_property(
        &self,
        node: Node,
        methods: &mut Vec<Method>,
        allow_setter: bool,
    ) -> Result<()> {
        let children = parts(node);
        let (flags, decl) = self.modifiers(node, &children)?;
        let [ty, id, body @ ..] = decl else {
            return Err(self.unsupported(node));
        };
        ensure!(
            !flags.required,
            "{}: error CSXX2017: a computed property cannot be required",
            self.loc(*id)
        );
        let prop_loc = self.loc(*id);
        ensure!(
            flags.dispatch != Dispatch::Abstract || !self.is_computed_property(node),
            "{prop_loc}: error CSXX1003: an abstract property cannot have an accessor body"
        );
        let first = methods.len();
        let (prop_name, body, index) = if node.kind() == "indexer_declaration" {
            let [list, rest @ ..] = body else {
                return Err(self.unsupported(node));
            };
            ("#index".to_owned(), rest, Some(*list))
        } else {
            (self.ident(*id)?, body, None)
        };
        let prop_ty = self.ty(*ty, false)?;
        let instance = !flags.is_static;
        match body {
            [arrow, semi] if arrow.kind() == "arrow_expression_clause" && semi.kind() == ";" => {
                let [_, value] = parts(*arrow)[..] else {
                    return Err(self.unsupported(*arrow));
                };
                let body = Stmt {
                    loc: self.loc(value),
                    kind: if value.kind() == "throw_expression" {
                        self.throw_stmt(value)?
                    } else {
                        StmtKind::Return(Some(self.expr(value)?))
                    },
                };
                methods.push(Method {
                    hides_base: false,
                    overload_priority: 0,
                    contracts: vec![],
                    loc: prop_loc.clone(),
                    name: getter_name(&prop_name),
                    instance,
                    external: false,
                    ffi: None,
                    is_async: false,
                    access: flags.access,
                    dispatch: flags.dispatch,
                    base_args: None,
                    this_init: false,
                    type_params: vec![],
                    rules: vec![],
                    ret: prop_ty,
                    params: vec![],
                    param_defaults: vec![],
                    param_in: vec![],
                    is_params: false,
                    body,
                    ..Default::default()
                });
            }
            [list] if list.kind() == "accessor_list" => {
                let mut saw_get = false;
                let mut saw_set = false;
                for accessor in named(*list) {
                    let acc_parts = parts(accessor);
                    let (acc_access, rest) = match acc_parts.as_slice() {
                        [mod_node, rest @ ..] if mod_node.kind() == "modifier" => {
                            let narrowed = match (self.text(*mod_node), flags.access) {
                                ("private", a) if a != Access::Private => Access::Private,
                                ("protected", Access::Public) => Access::Protected,
                                ("internal", Access::Public) => Access::Internal,
                                _ => return Err(self.unsupported(accessor)),
                            };
                            (narrowed, rest)
                        }
                        rest => (flags.access, rest),
                    };
                    let [kw, acc_body @ ..] = rest else {
                        return Err(self.unsupported(accessor));
                    };
                    ensure!(
                        flags.dispatch == Dispatch::Normal || acc_access != Access::Private,
                        "{prop_loc}: error CSXX1003: private accessors on virtual properties are not supported"
                    );
                    match kw.kind() {
                        "get" if !saw_get => {
                            saw_get = true;
                            let stmt = match acc_body {
                                [semi]
                                    if semi.kind() == ";"
                                        && flags.dispatch == Dispatch::Abstract =>
                                {
                                    Stmt {
                                        loc: self.loc(*semi),
                                        kind: StmtKind::Empty,
                                    }
                                }
                                [block] if block.kind() == "block" => self.stmt(*block)?,
                                [arrow, semi]
                                    if arrow.kind() == "arrow_expression_clause"
                                        && semi.kind() == ";" =>
                                {
                                    let [_, value] = parts(*arrow)[..] else {
                                        return Err(self.unsupported(*arrow));
                                    };
                                    Stmt {
                                        loc: self.loc(value),
                                        kind: if value.kind() == "throw_expression" {
                                            self.throw_stmt(value)?
                                        } else {
                                            StmtKind::Return(Some(self.expr(value)?))
                                        },
                                    }
                                }
                                _ => bail!(
                                    "{}: error CSXX1002: a computed property requires a getter body",
                                    self.loc(accessor)
                                ),
                            };
                            methods.push(Method {
                                hides_base: false,
                                overload_priority: 0,
                                contracts: vec![],
                                loc: prop_loc.clone(),
                                name: getter_name(&prop_name),
                                instance,
                                external: false,
                                ffi: None,
                                is_async: false,
                                access: acc_access,
                                dispatch: flags.dispatch,
                                base_args: None,
                                this_init: false,
                                type_params: vec![],
                                rules: vec![],
                                ret: prop_ty.clone(),
                                params: vec![],
                                param_defaults: vec![],
                                param_in: vec![],
                                is_params: false,
                                body: stmt,
                                ..Default::default()
                            });
                        }
                        "set" if allow_setter && !saw_set => {
                            saw_set = true;
                            let stmt = match acc_body {
                                [semi]
                                    if semi.kind() == ";"
                                        && flags.dispatch == Dispatch::Abstract =>
                                {
                                    Stmt {
                                        loc: self.loc(*semi),
                                        kind: StmtKind::Empty,
                                    }
                                }
                                [block] if block.kind() == "block" => self.stmt(*block)?,
                                [arrow, semi]
                                    if arrow.kind() == "arrow_expression_clause"
                                        && semi.kind() == ";" =>
                                {
                                    let [_, value] = parts(*arrow)[..] else {
                                        return Err(self.unsupported(*arrow));
                                    };
                                    Stmt {
                                        loc: self.loc(value),
                                        kind: if value.kind() == "throw_expression" {
                                            self.throw_stmt(value)?
                                        } else {
                                            StmtKind::Expr(self.statement_expr(value)?)
                                        },
                                    }
                                }
                                _ => bail!(
                                    "{}: error CSXX1002: a computed property setter requires a body",
                                    self.loc(accessor)
                                ),
                            };
                            methods.push(Method {
                                hides_base: false,
                                overload_priority: 0,
                                contracts: vec![],
                                loc: self.loc(*kw),
                                name: crate::ast::setter_name(&prop_name),
                                instance,
                                external: false,
                                ffi: None,
                                is_async: false,
                                access: acc_access,
                                dispatch: flags.dispatch,
                                base_args: None,
                                this_init: false,
                                type_params: vec![],
                                rules: vec![],
                                ret: Type::Void,
                                params: vec![(self.loc(*kw), prop_ty.clone(), "value".into())],
                                param_defaults: vec![],
                                param_in: vec![],
                                is_params: false,
                                body: stmt,
                                ..Default::default()
                            });
                        }
                        _ => return Err(self.unsupported(accessor)),
                    }
                }
                ensure!(
                    saw_get,
                    "{}: error CSXX1002: a property requires a getter",
                    prop_loc
                );
            }
            _ => return Err(self.unsupported(node)),
        }
        if let Some(list) = index {
            self.indexer_signature(
                list,
                &prop_loc,
                flags.is_static,
                flags.access,
                &mut methods[first..],
            )?;
        }
        Ok(())
    }

    // An interface dispatches the same accessor signatures as its implementing
    // class. Index parameters precede the assigned value in both setters.
    fn indexer_signature(
        &self,
        list: Node,
        prop_loc: &Loc,
        is_static: bool,
        access: Access,
        methods: &mut [Method],
    ) -> Result<()> {
        let (params, defaults, _, scoped, variadic) = self.method_parameters(list)?;
        ensure!(
            !is_static
                && !params.is_empty()
                && defaults.iter().all(Option::is_none)
                && !scoped.contains(&true)
                && params
                    .iter()
                    .all(|(_, ty, id)| !matches!(ty, Type::ByRef(..)) && id != "value"),
            "{prop_loc}: error CSXX1003: indexers require one or more value parameters without defaults"
        );
        for method in methods {
            let getter = method.computed_property().is_some();
            ensure!(
                !getter || method.access == access,
                "{prop_loc}: error CSXX1003: an indexer getter must have the declared accessibility"
            );
            method.name = if getter { INDEX_GET } else { INDEX_SET }.into();
            method.params.splice(..0, params.clone());
            // A setter receives the getter's already packed params array,
            // followed by the assigned value.
            method.is_params = getter && variadic;
            method.param_defaults.resize(method.params.len(), None);
            method.param_scoped.resize(method.params.len(), false);
            method.param_in.resize(method.params.len(), false);
        }
        Ok(())
    }

    pub(super) fn record_getter(&self, node: Node) -> Result<Method> {
        let children = parts(node);
        let (flags, decl) = self.modifiers(node, &children)?;
        let [ty, id, body @ ..] = decl else {
            return Err(self.unsupported(node));
        };
        ensure!(
            !flags.required,
            "{}: error CSXX2017: a computed record property cannot be required",
            self.loc(*id)
        );
        let accessor;
        let body = match body {
            [list] if list.kind() == "accessor_list" => {
                let [_, getter, _] = parts(*list)[..] else {
                    return Err(self.unsupported(node));
                };
                accessor = parts(getter);
                let [kw, body @ ..] = accessor.as_slice() else {
                    return Err(self.unsupported(node));
                };
                if kw.kind() != "get" {
                    return Err(self.unsupported(node));
                }
                body
            }
            other => other,
        };
        let body = match body {
            [block] if block.kind() == "block" => self.stmt(*block)?,
            [arrow, semi] if arrow.kind() == "arrow_expression_clause" && semi.kind() == ";" => {
                let [_, value] = parts(*arrow)[..] else {
                    return Err(self.unsupported(*arrow));
                };
                Stmt {
                    loc: self.loc(value),
                    kind: if value.kind() == "throw_expression" {
                        self.throw_stmt(value)?
                    } else {
                        StmtKind::Return(Some(self.expr(value)?))
                    },
                }
            }
            _ => bail!(
                "{}: error CSXX1002: a custom record property requires a getter body",
                self.loc(*id)
            ),
        };
        Ok(Method {
            hides_base: false,
            overload_priority: 0,
            contracts: vec![],
            loc: self.loc(*id),
            name: getter_name(&self.ident(*id)?),
            instance: !flags.is_static,
            external: false,
            ffi: None,
            is_async: false,
            access: flags.access,
            dispatch: Dispatch::Normal,
            base_args: None,
            this_init: false,
            type_params: vec![],
            rules: vec![],
            ret: self.ty(*ty, false)?,
            params: vec![],
            param_defaults: vec![],
            param_in: vec![],
            is_params: false,
            body,
            ..Default::default()
        })
    }

    pub(super) fn static_init_method(
        loc: &Loc,
        initializers: Vec<(String, Expr)>,
        static_ctor: Option<Stmt>,
    ) -> Method {
        let mut stmts: Vec<Stmt> = initializers
            .into_iter()
            .map(|(id, value)| {
                let at = value.loc.clone();
                Stmt {
                    loc: at.clone(),
                    kind: StmtKind::Expr(Expr {
                        loc: at.clone(),
                        label: None,
                        qualifier: None,
                        kind: ExprKind::Assign(
                            Box::new(Expr {
                                loc: at,
                                label: None,
                                qualifier: None,
                                kind: ExprKind::Name(id),
                            }),
                            "=".into(),
                            Box::new(value),
                        ),
                    }),
                }
            })
            .collect();
        if let Some(body) = static_ctor {
            stmts.push(body);
        }
        Method {
            hides_base: false,
            overload_priority: 0,
            contracts: vec![],
            is_async: false,
            dispatch: Dispatch::Normal,
            base_args: None,
            this_init: false,
            loc: loc.clone(),
            name: "#cctor".into(),
            type_params: vec![],
            rules: vec![],
            instance: false,
            external: false,
            ffi: None,
            access: Access::Private,
            ret: Type::Void,
            params: vec![],
            param_defaults: vec![],
            param_in: vec![],
            is_params: false,
            body: Stmt {
                loc: loc.clone(),
                kind: StmtKind::Block(stmts),
            },
            ..Default::default()
        }
    }

    fn instance_init_method(loc: &Loc, initializers: Vec<(String, Expr)>) -> Method {
        let stmts = initializers
            .into_iter()
            .map(|(id, value)| {
                let at = value.loc.clone();
                Stmt {
                    loc: at.clone(),
                    kind: StmtKind::Expr(Expr {
                        loc: at.clone(),
                        label: None,
                        qualifier: None,
                        kind: ExprKind::Assign(
                            Box::new(Expr {
                                loc: at.clone(),
                                label: None,
                                qualifier: None,
                                kind: ExprKind::Member(
                                    Box::new(Expr {
                                        loc: at,
                                        label: None,
                                        qualifier: None,
                                        kind: ExprKind::This,
                                    }),
                                    id,
                                ),
                            }),
                            "=".into(),
                            Box::new(value),
                        ),
                    }),
                }
            })
            .collect();
        Method {
            hides_base: false,
            overload_priority: 0,
            contracts: vec![],
            is_async: false,
            dispatch: Dispatch::Normal,
            base_args: None,
            this_init: false,
            loc: loc.clone(),
            name: "#init".into(),
            type_params: vec![],
            rules: vec![],
            instance: true,
            external: false,
            ffi: None,
            access: Access::Private,
            ret: Type::Void,
            params: vec![],
            param_defaults: vec![],
            param_in: vec![],
            is_params: false,
            body: Stmt {
                loc: loc.clone(),
                kind: StmtKind::Block(stmts),
            },
            ..Default::default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn class_fields(
        &self,
        node: Node,
        fields: &mut Vec<ClassField>,
        mut initializers: Option<&mut Vec<(String, Expr)>>,
        static_initializers: &mut Vec<(String, Expr)>,
        using_interop: bool,
        in_struct: bool,
        enclosing_unsafe: bool,
    ) -> Result<()> {
        let children = parts(node);
        let attr_count = children.partition_point(|n| n.kind() == "attribute_list");
        let (attr_lists, after_attrs) = children.split_at(attr_count);
        let mut field_offset: Option<u32> = None;
        let mut linker_section: Option<String> = None;
        use crate::ast::StaticStorage;
        let mut storage = StaticStorage::Global;
        for &list in attr_lists {
            for item in named(list) {
                if item.kind() != "attribute" {
                    return Err(self.unsupported(item));
                }
                let aparts = parts(item);
                let (name_node, args_node) = match aparts.as_slice() {
                    [n] => (*n, None),
                    [n, a] if a.kind() == "attribute_argument_list" => (*n, Some(*a)),
                    _ => return Err(self.unsupported(item)),
                };
                let raw_name = self.callee(name_node)?;
                let attr = raw_name.strip_suffix("Attribute").unwrap_or(&raw_name);
                if matches!(attr, "ThreadStatic" | "System.ThreadStatic") {
                    ensure!(
                        storage == StaticStorage::Global
                            && args_node.is_none_or(|args| named(args).next().is_none()),
                        "{}: error CSXX1003: [ThreadStatic] takes no arguments and cannot be repeated",
                        self.loc(item)
                    );
                    storage = if attr == "ThreadStatic" {
                        StaticStorage::UnqualifiedThread
                    } else {
                        StaticStorage::Thread
                    };
                    continue;
                }
                let short = self.parse_interop_attr_name(name_node, &raw_name, using_interop)?;
                match short {
                    "FieldOffset" if field_offset.is_none() => {
                        let Some(args) = args_node else {
                            return Err(self.unsupported(item));
                        };
                        let arg_nodes: Vec<_> = named(args).collect();
                        ensure!(
                            arg_nodes.len() == 1 && self.named_attr_arg(arg_nodes[0])?.is_none(),
                            "{}: error CSXX1002: [FieldOffset] expects one non-negative integer offset",
                            self.loc(item)
                        );
                        let off = self.parse_nonneg_u32_arg(self.only_child(arg_nodes[0])?)?;
                        ensure!(
                            off <= 64 * 1024 * 1024,
                            "{}: error CSXX2010: [FieldOffset] exceeds 64 MiB limit",
                            self.loc(arg_nodes[0])
                        );
                        field_offset = Some(off);
                    }
                    "LinkerSection" if linker_section.is_none() => {
                        let Some(args) = args_node else {
                            return Err(self.unsupported(item));
                        };
                        let arg_nodes: Vec<_> = named(args).collect();
                        ensure!(
                            arg_nodes.len() == 1 && self.named_attr_arg(arg_nodes[0])?.is_none(),
                            "{}: error CSXX1002: [LinkerSection] expects one section name string literal",
                            self.loc(item)
                        );
                        let sec = self.string_arg(self.only_child(arg_nodes[0])?)?;
                        ensure!(
                            !sec.is_empty() && !sec.contains(['\0', '"', '\n', '\r']),
                            "{}: error CSXX1002: invalid [LinkerSection] section name '{sec}'",
                            self.loc(arg_nodes[0])
                        );
                        linker_section = Some(sec);
                    }
                    _ => return Err(self.unsupported(item)),
                }
            }
        }
        let (flags, decl) = self.modifiers(node, after_attrs)?;
        ensure!(
            !(flags.is_static && flags.required),
            "{}: error CSXX1003: static fields cannot be required",
            self.loc(node)
        );
        if storage != StaticStorage::Global {
            ensure!(
                flags.is_static && !flags.is_const && linker_section.is_none(),
                "{}: error CSXX1003: [ThreadStatic] requires a non-const static field without [LinkerSection]",
                self.loc(node)
            );
        }
        if field_offset.is_some() {
            ensure!(
                in_struct && !flags.is_static && !flags.is_const,
                "{}: error CSXX1003: [FieldOffset] is only valid on instance fields of a struct",
                self.loc(node)
            );
        }
        if linker_section.is_some() {
            ensure!(
                flags.is_static && !flags.is_const,
                "{}: error CSXX1003: [LinkerSection] is only valid on non-const static fields",
                self.loc(node)
            );
        }
        if flags.is_fixed {
            ensure!(
                in_struct && (flags.is_unsafe || enclosing_unsafe),
                "{}: error CSXX2015: fixed size buffers require an unsafe struct or unsafe field",
                self.loc(node)
            );
        }
        let [decl, semi] = decl else {
            return Err(self.unsupported(node));
        };
        if decl.kind() != "variable_declaration" || semi.kind() != ";" {
            return Err(self.unsupported(node));
        }
        let ty = self.ty_or_ptr(self.field(*decl, "type")?, false)?;
        if flags.is_fixed {
            ensure!(
                matches!(
                    ty,
                    Type::Bool
                        | Type::Byte
                        | Type::SByte
                        | Type::Short
                        | Type::UShort
                        | Type::Char
                        | Type::Int
                        | Type::UInt
                        | Type::Long
                        | Type::ULong
                        | Type::Float
                        | Type::Double
                ),
                "{}: error CSXX2015: fixed size buffer element type '{}' must be bool, byte, sbyte, short, ushort, char, int, uint, long, ulong, float, or double",
                self.loc(*decl),
                ty
            );
        }
        let declarators: Vec<_> = named(*decl).skip(1).collect();
        if (field_offset.is_some() || linker_section.is_some() || flags.is_fixed)
            && declarators.len() > 1
        {
            bail!(
                "{}: error CSXX1003: declare attributed or fixed-buffer fields one per statement",
                self.loc(*decl)
            );
        }
        for field in declarators {
            if flags.is_fixed {
                let field_parts = parts(field);
                let [id, bracket] = field_parts.as_slice() else {
                    bail!(
                        "{}: error CSXX1003: a fixed size buffer requires a constant size, e.g. 'fixed byte Data[16];'",
                        self.loc(field)
                    );
                };
                ensure!(
                    bracket.kind() == "bracketed_argument_list",
                    "{}: error CSXX1003: expected fixed buffer length '[N]'",
                    self.loc(*bracket)
                );
                let bracket_parts = parts(*bracket);
                let [open, arg, close] = bracket_parts.as_slice() else {
                    return Err(self.unsupported(*bracket));
                };
                ensure!(
                    open.kind() == "[" && close.kind() == "]",
                    "{}: error CSXX1003: expected fixed buffer length '[N]'",
                    self.loc(*bracket)
                );
                let len_node = self.only_child(*arg)?;
                let raw_len = self.text(len_node).trim().replace('_', "");
                let parsed_len = raw_len.parse::<i64>().unwrap_or(-1);
                ensure!(
                    parsed_len > 0 && parsed_len <= i64::from(u32::MAX / 2),
                    "{}: error CSXX2038: fixed size buffer length must be greater than zero",
                    self.loc(len_node)
                );
                fields.push(ClassField {
                    loc: self.loc(*id),
                    name: self.ident(*id)?,
                    ty: ty.clone(),
                    access: flags.access,
                    property: false,
                    required: false,
                    is_static: false,
                    is_const: false,
                    const_value: None,
                    field_offset,
                    linker_section: None,
                    storage: StaticStorage::Global,
                    fixed_buffer: Some((ty.clone(), parsed_len as u32)),
                    setter: flags.setter(),
                });
                continue;
            }
            let (id, name, const_value) = match parts(field).as_slice() {
                [id] => {
                    ensure!(
                        !flags.is_const,
                        "{}: error CSXX1003: a const field requires an initializer",
                        self.loc(*id)
                    );
                    (*id, self.ident(*id)?, None)
                }
                [id, eq, value] if eq.kind() == "=" => {
                    let name = self.ident(*id)?;
                    let expr = self.expr(*value)?;
                    if flags.is_const {
                        (*id, name, Some(expr))
                    } else {
                        if flags.is_static {
                            static_initializers.push((name.clone(), expr));
                        } else if let Some(values) = initializers.as_mut() {
                            values.push((name.clone(), expr));
                        } else {
                            return Err(self.unsupported(field));
                        }
                        (*id, name, None)
                    }
                }
                _ => return Err(self.unsupported(field)),
            };
            fields.push(ClassField {
                loc: self.loc(id),
                name,
                ty: ty.clone(),
                access: flags.access,
                property: false,
                required: flags.required,
                is_static: flags.is_static || flags.is_const,
                is_const: flags.is_const,
                const_value,
                field_offset,
                linker_section: linker_section.clone(),
                storage,
                fixed_buffer: None,
                setter: if flags.is_const {
                    Setter::Constructor
                } else {
                    flags.setter()
                },
            });
        }
        Ok(())
    }

    pub(super) fn property(
        &self,
        node: Node,
        initializers: Option<&mut Vec<(String, Expr)>>,
        static_initializers: &mut Vec<(String, Expr)>,
    ) -> Result<ClassField> {
        let children = parts(node);
        let (flags, decl) = self.modifiers(node, &children)?;
        ensure!(
            flags.dispatch == Dispatch::Normal,
            "{}: error CSXX1003: virtual auto-properties require explicit accessor bodies",
            self.loc(node)
        );
        let (ty, id, accessors, init_value) = match decl {
            [ty, id, accessors] => (*ty, *id, *accessors, None),
            [ty, id, accessors, eq, value, semi] if eq.kind() == "=" && semi.kind() == ";" => {
                (*ty, *id, *accessors, Some(*value))
            }
            _ => return Err(self.unsupported(node)),
        };
        ensure!(
            !(flags.is_static && flags.required),
            "{}: error CSXX1003: static properties cannot be required",
            self.loc(id)
        );
        if accessors.kind() != "accessor_list" {
            return Err(self.unsupported(node));
        }
        let mut get = false;
        let mut setter = None;
        for accessor in named(accessors) {
            match parts(accessor).as_slice() {
                [kw, end] if kw.kind() == "get" && end.kind() == ";" && !get => get = true,
                [kw, end]
                    if kw.kind() == "init"
                        && end.kind() == ";"
                        && setter.is_none()
                        && !flags.is_static =>
                {
                    setter = Some(Setter::Init);
                }
                [kw, end] if kw.kind() == "set" && end.kind() == ";" && setter.is_none() => {
                    setter = Some(flags.setter());
                }
                [access, kw, end]
                    if kw.kind() == "set" && end.kind() == ";" && setter.is_none() =>
                {
                    setter = Some(match (self.text(*access), flags.access) {
                        ("private", access) if access != Access::Private => Setter::Private,
                        ("internal", Access::Public) => Setter::Internal,
                        ("protected", Access::Public) if !flags.is_static => Setter::Protected,
                        _ => return Err(self.unsupported(accessor)),
                    });
                }
                _ => return Err(self.unsupported(accessor)),
            }
        }
        ensure!(
            get,
            "{}: error CSXX1003: an auto-property requires a getter",
            self.loc(id)
        );
        let name = self.ident(id)?;
        if let Some(val_node) = init_value {
            let expr = self.expr(val_node)?;
            if flags.is_static {
                static_initializers.push((name.clone(), expr));
            } else if let Some(values) = initializers {
                values.push((name.clone(), expr));
            } else {
                return Err(self.unsupported(node));
            }
        }
        Ok(ClassField {
            loc: self.loc(id),
            name,
            ty: self.ty(ty, false)?,
            access: flags.access,
            property: true,
            required: flags.required,
            is_static: flags.is_static,
            is_const: false,
            const_value: None,
            setter: setter.unwrap_or(Setter::Constructor),
            ..Default::default()
        })
    }

    fn string_arg(&self, node: Node) -> Result<String> {
        match self.expr(node)?.kind {
            ExprKind::String(s) => Ok(s),
            _ => bail!(
                "{}: error CSXX1002: expected a constant string literal in attribute",
                self.loc(node)
            ),
        }
    }

    fn named_attr_arg<'t>(&self, arg: Node<'t>) -> Result<Option<(String, Node<'t>)>> {
        match parts(arg).as_slice() {
            [ne, val] if ne.kind() == "name_equals" => match parts(*ne).as_slice() {
                [id, eq] if eq.kind() == "=" => Ok(Some((self.ident(*id)?, *val))),
                _ => Err(self.unsupported(*ne)),
            },
            [id, eq, val] if eq.kind() == "=" => Ok(Some((self.ident(*id)?, *val))),
            [_] => Ok(None),
            _ => Err(self.unsupported(arg)),
        }
    }

    fn ffi_attribute(&self, list: Node, using_interop: bool) -> Result<FfiAttr> {
        let attr = match parts(list).as_slice() {
            [_, attr, _] if attr.kind() == "attribute" => *attr,
            _ => return Err(self.unsupported(list)),
        };
        let items = parts(attr);
        let (name, args) = match items.as_slice() {
            [name] => (*name, None),
            [name, args] if args.kind() == "attribute_argument_list" => (*name, Some(*args)),
            _ => return Err(self.unsupported(attr)),
        };
        let is_import = match self.callee(name)?.as_str() {
            "System.Runtime.InteropServices.DllImport"
            | "System.Runtime.InteropServices.DllImportAttribute" => true,
            "DllImport" | "DllImportAttribute" if using_interop => true,
            "DllImport" | "DllImportAttribute" => bail!(
                "{}: error CSXX1003: DllImport requires 'using System.Runtime.InteropServices;'",
                self.loc(name)
            ),
            "System.Runtime.InteropServices.UnmanagedCallersOnly"
            | "System.Runtime.InteropServices.UnmanagedCallersOnlyAttribute" => false,
            "UnmanagedCallersOnly" | "UnmanagedCallersOnlyAttribute" if using_interop => false,
            "UnmanagedCallersOnly" | "UnmanagedCallersOnlyAttribute" => bail!(
                "{}: error CSXX1003: UnmanagedCallersOnly requires 'using System.Runtime.InteropServices;'",
                self.loc(name)
            ),
            _ => return Err(self.unsupported(attr)),
        };
        if is_import {
            let Some(args) = args else {
                return Err(self.unsupported(attr));
            };
            let arg_nodes: Vec<_> = named(args).collect();
            ensure!(
                !arg_nodes.is_empty(),
                "{}: error CSXX1002: DllImport expects a library name",
                self.loc(args)
            );
            ensure!(
                self.named_attr_arg(arg_nodes[0])?.is_none(),
                "{}: error CSXX1002: the first DllImport argument must be the library name",
                self.loc(arg_nodes[0])
            );
            let library = self.string_arg(self.only_child(arg_nodes[0])?)?;
            ensure!(
                !library.is_empty(),
                "{}: error CSXX1002: DllImport library name cannot be empty",
                self.loc(arg_nodes[0])
            );
            let mut entry_point = None;
            let mut set_last_error = false;
            let mut saw_set_last_error = false;
            let mut saw_exact_spelling = false;
            let mut saw_calling_conv = false;
            for &extra in &arg_nodes[1..] {
                let Some((key, val)) = self.named_attr_arg(extra)? else {
                    return Err(self.unsupported(extra));
                };
                match key.as_str() {
                    "EntryPoint" => {
                        ensure!(
                            entry_point.is_none(),
                            "{}: error CSXX1002: duplicate DllImport EntryPoint",
                            self.loc(extra)
                        );
                        let sym = self.string_arg(val)?;
                        ensure!(
                            !sym.is_empty(),
                            "{}: error CSXX1002: DllImport EntryPoint cannot be empty",
                            self.loc(extra)
                        );
                        entry_point = Some(sym);
                    }
                    "SetLastError" => {
                        ensure!(
                            !saw_set_last_error,
                            "{}: error CSXX1002: duplicate DllImport SetLastError",
                            self.loc(extra)
                        );
                        saw_set_last_error = true;
                        set_last_error = match self.text(val) {
                            "true" => true,
                            "false" => false,
                            _ => bail!(
                                "{}: error CSXX1002: DllImport SetLastError expects 'true' or 'false'",
                                self.loc(val)
                            ),
                        };
                    }
                    "ExactSpelling" => {
                        ensure!(
                            !saw_exact_spelling,
                            "{}: error CSXX1002: duplicate DllImport ExactSpelling",
                            self.loc(extra)
                        );
                        saw_exact_spelling = true;
                        ensure!(
                            matches!(self.text(val), "true" | "false"),
                            "{}: error CSXX1002: DllImport ExactSpelling expects 'true' or 'false'",
                            self.loc(val)
                        );
                    }
                    "CallingConvention" => {
                        ensure!(
                            !saw_calling_conv,
                            "{}: error CSXX1002: duplicate DllImport CallingConvention",
                            self.loc(extra)
                        );
                        saw_calling_conv = true;
                        let raw = self.text(val).trim();
                        ensure!(
                            matches!(
                                raw,
                                "CallingConvention.Winapi"
                                    | "CallingConvention.Cdecl"
                                    | "CallingConvention.StdCall"
                                    | "System.Runtime.InteropServices.CallingConvention.Winapi"
                                    | "System.Runtime.InteropServices.CallingConvention.Cdecl"
                                    | "System.Runtime.InteropServices.CallingConvention.StdCall"
                            ),
                            "{}: error CSXX1002: unsupported DllImport CallingConvention '{raw}'",
                            self.loc(val)
                        );
                    }
                    _ => bail!(
                        "{}: error CSXX1002: unsupported DllImport argument '{key}'",
                        self.loc(extra)
                    ),
                }
            }
            Ok(FfiAttr::Import {
                library,
                entry_point,
                set_last_error,
            })
        } else {
            let mut entry_point = None;
            if let Some(args) = args {
                let arg_nodes: Vec<_> = named(args).collect();
                ensure!(
                    arg_nodes.len() <= 1,
                    "{}: error CSXX1002: UnmanagedCallersOnly supports at most EntryPoint",
                    self.loc(args)
                );
                if let Some(&first) = arg_nodes.first() {
                    let Some((key, val)) = self.named_attr_arg(first)? else {
                        return Err(self.unsupported(first));
                    };
                    ensure!(
                        key == "EntryPoint",
                        "{}: error CSXX1002: unsupported UnmanagedCallersOnly argument '{key}'",
                        self.loc(first)
                    );
                    let sym = self.string_arg(val)?;
                    ensure!(
                        !sym.is_empty(),
                        "{}: error CSXX1002: UnmanagedCallersOnly EntryPoint cannot be empty",
                        self.loc(first)
                    );
                    entry_point = Some(sym);
                }
            }
            Ok(FfiAttr::Export { entry_point })
        }
    }

    pub(super) fn parameters(&self, list: Node) -> Result<Vec<(Loc, Type, String)>> {
        if list.kind() != "parameter_list" {
            return Err(self.unsupported(list));
        }
        let mut params = vec![];
        for p in named(list) {
            match parts(p).as_slice() {
                [ty, id] if p.kind() == "parameter" => params.push((
                    self.loc(*id),
                    self.ty_or_ptr(*ty, false)?,
                    self.local_name(*id)?,
                )),
                [modifier, ty, id]
                    if p.kind() == "parameter"
                        && modifier.kind() == "modifier"
                        && matches!(self.text(*modifier), "ref" | "out") =>
                {
                    let ty = Type::ByRef(
                        Box::new(self.ty(*ty, false)?),
                        self.text(*modifier) == "out",
                    );
                    params.push((self.loc(*id), ty, self.local_name(*id)?))
                }
                _ => return Err(self.unsupported(p)),
            }
        }
        Ok(params)
    }

    #[allow(clippy::type_complexity)]
    fn method_parameters_inner(
        &self,
        list: Node,
        attrs: ParameterAttrs,
        using_interop: bool,
    ) -> Result<(
        Vec<(Loc, Type, String)>,
        Vec<Option<Expr>>,
        Vec<bool>,
        Vec<bool>,
        bool,
        Vec<Option<ComMarshalAs>>,
        bool,
    )> {
        if !matches!(list.kind(), "parameter_list" | "bracketed_parameter_list") {
            return Err(self.unsupported(list));
        }
        let all_parts = parts(list);
        let tokens: Vec<Node> = all_parts
            .into_iter()
            .filter(|n| !matches!(n.kind(), "(" | ")" | "[" | "]" | ","))
            .collect();
        let (nodes, trailing_params) = match tokens.as_slice() {
            [head @ .., kw, ty_node, id_node]
                if kw.kind() == "params"
                    || (kw.kind() == "modifier" && self.text(*kw) == "params") =>
            {
                (head, Some((*kw, *ty_node, *id_node)))
            }
            all => (all, None),
        };
        let total_count = nodes.len() + usize::from(trailing_params.is_some());
        let mut params = Vec::with_capacity(total_count);
        let mut defaults = Vec::with_capacity(total_count);
        let mut in_flags = Vec::with_capacity(total_count);
        let mut scoped_flags = Vec::with_capacity(total_count);
        let mut marshals = Vec::with_capacity(total_count);
        let mut extension = false;
        let mut is_params = false;
        let mut saw_default = false;
        for (index, p) in nodes.iter().copied().enumerate() {
            if p.kind() != "parameter" {
                if p.kind() == "params" || (p.kind() == "modifier" && self.text(p) == "params") {
                    bail!(
                        "{}: error CSXX1003: a params parameter must be the last parameter and cannot have a default value",
                        self.loc(p)
                    );
                }
                return Err(self.unsupported(p));
            }
            let children = parts(p);
            let attr_count = children.partition_point(|n| n.kind() == "attribute_list");
            let (param_attrs, after_attrs) = children.split_at(attr_count);
            let mut param_marshal: Option<ComMarshalAs> = None;
            if !param_attrs.is_empty() {
                if attrs == ParameterAttrs::Reject {
                    return Err(self.unsupported(param_attrs[0]));
                }
                for &alist in param_attrs {
                    for attr in named(alist) {
                        if attr.kind() != "attribute" {
                            return Err(self.unsupported(attr));
                        }
                        let aparts = parts(attr);
                        let (aname, aargs) = match aparts.as_slice() {
                            [n] => (*n, None),
                            [n, a] if a.kind() == "attribute_argument_list" => (*n, Some(*a)),
                            _ => return Err(self.unsupported(attr)),
                        };
                        let raw = self.callee(aname)?;
                        let short = self.parse_interop_attr_name(aname, &raw, using_interop)?;
                        match short {
                            "In" | "Out" if attrs == ParameterAttrs::Com => {
                                ensure!(
                                    aargs.is_none_or(|a| named(a).next().is_none()),
                                    "{}: error CSXX1002: [{short}] takes no arguments",
                                    self.loc(attr)
                                );
                            }
                            "MarshalAs" if param_marshal.is_none() => {
                                let Some(args) = aargs else {
                                    return Err(self.unsupported(attr));
                                };
                                let an: Vec<_> = named(args).collect();
                                ensure!(
                                    an.len() == 1 && self.named_attr_arg(an[0])?.is_none(),
                                    "{}: error CSXX1002: MarshalAs expects one UnmanagedType argument",
                                    self.loc(attr)
                                );
                                let arg = self.only_child(an[0])?;
                                if attrs == ParameterAttrs::Managed && !using_interop {
                                    ensure!(
                                        self.callee(arg)?.starts_with(
                                            "System.Runtime.InteropServices.UnmanagedType."
                                        ),
                                        "{}: error CSXX1003: UnmanagedType requires 'using System.Runtime.InteropServices;'",
                                        self.loc(arg)
                                    );
                                }
                                param_marshal = Some(self.parse_unmanaged_type_arg(arg)?);
                            }
                            _ => return Err(self.unsupported(attr)),
                        }
                    }
                }
            }
            let mut is_scoped = false;
            let after_scoped = match after_attrs {
                [sc, rest @ ..]
                    if (sc.kind() == "modifier" || sc.kind() == "scoped")
                        && self.text(*sc) == "scoped" =>
                {
                    is_scoped = true;
                    rest
                }
                other => other,
            };
            // Both orders are legal. Keep extension lookup orthogonal to
            // the existing ref/in ABI, including when called as E.M(ref x).
            let (receiver, mod_word, rest) = match after_scoped {
                [a, b, rest @ ..]
                    if self.text(*a) == "this"
                        && matches!(self.text(*b), "ref" | "in" | "out" | "params") =>
                {
                    (true, Some(self.text(*b)), rest)
                }
                [a, b, rest @ ..]
                    if self.text(*b) == "this" && matches!(self.text(*a), "ref" | "in") =>
                {
                    (true, Some(self.text(*a)), rest)
                }
                [a, rest @ ..] if self.text(*a) == "this" => (true, None, rest),
                [modifier, rest @ ..]
                    if modifier.kind() == "modifier"
                        || matches!(modifier.kind(), "params" | "in" | "ref" | "out") =>
                {
                    (false, Some(self.text(*modifier)), rest)
                }
                other => (false, None, other),
            };
            let (mut ty_node, id_node, def_node) = match rest {
                [ty, id] => (*ty, *id, None),
                [ty, id, eq, value] if eq.kind() == "=" => (*ty, *id, Some(*value)),
                _ => return Err(self.unsupported(p)),
            };
            if ty_node.kind() == "scoped_type" {
                is_scoped = true;
                ty_node = named(ty_node)
                    .last()
                    .ok_or_else(|| self.unsupported(ty_node))?;
            }
            if receiver {
                ensure!(
                    index == 0
                        && attrs != ParameterAttrs::Com
                        && !is_scoped
                        && def_node.is_none()
                        && matches!(mod_word, None | Some("ref" | "in")),
                    "{}: error CSXX1003: 'this' must mark the first required value, ref or in parameter of an extension method",
                    self.loc(p)
                );
                extension = true;
            }
            let mut is_in = false;
            let ty = match mod_word {
                None => self.ty_or_ptr(ty_node, false)?,
                Some("ref" | "out") => {
                    ensure!(
                        def_node.is_none(),
                        "{}: error CSXX1003: ref and out parameters cannot have default values",
                        self.loc(p)
                    );
                    Type::ByRef(
                        Box::new(self.ty_or_ptr(ty_node, false)?),
                        mod_word == Some("out"),
                    )
                }
                Some("in") => {
                    is_in = true;
                    Type::ByRef(Box::new(self.ty_or_ptr(ty_node, false)?), false)
                }
                Some("params") => {
                    ensure!(
                        attrs != ParameterAttrs::Com,
                        "{}: error CSXX2032: params arrays are not supported on [ComImport] methods",
                        self.loc(p)
                    );
                    ensure!(
                        trailing_params.is_none() && index + 1 == nodes.len(),
                        "{}: error CSXX1003: a params parameter must be the last parameter",
                        self.loc(p)
                    );
                    ensure!(
                        def_node.is_none(),
                        "{}: error CSXX1003: a params parameter cannot have a default value",
                        self.loc(p)
                    );
                    let parsed_ty = self.ty(ty_node, false)?;
                    ensure!(
                        matches!(parsed_ty, Type::Array(_)),
                        "{}: error CSXX1003: a params parameter must be a single-dimensional array",
                        self.loc(ty_node)
                    );
                    is_params = true;
                    parsed_ty
                }
                _ => return Err(self.unsupported(p)),
            };
            if mod_word != Some("params") {
                if def_node.is_some() {
                    saw_default = true;
                } else if saw_default {
                    bail!(
                        "{}: error CSXX1003: optional parameters must appear after all required parameters",
                        self.loc(p)
                    );
                }
            }
            let def_expr = def_node.map(|n| self.expr(n)).transpose()?;
            params.push((self.loc(id_node), ty, self.local_name(id_node)?));
            defaults.push(def_expr);
            in_flags.push(is_in);
            scoped_flags.push(is_scoped);
            marshals.push(param_marshal);
        }
        if let Some((kw, ty_node, id_node)) = trailing_params {
            ensure!(
                attrs != ParameterAttrs::Com,
                "{}: error CSXX2032: params arrays are not supported on [ComImport] methods",
                self.loc(kw)
            );
            let parsed_ty = self.ty(ty_node, false)?;
            ensure!(
                matches!(parsed_ty, Type::Array(_)),
                "{}: error CSXX1003: a params parameter must be a single-dimensional array",
                self.loc(ty_node)
            );
            is_params = true;
            params.push((self.loc(id_node), parsed_ty, self.local_name(id_node)?));
            defaults.push(None);
            in_flags.push(false);
            scoped_flags.push(false);
            marshals.push(None);
        }
        if defaults.iter().all(Option::is_none) {
            defaults.clear();
        }
        if in_flags.iter().all(|&b| !b) {
            in_flags.clear();
        }
        if scoped_flags.iter().all(|&b| !b) {
            scoped_flags.clear();
        }
        if marshals.iter().all(Option::is_none) {
            marshals.clear();
        }
        Ok((
            params,
            defaults,
            in_flags,
            scoped_flags,
            is_params,
            marshals,
            extension,
        ))
    }

    #[allow(clippy::type_complexity)]
    fn method_parameters(
        &self,
        list: Node,
    ) -> Result<(
        Vec<(Loc, Type, String)>,
        Vec<Option<Expr>>,
        Vec<bool>,
        Vec<bool>,
        bool,
    )> {
        let (p, d, i, sc, ip, _, extension) =
            self.method_parameters_inner(list, ParameterAttrs::Reject, false)?;
        ensure!(
            !extension,
            "{}: error CSXX1003: 'this' parameter requires an extension method",
            self.loc(list)
        );
        Ok((p, d, i, sc, ip))
    }

    fn interface_property(&self, node: Node, methods: &mut Vec<Method>) -> Result<()> {
        let children = parts(node);
        let mut seen_public = false;
        let mut seen_static = false;
        let mut dispatch = Dispatch::Normal;
        let mut decl = children.as_slice();
        while let [m, rest @ ..] = decl
            && m.kind() == "modifier"
        {
            match self.text(*m) {
                "public" if !seen_public => {
                    seen_public = true;
                    decl = rest;
                }
                "static" if !seen_static => {
                    seen_static = true;
                    decl = rest;
                }
                "abstract" if dispatch == Dispatch::Normal => {
                    dispatch = Dispatch::Abstract;
                    decl = rest;
                }
                "virtual" if dispatch == Dispatch::Normal => {
                    dispatch = Dispatch::Virtual;
                    decl = rest;
                }
                _ => return Err(self.unsupported(*m)),
            }
        }
        ensure!(
            !seen_static || matches!(dispatch, Dispatch::Abstract | Dispatch::Virtual),
            "{}: error CSXX1003: static interface properties must be declared 'static abstract' or 'static virtual'",
            self.loc(node)
        );
        ensure!(
            seen_static || dispatch != Dispatch::Virtual,
            "{}: error CSXX1003: default virtual instance properties are not supported on interfaces",
            self.loc(node)
        );
        let [ty, id, body @ ..] = decl else {
            return Err(self.unsupported(node));
        };
        let prop_loc = self.loc(*id);
        let first = methods.len();
        let (prop_name, body, index) = if node.kind() == "indexer_declaration" {
            let [list, rest @ ..] = body else {
                return Err(self.unsupported(node));
            };
            ("#index".to_owned(), rest, Some(*list))
        } else {
            (self.ident(*id)?, body, None)
        };
        let prop_ty = self.ty(*ty, false)?;
        let instance = !seen_static;
        let method_dispatch = if seen_static {
            dispatch
        } else {
            Dispatch::Normal
        };
        match body {
            [arrow, semi]
                if seen_static
                    && dispatch == Dispatch::Virtual
                    && arrow.kind() == "arrow_expression_clause"
                    && semi.kind() == ";" =>
            {
                let [_, value] = parts(*arrow)[..] else {
                    return Err(self.unsupported(*arrow));
                };
                methods.push(Method {
                    hides_base: false,
                    overload_priority: 0,
                    loc: prop_loc.clone(),
                    name: getter_name(&prop_name),
                    instance: false,
                    access: Access::Public,
                    dispatch: Dispatch::Virtual,
                    ret: prop_ty,
                    body: Stmt {
                        loc: self.loc(value),
                        kind: StmtKind::Return(Some(self.expr(value)?)),
                    },
                    ..Default::default()
                });
            }
            [list] if list.kind() == "accessor_list" => {
                let mut saw_get = false;
                let mut saw_set = false;
                for accessor in named(*list) {
                    let acc_parts = parts(accessor);
                    let [kw, acc_body @ ..] = acc_parts.as_slice() else {
                        return Err(self.unsupported(accessor));
                    };
                    match kw.kind() {
                        "get" if !saw_get => {
                            saw_get = true;
                            let stmt =
                                match (seen_static && dispatch == Dispatch::Virtual, acc_body) {
                                    (false, [semi]) if semi.kind() == ";" => Stmt {
                                        loc: self.loc(*semi),
                                        kind: StmtKind::Empty,
                                    },
                                    (true, [block]) if block.kind() == "block" => {
                                        self.stmt(*block)?
                                    }
                                    (true, [arrow, semi])
                                        if arrow.kind() == "arrow_expression_clause"
                                            && semi.kind() == ";" =>
                                    {
                                        let [_, value] = parts(*arrow)[..] else {
                                            return Err(self.unsupported(*arrow));
                                        };
                                        Stmt {
                                            loc: self.loc(value),
                                            kind: StmtKind::Return(Some(self.expr(value)?)),
                                        }
                                    }
                                    _ => return Err(self.unsupported(accessor)),
                                };
                            methods.push(Method {
                                hides_base: false,
                                overload_priority: 0,
                                loc: prop_loc.clone(),
                                name: getter_name(&prop_name),
                                instance,
                                access: Access::Public,
                                dispatch: method_dispatch,
                                ret: prop_ty.clone(),
                                body: stmt,
                                ..Default::default()
                            });
                        }
                        "set" if !saw_set => {
                            saw_set = true;
                            let stmt =
                                match (seen_static && dispatch == Dispatch::Virtual, acc_body) {
                                    (false, [semi]) if semi.kind() == ";" => Stmt {
                                        loc: self.loc(*semi),
                                        kind: StmtKind::Empty,
                                    },
                                    (true, [block]) if block.kind() == "block" => {
                                        self.stmt(*block)?
                                    }
                                    (true, [arrow, semi])
                                        if arrow.kind() == "arrow_expression_clause"
                                            && semi.kind() == ";" =>
                                    {
                                        let [_, value] = parts(*arrow)[..] else {
                                            return Err(self.unsupported(*arrow));
                                        };
                                        Stmt {
                                            loc: self.loc(value),
                                            kind: StmtKind::Expr(self.statement_expr(value)?),
                                        }
                                    }
                                    _ => return Err(self.unsupported(accessor)),
                                };
                            methods.push(Method {
                                hides_base: false,
                                overload_priority: 0,
                                loc: self.loc(*kw),
                                name: crate::ast::setter_name(&prop_name),
                                instance,
                                access: Access::Public,
                                dispatch: method_dispatch,
                                ret: Type::Void,
                                params: vec![(self.loc(*kw), prop_ty.clone(), "value".into())],
                                body: stmt,
                                ..Default::default()
                            });
                        }
                        _ => return Err(self.unsupported(accessor)),
                    }
                }
                ensure!(
                    saw_get,
                    "{}: error CSXX1002: an interface property requires a getter",
                    prop_loc
                );
            }
            _ => return Err(self.unsupported(node)),
        }
        if let Some(list) = index {
            self.indexer_signature(
                list,
                &prop_loc,
                seen_static,
                Access::Public,
                &mut methods[first..],
            )?;
        }
        Ok(())
    }

    fn priority_attribute(
        &self,
        attr: Node,
        services: bool,
        priority: &mut Option<i32>,
    ) -> Result<bool> {
        if attr.kind() != "attribute" {
            return Ok(false);
        }
        let children = parts(attr);
        let Some(&name) = children.first() else {
            return Ok(false);
        };
        let raw = self.callee(name)?;
        let simple = raw.strip_suffix("Attribute").unwrap_or(&raw);
        if simple != "System.Runtime.CompilerServices.OverloadResolutionPriority" {
            if simple != "OverloadResolutionPriority" {
                return Ok(false);
            }
            ensure!(
                services,
                "{}: error CSXX1003: OverloadResolutionPriority requires 'using System.Runtime.CompilerServices;'",
                self.loc(attr)
            );
        }
        ensure!(
            priority.is_none(),
            "{}: error CSXX1003: duplicate OverloadResolutionPriority",
            self.loc(attr)
        );
        let args: Vec<_> = children
            .get(1)
            .into_iter()
            .flat_map(|&n| named(n))
            .collect();
        ensure!(
            args.len() == 1 && self.named_attr_arg(args[0])?.is_none(),
            "{}: error CSXX1003: OverloadResolutionPriority requires one constant int",
            self.loc(attr)
        );
        let arg = self.expr(self.only_child(args[0])?)?;
        if let Some(value) = crate::sema::enums::constant_operand(&arg)
            && matches!(
                value.ty,
                Type::Int | Type::Byte | Type::SByte | Type::Short | Type::UShort | Type::Char
            )
            && let crate::hir::ExprKind::Const(n) = value.kind
            && let Ok(num) = i32::try_from(n)
        {
            *priority = Some(num);
            return Ok(true);
        }
        bail!(
            "{}: error CSXX1003: OverloadResolutionPriority requires a constant int",
            self.loc(attr)
        )
    }

    fn interface_method(
        &self,
        node: Node,
        in_com_interface: bool,
        using_interop: bool,
        services: bool,
    ) -> Result<Method> {
        let children = parts(node);
        let type_params = node
            .child_by_field_name("type_parameters")
            .map(|list| self.type_params(list))
            .transpose()?
            .unwrap_or_default();
        if in_com_interface {
            ensure!(
                type_params.is_empty(),
                "{}: error CSXX2032: generic methods are not supported on [ComImport] interfaces",
                self.loc(node)
            );
        }
        let children: Vec<_> = children
            .into_iter()
            .filter(|n| {
                !matches!(
                    n.kind(),
                    "type_parameter_list" | "type_parameter_constraints_clause"
                )
            })
            .collect();
        let attr_count = children.partition_point(|n| n.kind() == "attribute_list");
        let (attr_lists, after_attrs) = children.split_at(attr_count);
        let mut preserve_sig = false;
        let mut ret_marshal: Option<ComMarshalAs> = None;
        let mut priority = None;
        if !attr_lists.is_empty() {
            for &alist in attr_lists {
                let mut is_return_target = false;
                for item in named(alist) {
                    if item.kind() == "attribute_target_specifier" {
                        ensure!(
                            self.text(item).trim_end_matches(':').trim() == "return",
                            "{}: error CSXX1002: only 'return:' attribute target is supported here",
                            self.loc(item)
                        );
                        is_return_target = true;
                        continue;
                    }
                    if item.kind() != "attribute" {
                        return Err(self.unsupported(item));
                    }
                    let aparts = parts(item);
                    let (aname, aargs) = match aparts.as_slice() {
                        [n] => (*n, None),
                        [n, a] if a.kind() == "attribute_argument_list" => (*n, Some(*a)),
                        _ => return Err(self.unsupported(item)),
                    };
                    if !is_return_target
                        && self.priority_attribute(item, services, &mut priority)?
                    {
                        continue;
                    }
                    if !in_com_interface {
                        return Err(self.unsupported(item));
                    }
                    let raw = self.callee(aname)?;
                    let short = self.parse_interop_attr_name(aname, &raw, using_interop)?;
                    match (is_return_target, short) {
                        (false, "PreserveSig") if !preserve_sig => {
                            ensure!(
                                aargs.is_none_or(|a| named(a).next().is_none()),
                                "{}: error CSXX1002: PreserveSig takes no arguments",
                                self.loc(item)
                            );
                            preserve_sig = true;
                        }
                        (true, "MarshalAs") if ret_marshal.is_none() => {
                            let Some(args) = aargs else {
                                return Err(self.unsupported(item));
                            };
                            let an: Vec<_> = named(args).collect();
                            ensure!(
                                an.len() == 1 && self.named_attr_arg(an[0])?.is_none(),
                                "{}: error CSXX1002: MarshalAs expects one UnmanagedType argument",
                                self.loc(item)
                            );
                            ret_marshal =
                                Some(self.parse_unmanaged_type_arg(self.only_child(an[0])?)?);
                        }
                        _ => return Err(self.unsupported(item)),
                    }
                }
            }
        }
        let mut seen_public = false;
        let mut seen_static = false;
        let mut dispatch = Dispatch::Normal;
        let mut is_unsafe = false;
        let mut decl = after_attrs;
        while let [m, rest @ ..] = decl
            && m.kind() == "modifier"
        {
            match self.text(*m) {
                "public" if !seen_public => {
                    seen_public = true;
                    decl = rest;
                }
                "static" if !in_com_interface && !seen_static => {
                    seen_static = true;
                    decl = rest;
                }
                "abstract" if !in_com_interface && dispatch == Dispatch::Normal => {
                    dispatch = Dispatch::Abstract;
                    decl = rest;
                }
                "virtual" if !in_com_interface && dispatch == Dispatch::Normal => {
                    dispatch = Dispatch::Virtual;
                    decl = rest;
                }
                "unsafe" if in_com_interface && !is_unsafe => {
                    is_unsafe = true;
                    decl = rest;
                }
                _ => break,
            }
        }
        ensure!(
            !seen_static || matches!(dispatch, Dispatch::Abstract | Dispatch::Virtual),
            "{}: error CSXX1003: static interface methods must be declared 'static abstract' or 'static virtual'",
            self.loc(node)
        );
        ensure!(
            seen_static || dispatch != Dispatch::Virtual,
            "{}: error CSXX1003: default virtual instance methods are not supported on interfaces",
            self.loc(node)
        );
        let [ty, id, list, tail @ ..] = decl else {
            return Err(self.unsupported(node));
        };
        let attrs = if in_com_interface {
            ParameterAttrs::Com
        } else {
            ParameterAttrs::Managed
        };
        let (params, param_defaults, param_in, param_scoped, is_params, param_marshals, extension) =
            self.method_parameters_inner(*list, attrs, using_interop)?;
        ensure!(
            !extension,
            "{}: error CSXX1003: interfaces cannot declare extension methods",
            self.loc(*list)
        );
        let ret = if in_com_interface {
            self.ty_or_ptr(*ty, true)?
        } else {
            self.ty(*ty, true)?
        };
        let body = match (seen_static && dispatch == Dispatch::Virtual, tail) {
            (false, [semi]) if semi.kind() == ";" => Stmt {
                loc: self.loc(*semi),
                kind: StmtKind::Empty,
            },
            (true, [block]) if block.kind() == "block" => self.stmt(*block)?,
            (true, [arrow, semi])
                if arrow.kind() == "arrow_expression_clause" && semi.kind() == ";" =>
            {
                let [_, value] = parts(*arrow)[..] else {
                    return Err(self.unsupported(*arrow));
                };
                let kind = if value.kind() == "throw_expression" {
                    self.throw_stmt(value)?
                } else if ret == Type::Void {
                    StmtKind::Expr(self.statement_expr(value)?)
                } else {
                    StmtKind::Return(Some(self.expr(value)?))
                };
                Stmt {
                    loc: self.loc(value),
                    kind,
                }
            }
            _ => return Err(self.unsupported(node)),
        };
        let ffi = in_com_interface.then_some(FfiAttr::ComMethod(ComMethodAttr {
            preserve_sig,
            ret_marshal,
            param_marshals,
        }));
        Ok(Method {
            hides_base: false,
            overload_priority: priority.unwrap_or(0),
            contracts: vec![],
            is_async: false,
            dispatch: if seen_static {
                dispatch
            } else {
                Dispatch::Normal
            },
            base_args: None,
            this_init: false,
            loc: self.loc(*id),
            name: self.ident(*id)?,
            rules: self.parameter_rules(node, &type_params)?,
            type_params,
            instance: !seen_static,
            external: false,
            ffi,
            access: Access::Public,
            ret,
            params,
            param_defaults,
            param_in,
            param_scoped,
            is_params,
            body,
            ..Default::default()
        })
    }

    pub(super) fn method(
        &self,
        node: Node,
        class: &str,
        using_interop: bool,
        services: bool,
        record: bool,
        in_struct: bool,
    ) -> Result<Method> {
        let constructor = node.kind() == "constructor_declaration";
        let conversion = node.kind() == "conversion_operator_declaration";
        let operator = conversion || node.kind() == "operator_declaration";
        let children = parts(node);
        let count = children.partition_point(|n| n.kind() == "attribute_list");
        let (attributes, declaration) = children.split_at(count);
        let mut contracts = vec![];
        let mut ffi = None;
        let mut linker_section: Option<String> = None;
        let mut is_panic_handler = false;
        let mut is_fuzz_target = false;
        let mut visit_fields = None;
        let mut priority = None;
        for &list in attributes {
            if self.has_contract(list) {
                self.contracts(list, &mut contracts)?;
                continue;
            }
            let attr_items: Vec<_> = named(list).collect();
            if !constructor
                && attr_items.len() == 1
                && let Ok(parsed_ffi) = self.ffi_attribute(list, using_interop)
            {
                ensure!(
                    ffi.is_none(),
                    "{}: error CSXX1002: duplicate FFI attribute on method",
                    self.loc(list)
                );
                ffi = Some(parsed_ffi);
                continue;
            }
            for item in attr_items {
                if self.priority_attribute(item, services, &mut priority)? {
                    continue;
                }
                if constructor {
                    return Err(self.unsupported(item));
                }
                if item.kind() != "attribute" {
                    return Err(self.unsupported(item));
                }
                let aparts = parts(item);
                let (name_node, args_node) = match aparts.as_slice() {
                    [n] => (*n, None),
                    [n, a] if a.kind() == "attribute_argument_list" => (*n, Some(*a)),
                    _ => return Err(self.unsupported(item)),
                };
                let raw_name = self.callee(name_node)?;
                if matches!(
                    raw_name.as_str(),
                    "CSharpX.VisitFields" | "CSharpX.VisitFieldsAttribute"
                ) {
                    let args = args_node
                        .map(|a| named(a).collect::<Vec<_>>())
                        .unwrap_or_default();
                    ensure!(
                        visit_fields.is_none()
                            && args.len() == 1
                            && self.named_attr_arg(args[0])?.is_none(),
                        "{}: error CSXX1003: [CSharpX.VisitFields] expects one callback name",
                        self.loc(item)
                    );
                    let callback = self.string_arg(self.only_child(args[0])?)?;
                    ensure!(
                        !callback.is_empty() && !callback.contains(['#', '.', '\0']),
                        "{}: error CSXX1003: invalid field callback name",
                        self.loc(item)
                    );
                    visit_fields = Some(callback);
                    continue;
                }
                if matches!(
                    raw_name.as_str(),
                    "FuzzTarget"
                        | "FuzzTargetAttribute"
                        | "System.FuzzTarget"
                        | "System.FuzzTargetAttribute"
                ) && !is_fuzz_target
                {
                    ensure!(
                        args_node.is_none_or(|a| named(a).next().is_none()),
                        "{}: error CSXX1002: [FuzzTarget] takes no arguments",
                        self.loc(item)
                    );
                    is_fuzz_target = true;
                    continue;
                }
                let short = self.parse_interop_attr_name(name_node, &raw_name, using_interop)?;
                match short {
                    "LinkerSection" if linker_section.is_none() => {
                        let Some(args) = args_node else {
                            return Err(self.unsupported(item));
                        };
                        let arg_nodes: Vec<_> = named(args).collect();
                        ensure!(
                            arg_nodes.len() == 1 && self.named_attr_arg(arg_nodes[0])?.is_none(),
                            "{}: error CSXX1002: [LinkerSection] expects one section name string literal",
                            self.loc(item)
                        );
                        let sec = self.string_arg(self.only_child(arg_nodes[0])?)?;
                        ensure!(
                            !sec.is_empty() && !sec.contains(['\0', '"', '\n', '\r']),
                            "{}: error CSXX1002: invalid [LinkerSection] section name '{sec}'",
                            self.loc(arg_nodes[0])
                        );
                        linker_section = Some(sec);
                    }
                    "PanicHandler" if !is_panic_handler => {
                        ensure!(
                            args_node.is_none_or(|a| named(a).next().is_none()),
                            "{}: error CSXX1002: [PanicHandler] takes no arguments",
                            self.loc(item)
                        );
                        is_panic_handler = true;
                    }
                    _ => return Err(self.unsupported(item)),
                }
            }
        }
        let (flags, decl) = self.modifiers(node, declaration)?;
        if priority.is_some() {
            ensure!(
                !class.is_empty()
                    && !conversion
                    && !(constructor && flags.is_static)
                    && !matches!(
                        flags.dispatch,
                        Dispatch::Override | Dispatch::SealedOverride
                    ),
                "{}: error CSXX1003: OverloadResolutionPriority cannot be applied to this member",
                self.loc(node)
            );
        }
        if linker_section.is_some() {
            ensure!(
                flags.is_static && !flags.external && flags.dispatch == Dispatch::Normal,
                "{}: error CSXX1003: [LinkerSection] requires a non-extern static method with a body",
                self.loc(node)
            );
        }
        if is_panic_handler {
            ensure!(
                flags.is_static
                    && !flags.external
                    && !flags.is_async
                    && flags.dispatch == Dispatch::Normal,
                "{}: error CSXX1003: [PanicHandler] requires a synchronous static method with a body",
                self.loc(node)
            );
        }
        if is_fuzz_target {
            ensure!(
                flags.is_static
                    && !flags.external
                    && !flags.is_async
                    && flags.dispatch == Dispatch::Normal,
                "{}: error CSXX1003: [FuzzTarget] requires a synchronous static method with a body",
                self.loc(node)
            );
        }
        if visit_fields.is_some() {
            ensure!(
                !flags.is_static
                    && !flags.external
                    && !flags.is_async
                    && !in_struct
                    && !flags.is_partial
                    && flags.dispatch == Dispatch::Virtual
                    && flags.access != Access::Private,
                "{}: error CSXX1003: [CSharpX.VisitFields] requires an accessible virtual instance method",
                self.loc(node)
            );
        }
        let external = flags.external;
        let is_import = matches!(ffi, Some(FfiAttr::Import { .. }));
        let is_export = matches!(ffi, Some(FfiAttr::Export { .. }));
        ensure!(
            !flags.is_async || (!external && !is_export && flags.dispatch == Dispatch::Normal),
            "{}: error CSXX2024: async requires a non-virtual method with a body",
            self.loc(node)
        );
        if external != is_import || (external && !flags.is_static) {
            bail!(
                "{}: error CSXX1003: use [DllImport(...)] together with static extern",
                self.loc(node)
            );
        }
        if is_export && (!flags.is_static || flags.dispatch != Dispatch::Normal) {
            bail!(
                "{}: error CSXX1003: [UnmanagedCallersOnly] requires a non-virtual static method with a body",
                self.loc(node)
            );
        }
        let (ret, id, tail) = match (constructor, decl) {
            (false, [id, keyword, ty, tail @ ..]) if conversion && keyword.kind() == "operator" => {
                ensure!(
                    attributes.is_empty()
                        && flags.is_static
                        && flags.access == Access::Public
                        && matches!(id.kind(), "implicit" | "explicit")
                        && ty.kind() != "checked",
                    "{}: error CSXX1003: conversion operators must be public static and unchecked",
                    self.loc(node)
                );
                (self.ty_or_ptr(*ty, false)?, id, tail)
            }
            (false, [ty, keyword, id, tail @ ..]) if operator && keyword.kind() == "operator" => {
                ensure!(
                    (attributes.is_empty()
                        || priority.is_some()
                            && attributes.len() == 1
                            && named(attributes[0]).count() == 1)
                        && flags.is_static
                        && flags.access == Access::Public,
                    "{}: error CSXX1003: operators must be public static without attributes",
                    self.loc(node)
                );
                (self.ty_or_ptr(*ty, true)?, id, tail)
            }
            _ if operator => return Err(self.unsupported(node)),
            (true, [id, tail @ ..]) => (Type::Void, id, tail),
            (false, [ty, id, tail @ ..]) => (self.ty_or_ptr(*ty, true)?, id, tail),
            _ => return Err(self.unsupported(node)),
        };
        let (type_params, tail) = match tail {
            [list, rest @ ..]
                if !constructor
                    && !external
                    && !is_export
                    && list.kind() == "type_parameter_list" =>
            {
                (self.type_params(*list)?, rest)
            }
            _ => (vec![], tail),
        };
        let [list, rest @ ..] = tail else {
            return Err(self.unsupported(node));
        };
        // A MarshalAs annotation on a managed call is metadata. Validate
        // its spelling, but do not change the normal bool ABI or argument
        // binding. Imports and exports need their own marshalling support.
        let attrs = if external || is_export {
            ParameterAttrs::Reject
        } else {
            ParameterAttrs::Managed
        };
        let (params, param_defaults, param_in, param_scoped, is_params, _, extension) =
            self.method_parameters_inner(*list, attrs, using_interop)?;
        ensure!(
            !extension
                || (flags.is_static
                    && !class.is_empty()
                    && !record
                    && !in_struct
                    && !constructor
                    && !operator),
            "{}: error CSXX1003: extension methods require a static method in a top-level non-generic static class",
            self.loc(*list)
        );
        let mut name = if operator {
            ensure!(
                ret != Type::Void
                    && type_params.is_empty()
                    && !is_params
                    && (conversion || param_defaults.iter().all(Option::is_none))
                    && params.iter().enumerate().all(|(i, (_, ty, _))| !matches!(
                        ty,
                        Type::ByRef(..)
                    ) || conversion
                        && param_in.get(i) == Some(&true)),
                "{}: error CSXX1003: operators require a return value and ordinary required value parameters",
                self.loc(*id)
            );
            let token = self.text(*id);
            let name = match (token, params.len()) {
                ("implicit", 1) if conversion => IMPLICIT_CONVERSION,
                ("explicit", 1) if conversion => EXPLICIT_CONVERSION,
                _ => user_operator(token, params.len()).ok_or_else(|| {
                    anyhow::anyhow!(
                        "{}: error CSXX1003: unsupported operator '{token}' with arity {}",
                        self.loc(*id),
                        params.len()
                    )
                })?,
            };
            name.to_owned()
        } else {
            self.ident(*id)?
        };
        if external {
            ensure!(
                !is_params,
                "{}: error CSXX1003: extern methods cannot declare params arrays",
                self.loc(*list)
            );
        }
        if constructor {
            ensure!(
                name == class,
                "{}: error CSXX1003: constructor name must match '{class}'",
                self.loc(*id)
            );
            if flags.is_static {
                ensure!(
                    !flags.explicit_access
                        && params.is_empty()
                        && contracts.is_empty()
                        && ffi.is_none(),
                    "{}: error CSXX1003: a static constructor must be parameterless and cannot declare access modifiers or contracts",
                    self.loc(*id)
                );
                name = "#cctor".into();
            } else {
                name = "<ctor>".into();
            }
        }
        let (base_args, this_init, rest) = match rest {
            [init, rest @ ..]
                if constructor && !flags.is_static && init.kind() == "constructor_initializer" =>
            {
                let [colon, base, args] = parts(*init)[..] else {
                    return Err(self.unsupported(*init));
                };
                if (record || in_struct) && base.kind() != "this" {
                    bail!(
                        "{}: error CSXX2020: a {} constructor must delegate with ': this(...)'",
                        self.loc(*init),
                        if record {
                            "positional record"
                        } else {
                            "struct"
                        }
                    );
                }
                if colon.kind() != ":"
                    || !matches!(base.kind(), "base" | "this")
                    || args.kind() != "argument_list"
                {
                    return Err(self.unsupported(*init));
                }
                (Some(self.arguments(args)?), base.kind() == "this", rest)
            }
            [init, ..]
                if constructor && flags.is_static && init.kind() == "constructor_initializer" =>
            {
                bail!(
                    "{}: error CSXX1003: a static constructor cannot have an explicit ': this' or ': base' initializer",
                    self.loc(*init)
                );
            }
            _ => (None, false, rest),
        };
        ensure!(
            !constructor || flags.is_static || !record || base_args.is_some(),
            "{}: error CSXX2020: a positional record constructor must delegate with ': this(...)'",
            self.loc(*id)
        );
        let rules = self.parameter_rules(node, &type_params)?;
        let rest = &rest[rest
            .iter()
            .take_while(|n| n.kind() == "type_parameter_constraints_clause")
            .count()..];
        let body = match (external, flags.dispatch == Dispatch::Abstract, rest) {
            (true, false, [semi]) if semi.kind() == ";" => {
                fn syntactically_unmanaged(ty: &Type) -> bool {
                    matches!(
                        ty,
                        Type::Bool
                            | Type::Char
                            | Type::SByte
                            | Type::Byte
                            | Type::Short
                            | Type::UShort
                            | Type::Int
                            | Type::UInt
                            | Type::Long
                            | Type::ULong
                            | Type::Float
                            | Type::Double
                            | Type::Struct(_)
                            | Type::Pointer(_)
                    )
                }
                let valid_param = |ty: &Type| match ty {
                    Type::ByRef(inner, _) => syntactically_unmanaged(inner),
                    other => syntactically_unmanaged(other),
                };
                if !name.is_ascii()
                    || !(ret == Type::Void || syntactically_unmanaged(&ret))
                    || !params.iter().all(|(_, ty, _)| valid_param(ty))
                {
                    bail!(
                        "{}: error CSXX1002: extern methods require ASCII names and unmanaged scalar, struct, pointer, ref or out types",
                        self.loc(node)
                    );
                }
                Stmt {
                    loc: self.loc(node),
                    kind: StmtKind::Empty,
                }
            }
            (false, true, [semi]) if semi.kind() == ";" => Stmt {
                loc: self.loc(*semi),
                kind: StmtKind::Empty,
            },
            (false, false, [semi])
                if semi.kind() == ";"
                    && flags.is_partial
                    && ret == Type::Void
                    && !flags.is_async =>
            {
                Stmt {
                    loc: self.loc(*semi),
                    kind: StmtKind::Empty,
                }
            }
            (false, false, [block]) if block.kind() == "block" => self.stmt(*block)?,
            (false, false, [arrow, semi])
                if arrow.kind() == "arrow_expression_clause" && semi.kind() == ";" =>
            {
                let [_, value] = parts(*arrow)[..] else {
                    return Err(self.unsupported(*arrow));
                };
                let kind = if value.kind() == "throw_expression" {
                    self.throw_stmt(value)?
                } else if ret == Type::Void || (flags.is_async && matches!(ret, Type::Struct(_))) {
                    StmtKind::Expr(self.statement_expr(value)?)
                } else {
                    StmtKind::Return(Some(self.expr(value)?))
                };
                Stmt {
                    loc: self.loc(value),
                    kind,
                }
            }
            _ => return Err(self.unsupported(node)),
        };
        let mut dispatch = flags.dispatch;
        if in_struct {
            let valid_override = dispatch == Dispatch::Override
                && !flags.is_static
                && type_params.is_empty()
                && params.is_empty()
                && ((name == "ToString" && ret == Type::String)
                    || (name == "GetHashCode" && ret == Type::Int));
            ensure!(
                dispatch == Dispatch::Normal || valid_override,
                "{}: error CSXX1003: structs only support 'override' on ToString() and GetHashCode()",
                self.loc(*id)
            );
            dispatch = Dispatch::Normal;
        }
        let body = if (flags.is_unsafe || self.in_unsafe_context(node))
            && !matches!(body.kind, StmtKind::Empty)
        {
            Stmt {
                loc: body.loc.clone(),
                kind: StmtKind::Unsafe(Box::new(body)),
            }
        } else {
            body
        };
        Ok(Method {
            hides_base: flags.hides_base,
            overload_priority: priority.unwrap_or(0),
            contracts,
            extension,
            is_async: flags.is_async,
            is_partial: flags.is_partial,
            dispatch,
            base_args,
            this_init,
            loc: self.loc(*id),
            name,
            instance: !flags.is_static,
            external,
            ffi,
            access: flags.access,
            type_params,
            rules,
            ret,
            params,
            param_defaults,
            param_in,
            param_scoped,
            is_params,
            linker_section,
            is_panic_handler,
            is_fuzz_target,
            visit_fields,
            body,
        })
    }

    pub(super) fn top_level_function(&self, node: Node, using_interop: bool) -> Result<Method> {
        let mut method = self.method(node, "", using_interop, false, false, false)?;
        method.instance = false;
        method.access = Access::Internal;
        Ok(method)
    }
}
#[cfg(test)]
mod tests {
    use crate::ast::{
        Access, Dispatch, ExprKind as E, File, Qualifier, Setter, StmtKind as S, Type,
    };
    use crate::parser::parse;
    use std::path::Path;

    fn read(source: &str) -> anyhow::Result<File> {
        parse(Path::new("Classes.csxx"), source)
    }

    #[test]
    fn managed_parameter_marshaling_validates_metadata_without_changing_the_abi() {
        let file = read(
            r#"using System.Runtime.InteropServices;
            public class Flags {
                public static bool Read([MarshalAs(UnmanagedType.U1)] bool value = false) => value;
                public static bool Read([MarshalAsAttribute(UnmanagedType.I1)] bool value, int n) => !value;
            }"#,
        )
        .unwrap();
        let method = &file.classes[0].methods[0];
        assert!(method.ffi.is_none() && !method.external);
        assert_eq!(method.params[0].1, Type::Bool);
        assert!(method.param_defaults[0].is_some());
        read(
            r#"interface IFlags { bool Read([System.Runtime.InteropServices.MarshalAs(
            System.Runtime.InteropServices.UnmanagedType.U1)] bool value); }"#,
        )
        .unwrap();
        for arg in [
            "[MarshalAs(UnmanagedType.Missing)]",
            "[MarshalAs(1)]",
            "[MarshalAs(UnmanagedType.U1,UnmanagedType.I1)]",
            "[MarshalAs(UnmanagedType.U1),MarshalAs(UnmanagedType.U1)]",
            "[Other]",
        ] {
            let src = format!(
                "using System.Runtime.InteropServices; class N {{
                static bool F({arg} bool value) => value; }}"
            );
            assert!(read(&src).is_err(), "{arg}");
        }
        for src in [
            "class N { static bool F([MarshalAs(UnmanagedType.U1)] bool v) => v; }",
            r#"using System.Runtime.InteropServices; class N {
                [DllImport("x")] static extern bool F([MarshalAs(UnmanagedType.U1)] bool v); }"#,
            r#"using System.Runtime.InteropServices; class N {
                [UnmanagedCallersOnly(EntryPoint="f")] static int F([MarshalAs(UnmanagedType.U1)] int v) => v; }"#,
        ] {
            assert!(read(src).is_err(), "{src}");
        }
    }

    #[test]
    fn interface_signatures_and_qualified_implementation_lists() {
        let file = read(
            "public interface ICounter { void Add(int n); public int Get(); }\n\
             class Counter<T> : ICounter, Demo.IOther {}\n\
             class Plain : ICounter {}",
        )
        .unwrap();
        let contract = &file.classes[0];
        assert!(contract.interface && !contract.static_class);
        assert!(contract.fields.is_empty() && contract.interfaces.is_empty());
        assert_eq!(contract.methods.len(), 2);
        for method in &contract.methods {
            assert!(method.instance && method.access == Access::Public && !method.external);
            assert!(matches!(method.body.kind, S::Empty));
        }
        assert_eq!(contract.methods[0].name, "Add");
        assert_eq!(contract.methods[0].ret, Type::Void);
        assert_eq!(contract.methods[0].params[0].1, Type::Int);
        assert_eq!(contract.methods[1].ret, Type::Int);
        let counter = &file.classes[1];
        assert!(!counter.interface);
        assert_eq!(counter.type_params, ["T"]);
        assert_eq!(
            counter
                .interfaces
                .iter()
                .map(|(loc, name)| (loc.line, loc.column, name.to_string()))
                .collect::<Vec<_>>(),
            [(2, 20, "ICounter".into()), (2, 30, "Demo.IOther".into())]
        );
        assert_eq!(file.classes[2].interfaces[0].1.to_string(), "ICounter");
    }

    #[test]
    fn generic_interfaces_retain_type_arguments_and_qualified_names() {
        let file = read(
            "interface IReader<T> { T Read(); }
                         class Box<T> : IReader<T>, Demo.IMap<string, T> {}",
        )
        .unwrap();
        assert_eq!(file.classes[0].type_params, ["T"]);
        let names: Vec<_> = file.classes[1]
            .interfaces
            .iter()
            .map(|(_, ty)| ty.to_string())
            .collect();
        assert_eq!(names, ["IReader<T>", "Demo.IMap<string, T>"]);
    }

    #[test]
    fn interface_syntax_is_limited_to_public_instance_signatures() {
        for source in [
            "private interface I {}",
            "static interface I {}",
            "interface I { int X; }",
            "interface I { I(); }",
            "interface I { class Nested {} }",
            "interface I { static void F(); }",
            "interface I { private void F(); }",
            "interface I { internal void F(); }",
            "interface I { public public void F(); }",
            "interface I { T F<out T>(T x); }",
            "interface I { void F() {} }",
            "interface I { int F() => 42; }",
            "class C : A() {}",
            "static class C : I {}",
            "ref struct S : I {}",
        ] {
            let error = read(source).expect_err(source).to_string();
            assert!(error.contains("error CSXX1"), "{source}: {error}");
        }
        read("interface I : IBase {}").unwrap();
    }

    #[test]
    fn generic_class_members_keep_visibility_and_accessors() {
        let file = read(
            "public class Box<T> {
                readonly private int x, y;
                public T Data;
                public int Id { get; }
                public int Count { get; private set; }
                public string Description { get; set; }
                T Hidden { get; set; }
                public Box(T data, int id) { this.Data = data; Id = id; }
                private void Reset() => this.Clear();
                public static int Size() => 1;
            }
            static class Factory { static Box<int> Create() => new Box<int>(0, 1); }",
        )
        .unwrap();
        let class = &file.classes[0];
        assert_eq!(class.type_params, ["T"]);
        assert!(!class.static_class && file.classes[1].static_class);
        assert_eq!(
            class
                .fields
                .iter()
                .map(|f| (f.name.as_str(), f.access.visible(), f.property, f.setter))
                .collect::<Vec<_>>(),
            [
                ("x", false, false, Setter::Constructor),
                ("y", false, false, Setter::Constructor),
                ("Data", true, false, Setter::Public),
                ("Id", true, true, Setter::Constructor),
                ("Count", true, true, Setter::Private),
                ("Description", true, true, Setter::Public),
                ("Hidden", false, true, Setter::Private),
            ]
        );
        let ctor = &class.methods[0];
        assert_eq!(ctor.loc.line, 8);
        assert_eq!(ctor.loc.column, 24);
        assert_eq!(ctor.name, "<ctor>");
        assert_eq!(ctor.ret, Type::Void);
        assert_eq!(ctor.params.len(), 2);
        assert!(ctor.access.visible() && ctor.instance && !ctor.external);
        let reset = &class.methods[1];
        assert!(reset.instance && !reset.access.visible());
        let S::Expr(call) = &reset.body.kind else {
            panic!()
        };
        assert!(
            matches!(&call.kind, E::Invoke(r, name, _) if matches!(r.kind, E::This) && name == "Clear")
        );
        assert!(!class.methods[2].instance);
    }

    #[test]
    fn this_is_preserved_in_bodies_arguments_and_initializers() {
        let file = read(
            "class Node {
                private Node(Node parent) => this.Parent = parent;
                Node Self() => this;
                Node Other() { return this; }
                Node[] Copies() => new Node[] { this, this };
                Node Copy() => new Node(this) { Parent = this };
                bool Same(Node other) => this == other;
            }",
        )
        .unwrap();
        let methods = &file.classes[0].methods;
        assert!(!methods[0].access.visible());
        assert!(matches!(&methods[1].body.kind, S::Return(Some(x)) if matches!(x.kind, E::This)));
        let S::Block(stmts) = &methods[2].body.kind else {
            panic!()
        };
        assert!(matches!(&stmts[0].kind, S::Return(Some(x)) if matches!(x.kind, E::This)));
        let S::Return(Some(array)) = &methods[3].body.kind else {
            panic!()
        };
        assert!(
            matches!(&array.kind, E::NewArray(_, _, xs) if xs.len() == 2 && xs.iter().all(|x| matches!(x.kind, E::This)))
        );
        let S::Return(Some(object)) = &methods[4].body.kind else {
            panic!()
        };
        let E::NewInstance(_, args, init) = &object.kind else {
            panic!()
        };
        assert!(matches!(args[0].kind, E::This));
        assert!(matches!(init[0].1.kind, E::This));
    }

    #[test]
    fn computed_receivers_and_constructed_statements() {
        let file = read(
            "new C(1) { Value = 2 };
             obj.Next.Read();
             factory.Make().Read(1);
             items[i++].Read(2);
             new C(3).Read(3);
             (obj).Read(4);
             Make().Next.Read(5);",
        )
        .unwrap();
        let S::Expr(first) = &file.top_level[0].kind else {
            panic!()
        };
        assert!(
            matches!(&first.kind, E::NewInstance(_, args, init) if args.len() == 1 && init.len() == 1)
        );
        let S::Expr(second) = &file.top_level[1].kind else {
            panic!()
        };
        assert!(matches!(&second.kind, E::Call(name, _) if name == "obj.Next.Read"));
        for stmt in &file.top_level[2..] {
            let S::Expr(call) = &stmt.kind else { panic!() };
            assert!(
                matches!(&call.kind, E::Invoke(_, name, args) if name == "Read" && args.len() == 1)
            );
        }
    }

    #[test]
    fn inheritance_retains_dispatch_base_receivers_and_protected_access() {
        let file = read(
            "abstract class A {
                protected int value;
                public int Count { get; protected set; }
                protected A(int x) { value = x; }
                public abstract int F();
                protected virtual int G() => value;
            }
            public sealed class B : A {
                public B(int n) : base(n) { base.value++; }
                public override int F() => base.G();
                protected sealed override int G() => 1;
            }",
        )
        .unwrap();
        let a = &file.classes[0];
        assert!(a.abstract_class && !a.sealed);
        assert_eq!(a.fields[0].access, Access::Protected);
        assert_eq!(a.fields[1].setter, Setter::Protected);
        assert_eq!(a.methods[0].access, Access::Protected);
        assert_eq!(a.methods[1].dispatch, Dispatch::Abstract);
        assert!(matches!(a.methods[1].body.kind, S::Empty));
        assert_eq!(a.methods[2].dispatch, Dispatch::Virtual);
        let b = &file.classes[1];
        assert!(b.sealed && !b.abstract_class);
        let ctor = &b.methods[0];
        assert!(matches!(&ctor.base_args.as_ref().unwrap()[0].kind, E::Name(n) if n == "n"));
        let S::Block(stmts) = &ctor.body.kind else {
            panic!()
        };
        let S::Expr(e) = &stmts[0].kind else { panic!() };
        let E::Increment(field, ..) = &e.kind else {
            panic!()
        };
        assert!(matches!(&field.kind, E::Member(base, _) if matches!(base.kind, E::Base)));
        assert_eq!(b.methods[1].dispatch, Dispatch::Override);
        let S::Return(Some(call)) = &b.methods[1].body.kind else {
            panic!()
        };
        assert!(
            matches!(&call.kind, E::Invoke(base, name, _) if name == "G" && matches!(base.kind, E::Base))
        );
        assert_eq!(b.methods[2].dispatch, Dispatch::SealedOverride);
    }

    #[test]
    fn ref_and_out_preserve_declaration_types_and_argument_kinds() {
        let file = read(
            "int x; int y = 1;
             F(ref y, out x, out var inferred, out int explicitVar);
             interface I { void F(ref int a, out int b, out int c, out int d); }
             class B : A { public B(ref int x) : base(ref x) {} }",
        )
        .unwrap();
        let params = &file.classes[0].methods[0].params;
        assert_eq!(params[0].1, Type::ByRef(Box::new(Type::Int), false));
        assert_eq!(params[1].1, Type::ByRef(Box::new(Type::Int), true));
        assert!(matches!(&file.top_level[0].kind, S::Uninitialized(Type::Int, n) if n == "x"));
        let S::Expr(e) = &file.top_level[2].kind else {
            panic!()
        };
        let E::Call(_, args) = &e.kind else { panic!() };
        assert!(matches!(&args[0].kind, E::ByRef(_, false)));
        assert!(matches!(&args[1].kind, E::ByRef(_, true)));
        assert!(matches!(&args[2].kind, E::OutVar(None, n) if n == "inferred"));
        assert!(matches!(&args[3].kind, E::OutVar(Some(Type::Int), n) if n == "explicitVar"));
        let args = file.classes[1].methods[0].base_args.as_ref().unwrap();
        assert!(matches!(args[0].kind, E::ByRef(_, false)));
    }

    #[test]
    fn out_discard_spelling_survives_identifier_normalization() {
        let file = read("F(out _, out var _, out int _, out @_, out var @_, ref _);").unwrap();
        let S::Expr(call) = &file.top_level[0].kind else {
            panic!()
        };
        let E::Call(_, args) = &call.kind else {
            panic!()
        };
        assert!(
            args[..3]
                .iter()
                .all(|arg| matches!(arg.qualifier, Some(Qualifier::OutDiscard)))
        );
        assert!(args[3..].iter().all(|arg| arg.qualifier.is_none()));
        assert!(matches!(args[0].kind, E::ByRef(_, true)));
        assert!(matches!(&args[1].kind, E::OutVar(None, name) if name != "_"));
        assert!(matches!(&args[2].kind, E::OutVar(Some(Type::Int), name) if name != "_"));
        assert!(matches!(&args[4].kind, E::OutVar(None, name) if name == "_"));
    }

    #[test]
    fn generic_calls_on_computed_receivers() {
        let file = read("new C().Get<int>();").unwrap();
        let S::Expr(call) = &file.top_level[0].kind else {
            panic!("expected a call")
        };
        assert!(matches!(&call.kind, E::GenericInvoke(_, id, args, params)
            if id == "Get" && args == &[Type::Int] && params.is_empty()));
    }

    #[test]
    fn unsupported_class_features_are_diagnostics() {
        for source in [
            "abstract sealed class C {}",
            "static abstract class C {}",
            "sealed sealed class C {}",
            "protected class C {}",
            "class C { public virtual static void F() {} }",
            "class C { private override void F() {} }",
            "class C { public virtual override void F() {} }",
            "class C { public abstract override void F(); }",
            "class C { public sealed void F() {} }",
            "class C { public virtual void F(); }",
            "abstract class C { public abstract void F() {} }",
            "class C { private int P { get; protected set; } }",
            "class C { public void F(ref out int a) {} }",
            "class C { public void F(ref int a = 1) {} }",
            "var obj = base;",
            "var item = base[1];",
            "F(out 1);",
            "F(ref int x);",
            "unsafe { var p; }",
            "class C(int x) {}",
            "class C<T> where T : struct, new() {}",
            "class C { public Wrong() {} }",
            "class C { public static C() {} }",
            "class C { static C(int x) {} }",
            "class C { static const int X = 1; }",
            "class C { public static required int X; }",
            "class C { public static required int X { get; set; } }",
            "class C { public int X { get; get; } }",
            "class C { public int X { set; } }",
            "class C { public int X { get; set; set; } }",
            "class C { public int X { get; set; init; } }",
            "class C { public int X { get; init; init; } }",
            "class C { public int X { init; } }",
            "class C { private int X { get; private set; } }",
            "class C { public int X { private get; set; } }",
            "class C { public int X { get => 1; set; } }",
            "class C { public int X { set { } } }",
            "class C { public void F() => this; }",
        ] {
            let error = read(source).expect_err(source).to_string();
            assert!(error.contains("error CSXX1"), "{source}: {error}");
        }
        let parsed =
            read("class C { public int X { get { return 1; } } public static int Y => 2; }")
                .unwrap();
        assert_eq!(parsed.classes[0].methods.len(), 2);
        assert!(parsed.classes[0].methods[0].instance);
        assert!(!parsed.classes[0].methods[1].instance);
    }
}
