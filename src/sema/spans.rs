//! Scalar views over arrays or bounded stack storage. Only the compiler may
//! inspect the owner or manufacture a nonempty view.
use super::*;
use crate::{
    hir::{Builtin, walk::walk},
    stdlib,
};

impl Type {
    // Ordinary generic expansion supplies unspellable value witnesses while
    // validating open method bodies. Concrete instantiations are rechecked.
    pub(crate) fn span_scalar(&self) -> bool {
        self.numeric()
            || self.reduced_float()
            || matches!(self, Bool | Char)
            || (matches!(self, Self::Struct(_)) && self.validation_witness())
    }

    pub(crate) fn span_width(&self) -> u32 {
        match self {
            Byte | SByte | Bool => 1,
            Short | UShort | Char | Type::Half | Type::BFloat16 => 2,
            Int | UInt | Float => 4,
            Long | ULong | Double => 8,
            Decimal => 16,
            _ => unreachable!("expected a concrete span element"),
        }
    }

    // All reserved scalar views use the same four-field ABI. Test for
    // these layouts before and after generic expansion so the escape
    // checker also sees views introduced by inference and specialization.
    pub(crate) fn span_layout(name: &str) -> bool {
        name.starts_with("System.Span<") || name.starts_with("System.ReadOnlySpan<")
    }

    pub(crate) fn span_view(&self) -> bool {
        match self {
            Self::Struct(name) => Self::span_layout(name),
            Self::Generic(name, _) => matches!(name.as_str(), stdlib::SPAN | stdlib::READONLY_SPAN),
            _ => false,
        }
    }

    pub(crate) fn writable_view(&self) -> bool {
        matches!(self, Self::Struct(name) if name.starts_with("System.Span<"))
            || matches!(self, Self::Generic(name, _) if name == stdlib::SPAN)
    }

    pub(crate) fn view_element(&self) -> Option<Type> {
        if !self.span_view() {
            return None;
        }
        match self {
            Self::Generic(_, args) => args.first().cloned(),
            Self::Struct(name) => Some(match name.split_once('<')?.1.strip_suffix('>')? {
                "char" => Char,
                "sbyte" => SByte,
                "byte" => Byte,
                "short" => Short,
                "ushort" => UShort,
                "bool" => Bool,
                "int" => Int,
                "uint" => UInt,
                "long" => Long,
                "ulong" => ULong,
                "float" => Float,
                "System.Half" => Type::Half,
                "CSharpX.BFloat16" => Type::BFloat16,
                "double" => Double,
                "decimal" => Decimal,
                witness if witness.starts_with('<') => Type::Struct(witness.into()),
                other => Type::Struct(other.strip_prefix('@').unwrap_or(other).into()),
            }),
            _ => None,
        }
    }

    pub(crate) fn infer_view_element(&self, actual: &Type, allow_conversion: bool) -> Option<Type> {
        if allow_conversion && let Type::Array(item) = actual {
            return Some(*item.clone());
        }
        if self.writable_view() == actual.writable_view()
            || allow_conversion && !self.writable_view()
        {
            return actual.view_element();
        }
        None
    }

    pub(crate) fn contains_span_view(&self) -> bool {
        match self {
            Self::ByRef(t, _)
            | Self::Pointer(t)
            | Self::Annotated(t)
            | Self::Task(t)
            | Self::Matrix(t)
            | Self::Array(t) => t.contains_span_view(),
            Self::Generic(_, args) => self.span_view() || args.iter().any(Self::contains_span_view),
            _ => self.span_view(),
        }
    }

    // C# 14 prefers a read-only view when neither parameter exactly
    // matches the argument. This is distinct from implicit conversion.
    pub(crate) fn prefers_view(&self, other: &Type, source: Option<&Type>) -> Option<bool> {
        if self.span_view() && other.span_view() && self.view_element() == other.view_element() {
            return Some(!self.writable_view());
        }
        // A typed byte array uses a standard span conversion before a
        // Memory conversion. Untyped null and default have no such preference.
        if matches!(source, Some(Type::Array(t)) if **t == Byte)
            && (self.span_view() && other.byte_memory() || self.byte_memory() && other.span_view())
        {
            return Some(self.span_view());
        }
        None
    }

    pub(crate) fn view_of(&self, source: &Type) -> bool {
        let Some(element) = self.view_element() else {
            return false;
        };
        *source == Null
            || matches!(source, Type::Array(t) if **t == element)
            || (!self.writable_view()
                && source.writable_view()
                && source.view_element() == Some(element))
    }
}

