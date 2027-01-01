//! Collection is synchronous. A loop can poll only between statements, but its
//! caller might be halfway through an expression. Pass that caller's references
//! in an explicit frame to any method that can reach a poll. LLVM moves live
//! frames into the coroutine allocation when a caller can suspend.
use super::{Emitter, Expr, ExprKind, Function, Program, Stmt, Type, ty};
use std::{
    collections::{BTreeSet, HashMap},
    fmt::Write,
};

#[derive(Clone, Copy, Default, PartialEq)]
struct Effects {
    allocates: bool,
    polls: bool,
    throws: bool,
    faults: bool,
    handles: bool,
    suspends: bool,
    spawns: bool,
    transfers_bytes: bool,
}

impl Effects {
    fn combine(self, other: Self) -> Self {
        Self {
            allocates: self.allocates || other.allocates,
            polls: self.polls || other.polls,
            throws: self.throws || other.throws,
            faults: self.faults || other.faults,
            handles: self.handles || other.handles,
            suspends: self.suspends || other.suspends,
            spawns: self.spawns || other.spawns,
            transfers_bytes: self.transfers_bytes || other.transfers_bytes,
        }
    }
}

// Collect the direct call graph on the first effects pass. Async arguments
// run in the caller, but a spawned body begins a new native stack.
struct Calls<'a> {
    delegates: Option<&'a mut BTreeSet<usize>>,
    addressed: Option<&'a mut BTreeSet<(usize, usize)>>,
    effects: &'a [Effects],
    static_cctors: &'a [Option<usize>],
    com_calls: &'a [crate::hir::ComCallSpec],
    export_effects: Effects,
    current_fn: Option<usize>,
    record: Option<(&'a mut Vec<usize>, &'a mut Vec<usize>)>,
}

impl Calls<'_> {
    fn direct(&mut self, id: usize) -> Effects {
        if let Some((out, _)) = &mut self.record {
            out.push(id);
        }
        self.effects[id]
    }
}

fn expressions(items: &[Expr], calls: &mut Calls<'_>) -> Effects {
    items.iter().fold(Effects::default(), |all, e| {
        all.combine(expression(e, calls))
    })
}

