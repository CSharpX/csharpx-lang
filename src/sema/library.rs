//! Supported standard library calls. Only recognize the actual qualified names.
use super::*;
use crate::hir::Builtin as B;

// Only scalar array storage may be exposed as raw bytes. In particular,
// neither an unmanaged constraint nor a zero-sized GC map makes a struct
// a primitive. Resolve the element type after generic specialization.
fn buffer_array(ty: &Type, reduced: bool) -> bool {
    let (Type::Array(element) | Type::Matrix(element, _)) = ty else {
        return false;
    };
    match element.as_ref() {
        Bool
        | Char
        | SByte
        | Byte
        | Short
        | UShort
        | Int
        | UInt
        | Long
        | ULong
        | Float
        | Double
        | Type::Enum(_) => true,
        Type::Struct(name) => matches!(
            name.as_str(),
            crate::stdlib::INT_PTR | crate::stdlib::UINT_PTR
        ),
        Type::Half | Type::BFloat16 => reduced,
        _ => false,
    }
}

impl Checker<'_> {
    pub(super) fn new_string(&mut self, loc: &Loc, args: &[ast::Expr]) -> Result<Expr> {
        overloads::validate_named_call_site(args)?;
        match args.len() {
            1 => {
                let char_arr = Type::Array(Box::new(Char));
                let (ordered, prefix) =
                    self.evaluate_fixed_args("string", args, &[("value", char_arr)])?;
                let call = Expr {
                    ty: Type::String,
                    kind: E::Builtin(B::StringFromChars, ordered),
                };
                Ok(Self::with_prefix(prefix, call))
            }
            2 => {
                let (ordered, prefix) =
                    self.evaluate_fixed_args("string", args, &[("c", Char), ("count", Int)])?;
                let call = Expr {
                    ty: Type::String,
                    kind: E::Builtin(B::StringRepeatChar, ordered),
                };
                Ok(Self::with_prefix(prefix, call))
            }
            3 => {
                let char_arr = Type::Array(Box::new(Char));
                let (ordered, prefix) = self.evaluate_fixed_args(
                    "string",
                    args,
                    &[("value", char_arr), ("startIndex", Int), ("length", Int)],
                )?;
                let call = Expr {
                    ty: Type::String,
                    kind: E::Builtin(B::StringFromCharSlice, ordered),
                };
                Ok(Self::with_prefix(prefix, call))
            }
            _ => bail!(
                "{loc}: error CSXX2008: 'new string' expects (char, int), (char[]), or (char[], int, int)"
            ),
        }
    }

    fn coerce_char_or_string(&mut self, loc: &Loc, e: Expr) -> Result<Expr> {
        if e.ty == Char {
            Ok(Expr {
                ty: Type::String,
                kind: E::Builtin(B::ScalarText, vec![e]),
            })
        } else {
            self.convert(loc, e, Type::String)
        }
    }

    fn parse_string_comparison_expr(&mut self, loc: &Loc, e: Expr) -> Result<Expr> {
        if let Type::Enum(def) = &e.ty
            && def.name == crate::stdlib::STRING_COMPARISON
        {
            return enums::cast(loc, e, Int, Overflow::Unchecked);
        }
        bail!(
            "{loc}: error CSXX2003: expected 'System.StringComparison', found '{}'",
            e.ty
        )
    }

    fn parse_split_options_expr(&mut self, loc: &Loc, e: Expr) -> Result<Expr> {
        if let Type::Enum(def) = &e.ty
            && def.name == crate::stdlib::STRING_SPLIT_OPTIONS
        {
            return enums::cast(loc, e, Int, Overflow::Unchecked);
        }
        bail!(
            "{loc}: error CSXX2003: expected 'System.StringSplitOptions', found '{}'",
            e.ty
        )
    }

    fn parse_midpoint_rounding_expr(&mut self, loc: &Loc, e: Expr) -> Result<Expr> {
        if let Type::Enum(def) = &e.ty
            && def.name == crate::stdlib::MIDPOINT_ROUNDING
        {
            return enums::cast(loc, e, Int, Overflow::Unchecked);
        }
        bail!(
            "{loc}: error CSXX2003: expected 'System.MidpointRounding', found '{}'",
            e.ty
        )
    }

    pub(super) fn string_method(
        &mut self,
        loc: &Loc,
        receiver: Expr,
        name: &str,
        args: &[ast::Expr],
    ) -> Result<Expr> {
        let string = Type::String;
        match name {
            "ToUpper" | "ToUpperInvariant" | "ToLower" | "ToLowerInvariant" => {
                ensure!(
                    args.is_empty(),
                    "{loc}: error CSXX2008: 'string.{name}' expects 0 arguments"
                );
                let upper = name.starts_with("ToUpper");
                return Ok(Expr {
                    ty: string,
                    kind: E::Builtin(B::StringCase { upper }, vec![receiver]),
                });
            }
            "Trim" | "TrimStart" | "TrimEnd" => {
                let mode = match name {
                    "Trim" => 0,
                    "TrimStart" => 1,
                    _ => 2,
                };
                if args.is_empty() {
                    let op = if mode == 0 {
                        B::Trim
                    } else {
                        B::StringTrimEx { mode }
                    };
                    return Ok(Expr {
                        ty: string,
                        kind: E::Builtin(op, vec![receiver]),
                    });
                }
                if args.len() == 1 && !matches!(args[0].qualifier, Some(ast::Qualifier::Collection))
                {
                    let probe = self.expr(&args[0])?;
                    if probe.ty == Char {
                        let mut steps = Vec::new();
                        let rec = self.hoist_value(loc, receiver, &mut steps);
                        let c0 = self.hoist_value(&args[0].loc, probe, &mut steps);
                        return Ok(Self::with_prefix(
                            Self::chain_steps(steps),
                            Expr {
                                ty: string,
                                kind: E::Builtin(B::StringTrimEx { mode }, vec![rec, c0]),
                            },
                        ));
                    }
                    ensure!(
                        probe.ty == Null
                            || matches!(&probe.ty, Type::Array(elem) if **elem == Char),
                        "{}: error CSXX2008: no overload of 'string.{name}' accepts argument of type '{}'",
                        args[0].loc,
                        probe.ty
                    );
                    let char_arr_ty = Type::Array(Box::new(Char));
                    let arr_expr = self.convert(&args[0].loc, probe, char_arr_ty)?;
                    let mut steps = Vec::new();
                    let rec = self.hoist_value(loc, receiver, &mut steps);
                    return Ok(Self::with_prefix(
                        Self::chain_steps(steps),
                        Expr {
                            ty: string,
                            kind: E::Builtin(B::StringTrimEx { mode }, vec![rec, arr_expr]),
                        },
                    ));
                }
                let char_arr_ty = Type::Array(Box::new(Char));
                let mut steps = Vec::new();
                let rec = self.hoist_value(loc, receiver, &mut steps);
                let arr_expr = if args.len() == 1 {
                    self.value_as(&args[0], char_arr_ty)?
                } else {
                    ensure!(
                        args.iter().all(|a| a.label.is_none()),
                        "{loc}: error CSXX2008: 'string.{name}' params char[] arguments must be positional"
                    );
                    let mut chars = Vec::with_capacity(args.len());
                    for a in args {
                        chars.push(self.value_as(a, Char)?);
                    }
                    Expr {
                        ty: char_arr_ty,
                        kind: E::Array(Box::new(constant(Int, chars.len() as i64)), chars),
                    }
                };
                return Ok(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty: string,
                        kind: E::Builtin(B::StringTrimEx { mode }, vec![rec, arr_expr]),
                    },
                ));
            }
            "PadLeft" | "PadRight" => {
                ensure!(
                    (1..=2).contains(&args.len()),
                    "{loc}: error CSXX2008: 'string.{name}' expects 1 or 2 arguments"
                );
                let right = name == "PadRight";
                let callee = format!("string.{name}");
                let params: Vec<(&str, Type)> = if args.len() == 1 {
                    vec![("totalWidth", Int)]
                } else {
                    vec![("totalWidth", Int), ("paddingChar", Char)]
                };
                let (mut ordered, prefix) = self.evaluate_fixed_args(&callee, args, &params)?;
                if ordered.len() == 1 {
                    ordered.push(constant(Char, i64::from(b' ')));
                }
                let mut steps = Vec::new();
                let rec = if prefix.is_some() {
                    self.hoist_value(loc, receiver, &mut steps)
                } else {
                    receiver
                };
                if let Some(p) = prefix {
                    steps.push(p);
                }
                let mut vals = vec![rec];
                vals.extend(ordered);
                return Ok(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty: string,
                        kind: E::Builtin(B::StringPad { right }, vals),
                    },
                ));
            }
            "StartsWith" | "EndsWith" | "Contains" => {
                ensure!(
                    (1..=2).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: 'string.{name}' expects 1 or 2 positional arguments"
                );
                let mut steps = Vec::new();
                let rec = self.hoist_value(loc, receiver, &mut steps);
                let raw0 = self.expr(&args[0])?;
                if args.len() == 1 {
                    if raw0.ty == Char {
                        let s0 = self.coerce_char_or_string(&args[0].loc, raw0)?;
                        let op = match name {
                            "StartsWith" => B::StartsWith,
                            "EndsWith" => B::EndsWith,
                            _ => B::Contains,
                        };
                        return Ok(Self::with_prefix(
                            Self::chain_steps(steps),
                            Expr {
                                ty: Bool,
                                kind: E::Builtin(op, vec![rec, s0]),
                            },
                        ));
                    }
                    let s0 = self.convert(&args[0].loc, raw0, Type::String)?;
                    let op = match name {
                        "StartsWith" => B::StartsWith,
                        "EndsWith" => B::EndsWith,
                        _ => B::Contains,
                    };
                    return Ok(Self::with_prefix(
                        Self::chain_steps(steps),
                        Expr {
                            ty: Bool,
                            kind: E::Builtin(op, vec![rec, s0]),
                        },
                    ));
                }
                let s0 = self.coerce_char_or_string(&args[0].loc, raw0)?;
                let raw1 = self.expr(&args[1])?;
                let comp = self.parse_string_comparison_expr(&args[1].loc, raw1)?;
                let op_code = match name {
                    "StartsWith" => 2,
                    "EndsWith" => 3,
                    _ => 4,
                };
                return Ok(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty: Bool,
                        kind: E::Builtin(
                            B::StringSearchEx { op: op_code },
                            vec![rec, s0, constant(Int, 0), constant(Int, 0), comp],
                        ),
                    },
                ));
            }
            "Equals" => {
                ensure!(
                    (1..=2).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: 'string.Equals' expects 1 or 2 arguments"
                );
                let mut steps = Vec::new();
                let rec = self.hoist_value(loc, receiver, &mut steps);
                let other = self.value_as(&args[0], Type::String)?;
                let comp = if args.len() == 2 {
                    let raw1 = self.expr(&args[1])?;
                    self.parse_string_comparison_expr(&args[1].loc, raw1)?
                } else {
                    constant(Int, 4)
                };
                // Instance string.Equals checks that the receiver is non-null.
                steps.push(Expr {
                    ty: Int,
                    kind: E::Length(Box::new(rec.clone())),
                });
                return Ok(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty: Bool,
                        kind: E::Builtin(
                            B::StringSearchEx { op: 5 },
                            vec![rec, other, constant(Int, 0), constant(Int, 0), comp],
                        ),
                    },
                ));
            }
            "IndexOf" | "LastIndexOf" => {
                ensure!(
                    (1..=3).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: 'string.{name}' expects 1 to 3 positional arguments"
                );
                let is_last = name == "LastIndexOf";
                let op_code = u8::from(is_last);
                let mut steps = Vec::new();
                let rec = self.hoist_value(loc, receiver, &mut steps);
                let raw0 = self.expr(&args[0])?;
                if args.len() == 1 && !is_last && raw0.ty != Char {
                    let s0 = self.convert(&args[0].loc, raw0, Type::String)?;
                    return Ok(Self::with_prefix(
                        Self::chain_steps(steps),
                        Expr {
                            ty: Int,
                            kind: E::Builtin(B::StringIndexOf, vec![rec, s0]),
                        },
                    ));
                }
                let needle = self.coerce_char_or_string(&args[0].loc, raw0)?;
                let (start_expr, has_start, comp_expr) = match args.len() {
                    1 => (constant(Int, 0), constant(Int, 0), constant(Int, 4)),
                    2 => {
                        let raw1 = self.expr(&args[1])?;
                        if matches!(&raw1.ty, Type::Enum(d) if d.name == crate::stdlib::STRING_COMPARISON)
                        {
                            let comp = self.parse_string_comparison_expr(&args[1].loc, raw1)?;
                            (constant(Int, 0), constant(Int, 0), comp)
                        } else {
                            let st = self.convert(&args[1].loc, raw1, Int)?;
                            (st, constant(Int, 1), constant(Int, 4))
                        }
                    }
                    _ => {
                        let st = self.value_as(&args[1], Int)?;
                        let raw2 = self.expr(&args[2])?;
                        let comp = self.parse_string_comparison_expr(&args[2].loc, raw2)?;
                        (st, constant(Int, 1), comp)
                    }
                };
                return Ok(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty: Int,
                        kind: E::Builtin(
                            B::StringSearchEx { op: op_code },
                            vec![rec, needle, start_expr, has_start, comp_expr],
                        ),
                    },
                ));
            }
            "Replace" => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: 'string.Replace' expects 2 arguments"
                );
                if args.iter().all(|a| a.label.is_none()) {
                    let probe = self.expr(&args[0])?;
                    if probe.ty == Char {
                        let mut steps = Vec::new();
                        let rec = self.hoist_value(loc, receiver, &mut steps);
                        let old_c = self.hoist_value(&args[0].loc, probe, &mut steps);
                        let new_c = self.value_as(&args[1], Char)?;
                        return Ok(Self::with_prefix(
                            Self::chain_steps(steps),
                            Expr {
                                ty: string,
                                kind: E::Builtin(B::StringEdit { op: 2 }, vec![rec, old_c, new_c]),
                            },
                        ));
                    }
                }
            }
            "Insert" => {
                ensure!(
                    args.len() == 2,
                    "{loc}: error CSXX2008: 'string.Insert' expects 2 arguments"
                );
                let (ordered, prefix) = self.evaluate_fixed_args(
                    "string.Insert",
                    args,
                    &[("startIndex", Int), ("value", string.clone())],
                )?;
                let mut steps = Vec::new();
                let rec = if prefix.is_some() {
                    self.hoist_value(loc, receiver, &mut steps)
                } else {
                    receiver
                };
                if let Some(p) = prefix {
                    steps.push(p);
                }
                let mut vals = vec![rec];
                vals.extend(ordered);
                return Ok(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty: string,
                        kind: E::Builtin(B::StringEdit { op: 0 }, vals),
                    },
                ));
            }
            "Remove" => {
                ensure!(
                    (1..=2).contains(&args.len()),
                    "{loc}: error CSXX2008: 'string.Remove' expects 1 or 2 arguments"
                );
                let params: Vec<(&str, Type)> = if args.len() == 1 {
                    vec![("startIndex", Int)]
                } else {
                    vec![("startIndex", Int), ("count", Int)]
                };
                let (ordered, prefix) = self.evaluate_fixed_args("string.Remove", args, &params)?;
                let mut steps = Vec::new();
                let rec = if prefix.is_some() {
                    self.hoist_value(loc, receiver, &mut steps)
                } else {
                    receiver
                };
                if let Some(p) = prefix {
                    steps.push(p);
                }
                let mut vals = vec![rec];
                vals.extend(ordered);
                return Ok(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty: string,
                        kind: E::Builtin(B::StringEdit { op: 1 }, vals),
                    },
                ));
            }
            "Split" => {
                let res_ty = Type::Array(Box::new(Type::String));
                if args.is_empty() {
                    return Ok(Expr {
                        ty: res_ty,
                        kind: E::Builtin(
                            B::StringSplitEx,
                            vec![
                                receiver,
                                Expr {
                                    ty: Type::Array(Box::new(Char)),
                                    kind: E::Null,
                                },
                                constant(Int, 1),
                                constant(Int, 0),
                            ],
                        ),
                    });
                }
                ensure!(
                    (1..=2).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: 'string.Split' expects 0 to 2 positional arguments"
                );
                let sep = if matches!(args[0].qualifier, Some(ast::Qualifier::Collection)) {
                    self.value_as(&args[0], Type::Array(Box::new(Char)))?
                } else {
                    self.expr(&args[0])?
                };
                if args.len() == 1 && sep.ty == Type::String {
                    return Ok(Expr {
                        ty: res_ty,
                        kind: E::Builtin(B::Split, vec![receiver, sep]),
                    });
                }
                let mut steps = Vec::new();
                let rec = self.hoist_value(loc, receiver, &mut steps);
                if args.len() == 1 && sep.ty == Null {
                    return Ok(Self::with_prefix(
                        Self::chain_steps(steps),
                        Expr {
                            ty: res_ty,
                            kind: E::Builtin(
                                B::StringSplitEx,
                                vec![
                                    rec,
                                    Expr {
                                        ty: Type::Array(Box::new(Char)),
                                        kind: E::Null,
                                    },
                                    constant(Int, 1),
                                    constant(Int, 0),
                                ],
                            ),
                        },
                    ));
                }
                let (seps_arr, is_chars) = match &sep.ty {
                    Char => (
                        Expr {
                            ty: Type::Array(Box::new(Char)),
                            kind: E::Array(Box::new(constant(Int, 1)), vec![sep]),
                        },
                        1,
                    ),
                    Type::String => (
                        Expr {
                            ty: Type::Array(Box::new(Type::String)),
                            kind: E::Array(Box::new(constant(Int, 1)), vec![sep]),
                        },
                        0,
                    ),
                    Type::Array(elem) if **elem == Char => (sep, 1),
                    Type::Array(elem) if **elem == Type::String => (sep, 0),
                    Null => (
                        Expr {
                            ty: Type::Array(Box::new(Char)),
                            kind: E::Null,
                        },
                        1,
                    ),
                    other => bail!(
                        "{}: error CSXX2003: invalid 'string.Split' separator type '{other}'",
                        args[0].loc
                    ),
                };
                let opts = if args.len() == 2 {
                    let seps_hoisted = self.hoist_value(&args[0].loc, seps_arr, &mut steps);
                    let raw_opt = self.expr(&args[1])?;
                    let opt_i = self.parse_split_options_expr(&args[1].loc, raw_opt)?;
                    return Ok(Self::with_prefix(
                        Self::chain_steps(steps),
                        Expr {
                            ty: res_ty,
                            kind: E::Builtin(
                                B::StringSplitEx,
                                vec![rec, seps_hoisted, constant(Int, is_chars), opt_i],
                            ),
                        },
                    ));
                } else {
                    constant(Int, 0)
                };
                return Ok(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty: res_ty,
                        kind: E::Builtin(
                            B::StringSplitEx,
                            vec![rec, seps_arr, constant(Int, is_chars), opts],
                        ),
                    },
                ));
            }
            _ => {}
        }
        let (op, ty, params): (B, Type, Vec<(&str, Type)>) = match name {
            "Replace" => (
                B::Replace,
                string.clone(),
                vec![("oldValue", string.clone()), ("newValue", string)],
            ),
            "ToCharArray" => (B::StringToCharArray, Type::Array(Box::new(Char)), vec![]),
            "Substring" => {
                ensure!(
                    (1..=2).contains(&args.len()),
                    "{loc}: error CSXX2008: 'string.Substring' expects 1 or 2 arguments"
                );
                let p = if args.len() == 1 {
                    vec![("startIndex", Int)]
                } else {
                    vec![("startIndex", Int), ("length", Int)]
                };
                (B::Substring, string, p)
            }
            _ => bail!("{loc}: error CSXX2008: unknown method 'string.{name}'"),
        };
        ensure!(
            args.len() == params.len(),
            "{loc}: error CSXX2008: 'string.{name}' expects {} arguments",
            params.len()
        );
        let callee = format!("string.{name}");
        let (ordered_args, arg_prefix) = self.evaluate_fixed_args(&callee, args, &params)?;
        // The receiver has already been bound. Evaluate it before the arguments,
        // including when a later argument mutates the original variable.
        let mut steps = Vec::new();
        let receiver = if arg_prefix.is_some() {
            self.hoist_value(loc, receiver, &mut steps)
        } else {
            receiver
        };
        if let Some(p) = arg_prefix {
            steps.push(p);
        }
        let mut values = vec![receiver];
        values.extend(ordered_args);
        let call = Expr {
            ty,
            kind: E::Builtin(op, values),
        };
        Ok(Self::with_prefix(Self::chain_steps(steps), call))
    }

    pub(super) fn builtin(
        &mut self,
        loc: &Loc,
        name: &str,
        args: &[ast::Expr],
        imported: bool,
    ) -> Result<Option<Expr>> {
        use crate::stdlib::{
            HTTP_CLIENT, JSON_ELEMENT, JSON_SERIALIZER, LISTENER, LISTENER_HANDLE,
            LISTENER_RESPONSE, TOKEN, TOKEN_SOURCE,
        };
        let string = Type::String;
        let handle = || Type::Class(LISTENER_HANDLE.into());
        if name == "#formatNumber"
            && let [value, format] = args
        {
            let receiver = self.expr(value)?;
            let fixed_or_grouped = matches!(
                &format.kind,
                ast::ExprKind::String(s) if s.starts_with(['N', 'n', 'F', 'f'])
            );
            let general =
                matches!(&format.kind, ast::ExprKind::String(s) if s.starts_with(['G', 'g']));
            ensure!(
                receiver.ty.integral()
                    || (receiver.ty.reduced_float() && (fixed_or_grouped || general))
                    || (fixed_or_grouped && (receiver.ty.floating() || receiver.ty == Decimal))
                    || (general && receiver.ty == Decimal),
                "{loc}: error CSXX2007: interpolation format requires {}, found '{}'",
                if fixed_or_grouped {
                    "a numeric value"
                } else {
                    "an integer"
                },
                receiver.ty
            );
            return self
                .invoke(
                    loc,
                    receiver,
                    "ToString",
                    std::slice::from_ref(format),
                    false,
                    None,
                )
                .map(Some);
        }
        if name == "#align"
            && let [value, width] = args
        {
            let value = self.expr(value)?;
            let value = match self.format_to_string(loc, value)? {
                Ok(formatted) => formatted,
                Err(raw) => raw,
            };
            ensure!(
                value.ty.printable(),
                "{loc}: error CSXX2007: cannot interpolate a value of type '{}'",
                value.ty
            );
            let width = self.expr(width)?;
            let (SByte | Byte | Short | UShort | Int, E::Const(width)) = (width.ty, width.kind)
            else {
                bail!("{loc}: error CSXX2009: interpolation alignment must be a constant int");
            };
            ensure!(
                (-32767..=32767).contains(&width),
                "{loc}: error CSXX2009: interpolation alignment must be between -32767 and 32767"
            );
            let op = if width == 0 {
                B::ScalarText
            } else {
                B::Align(width as i32)
            };
            return Ok(Some(Expr {
                ty: string,
                kind: E::Builtin(op, vec![value]),
            }));
        }
        if name == "#recordValue"
            && let [field] = args
        {
            let value = self.expr(field)?;
            return self.record_value(loc, value).map(Some);
        }
        if name == "#recordHash" {
            return self.intrinsic(loc, "Hash", args).map(Some);
        }
        if name == "#referenceEquals" {
            ensure!(
                args.len() == 2,
                "{loc}: error CSXX2003: ReferenceEquals requires two arguments"
            );
            let mut values = Vec::with_capacity(2);
            for arg in args {
                let mut value = self.expr(arg)?;
                if self.boxable(&value.ty) {
                    value =
                        self.convert_scalar(loc, value, Type::Class(crate::stdlib::OBJECT.into()))?;
                }
                ensure!(
                    value.ty.reference() || value.ty == Type::Null,
                    "{loc}: error CSXX2003: ReferenceEquals expects references. Cannot box '{}'",
                    value.ty
                );
                values.push(value);
            }
            return Ok(Some(Expr {
                ty: Bool,
                kind: E::Builtin(B::ReferenceEquals, values),
            }));
        }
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
            return Ok(Some(null_test(key, true)));
        }
        if crate::stdlib::is_queue(&self.definition.class)
            && let Some(op) = name.strip_prefix("Intrinsic.")
        {
            return self.queue_operation(loc, op, args).map(Some);
        }
        let bytes = || Type::Array(Box::new(Type::Byte));
        let stream = || Type::Class(crate::stdlib::STREAM_HANDLE.into());
        let cursor = || Type::Array(Box::new(Long));
        let database = || Type::Class(crate::stdlib::SQLITE_HANDLE.into());
        let postgres = || Type::Class(crate::stdlib::POSTGRES_HANDLE.into());
        let strings = || Type::Array(Box::new(Type::String));
        let status = || Type::Array(Box::new(Int));
        let def_owner = ast::struct_owner(&self.definition.class);
        let def_class = def_owner
            .as_deref()
            .unwrap_or(self.definition.class.as_str());
        let native = match (def_class, name) {
            (crate::stdlib::BUFFER, "Intrinsic.ByteLength") => {
                let array = self.expr(&args[0])?;
                let supported = buffer_array(&array.ty, false);
                return Ok(Some(Expr {
                    ty: Int,
                    kind: E::Builtin(
                        B::BufferByteLength,
                        vec![array, constant(Int, supported.into())],
                    ),
                }));
            }
            (crate::stdlib::BUFFER, "Intrinsic.BlockCopy" | "Intrinsic.BlockCopy64") => {
                let mut values = args
                    .iter()
                    .map(|a| self.expr(a))
                    .collect::<Result<Vec<_>>>()?;
                let reduced = name == "Intrinsic.BlockCopy64";
                let supported =
                    buffer_array(&values[0].ty, reduced) && buffer_array(&values[2].ty, reduced);
                values.push(constant(Int, supported.into()));
                return Ok(Some(Expr {
                    ty: Void,
                    kind: E::Builtin(B::BufferBlockCopy, values),
                }));
            }
            (crate::stdlib::BYTE_ARRAY_POOL, "Intrinsic.PoolRent") => {
                Some((B::PoolRent, bytes(), vec![Int]))
            }
            (
                crate::stdlib::BYTE_ARRAY_POOL | crate::stdlib::BYTE_MEMORY_OWNER,
                "Intrinsic.PoolReturn",
            ) => Some((B::PoolReturn, Void, vec![bytes(), Bool])),
            (
                crate::stdlib::MEMORY_OPS | crate::stdlib::STREAM | crate::stdlib::MEMORY_STREAM,
                "Intrinsic.PoolCheck",
            ) => Some((B::PoolCheck, Void, vec![bytes()])),
            (crate::stdlib::SQLITE, "Intrinsic.Open") => Some((
                B::SqliteOpen,
                database(),
                vec![string, Int, status(), strings()],
            )),
            (crate::stdlib::SQLITE, "Intrinsic.Close") => {
                Some((B::SqliteClose, Void, vec![database()]))
            }
            (crate::stdlib::SQLITE, "Intrinsic.LastInsertRowId") => {
                Some((B::SqliteLastId, Long, vec![database()]))
            }
            (crate::stdlib::SQLITE, "Intrinsic.Run") => Some((
                B::SqliteRun,
                Type::Matrix(Box::new(Type::String), 2),
                vec![database(), string, strings(), Int, status(), strings()],
            )),
            (crate::stdlib::POSTGRES, "Intrinsic.Open") => Some((
                B::PostgresOpen,
                postgres(),
                vec![string, Int, status(), strings()],
            )),
            (crate::stdlib::POSTGRES, "Intrinsic.New") => {
                Some((B::PostgresNew, postgres(), vec![]))
            }
            (crate::stdlib::POSTGRES, "Intrinsic.State") => {
                Some((B::PostgresState, Int, vec![postgres()]))
            }
            (crate::stdlib::POSTGRES, "Intrinsic.Completed") => {
                Some((B::PostgresCompleted, Type::Task(Box::new(Void)), vec![]))
            }
            (
                crate::stdlib::POSTGRES,
                "Intrinsic.Start" | "Intrinsic.Begin" | "Intrinsic.Execute" | "Intrinsic.Scalar"
                | "Intrinsic.Query",
            ) => {
                let scope = Type::Class(crate::stdlib::POSTGRES_TRANSACTION.into());
                let result = match name {
                    "Intrinsic.Begin" => scope.clone(),
                    "Intrinsic.Execute" => Int,
                    "Intrinsic.Scalar" => Type::String,
                    "Intrinsic.Query" => Type::Matrix(Box::new(Type::String), 2),
                    _ => Void,
                };
                Some((
                    B::PostgresAsync,
                    Type::Task(Box::new(result)),
                    vec![
                        postgres(),
                        Int,
                        string,
                        strings(),
                        Int,
                        Int,
                        Type::Class(TOKEN.into()),
                        scope,
                    ],
                ))
            }
            (crate::stdlib::POSTGRES, "Intrinsic.Close") => {
                Some((B::PostgresClose, Void, vec![postgres()]))
            }
            (crate::stdlib::POSTGRES, "Intrinsic.ClearPool") => {
                Some((B::PostgresClearPool, Bool, vec![]))
            }
            (crate::stdlib::POSTGRES, "Intrinsic.Run") => Some((
                B::PostgresRun,
                Type::Matrix(Box::new(Type::String), 2),
                vec![postgres(), string, strings(), Int, status(), strings()],
            )),
            (crate::stdlib::STREAM, "Intrinsic.Busy") => {
                Some((B::StreamBusy, Bool, vec![cursor()]))
            }
            (crate::stdlib::STREAM, "Intrinsic.Completed" | "Intrinsic.CompletedRead") => Some((
                B::StreamCompleted,
                Type::Task(Box::new(if name.ends_with("Read") { Int } else { Void })),
                vec![Int, Type::Class(TOKEN.into())],
            )),
            (crate::stdlib::STREAM, "Intrinsic.Transfer" | "Intrinsic.TransferRead") => Some((
                B::StreamTransfer,
                Type::Task(Box::new(if name.ends_with("Read") { Int } else { Void })),
                vec![
                    Int,
                    stream(),
                    cursor(),
                    bytes(),
                    stream(),
                    cursor(),
                    bytes(),
                    Int,
                    Int,
                    Type::Class(TOKEN.into()),
                ],
            )),
            (crate::stdlib::FILE_STREAM, "Intrinsic.Open") => {
                Some((B::StreamOpen, stream(), vec![string, Int]))
            }
            (crate::stdlib::FILE_STREAM, "Intrinsic.Length") => {
                Some((B::StreamLength, Long, vec![stream()]))
            }
            (crate::stdlib::FILE_STREAM, "Intrinsic.Read") => {
                Some((B::StreamRead, Int, vec![stream(), bytes(), Int, Int, Long]))
            }
            (crate::stdlib::FILE_STREAM, "Intrinsic.Write") => Some((
                B::StreamWrite,
                Void,
                vec![stream(), bytes(), Int, Int, Long],
            )),
            (crate::stdlib::FILE_STREAM, "Intrinsic.Flush") => {
                Some((B::StreamFlush, Void, vec![stream()]))
            }
            (crate::stdlib::FILE_STREAM, "Intrinsic.Sync") => {
                Some((B::StreamSync, Void, vec![stream()]))
            }
            (crate::stdlib::FILE_STREAM, "Intrinsic.Close") => {
                Some((B::StreamClose, Void, vec![stream()]))
            }
            (crate::stdlib::FILE_STREAM, "Intrinsic.Lock") => {
                Some((B::StreamLock, Void, vec![stream(), Long, Long, Bool]))
            }
            (crate::stdlib::MEMORY_STREAM | crate::stdlib::STREAM, "Intrinsic.Copy") => {
                Some((B::CopyBytes, Void, vec![bytes(), Int, bytes(), Int, Int]))
            }
            (crate::stdlib::TASK, "Intrinsic.CompletedTask") => {
                Some((B::TaskCompleted, Type::Task(Box::new(Void)), vec![]))
            }
            (crate::stdlib::TASK, "Intrinsic.Faulted") => Some((
                B::TaskFaulted,
                self.definition.method.ret.clone(),
                vec![Type::Class(crate::stdlib::EXCEPTION.into())],
            )),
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
            (LISTENER, "Intrinsic.ListenV2") => Some((
                B::ListenV2,
                handle(),
                vec![
                    Int,
                    Int,
                    Int,
                    Int,
                    Int,
                    Int,
                    Long,
                    Int,
                    Int,
                    Type::String,
                    Type::String,
                    Type::String,
                ],
            )),
            (LISTENER, "Intrinsic.Listen") => Some((
                B::Listen,
                handle(),
                vec![
                    Int,
                    Int,
                    Int,
                    Int,
                    Int,
                    Int,
                    Int,
                    Type::String,
                    Type::String,
                    Type::String,
                ],
            )),
            (LISTENER, "Intrinsic.Signal") => Some((B::ListenSignal, Bool, vec![Int])),
            (LISTENER, "Intrinsic.BeginDrain") => Some((B::ListenDrain, Void, vec![handle()])),
            (LISTENER, "Intrinsic.Buffered") => Some((B::ListenBuffered, Int, vec![handle()])),
            (LISTENER, "Intrinsic.EnableTls") => Some((
                B::ListenTls,
                Bool,
                vec![handle(), Type::String, Type::String],
            )),
            (LISTENER, "Intrinsic.Port") => Some((B::ListenPort, Int, vec![handle()])),
            (LISTENER, "Intrinsic.Stop") => Some((B::ListenStop, Void, vec![handle()])),
            (LISTENER, "Intrinsic.Accept") => Some((
                B::ListenAccept,
                handle(),
                vec![handle(), Int, Type::Array(Box::new(string))],
            )),
            (LISTENER, "Intrinsic.TakeRequest") => Some((
                B::ListenTakeRequest,
                handle(),
                vec![handle(), Type::Array(Box::new(string))],
            )),
            (crate::stdlib::LISTENER_CONTEXT, "Intrinsic.TakeRawBody") => {
                Some((B::ListenTakeRawBody, bytes(), vec![handle()]))
            }
            (crate::stdlib::LISTENER_CONTEXT, "Intrinsic.TakeHeaders") => {
                Some((B::ListenTakeHeaders, strings(), vec![handle()]))
            }
            ("System.Net.HttpListenerRequest", "Intrinsic.Bearer") => {
                Some((B::ListenBearer, Int, vec![string; 2]))
            }
            (crate::stdlib::JWT, "Intrinsic.Verify") => {
                Some((B::JwtVerify, Long, vec![string.clone(), string, strings()]))
            }
            (crate::stdlib::JWT, "Intrinsic.ValidText") => {
                Some((B::JwtText, Int, vec![string, Int]))
            }
            (crate::stdlib::STOPWATCH, "Intrinsic.GetTimestamp") => {
                Some((B::Timestamp, Long, vec![]))
            }
            (crate::stdlib::RATE_LIMIT, "Intrinsic.Now") => Some((B::RateClock, Long, vec![])),
            (LISTENER_RESPONSE, "Intrinsic.ReplyAsync") => Some((
                B::ListenReplyAsync,
                Type::Task(Box::new(Void)),
                vec![
                    handle(),
                    handle(),
                    Int,
                    string.clone(),
                    string,
                    Int,
                    Type::Class(TOKEN.into()),
                ],
            )),
            (LISTENER_RESPONSE, "Intrinsic.Reply") => Some((
                B::ListenReply,
                string.clone(),
                vec![handle(), handle(), Int, string.clone(), string, Int],
            )),
            (LISTENER_RESPONSE, "Intrinsic.ReplyBytes") => Some((
                B::ListenReplyBytes,
                string.clone(),
                vec![
                    handle(),
                    handle(),
                    Int,
                    string.clone(),
                    bytes(),
                    string,
                    Int,
                ],
            )),
            (LISTENER_RESPONSE, "Intrinsic.ReplyBytesAsync") => Some((
                B::ListenReplyBytesAsync,
                Type::Task(Box::new(Void)),
                vec![
                    handle(),
                    handle(),
                    Int,
                    string.clone(),
                    bytes(),
                    string,
                    Int,
                    Type::Class(TOKEN.into()),
                ],
            )),
            (
                LISTENER_RESPONSE
                | crate::stdlib::EVENT_STREAM
                | crate::stdlib::RESPONSE_STREAM
                | crate::stdlib::WEBSOCKET,
                "Intrinsic.StreamChunk",
            ) => Some((
                B::ListenStreamChunk,
                string,
                vec![handle(), handle(), bytes(), Bool],
            )),
            (
                crate::stdlib::EVENT_STREAM
                | crate::stdlib::RESPONSE_STREAM
                | crate::stdlib::WEBSOCKET,
                "Intrinsic.StreamChunkAsync",
            ) => Some((
                B::ListenStreamChunkAsync,
                Type::Task(Box::new(Void)),
                vec![handle(), handle(), bytes(), Bool, Type::Class(TOKEN.into())],
            )),
            (
                LISTENER_RESPONSE,
                "Intrinsic.StartEventStreamAsync"
                | "Intrinsic.StartResponseStreamAsync"
                | "Intrinsic.StartWebSocketAsync",
            ) => {
                let target = if name == "Intrinsic.StartEventStreamAsync" {
                    Type::Class(crate::stdlib::EVENT_STREAM.into())
                } else if name == "Intrinsic.StartResponseStreamAsync" {
                    Type::Class(crate::stdlib::RESPONSE_STREAM.into())
                } else {
                    Type::Class(crate::stdlib::WEBSOCKET.into())
                };
                Some((
                    B::ListenStreamStartAsync,
                    Type::Task(Box::new(target.clone())),
                    vec![handle(), handle(), bytes(), target],
                ))
            }
            (LISTENER_RESPONSE, "Intrinsic.SendFileAsync") => Some((
                B::ListenSendFileAsync,
                Type::Task(Box::new(Void)),
                vec![
                    handle(),
                    handle(),
                    bytes(),
                    string.clone(),
                    Long,
                    Type::Class(TOKEN.into()),
                ],
            )),
            (LISTENER_RESPONSE, "Intrinsic.WsAcceptKey") => {
                Some((B::ListenWsKey, string.clone(), vec![string]))
            }
            (
                crate::stdlib::EVENT_STREAM
                | crate::stdlib::RESPONSE_STREAM
                | crate::stdlib::WEBSOCKET,
                "Intrinsic.CloseConnection",
            ) => Some((B::ListenCloseConn, Void, vec![handle(), handle()])),
            (
                crate::stdlib::EVENT_STREAM
                | crate::stdlib::RESPONSE_STREAM
                | crate::stdlib::WEBSOCKET,
                "Intrinsic.IsOpen",
            ) => Some((B::ListenIsOpen, Bool, vec![handle(), handle()])),
            (crate::stdlib::WEBSOCKET, "Intrinsic.WsReceive") => {
                Some((B::ListenWsRecv, bytes(), vec![handle(), handle()]))
            }
            (crate::stdlib::WEBSOCKET, "Intrinsic.WsReceiveAsync") => Some((
                B::ListenWsRecvAsync,
                Type::Task(Box::new(Type::Class(
                    crate::stdlib::WEBSOCKET_MESSAGE.into(),
                ))),
                vec![handle(), handle(), Type::Class(TOKEN.into())],
            )),
            (HTTP_CLIENT, "Intrinsic.TakeResponse") => Some((
                B::HttpReceive,
                Type::Array(Box::new(string)),
                vec![Type::ByRef(Box::new(bytes()), true)],
            )),
            (crate::stdlib::XXHASH32, "Intrinsic.XxHash32") => Some((
                B::XxHash32,
                UInt,
                vec![Type::Struct(crate::stdlib::BYTE_VIEW.into()), Int],
            )),
            (crate::stdlib::UTF8_PARSER, method) if method.starts_with("Intrinsic.Prefix") => {
                let (bits, output) = match method {
                    "Intrinsic.PrefixByte" => (8, Byte),
                    "Intrinsic.PrefixInt32" => (32, Int),
                    "Intrinsic.PrefixUInt32" => (32, UInt),
                    "Intrinsic.PrefixInt64" => (64, Long),
                    "Intrinsic.PrefixUInt64" => (64, ULong),
                    _ => bail!("{loc}: invalid UTF-8 prefix parser"),
                };
                Some((
                    B::TryParse { bits },
                    Bool,
                    vec![
                        Type::Struct(crate::stdlib::BYTE_VIEW.into()),
                        Type::ByRef(Box::new(output), true),
                        Type::ByRef(Box::new(Int), true),
                    ],
                ))
            }
            (crate::stdlib::ENCODING, "Intrinsic.DecodeUtf8") => Some((
                B::DecodeUtf8,
                string,
                vec![Type::Array(Box::new(Type::Byte)), Int, Int],
            )),
            (crate::stdlib::ENCODING, "Intrinsic.EncodeUtf8") => {
                Some((B::EncodeUtf8, bytes(), vec![string]))
            }
            (crate::stdlib::STRING_BUILDER | crate::stdlib::GUID, "Intrinsic.CharsToString") => {
                Some((
                    B::StringFromChars,
                    string,
                    vec![Type::Array(Box::new(Char))],
                ))
            }
            (
                crate::stdlib::DATE_TIME | crate::stdlib::DATE_TIME_OFFSET,
                "Intrinsic.UtcNowTicks",
            ) => Some((B::UtcNowTicks, Long, vec![])),
            (
                crate::stdlib::DATE_TIME | crate::stdlib::DATE_TIME_OFFSET,
                "Intrinsic.LocalOffsetMinutes",
            ) => Some((B::LocalOffsetMinutes, Int, vec![Long])),
            (crate::stdlib::GUID, "Intrinsic.RandomGuidBytes") => {
                Some((B::RandomGuidBytes, bytes(), vec![]))
            }
            (crate::stdlib::REGEX, "Intrinsic.Validate") => {
                Some((B::RegexValidate, Void, vec![string, Int]))
            }
            (crate::stdlib::REGEX, "Intrinsic.MatchAt") => Some((
                B::RegexMatch,
                Int,
                vec![string.clone(), Int, string, Int, status()],
            )),
            (crate::stdlib::ENVIRONMENT, "Intrinsic.GetEnv") => {
                Some((B::EnvGet, string, vec![Type::String]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.SetEnv") => {
                Some((B::EnvSet, Void, vec![Type::String, Type::String]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.GetEnvAll") => {
                Some((B::EnvAll, strings(), vec![]))
            }
            (crate::stdlib::ENVIRONMENT | crate::stdlib::DIRECTORY, "Intrinsic.GetCwd") => {
                Some((B::EnvGetCwd, string, vec![]))
            }
            (crate::stdlib::ENVIRONMENT | crate::stdlib::DIRECTORY, "Intrinsic.SetCwd") => {
                Some((B::EnvSetCwd, Void, vec![string]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.ProcessorCount") => {
                Some((B::EnvInfo(0), Int, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.ProcessId") => {
                Some((B::EnvInfo(1), Int, vec![]))
            }
            (
                crate::stdlib::ENVIRONMENT
                | crate::stdlib::PATH
                | crate::stdlib::DIRECTORY
                | crate::stdlib::FILE_INFO,
                "Intrinsic.IsWindows",
            ) => Some((B::EnvInfo(2), Bool, vec![])),
            (crate::stdlib::PATH, "Intrinsic.FullPath") => {
                Some((B::PathFull, string, vec![Type::String]))
            }
            (crate::stdlib::PATH, "Intrinsic.TempPath") => Some((B::PathTemp, string, vec![])),
            (crate::stdlib::PATH, "Intrinsic.TempFile") => Some((B::PathTempFile, string, vec![])),
            (crate::stdlib::DIRECTORY, "Intrinsic.DirExists") => {
                Some((B::DirExists, Bool, vec![Type::String]))
            }
            (crate::stdlib::DIRECTORY, "Intrinsic.DirCreate") => {
                Some((B::DirCreate, string, vec![Type::String]))
            }
            (crate::stdlib::DIRECTORY, "Intrinsic.DirDelete") => {
                Some((B::DirDelete, Void, vec![Type::String, Bool]))
            }
            (crate::stdlib::DIRECTORY, "Intrinsic.DirList") => {
                Some((B::DirList, strings(), vec![Type::String, Int]))
            }
            (crate::stdlib::DIRECTORY, "Intrinsic.FsMove") => {
                Some((B::FsMove, Void, vec![Type::String, Type::String, Bool]))
            }
            (crate::stdlib::FILE_INFO, "Intrinsic.FsStat") => Some((
                B::FsStat,
                Int,
                vec![
                    Type::String,
                    Type::ByRef(Box::new(Long), true),
                    Type::ByRef(Box::new(Long), true),
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::FILE_INFO, "Intrinsic.FsChmod") => {
                Some((B::FsChmod, Void, vec![Type::String, Int]))
            }
            (crate::stdlib::FILE_INFO | crate::stdlib::DIRECTORY, "Intrinsic.FsSymLink") => {
                Some((B::FsSymLink, Void, vec![Type::String, Type::String, Int]))
            }
            (crate::stdlib::FILE_INFO, "Intrinsic.FsReadLink") => {
                Some((B::FsReadLink, string, vec![Type::String]))
            }
            (crate::stdlib::FILE_INFO, "Intrinsic.FsHardLink") => {
                Some((B::FsHardLink, Void, vec![Type::String, Type::String]))
            }
            (crate::stdlib::MEMORY_MAPPED_FILE, "Intrinsic.MmfCreateFromFile") => {
                Some((B::MmfCreateFromFile, Long, vec![Type::String, Long, Int]))
            }
            (crate::stdlib::MEMORY_MAPPED_FILE, "Intrinsic.MmfCreateNamed") => {
                Some((B::MmfCreateNamed, Long, vec![Type::String, Long, Int]))
            }
            (crate::stdlib::MEMORY_MAPPED_FILE, "Intrinsic.MmfMapView") => Some((
                B::MmfMapView,
                Long,
                vec![
                    Long,
                    Long,
                    Long,
                    Int,
                    Type::ByRef(Box::new(Long), true),
                    Type::ByRef(Box::new(Long), true),
                    Type::ByRef(Box::new(Long), true),
                ],
            )),
            (crate::stdlib::MEMORY_MAPPED_FILE, "Intrinsic.MmfClose") => {
                Some((B::MmfClose, Void, vec![Long]))
            }
            (crate::stdlib::MMF_VIEW_ACCESSOR, "Intrinsic.MmfViewPtr") => {
                Some((B::MmfViewPtr, Type::Pointer(Box::new(Void)), vec![Long]))
            }
            (crate::stdlib::MMF_VIEW_ACCESSOR, "Intrinsic.MmfViewFlush") => {
                Some((B::MmfViewFlush, Void, vec![Long]))
            }
            (crate::stdlib::MMF_VIEW_ACCESSOR, "Intrinsic.MmfViewClose") => {
                Some((B::MmfViewClose, Void, vec![Long]))
            }
            (crate::stdlib::REGISTRY_KEY, "Intrinsic.RegOpen") => {
                Some((B::RegOpen, Long, vec![Long, Type::String, Int, Int]))
            }
            (crate::stdlib::REGISTRY_KEY, "Intrinsic.RegQuery") => Some((
                B::RegQuery,
                Int,
                vec![
                    Long,
                    Type::String,
                    strings(),
                    Type::ByRef(Box::new(Long), true),
                ],
            )),
            (crate::stdlib::REGISTRY_KEY, "Intrinsic.RegQueryBytes") => Some((
                B::RegQueryBytes,
                Type::Array(Box::new(Byte)),
                vec![Long, Type::String],
            )),
            (crate::stdlib::REGISTRY_KEY, "Intrinsic.RegSet") => Some((
                B::RegSet,
                Void,
                vec![
                    Long,
                    Type::String,
                    Int,
                    Type::String,
                    Long,
                    Type::Array(Box::new(Byte)),
                ],
            )),
            (crate::stdlib::REGISTRY_KEY, "Intrinsic.RegDeleteValue") => {
                Some((B::RegDeleteValue, Int, vec![Long, Type::String]))
            }
            (crate::stdlib::REGISTRY_KEY, "Intrinsic.RegDeleteTree") => {
                Some((B::RegDeleteTree, Int, vec![Long, Type::String]))
            }
            (crate::stdlib::REGISTRY_KEY, "Intrinsic.RegEnumNames") => {
                Some((B::RegEnumNames, strings(), vec![Long, Int]))
            }
            (crate::stdlib::REGISTRY_KEY, "Intrinsic.RegClose") => {
                Some((B::RegClose, Void, vec![Long]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.OSVersion") => {
                Some((B::EnvInfo(3), string, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.MachineName") => {
                Some((B::EnvInfo(4), string, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.TickCount64") => {
                Some((B::EnvInfo(5), Long, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.CommandLineArgs") => {
                Some((B::EnvInfo(6), strings(), vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.SystemPageSize") => {
                Some((B::EnvInfo(7), Int, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.UserName") => {
                Some((B::EnvInfo(8), string, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.ProcessPath") => {
                Some((B::EnvInfo(9), string, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.Is64Bit") => {
                Some((B::EnvInfo(10), Bool, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.Exit") => Some((B::EnvExit, Void, vec![Int])),
            (crate::stdlib::SOCKET, "Intrinsic.SocketCreate") => Some((
                B::SocketCreate,
                Long,
                vec![Int, Int, Int, Type::ByRef(Box::new(Int), true)],
            )),
            (crate::stdlib::SOCKET | crate::stdlib::TCP_LISTENER, "Intrinsic.SocketErrorText") => {
                Some((B::SocketErrorText, string, vec![Int]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketBindIp") => {
                Some((B::SocketBindIp, Int, vec![Long, Type::String, Int]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketBindUnix") => {
                Some((B::SocketBindUnix, Int, vec![Long, Type::String]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketListen") => {
                Some((B::SocketListen, Int, vec![Long, Int]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketConnectIp") => {
                Some((B::SocketConnectIp, Int, vec![Long, Type::String, Int]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketConnectUnix") => {
                Some((B::SocketConnectUnix, Int, vec![Long, Type::String]))
            }
            (crate::stdlib::SOCKET | crate::stdlib::TCP_LISTENER, "Intrinsic.SocketAccept") => {
                Some((
                    B::SocketAccept,
                    Long,
                    vec![Long, Type::ByRef(Box::new(Int), true)],
                ))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketSendArr") => Some((
                B::SocketSendArr,
                Int,
                vec![
                    Long,
                    Type::Array(Box::new(Byte)),
                    Int,
                    Int,
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::SOCKET, "Intrinsic.SocketRecvArr") => Some((
                B::SocketRecvArr,
                Int,
                vec![
                    Long,
                    Type::Array(Box::new(Byte)),
                    Int,
                    Int,
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::SOCKET, "Intrinsic.SocketSendSpan") => Some((
                B::SocketSendSpan,
                Int,
                vec![
                    Long,
                    Type::Struct(crate::stdlib::BYTE_VIEW.into()),
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::SOCKET, "Intrinsic.SocketRecvSpan") => Some((
                B::SocketRecvSpan,
                Int,
                vec![
                    Long,
                    Type::Struct(crate::stdlib::WRITABLE_VIEW.into()),
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::SOCKET, "Intrinsic.SocketSendPtr") => Some((
                B::SocketSendPtr,
                Int,
                vec![Long, Long, Int, Type::ByRef(Box::new(Int), true)],
            )),
            (crate::stdlib::SOCKET, "Intrinsic.SocketRecvPtr") => Some((
                B::SocketRecvPtr,
                Int,
                vec![Long, Long, Int, Type::ByRef(Box::new(Int), true)],
            )),
            (crate::stdlib::SOCKET, "Intrinsic.SocketSendToArr") => Some((
                B::SocketSendToArr,
                Int,
                vec![
                    Long,
                    Type::Array(Box::new(Byte)),
                    Int,
                    Int,
                    Type::String,
                    Int,
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::SOCKET, "Intrinsic.SocketRecvFromArr") => Some((
                B::SocketRecvFromArr,
                Int,
                vec![
                    Long,
                    Type::Array(Box::new(Byte)),
                    Int,
                    Int,
                    strings(),
                    Type::ByRef(Box::new(Int), true),
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::SOCKET, "Intrinsic.SocketSetOpt") => {
                Some((B::SocketSetOpt, Int, vec![Long, Int, Int]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketInfo") => {
                Some((B::SocketInfo, Int, vec![Long, Int]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketAddr") => {
                Some((B::SocketAddr, string, vec![Long, Int]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketShutdown") => {
                Some((B::SocketShutdown, Int, vec![Long, Int]))
            }
            (crate::stdlib::SOCKET, "Intrinsic.SocketClose") => {
                Some((B::SocketClose, Void, vec![Long]))
            }
            (crate::stdlib::NAMED_PIPE_SERVER, "Intrinsic.PipeCreateServer") => {
                Some((B::PipeCreateServer, Long, vec![Type::String, Int, Int]))
            }
            (crate::stdlib::NAMED_PIPE_SERVER, "Intrinsic.PipeWaitConnection") => {
                Some((B::PipeWaitConnection, Int, vec![Long]))
            }
            (crate::stdlib::NAMED_PIPE_SERVER, "Intrinsic.PipeDisconnect") => {
                Some((B::PipeDisconnect, Void, vec![Long]))
            }
            (crate::stdlib::NAMED_PIPE_CLIENT, "Intrinsic.PipeCreateClient") => Some((
                B::PipeCreateClient,
                Long,
                vec![Type::String, Type::String, Int],
            )),
            (crate::stdlib::NAMED_PIPE_CLIENT, "Intrinsic.PipeConnectClient") => {
                Some((B::PipeConnectClient, Int, vec![Long, Int]))
            }
            (
                crate::stdlib::NAMED_PIPE_SERVER | crate::stdlib::NAMED_PIPE_CLIENT,
                "Intrinsic.PipeIsConnected",
            ) => Some((B::PipeIsConnected, Int, vec![Long])),
            (
                crate::stdlib::NAMED_PIPE_SERVER | crate::stdlib::NAMED_PIPE_CLIENT,
                "Intrinsic.PipeRead",
            ) => Some((
                B::PipeRead,
                Int,
                vec![Long, Type::Array(Box::new(Byte)), Int, Int],
            )),
            (
                crate::stdlib::NAMED_PIPE_SERVER | crate::stdlib::NAMED_PIPE_CLIENT,
                "Intrinsic.PipeWrite",
            ) => Some((
                B::PipeWrite,
                Void,
                vec![Long, Type::Array(Box::new(Byte)), Int, Int],
            )),
            (
                crate::stdlib::NAMED_PIPE_SERVER | crate::stdlib::NAMED_PIPE_CLIENT,
                "Intrinsic.PipeFlush",
            ) => Some((B::PipeFlush, Void, vec![Long])),
            (
                crate::stdlib::NAMED_PIPE_SERVER | crate::stdlib::NAMED_PIPE_CLIENT,
                "Intrinsic.PipeClose",
            ) => Some((B::PipeClose, Void, vec![Long])),
            (
                crate::stdlib::OPERATING_SYSTEM | crate::stdlib::RUNTIME_INFORMATION,
                "Intrinsic.TargetOs",
            ) => Some((B::TargetInfo(0), Int, vec![])),
            (crate::stdlib::RUNTIME_INFORMATION, "Intrinsic.TargetArch") => {
                Some((B::TargetInfo(1), Int, vec![]))
            }
            (crate::stdlib::RUNTIME_INFORMATION, "Intrinsic.TargetRid") => {
                Some((B::TargetInfo(2), string, vec![]))
            }
            (crate::stdlib::RUNTIME_INFORMATION, "Intrinsic.OSDescription") => {
                Some((B::EnvInfo(3), string, vec![]))
            }
            (crate::stdlib::PROCESS, "Intrinsic.RunProcess") => Some((
                B::ProcessRun,
                Int,
                vec![string.clone(), strings(), string, strings(), strings()],
            )),
            (crate::stdlib::PROCESS, "Intrinsic.ProcStart") => Some((
                B::ProcStart,
                Long,
                vec![
                    Type::String,
                    strings(),
                    Type::String,
                    strings(),
                    Int,
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::PROCESS, "Intrinsic.ProcWriteStdin") => {
                Some((B::ProcWriteStdin, Void, vec![Long, Type::String]))
            }
            (crate::stdlib::PROCESS, "Intrinsic.ProcCloseStdin") => {
                Some((B::ProcCloseStdin, Void, vec![Long]))
            }
            (crate::stdlib::PROCESS, "Intrinsic.ProcReadArr") => Some((
                B::ProcReadArr,
                Int,
                vec![Long, Int, Type::Array(Box::new(Byte)), Int, Int],
            )),
            (crate::stdlib::PROCESS, "Intrinsic.ProcReadLine") => {
                Some((B::ProcReadLine, string, vec![Long, Int]))
            }
            (crate::stdlib::PROCESS, "Intrinsic.ProcReadToEnd") => {
                Some((B::ProcReadToEnd, string, vec![Long, Int]))
            }
            (crate::stdlib::PROCESS, "Intrinsic.ProcWait") => Some((
                B::ProcWait,
                Int,
                vec![Long, Int, Type::ByRef(Box::new(Int), true)],
            )),
            (crate::stdlib::PROCESS, "Intrinsic.ProcKill") => Some((B::ProcKill, Void, vec![Long])),
            (crate::stdlib::PROCESS, "Intrinsic.ProcKillPid") => {
                Some((B::ProcKillPid, Void, vec![Int]))
            }
            (crate::stdlib::PROCESS, "Intrinsic.ProcClose") => {
                Some((B::ProcClose, Void, vec![Long]))
            }
            (crate::stdlib::INT_PTR | crate::stdlib::UINT_PTR, "Intrinsic.PointerSize") => {
                Some((B::PointerSize, Int, vec![]))
            }
            (crate::stdlib::NATIVE_LIBRARY, "Intrinsic.Load") => {
                let throw_on_fail = matches!(args.get(1).map(|a| &a.kind), Some(A::Bool(true)));
                return Ok(Some(Expr {
                    ty: Long,
                    kind: E::Builtin(
                        B::NatLibLoad { throw_on_fail },
                        vec![self.value_as(&args[0], Type::String)?],
                    ),
                }));
            }
            (crate::stdlib::NATIVE_LIBRARY, "Intrinsic.GetExport") => {
                let throw_on_fail = matches!(args.get(2).map(|a| &a.kind), Some(A::Bool(true)));
                return Ok(Some(Expr {
                    ty: Long,
                    kind: E::Builtin(
                        B::NatLibExport { throw_on_fail },
                        vec![
                            self.value_as(&args[0], Long)?,
                            self.value_as(&args[1], Type::String)?,
                        ],
                    ),
                }));
            }
            (crate::stdlib::NATIVE_LIBRARY, "Intrinsic.Free") => {
                Some((B::NatLibFree, Void, vec![Long]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.Alloc") => {
                Some((B::MarshalAlloc, Long, vec![Long]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.FreeMem") => {
                Some((B::MarshalFree, Void, vec![Long]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.GetLastError") => {
                Some((B::MarshalGetLastError, Int, vec![]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.SetLastError") => {
                Some((B::MarshalSetLastError, Void, vec![Int]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.GetSystemError") => {
                Some((B::MarshalGetSystemError, Int, vec![]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.SetSystemError") => {
                Some((B::MarshalSetSystemError, Void, vec![Int]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.StrToUtf8") => {
                Some((B::MarshalStrToUtf8, Long, vec![Type::String]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.Utf8ToStr") => {
                Some((B::MarshalUtf8ToStr, Type::String, vec![Long, Int]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.Read") => {
                let width = match args.get(2).map(|a| &a.kind) {
                    Some(A::Integer(s)) => s.parse::<u8>().unwrap_or(0),
                    _ => 0,
                };
                return Ok(Some(Expr {
                    ty: Long,
                    kind: E::Builtin(
                        B::MarshalRead { width },
                        vec![
                            self.value_as(&args[0], Long)?,
                            self.value_as(&args[1], Int)?,
                        ],
                    ),
                }));
            }
            (crate::stdlib::MARSHAL, "Intrinsic.Write") => {
                let width = match args.get(2).map(|a| &a.kind) {
                    Some(A::Integer(s)) => s.parse::<u8>().unwrap_or(0),
                    _ => 0,
                };
                return Ok(Some(Expr {
                    ty: Void,
                    kind: E::Builtin(
                        B::MarshalWrite { width },
                        vec![
                            self.value_as(&args[0], Long)?,
                            self.value_as(&args[1], Int)?,
                            self.value_as(&args[3], Long)?,
                        ],
                    ),
                }));
            }
            (
                crate::stdlib::MARSHAL,
                "Intrinsic.CopyToPtr"
                | "Intrinsic.CopyShortsToPtr"
                | "Intrinsic.CopyUShortsToPtr"
                | "Intrinsic.CopyHalvesToPtr"
                | "Intrinsic.CopyBFloat16sToPtr"
                | "Intrinsic.CopyIntsToPtr"
                | "Intrinsic.CopyLongsToPtr"
                | "Intrinsic.CopyFloatsToPtr"
                | "Intrinsic.CopyDoublesToPtr",
            ) => {
                let elem = match name {
                    "Intrinsic.CopyShortsToPtr" => Short,
                    "Intrinsic.CopyUShortsToPtr" => UShort,
                    "Intrinsic.CopyHalvesToPtr" => Type::Half,
                    "Intrinsic.CopyBFloat16sToPtr" => Type::BFloat16,
                    "Intrinsic.CopyIntsToPtr" => Int,
                    "Intrinsic.CopyLongsToPtr" => Long,
                    "Intrinsic.CopyFloatsToPtr" => Float,
                    "Intrinsic.CopyDoublesToPtr" => Double,
                    _ => Byte,
                };
                Some((
                    B::MarshalCopyToPtr,
                    Void,
                    vec![Type::Array(Box::new(elem)), Int, Long, Int],
                ))
            }
            (
                crate::stdlib::MARSHAL,
                "Intrinsic.CopyFromPtr"
                | "Intrinsic.CopyShortsFromPtr"
                | "Intrinsic.CopyUShortsFromPtr"
                | "Intrinsic.CopyHalvesFromPtr"
                | "Intrinsic.CopyBFloat16sFromPtr"
                | "Intrinsic.CopyIntsFromPtr"
                | "Intrinsic.CopyLongsFromPtr"
                | "Intrinsic.CopyFloatsFromPtr"
                | "Intrinsic.CopyDoublesFromPtr",
            ) => {
                let elem = match name {
                    "Intrinsic.CopyShortsFromPtr" => Short,
                    "Intrinsic.CopyUShortsFromPtr" => UShort,
                    "Intrinsic.CopyHalvesFromPtr" => Type::Half,
                    "Intrinsic.CopyBFloat16sFromPtr" => Type::BFloat16,
                    "Intrinsic.CopyIntsFromPtr" => Int,
                    "Intrinsic.CopyLongsFromPtr" => Long,
                    "Intrinsic.CopyFloatsFromPtr" => Float,
                    "Intrinsic.CopyDoublesFromPtr" => Double,
                    _ => Byte,
                };
                Some((
                    B::MarshalCopyFromPtr,
                    Void,
                    vec![Long, Type::Array(Box::new(elem)), Int, Int],
                ))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.SizeOf") => {
                let sample = self.expr(&args[0])?;
                ensure!(
                    sample.ty.validation_witness()
                        || crate::native_abi::is_unmanaged_value(
                            &sample.ty,
                            self.layouts,
                            &mut HashSet::new(),
                        ),
                    "{loc}: error CSXX2011: Marshal.SizeOf requires an unmanaged value type, found '{}'",
                    sample.ty
                );
                return Ok(Some(Expr {
                    ty: Int,
                    kind: E::Builtin(B::SizeOf, vec![sample]),
                }));
            }
            (crate::stdlib::MARSHAL, "Intrinsic.StructureToPtr") => {
                let val = self.expr(&args[0])?;
                let ptr = self.value_as(&args[1], Long)?;
                ensure!(
                    val.ty.validation_witness()
                        || crate::native_abi::is_unmanaged_value(
                            &val.ty,
                            self.layouts,
                            &mut HashSet::new(),
                        ),
                    "{loc}: error CSXX2011: Marshal.StructureToPtr requires an unmanaged value type, found '{}'",
                    val.ty
                );
                return Ok(Some(Expr {
                    ty: Void,
                    kind: E::Builtin(B::StructureToPtr, vec![val, ptr]),
                }));
            }
            (crate::stdlib::MARSHAL, "Intrinsic.PtrToStructure") => {
                let ptr = self.value_as(&args[0], Long)?;
                let sample = self.expr(&args[1])?;
                ensure!(
                    sample.ty.validation_witness()
                        || crate::native_abi::is_unmanaged_value(
                            &sample.ty,
                            self.layouts,
                            &mut HashSet::new(),
                        ),
                    "{loc}: error CSXX2011: Marshal.PtrToStructure requires an unmanaged value type, found '{}'",
                    sample.ty
                );
                return Ok(Some(Expr {
                    ty: sample.ty,
                    kind: E::Builtin(B::PtrToStructure, vec![ptr]),
                }));
            }
            (crate::stdlib::MARSHAL, "Intrinsic.StrToUtf16") => {
                let bstr = matches!(args.get(1).map(|a| &a.kind), Some(A::Bool(true)));
                return Ok(Some(Expr {
                    ty: Long,
                    kind: E::Builtin(
                        B::MarshalStrToUtf16 { bstr },
                        vec![self.value_as(&args[0], Type::String)?],
                    ),
                }));
            }
            (crate::stdlib::MARSHAL, "Intrinsic.Utf16ToStr") => {
                let bstr = matches!(args.get(2).map(|a| &a.kind), Some(A::Bool(true)));
                return Ok(Some(Expr {
                    ty: Type::String,
                    kind: E::Builtin(
                        B::MarshalUtf16ToStr { bstr },
                        vec![
                            self.value_as(&args[0], Long)?,
                            self.value_as(&args[1], Int)?,
                        ],
                    ),
                }));
            }
            (crate::stdlib::MARSHAL, "Intrinsic.FreeCoTaskMem") => {
                Some((B::MarshalFreeCoTaskMem, Void, vec![Long]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.FreeBstr") => {
                Some((B::MarshalFreeBstr, Void, vec![Long]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.RawComAddRef") => {
                Some((B::ComRawAddRef, Int, vec![Long]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.RawComRelease") => {
                Some((B::ComRawRelease, Int, vec![Long]))
            }
            (crate::stdlib::MARSHAL, "Intrinsic.RawComQueryInterface") => Some((
                B::ComRawQueryInterface,
                Long,
                vec![
                    Long,
                    Type::ByRef(Box::new(Type::Struct(crate::stdlib::GUID.into())), false),
                    Type::ByRef(Box::new(Int), true),
                ],
            )),
            (crate::stdlib::MARSHAL, "Intrinsic.RegisterComFactory") => Some((
                B::ComRegisterFactory,
                Void,
                vec![Type::Struct(crate::stdlib::GUID.into()), Long],
            )),
            (crate::stdlib::NATIVE_MEMORY, "Intrinsic.Alloc") => Some((
                B::NativeMemAlloc,
                Type::Pointer(Box::new(Void)),
                vec![ULong, ULong, Bool],
            )),
            (crate::stdlib::NATIVE_MEMORY, "Intrinsic.AlignedAlloc") => Some((
                B::NativeMemAlignedAlloc,
                Type::Pointer(Box::new(Void)),
                vec![ULong, ULong],
            )),
            (crate::stdlib::NATIVE_MEMORY, "Intrinsic.Free") => {
                Some((B::NativeMemFree, Void, vec![Type::Pointer(Box::new(Void))]))
            }
            (crate::stdlib::NATIVE_MEMORY, "Intrinsic.AlignedFree") => Some((
                B::NativeMemAlignedFree,
                Void,
                vec![Type::Pointer(Box::new(Void))],
            )),
            (crate::stdlib::NATIVE_MEMORY, "Intrinsic.Clear") => Some((
                B::NativeMemClear,
                Void,
                vec![Type::Pointer(Box::new(Void)), ULong],
            )),
            (crate::stdlib::NATIVE_MEMORY, "Intrinsic.Fill") => Some((
                B::NativeMemFill,
                Void,
                vec![Type::Pointer(Box::new(Void)), ULong, Byte],
            )),
            (crate::stdlib::NATIVE_MEMORY, "Intrinsic.Copy") => Some((
                B::NativeMemCopy,
                Void,
                vec![
                    Type::Pointer(Box::new(Void)),
                    Type::Pointer(Box::new(Void)),
                    ULong,
                ],
            )),
            (crate::stdlib::NATIVE_MEMORY, "Intrinsic.SetAllocator") => Some((
                B::NativeMemSetAllocator,
                Void,
                vec![Type::Pointer(Box::new(Void)), Type::Pointer(Box::new(Void))],
            )),
            (owner, "Intrinsic.Alloc") if crate::stdlib::is_native_buffer(owner) => {
                let len = self.value_as(&args[0], Int)?;
                let sample = self.expr(&args[1])?;
                let zeroed = self.value_as(&args[2], Bool)?;
                let out_arg = self.argument(&args[3])?;
                let out_gen =
                    self.finish_argument(&args[3], out_arg, &Type::ByRef(Box::new(Long), true))?;
                return Ok(Some(Expr {
                    ty: Long,
                    kind: E::Builtin(B::NativeBufAlloc, vec![len, sample, zeroed, out_gen]),
                }));
            }
            (owner, "Intrinsic.Length") if crate::stdlib::is_native_buffer(owner) => {
                Some((B::NativeBufLength, Int, vec![Long, Long]))
            }
            (owner, "Intrinsic.IsDisposed") if crate::stdlib::is_native_buffer(owner) => {
                Some((B::NativeBufIsDisposed, Bool, vec![Long, Long]))
            }
            (owner, "Intrinsic.Clear") if crate::stdlib::is_native_buffer(owner) => {
                Some((B::NativeBufClear, Void, vec![Long, Long]))
            }
            (owner, "Intrinsic.BorrowSpan" | "Intrinsic.BorrowReadOnlySpan")
                if crate::stdlib::is_native_buffer(owner)
                    || owner == crate::stdlib::MMF_VIEW_ACCESSOR =>
            {
                Some((
                    B::NativeBufSpan,
                    self.definition.method.ret.clone(),
                    vec![Long, Long, Int, Int],
                ))
            }
            (owner, "Intrinsic.AsPointer") if crate::stdlib::is_native_buffer(owner) => Some((
                B::NativeBufPtr,
                Type::Pointer(Box::new(Void)),
                vec![Long, Long],
            )),
            (owner, "Intrinsic.Move") if crate::stdlib::is_native_buffer(owner) => {
                Some((B::NativeBufMove, Long, vec![Long, Long]))
            }
            (owner, "Intrinsic.Dispose") if crate::stdlib::is_native_buffer(owner) => {
                Some((B::NativeBufDispose, Void, vec![Long, Long]))
            }
            (owner, "Intrinsic.ArenaCreate") if owner == crate::stdlib::NATIVE_ARENA => {
                let cap = self.value_as(&args[0], Int)?;
                let out_arg = self.argument(&args[1])?;
                let out_gen =
                    self.finish_argument(&args[1], out_arg, &Type::ByRef(Box::new(Long), true))?;
                return Ok(Some(Expr {
                    ty: Long,
                    kind: E::Builtin(B::NativeArenaCreate, vec![cap, out_gen]),
                }));
            }
            (owner, "Intrinsic.ArenaIsDisposed") if owner == crate::stdlib::NATIVE_ARENA => {
                Some((B::NativeArenaIsDisposed, Bool, vec![Long, Long]))
            }
            (owner, "Intrinsic.ArenaBytesUsed") if owner == crate::stdlib::NATIVE_ARENA => {
                Some((B::NativeArenaBytesUsed, Long, vec![Long, Long]))
            }
            (owner, "Intrinsic.ArenaCapacityBytes") if owner == crate::stdlib::NATIVE_ARENA => {
                Some((B::NativeArenaCapacityBytes, Long, vec![Long, Long]))
            }
            (owner, "Intrinsic.ArenaAllocSpan") if owner == crate::stdlib::NATIVE_ARENA => {
                let h = self.value_as(&args[0], Long)?;
                let g = self.value_as(&args[1], Long)?;
                let len = self.value_as(&args[2], Int)?;
                let sample = self.expr(&args[3])?;
                ensure!(
                    self.expansion.is_valid_span_element(&sample.ty),
                    "{loc}: error CSXX2028: NativeArena.AllocSpan<{}> requires an unmanaged value type",
                    sample.ty
                );
                let zeroed = self.value_as(&args[4], Bool)?;
                return Ok(Some(Expr {
                    ty: self.definition.method.ret.clone(),
                    kind: E::Builtin(B::NativeArenaAllocSpan, vec![h, g, len, sample, zeroed]),
                }));
            }
            (owner, "Intrinsic.ArenaAllocAligned") if owner == crate::stdlib::NATIVE_ARENA => {
                Some((
                    B::NativeArenaAllocAligned,
                    Type::Pointer(Box::new(Void)),
                    vec![Long, Long, Int, Int, Bool],
                ))
            }
            (owner, "Intrinsic.ArenaReset") if owner == crate::stdlib::NATIVE_ARENA => {
                Some((B::NativeArenaReset, Void, vec![Long, Long]))
            }
            (owner, "Intrinsic.ArenaMove") if owner == crate::stdlib::NATIVE_ARENA => {
                Some((B::NativeArenaMove, Long, vec![Long, Long]))
            }
            (owner, "Intrinsic.ArenaDispose") if owner == crate::stdlib::NATIVE_ARENA => {
                Some((B::NativeArenaDispose, Void, vec![Long, Long]))
            }
            (JSON_ELEMENT | JSON_SERIALIZER, "Intrinsic.JsonScan") => {
                Some((B::JsonScan, Type::Array(Box::new(Int)), vec![string]))
            }
            (JSON_ELEMENT, "Intrinsic.JsonInt32" | "Intrinsic.JsonInt64") => {
                let output = if name == "Intrinsic.JsonInt32" {
                    Int
                } else {
                    Long
                };
                Some((
                    B::JsonInteger,
                    Bool,
                    vec![string, Int, Int, Type::ByRef(Box::new(output), true)],
                ))
            }
            (JSON_ELEMENT, "Intrinsic.JsonEquals") => {
                Some((B::JsonEquals, Bool, vec![string.clone(), Int, Int, string]))
            }
            (JSON_ELEMENT | JSON_SERIALIZER, "Intrinsic.JsonText") => {
                Some((B::JsonText, string.clone(), vec![string, Int, Int, Int]))
            }
            (JSON_ELEMENT | JSON_SERIALIZER, "Intrinsic.JsonQuote") => {
                Some((B::JsonQuote, string.clone(), vec![string]))
            }
            (crate::stdlib::EXCEPTION, "Intrinsic.ExceptionToString") => Some((
                B::ExceptionToString,
                string.clone(),
                vec![Type::Class(crate::stdlib::EXCEPTION.to_owned())],
            )),
            (crate::stdlib::BIT_CONVERTER, "Intrinsic.F64ToBits") => {
                Some((B::BitCast, Long, vec![Double]))
            }
            (crate::stdlib::BIT_CONVERTER, "Intrinsic.BitsToF64") => {
                Some((B::BitCast, Double, vec![Long]))
            }
            (crate::stdlib::BIT_CONVERTER, "Intrinsic.HalfToBits") => {
                Some((B::BitCast, Type::UShort, vec![Type::Half]))
            }
            (crate::stdlib::BIT_CONVERTER, "Intrinsic.BitsToHalf") => {
                Some((B::BitCast, Type::Half, vec![Type::UShort]))
            }
            (crate::stdlib::BIT_CONVERTER, "Intrinsic.BFloatToBits") => {
                Some((B::BitCast, Type::UShort, vec![Type::BFloat16]))
            }
            (crate::stdlib::BIT_CONVERTER, "Intrinsic.BitsToBFloat") => {
                Some((B::BitCast, Type::BFloat16, vec![Type::UShort]))
            }
            (crate::stdlib::BIT_CONVERTER, "Intrinsic.F32ToBits") => {
                Some((B::BitCast, Int, vec![Float]))
            }
            (crate::stdlib::BIT_CONVERTER, "Intrinsic.BitsToF32") => {
                Some((B::BitCast, Float, vec![Int]))
            }
            (crate::stdlib::RANDOM, "Intrinsic.SharedRandom") => Some((
                B::PoolShared,
                Type::Class(crate::stdlib::RANDOM.to_owned()),
                vec![],
            )),
            (crate::stdlib::RANDOM, "Intrinsic.ThreadRandomU64") => {
                Some((B::ThreadRandomU64, ULong, vec![]))
            }
            (crate::stdlib::BIT_OPERATIONS, "Intrinsic.Ctlz32") => {
                Some((B::BitOp { op: 0, wide: false }, Int, vec![UInt]))
            }
            (crate::stdlib::BIT_OPERATIONS, "Intrinsic.Ctlz64") => {
                Some((B::BitOp { op: 0, wide: true }, Int, vec![ULong]))
            }
            (crate::stdlib::BIT_OPERATIONS, "Intrinsic.Cttz32") => {
                Some((B::BitOp { op: 1, wide: false }, Int, vec![UInt]))
            }
            (crate::stdlib::BIT_OPERATIONS, "Intrinsic.Cttz64") => {
                Some((B::BitOp { op: 1, wide: true }, Int, vec![ULong]))
            }
            (crate::stdlib::BIT_OPERATIONS, "Intrinsic.Ctpop32") => {
                Some((B::BitOp { op: 2, wide: false }, Int, vec![UInt]))
            }
            (crate::stdlib::BIT_OPERATIONS, "Intrinsic.Ctpop64") => {
                Some((B::BitOp { op: 2, wide: true }, Int, vec![ULong]))
            }
            _ => None,
        };
        if let Some((op, ty, params)) = native {
            ensure!(
                args.len() == params.len(),
                "{loc}: invalid arguments for '{name}'"
            );
            let values = self.builtin_arguments(args, params)?;
            return Ok(Some(Expr {
                ty,
                kind: E::Builtin(op, values),
            }));
        }
        if (crate::stdlib::collection(&self.definition.class)
            || crate::stdlib::is_priority_queue(&self.definition.class)
            || matches!(
                self.definition.class.as_str(),
                crate::stdlib::ARRAY_CLASS | crate::stdlib::OBJECT
            )
            || (matches!(
                self.definition.class.split('<').next(),
                Some(crate::stdlib::LINQ | crate::stdlib::ARRAY_LIST_VIEW)
            ) && name == "Intrinsic.Equal"))
            && let Some(method) = name.strip_prefix("Intrinsic.")
        {
            return self.intrinsic(loc, method, args).map(Some);
        }
        let qualified = if let Some(suffix) = name.strip_prefix("System.") {
            suffix.to_owned()
        } else if imported && name.starts_with("File.") {
            format!("IO.{name}")
        } else if imported
            || matches!(
                name.split('.').next(),
                Some(
                    "bool"
                        | "char"
                        | "sbyte"
                        | "byte"
                        | "short"
                        | "ushort"
                        | "int"
                        | "long"
                        | "uint"
                        | "ulong"
                        | "float"
                        | "double"
                        | "decimal"
                        | "string"
                )
            )
        {
            name.to_owned()
        } else {
            return Ok(None);
        };
        let string = Type::String;
        overloads::validate_named_call_site(args)?;
        let (op, ty, params, param_names): (B, Type, Vec<Type>, Vec<&str>) = match qualified
            .as_str()
        {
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
                if let Some(arg) = args.first()
                    && let Some(lbl) = arg.label.as_deref()
                {
                    ensure!(
                        lbl == "value",
                        "{}: error CSXX2008: '{name}' has no parameter named '{lbl}'",
                        arg.loc
                    );
                }
                let mut values = args
                    .iter()
                    .map(|a| self.expr(a))
                    .collect::<Result<Vec<_>>>()?;
                if let Some(first) = values.first()
                    && !first.ty.printable()
                {
                    let can_stringify = self.nullable_inner(&first.ty).is_some()
                        || crate::tuples::value(&first.ty)
                        || self.record_struct(&first.ty).is_some()
                        || matches!(&first.ty, Type::Struct(n) if self.symbols.contains_key(&(ast::struct_members(n).as_str(), "ToString")))
                        || matches!(&first.ty, Type::Class(c) if self.contracts.records.contains(c) || self.contracts.chain(c).any(|owner| self.symbols.contains_key(&(owner, "ToString"))));
                    if can_stringify {
                        let v = values.pop().unwrap();
                        values.push(self.invoke(loc, v, "ToString", &[], false, None)?);
                    }
                }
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
            "Console.ReadLine" => (B::ReadLine, string, vec![], vec![]),
            "string.CompareOrdinal" | "String.CompareOrdinal" => (
                B::CompareOrdinal,
                Int,
                vec![string.clone(), string],
                vec!["strA", "strB"],
            ),
            "string.IsNullOrEmpty" | "String.IsNullOrEmpty" => {
                (B::StringIsNullOrEmpty, Bool, vec![string], vec!["value"])
            }
            "string.IsNullOrWhiteSpace" | "String.IsNullOrWhiteSpace" => (
                B::StringIsNullOrWhiteSpace,
                Bool,
                vec![string],
                vec!["value"],
            ),
            "string.Equals" | "String.Equals" => {
                ensure!(
                    (2..=3).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: '{name}' expects 2 or 3 positional arguments"
                );
                let a = self.value_as(&args[0], Type::String)?;
                let b = self.value_as(&args[1], Type::String)?;
                let comp = if args.len() == 3 {
                    let raw = self.expr(&args[2])?;
                    self.parse_string_comparison_expr(&args[2].loc, raw)?
                } else {
                    constant(Int, 4)
                };
                return Ok(Some(Expr {
                    ty: Bool,
                    kind: E::Builtin(
                        B::StringSearchEx { op: 5 },
                        vec![a, b, constant(Int, 0), constant(Int, 0), comp],
                    ),
                }));
            }
            "string.Compare" | "String.Compare" => {
                ensure!(
                    (2..=3).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: '{name}' expects 2 or 3 positional arguments"
                );
                let a = self.value_as(&args[0], Type::String)?;
                let b = self.value_as(&args[1], Type::String)?;
                if args.len() == 2 {
                    return Ok(Some(Expr {
                        ty: Int,
                        kind: E::Builtin(B::CompareOrdinal, vec![a, b]),
                    }));
                }
                let raw = self.expr(&args[2])?;
                let comp = if raw.ty == Bool {
                    Expr {
                        ty: Int,
                        kind: E::Choice(
                            Box::new(raw),
                            Box::new(constant(Int, 5)),
                            Some(Box::new(constant(Int, 4))),
                        ),
                    }
                } else {
                    self.parse_string_comparison_expr(&args[2].loc, raw)?
                };
                return Ok(Some(Expr {
                    ty: Int,
                    kind: E::Builtin(
                        B::StringSearchEx { op: 6 },
                        vec![a, b, constant(Int, 0), constant(Int, 0), comp],
                    ),
                }));
            }
            "string.Concat" | "String.Concat" => {
                ensure!(
                    args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: '{name}' expects positional arguments"
                );
                if args.is_empty() {
                    return Ok(Some(Expr {
                        ty: Type::String,
                        kind: E::String(String::new()),
                    }));
                }
                if args.len() == 1 {
                    if matches!(args[0].qualifier, Some(ast::Qualifier::Collection)) {
                        let arr = self.value_as(&args[0], Type::Array(Box::new(Type::String)))?;
                        return Ok(Some(Expr {
                            ty: Type::String,
                            kind: E::Builtin(
                                B::Join,
                                vec![
                                    Expr {
                                        ty: Type::String,
                                        kind: E::Null,
                                    },
                                    arr,
                                ],
                            ),
                        }));
                    }
                    let v = self.expr(&args[0])?;
                    if matches!(&v.ty, Type::Array(elem) if **elem == Type::String) {
                        return Ok(Some(Expr {
                            ty: Type::String,
                            kind: E::Builtin(
                                B::Join,
                                vec![
                                    Expr {
                                        ty: Type::String,
                                        kind: E::Null,
                                    },
                                    v,
                                ],
                            ),
                        }));
                    }
                    let s = match self.format_to_string(&args[0].loc, v)? {
                        Ok(f) => f,
                        Err(raw) if raw.ty == Null => Expr {
                            ty: Type::String,
                            kind: E::String(String::new()),
                        },
                        Err(raw) => self.convert(&args[0].loc, raw, Type::String)?,
                    };
                    return Ok(Some(s));
                }
                let mut parts = Vec::with_capacity(args.len());
                for a in args {
                    let v = self.expr(a)?;
                    let s = match self.format_to_string(&a.loc, v)? {
                        Ok(f) => f,
                        Err(raw) if raw.ty == Null => Expr {
                            ty: Type::String,
                            kind: E::String(String::new()),
                        },
                        Err(raw) => self.convert(&a.loc, raw, Type::String)?,
                    };
                    parts.push(s);
                }
                if parts.len() == 2 {
                    let b = parts.pop().unwrap();
                    let a = parts.pop().unwrap();
                    return self.binary(loc, "+", a, b).map(Some);
                }
                let arr = Expr {
                    ty: Type::Array(Box::new(Type::String)),
                    kind: E::Array(Box::new(constant(Int, parts.len() as i64)), parts),
                };
                return Ok(Some(Expr {
                    ty: Type::String,
                    kind: E::Builtin(
                        B::Join,
                        vec![
                            Expr {
                                ty: Type::String,
                                kind: E::Null,
                            },
                            arr,
                        ],
                    ),
                }));
            }
            "string.Join" | "String.Join" => {
                if args.len() == 2 && args.iter().any(|a| a.label.is_some()) {
                    (
                        B::Join,
                        string.clone(),
                        vec![string.clone(), Type::Array(Box::new(string))],
                        vec!["separator", "value"],
                    )
                } else {
                    ensure!(
                        args.len() >= 2 && args.iter().all(|a| a.label.is_none()),
                        "{loc}: error CSXX2008: '{name}' expects at least 2 arguments"
                    );
                    let raw_sep = self.expr(&args[0])?;
                    let sep = self.coerce_char_or_string(&args[0].loc, raw_sep)?;
                    if args.len() == 2 {
                        if matches!(args[1].qualifier, Some(ast::Qualifier::Collection)) {
                            let arr =
                                self.value_as(&args[1], Type::Array(Box::new(Type::String)))?;
                            return Ok(Some(Expr {
                                ty: Type::String,
                                kind: E::Builtin(B::Join, vec![sep, arr]),
                            }));
                        }
                        let second = self.expr(&args[1])?;
                        if matches!(&second.ty, Type::Array(elem) if **elem == Type::String)
                            || second.ty == Null
                        {
                            let arr = self.convert(
                                &args[1].loc,
                                second,
                                Type::Array(Box::new(Type::String)),
                            )?;
                            return Ok(Some(Expr {
                                ty: Type::String,
                                kind: E::Builtin(B::Join, vec![sep, arr]),
                            }));
                        }
                        let s1 = match self.format_to_string(&args[1].loc, second)? {
                            Ok(f) => f,
                            Err(raw) => self.convert(&args[1].loc, raw, Type::String)?,
                        };
                        let arr = Expr {
                            ty: Type::Array(Box::new(Type::String)),
                            kind: E::Array(Box::new(constant(Int, 1)), vec![s1]),
                        };
                        return Ok(Some(Expr {
                            ty: Type::String,
                            kind: E::Builtin(B::Join, vec![sep, arr]),
                        }));
                    }
                    let mut items = Vec::with_capacity(args.len() - 1);
                    for a in &args[1..] {
                        let v = self.expr(a)?;
                        let s = match self.format_to_string(&a.loc, v)? {
                            Ok(f) => f,
                            Err(raw) if raw.ty == Null => Expr {
                                ty: Type::String,
                                kind: E::String(String::new()),
                            },
                            Err(raw) => self.convert(&a.loc, raw, Type::String)?,
                        };
                        items.push(s);
                    }
                    let arr = Expr {
                        ty: Type::Array(Box::new(Type::String)),
                        kind: E::Array(Box::new(constant(Int, items.len() as i64)), items),
                    };
                    return Ok(Some(Expr {
                        ty: Type::String,
                        kind: E::Builtin(B::Join, vec![sep, arr]),
                    }));
                }
            }
            "float.IsNaN" | "Single.IsNaN" => (B::FloatPred(0), Bool, vec![Float], vec!["f"]),
            "float.IsInfinity" | "Single.IsInfinity" => {
                (B::FloatPred(1), Bool, vec![Float], vec!["f"])
            }
            "float.IsPositiveInfinity" | "Single.IsPositiveInfinity" => {
                (B::FloatPred(2), Bool, vec![Float], vec!["f"])
            }
            "float.IsNegativeInfinity" | "Single.IsNegativeInfinity" => {
                (B::FloatPred(3), Bool, vec![Float], vec!["f"])
            }
            "float.IsFinite" | "Single.IsFinite" => (B::FloatPred(4), Bool, vec![Float], vec!["f"]),
            "float.IsNormal" | "Single.IsNormal" => (B::FloatPred(5), Bool, vec![Float], vec!["f"]),
            "float.IsSubnormal" | "Single.IsSubnormal" => {
                (B::FloatPred(6), Bool, vec![Float], vec!["f"])
            }
            "double.IsNaN" | "Double.IsNaN" => (B::FloatPred(0), Bool, vec![Double], vec!["d"]),
            "double.IsInfinity" | "Double.IsInfinity" => {
                (B::FloatPred(1), Bool, vec![Double], vec!["d"])
            }
            "double.IsPositiveInfinity" | "Double.IsPositiveInfinity" => {
                (B::FloatPred(2), Bool, vec![Double], vec!["d"])
            }
            "double.IsNegativeInfinity" | "Double.IsNegativeInfinity" => {
                (B::FloatPred(3), Bool, vec![Double], vec!["d"])
            }
            "double.IsFinite" | "Double.IsFinite" => {
                (B::FloatPred(4), Bool, vec![Double], vec!["d"])
            }
            "double.IsNormal" | "Double.IsNormal" => {
                (B::FloatPred(5), Bool, vec![Double], vec!["d"])
            }
            "double.IsSubnormal" | "Double.IsSubnormal" => {
                (B::FloatPred(6), Bool, vec![Double], vec!["d"])
            }
            "char.IsDigit" | "Char.IsDigit" => (B::CharOp(0), Bool, vec![Char], vec!["c"]),
            "char.IsLetter" | "Char.IsLetter" => (B::CharOp(1), Bool, vec![Char], vec!["c"]),
            "char.IsLetterOrDigit" | "Char.IsLetterOrDigit" => {
                (B::CharOp(2), Bool, vec![Char], vec!["c"])
            }
            "char.IsWhiteSpace" | "Char.IsWhiteSpace" => {
                (B::CharOp(3), Bool, vec![Char], vec!["c"])
            }
            "char.IsUpper" | "Char.IsUpper" => (B::CharOp(4), Bool, vec![Char], vec!["c"]),
            "char.IsLower" | "Char.IsLower" => (B::CharOp(5), Bool, vec![Char], vec!["c"]),
            "char.ToUpper" | "Char.ToUpper" | "char.ToUpperInvariant" | "Char.ToUpperInvariant" => {
                (B::CharOp(6), Char, vec![Char], vec!["c"])
            }
            "char.ToLower" | "Char.ToLower" | "char.ToLowerInvariant" | "Char.ToLowerInvariant" => {
                (B::CharOp(7), Char, vec![Char], vec!["c"])
            }
            "bool.TryParse" | "Boolean.TryParse" => (
                B::TryParse { bits: 1 },
                Bool,
                vec![string, Type::ByRef(Box::new(Bool), true)],
                vec!["value", "result"],
            ),
            "char.TryParse" | "Char.TryParse" => (
                B::TryParse { bits: 2 },
                Bool,
                vec![string, Type::ByRef(Box::new(Char), true)],
                vec!["s", "result"],
            ),
            "sbyte.TryParse" | "SByte.TryParse" => (
                B::TryParse { bits: 108 },
                Bool,
                vec![string, Type::ByRef(Box::new(SByte), true)],
                vec!["s", "result"],
            ),
            "byte.TryParse" | "Byte.TryParse" => (
                B::TryParse { bits: 8 },
                Bool,
                vec![string, Type::ByRef(Box::new(Byte), true)],
                vec!["s", "result"],
            ),
            "short.TryParse" | "Int16.TryParse" => (
                B::TryParse { bits: 16 },
                Bool,
                vec![string, Type::ByRef(Box::new(Short), true)],
                vec!["s", "result"],
            ),
            "ushort.TryParse" | "UInt16.TryParse" => (
                B::TryParse { bits: 16 },
                Bool,
                vec![string, Type::ByRef(Box::new(UShort), true)],
                vec!["s", "result"],
            ),
            "int.TryParse" | "Int32.TryParse" => (
                B::TryParse { bits: 32 },
                Bool,
                vec![string, Type::ByRef(Box::new(Int), true)],
                vec!["s", "result"],
            ),
            "long.TryParse" | "Int64.TryParse" => (
                B::TryParse { bits: 64 },
                Bool,
                vec![string, Type::ByRef(Box::new(Long), true)],
                vec!["s", "result"],
            ),
            "uint.TryParse" | "UInt32.TryParse" => (
                B::TryParse { bits: 32 },
                Bool,
                vec![string, Type::ByRef(Box::new(UInt), true)],
                vec!["s", "result"],
            ),
            "ulong.TryParse" | "UInt64.TryParse" => (
                B::TryParse { bits: 64 },
                Bool,
                vec![string, Type::ByRef(Box::new(ULong), true)],
                vec!["s", "result"],
            ),
            "float.TryParse" | "Single.TryParse" => (
                B::TryParse { bits: 132 },
                Bool,
                vec![string, Type::ByRef(Box::new(Float), true)],
                vec!["s", "result"],
            ),
            "double.TryParse" | "Double.TryParse" => (
                B::TryParse { bits: 164 },
                Bool,
                vec![string, Type::ByRef(Box::new(Double), true)],
                vec!["s", "result"],
            ),
            "decimal.TryParse" | "Decimal.TryParse" => (
                B::TryParse { bits: 128 },
                Bool,
                vec![string, Type::ByRef(Box::new(Decimal), true)],
                vec!["s", "result"],
            ),
            "bool.Parse" | "Boolean.Parse" => (B::Parse, Bool, vec![string], vec!["value"]),
            "char.Parse" | "Char.Parse" => (B::Parse, Char, vec![string], vec!["s"]),
            "sbyte.Parse" | "SByte.Parse" => (B::Parse, SByte, vec![string], vec!["s"]),
            "short.Parse" | "Int16.Parse" => (B::Parse, Short, vec![string], vec!["s"]),
            "ushort.Parse" | "UInt16.Parse" => (B::Parse, UShort, vec![string], vec!["s"]),
            "uint.Parse" | "UInt32.Parse" => (B::Parse, UInt, vec![string], vec!["s"]),
            "ulong.Parse" | "UInt64.Parse" => (B::Parse, ULong, vec![string], vec!["s"]),
            "byte.Parse" | "Byte.Parse" => (B::Parse, Byte, vec![string], vec!["s"]),
            "int.Parse" | "Int32.Parse" => (B::Parse, Int, vec![string], vec!["s"]),
            "long.Parse" | "Int64.Parse" => (B::Parse, Long, vec![string], vec!["s"]),
            "double.Parse" | "Double.Parse" => (B::Parse, Double, vec![string], vec!["s"]),
            "float.Parse" | "Single.Parse" => (B::Parse, Float, vec![string], vec!["s"]),
            "decimal.Parse" | "Decimal.Parse" => (B::Parse, Decimal, vec![string], vec!["s"]),
            method if method.starts_with("IO.File.") && method.ends_with("Async") => {
                let Some(operation) = crate::stdlib::FileOp::parse(&method["IO.File.".len()..])
                else {
                    return Ok(None);
                };
                let data = if operation.bytes() {
                    Type::Array(Box::new(Type::Byte))
                } else if operation.lines() {
                    Type::Array(Box::new(string.clone()))
                } else {
                    string.clone()
                };
                let mut params = vec![string];
                let mut names = vec!["path"];
                let output = if operation.read() {
                    data
                } else {
                    params.push(data);
                    names.push(if operation.bytes() {
                        "bytes"
                    } else {
                        "contents"
                    });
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
                    names.push("cancellationToken");
                }
                (
                    B::FileAsync(operation),
                    Type::Task(Box::new(output)),
                    params,
                    names,
                )
            }
            "IO.File.ReadAllBytes" => (
                B::ReadBytes,
                Type::Array(Box::new(Type::Byte)),
                vec![string],
                vec!["path"],
            ),
            "IO.File.WriteAllBytes" => (
                B::WriteBytes,
                Void,
                vec![string, Type::Array(Box::new(Type::Byte))],
                vec!["path", "bytes"],
            ),
            "IO.File.ReadAllText" => (B::ReadFile, string.clone(), vec![string], vec!["path"]),
            "IO.File.WriteAllText" | "IO.File.AppendAllText" => (
                B::WriteFile {
                    append: name.ends_with("AppendAllText"),
                },
                Void,
                vec![string.clone(), string],
                vec!["path", "contents"],
            ),
            "IO.File.Exists" => (B::FileExists, Bool, vec![string], vec!["path"]),
            "IO.File.Delete" => (B::FileDelete, Void, vec![string], vec!["path"]),
            "IO.File.ReadAllLines" => (
                B::FileReadLines,
                Type::Array(Box::new(string.clone())),
                vec![string],
                vec!["path"],
            ),
            "IO.File.WriteAllLines" | "IO.File.AppendAllLines" => (
                B::FileWriteLines {
                    append: name.ends_with("AppendAllLines"),
                },
                Void,
                vec![string.clone(), Type::Array(Box::new(string))],
                vec!["path", "contents"],
            ),
            "IO.File.Copy" | "IO.File.Move" => {
                ensure!(
                    (2..=3).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: '{name}' expects 2 or 3 positional arguments"
                );
                let src = self.value_as(&args[0], Type::String)?;
                let dst = self.value_as(&args[1], Type::String)?;
                let overwrite = if args.len() == 3 {
                    self.value_as(&args[2], Bool)?
                } else {
                    constant(Bool, 0)
                };
                let op = if qualified == "IO.File.Copy" {
                    B::FileCopy
                } else {
                    B::FsMove
                };
                return Ok(Some(Expr {
                    ty: Void,
                    kind: E::Builtin(op, vec![src, dst, overwrite]),
                }));
            }
            "Math.Sqrt" => (B::Sqrt, Double, vec![Double], vec!["d"]),
            "Math.Sin" => (B::Math1(0), Double, vec![Double], vec!["a"]),
            "Math.Cos" => (B::Math1(1), Double, vec![Double], vec!["d"]),
            "Math.Tan" => (B::Math1(2), Double, vec![Double], vec!["a"]),
            "Math.Asin" => (B::Math1(3), Double, vec![Double], vec!["d"]),
            "Math.Acos" => (B::Math1(4), Double, vec![Double], vec!["d"]),
            "Math.Atan" => (B::Math1(5), Double, vec![Double], vec!["d"]),
            "Math.Sinh" => (B::Math1(6), Double, vec![Double], vec!["value"]),
            "Math.Cosh" => (B::Math1(7), Double, vec![Double], vec!["value"]),
            "Math.Tanh" => (B::Math1(8), Double, vec![Double], vec!["value"]),
            "Math.Asinh" => (B::Math1(17), Double, vec![Double], vec!["d"]),
            "Math.Acosh" => (B::Math1(18), Double, vec![Double], vec!["d"]),
            "Math.Atanh" => (B::Math1(19), Double, vec![Double], vec!["d"]),
            "Math.Exp" => (B::Math1(9), Double, vec![Double], vec!["d"]),
            "Math.Log2" => (B::Math1(11), Double, vec![Double], vec!["x"]),
            "Math.Log10" => (B::Math1(12), Double, vec![Double], vec!["d"]),
            "Math.Cbrt" => (B::Math1(13), Double, vec![Double], vec!["d"]),
            "Math.Log" => {
                if args.len() == 2 {
                    (
                        B::Math2(2),
                        Double,
                        vec![Double, Double],
                        vec!["a", "newBase"],
                    )
                } else {
                    (B::Math1(10), Double, vec![Double], vec!["d"])
                }
            }
            "Math.Pow" => (B::Math2(0), Double, vec![Double, Double], vec!["x", "y"]),
            "Math.Atan2" => (B::Math2(1), Double, vec![Double, Double], vec!["y", "x"]),
            "Math.CopySign" => (B::Math2(3), Double, vec![Double, Double], vec!["x", "y"]),
            "Math.MaxMagnitude" => (B::Math2(4), Double, vec![Double, Double], vec!["x", "y"]),
            "Math.MinMagnitude" => (B::Math2(5), Double, vec![Double, Double], vec!["x", "y"]),
            "Math.IEEERemainder" => (B::Math2(6), Double, vec![Double, Double], vec!["x", "y"]),
            "Math.FusedMultiplyAdd" => (
                B::MathFma,
                Double,
                vec![Double, Double, Double],
                vec!["x", "y", "z"],
            ),
            "Math.Floor" | "Math.Ceiling" | "Math.Truncate" => {
                ensure!(
                    args.len() == 1 && args[0].label.is_none(),
                    "{loc}: error CSXX2008: '{name}' expects 1 argument"
                );
                let code = match qualified.as_str() {
                    "Math.Floor" => 14,
                    "Math.Ceiling" => 15,
                    _ => 16,
                };
                let val = self.expr(&args[0])?;
                let (ty, converted) = if val.ty == Decimal {
                    (Decimal, val)
                } else {
                    (Double, self.convert(&args[0].loc, val, Double)?)
                };
                return Ok(Some(Expr {
                    ty,
                    kind: E::Builtin(B::Math1(code), vec![converted]),
                }));
            }
            "Math.Round" => {
                ensure!(
                    (1..=3).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: '{name}' expects 1 to 3 positional arguments"
                );
                let val = self.expr(&args[0])?;
                let (ty, converted) = if val.ty == Decimal {
                    (Decimal, val)
                } else {
                    (Double, self.convert(&args[0].loc, val, Double)?)
                };
                let (digits, mode) = match args.len() {
                    1 => (constant(Int, 0), constant(Int, 0)),
                    2 => {
                        let raw1 = self.expr(&args[1])?;
                        if matches!(&raw1.ty, Type::Enum(d) if d.name == crate::stdlib::MIDPOINT_ROUNDING)
                        {
                            let m = self.parse_midpoint_rounding_expr(&args[1].loc, raw1)?;
                            (constant(Int, 0), m)
                        } else {
                            let d = self.convert(&args[1].loc, raw1, Int)?;
                            (d, constant(Int, 0))
                        }
                    }
                    _ => {
                        let d = self.value_as(&args[1], Int)?;
                        let raw2 = self.expr(&args[2])?;
                        let m = self.parse_midpoint_rounding_expr(&args[2].loc, raw2)?;
                        (d, m)
                    }
                };
                return Ok(Some(Expr {
                    ty,
                    kind: E::Builtin(B::MathRound, vec![converted, digits, mode]),
                }));
            }
            "Math.Sign" => {
                ensure!(
                    args.len() == 1 && args[0].label.is_none(),
                    "{loc}: error CSXX2008: '{name}' expects 1 argument"
                );
                let mut val = self.expr(&args[0])?;
                ensure!(
                    val.ty.numeric(),
                    "{loc}: error CSXX2003: '{name}' requires a numeric argument"
                );
                val = match val.ty {
                    Byte | UShort => convert(loc, val, Int)?,
                    UInt => convert(loc, val, Long)?,
                    ULong => bail!("{loc}: error CSXX2008: Math.Sign has no ulong overload"),
                    _ => val,
                };
                return Ok(Some(Expr {
                    ty: Int,
                    kind: E::Builtin(B::MathSign, vec![val]),
                }));
            }
            "Math.Clamp" => {
                ensure!(
                    args.len() == 3,
                    "{loc}: error CSXX2008: '{name}' expects 3 arguments"
                );
                let pnames = ["value", "min", "max"];
                let order = overloads::match_names(name, args, |i| Some(pnames[i]), 3)
                    .map_err(|msg| anyhow!("{msg}"))?;
                let mut raw_eval = Vec::with_capacity(3);
                for (arg, &p) in args.iter().zip(&order) {
                    raw_eval.push((&arg.loc, p, self.expr(arg)?));
                }
                let promote_pair = |x: &Expr, y: &Expr| -> Option<Type> {
                    if x.ty.numeric() && y.ty.numeric() && x.ty != y.ty {
                        numbers::promotion(x, y)
                    } else {
                        common_type(&x.ty, &y.ty).filter(Type::numeric)
                    }
                };
                let t01 = promote_pair(&raw_eval[0].2, &raw_eval[1].2).ok_or_else(|| {
                    anyhow!("{loc}: error CSXX2003: '{name}' requires numeric arguments")
                })?;
                let dummy = Expr {
                    ty: t01,
                    kind: E::Const(0),
                };
                let ty = promote_pair(&dummy, &raw_eval[2].2).ok_or_else(|| {
                    anyhow!("{loc}: error CSXX2003: '{name}' requires compatible numeric arguments")
                })?;
                let mut converted = Vec::with_capacity(3);
                for (aloc, p, v) in raw_eval {
                    converted.push((aloc, p, convert(loc, v, ty.clone())?));
                }
                let (values, prefix) = self.order_evaluated_arguments(3, converted);
                let call = Expr {
                    ty,
                    kind: E::Builtin(B::MathClamp, values),
                };
                return Ok(Some(Self::with_prefix(prefix, call)));
            }
            "Math.DivRem" => {
                ensure!(
                    args.len() == 3 && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: '{name}' expects (a, b, out result)"
                );
                let mut steps = Vec::new();
                let a_raw = self.expr(&args[0])?;
                let b_raw = self.expr(&args[1])?;
                let ty = if a_raw.ty == Long || b_raw.ty == Long {
                    Long
                } else {
                    Int
                };
                let a = self.hoist_value(
                    &args[0].loc,
                    convert(&args[0].loc, a_raw, ty.clone())?,
                    &mut steps,
                );
                let b = self.hoist_value(
                    &args[1].loc,
                    convert(&args[1].loc, b_raw, ty.clone())?,
                    &mut steps,
                );
                let out_arg = self.argument(&args[2])?;
                let out_ptr = self.finish_argument(
                    &args[2],
                    out_arg,
                    &Type::ByRef(Box::new(ty.clone()), true),
                )?;
                let q = self.hoist_value(
                    loc,
                    Expr {
                        ty: ty.clone(),
                        kind: E::Binary("/".into(), Box::new(a.clone()), Box::new(b.clone())),
                    },
                    &mut steps,
                );
                let r = Expr {
                    ty: ty.clone(),
                    kind: E::Binary("%".into(), Box::new(a), Box::new(b)),
                };
                steps.push(Expr {
                    ty: ty.clone(),
                    kind: E::Assign {
                        target: Box::new(Expr {
                            ty: ty.clone(),
                            kind: E::Deref(Box::new(out_ptr)),
                        }),
                        op: None,
                        value: Box::new(r),
                        postfix: false,
                    },
                });
                return Ok(Some(Self::with_prefix(Self::chain_steps(steps), q)));
            }
            "Math.BigMul" => {
                ensure!(
                    (2..=3).contains(&args.len()) && args.iter().all(|a| a.label.is_none()),
                    "{loc}: error CSXX2008: '{name}' expects (int, int) or (long/ulong, long/ulong, out low)"
                );
                if args.len() == 2 {
                    let a = convert(&args[0].loc, self.value_as(&args[0], Int)?, Long)?;
                    let b = convert(&args[1].loc, self.value_as(&args[1], Int)?, Long)?;
                    return Ok(Some(Expr {
                        ty: Long,
                        kind: E::Binary("*".into(), Box::new(a), Box::new(b)),
                    }));
                }
                let mut steps = Vec::new();
                let a_raw = self.expr(&args[0])?;
                let b_raw = self.expr(&args[1])?;
                let ty = if a_raw.ty == ULong || b_raw.ty == ULong {
                    ULong
                } else {
                    Long
                };
                let a = self.hoist_value(
                    &args[0].loc,
                    convert(&args[0].loc, a_raw, ty.clone())?,
                    &mut steps,
                );
                let b = self.hoist_value(
                    &args[1].loc,
                    convert(&args[1].loc, b_raw, ty.clone())?,
                    &mut steps,
                );
                let out_arg = self.argument(&args[2])?;
                let out_ptr = self.finish_argument(
                    &args[2],
                    out_arg,
                    &Type::ByRef(Box::new(ty.clone()), true),
                )?;
                return Ok(Some(Self::with_prefix(
                    Self::chain_steps(steps),
                    Expr {
                        ty,
                        kind: E::Builtin(B::BigMul128, vec![a, b, out_ptr]),
                    },
                )));
            }
            "Math.Abs" | "Math.Min" | "Math.Max" => {
                let (op, n, pnames): (B, usize, &[&str]) = match qualified.as_str() {
                    "Math.Min" => (B::Min, 2, &["val1", "val2"]),
                    "Math.Max" => (B::Max, 2, &["val1", "val2"]),
                    _ => (B::Abs, 1, &["value"]),
                };
                ensure!(
                    args.len() == n,
                    "{loc}: error CSXX2008: '{name}' expects {n} arguments"
                );
                let order = overloads::match_names(name, args, |i| Some(pnames[i]), n)
                    .map_err(|msg| anyhow!("{msg}"))?;
                let mut raw_eval = Vec::with_capacity(n);
                for (arg, &p) in args.iter().zip(&order) {
                    raw_eval.push((&arg.loc, p, self.expr(arg)?));
                }
                if n == 2
                    && raw_eval.iter().any(|(_, _, v)| v.ty == Byte)
                    && raw_eval.iter().any(|(_, _, v)| byte_constant(v))
                {
                    bail!(
                        "{loc}: error CSXX2008: ambiguous call between '{name}(byte, byte)' and '{name}(int, int)'. Cast one argument explicitly"
                    );
                }
                let a = &raw_eval[0].2;
                let b = &raw_eval[n - 1].2;
                let mut ty = if a.ty.numeric() && b.ty.numeric() && a.ty != b.ty {
                    numbers::promotion(a, b)
                } else {
                    common_type(&a.ty, &b.ty).filter(Type::numeric)
                }
                .ok_or_else(|| {
                    anyhow!("{loc}: error CSXX2003: '{name}' requires numeric arguments")
                })?;
                if matches!(op, B::Abs) {
                    ty = match ty {
                        Byte | UShort => Int,
                        UInt => Long,
                        ULong => bail!("{loc}: error CSXX2008: Math.Abs has no ulong overload"),
                        _ => ty,
                    };
                }
                let mut converted = Vec::with_capacity(n);
                for (aloc, p, v) in raw_eval {
                    converted.push((aloc, p, convert(loc, v, ty.clone())?));
                }
                let (values, prefix) = self.order_evaluated_arguments(n, converted);
                let call = Expr {
                    ty,
                    kind: E::Builtin(op, values),
                };
                return Ok(Some(Self::with_prefix(prefix, call)));
            }
            _ => return Ok(None),
        };
        ensure!(
            args.len() == params.len(),
            "{loc}: error CSXX2008: '{name}' expects {} arguments",
            params.len()
        );
        let order = overloads::match_names(
            name,
            args,
            |i| {
                // Accept both 's' and 'value' for Parse/TryParse, and 'value'/'values' for Join.
                Some(param_names[i])
            },
            params.len(),
        )
        .or_else(|err| {
            if matches!(op, B::Parse | B::TryParse { .. }) {
                let alt = if param_names[0] == "value" {
                    "s"
                } else {
                    "value"
                };
                overloads::match_names(
                    name,
                    args,
                    |i| Some(if i == 0 { alt } else { param_names[i] }),
                    params.len(),
                )
            } else if matches!(op, B::Join) {
                overloads::match_names(
                    name,
                    args,
                    |i| Some(if i == 1 { "values" } else { param_names[i] }),
                    params.len(),
                )
            } else {
                Err(err)
            }
        })
        .map_err(|msg| anyhow!("{msg}"))?;
        let s_call_idx = order.iter().position(|&p| p == 0).unwrap_or(0);
        // Bind once. A null literal still selects the string overload.
        if (matches!(
            op,
            B::TryParse {
                bits: 8 | 16 | 32 | 64 | 108 | 116
            }
        ) || matches!(op, B::Parse) && ty.integral())
            && !matches!(args[s_call_idx].kind, A::Default(None))
        {
            let mut evaluated = Vec::with_capacity(args.len());
            for (i, (arg, &p)) in args.iter().zip(&order).enumerate() {
                if i == s_call_idx {
                    let first = self.expr(arg)?;
                    let target = if first.ty.view_element() == Some(Byte)
                        || matches!(&first.ty, Type::Array(t) if **t == Byte)
                    {
                        Type::Struct(crate::stdlib::BYTE_VIEW.into())
                    } else {
                        Type::String
                    };
                    let first = self.convert(&arg.loc, first, target)?;
                    if matches!(op, B::Parse)
                        && let E::Builtin(B::Substring, parts) = first.kind
                    {
                        return Ok(Some(Expr {
                            ty,
                            kind: E::Builtin(B::ParseSlice, parts),
                        }));
                    }
                    evaluated.push((&arg.loc, p, first));
                } else {
                    let expected = &params[p];
                    let expr = if matches!(expected, Type::ByRef(..)) {
                        let v = self.argument(arg)?;
                        self.finish_argument(arg, v, expected)?
                    } else {
                        self.value_as(arg, expected.clone())?
                    };
                    evaluated.push((&arg.loc, p, expr));
                }
            }
            let (values, prefix) = self.order_evaluated_arguments(params.len(), evaluated);
            let call = Expr {
                ty,
                kind: E::Builtin(op, values),
            };
            return Ok(Some(Self::with_prefix(prefix, call)));
        }
        let mut evaluated = Vec::with_capacity(args.len());
        for (arg, &p) in args.iter().zip(&order) {
            let expected = &params[p];
            let expr = if matches!(expected, Type::ByRef(..)) {
                let v = self.argument(arg)?;
                self.finish_argument(arg, v, expected)?
            } else {
                self.value_as(arg, expected.clone())?
            };
            evaluated.push((&arg.loc, p, expr));
        }
        let (values, prefix) = self.order_evaluated_arguments(params.len(), evaluated);
        let call = Expr {
            ty,
            kind: E::Builtin(op, values),
        };
        Ok(Some(Self::with_prefix(prefix, call)))
    }

    fn builtin_arguments(&mut self, args: &[ast::Expr], params: Vec<Type>) -> Result<Vec<Expr>> {
        args.iter()
            .zip(params)
            .map(|(v, ty)| {
                if matches!(ty, Type::ByRef(..)) {
                    let value = self.argument(v)?;
                    self.finish_argument(v, value, &ty)
                } else {
                    self.value_as(v, ty)
                }
            })
            .collect()
    }
}
