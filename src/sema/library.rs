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
            "StartsWith" => (B::StartsWith, Bool, vec![string]),
            "EndsWith" => (B::EndsWith, Bool, vec![string]),
            "IndexOf" => (B::StringIndexOf, Int, vec![string]),
            "Contains" => (B::Contains, Bool, vec![string]),
            "Replace" => (B::Replace, string.clone(), vec![string.clone(), string]),
            "Split" => (
                B::Split,
                Type::Array(Box::new(string.clone())),
                vec![string],
            ),
            "ToCharArray" => (B::StringToCharArray, Type::Array(Box::new(Char)), vec![]),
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
                Type::Matrix(Box::new(Type::String)),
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
                    "Intrinsic.Query" => Type::Matrix(Box::new(Type::String)),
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
                Type::Matrix(Box::new(Type::String)),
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
            (crate::stdlib::MEMORY_STREAM | crate::stdlib::STREAM, "Intrinsic.Copy") => {
                Some((B::CopyBytes, Void, vec![bytes(), Int, bytes(), Int, Int]))
            }
            (crate::stdlib::TASK, "Intrinsic.CompletedTask") => {
                Some((B::TaskCompleted, Type::Task(Box::new(Void)), vec![]))
            }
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
                LISTENER_RESPONSE | crate::stdlib::EVENT_STREAM | crate::stdlib::WEBSOCKET,
                "Intrinsic.StreamChunk",
            ) => Some((
                B::ListenStreamChunk,
                string,
                vec![handle(), handle(), bytes(), Bool],
            )),
            (
                crate::stdlib::EVENT_STREAM | crate::stdlib::WEBSOCKET,
                "Intrinsic.StreamChunkAsync",
            ) => Some((
                B::ListenStreamChunkAsync,
                Type::Task(Box::new(Void)),
                vec![handle(), handle(), bytes(), Bool, Type::Class(TOKEN.into())],
            )),
            (
                LISTENER_RESPONSE,
                "Intrinsic.StartEventStreamAsync" | "Intrinsic.StartWebSocketAsync",
            ) => {
                let target = if name == "Intrinsic.StartEventStreamAsync" {
                    Type::Class(crate::stdlib::EVENT_STREAM.into())
                } else {
                    Type::Class(crate::stdlib::WEBSOCKET.into())
                };
                Some((
                    B::ListenStreamStartAsync,
                    Type::Task(Box::new(target.clone())),
                    vec![handle(), handle(), bytes(), target],
                ))
            }
            (LISTENER_RESPONSE, "Intrinsic.WsAcceptKey") => {
                Some((B::ListenWsKey, string.clone(), vec![string]))
            }
            (
                crate::stdlib::EVENT_STREAM | crate::stdlib::WEBSOCKET,
                "Intrinsic.CloseConnection",
            ) => Some((B::ListenCloseConn, Void, vec![handle(), handle()])),
            (crate::stdlib::EVENT_STREAM | crate::stdlib::WEBSOCKET, "Intrinsic.IsOpen") => {
                Some((B::ListenIsOpen, Bool, vec![handle(), handle()]))
            }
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
            (HTTP_CLIENT, "Intrinsic.TakeResponse") => {
                Some((B::HttpReceive, Type::Array(Box::new(string)), vec![]))
            }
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
            (crate::stdlib::ENVIRONMENT, "Intrinsic.GetCwd") => {
                Some((B::EnvGetCwd, string, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.SetCwd") => {
                Some((B::EnvSetCwd, Void, vec![string]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.ProcessorCount") => {
                Some((B::EnvInfo(0), Int, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.ProcessId") => {
                Some((B::EnvInfo(1), Int, vec![]))
            }
            (crate::stdlib::ENVIRONMENT, "Intrinsic.IsWindows") => {
                Some((B::EnvInfo(2), Bool, vec![]))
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
            (crate::stdlib::ENVIRONMENT, "Intrinsic.Exit") => Some((B::EnvExit, Void, vec![Int])),
            (crate::stdlib::PROCESS, "Intrinsic.RunProcess") => Some((
                B::ProcessRun,
                Int,
                vec![string.clone(), strings(), string, strings(), strings()],
            )),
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
                | "Intrinsic.CopyIntsToPtr"
                | "Intrinsic.CopyLongsToPtr"
                | "Intrinsic.CopyDoublesToPtr",
            ) => {
                let elem = match name {
                    "Intrinsic.CopyIntsToPtr" => Int,
                    "Intrinsic.CopyLongsToPtr" => Long,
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
                | "Intrinsic.CopyIntsFromPtr"
                | "Intrinsic.CopyLongsFromPtr"
                | "Intrinsic.CopyDoublesFromPtr",
            ) => {
                let elem = match name {
                    "Intrinsic.CopyIntsFromPtr" => Int,
                    "Intrinsic.CopyLongsFromPtr" => Long,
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
                let mut values = args
                    .iter()
                    .map(|a| self.expr(a))
                    .collect::<Result<Vec<_>>>()?;
                if let Some(first) = values.first()
                    && !first.ty.printable()
                {
                    let can_stringify = self.nullable_inner(&first.ty).is_some()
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
            "Console.ReadLine" => (B::ReadLine, string, vec![]),
            "string.CompareOrdinal" | "String.CompareOrdinal" => {
                (B::CompareOrdinal, Int, vec![string.clone(), string])
            }
            "string.Join" | "String.Join" => (
                B::Join,
                string.clone(),
                vec![string.clone(), Type::Array(Box::new(string))],
            ),
            "char.IsDigit" | "Char.IsDigit" => (B::CharOp(0), Bool, vec![Char]),
            "char.IsLetter" | "Char.IsLetter" => (B::CharOp(1), Bool, vec![Char]),
            "char.IsLetterOrDigit" | "Char.IsLetterOrDigit" => (B::CharOp(2), Bool, vec![Char]),
            "char.IsWhiteSpace" | "Char.IsWhiteSpace" => (B::CharOp(3), Bool, vec![Char]),
            "char.IsUpper" | "Char.IsUpper" => (B::CharOp(4), Bool, vec![Char]),
            "char.IsLower" | "Char.IsLower" => (B::CharOp(5), Bool, vec![Char]),
            "char.ToUpper" | "Char.ToUpper" | "char.ToUpperInvariant" | "Char.ToUpperInvariant" => {
                (B::CharOp(6), Char, vec![Char])
            }
            "char.ToLower" | "Char.ToLower" | "char.ToLowerInvariant" | "Char.ToLowerInvariant" => {
                (B::CharOp(7), Char, vec![Char])
            }
            "bool.TryParse" | "Boolean.TryParse" => (
                B::TryParse { bits: 1 },
                Bool,
                vec![string, Type::ByRef(Box::new(Bool), true)],
            ),
            "char.TryParse" | "Char.TryParse" => (
                B::TryParse { bits: 2 },
                Bool,
                vec![string, Type::ByRef(Box::new(Char), true)],
            ),
            "sbyte.TryParse" | "SByte.TryParse" => (
                B::TryParse { bits: 108 },
                Bool,
                vec![string, Type::ByRef(Box::new(SByte), true)],
            ),
            "byte.TryParse" | "Byte.TryParse" => (
                B::TryParse { bits: 8 },
                Bool,
                vec![string, Type::ByRef(Box::new(Byte), true)],
            ),
            "short.TryParse" | "Int16.TryParse" => (
                B::TryParse { bits: 16 },
                Bool,
                vec![string, Type::ByRef(Box::new(Short), true)],
            ),
            "ushort.TryParse" | "UInt16.TryParse" => (
                B::TryParse { bits: 16 },
                Bool,
                vec![string, Type::ByRef(Box::new(UShort), true)],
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
            "uint.TryParse" | "UInt32.TryParse" => (
                B::TryParse { bits: 32 },
                Bool,
                vec![string, Type::ByRef(Box::new(UInt), true)],
            ),
            "ulong.TryParse" | "UInt64.TryParse" => (
                B::TryParse { bits: 64 },
                Bool,
                vec![string, Type::ByRef(Box::new(ULong), true)],
            ),
            "float.TryParse" | "Single.TryParse" => (
                B::TryParse { bits: 132 },
                Bool,
                vec![string, Type::ByRef(Box::new(Float), true)],
            ),
            "double.TryParse" | "Double.TryParse" => (
                B::TryParse { bits: 164 },
                Bool,
                vec![string, Type::ByRef(Box::new(Double), true)],
            ),
            "decimal.TryParse" | "Decimal.TryParse" => (
                B::TryParse { bits: 128 },
                Bool,
                vec![string, Type::ByRef(Box::new(Decimal), true)],
            ),
            "bool.Parse" | "Boolean.Parse" => (B::Parse, Bool, vec![string]),
            "char.Parse" | "Char.Parse" => (B::Parse, Char, vec![string]),
            "sbyte.Parse" | "SByte.Parse" => (B::Parse, SByte, vec![string]),
            "short.Parse" | "Int16.Parse" => (B::Parse, Short, vec![string]),
            "ushort.Parse" | "UInt16.Parse" => (B::Parse, UShort, vec![string]),
            "uint.Parse" | "UInt32.Parse" => (B::Parse, UInt, vec![string]),
            "ulong.Parse" | "UInt64.Parse" => (B::Parse, ULong, vec![string]),
            "byte.Parse" | "Byte.Parse" => (B::Parse, Byte, vec![string]),
            "int.Parse" | "Int32.Parse" => (B::Parse, Int, vec![string]),
            "long.Parse" | "Int64.Parse" => (B::Parse, Long, vec![string]),
            "double.Parse" | "Double.Parse" => (B::Parse, Double, vec![string]),
            "float.Parse" | "Single.Parse" => (B::Parse, Float, vec![string]),
            "decimal.Parse" | "Decimal.Parse" => (B::Parse, Decimal, vec![string]),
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
            "IO.File.ReadAllBytes" => (
                B::ReadBytes,
                Type::Array(Box::new(Type::Byte)),
                vec![string],
            ),
            "IO.File.WriteAllBytes" => (
                B::WriteBytes,
                Void,
                vec![string, Type::Array(Box::new(Type::Byte))],
            ),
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
                if n == 2 && values.iter().any(|v| v.ty == Byte) && values.iter().any(byte_constant)
                {
                    bail!(
                        "{loc}: error CSXX2008: ambiguous call between '{name}(byte, byte)' and '{name}(int, int)'. Cast one argument explicitly"
                    );
                }
                let a = &values[0];
                let b = &values[n - 1];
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
        // Bind once. A null literal still selects the string overload.
        if (matches!(
            op,
            B::TryParse {
                bits: 8 | 16 | 32 | 64 | 108 | 116
            }
        ) || matches!(op, B::Parse) && ty.integral())
            && !matches!(args[0].kind, A::Default(None))
        {
            let first = self.expr(&args[0])?;
            let target = if first.ty.view_element() == Some(Byte)
                || matches!(&first.ty, Type::Array(t) if **t == Byte)
            {
                Type::Struct(crate::stdlib::BYTE_VIEW.into())
            } else {
                Type::String
            };
            let first = self.convert(&args[0].loc, first, target)?;
            if matches!(op, B::Parse)
                && let E::Builtin(B::Substring, parts) = first.kind
            {
                // No code can observe a fresh immutable substring in this position.
                return Ok(Some(Expr {
                    ty,
                    kind: E::Builtin(B::ParseSlice, parts),
                }));
            }
            let mut values = vec![first];
            values
                .extend(self.builtin_arguments(&args[1..], params.into_iter().skip(1).collect())?);
            return Ok(Some(Expr {
                ty,
                kind: E::Builtin(op, values),
            }));
        }
        let args = self.builtin_arguments(args, params)?;
        Ok(Some(Expr {
            ty,
            kind: E::Builtin(op, args),
        }))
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
