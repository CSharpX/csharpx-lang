//! Supported standard library calls. Only recognize the actual qualified names.
use super::*;
use crate::hir::Builtin as B;

impl Checker<'_> {
    pub(super) fn string_method(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let string = Type::String;
        let (op, ty, params) = match name {
            "Trim" => (B::Trim, string, vec![]),
            "Contains" => (B::Contains, Bool, vec![string]),
            "Replace" => (B::Replace, string.clone(), vec![string.clone(), string]),
            "Split" => (
                B::Split,
                Type::Array(Box::new(string.clone())),
                vec![string],
            ),
            "Substring" => {
                ensure!(
                    (1..=2).contains(&args.len()),
                    "{loc}: error CSXX2008: 'string.Substring' expects 1 or 2 arguments"
                );
                (B::Substring, string, vec![Int; args.len()])
            }
            _ => bail!("{loc}: error CSXX2008: unknown method 'string.{name}'"),
        };
        ensure!(
            args.len() == params.len(),
            "{loc}: error CSXX2008: 'string.{name}' expects {} arguments",
            params.len()
        );
        // The receiver has already been bound. Evaluate it before the arguments,
        // including when a later argument mutates the original variable.
        let mut values = vec![receiver];
        for (arg, expected) in args.iter().zip(params) {
            values.push(self.value_as(arg, expected)?);
        }
        Ok(Expr {
            ty,
            kind: E::Builtin(op, values),
        })
    }

    pub(super) fn builtin(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Option<Expr>> {
        use crate::stdlib::{
            HTTP_CLIENT, JSON_ELEMENT, JSON_SERIALIZER, LISTENER, LISTENER_HANDLE,
            LISTENER_RESPONSE, TOKEN, TOKEN_SOURCE,
        };
        let string = Type::String;
        let handle = || Type::Class(LISTENER_HANDLE.into());
        if name == "#identity"
            && let [target] = args
        {
            let arg = self.expr(target)?;
            ensure!(
                matches!(arg.ty, Type::Class(_) | Type::String),
                "{loc}: error CSXX2025: a delegate receiver must be a reference"
            );
            return Ok(Some(Expr {
                ty: Long,
                kind: E::Builtin(B::DelegateTarget, vec![arg]),
            }));
        }
        // Generic key selectors can return references or scalar values.
        // Resolve this check after specialization, before Dictionary hashes.
        if self.definition.class == crate::stdlib::LINQ
            && name == "Intrinsic.IsNullKey"
            && let [key] = args
        {
            let key = self.expr(key)?;
            if !key.ty.reference() {
                return Ok(Some(constant(Bool, 0)));
            }
            let null = Expr {
                ty: key.ty.clone(),
                kind: E::Null,
            };
            return super::binary(loc, "==", key, null).map(Some);
        }
        let native = match (self.definition.class.as_str(), name) {
            (crate::stdlib::TASK, "Intrinsic.Delay") if args.len() == 2 => {
                Some((B::Delay, Void, vec![Int, Type::Class(TOKEN.into())]))
            }
            (crate::stdlib::TASK, "Intrinsic.Delay") => Some((B::Delay, Void, vec![Int])),
            (TOKEN_SOURCE, "Intrinsic.NewToken") => {
                Some((B::NewToken, Type::Class(TOKEN.into()), vec![]))
            }
            (TOKEN_SOURCE, "Intrinsic.Cancel") => {
                Some((B::Cancel, Void, vec![Type::Class(TOKEN.into())]))
            }
            (LISTENER, "Intrinsic.Listen") => Some((B::Listen, handle(), vec![Int])),
            (LISTENER, "Intrinsic.Port") => Some((B::ListenPort, Int, vec![handle()])),
            (LISTENER, "Intrinsic.Stop") => Some((B::ListenStop, Void, vec![handle()])),
            (LISTENER, "Intrinsic.Accept") => Some((
                B::ListenAccept,
                Type::Array(Box::new(string)),
                vec![handle(), Int],
            )),
            (LISTENER_RESPONSE, "Intrinsic.Reply") => Some((
                B::ListenReply,
                string.clone(),
                vec![handle(), string.clone(), Int, string.clone(), string],
            )),
            (HTTP_CLIENT, "Intrinsic.TakeResponse") => {
                Some((B::HttpReceive, Type::Array(Box::new(string)), vec![]))
            }
            (JSON_ELEMENT | JSON_SERIALIZER, "Intrinsic.JsonScan") => {
                Some((B::JsonScan, Type::Array(Box::new(Int)), vec![string]))
            }
            (JSON_ELEMENT | JSON_SERIALIZER, "Intrinsic.JsonText") => {
                Some((B::JsonText, string.clone(), vec![string, Int, Int, Int]))
            }
            (JSON_ELEMENT | JSON_SERIALIZER, "Intrinsic.JsonQuote") => {
                Some((B::JsonQuote, string.clone(), vec![string]))
            }
            _ => None,
        };
        if let Some((op, ty, params)) = native {
            ensure!(
                args.len() == params.len(),
                "{loc}: invalid arguments for '{name}'"
            );
            let values = args
                .iter()
                .zip(params)
                .map(|(arg, ty)| self.value_as(arg, ty))
                .collect::<Result<_>>()?;
            return Ok(Some(Expr {
                ty,
                kind: E::Builtin(op, values),
            }));
        }
        if (crate::stdlib::collection(&self.definition.class)
            || (self.definition.class == crate::stdlib::LINQ && name == "Intrinsic.Equal"))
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
                "int.Parse"
                    | "long.Parse"
                    | "float.Parse"
                    | "double.Parse"
                    | "int.TryParse"
                    | "long.TryParse"
                    | "string.CompareOrdinal"
                    | "string.Join"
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
            "string.CompareOrdinal" | "String.CompareOrdinal" => {
                (B::CompareOrdinal, Int, vec![string.clone(), string])
            }
            "string.Join" | "String.Join" => (
                B::Join,
                string.clone(),
                vec![string.clone(), Type::Array(Box::new(string))],
            ),
            "int.TryParse" | "Int32.TryParse" => (
                B::TryParse { bits: 32 },
                Bool,
                vec![string, Type::ByRef(Box::new(Int), true)],
            ),
            "long.TryParse" | "Int64.TryParse" => (
                B::TryParse { bits: 64 },
                Bool,
                vec![string, Type::ByRef(Box::new(Long), true)],
            ),
            "int.Parse" | "Int32.Parse" => (B::Parse, Int, vec![string]),
            "long.Parse" | "Int64.Parse" => (B::Parse, Long, vec![string]),
            "double.Parse" | "Double.Parse" => (B::Parse, Double, vec![string]),
            "float.Parse" | "Single.Parse" => (B::Parse, Float, vec![string]),
            method if method.starts_with("IO.File.") && method.ends_with("Async") => {
                let Some(operation) = crate::stdlib::FileOp::parse(&method["IO.File.".len()..])
                else {
                    return Ok(None);
                };
                let data = if operation.lines() {
                    Type::Array(Box::new(string.clone()))
                } else {
                    string.clone()
                };
                let mut params = vec![string];
                let output = if operation.read() {
                    data
                } else {
                    params.push(data);
                    Void
                };
                ensure!(
                    args.len() == params.len() || args.len() == params.len() + 1,
                    "{loc}: error CSXX2008: '{name}' expects {} and an optional CancellationToken",
                    if operation.read() {
                        "a path"
                    } else {
                        "a path, contents"
                    }
                );
                if args.len() > params.len() {
                    params.push(Type::Class(crate::stdlib::TOKEN.into()));
                }
                (
                    B::FileAsync(operation),
                    Type::Task(Box::new(output)),
                    params,
                )
            }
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
            .map(|(v, ty)| {
                if matches!(ty, Type::ByRef(..)) {
                    let value = self.argument(v)?;
                    self.finish_argument(v, value, &ty)
                } else {
                    self.value_as(v, ty)
                }
            })
            .collect::<Result<_>>()?;
        Ok(Some(Expr {
            ty,
            kind: E::Builtin(op, args),
        }))
    }
}
