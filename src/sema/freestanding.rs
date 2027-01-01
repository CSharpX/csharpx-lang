//! Compile-time GC-free subset validation for `MemoryProfile::Freestanding` (`--no-gc`).
//! Rejects managed classes, arrays, async tasks, managed exceptions, and runtime heap
//! string/collection allocations with `CSXX2031`, while permitting full value-type C#
//! (`struct`, `readonly struct`, `record struct`, value-type generics, `enum`, `T?`,
//! `decimal`, `const`, `static` value fields, `Span<T>`, `NativeBuffer<T>`, `NativeMemory`,
//! `unsafe` pointers, and C FFI).

use super::Definition;
use crate::{
    ast::{self, File, Loc, Struct, Type},
    hir::{Builtin, Expr, ExprKind as E, Function, Stmt},
    stdlib,
};
use anyhow::{Result, bail, ensure};
use std::collections::{HashSet, VecDeque};

fn is_stdlib_loc(loc: &Loc) -> bool {
    loc.file.starts_with("stdlib")
}

pub(super) fn is_stdlib_def(def: &Definition) -> bool {
    is_stdlib_loc(&def.method.loc)
        || def.class.starts_with("System.")
        || def.class.starts_with("Microsoft.Win32.")
}

fn is_synthesized_record_string_helper(def: &Definition, structs: &[Struct]) -> bool {
    if !matches!(def.method.name.as_str(), "ToString" | "PrintMembers") {
        return false;
    }
    let Some(owner) = ast::struct_owner(&def.class) else {
        return false;
    };
    structs
        .iter()
        .any(|s| s.name == owner && s.record.is_some())
}

fn is_inline_span_slice_helper(def: &Definition) -> bool {
    def.class == stdlib::BYTE_VIEW_OPS && matches!(def.method.name.as_str(), "Tail" | "Range")
}