// Loading a span type in another file must not make extension methods visible here.
pub(super) fn check_extension(
    loc: &Loc,
    receiver: &Type,
    name: &str,
    qualifier: Option<&ast::Qualifier>,
) -> Result<()> {
    if let Type::Array(element) = receiver
        && (name == "AsSpan" || (name == "AsMemory" && **element == Byte))
    {
        ensure!(
            matches!(qualifier, Some(ast::Qualifier::SpanExtension)),
            "{loc}: error {}: import System to use {receiver}.{name}()",
            if name == "AsMemory" {
                "CSXX2030"
            } else {
                "CSXX2028"
            }
        );
    }
    Ok(())
}

pub(super) fn is_ref_like_type(ty: &Type, layouts: &aggregates::Layouts) -> bool {
    ty.span_view()
        || matches!(ty, Type::Struct(name) if layouts.get(name.as_str()).is_some_and(|s| s.is_ref))
}

pub(super) fn contains_ref_like_type(ty: &Type, layouts: &aggregates::Layouts) -> bool {
    match ty {
        Type::ByRef(t, _)
        | Type::Pointer(t)
        | Type::Annotated(t)
        | Type::Task(t)
        | Type::Matrix(t)
        | Type::Array(t) => contains_ref_like_type(t, layouts),
        Type::Generic(_, args) => {
            is_ref_like_type(ty, layouts) || args.iter().any(|a| contains_ref_like_type(a, layouts))
        }
        _ => is_ref_like_type(ty, layouts),
    }
}

pub(super) fn validate_signature(
    def: &Definition,
    layouts: &aggregates::Layouts,
    is_interface: bool,
) -> Result<()> {
    if matches!(
        def.class.as_str(),
        stdlib::BYTE_VIEW_OPS | stdlib::MEMORY_OPS | stdlib::MMF_VIEW_ACCESSOR
    ) || ast::struct_owner(&def.class)
        .is_some_and(|n| stdlib::is_native_buffer(&n) || n == stdlib::NATIVE_ARENA)
    {
        return Ok(());
    }
    let method = &def.method;
    // Concrete synchronous methods may return Span<T>, ReadOnlySpan<T> or a
    // user ref struct when the returned value satisfies ref-safe-to-escape.
    ensure!(
        !contains_ref_like_type(&method.ret, layouts)
            || (is_ref_like_type(&method.ret, layouts)
                && !method.external
                && !method.is_async
                && !is_interface
                && method.dispatch != ast::Dispatch::Abstract
                && returns_value(&method.body)),
        "{}: error CSXX2028: returning '{}' is unsupported. Return an array or pass a destination buffer",
        method.loc,
        method.ret
    );
    for (loc, ty, _) in &method.params {
        ensure!(
            !contains_ref_like_type(ty, layouts)
                || (is_ref_like_type(ty, layouts) && !method.external && !method.is_async),
            "{loc}: error CSXX2028: only synchronous by-value span or ref struct parameters are supported"
        );
    }
    Ok(())
}

fn estimate_element_bytes(
    ty: &Type,
    layouts: &aggregates::Layouts,
    visited: &mut HashSet<String>,
) -> u32 {
    match ty {
        Byte | SByte | Bool => 1,
        Short | UShort | Char | Type::Half | Type::BFloat16 => 2,
        Int | UInt | Float => 4,
        Long | ULong | Double | Type::Pointer(_) => 8,
        Decimal => 16,
        Type::Enum(def) => {
            if def.wide {
                8
            } else {
                4
            }
        }
        Type::Struct(name) => {
            if stdlib::is_vector128(name) {
                return 16;
            }
            if stdlib::is_vector256(name) {
                return 32;
            }
            let Some(s) = layouts.get(name.as_str()) else {
                return 8;
            };
            if !visited.insert(name.clone()) {
                return 8;
            }
            if let Some(count) = s.inline_array {
                let elem_sz = estimate_element_bytes(&s.fields[0].1, layouts, visited);
                visited.remove(name);
                return elem_sz.saturating_mul(count).max(1);
            }
            let sum: u32 = s
                .fields
                .iter()
                .map(|(_, ft, _)| estimate_element_bytes(ft, layouts, visited))
                .fold(0u32, u32::saturating_add);
            visited.remove(name);
            sum.max(s.layout.and_then(|l| l.size).unwrap_or(0)).max(1)
        }
        _ => 8,
    }
}