fn expression(e: &Expr, calls: &mut Calls<'_>) -> Effects {
    use crate::hir::Builtin as Op;
    use ExprKind::*;
    let mut effects = match &e.kind {
        Cell(a, indices) => expression(a, calls).combine(expressions(indices, calls)),
        Matrix(extents, values) => expressions(extents, calls).combine(expressions(values, calls)),
        Array(n, values) => expression(n, calls).combine(expressions(values, calls)),
        ObjectField(obj, _) | Length(obj) | Unary(_, obj) => expression(obj, calls),
        Field(obj, _)
        | AsInterface(obj)
        | IsInstance(obj, _)
        | Borrow(obj)
        | Deref(obj)
        | Widen(obj) => {
            return expression(obj, calls);
        }
        NewObject {
            constructor,
            args,
            fields,
        } => {
            let mut effects = expressions(args, calls);
            if let Some(id) = constructor {
                effects = effects.combine(calls.direct(*id));
            }
            fields.iter().fold(effects, |all, (_, value)| {
                all.combine(expression(value, calls))
            })
        }
        RecordCopy(base, fields) => fields
            .iter()
            .fold(expression(base, calls), |all, (_, value)| {
                all.combine(expression(value, calls))
            }),
        InstanceCall(id, receiver, args) => calls
            .direct(*id)
            .combine(expression(receiver, calls))
            .combine(expressions(args, calls)),
        CollectionInit(object, items) => {
            return items
                .iter()
                .fold(expression(object, calls), |all, (id, args)| {
                    all.combine(calls.direct(*id))
                        .combine(expressions(args, calls))
                });
        }
        Item {
            receiver,
            index,
            get,
            ..
        } => calls
            .direct(*get)
            .combine(expression(receiver, calls))
            .combine(expression(index, calls)),
        Struct(base, fields) => {
            let effects = base
                .as_ref()
                .map_or_else(Effects::default, |e| expression(e, calls));
            return fields.iter().fold(effects, |all, (_, value)| {
                all.combine(expression(value, calls))
            });
        }
        Choice(test, yes, no) => {
            let mut effects = expression(test, calls).combine(expression(yes, calls));
            if let Some(no) = no {
                effects = effects.combine(expression(no, calls));
            }
            return effects;
        }
        Sequence(a, b) | Binary(_, a, b) | Index(a, b) => {
            expression(a, calls).combine(expression(b, calls))
        }
        Assign {
            target, op, value, ..
        } => {
            let store = if let Item {
                receiver,
                index,
                get,
                set,
            } = &target.kind
            {
                let mut invoked = calls.direct(*set);
                if op.is_some() {
                    invoked = invoked.combine(calls.direct(*get));
                }
                invoked.faults = true;
                invoked
                    .combine(expression(receiver, calls))
                    .combine(expression(index, calls))
            } else {
                expression(target, calls)
            };
            store.combine(expression(value, calls))
        }
        Call(id, args) => return calls.direct(*id).combine(expressions(args, calls)),
        Builtin(_, args) => expressions(args, calls),
        Static(id) => {
            if let Some(Some(cctor)) = calls.static_cctors.get(*id).copied()
                && calls.current_fn != Some(cctor)
            {
                return calls.direct(cctor);
            }
            return Effects::default();
        }
        Address(slot) => {
            if let (Some(addressed), Some(id)) = (&mut calls.addressed, calls.current_fn) {
                addressed.insert((id, *slot));
            }
            return Effects::default();
        }
        String(_) | Const(_) | Float(_) | Decimal(_) | Null | Load(_) => {
            return Effects::default();
        }
    };
    // Async calls lower to Spawn, never a direct Call into a suspending
    // function. Only the method containing an await becomes a coroutine.
    if let Builtin(Op::Spawn { id, .. }, _) = &e.kind {
        effects.spawns = true;
        if let Some((_, workers)) = &mut calls.record {
            workers.push(*id);
        }
    }
    if let Builtin(Op::DelegatePtr(Some(id)), _) = &e.kind
        && let Some(set) = &mut calls.delegates
    {
        set.insert(*id);
    }
    effects.transfers_bytes |= matches!(&e.kind, Builtin(Op::StreamTransfer, _));
    effects.suspends |= matches!(&e.kind, Builtin(Op::Await | Op::Delay, _));
    effects.throws |= matches!(&e.kind, Builtin(Op::Await | Op::Wait | Op::ThrowValue, _));
    if matches!(
        &e.kind,
        Builtin(
            Op::ComCreate { .. }
                | Op::ComQueryInterface { .. }
                | Op::ComCall(_)
                | Op::ComRelease { .. }
                | Op::ComGetIUnknown
                | Op::ComWrapIUnknown { .. }
                | Op::ComRawAddRef
                | Op::ComRawRelease
                | Op::ComRawQueryInterface,
            _
        )
    ) {
        effects.allocates |= calls.export_effects.allocates;
        effects.polls |= calls.export_effects.polls || calls.export_effects.allocates;
        effects.throws |= calls.export_effects.throws;
        effects.faults |= calls.export_effects.faults;
    }
    // A fault can unwind through any number of otherwise pure helpers.
    // Keep it separate from explicit throws so programs with no handler
    // or worker boundary still use the direct fatal checks.
    effects.faults |= match &e.kind {
        Cell(..)
        | Index(..)
        | Length(_)
        | Array(..)
        | Matrix(..)
        | ObjectField(..)
        | RecordCopy(..)
        | InstanceCall(..)
        | Item { .. } => true,
        Unary(op, inner) => op.starts_with("checked") || (inner.ty == Type::Decimal && op == "/"),
        Binary(op, lhs, _) => {
            op.starts_with("checked")
                || matches!(op.as_str(), "/" | "%")
                || (lhs.ty == Type::Decimal && matches!(op.as_str(), "+" | "-" | "*"))
        }
        Assign {
            target,
            op: Some(op),
            ..
        } => {
            op.starts_with("checked")
                || matches!(op.as_str(), "/" | "%")
                || (target.ty == Type::Decimal && matches!(op.as_str(), "+" | "-" | "*"))
        }
        Builtin(Op::DelegatePtr(_), _) => true,
        Builtin(Op::ScalarText, args) => {
            args.len() == 2
                || args
                    .first()
                    .is_some_and(|a| matches!(a.ty, Type::Char | Type::Decimal))
        }
        Builtin(Op::NumericCast, args) => {
            (e.ty == Type::Decimal && args.first().is_some_and(|a| a.ty.floating()))
                || args
                    .first()
                    .is_some_and(|a| a.ty == Type::Decimal && !e.ty.floating())
        }
        Builtin(Op::Simd(simd_op), _) => matches!(
            simd_op,
            crate::hir::SimdIntrinsic::GetElement
                | crate::hir::SimdIntrinsic::WithElement
                | crate::hir::SimdIntrinsic::Load
                | crate::hir::SimdIntrinsic::Store
        ),
        Builtin(Op::InlineArrayIndex { .. }, _) => true,
        Builtin(Op::ViewCopy, _) => e.ty == Type::Void,
        Builtin(op, _) => matches!(
            op,
            Op::ViewArray
                | Op::PoolCheck
                | Op::PoolReturn
                | Op::PoolRent
                | Op::Spawn { .. }
                | Op::WhenAll
                | Op::WhenAny
                | Op::FileAsync(_)
                | Op::ListenReplyAsync
                | Op::ListenReplyBytesAsync
                | Op::ListenStreamChunkAsync
                | Op::ListenStreamStartAsync
                | Op::ListenWsRecvAsync
                | Op::Ready
                | Op::Delay
                | Op::Sleep
                | Op::Cancelled
                | Op::ChannelAsync(_)
                | Op::QueueQuery(_)
                | Op::QueuePush
                | Op::QueueRead { .. }
                | Op::QueueSnapshot
                | Op::QueueComplete
                | Op::ThrowValue
                | Op::Require(_)
                | Op::Rank
                | Op::RectangularCopy
                | Op::Dimension
                | Op::Abs
                | Op::CheckedNumericCast
                | Op::Parse
                | Op::DecodeUtf8
                | Op::EncodeUtf8
                | Op::ReadBytes
                | Op::WriteBytes
                | Op::StreamOpen
                | Op::StreamTransfer
                | Op::PostgresAsync
                | Op::StreamCompleted
                | Op::StreamLength
                | Op::StreamRead
                | Op::StreamWrite
                | Op::StreamFlush
                | Op::StreamSync
                | Op::StreamClose
                | Op::CopyBytes
                | Op::BufferByteLength
                | Op::BufferBlockCopy
                | Op::ReadFile
                | Op::WriteFile { .. }
                | Op::Trim
                | Op::Split
                | Op::SplitView
                | Op::ViewLength
                | Op::ViewText
                | Op::ViewInteger
                | Op::Join
                | Op::Contains
                | Op::StringIndexOf
                | Op::StartsWith
                | Op::EndsWith
                | Op::ParseSlice
                | Op::Replace
                | Op::Substring
                | Op::Hash
                | Op::ExceptionStackTrace
                | Op::ExceptionToString
                | Op::StringChar
                | Op::StringToCharArray
                | Op::StringFromChars
                | Op::RegexValidate
                | Op::RegexMatch
                | Op::EnvGet
                | Op::EnvSet
                | Op::EnvGetCwd
                | Op::EnvSetCwd
                | Op::ProcessRun
                | Op::NatLibLoad {
                    throw_on_fail: true
                }
                | Op::NatLibExport {
                    throw_on_fail: true
                }
                | Op::MarshalAlloc
                | Op::MarshalUtf8ToStr
                | Op::MarshalUtf16ToStr { .. }
                | Op::MarshalRead { .. }
                | Op::MarshalWrite { .. }
                | Op::MarshalCopyToPtr
                | Op::MarshalCopyFromPtr
                | Op::UnboxValue
                | Op::InvalidCast
                | Op::ComCreate { .. }
                | Op::ComQueryInterface { .. }
                | Op::ComCall(_)
                | Op::ComRelease { .. }
                | Op::ComGetIUnknown
                | Op::ComWrapIUnknown { .. }
                | Op::ComRawAddRef
                | Op::ComRawRelease
                | Op::ComRawQueryInterface
                | Op::NativeMemAlloc
                | Op::NativeMemAlignedAlloc
                | Op::NativeMemClear
                | Op::NativeMemFill
                | Op::NativeMemCopy
                | Op::NativeBufAlloc
                | Op::NativeBufLength
                | Op::NativeBufClear
                | Op::NativeBufSpan
                | Op::NativeBufPtr
                | Op::NativeBufMove
                | Op::NativeArenaCreate
                | Op::NativeArenaBytesUsed
                | Op::NativeArenaCapacityBytes
                | Op::NativeArenaAllocSpan
                | Op::NativeArenaAllocAligned
                | Op::NativeArenaReset
                | Op::NativeArenaMove
                | Op::SocketBindIp
                | Op::SocketBindUnix
                | Op::SocketListen
                | Op::SocketConnectIp
                | Op::SocketConnectUnix
                | Op::SocketAccept
                | Op::SocketSendArr
                | Op::SocketRecvArr
                | Op::SocketSendSpan
                | Op::SocketRecvSpan
                | Op::SocketSendPtr
                | Op::SocketRecvPtr
                | Op::SocketSendToArr
                | Op::SocketRecvFromArr
                | Op::SocketSetOpt
                | Op::SocketInfo
                | Op::SocketAddr
                | Op::SocketShutdown
                | Op::PipeCreateServer
                | Op::PipeWaitConnection
                | Op::PipeCreateClient
                | Op::PipeRead
                | Op::PipeWrite
                | Op::ProcStart
                | Op::ProcWriteStdin
                | Op::ProcReadArr
                | Op::ProcReadLine
                | Op::ProcReadToEnd
                | Op::ProcWait
                | Op::ProcKill
                | Op::ProcKillPid
                | Op::StreamLock
                | Op::MmfCreateFromFile
                | Op::MmfCreateNamed
                | Op::MmfMapView
                | Op::MmfViewPtr
                | Op::MmfViewFlush
                | Op::FsChmod
                | Op::FsSymLink
                | Op::FsReadLink
                | Op::FsHardLink
                | Op::RegOpen
                | Op::RegQuery
                | Op::RegQueryBytes
                | Op::RegSet
                | Op::RegDeleteValue
                | Op::RegDeleteTree
                | Op::StructureToPtr
                | Op::PtrToStructure
                | Op::MathRound
                | Op::MathSign
                | Op::MathClamp
                | Op::StringCase { .. }
                | Op::StringTrimEx { .. }
                | Op::StringPad { .. }
                | Op::StringRepeatChar
                | Op::StringFromCharSlice
                | Op::StringSearchEx { .. }
                | Op::StringEdit { .. }
                | Op::StringSplitEx
                | Op::PathFull
                | Op::PathTemp
                | Op::PathTempFile
                | Op::DirCreate
                | Op::DirDelete
                | Op::DirList
                | Op::FileDelete
                | Op::FileCopy
                | Op::FsMove
                | Op::FileReadLines
                | Op::FileWriteLines { .. }
        ),
        _ => false,
    };
    effects.allocates |= match &e.kind {
        Array(..) | Matrix(..) | NewObject { .. } | RecordCopy(..) => true,
        ObjectField(obj, _) => obj.ty.shared_cell() && e.ty == Type::String,
        Binary(op, ..) => op == "+" && e.ty == Type::String,
        Assign { op: Some(_), .. } => e.ty == Type::String,
        Builtin(
            Op::ScalarText
            | Op::RectangularCopy
            | Op::BoxValue
            | Op::FlatArrayView
            | Op::TaskCompleted
            | Op::TaskFaulted
            | Op::PoolRent
            | Op::NewToken
            | Op::ChannelAsync(_)
            | Op::QueueSnapshot
            | Op::QueueQuery(crate::hir::QueueProperty::Completion)
            | Op::Spawn { .. }
            | Op::WhenAll
            | Op::WhenAny
            | Op::FileAsync(_)
            | Op::Wait
            | Op::Await
            | Op::DecodeUtf8
            | Op::JsonScan
            | Op::JsonText
            | Op::JsonQuote
            | Op::SqliteOpen
            | Op::SqliteRun
            | Op::PostgresOpen
            | Op::PostgresRun
            | Op::PostgresNew
            | Op::PostgresAsync
            | Op::PostgresCompleted
            | Op::Listen
            | Op::ListenAccept
            | Op::ListenReply
            | Op::ListenReplyAsync
            | Op::ListenTakeRequest
            | Op::HttpReceive
            | Op::ReadLine
            | Op::ReadBytes
            | Op::StreamOpen
            | Op::StreamTransfer
            | Op::StreamCompleted
            | Op::ReadFile
            | Op::Trim
            | Op::Align(_)
            | Op::Split
            | Op::SplitView
            | Op::ViewText
            | Op::Replace
            | Op::Join
            | Op::Substring
            | Op::ExceptionStackTrace
            | Op::ExceptionToString
            | Op::StringToCharArray
            | Op::StringFromChars
            | Op::StringCase { .. }
            | Op::StringTrimEx { .. }
            | Op::StringPad { .. }
            | Op::StringRepeatChar
            | Op::StringFromCharSlice
            | Op::StringEdit { .. }
            | Op::StringSplitEx
            | Op::RandomGuidBytes
            | Op::EnvGet
            | Op::EnvAll
            | Op::EnvGetCwd
            | Op::PathFull
            | Op::PathTemp
            | Op::PathTempFile
            | Op::DirCreate
            | Op::DirList
            | Op::FileReadLines
            | Op::FileWriteLines { .. }
            | Op::EnvInfo(3 | 4 | 6 | 8 | 9)
            | Op::ProcessRun
            | Op::MarshalUtf8ToStr
            | Op::MarshalUtf16ToStr { .. }
            | Op::SocketErrorText
            | Op::SocketAddr
            | Op::SocketRecvFromArr
            | Op::ProcReadLine
            | Op::ProcReadToEnd
            | Op::FsReadLink
            | Op::RegQuery
            | Op::RegQueryBytes
            | Op::RegEnumNames,
            _,
        ) => true,
        Builtin(Op::ComCall(id), _) => calls.com_calls.get(*id as usize).is_some_and(|spec| {
            spec.ret == Type::String
                || spec
                    .params
                    .iter()
                    .any(|(t, _)| matches!(t, Type::ByRef(inner, _) if **inner == Type::String))
        }),
        Builtin(Op::QueuePush, args) => {
            matches!(&args[1].ty, Type::Decimal | Type::Struct(_))
        }
        Builtin(Op::QueueRead { .. }, args) => {
            matches!(
                &args[1].ty,
                Type::ByRef(item, _)
                    if matches!(
                        **item,
                        Type::String | Type::Class(_) | Type::Decimal | Type::Struct(_)
                    )
            )
        }
        Builtin(Op::Print { .. }, args) => args.first().is_some_and(|a| {
            matches!(
                a.ty,
                Type::Enum(_)
                    | Type::Char
                    | Type::SByte
                    | Type::Byte
                    | Type::Short
                    | Type::UShort
                    | Type::Half
                    | Type::BFloat16
                    | Type::Int
                    | Type::Long
                    | Type::UInt
                    | Type::ULong
                    | Type::Float
                    | Type::Double
                    | Type::Decimal
            )
        }),
        _ => false,
    };
    effects
}

