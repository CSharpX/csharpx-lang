//! Closed, by-value, array-backed views. Only the compiler's helpers may
//! inspect the owner or manufacture a nonempty view.
use super::*;
use crate::{
    hir::{Builtin, walk::walk},
    stdlib,
};

impl Type {
    pub(crate) fn byte_view(&self) -> bool {
        matches!(self, Self::Struct(name) if name == stdlib::BYTE_VIEW)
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

    pub(crate) fn view_of(&self, source: &Type) -> bool {
        self.byte_view() && (*source == Null || matches!(source, Type::Array(t) if **t == Byte))
    }
}

pub(super) fn validate_signature(def: &Definition) -> Result<()> {
    if def.class == stdlib::BYTE_VIEW_OPS {
        return Ok(());
    }
    let method = &def.method;
    ensure!(
        !method.ret.contains_byte_view(),
        "{}: error CSXX2028: returning a ReadOnlySpan<byte> is unsupported; return the array and slice it in the caller",
        method.loc
    );
    for (loc, ty, _) in &method.params {
        ensure!(
            !ty.contains_byte_view() || (ty.byte_view() && !method.external && !method.is_async),
            "{loc}: error CSXX2028: only synchronous by-value ReadOnlySpan<byte> parameters are supported"
        );
    }
    Ok(())
}

// Until the flow checker can prove a lifetime ends before suspension,
// conservatively reject even temporary views in a suspending expression.
pub(super) fn validate_suspension(method: &Method, locals: &[Type], body: &mut Stmt) -> Result<()> {
    let mut view = locals.iter().any(Type::byte_view);
    let mut asynchronous = method.is_async;
    walk(body, &mut |expr, _| {
        view |= expr.ty.byte_view();
        asynchronous |= matches!(expr.kind, E::Builtin(Builtin::Await | Builtin::Delay, _));
    });
    ensure!(
        !view || !asynchronous,
        "{}: error CSXX2028: ReadOnlySpan<byte> is unsupported in async methods, Task.Run or code with suspension; move the view to a synchronous helper",
        method.loc
    );
    Ok(())
}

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
                bail!("{loc}: error CSXX2028: ReadOnlySpan<byte> has no accessible member '{name}'")
            }
        }
    }

    pub(super) fn view_call(&self, loc: &Loc, name: &str, args: Vec<Expr>) -> Result<Expr> {
        let Some([(id, method)]) = self
            .symbols
            .get(&(stdlib::BYTE_VIEW_OPS, name))
            .map(Vec::as_slice)
        else {
            bail!("{loc}: missing ReadOnlySpan<byte> operation '{name}'");
        };
        ensure!(
            method
                .params
                .iter()
                .map(|(_, t, _)| t)
                .eq(args.iter().map(|v| &v.ty)),
            "{loc}: incompatible ReadOnlySpan<byte> operation '{name}'"
        );
        Ok(Expr {
            ty: method.ret.clone(),
            kind: E::Call(*id, args),
        })
    }

    pub(super) fn construct_view(&mut self, loc: &Loc, args: &[ast::Expr]) -> Result<Expr> {
        if args.is_empty() {
            return Ok(Expr {
                ty: Type::Struct(stdlib::BYTE_VIEW.into()),
                kind: E::Struct(Vec::new()),
            });
        }
        let method = match args.len() {
            1 => "FromArray",
            3 => "FromRange",
            _ => bail!(
                "{loc}: error CSXX2028: expected ReadOnlySpan<byte>(byte[]) or ReadOnlySpan<byte>(byte[], int, int)"
            ),
        };
        let mut operands = vec![self.value_as(&args[0], Type::Array(Box::new(Byte)))?];
        for arg in &args[1..] {
            operands.push(self.value_as(arg, Int)?);
        }
        self.view_call(loc, method, operands)
    }

    pub(super) fn slice_view(
        &mut self,
        loc: &Loc,
        view: Expr,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let method = match (name, args.len()) {
            ("Slice", 1) => "Tail",
            ("Slice", 2) => "Range",
            _ => bail!(
                "{loc}: error CSXX2028: expected ReadOnlySpan<byte>.Slice(int) or Slice(int, int)"
            ),
        };
        let mut operands = vec![view];
        for arg in args {
            operands.push(self.value_as(arg, Int)?);
        }
        self.view_call(loc, method, operands)
    }
}