fn check_type(
    loc: &Loc,
    ty: &Type,
    context: &str,
    contracts: &super::interfaces::Contracts,
    is_kernel: bool,
) -> Result<()> {
    let profile_label = if is_kernel {
        "Kernel (--bare-metal)"
    } else {
        "Freestanding (--no-gc)"
    };
    match ty {
        Type::Decimal if is_kernel => bail!(
            "{loc}: error CSXX2031: 'decimal' software arithmetic runtime is unavailable in {profile_label} memory profile; use integer or IEEE-754 floating-point types"
        ),
        Type::Array(_) | Type::Matrix(_, _) | Type::ArrayBase => bail!(
            "{loc}: error CSXX2031: managed array type '{ty}' in {context} requires the GC runtime and is unavailable in {profile_label} memory profile; use stackalloc Span<T>, [InlineArray], NativeBuffer<T>, or NativeMemory"
        ),
        Type::Task(_) => bail!(
            "{loc}: error CSXX2031: async task type '{ty}' in {context} requires the managed task/GC runtime and is unavailable in {profile_label} memory profile"
        ),
        Type::Class(name) if !is_kernel && contracts.is_com_type(name) => Ok(()),
        Type::Class(name) => bail!(
            "{loc}: error CSXX2031: managed reference type '{name}' in {context} requires the GC runtime and is unavailable in {profile_label} memory profile; use struct, readonly struct, or record struct"
        ),
        Type::ByRef(inner, _) | Type::Pointer(inner) | Type::Annotated(inner) => {
            check_type(loc, inner, context, contracts, is_kernel)
        }
        Type::Generic(_, args) => {
            for arg in args {
                check_type(loc, arg, context, contracts, is_kernel)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn is_allowed_freestanding_builtin(
    op: &Builtin,
    args: &[Expr],
    contracts: &super::interfaces::Contracts,
    is_kernel: bool,
) -> Option<&'static str> {
    use Builtin::*;
    if is_kernel {
        match op {
            Print { .. } => return Some("Console stdio output (requires OS/libc)"),
            Timestamp | UtcNowTicks | LocalOffsetMinutes => {
                return Some("OS clock and timezone APIs (requires OS/libc)");
            }
            EnvInfo(_) | EnvExit => return Some("OS Environment APIs (requires OS/libc)"),
            Math1(_) | Math2(_) | MathRound => {
                return Some(
                    "libm transcendental math functions (unavailable in zero-libc Kernel)",
                );
            }
            MarshalAlloc
            | MarshalFree
            | MarshalStrToUtf8
            | MarshalStrToUtf16 { .. }
            | MarshalFreeCoTaskMem
            | MarshalFreeBstr
            | MarshalGetLastError
            | MarshalSetLastError
            | MarshalGetSystemError
            | MarshalSetSystemError => {
                return Some("OS/libc Marshal heap or errno helpers (use NativeMemory in Kernel)");
            }
            ComCreate { .. }
            | ComQueryInterface { .. }
            | ComCall(_)
            | ComRelease { .. }
            | ComGetIUnknown
            | ComWrapIUnknown { .. }
            | ComRawAddRef
            | ComRawRelease
            | ComRawQueryInterface
            | ComRegisterFactory => return Some("COM interop runtime (unavailable in Kernel)"),
            _ => {}
        }
    }
    match op {
        DefaultValue
        | UnreachableValue
        | DeconstructValue
        | Equal
        | HasFlag
        | NumericCast
        | CheckedNumericCast
        | Sqrt
        | Abs
        | Min
        | Max
        | CharOp(_)
        | StringChar
        | StackBytes(_)
        | InlineArraySpan { .. }
        | InlineArrayIndex { .. }
        | VolatileRead
        | VolatileWrite
        | Simd(_)
        | ViewCast
        | ViewCopy
        | ViewFill
        | ByteRange
        | ByteIndexOf
        | ByteSequenceEqual
        | XxHash32
        | PointerSize
        | PtrCast
        | SizeOf
        | StructureToPtr
        | PtrToStructure
        | CallbackPtr(_)
        | MarshalAlloc
        | MarshalFree
        | MarshalRead { .. }
        | MarshalWrite { .. }
        | MarshalStrToUtf8
        | MarshalStrToUtf16 { .. }
        | MarshalFreeCoTaskMem
        | MarshalFreeBstr
        | MarshalGetLastError
        | MarshalSetLastError
        | MarshalGetSystemError
        | MarshalSetSystemError
        | InvalidCast
        | ComCreate { .. }
        | ComQueryInterface { .. }
        | ComRelease { .. }
        | ComGetIUnknown
        | ComWrapIUnknown { .. }
        | ComRawAddRef
        | ComRawRelease
        | ComRawQueryInterface
        | ComRegisterFactory
        | NativeMemAlloc
        | NativeMemAlignedAlloc
        | NativeMemFree
        | NativeMemAlignedFree
        | NativeMemClear
        | NativeMemFill
        | NativeMemCopy
        | NativeMemSetAllocator
        | NativeBufAlloc
        | NativeBufLength
        | NativeBufIsDisposed
        | NativeBufClear
        | NativeBufSpan
        | NativeBufPtr
        | NativeBufMove
        | NativeBufDispose
        | NativeArenaCreate
        | NativeArenaIsDisposed
        | NativeArenaBytesUsed
        | NativeArenaCapacityBytes
        | NativeArenaAllocSpan
        | NativeArenaAllocAligned
        | NativeArenaReset
        | NativeArenaMove
        | NativeArenaDispose
        | Interlocked(_)
        | Timestamp
        | UtcNowTicks
        | LocalOffsetMinutes
        | EnvInfo(0..=2 | 5 | 7 | 10)
        | TargetInfo(_)
        | EnvExit
        | Print { .. }
        | Math1(_)
        | Math2(_)
        | MathFma
        | MathRound
        | MathSign
        | MathClamp
        | BigMul128
        | FloatPred(_)
        | BitCast
        | BitOp { .. }
        | StringIsNullOrEmpty
        | Compare
        | Require(_) => None,
        ComCall(id) => {
            let spec = &contracts.com_calls[*id as usize];
            if spec.ret == Type::String
                || spec
                    .params
                    .iter()
                    .any(|(t, _)| matches!(t, Type::ByRef(inner, _) if **inner == Type::String))
            {
                Some("runtime heap string allocation in COM output marshaling")
            } else {
                None
            }
        }
        Parse | TryParse { .. } if args.first().is_some_and(|a| a.ty.span_view()) => None,
        Parse | TryParse { .. } => {
            Some("managed string parsing (use Utf8Parser on ReadOnlySpan<byte>)")
        }
        ScalarText
        | StringFromChars
        | StringToCharArray
        | Substring
        | Replace
        | Trim
        | StringIsNullOrWhiteSpace
        | StringCase { .. }
        | StringTrimEx { .. }
        | StringPad { .. }
        | StringRepeatChar
        | StringFromCharSlice
        | StringSearchEx { .. }
        | StringEdit { .. }
        | StringSplitEx
        | Align(_)
        | Split
        | Join
        | SplitView
        | ViewLength
        | ViewText
        | ViewInteger
        | DecodeUtf8
        | EncodeUtf8
        | MarshalUtf8ToStr
        | MarshalUtf16ToStr { .. }
        | ParseSlice => Some("runtime heap string allocation or formatting"),
        DelegatePtr(_) | KeepAlive | IsLocalDelegatePointer => {
            Some("managed delegate callbacks or object lifetime")
        }
        Spawn { .. }
        | Await
        | Wait
        | WhenAll
        | WhenAny
        | Delay
        | Ready
        | Sleep
        | TaskCompleted
        | TaskFaulted
        | NewToken
        | Cancel
        | Cancelled => Some("async/Task concurrency"),
        PoolShared | PoolRent | PoolReturn | PoolCheck | ViewArray | ArrayOffset | Dimension
        | Rank | RectangularCopy | FlatArrayView | MarshalCopyToPtr | MarshalCopyFromPtr
        | BufferByteLength | BufferBlockCopy => Some("managed array or ArrayPool/MemoryPool"),
        ThrowValue | ExceptionStackTrace | ExceptionToString => {
            Some("throwing or inspecting managed exceptions")
        }
        ReadLine
        | FileAsync(_)
        | ReadFile
        | WriteFile { .. }
        | FileExists
        | PathFull
        | PathTemp
        | PathTempFile
        | DirExists
        | DirCreate
        | DirDelete
        | DirList
        | FileDelete
        | FileCopy
        | FsMove
        | FileReadLines
        | FileWriteLines { .. }
        | StreamOpen
        | StreamTransfer
        | StreamCompleted
        | StreamBusy
        | StreamLength
        | StreamRead
        | StreamWrite
        | StreamFlush
        | StreamSync
        | StreamClose
        | CopyBytes
        | ReadBytes
        | WriteBytes => Some("managed File/Stream/Console.ReadLine I/O"),
        SqliteOpen | SqliteClose | SqliteRun | SqliteLastId | PostgresOpen | PostgresNew
        | PostgresState | PostgresAsync | PostgresCompleted | PostgresClose | PostgresClearPool
        | PostgresRun => Some("managed database connections"),
        Listen
        | ListenV2
        | ListenSignal
        | ListenDrain
        | ListenBuffered
        | ListenTls
        | ListenPort
        | ListenStop
        | ListenAccept
        | ListenTakeRequest
        | ListenTakeRawBody
        | ListenTakeHeaders
        | ListenBearer
        | ListenReply
        | ListenReplyAsync
        | ListenReplyBytes
        | ListenReplyBytesAsync
        | ListenStreamChunk
        | ListenStreamChunkAsync
        | ListenStreamStartAsync
        | ListenWsKey
        | ListenCloseConn
        | ListenIsOpen
        | ListenWsRecv
        | ListenWsRecvAsync
        | HttpReceive
        | JwtVerify
        | JwtText
        | RateClock => Some("managed HTTP/WebSocket networking"),
        JsonScan | JsonInteger | JsonEquals | JsonText | JsonQuote => {
            Some("managed JSON DOM/serializer")
        }
        ChannelInit
        | ChannelBind
        | ChannelComplete
        | ChannelAsync(_)
        | QueuePush
        | QueueRead { .. }
        | QueueQuery(_)
        | QueueLimit
        | QueueComplete
        | QueueSnapshot
        | QueueClear { .. } => Some("managed concurrent collections/channels"),
        RegexValidate | RegexMatch => Some("managed Regex engine"),
        EnvGet | EnvSet | EnvAll | EnvGetCwd | EnvSetCwd | ProcessRun => {
            Some("managed Environment/Process string APIs")
        }
        _ => Some("this managed runtime operation"),
    }
}

pub(super) fn validate_classes(files: &[File], profile: ast::MemoryProfile) -> Result<()> {
    let is_kernel = profile == ast::MemoryProfile::Kernel;
    let profile_label = if is_kernel {
        "Kernel (--bare-metal)"
    } else {
        "Freestanding (--no-gc)"
    };
    for file in files {
        if is_stdlib_loc(&file.loc) {
            continue;
        }
        for c in &file.classes {
            if c.name == ast::TOP_LEVEL_CLASS
                || ast::struct_owner(&c.name).is_some()
                || c.static_class
                || c.interface
                || (!is_kernel && c.com_import.is_some())
            {
                continue;
            }
            if c.name.contains('#') {
                bail!(
                    "{}: error CSXX2031: delegates and heap closures require the managed GC runtime and are unavailable in {profile_label} memory profile",
                    c.loc
                );
            }
            let kind = if c.interface {
                "interface"
            } else if c.record {
                "record class"
            } else {
                "class"
            };
            bail!(
                "{}: error CSXX2031: {kind} '{}' requires the managed GC runtime and is unavailable in {profile_label} memory profile; use struct, readonly struct, record struct, or static class",
                c.loc,
                c.name
            );
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn validate(
    profile: ast::MemoryProfile,
    structs: &[Struct],
    definitions: &[Definition],
    functions: &[Function],
    entry: Option<usize>,
    panic_handler: Option<usize>,
    cctors: &[usize],
    contracts: &super::interfaces::Contracts,
) -> Result<()> {
    let is_kernel = profile == ast::MemoryProfile::Kernel;
    let profile_label = if is_kernel {
        "Kernel (--bare-metal)"
    } else {
        "Freestanding (--no-gc)"
    };
    for s in structs {
        if is_stdlib_loc(&s.loc)
            || Type::span_layout(&s.name)
            || (!is_kernel && contracts.is_com_type(&s.name))
        {
            continue;
        }
        for (floc, fty, fname) in &s.fields {
            check_type(
                floc,
                fty,
                &format!("field '{}.{fname}'", s.name),
                contracts,
                is_kernel,
            )?;
        }
    }

    // 2. Validate entry point signature (cannot allocate `string[] args`).
    if let Some(entry_id) = entry {
        let entry_fn = &functions[entry_id];
        let loc = entry_fn
            .source
            .as_ref()
            .map(|(_, l)| l.clone())
            .unwrap_or_else(|| definitions[entry_id].method.loc.clone());
        ensure!(
            entry_fn.param_count == 0,
            "{loc}: error CSXX2031: command-line 'string[] args' requires the managed GC runtime and is unavailable in {profile_label} memory profile; use top-level statements without 'args' or 'static void/int Main()'"
        );
    }

    // 3. Collect all functions to validate.
    let mut queue: VecDeque<(usize, Loc)> = VecDeque::new();
    let mut visited: HashSet<usize> = HashSet::new();

    for (id, func) in functions.iter().enumerate() {
        let def = definitions.get(id);
        let loc = def
            .map(|d| d.method.loc.clone())
            .or_else(|| func.source.as_ref().map(|(_, l)| l.clone()))
            .unwrap_or_else(|| Loc {
                file: "Freestanding.csxx".into(),
                line: 1,
                column: 1,
            });
        let is_root = Some(id) == entry
            || Some(id) == panic_handler
            || cctors.contains(&id)
            || func.linker_section.is_some()
            || matches!(func.ffi, Some(ast::FfiAttr::Export { .. }))
            || def.is_some_and(|d| {
                !is_stdlib_def(d)
                    && !contracts.is_interface(&d.class)
                    && !contracts.is_com_type(&d.class)
                    && !is_synthesized_record_string_helper(d, structs)
            });
        if is_root && visited.insert(id) {
            queue.push_back((id, loc));
        }
    }

    while let Some((fn_id, report_loc)) = queue.pop_front() {
        if let Some(def) = definitions.get(fn_id) {
            if is_inline_span_slice_helper(def) {
                continue;
            }
            ensure!(
                !def.method.is_async,
                "{}: error CSXX2031: async method '{}' requires the managed task/GC runtime and is unavailable in {profile_label} memory profile",
                report_loc,
                def.method.name
            );
            if is_kernel
                && let Some(ast::FfiAttr::Import { library, .. }) = &def.method.ffi
                && library != "__Internal"
            {
                bail!(
                    "{}: error CSXX2031: dynamic [DllImport(\"{library}\")] requires OS dynamic loading (dlopen/LoadLibrary) and is unavailable in Kernel (--bare-metal) profile; use [DllImport(\"__Internal\")]",
                    report_loc
                );
            }
        }
        let func = &functions[fn_id];
        let fn_loc = definitions
            .get(fn_id)
            .filter(|d| !is_stdlib_def(d))
            .map(|d| d.method.loc.clone())
            .unwrap_or_else(|| report_loc.clone());

        check_type(&fn_loc, &func.ret, "return type", contracts, is_kernel)?;
        for local_ty in &func.locals {
            check_type(
                &fn_loc,
                local_ty,
                "local or parameter",
                contracts,
                is_kernel,
            )?;
        }

        let in_stdlib = definitions.get(fn_id).is_some_and(is_stdlib_def);
        let mut line_loc = fn_loc.clone();
        check_stmt(
            &func.body,
            in_stdlib,
            &mut line_loc,
            definitions,
            contracts,
            is_kernel,
            &mut visited,
            &mut queue,
        )?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn check_stmt(
    stmt: &Stmt,
    in_stdlib: bool,
    loc: &mut Loc,
    definitions: &[Definition],
    contracts: &super::interfaces::Contracts,
    is_kernel: bool,
    visited: &mut HashSet<usize>,
    queue: &mut VecDeque<(usize, Loc)>,
) -> Result<()> {
    match stmt {
        Stmt::Located(line, inner) => {
            let prev = loc.line;
            if !in_stdlib && !is_stdlib_loc(loc) {
                loc.line = *line;
            }
            let res = check_stmt(
                inner,
                in_stdlib,
                loc,
                definitions,
                contracts,
                is_kernel,
                visited,
                queue,
            );
            loc.line = prev;
            res
        }
        Stmt::Block(items) => {
            for item in items {
                check_stmt(
                    item,
                    in_stdlib,
                    loc,
                    definitions,
                    contracts,
                    is_kernel,
                    visited,
                    queue,
                )?;
            }
            Ok(())
        }
        Stmt::Throw(_) => {
            if in_stdlib {
                return Ok(());
            }
            bail!(
                "{loc}: error CSXX2031: 'throw' requires managed exception objects and is unavailable in Freestanding/Kernel memory profile"
            )
        }
        Stmt::Try {
            body,
            catches,
            finally,
        } => {
            ensure!(
                catches.is_empty(),
                "{loc}: error CSXX2031: 'try/catch' exception handling requires the managed GC runtime and is unavailable in Freestanding/Kernel memory profile (deterministic 'using' and 'try/finally' are supported)"
            );
            check_stmt(
                body,
                in_stdlib,
                loc,
                definitions,
                contracts,
                is_kernel,
                visited,
                queue,
            )?;
            if let Some(fin) = finally {
                check_stmt(
                    fin,
                    in_stdlib,
                    loc,
                    definitions,
                    contracts,
                    is_kernel,
                    visited,
                    queue,
                )?;
            }
            Ok(())
        }
        Stmt::Expr(e) | Stmt::Return(Some(e)) => {
            check_expr(e, loc, definitions, contracts, is_kernel, visited, queue)
        }
        Stmt::If(cond, yes, no) => {
            check_expr(cond, loc, definitions, contracts, is_kernel, visited, queue)?;
            check_stmt(
                yes,
                in_stdlib,
                loc,
                definitions,
                contracts,
                is_kernel,
                visited,
                queue,
            )?;
            if let Some(alt) = no {
                check_stmt(
                    alt,
                    in_stdlib,
                    loc,
                    definitions,
                    contracts,
                    is_kernel,
                    visited,
                    queue,
                )?;
            }
            Ok(())
        }
        Stmt::While(cond, body) | Stmt::Do(cond, body) => {
            check_expr(cond, loc, definitions, contracts, is_kernel, visited, queue)?;
            check_stmt(
                body,
                in_stdlib,
                loc,
                definitions,
                contracts,
                is_kernel,
                visited,
                queue,
            )
        }
        Stmt::For(init, cond, step, body) => {
            if let Some(i) = init {
                check_stmt(
                    i,
                    in_stdlib,
                    loc,
                    definitions,
                    contracts,
                    is_kernel,
                    visited,
                    queue,
                )?;
            }
            if let Some(c) = cond {
                check_expr(c, loc, definitions, contracts, is_kernel, visited, queue)?;
            }
            if let Some(s) = step {
                check_expr(s, loc, definitions, contracts, is_kernel, visited, queue)?;
            }
            check_stmt(
                body,
                in_stdlib,
                loc,
                definitions,
                contracts,
                is_kernel,
                visited,
                queue,
            )
        }
        Stmt::TypeSwitch { receiver, cases } => {
            check_expr(
                receiver,
                loc,
                definitions,
                contracts,
                is_kernel,
                visited,
                queue,
            )?;
            for (_, body) in cases {
                check_stmt(
                    body,
                    in_stdlib,
                    loc,
                    definitions,
                    contracts,
                    is_kernel,
                    visited,
                    queue,
                )?;
            }
            Ok(())
        }
        Stmt::Break | Stmt::Continue | Stmt::Return(None) | Stmt::Unreachable => Ok(()),
    }
}

fn check_expr(
    expr: &Expr,
    loc: &Loc,
    definitions: &[Definition],
    contracts: &super::interfaces::Contracts,
    is_kernel: bool,
    visited: &mut HashSet<usize>,
    queue: &mut VecDeque<(usize, Loc)>,
) -> Result<()> {
    let profile_label = if is_kernel {
        "Kernel (--bare-metal)"
    } else {
        "Freestanding (--no-gc)"
    };
    check_type(loc, &expr.ty, "expression", contracts, is_kernel)?;
    match &expr.kind {
        E::Load(_)
        | E::Static(_)
        | E::Address(_)
        | E::Const(_)
        | E::Float(_)
        | E::Decimal(_)
        | E::String(_)
        | E::Null => Ok(()),
        E::Array(..) | E::Matrix(..) => bail!(
            "{loc}: error CSXX2031: heap array allocation requires the managed GC runtime and is unavailable in {profile_label} memory profile; use stackalloc Span<T> or NativeBuffer<T>"
        ),
        E::NewObject { .. }
        | E::RecordCopy(..)
        | E::AsInterface(..)
        | E::IsInstance(..)
        | E::ObjectField(..)
        | E::InstanceCall(..)
        | E::CollectionInit(..)
        | E::Item { .. } => bail!(
            "{loc}: error CSXX2031: managed object allocation or dispatch requires the GC runtime and is unavailable in {profile_label} memory profile"
        ),
        E::Borrow(x) | E::Deref(x) | E::Widen(x) | E::Unary(_, x) | E::Field(x, _) => {
            check_expr(x, loc, definitions, contracts, is_kernel, visited, queue)
        }
        E::Length(x) => {
            if matches!(x.ty, Type::Array(_) | Type::Matrix(_, _) | Type::ArrayBase) {
                bail!(
                    "{loc}: error CSXX2031: managed array operations are unavailable in {profile_label} memory profile"
                );
            }
            check_expr(x, loc, definitions, contracts, is_kernel, visited, queue)
        }
        E::Binary(op, a, b) => {
            if op == "+" && expr.ty == Type::String {
                bail!(
                    "{loc}: error CSXX2031: runtime string concatenation/interpolation allocates on the managed heap and is unavailable in {profile_label} memory profile"
                );
            }
            check_expr(a, loc, definitions, contracts, is_kernel, visited, queue)?;
            check_expr(b, loc, definitions, contracts, is_kernel, visited, queue)
        }
        E::Assign {
            op, target, value, ..
        } => {
            if op.is_some() && expr.ty == Type::String {
                bail!(
                    "{loc}: error CSXX2031: runtime string concatenation allocates on the managed heap and is unavailable in {profile_label} memory profile"
                );
            }
            check_expr(
                target,
                loc,
                definitions,
                contracts,
                is_kernel,
                visited,
                queue,
            )?;
            check_expr(
                value,
                loc,
                definitions,
                contracts,
                is_kernel,
                visited,
                queue,
            )
        }
        E::Sequence(a, b) | E::Index(a, b) => {
            check_expr(a, loc, definitions, contracts, is_kernel, visited, queue)?;
            check_expr(b, loc, definitions, contracts, is_kernel, visited, queue)
        }
        E::Cell(base, indices) => {
            check_expr(base, loc, definitions, contracts, is_kernel, visited, queue)?;
            for index in indices {
                check_expr(
                    index,
                    loc,
                    definitions,
                    contracts,
                    is_kernel,
                    visited,
                    queue,
                )?;
            }
            Ok(())
        }
        E::Choice(a, b, c) => {
            check_expr(a, loc, definitions, contracts, is_kernel, visited, queue)?;
            check_expr(b, loc, definitions, contracts, is_kernel, visited, queue)?;
            if let Some(alt) = c {
                check_expr(alt, loc, definitions, contracts, is_kernel, visited, queue)?;
            }
            Ok(())
        }
        E::Struct(base, fields) => {
            if let Some(b) = base {
                check_expr(b, loc, definitions, contracts, is_kernel, visited, queue)?;
            }
            for (_, v) in fields {
                check_expr(v, loc, definitions, contracts, is_kernel, visited, queue)?;
            }
            Ok(())
        }
        E::Call(callee_id, args) => {
            for arg in args {
                check_expr(arg, loc, definitions, contracts, is_kernel, visited, queue)?;
            }
            if let Some(def) = definitions.get(*callee_id)
                && is_inline_span_slice_helper(def)
            {
                return Ok(());
            }
            if visited.insert(*callee_id) {
                queue.push_back((*callee_id, loc.clone()));
            }
            Ok(())
        }
        E::Builtin(op, args) => {
            if let Some(reason) = is_allowed_freestanding_builtin(op, args, contracts, is_kernel) {
                bail!(
                    "{loc}: error CSXX2031: {reason} is unavailable in {profile_label} memory profile"
                );
            }
            if matches!(
                op,
                Builtin::Interlocked(_) | Builtin::VolatileRead | Builtin::VolatileWrite
            ) && args
                .first()
                .is_some_and(|a| matches!(&a.ty, Type::ByRef(inner, _) if **inner == Type::String))
            {
                bail!(
                    "{loc}: error CSXX2031: atomic/volatile string access requires the managed GC runtime and is unavailable in {profile_label} memory profile"
                );
            }
            for arg in args {
                check_expr(arg, loc, definitions, contracts, is_kernel, visited, queue)?;
            }
            Ok(())
        }
    }
}