pub(super) mod prefix;

impl Checker<'_> {
    pub(super) fn span_element(&self, ty: &Type) -> Option<Type> {
        if !ty.span_view() {
            return None;
        }
        if let Some(elem) = self.expansion.span_element(ty) {
            return Some(elem);
        }
        if let Type::Struct(name) = ty
            && let Some(layout) = self.layouts.get(name.as_str())
            && let Some((_, Type::Array(elem), _)) = layout.fields.first()
        {
            return Some(*elem.clone());
        }
        ty.view_element()
    }

    pub(super) fn view_of(&self, target: &Type, source: &Type) -> bool {
        let Some(element) = self.span_element(target) else {
            return false;
        };
        *source == Null
            || matches!(source, Type::Array(t) if **t == element)
            || self
                .inline_array_info(source)
                .is_some_and(|(elem, _, _)| elem == element)
            || (!target.writable_view()
                && source.writable_view()
                && self.span_element(source) == Some(element))
    }

    pub(super) fn is_writable_inline_array_lvalue(&self, expr: &Expr) -> bool {
        let mut cur = expr;
        loop {
            match &cur.kind {
                E::Index(arr, _) if self.inline_array_info(&arr.ty).is_some() => {
                    cur = arr;
                }
                E::Field(owner, idx) => {
                    if let Type::Struct(key) = &owner.ty
                        && let Some(layout) = self.layouts.get(key.as_str())
                    {
                        let own_ctor = self.definition.method.name == "<ctor>"
                            && matches!(&owner.kind, E::Deref(r) if matches!(r.kind, E::Load(0)));
                        if !own_ctor && layout.readonly {
                            return false;
                        }
                        if let Some((_, setter)) = layout.stored_field(*idx)
                            && !own_ctor
                            && matches!(setter, ast::Setter::Constructor | ast::Setter::Init)
                        {
                            return false;
                        }
                    }
                    cur = owner;
                }
                E::Load(slot) => return !self.readonly.contains_key(slot),
                E::Deref(ptr) => {
                    if let E::Load(slot) = ptr.kind
                        && (!self.definition.method.instance || slot > 0)
                        && self.readonly.contains_key(&slot)
                    {
                        return false;
                    }
                    return true;
                }
                E::Static(id) => return !self.static_entries[*id].readonly,
                E::ObjectField(owner, idx) => {
                    if let Type::Class(cls) = &owner.ty
                        && let Some(fields) = self.objects.get(cls.as_str())
                        && let Some(f) = fields.get(*idx)
                    {
                        return !matches!(f.setter, ast::Setter::Constructor | ast::Setter::Init);
                    }
                    return false;
                }
                E::Index(arr, _) => return !arr.ty.span_view() || arr.ty.writable_view(),
                E::Cell(..) => return true,
                _ => return false,
            }
        }
    }

    pub(super) fn convert_inline_array_to_span(
        &self,
        loc: &Loc,
        value: Expr,
        span_ty: Type,
        count: u32,
    ) -> Result<Expr> {
        if span_ty.writable_view() {
            ensure!(
                self.is_writable_inline_array_lvalue(&value),
                "{loc}: error CSXX2028: cannot create a writable Span<{}> over a readonly or temporary inline array; use ReadOnlySpan<{}>",
                self.span_element(&span_ty).unwrap(),
                self.span_element(&span_ty).unwrap()
            );
        }
        let arg = if self.is_addressable_for_in(&value) {
            Expr {
                ty: Type::ByRef(Box::new(value.ty.clone()), false),
                kind: E::Borrow(Box::new(value)),
            }
        } else {
            value
        };
        Ok(Expr {
            ty: span_ty,
            kind: E::Builtin(Builtin::InlineArraySpan { count }, vec![arg]),
        })
    }

    pub(super) fn prefers_view(
        &self,
        first: &Type,
        other: &Type,
        source: Option<&Type>,
    ) -> Option<bool> {
        if first.span_view()
            && other.span_view()
            && self.span_element(first) == self.span_element(other)
        {
            return Some(!first.writable_view());
        }
        if matches!(source, Some(Type::Array(t)) if **t == Byte)
            && (first.span_view() && other.byte_memory()
                || first.byte_memory() && other.span_view())
        {
            return Some(first.span_view());
        }
        None
    }

    pub(super) fn view_property(&self, loc: &Loc, view: Expr, name: &str) -> Result<Expr> {
        let (index, ty) = self.field(loc, &view.ty, "Count")?;
        let length = Expr {
            ty,
            kind: E::Field(Box::new(view), index),
        };
        match name {
            "Length" => Ok(length),
            "IsEmpty" => binary(loc, "==", length, constant(Int, 0)),
            _ => {
                bail!("{loc}: error CSXX2028: this span has no accessible member '{name}'")
            }
        }
    }

    pub(super) fn construct_view(
        &mut self,
        loc: &Loc,
        ty: Type,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let element = self.span_element(&ty).expect("span constructor");
        let array_ty = Type::Array(Box::new(element.clone()));
        match args.len() {
            0 => Ok(Expr {
                ty,
                kind: E::Struct(None, Vec::new()),
            }),
            1 => {
                let (mut vals, prefix) =
                    self.evaluate_fixed_args(&display_view(&ty), args, &[("array", array_ty)])?;
                Ok(Self::with_prefix(prefix, array_view(vals.remove(0), ty)))
            }
            3 => {
                let (mut vals, prefix) = self.evaluate_fixed_args(
                    &display_view(&ty),
                    args,
                    &[("array", array_ty), ("start", Int), ("length", Int)],
                )?;
                let view = array_view(vals.remove(0), ty.clone());
                let Some([(id, _)]) = self
                    .symbols
                    .get(&(stdlib::BYTE_VIEW_OPS, "Range"))
                    .map(Vec::as_slice)
                else {
                    bail!("{loc}: missing span operation 'Range'");
                };
                let read = Type::Struct(stdlib::BYTE_VIEW.into());
                let mut operands = vec![cast_view(view, read.clone())];
                operands.extend(vals);
                let sliced = cast_view(
                    Expr {
                        ty: read,
                        kind: E::Call(*id, operands),
                    },
                    ty,
                );
                Ok(Self::with_prefix(prefix, sliced))
            }
            _ => bail!(
                "{loc}: error CSXX2028: expected {}({element}[]) or {}({element}[], int, int)",
                display_view(&ty),
                display_view(&ty)
            ),
        }
    }

    pub(super) fn slice_view(
        &mut self,
        loc: &Loc,
        view: Expr,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let ty = view.ty.clone();
        let element = self.span_element(&ty).expect("span method");
        let callee = format!("{}.{name}", display_view(&ty));
        let wrap_builtin =
            |this: &mut Self, view: Expr, params: &[(&str, Type)], op: Builtin, ret: Type| {
                let (vals, arg_prefix) = this.evaluate_fixed_args(&callee, args, params)?;
                let mut steps = Vec::new();
                let view = if arg_prefix.is_some() {
                    this.hoist_value(loc, view, &mut steps)
                } else {
                    view
                };
                if let Some(p) = arg_prefix {
                    steps.push(p);
                }
                let mut operands = vec![view];
                operands.extend(vals);
                let call = Expr {
                    ty: ret,
                    kind: E::Builtin(op, operands),
                };
                Ok(Self::with_prefix(Self::chain_steps(steps), call))
            };
        let method = match (name, args.len()) {
            ("IndexOfAnyInRange", 2) if element == Byte => {
                return wrap_builtin(
                    self,
                    view,
                    &[("lowInclusive", Byte), ("highInclusive", Byte)],
                    Builtin::ByteRange,
                    Int,
                );
            }
            ("IndexOf", 1) if element == Byte => {
                return wrap_builtin(self, view, &[("value", Byte)], Builtin::ByteIndexOf, Int);
            }
            ("SequenceEqual", 1) if element == Byte => {
                return wrap_builtin(
                    self,
                    view,
                    &[("other", Type::Struct(stdlib::BYTE_VIEW.into()))],
                    Builtin::ByteSequenceEqual,
                    Bool,
                );
            }
            ("Slice", 1) => "Tail",
            ("Slice", 2) => "Range",
            ("CopyTo" | "TryCopyTo", 1) => {
                let dst = self.expansion.writable_span(loc, &element)?;
                return wrap_builtin(
                    self,
                    view,
                    &[("destination", dst)],
                    Builtin::ViewCopy,
                    if name == "TryCopyTo" { Bool } else { Void },
                );
            }
            ("Fill", 1) if ty.writable_view() => {
                return wrap_builtin(self, view, &[("value", element)], Builtin::ViewFill, Void);
            }
            ("Clear", 0) if ty.writable_view() => {
                let fill = Expr {
                    ty: element,
                    kind: E::Builtin(Builtin::DefaultValue, vec![]),
                };
                return Ok(Expr {
                    ty: Void,
                    kind: E::Builtin(Builtin::ViewFill, vec![view, fill]),
                });
            }
            ("Fill" | "Clear", _) if !ty.writable_view() => {
                bail!("{loc}: error CSXX2028: a ReadOnlySpan<{element}> is read-only")
            }
            _ => bail!(
                "{loc}: error CSXX2028: expected {}.Slice(int) or Slice(int, int), CopyTo(Span<{element}>) or TryCopyTo(Span<{element}>){}",
                display_view(&ty),
                if ty.writable_view() {
                    format!(", Fill({element}) or Clear()")
                } else {
                    String::new()
                }
            ),
        };
        let Some([(id, signature)]) = self
            .symbols
            .get(&(stdlib::BYTE_VIEW_OPS, method))
            .map(Vec::as_slice)
        else {
            bail!("{loc}: missing span operation '{method}'");
        };
        let slice_params: &[(&str, Type)] = if args.len() == 1 {
            &[("start", Int)]
        } else {
            &[("start", Int), ("length", Int)]
        };
        let (vals, arg_prefix) = self.evaluate_fixed_args(&callee, args, slice_params)?;
        let mut steps = Vec::new();
        let view = if arg_prefix.is_some() {
            self.hoist_value(loc, view, &mut steps)
        } else {
            view
        };
        if let Some(p) = arg_prefix {
            steps.push(p);
        }
        // Share the range check. Restoring write permission is legal only
        // when the receiver was writable and the result aliases it exactly.
        let read = Type::Struct(stdlib::BYTE_VIEW.into());
        let mut operands = vec![cast_view(view, read.clone())];
        operands.extend(vals);
        ensure!(
            signature.ret == read
                && signature
                    .params
                    .iter()
                    .map(|(_, t, _)| t)
                    .eq(operands.iter().map(|v| &v.ty)),
            "{loc}: incompatible span operation '{method}'"
        );
        let sliced = cast_view(
            Expr {
                ty: read,
                kind: E::Call(*id, operands),
            },
            ty,
        );
        Ok(Self::with_prefix(Self::chain_steps(steps), sliced))
    }

    pub(super) fn stack_bytes(&mut self, node: &ast::Expr, ty: Type) -> Result<Expr> {
        let A::StackAlloc(element, size) = &node.kind else {
            unreachable!()
        };
        let loc = &node.loc;
        ensure!(
            !element.validation_witness() && self.span_element(&ty).as_ref() == Some(element),
            "{loc}: error CSXX2029: use the same concrete value type on both sides, for example Span<int> data = stackalloc int[8]"
        );
        ensure!(
            crate::native_abi::is_unmanaged_value(element, self.layouts, &mut HashSet::new()),
            "{loc}: error CSXX2029: stackalloc element type '{element}' must be an unmanaged value type"
        );
        ensure!(
            self.loop_depth == 0,
            "{loc}: error CSXX2029: move stackalloc outside the loop and reuse its buffer"
        );
        let count = self.expr(size)?;
        let n = match (count.ty, count.kind) {
            (Int | Byte, E::Const(n)) if n >= 0 => n as u64,
            _ => {
                bail!("{loc}: error CSXX2029: stackalloc length must be a nonnegative int constant")
            }
        };
        let elem_bytes = estimate_element_bytes(element, self.layouts, &mut HashSet::new());
        let _bytes = self.stack_budget.reserve(loc, n, elem_bytes)?;
        Ok(Expr {
            ty,
            kind: E::Builtin(Builtin::StackBytes(n as u32), vec![]),
        })
    }
}

