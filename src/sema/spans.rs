//! Closed byte views over arrays or bounded stack storage. Only the compiler may
//! inspect the owner or manufacture a nonempty view.
use super::*;
use crate::{
    hir::{Builtin, walk::walk},
    stdlib,
};

impl Type {
    pub(crate) fn byte_view(&self) -> bool {
        matches!(self, Self::Struct(name) if matches!(name.as_str(), stdlib::BYTE_VIEW | stdlib::WRITABLE_VIEW))
    }

    pub(crate) fn writable_view(&self) -> bool {
        matches!(self, Self::Struct(name) if name == stdlib::WRITABLE_VIEW)
    }

    pub(crate) fn contains_byte_view(&self) -> bool {
        match self {
            Self::ByRef(t, _)
            | Self::Pointer(t)
            | Self::Annotated(t)
            | Self::Task(t)
            | Self::Matrix(t)
            | Self::Array(t) => t.contains_byte_view(),
            Self::Generic(_, args) => args.iter().any(Self::contains_byte_view),
            _ => self.byte_view(),
        }
    }

    // C# 14 prefers a read-only view when neither parameter exactly
    // matches the argument. This is distinct from implicit conversion.
    pub(crate) fn prefers_view(&self, other: &Type, source: Option<&Type>) -> Option<bool> {
        if self.byte_view() && other.byte_view() {
            return Some(!self.writable_view());
        }
        // A typed byte array uses a standard span conversion before a
        // Memory conversion. Untyped null and default have no such preference.
        if matches!(source, Some(Type::Array(t)) if **t == Byte)
            && (self.byte_view() && other.byte_memory() || self.byte_memory() && other.byte_view())
        {
            return Some(self.byte_view());
        }
        None
    }

    pub(crate) fn view_of(&self, source: &Type) -> bool {
        self.byte_view()
            && (*source == Null
                || matches!(source, Type::Array(t) if **t == Byte)
                || !self.writable_view() && source.writable_view())
    }
}

// Loading a span type in another file must not make extension methods visible here.
pub(super) fn check_extension(
    loc: &Loc,
    receiver: &Type,
    name: &str,
    qualifier: Option<&ast::Qualifier>,
) -> Result<()> {
    if matches!(name, "AsSpan" | "AsMemory")
        && matches!(receiver, Type::Array(element) if **element == Byte)
    {
        ensure!(
            matches!(qualifier, Some(ast::Qualifier::SpanExtension)),
            "{loc}: error {}: import System to use byte[].{name}()",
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
        !method.ret.contains_byte_view() || (method.ret.byte_view() && returns_value(&method.body)),
        "{}: error CSXX2028: returning '{}' is unsupported. Return an array or pass a destination buffer",
        method.loc,
        method.ret
    );
    for (loc, ty, _) in &method.params {
        ensure!(
            !ty.contains_byte_view() || (ty.byte_view() && !method.external && !method.is_async),
            "{loc}: error CSXX2028: only synchronous by-value byte view parameters are supported"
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
                bail!("{loc}: error CSXX2028: this byte view has no accessible member '{name}'")
            }
        }
    }

    pub(super) fn construct_view(
        &mut self,
        loc: &Loc,
        ty: Type,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        match args {
            [] => Ok(Expr {
                ty,
                kind: E::Struct(None, Vec::new()),
            }),
            [source] | [source, _, _] => {
                let owner = self.value_as(source, Type::Array(Box::new(Byte)))?;
                let view = array_view(owner, ty);
                if args.len() == 1 {
                    Ok(view)
                } else {
                    self.slice_view(loc, view, "Slice", &args[1..])
                }
            }
            _ => bail!(
                "{loc}: error CSXX2028: expected {}(byte[]) or {}(byte[], int, int)",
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
        let method = match (name, args) {
            ("Slice", [_]) => "Tail",
            ("Slice", [_, _]) => "Range",
            ("CopyTo" | "TryCopyTo", [dest]) => {
                let target = self.value_as(dest, Type::Struct(stdlib::WRITABLE_VIEW.into()))?;
                return Ok(Expr {
                    ty: if name == "TryCopyTo" { Bool } else { Void },
                    kind: E::Builtin(Builtin::ViewCopy, vec![view, target]),
                });
            }
            ("Fill", [_]) | ("Clear", []) if ty.writable_view() => {
                let byte = if let Some(value) = args.first() {
                    self.value_as(value, Byte)?
                } else {
                    constant(Byte, 0)
                };
                return Ok(Expr {
                    ty: Void,
                    kind: E::Builtin(Builtin::ViewFill, vec![view, byte]),
                });
            }
            ("Fill" | "Clear", _) if !ty.writable_view() => {
                bail!("{loc}: error CSXX2028: a ReadOnlySpan<byte> is read-only")
            }
            _ => bail!(
                "{loc}: error CSXX2028: expected {}.Slice(int) or Slice(int, int), CopyTo(Span<byte>) or TryCopyTo(Span<byte>){}",
                display_view(&ty),
                if ty.writable_view() {
                    ", Fill(byte) or Clear()"
                } else {
                    ""
                }
            ),
        };
        let Some([(id, signature)]) = self
            .symbols
            .get(&(stdlib::BYTE_VIEW_OPS, method))
            .map(Vec::as_slice)
        else {
            bail!("{loc}: missing byte view operation '{method}'");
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
            "{loc}: incompatible byte view operation '{method}'"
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
            *element == Byte,
            "{loc}: error CSXX2029: only stackalloc byte[N] is supported"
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
        let bytes = self.stack_budget.reserve(loc, n)?;
        Ok(Expr {
            ty,
            kind: E::Builtin(Builtin::StackBytes(bytes), vec![]),
        })
    }
}

fn display_view(ty: &Type) -> &'static str {
    if ty.writable_view() {
        "Span<byte>"
    } else {
        "ReadOnlySpan<byte>"
    }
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
        ty: Byte,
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
        if !value.ty.byte_view() {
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
            "{loc}: error CSXX2028: returning a byte view is unsupported. Return the array and slice it in the caller"
        )
    }

    fn reserve(&mut self, loc: &Loc, count: u64) -> Result<u32> {
        let bytes = count
            .checked_mul(size_of::<u8>() as u64)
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
