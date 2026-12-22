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
            || matches!(self, Bool | Char)
            || (matches!(self, Self::Struct(_)) && self.validation_witness())
    }

    pub(crate) fn span_width(&self) -> u32 {
        match self {
            Byte | SByte | Bool => 1,
            Short | UShort | Char => 2,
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
                "double" => Double,
                "decimal" => Decimal,
                witness if witness.starts_with('<') => Type::Struct(witness.into()),
                _ => return None,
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

pub(super) fn validate_signature(def: &Definition) -> Result<()> {
    if matches!(
        def.class.as_str(),
        stdlib::BYTE_VIEW_OPS | stdlib::MEMORY_OPS
    ) {
        return Ok(());
    }
    let method = &def.method;
    // For a definition with a return statement, diagnose at the offending
    // value after binding it so we can also point to its stack allocation.
    ensure!(
        !method.ret.contains_span_view() || (method.ret.span_view() && returns_value(&method.body)),
        "{}: error CSXX2028: returning '{}' is unsupported. Return an array or pass a destination buffer",
        method.loc,
        method.ret
    );
    for (loc, ty, _) in &method.params {
        ensure!(
            !ty.contains_span_view() || (ty.span_view() && !method.external && !method.is_async),
            "{loc}: error CSXX2028: only synchronous by-value span parameters are supported"
        );
    }
    Ok(())
}

pub(super) mod prefix;

impl Checker<'_> {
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
        let element = ty.view_element().expect("span constructor");
        match args {
            [] => Ok(Expr {
                ty,
                kind: E::Struct(None, Vec::new()),
            }),
            [source] | [source, _, _] => {
                let owner = self.value_as(source, Type::Array(Box::new(element)))?;
                let view = array_view(owner, ty);
                if args.len() == 1 {
                    Ok(view)
                } else {
                    self.slice_view(loc, view, "Slice", &args[1..])
                }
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
        let element = ty.view_element().expect("span method");
        let method = match (name, args) {
            ("IndexOfAnyInRange", [lo, hi]) if element == Byte => {
                let lo = self.value_as(lo, Byte)?;
                let hi = self.value_as(hi, Byte)?;
                return Ok(Expr {
                    ty: Int,
                    kind: E::Builtin(Builtin::ByteRange, vec![view, lo, hi]),
                });
            }
            ("IndexOf", [needle]) if element == Byte => {
                let needle = self.value_as(needle, Byte)?;
                return Ok(Expr {
                    ty: Int,
                    kind: E::Builtin(Builtin::ByteIndexOf, vec![view, needle]),
                });
            }
            ("SequenceEqual", [other]) if element == Byte => {
                let rhs = self.value_as(other, Type::Struct(stdlib::BYTE_VIEW.into()))?;
                return Ok(Expr {
                    ty: Bool,
                    kind: E::Builtin(Builtin::ByteSequenceEqual, vec![view, rhs]),
                });
            }
            ("Slice", [_]) => "Tail",
            ("Slice", [_, _]) => "Range",
            ("CopyTo" | "TryCopyTo", [dest]) => {
                let target = self.value_as(dest, self.expansion.writable_span(loc, &element)?)?;
                return Ok(Expr {
                    ty: if name == "TryCopyTo" { Bool } else { Void },
                    kind: E::Builtin(Builtin::ViewCopy, vec![view, target]),
                });
            }
            ("Fill", [_]) | ("Clear", []) if ty.writable_view() => {
                let fill = if let Some(value) = args.first() {
                    self.value_as(value, element)?
                } else {
                    Expr {
                        ty: element,
                        kind: E::Builtin(Builtin::DefaultValue, vec![]),
                    }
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
        // Share the range check. Restoring write permission is legal only
        // when the receiver was writable and the result aliases it exactly.
        let read = Type::Struct(stdlib::BYTE_VIEW.into());
        let mut operands = vec![cast_view(view, read.clone())];
        for arg in args {
            operands.push(self.value_as(arg, Int)?);
        }
        ensure!(
            signature.ret == read
                && signature
                    .params
                    .iter()
                    .map(|(_, t, _)| t)
                    .eq(operands.iter().map(|v| &v.ty)),
            "{loc}: incompatible span operation '{method}'"
        );
        Ok(cast_view(
            Expr {
                ty: read,
                kind: E::Call(*id, operands),
            },
            ty,
        ))
    }

    pub(super) fn stack_bytes(&mut self, node: &ast::Expr, ty: Type) -> Result<Expr> {
        let A::StackAlloc(element, size) = &node.kind else {
            unreachable!()
        };
        let loc = &node.loc;
        ensure!(
            !element.validation_witness() && ty.view_element().as_ref() == Some(element),
            "{loc}: error CSXX2029: use the same concrete scalar type on both sides, for example Span<int> data = stackalloc int[8]"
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
        let bytes = self.stack_budget.reserve(loc, n, element.span_width())?;
        Ok(Expr {
            ty,
            kind: E::Builtin(Builtin::StackBytes(bytes), vec![]),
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

pub(super) fn index(view: Expr, index: Expr) -> Expr {
    Expr {
        ty: view.ty.view_element().expect("span index"),
        kind: E::Index(Box::new(view), Box::new(index)),
    }
}

// A conservative sum across branches prevents lowering many small sites
// into one oversized frame. Charge one aligned slot even for an empty view.
#[derive(Default)]
pub(super) struct StackBudget {
    bytes: u64,
    sites: u32,
    // A local's escape scope is fixed at its initializer, even through
    // branches. This is a lifetime bound, not a prediction of its contents.
    origins: HashMap<usize, Loc>,
}

impl StackBudget {
    fn origin(&self, value: &Expr) -> Option<&Loc> {
        if !value.ty.span_view() {
            return None;
        }
        match &value.kind {
            E::Load(slot) => self.origins.get(slot),
            // The only functions allowed to return a view are the private
            // range helpers. Neither casts nor slicing widen the lifetime.
            E::Call(_, args) | E::Builtin(Builtin::ViewCast, args) => {
                args.first().and_then(|v| self.origin(v))
            }
            E::Choice(_, yes, no) => self
                .origin(yes)
                .or_else(|| no.as_deref().and_then(|e| self.origin(e))),
            E::Sequence(_, result) => self.origin(result),
            E::Assign { target, .. } => self.origin(target),
            _ => None,
        }
    }

    pub(super) fn initialize(&mut self, slot: usize, loc: &Loc, value: &Expr) {
        let origin = match &value.kind {
            E::Builtin(Builtin::StackBytes(_), _) => Some(loc),
            _ => self.origin(value),
        };
        if let Some(at) = origin {
            self.origins.insert(slot, at.clone());
        }
    }

    pub(super) fn check_store(&self, loc: &Loc, target: &Expr, value: &Expr) -> Result<()> {
        if let Some(origin) = self.origin(value)
            && self.origin(target).is_none()
        {
            bail!(
                "{loc}: error CSXX2028: a stack-backed span cannot be assigned to a wider scope\n  origin: stackalloc at {origin}\n  help: initialize a new local with the view or copy its contents into the destination"
            );
        }
        Ok(())
    }

    pub(super) fn return_error(&self, loc: &Loc, value: &Expr) -> anyhow::Error {
        if let Some(origin) = self.origin(value) {
            return anyhow!(
                "{loc}: error CSXX2028: returning a stack-backed span would escape the method\n  origin: stackalloc at {origin}\n  help: pass a destination buffer from the caller"
            );
        }
        anyhow!(
            "{loc}: error CSXX2028: returning a span is unsupported. Return the array and slice it in the caller"
        )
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