fn display_view(ty: &Type) -> String {
    ty.to_string().trim_start_matches("System.").into()
}

pub(super) fn array_view(owner: Expr, ty: Type) -> Expr {
    Expr {
        ty,
        kind: E::Builtin(Builtin::ViewArray, vec![owner]),
    }
}

pub(super) fn cast_view(view: Expr, ty: Type) -> Expr {
    if view.ty == ty {
        view
    } else {
        Expr {
            ty,
            kind: E::Builtin(Builtin::ViewCast, vec![view]),
        }
    }
}

pub(super) fn index(view: Expr, index: Expr, element: Type) -> Expr {
    Expr {
        ty: element,
        kind: E::Index(Box::new(view), Box::new(index)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum EscapeKind {
    StackAlloc,
    NativeView,
    Scoped,
}

// A conservative sum across branches prevents lowering many small sites
// into one oversized frame. Charge one aligned slot even for an empty view.
#[derive(Default)]
pub(super) struct StackBudget {
    bytes: u64,
    sites: u32,
    // A local's escape scope is fixed at its initializer, even through
    // branches. This is a lifetime bound, not a prediction of its contents.
    origins: HashMap<usize, (Loc, EscapeKind)>,
}

impl StackBudget {
    pub(super) fn mark_scoped(&mut self, slot: usize, loc: &Loc) {
        self.origins
            .entry(slot)
            .or_insert_with(|| (loc.clone(), EscapeKind::Scoped));
    }

    pub(super) fn set_origin(&mut self, slot: usize, origin: (Loc, EscapeKind)) {
        self.origins.insert(slot, origin);
    }

    fn is_native_view_source(
        value: &Expr,
        definitions: &[Definition],
        layouts: &aggregates::Layouts,
    ) -> bool {
        if !is_ref_like_type(&value.ty, layouts) {
            return false;
        }
        match &value.kind {
            E::Call(fn_id, args) => {
                let callee = definitions.get(*fn_id).map(|d| &d.method);
                let recv_native = args.first().is_some_and(|first| match &first.ty {
                    Type::ByRef(inner, _) => inner.native_buffer() || inner.native_arena(),
                    other => {
                        other.native_buffer()
                            || other.native_arena()
                            || matches!(other, Type::Class(n) if n == stdlib::MMF_VIEW_ACCESSOR)
                    }
                });
                if recv_native {
                    return true;
                }
                for (arg_idx, arg) in args.iter().enumerate() {
                    if let Some(m) = callee {
                        let is_recv = m.instance && arg_idx == 0;
                        let param_idx = arg_idx.saturating_sub(usize::from(m.instance));
                        if !is_recv && m.is_scoped_param(param_idx) {
                            continue;
                        }
                    }
                    let inner = match &arg.kind {
                        E::Borrow(b) | E::Deref(b) => b.as_ref(),
                        _ => arg,
                    };
                    if Self::is_native_view_source(inner, definitions, layouts) {
                        return true;
                    }
                }
                false
            }
            E::Builtin(Builtin::ViewCast, args) => args
                .first()
                .is_some_and(|a| Self::is_native_view_source(a, definitions, layouts)),
            E::Field(owner, _) => Self::is_native_view_source(owner, definitions, layouts),
            E::Struct(base, fields) => {
                base.as_deref()
                    .is_some_and(|b| Self::is_native_view_source(b, definitions, layouts))
                    || fields
                        .iter()
                        .any(|(_, f)| Self::is_native_view_source(f, definitions, layouts))
            }
            E::Choice(_, yes, no) => {
                Self::is_native_view_source(yes, definitions, layouts)
                    || no
                        .as_deref()
                        .is_some_and(|n| Self::is_native_view_source(n, definitions, layouts))
            }
            E::Sequence(_, result) => Self::is_native_view_source(result, definitions, layouts),
            _ => false,
        }
    }

    fn is_stack_backed_inline_array(
        arg: &Expr,
        origins: &HashMap<usize, (Loc, EscapeKind)>,
    ) -> bool {
        let mut cur = match &arg.kind {
            E::Borrow(inner) => inner.as_ref(),
            _ => return true, // Non-addressable temporary lives in the current frame.
        };
        loop {
            match &cur.kind {
                E::Field(owner, _) => cur = owner,
                E::Index(owner, _) if !owner.ty.reference() && !owner.ty.span_view() => {
                    cur = owner;
                }
                E::Load(slot) => return true.max(origins.contains_key(slot)),
                E::Deref(ptr) => {
                    if let E::Load(slot) = ptr.kind {
                        return origins.contains_key(&slot);
                    }
                    return false;
                }
                E::Static(_) | E::ObjectField(..) | E::Cell(..) | E::Index(..) => return false,
                _ => return true,
            }
        }
    }

    pub(super) fn expr_origin(
        &self,
        value: &Expr,
        definitions: &[Definition],
        layouts: &aggregates::Layouts,
    ) -> Option<(Loc, EscapeKind)> {
        let unwrapped = match &value.kind {
            E::Borrow(inner) | E::Deref(inner) => inner.as_ref(),
            _ => value,
        };
        if !is_ref_like_type(&unwrapped.ty, layouts) {
            return None;
        }
        if matches!(unwrapped.kind, E::Builtin(Builtin::StackBytes(_), _)) {
            return Some((Loc::default(), EscapeKind::StackAlloc));
        }
        if let E::Builtin(Builtin::InlineArraySpan { .. }, args) = &unwrapped.kind
            && args
                .first()
                .is_some_and(|a| Self::is_stack_backed_inline_array(a, &self.origins))
        {
            return Some((Loc::default(), EscapeKind::StackAlloc));
        }
        if let Some(orig) = self.origin(unwrapped, definitions, layouts) {
            return Some(orig.clone());
        }
        if Self::is_native_view_source(unwrapped, definitions, layouts) {
            return Some((Loc::default(), EscapeKind::NativeView));
        }
        None
    }

    fn origin<'s>(
        &'s self,
        value: &Expr,
        definitions: &[Definition],
        layouts: &aggregates::Layouts,
    ) -> Option<&'s (Loc, EscapeKind)> {
        if !is_ref_like_type(&value.ty, layouts) {
            return None;
        }
        match &value.kind {
            E::Load(slot) => self.origins.get(slot),
            E::Deref(inner) | E::Borrow(inner) => match &inner.kind {
                E::Load(slot) => self.origins.get(slot),
                _ => self.origin(inner, definitions, layouts),
            },
            E::Field(owner, _) => self.origin(owner, definitions, layouts),
            E::Struct(base, fields) => base
                .as_deref()
                .and_then(|b| self.origin(b, definitions, layouts))
                .or_else(|| {
                    fields
                        .iter()
                        .find_map(|(_, f)| self.origin(f, definitions, layouts))
                }),
            E::Builtin(Builtin::ViewCast, args) => args
                .first()
                .and_then(|v| self.origin(v, definitions, layouts)),
            E::Call(fn_id, args) => {
                let callee = definitions.get(*fn_id).map(|d| &d.method);
                for (arg_idx, arg) in args.iter().enumerate() {
                    if let Some(m) = callee {
                        let is_recv = m.instance && arg_idx == 0;
                        let param_idx = arg_idx.saturating_sub(usize::from(m.instance));
                        if !is_recv && m.is_scoped_param(param_idx) {
                            continue;
                        }
                    }
                    let inner = match &arg.kind {
                        E::Borrow(b) | E::Deref(b) => b.as_ref(),
                        _ => arg,
                    };
                    if let Some(orig) = self.origin(inner, definitions, layouts) {
                        return Some(orig);
                    }
                }
                None
            }
            E::Choice(_, yes, no) => self.origin(yes, definitions, layouts).or_else(|| {
                no.as_deref()
                    .and_then(|e| self.origin(e, definitions, layouts))
            }),
            E::Sequence(_, result) => self.origin(result, definitions, layouts),
            E::Assign { target, .. } => self.origin(target, definitions, layouts),
            _ => None,
        }
    }

    pub(super) fn initialize(
        &mut self,
        slot: usize,
        loc: &Loc,
        value: &Expr,
        definitions: &[Definition],
        layouts: &aggregates::Layouts,
    ) {
        let origin = match &value.kind {
            E::Builtin(Builtin::StackBytes(_), _) => Some((loc.clone(), EscapeKind::StackAlloc)),
            E::Builtin(Builtin::InlineArraySpan { .. }, args)
                if args
                    .first()
                    .is_some_and(|a| Self::is_stack_backed_inline_array(a, &self.origins)) =>
            {
                Some((loc.clone(), EscapeKind::StackAlloc))
            }
            _ if let Some(orig) = self.origin(value, definitions, layouts) => Some(orig.clone()),
            _ if Self::is_native_view_source(value, definitions, layouts) => {
                Some((loc.clone(), EscapeKind::NativeView))
            }
            _ => None,
        };
        if let Some(at) = origin {
            self.origins.insert(slot, at);
        }
    }

    pub(super) fn check_store(
        &self,
        loc: &Loc,
        target: &Expr,
        value: &Expr,
        definitions: &[Definition],
        layouts: &aggregates::Layouts,
    ) -> Result<()> {
        if let Some((origin, kind)) = self.origin(value, definitions, layouts)
            && self.origin(target, definitions, layouts).is_none()
        {
            match kind {
                EscapeKind::NativeView => bail!(
                    "{loc}: error CSXX2028: a native-backed span cannot be assigned to a wider scope\n  origin: NativeBuffer view at {origin}\n  help: initialize a new local with the view or copy its contents into the destination"
                ),
                EscapeKind::Scoped => bail!(
                    "{loc}: error CSXX2028: a scoped span or ref struct cannot be assigned to a wider scope\n  origin: scoped binding at {origin}\n  help: declare the destination local 'scoped' or copy its contents"
                ),
                EscapeKind::StackAlloc => bail!(
                    "{loc}: error CSXX2028: a stack-backed span cannot be assigned to a wider scope\n  origin: stackalloc at {origin}\n  help: initialize a new local with the view or copy its contents into the destination"
                ),
            }
        }
        if Self::is_native_view_source(value, definitions, layouts)
            && self.origin(target, definitions, layouts).is_none()
        {
            bail!(
                "{loc}: error CSXX2028: a native-backed span cannot be assigned to a wider scope\n  help: initialize a new local with the view or copy its contents into the destination"
            );
        }
        if let E::Builtin(Builtin::InlineArraySpan { .. }, args) = &value.kind
            && args
                .first()
                .is_some_and(|a| Self::is_stack_backed_inline_array(a, &self.origins))
            && self.origin(target, definitions, layouts).is_none()
        {
            bail!(
                "{loc}: error CSXX2028: a stack-backed inline array span cannot be assigned to a wider scope\n  help: initialize a new local with the view or copy its contents into the destination"
            );
        }
        Ok(())
    }

    pub(super) fn can_return(
        &self,
        loc: &Loc,
        value: &Expr,
        definitions: &[Definition],
        layouts: &aggregates::Layouts,
    ) -> Result<()> {
        if matches!(value.kind, E::Builtin(Builtin::StackBytes(_), _)) {
            bail!(
                "{loc}: error CSXX2028: returning a stack-backed span would escape the method\n  origin: stackalloc at {loc}\n  help: pass a destination buffer from the caller"
            );
        }
        if let E::Builtin(Builtin::InlineArraySpan { .. }, args) = &value.kind
            && args
                .first()
                .is_some_and(|a| Self::is_stack_backed_inline_array(a, &self.origins))
        {
            bail!(
                "{loc}: error CSXX2028: returning a span over a local inline array or fixed buffer would escape the method\n  help: pass a destination buffer from the caller"
            );
        }
        if let Some((origin, kind)) = self.origin(value, definitions, layouts) {
            match kind {
                EscapeKind::NativeView => bail!(
                    "{loc}: error CSXX2028: returning a native-backed span would escape the method\n  origin: NativeBuffer view at {origin}\n  help: pass a destination buffer from the caller"
                ),
                EscapeKind::Scoped => bail!(
                    "{loc}: error CSXX2028: returning a scoped span or ref struct would escape the method\n  origin: scoped binding at {origin}\n  help: remove 'scoped' from the parameter or pass a destination buffer"
                ),
                EscapeKind::StackAlloc => bail!(
                    "{loc}: error CSXX2028: returning a stack-backed span would escape the method\n  origin: stackalloc at {origin}\n  help: pass a destination buffer from the caller"
                ),
            }
        }
        if Self::is_native_view_source(value, definitions, layouts) {
            bail!(
                "{loc}: error CSXX2028: returning a native-backed span would escape the method\n  help: pass a destination buffer from the caller"
            );
        }
        Ok(())
    }

    fn reserve(&mut self, loc: &Loc, count: u64, width: u32) -> Result<u32> {
        let bytes = count
            .checked_mul(u64::from(width))
            .ok_or_else(|| anyhow!("{loc}: error CSXX2029: stackalloc byte count overflow"))?;
        ensure!(
            bytes <= 16 * 1024,
            "{loc}: error CSXX2029: stackalloc exceeds 16384 bytes per allocation"
        );
        let charged = bytes.max(1).next_multiple_of(16);
        ensure!(
            self.sites < 64 && charged <= 32 * 1024 - self.bytes,
            "{loc}: error CSXX2029: stackalloc frame budget exceeded (32768 bytes or 64 sites per method)"
        );
        self.bytes += charged;
        self.sites += 1;
        Ok(bytes as u32)
    }
}