fn iteration(
    test: Option<&Expr>,
    step: Option<&Expr>,
    body: &Stmt,
    calls: &mut Calls<'_>,
) -> Effects {
    let mut effects = statement(body, calls);
    for e in test.into_iter().chain(step) {
        effects = effects.combine(expression(e, calls));
    }
    effects.polls |= effects.allocates;
    effects
}

fn statement(s: &Stmt, calls: &mut Calls<'_>) -> Effects {
    match s {
        Stmt::Throw(e) => Effects {
            throws: true,
            faults: true,
            ..expression(e, calls)
        },
        Stmt::Try {
            body,
            catches,
            finally,
        } => {
            let mut effects = catches.iter().fold(statement(body, calls), |all, c| {
                all.combine(statement(&c.body, calls))
            });
            // Creating an exception allocates only on the exceptional
            // edge. A loop can revisit that edge only through a handler.
            effects.handles = true;
            effects.allocates |= !catches.is_empty() && effects.faults;
            finally
                .as_ref()
                .map_or(effects, |s| effects.combine(statement(s, calls)))
        }
        Stmt::Located(_, inner) => statement(inner, calls),
        Stmt::Block(items) => items.iter().fold(Effects::default(), |all, item| {
            all.combine(statement(item, calls))
        }),
        Stmt::Expr(e) | Stmt::Return(Some(e)) => expression(e, calls),
        Stmt::If(test, yes, no) => {
            let effects = expression(test, calls).combine(statement(yes, calls));
            no.as_ref()
                .map_or(effects, |s| effects.combine(statement(s, calls)))
        }
        Stmt::Do(test, body) | Stmt::While(test, body) => iteration(Some(test), None, body, calls),
        Stmt::For(init, test, step, body) => {
            let effects = iteration(test.as_ref(), step.as_ref(), body, calls);
            init.as_ref()
                .map_or(effects, |s| effects.combine(statement(s, calls)))
        }
        Stmt::TypeSwitch { receiver, cases } => cases
            .iter()
            .fold(expression(receiver, calls), |all, (_, b)| {
                all.combine(statement(b, calls))
            }),
        Stmt::Return(None) | Stmt::Unreachable | Stmt::Break | Stmt::Continue => Effects::default(),
    }
}

