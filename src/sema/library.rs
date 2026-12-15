//! Supported standard library calls. Only recognize the actual qualified names.
use super::*;
use crate::hir::Builtin as B;

impl Checker<'_> {
    pub(super) fn builtin(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Option<Expr>> {
        if crate::stdlib::collection(&self.definition.class)
            && let Some(method) = name.strip_prefix("Intrinsic.")
        {
            return self.intrinsic(loc, method, args).map(Some);
        }
        let qualified = if let Some(suffix) = name.strip_prefix("System.") {
            suffix.to_owned()
        } else if name.starts_with("File.")
            && self.definition.using_io
            && !self.symbols.keys().any(|(owner, _)| *owner == "File")
        {
            format!("IO.{name}")
        } else if (self.definition.using_system
            && !name.starts_with("IO.")
            && !self
                .symbols
                .keys()
                .any(|(owner, _)| *owner == name.split('.').next().unwrap()))
            || matches!(
                name,
                "int.Parse" | "long.Parse" | "float.Parse" | "double.Parse"
            )
        {
            name.to_owned()
        } else {
            return Ok(None);
        };
        let string = Type::String;
        let (op, ty, params) = match qualified.as_str() {
            "Console.Write"
            | "Console.WriteLine"
            | "Console.Error.Write"
            | "Console.Error.WriteLine" => {
                let newline = name.ends_with("Line");
                let stderr = name.contains(".Error.");
                ensure!(
                    args.len() == 1 || (args.is_empty() && newline),
                    "{loc}: error CSXX2008: wrong argument count for '{name}'"
                );
                let values = args
                    .iter()
                    .map(|a| self.expr(a))
                    .collect::<Result<Vec<_>>>()?;
                if let Some(v) = values.first() {
                    ensure!(
                        v.ty.printable() && v.ty != Null,
                        "{loc}: error CSXX2003: cannot print '{}'",
                        v.ty
                    );
                }
                return Ok(Some(Expr {
                    ty: Void,
                    kind: E::Builtin(B::Print { newline, stderr }, values),
                }));
            }
            "Console.ReadLine" => (B::ReadLine, string, vec![]),
            "int.Parse" | "Int32.Parse" => (B::Parse, Int, vec![string]),
            "long.Parse" | "Int64.Parse" => (B::Parse, Long, vec![string]),
            "double.Parse" | "Double.Parse" => (B::Parse, Double, vec![string]),
            "float.Parse" | "Single.Parse" => (B::Parse, Float, vec![string]),
            "IO.File.ReadAllText" => (B::ReadFile, string.clone(), vec![string]),
            "IO.File.WriteAllText" | "IO.File.AppendAllText" => (
                B::WriteFile {
                    append: name.ends_with("AppendAllText"),
                },
                Void,
                vec![string.clone(), string],
            ),
            "IO.File.Exists" => (B::FileExists, Bool, vec![string]),
            "Math.Sqrt" => (B::Sqrt, Double, vec![Double]),
            "Math.Abs" | "Math.Min" | "Math.Max" => {
                let (op, n) = match qualified.as_str() {
                    "Math.Min" => (B::Min, 2),
                    "Math.Max" => (B::Max, 2),
                    _ => (B::Abs, 1),
                };
                ensure!(
                    args.len() == n,
                    "{loc}: error CSXX2008: '{name}' expects {n} arguments"
                );
                let mut values = args
                    .iter()
                    .map(|a| self.expr(a))
                    .collect::<Result<Vec<_>>>()?;
                let ty = common_type(&values[0].ty, &values[n - 1].ty)
                    .filter(Type::numeric)
                    .ok_or_else(|| {
                        anyhow!("{loc}: error CSXX2003: '{name}' requires numeric arguments")
                    })?;
                values = values
                    .into_iter()
                    .map(|v| convert(loc, v, ty.clone()))
                    .collect::<Result<_>>()?;
                return Ok(Some(Expr {
                    ty,
                    kind: E::Builtin(op, values),
                }));
            }
            _ => return Ok(None),
        };
        ensure!(
            args.len() == params.len(),
            "{loc}: error CSXX2008: '{name}' expects {} arguments",
            params.len()
        );
        let args = args
            .iter()
            .zip(params)
            .map(|(v, ty)| convert(&v.loc, self.expr(v)?, ty))
            .collect::<Result<_>>()?;
        Ok(Some(Expr {
            ty,
            kind: E::Builtin(op, args),
        }))
    }
}
