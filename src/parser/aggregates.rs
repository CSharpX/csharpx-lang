//! Syntax shared by array declarations, array creation and struct members.
use super::{Reader, named, parts};
use crate::ast::{Expr, ExprKind, Initializers, Struct, Type};
use anyhow::{Result, bail};
use tree_sitter::Node;

// 'this' is anonymous in the C# grammar and can occur as an initializer
// element. Retain it by skipping just the delimiters and separators.
fn initializer_elements(node: Node) -> impl Iterator<Item = Node> {
    parts(node)
        .into_iter()
        .filter(|n| !matches!(n.kind(), "{" | "}" | "[" | "]" | ","))
}

impl Reader<'_> {
    pub(super) fn with_expression(&self, node: Node) -> Result<ExprKind> {
        let children = parts(node);
        let [receiver, _, _, entries @ .., _] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        let mut fields = vec![];
        for entry in entries.iter().filter(|n| n.kind() != ",") {
            let [id, _, value] = parts(*entry)[..] else {
                return Err(self.unsupported(*entry));
            };
            fields.push((self.ident(id)?, self.expr(value)?));
        }
        Ok(ExprKind::With(self.operand(*receiver)?, fields))
    }

    // Declarations and allocations both have an array_type node. Keep the
    // optional size so callers can validate where an expression is allowed.
    pub(super) fn array_type<'t>(&self, node: Node<'t>) -> Result<(Type, Option<Node<'t>>)> {
        let element = self.field(node, "type")?;
        let rank = self.field(node, "rank")?;
        let size = match parts(rank).as_slice() {
            [_, _] => None,
            [_, size, _] if size.is_named() => Some(*size),
            _ => return Err(self.unsupported(rank)),
        };
        if element.kind() == "array_type" {
            // In new T[n][][], C# sizes the outer array first. The syntax
            // tree attaches the leftmost rank to the innermost type node.
            // Keep that one length expression, and build the element type
            // out of the remaining empty ranks.
            if size.is_some() || self.matrix_rank(element)? {
                return Err(self.unsupported(rank));
            }
            let (item, length) = self.array_type(element)?;
            return Ok((Type::Array(Box::new(item)), length));
        }
        Ok((self.ty(element, false)?, size))
    }

    pub(super) fn matrix_rank(&self, node: Node) -> Result<bool> {
        let rank = self.field(node, "rank")?;
        if !parts(rank).iter().any(|n| n.kind() == ",") {
            return Ok(false);
        }
        if self.field(node, "type")?.kind() == "array_type" {
            return Err(self.unsupported(node));
        }
        Ok(true)
    }

    pub(super) fn rectangular_arity(&self, rank: Node) -> Result<usize> {
        let arity = 1 + parts(rank).iter().filter(|n| n.kind() == ",").count();
        if !(2..=32).contains(&arity) {
            bail!(
                "{}: error CSXX1003: rectangular array rank must be between 2 and 32",
                self.loc(rank)
            );
        }
        Ok(arity)
    }

    fn matrix_elements(
        &self,
        init: Node,
        extents: &mut [Option<usize>],
        values: &mut Vec<Expr>,
    ) -> Result<()> {
        let mut count = 0;
        for item in initializer_elements(init) {
            count += 1;
            if extents.len() == 1 {
                values.push(self.expr(item)?);
            } else if item.kind() == "initializer_expression" {
                self.matrix_elements(item, &mut extents[1..], values)?;
            } else {
                bail!(
                    "{}: error CSXX1003: expected a nested rectangular array initializer",
                    self.loc(item)
                );
            }
        }
        if extents[0].replace(count).is_some_and(|n| n != count) {
            bail!(
                "{}: error CSXX1003: rectangular arrays require equal row lengths",
                self.loc(init)
            );
        }
        Ok(())
    }

    pub(super) fn matrix_init(&self, ty: Type, arity: usize, init: Node) -> Result<ExprKind> {
        let mut extents = vec![None; arity];
        let mut values = vec![];
        self.matrix_elements(init, &mut extents, &mut values)?;
        let sizes = extents
            .into_iter()
            .map(|len| Expr {
                loc: self.loc(init),
                label: None,
                qualifier: None,
                kind: ExprKind::Integer(len.unwrap_or(0).to_string()),
            })
            .collect();
        Ok(ExprKind::NewMatrix(ty, sizes, values))
    }

    fn sized_init(&self, ty: Type, lengths: Vec<Expr>, init: Node) -> Result<ExprKind> {
        let mut observed = vec![None; lengths.len()];
        let mut values = Vec::new();
        self.matrix_elements(init, &mut observed, &mut values)?;
        Ok(ExprKind::SizedInit(ty, lengths, values, observed))
    }

    pub(super) fn new_array(&self, node: Node) -> Result<ExprKind> {
        let children = parts(node);
        if node.kind() == "implicit_array_creation_expression" {
            let [_, open, close, init] = children.as_slice() else {
                return Err(self.unsupported(node));
            };
            if open.kind() != "[" || close.kind() != "]" {
                return Err(self.unsupported(node));
            }
            return self.array_init(None, *init);
        }
        let [_, array, rest @ ..] = children.as_slice() else {
            return Err(self.unsupported(node));
        };
        if self.matrix_rank(*array)? {
            let ty = self.ty(self.field(*array, "type")?, false)?;
            let rank = self.field(*array, "rank")?;
            let arity = self.rectangular_arity(rank)?;
            let lengths = named(rank)
                .map(|dim| self.expr(dim))
                .collect::<Result<Vec<_>>>()?;
            return match rest {
                [] if lengths.len() == arity => Ok(ExprKind::NewMatrix(ty, lengths, vec![])),
                [init] if lengths.is_empty() && init.kind() == "initializer_expression" => {
                    self.matrix_init(ty, arity, *init)
                }
                [init] if lengths.len() == arity && init.kind() == "initializer_expression" => {
                    self.sized_init(ty, lengths, *init)
                }
                _ => Err(self.unsupported(rank)),
            };
        }
        let (ty, size) = self.array_type(*array)?;
        match (size, rest) {
            (Some(n), []) => Ok(ExprKind::NewArray(
                Some(ty),
                Some(Box::new(self.expr(n)?)),
                vec![],
            )),
            (Some(n), [init]) if init.kind() == "initializer_expression" => {
                self.sized_init(ty, vec![self.expr(n)?], *init)
            }
            (None, [init]) => self.array_init(Some(ty), *init),
            (None, []) => bail!(
                "{}: error CSXX1003: an array requires a size or an initializer",
                self.loc(node)
            ),
            _ => bail!(
                "{}: error CSXX1002: unsupported array initializer",
                self.loc(node)
            ),
        }
    }

    pub(super) fn array_init(&self, ty: Option<Type>, init: Node) -> Result<ExprKind> {
        let mut elements = vec![];
        for node in initializer_elements(init) {
            let value = match init.kind() {
                "initializer_expression" => node,
                "collection_expression" => {
                    let element = self.only_child(node)?;
                    if element.kind() != "expression_element" {
                        return Err(self.unsupported(element));
                    }
                    self.only_child(element)?
                }
                _ => return Err(self.unsupported(init)),
            };
            elements.push(self.expr(value)?);
        }
        if ty.is_none() && elements.is_empty() && init.kind() != "collection_expression" {
            bail!(
                "{}: error CSXX1003: an empty array needs an explicit element type",
                self.loc(init)
            );
        }
        Ok(ExprKind::NewArray(ty, None, elements))
    }

    pub(super) fn index(&self, node: Node) -> Result<ExprKind> {
        let base = self.field(node, "expression")?;
        // C# treats new T[n][i] as a second rank specifier. Parenthesizing
        // the allocation or adding an initializer makes indexing unambiguous.
        if base.kind() == "array_creation_expression"
            && !named(base).any(|part| part.kind() == "initializer_expression")
        {
            bail!(
                "{}: error CSXX1003: parenthesize the array creation before indexing it",
                self.loc(base)
            );
        }
        let subscript = self.field(node, "subscript")?;
        let children = parts(subscript);
        // Bracket arguments have the same multiplication/declaration
        // ambiguity as calls, e.g. map[row * pitch]. Restrict them to
        // values while using the shared argument parser.
        if children.len() >= 5 {
            let args = named(subscript)
                .map(|arg| self.argument(arg, false))
                .collect::<Result<_>>()?;
            return Ok(self.projection(node, self.expr(base)?, |owner| ExprKind::Cell(owner, args)));
        }
        let [_, arg, _] = children.as_slice() else {
            bail!(
                "{}: error CSXX1002: provide one index per array axis",
                self.loc(subscript)
            );
        };
        let index = self.argument(*arg, false)?;
        Ok(self.projection(node, self.expr(base)?, |owner| {
            ExprKind::Index(owner, Box::new(index))
        }))
    }

    pub(super) fn struct_decl(
        &self,
        node: Node,
        file: &mut crate::ast::File,
        using_interop: bool,
        using_compiler_services: bool,
        owner: super::declarations::Enclosing<'_>,
    ) -> Result<()> {
        use crate::ast::{
            Access, Class, ClassField, ExprKind as E, Method, Setter, Stmt, StmtKind as S,
            StructLayoutKind, struct_members,
        };
        let mut header = self.type_decl_ex(node, using_interop, using_compiler_services)?;
        let loc = self.loc(self.field(node, "name")?);
        let mut rules = self.parameter_rules(node, &header.type_params)?;
        owner.capture(&loc, &mut header.type_params, &mut rules)?;
        let mut member_fields: Vec<ClassField> = vec![];
        let mut initializers: Vec<(String, Expr)> = vec![];
        let mut static_initializers: Vec<(String, Expr)> = vec![];
        let mut static_ctor: Option<Stmt> = None;
        let mut methods: Vec<Method> = vec![];
        for member in named(header.body) {
            match member.kind() {
                "field_declaration" => {
                    self.class_fields(
                        member,
                        &mut member_fields,
                        Some(&mut initializers),
                        &mut static_initializers,
                        using_interop,
                        true,
                        header.is_unsafe,
                    )?;
                }
                "indexer_declaration" => {
                    // A readonly struct can expose a setter that mutates an
                    // object referenced by a field. The body is still checked
                    // against the ordinary readonly storage rules.
                    self.computed_property(member, &mut methods, true)?;
                }
                "property_declaration" => {
                    if self.is_computed_property(member) {
                        self.computed_property(member, &mut methods, !header.readonly)?;
                    } else {
                        member_fields.push(self.property(
                            member,
                            Some(&mut initializers),
                            &mut static_initializers,
                        )?);
                    }
                }
                "method_declaration"
                | "constructor_declaration"
                | "operator_declaration"
                | "conversion_operator_declaration" => {
                    let parsed = self.method(
                        member,
                        &header.name,
                        using_interop,
                        using_compiler_services,
                        false,
                        true,
                    )?;
                    if parsed.name == "#cctor" {
                        if static_ctor.is_some() {
                            bail!(
                                "{}: error CSXX2002: duplicate static constructor on '{}'",
                                parsed.loc,
                                header.name
                            );
                        }
                        static_ctor = Some(parsed.body);
                    } else {
                        methods.push(parsed);
                    }
                }
                _ => return Err(self.unsupported(member)),
            }
        }
        for field in &member_fields {
            if field.required {
                bail!(
                    "{}: error CSXX1002: required struct members are not supported",
                    field.loc
                );
            }
            if field.access == Access::Protected {
                bail!(
                    "{}: error CSXX1003: structs cannot declare protected members",
                    field.loc
                );
            }
            if header.readonly
                && !field.is_static
                && !matches!(field.setter, Setter::Constructor | Setter::Init)
            {
                bail!(
                    "{}: error CSXX2017: fields and properties in a readonly struct must be readonly or init-only",
                    field.loc
                );
            }
        }
        for ctor in methods.iter().filter(|m| m.name == "<ctor>") {
            if ctor.params.is_empty() && ctor.access != Access::Public {
                bail!(
                    "{}: error CSXX2017: a parameterless struct constructor must be public",
                    ctor.loc
                );
            }
        }
        if !initializers.is_empty() {
            let assign_stmt = |(id, value): &(String, Expr)| Stmt {
                loc: value.loc.clone(),
                kind: S::Expr(Expr {
                    loc: value.loc.clone(),
                    label: None,
                    qualifier: None,
                    kind: E::Assign(
                        Box::new(Expr {
                            loc: value.loc.clone(),
                            label: None,
                            qualifier: None,
                            kind: E::Member(
                                Box::new(Expr {
                                    loc: value.loc.clone(),
                                    label: None,
                                    qualifier: None,
                                    kind: E::This,
                                }),
                                id.clone(),
                            ),
                        }),
                        "=".into(),
                        Box::new(value.clone()),
                    ),
                }),
            };
            if !methods.iter().any(|m| m.name == "<ctor>") {
                let stmts = initializers.iter().map(assign_stmt).collect();
                methods.push(Method {
                    hides_base: false,
                    overload_priority: 0,
                    contracts: vec![],
                    is_async: false,
                    dispatch: crate::ast::Dispatch::Normal,
                    base_args: None,
                    this_init: false,
                    loc: loc.clone(),
                    name: "<ctor>".into(),
                    type_params: vec![],
                    rules: vec![],
                    instance: true,
                    external: false,
                    ffi: None,
                    access: Access::Public,
                    ret: Type::Void,
                    params: vec![],
                    param_defaults: vec![],
                    param_in: vec![],
                    is_params: false,
                    body: Stmt {
                        loc: loc.clone(),
                        kind: S::Block(stmts),
                    },
                    ..Default::default()
                });
            } else {
                for ctor in methods
                    .iter_mut()
                    .filter(|m| m.name == "<ctor>" && m.base_args.is_none())
                {
                    let mut stmts: Vec<Stmt> = initializers.iter().map(assign_stmt).collect();
                    stmts.push(ctor.body.clone());
                    ctor.body = Stmt {
                        loc: ctor.loc.clone(),
                        kind: S::Block(stmts),
                    };
                }
            }
        }
        super::contracts::check(&methods, !header.type_params.is_empty())?;
        super::contracts::check_struct_invariants(
            &header.name,
            &header.contracts,
            &methods,
            !header.type_params.is_empty(),
        )?;
        // Source constructors spell the simple name. Qualify only after
        // parsing them, before naming the member table and fixed buffers.
        if !owner.path.is_empty() {
            header.name = format!("{}.{}", owner.path, header.name);
        }
        if !static_initializers.is_empty() || static_ctor.is_some() {
            methods.push(Self::static_init_method(
                &loc,
                static_initializers,
                static_ctor,
            ));
        }
        let mut static_fields = vec![];
        let mut instance_fields = vec![];
        for mut f in member_fields {
            if f.is_static {
                static_fields.push(f);
            } else {
                if let Some((elem_ty, count)) = f.fixed_buffer.clone() {
                    if !header.type_params.is_empty() {
                        bail!(
                            "{}: error CSXX2015: fixed size buffers cannot be declared inside generic structs",
                            f.loc
                        );
                    }
                    let synth_name = format!("#Fixed${}${}", header.name, f.name);
                    file.structs.push(Struct {
                        loc: f.loc.clone(),
                        name: synth_name.clone(),
                        inline_array: Some(count),
                        fixed_buffer: Some((elem_ty.clone(), count)),
                        fields: vec![(f.loc.clone(), elem_ty, "_element0".into())],
                        ..Default::default()
                    });
                    f.ty = Type::Struct(synth_name);
                }
                instance_fields.push(f);
            }
        }
        let is_explicit_layout = header
            .layout
            .is_some_and(|l| l.kind == StructLayoutKind::Explicit);
        if header.inline_array.is_some()
            && (header.is_ref || header.layout.is_some() || instance_fields.len() != 1)
        {
            bail!(
                "{loc}: error CSXX2038: [InlineArray] struct '{}' must not be a ref struct or [StructLayout] and must declare exactly one instance field",
                header.name
            );
        }
        for f in &instance_fields {
            if is_explicit_layout && f.field_offset.is_none() {
                bail!(
                    "{}: error CSXX1003: every instance field in a [StructLayout(LayoutKind.Explicit)] struct must carry [FieldOffset(...)]",
                    f.loc
                );
            }
            if !is_explicit_layout && f.field_offset.is_some() {
                bail!(
                    "{}: error CSXX1003: [FieldOffset] requires [StructLayout(LayoutKind.Explicit)] on the enclosing struct",
                    f.loc
                );
            }
        }
        let field_offsets: Vec<Option<u32>> = if is_explicit_layout {
            instance_fields.iter().map(|f| f.field_offset).collect()
        } else {
            vec![]
        };
        let plain_public = !header.readonly
            && methods.is_empty()
            && static_fields.is_empty()
            && instance_fields
                .iter()
                .all(|f| !f.property && f.access == Access::Public && f.setter == Setter::Public);
        let stored_fields = if plain_public {
            vec![]
        } else {
            instance_fields
                .iter()
                .map(|f| (f.access, f.setter))
                .collect()
        };
        let auto_properties = instance_fields
            .iter()
            .filter(|f| f.property)
            .map(|f| f.name.clone())
            .collect();
        let fields = instance_fields
            .into_iter()
            .map(|f| (f.loc, f.ty, f.name))
            .collect();
        if !methods.is_empty() || !static_fields.is_empty() || !header.interfaces.is_empty() {
            file.classes.push(Class {
                declared_access: None,
                delegate: false,
                record: false,
                is_partial: header.is_partial,
                com_import: None,
                json_serializable: vec![],
                loc: loc.clone(),
                name: struct_members(&header.name),
                type_params: header.type_params.clone(),
                rules: rules.clone(),
                static_class: false,
                abstract_class: false,
                sealed: true,
                interface: false,
                interfaces: vec![],
                fields: static_fields,
                methods,
            });
        }
        file.structs.push(Struct {
            loc,
            name: header.name,
            declared_access: header.declared_access,
            readonly: header.readonly,
            is_ref: header.is_ref,
            is_partial: header.is_partial,
            must_dispose: header.must_dispose,
            interfaces: header.interfaces,
            layout: header.layout,
            field_offsets,
            inline_array: header.inline_array,
            fixed_buffer: None,
            unmanaged_witness: false,
            contracts: header.contracts,
            record: None,
            stored_fields,
            auto_properties,
            rules,
            type_params: header.type_params,
            fields,
        });
        Ok(())
    }

    pub(super) fn new_struct(&self, node: Node) -> Result<ExprKind> {
        let node_type = self.field(node, "type")?;
        let ty = self.ty(node_type, false)?;
        if !matches!(ty, Type::Struct(_) | Type::Generic(..) | Type::String) {
            return Err(self.unsupported(node_type));
        }
        self.new_typed(node, ty)
    }

    pub(super) fn new_implicit(&self, node: Node) -> Result<ExprKind> {
        let (args, fields, elements) = self.parse_creation_parts(node)?;
        Ok(ExprKind::TargetNew(
            args,
            fields,
            (!elements.entries.is_empty()).then_some(elements),
        ))
    }

    pub(super) fn new_typed(&self, node: Node, ty: Type) -> Result<ExprKind> {
        let (args, fields, elements) = self.parse_creation_parts(node)?;
        let creation = ExprKind::NewInstance(ty, args, fields);
        if elements.entries.is_empty() {
            return Ok(creation);
        }
        Ok(ExprKind::CollectionInit(
            Box::new(Expr {
                loc: self.loc(node),
                label: None,
                qualifier: None,
                kind: creation,
            }),
            elements,
        ))
    }

    #[allow(clippy::type_complexity)]
    fn parse_creation_parts(
        &self,
        node: Node,
    ) -> Result<(Vec<Expr>, Vec<(String, Expr)>, Initializers)> {
        let initializer = named(node).find(|n| n.kind() == "initializer_expression");
        let args = match named(node).find(|n| n.kind() == "argument_list") {
            Some(args) => self.arguments(args)?,
            None if initializer.is_some() => vec![],
            None => bail!(
                "{}: error CSXX1003: expected '()' or an object initializer",
                self.loc(node)
            ),
        };
        let mut fields = vec![];
        let mut elements = Initializers::default();
        if let Some(init) = initializer {
            for entry in initializer_elements(init) {
                let (by_index, values) = match entry.kind() {
                    "assignment_expression" => {
                        let [id, op, value] = parts(entry)[..] else {
                            return Err(self.unsupported(entry));
                        };
                        if op.kind() != "=" {
                            return Err(self.unsupported(entry));
                        }
                        if id.kind() == "identifier" && elements.entries.is_empty() {
                            fields.push((self.ident(id)?, self.expr(value)?));
                            continue;
                        }
                        if id.kind() != "element_binding_expression" {
                            return Err(self.unsupported(entry));
                        }
                        let [_, arg, _] = parts(id)[..] else {
                            return Err(self.unsupported(id));
                        };
                        let key = self.only_child(arg)?;
                        (true, vec![self.expr(key)?, self.expr(value)?])
                    }
                    "initializer_expression" => {
                        let values = initializer_elements(entry)
                            .map(|value| self.expr(value))
                            .collect::<Result<Vec<_>>>()?;
                        (false, values)
                    }
                    _ => (false, vec![self.expr(entry)?]),
                };
                if !fields.is_empty()
                    || values.is_empty()
                    || (!elements.entries.is_empty() && elements.by_index != by_index)
                {
                    return Err(self.unsupported(entry));
                }
                elements.by_index = by_index;
                elements.entries.push(values);
            }
        }
        Ok((args, fields, elements))
    }
}