#[derive(Default)]
pub(super) struct Collector {
    pub(super) delegates: BTreeSet<usize>,
    pub(super) recover: bool,
    export_effects: Effects,
    effects: Vec<Effects>,
    pub(super) static_cctors: Vec<Option<usize>>,
    pub(super) worker_tls: Vec<bool>,
    pub(super) array_workers: bool,
    pub(super) stream_leases: bool,
    // A field path descends only into inline structs. Classes and arrays are references,
    // even when their element type is a struct containing another array.
    fields: HashMap<String, Vec<Vec<usize>>>,
    layouts: HashMap<Type, String>,
    active: bool,
    addressed: BTreeSet<(usize, usize)>,
    // Direct reference locals can live in the frame itself. Its prefix is
    // fixed for a function, while expression temporaries and indirect roots
    // are still written at the safepoint that needs them.
    frame_slots: Vec<Option<usize>>,
    fixed_roots: usize,
    locals: Vec<(usize, Type)>,
    pub(super) temporaries: Vec<(Type, String)>,
    // An outer exception can be suspended while a finally runs nested code.
    pub(super) suspended: Vec<String>,
    capacity: usize,
}

impl Collector {
    pub(super) fn analyze(&mut self, program: &Program) {
        // Resolve effects through recursive calls. A function can allocate
        // without polling, so calling it need not spill any roots.
        self.effects
            .resize(program.functions.len(), Effects::default());
        self.static_cctors = program.statics.iter().map(|s| s.cctor).collect();
        if program.memory_profile.is_no_gc() {
            self.recover = false;
            return;
        }
        let mut workers = Vec::new();
        let count = if program.tasks {
            program.functions.len()
        } else {
            0
        };
        let mut edges = vec![Vec::new(); count];
        let mut record = program.tasks;
        let mut discover_callbacks = true;
        loop {
            let mut changed = false;
            let mut export_effects = Effects::default();
            for (i, function) in program.functions.iter().enumerate() {
                if matches!(function.ffi, Some(crate::ast::FfiAttr::Export { .. }))
                    || self.delegates.contains(&i)
                {
                    export_effects = export_effects.combine(self.effects[i]);
                }
            }
            self.export_effects = export_effects;
            for (i, function) in program.functions.iter().enumerate() {
                let mut effects = statement(
                    &function.body,
                    &mut Calls {
                        delegates: discover_callbacks.then_some(&mut self.delegates),
                        addressed: discover_callbacks.then_some(&mut self.addressed),
                        effects: &self.effects,
                        static_cctors: &self.static_cctors,
                        com_calls: &program.com_calls,
                        export_effects,
                        current_fn: Some(i),
                        record: record.then(|| (&mut edges[i], &mut workers)),
                    },
                );
                if let Some(crate::ast::FfiAttr::Import { library, .. }) = &function.ffi {
                    if library != "__Internal" {
                        effects.faults = true;
                        effects.allocates = true;
                    }
                    effects.allocates |= export_effects.allocates;
                    effects.polls |= export_effects.polls;
                    effects.throws |= export_effects.throws;
                    effects.faults |= export_effects.faults;
                }
                changed |= self.effects[i] != effects;
                self.effects[i] = effects;
            }
            record = false;
            changed |= discover_callbacks && !self.delegates.is_empty();
            discover_callbacks = false;
            if !changed {
                break;
            }
        }
        // An async transfer can expose a buffer to a native thread without a
        // language-level array parameter. Follow calls from every job root,
        // including jobs created inside an ordinary helper.
        self.stream_leases = program
            .entry
            .is_none_or(|id| self.effects[id].transfers_bytes)
            || workers.iter().any(|&id| self.effects[id].transfers_bytes);
        self.array_workers = workers.iter().any(|&id| {
            let f = &program.functions[id];
            f.locals[..f.param_count]
                .iter()
                .any(|t| matches!(t, Type::Array(_) | Type::Matrix(_, _) | Type::ArrayBase))
        });
        if !workers.is_empty() {
            self.worker_tls = self.stable_regions(&edges, workers);
        }
        self.recover = program.tasks || self.effects.iter().any(|e| e.handles);
        for s in &program.structs {
            self.struct_paths(program, &s.name);
        }
    }

    // Inlining may move a helper into a coroutine. Exclude every direct
    // descendant of every coroutine, even if also used by a worker.
    // Spawn is not a direct call and starts a fresh thread-local context.
    fn stable_regions(&self, edges: &[Vec<usize>], mut workers: Vec<usize>) -> Vec<bool> {
        fn reachable(edges: &[Vec<usize>], mut todo: Vec<usize>) -> Vec<bool> {
            let mut seen = vec![false; edges.len()];
            while let Some(id) = todo.pop() {
                if !seen[id] {
                    seen[id] = true;
                    todo.extend_from_slice(&edges[id]);
                }
            }
            seen
        }
        workers.retain(|&id| self.polls(id) && !self.suspends(id));
        let mut stable = reachable(edges, workers);
        let suspending = (0..edges.len()).filter(|&id| self.suspends(id)).collect();
        for (eligible, migrates) in stable.iter_mut().zip(reachable(edges, suspending)) {
            *eligible &= !migrates;
        }
        stable
    }

    fn struct_paths(&mut self, program: &Program, name: &str) {
        if self.fields.contains_key(name) {
            return;
        }
        let s = program.structs.iter().find(|s| s.name == name).unwrap();
        let mut paths = Vec::new();
        for (i, (_, field, _)) in s.fields.iter().enumerate() {
            if let Type::Struct(inner) = field {
                self.struct_paths(program, inner);
            }
            for path in self.paths(field) {
                let mut nested = vec![i];
                nested.extend_from_slice(path);
                paths.push(nested);
            }
        }
        self.fields.insert(name.to_owned(), paths);
    }

    fn paths(&self, t: &Type) -> &[Vec<usize>] {
        const DIRECT: &[Vec<usize>] = &[Vec::new()];
        match t {
            Type::Task(_)
            | Type::Matrix(_, _)
            | Type::ArrayBase
            | Type::Array(_)
            | Type::String
            | Type::Class(_) => DIRECT,
            Type::Struct(name) => &self.fields[name],
            _ => &[],
        }
    }

    fn direct_root(&self, id: usize, slot: usize, t: &Type) -> bool {
        // Keep caller-owned ref/out storage independent of the frame seen by
        // nested calls. A struct with one reference still needs extractvalue.
        matches!(self.paths(t), [path] if path.is_empty()) && !self.addressed.contains(&(id, slot))
    }

    // All non-entry coroutines are invoked through Spawn. Unreferenced
    // Task.Delay overloads are present even in synchronous I/O programs.
    pub(super) fn single_thread(&self, entry: Option<usize>) -> bool {
        entry.is_some_and(|id| !self.suspends(id)) && !self.effects.iter().any(|e| e.spawns)
    }

    pub(super) fn is_active(&self) -> bool {
        self.active
    }

    pub(super) fn polls(&self, id: usize) -> bool {
        self.effects[id].polls
    }

    pub(super) fn suspends(&self, id: usize) -> bool {
        self.effects[id].suspends
    }

    pub(super) fn throws(&self, id: usize) -> bool {
        self.effects[id].throws || self.recover && self.effects[id].faults
    }

    pub(super) fn track(&mut self, slot: usize, t: &Type) {
        let storage = if let Type::ByRef(inner, _) = t {
            inner.as_ref()
        } else {
            t
        };
        if self.active && !self.paths(storage).is_empty() {
            self.locals.push((slot, t.clone()));
        }
    }

    pub(super) fn begin(&mut self, id: usize, f: &Function) {
        self.active = self.polls(id);
        self.locals.clear();
        self.frame_slots.clear();
        self.fixed_roots = 0;
        // Preserve mem2reg for small methods. Wide functions otherwise emit
        // O(locals * safepoints) reloads, GEPs and stores before optimization.
        const MIN_DIRECT_ROOTS: usize = 8;
        if self.active
            && f.locals
                .iter()
                .enumerate()
                .filter(|(i, t)| self.direct_root(id, *i, t))
                .nth(MIN_DIRECT_ROOTS - 1)
                .is_some()
        {
            self.frame_slots.resize(f.locals.len(), None);
        }
        for (i, t) in f.locals.iter().enumerate() {
            if !self.frame_slots.is_empty() && self.direct_root(id, i, t) {
                self.frame_slots[i] = Some(self.fixed_roots + 2);
                self.fixed_roots += 1;
            } else {
                self.track(i, t);
            }
        }
        self.capacity = self.fixed_roots;
    }

    pub(super) fn frame_slot(&self, slot: usize) -> Option<usize> {
        self.frame_slots.get(slot).copied().flatten()
    }

    pub(super) fn hold(&mut self, t: &Type, operand: &str) {
        if self.active && !self.paths(t).is_empty() {
            self.temporaries.push((t.clone(), operand.to_owned()));
        }
    }
}

impl Emitter {
    pub(super) fn reference_layout(&mut self, t: &Type) -> String {
        if let Some(symbol) = self.gc.layouts.get(t) {
            return symbol.clone();
        }
        let paths = self.gc.paths(t);
        if paths.is_empty() {
            return "null".to_owned();
        }
        let symbol = format!("@.layout.{}", self.gc.layouts.len());
        let mut offsets = vec![format!("i64 {}", paths.len())];
        for path in paths {
            let mut index = String::new();
            for field in path {
                write!(index, ", i32 {field}").unwrap();
            }
            offsets.push(format!(
                "i64 ptrtoint (ptr getelementptr ({}, ptr null, i32 0{index}) to i64)",
                ty(t)
            ));
        }
        writeln!(
            self.globals,
            "{symbol} = private constant [{} x i64] [{}]",
            offsets.len(),
            offsets.join(", ")
        )
        .unwrap();
        self.gc.layouts.insert(t.clone(), symbol.clone());
        symbol
    }

    // Reserve a single reusable frame sized for the largest spill in this
    // function. The 64-bit C ABI starts it with a parent pointer and a count.
    pub(super) fn finish_frame(&mut self, entry: usize) {
        if self.gc.capacity != 0 {
            let words = self.gc.capacity + 2;
            self.code.insert_str(
                entry,
                &format!(
                    "  %gc.frame = alloca [{words} x ptr]\n  store ptr %gc.parent, ptr %gc.frame\n"
                ),
            );
        }
    }

    pub(super) fn init_roots(&mut self, param_count: usize) {
        // Polls propagate up the call graph. A callee may inspect an out
        // pointee before its first assignment, so the caller must zero every
        // managed backing slot. Heap fields and array elements start zeroed.
        for (slot, t) in self.gc.locals.clone() {
            if slot >= param_count {
                self.line(format_args!(
                    "store {} zeroinitializer, ptr %slot{slot}",
                    ty(&t)
                ));
            }
        }
    }

    pub(super) fn frame(&mut self) -> &'static str {
        debug_assert!(self.gc.active);
        if self.gc.fixed_roots == 0
            && self.gc.locals.is_empty()
            && self.gc.temporaries.is_empty()
            && self.gc.suspended.is_empty()
        {
            return "%gc.parent";
        }
        let mut roots = self.gc.temporaries.clone();
        roots.extend(
            self.gc
                .suspended
                .iter()
                .map(|v| (Type::Class("System.Exception".to_owned()), v.clone())),
        );
        for (slot, t) in self.gc.locals.clone() {
            // An out/ref store may replace an earlier root in a caller's
            // suspended frame. Reload the pointee before every safepoint.
            let (t, address) = if let Type::ByRef(inner, _) = t {
                (
                    *inner,
                    self.value(format_args!("load ptr, ptr %slot{slot}")),
                )
            } else {
                (t, format!("%slot{slot}"))
            };
            let operand = self.value(format_args!("load {}, ptr {address}", ty(&t)));
            roots.push((t, operand));
        }
        let mut count = self.gc.fixed_roots;
        for (t, operand) in roots {
            for path in self.gc.paths(&t).to_owned() {
                let value = if path.is_empty() {
                    operand.clone()
                } else {
                    let mut indices = String::new();
                    for index in path {
                        write!(indices, ", {index}").unwrap();
                    }
                    self.value(format_args!("extractvalue {} {operand}{indices}", ty(&t)))
                };
                let addr = self.value(format_args!(
                    "getelementptr ptr, ptr %gc.frame, i64 {}",
                    count + 2
                ));
                self.line(format_args!("store ptr {value}, ptr {addr}"));
                count += 1;
            }
        }
        let length = self.value("getelementptr ptr, ptr %gc.frame, i64 1");
        let count_ty = if self.target_arch == super::ffi::TargetArch::Wasm32 {
            "i32"
        } else {
            "i64"
        };
        self.line(format_args!("store {count_ty} {count}, ptr {length}"));
        self.gc.capacity = self.gc.capacity.max(count);
        "%gc.frame"
    }

    pub(super) fn poll(&mut self, test: Option<&Expr>, step: Option<&Expr>, body: &Stmt) {
        let mut calls = Calls {
            delegates: None,
            addressed: None,
            effects: &self.gc.effects,
            static_cctors: &self.gc.static_cctors,
            com_calls: &self.com_calls,
            export_effects: self.gc.export_effects,
            current_fn: self.current_fn,
            record: None,
        };
        if !iteration(test, step, body, &mut calls).polls {
            return;
        }
        debug_assert!(self.gc.temporaries.is_empty());
        let flag = if self.local_tls {
            let address = self.value("call ptr @csxx_due_slot()");
            self.value(format_args!("load i32, ptr {address}"))
        } else {
            self.value("load i32, ptr @csxx_gc_due")
        };
        let due = self.value(format_args!("icmp ne i32 {flag}, 0"));
        let collect = self.label("gc.collect");
        let resume = self.label("gc.resume");
        self.branch(&due, collect, resume);
        self.start(collect);
        let frame = self.frame();
        self.line(format_args!("call void @csxx_gc_collect(ptr {frame})"));
        self.jump(resume);
        self.start(resume);
    }
}
