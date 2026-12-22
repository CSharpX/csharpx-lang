//! Resolved, typed program. Function and local indices are stable within one build.
pub use crate::ast::Type;
pub(crate) mod bounds;
pub(crate) mod walk;

#[derive(Debug)]
pub struct Program {
    // Derived from the final typed bodies, never cached with individual functions.
    pub array_bounds: Vec<bounds::Facts>,
    pub records: std::collections::HashSet<String>,
    pub stream_classes: std::collections::HashSet<String>,
    pub tasks: bool,
    pub entry: Option<usize>,
    pub functions: Vec<Function>,
    pub structs: Vec<crate::ast::Struct>,
}

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug)]
pub struct Function {
    pub source: Option<(String, crate::ast::Loc)>,
    pub external: Option<String>,
    #[serde(default)]
    pub ffi: Option<crate::ast::FfiAttr>,
    pub separate_frame: bool, // synchronous stack region before suspension
    pub ret: Type,
    pub param_count: usize, // params occupy the first N local slots
    pub locals: Vec<Type>,
    #[serde(default)]
    pub local_names: Vec<(usize, String, usize)>,
    pub body: Stmt,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Catch {
    pub slot: usize,
    pub classes: Vec<String>,
    pub body: Stmt,
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Stmt {
    Throw(Expr),
    Try {
        body: Box<Stmt>,
        catches: Vec<Catch>,
        finally: Option<Box<Stmt>>,
    },
    Located(usize, Box<Stmt>),
    Block(Vec<Stmt>),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    Do(Expr, Box<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    Return(Option<Expr>),
    Break,
    Continue,
    Unreachable,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Expr {
    pub ty: Type,
    pub kind: ExprKind,
}

#[derive(Serialize, Deserialize, Debug)]
pub enum ExprKind {
    Const(i64),
    Float(f64),
    Decimal([u64; 2]),
    String(String),
    Null,
    Load(usize),
    Address(usize),
    Borrow(Box<Expr>),
    Deref(Box<Expr>),
    Widen(Box<Expr>),
    Sequence(Box<Expr>, Box<Expr>),
    Choice(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Length(Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Cell(Box<Expr>, Box<Expr>, Box<Expr>),
    Matrix(Box<Expr>, Box<Expr>, Vec<Expr>),
    Item {
        receiver: Box<Expr>,
        index: Box<Expr>,
        get: usize,
        set: usize,
    },
    Array(Box<Expr>, Vec<Expr>),
    // An absent receiver starts a zero-filled value. A with expression
    // starts from the already evaluated snapshot instead.
    Struct(Option<Box<Expr>>, Vec<(usize, Expr)>),
    Field(Box<Expr>, usize),
    NewObject {
        constructor: Option<usize>,
        args: Vec<Expr>,
        fields: Vec<(usize, Expr)>,
    },
    CollectionInit(Box<Expr>, Vec<(usize, Vec<Expr>)>),
    RecordCopy(Box<Expr>, Vec<(usize, Expr)>),
    ObjectField(Box<Expr>, usize),
    InstanceCall(usize, Box<Expr>, Vec<Expr>),
    AsInterface(Box<Expr>),
    IsInstance(Box<Expr>, String),
    Assign {
        target: Box<Expr>,
        op: Option<String>,
        value: Box<Expr>,
        postfix: bool,
    },
    Call(usize, Vec<Expr>),
    Builtin(Builtin, Vec<Expr>),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub enum AtomicOp {
    Increment,
    Decrement,
    Add,
    Exchange,
    CompareExchange,
    Read,
}

// Property selectors for csxx_queue_query in runtime/queue.c.
#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub enum QueueProperty {
    Count = 0,
    Capacity = 1,
    AddingCompleted = 2,
    Completed = 3,
    Supported = 4,
    Completion = 5,
}

// Operations in runtime/channels.c. Read and Write reserve an item or slot.
// The other two operations only observe readiness.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelOp {
    Read = 0,
    Write = 1,
    Readable = 2,
    Writable = 3,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub enum Builtin {
    StackBytes(u32),
    // Compiler-only address within the proven range of an integral vector.
    ArrayOffset,
    PoolShared,
    PoolRent,
    PoolReturn,
    PoolCheck,
    ViewArray,
    ViewCast,
    ViewCopy,
    ViewFill,
    ChannelInit,
    ChannelBind,
    ChannelComplete,
    ChannelAsync(ChannelOp),
    Interlocked(AtomicOp),
    QueuePush,
    QueueRead { remove: bool },
    QueueQuery(QueueProperty),
    QueueLimit,
    QueueComplete,
    QueueSnapshot,
    QueueClear { dispose: bool },
    NumericCast,
    CheckedNumericCast,
    ScalarText,
    DeconstructValue,
    HasFlag,
    Dimension,
    Rank,
    NewToken,
    Cancel,
    Cancelled,
    Spawn { id: usize, instance: bool },
    WhenAll,
    WhenAny,
    FileAsync(crate::stdlib::FileOp),
    ReadBytes,
    WriteBytes,
    StreamOpen,
    StreamTransfer,
    StreamCompleted,
    StreamBusy,
    StreamLength,
    StreamRead,
    StreamWrite,
    StreamFlush,
    StreamSync,
    StreamClose,
    CopyBytes,
    Wait,
    Await,
    Delay,
    Ready,
    Sleep,
    Hash,
    Equal,
    DefaultValue,
    ExceptionStackTrace,
    ExceptionToString,
    StringChar,
    StringToCharArray,
    StringFromChars,
    CharOp(u8),
    UtcNowTicks,
    LocalOffsetMinutes,
    RandomGuidBytes,
    RegexValidate,
    RegexMatch,
    EnvGet,
    EnvSet,
    EnvAll,
    EnvGetCwd,
    EnvSetCwd,
    EnvInfo(u8),
    EnvExit,
    ProcessRun,
    PointerSize,
    PtrCast,
    SizeOf,
    StructureToPtr,
    PtrToStructure,
    CallbackPtr(usize),
    NatLibLoad { throw_on_fail: bool },
    NatLibExport { throw_on_fail: bool },
    NatLibFree,
    MarshalAlloc,
    MarshalFree,
    MarshalStrToUtf8,
    MarshalUtf8ToStr,
    MarshalRead { width: u8 },
    MarshalWrite { width: u8 },
    MarshalCopyToPtr,
    MarshalCopyFromPtr,
    Require(Requirement),
    Print { newline: bool, stderr: bool },
    ReadLine,
    Parse,
    TryParse { bits: u8 },
    DecodeUtf8,
    EncodeUtf8,
    TaskCompleted,
    JsonScan,
    JsonInteger,
    JsonEquals,
    JsonText,
    JsonQuote,
    SqliteOpen,
    SqliteClose,
    SqliteRun,
    SqliteLastId,
    PostgresOpen,
    PostgresNew,
    PostgresState,
    PostgresAsync,
    PostgresCompleted,
    PostgresClose,
    PostgresRun,
    PostgresClearPool,
    Listen,
    ListenV2,
    ListenPort,
    ListenTls,
    ListenSignal,
    ListenDrain,
    ListenBuffered,
    ListenAccept,
    ListenReply,
    ListenReplyAsync,
    ListenReplyBytes,
    ListenReplyBytesAsync,
    ListenStreamChunk,
    ListenStreamChunkAsync,
    ListenStreamStartAsync,
    ListenCloseConn,
    ListenIsOpen,
    ListenWsKey,
    ListenWsRecv,
    ListenWsRecvAsync,
    ListenTakeRequest,
    ListenTakeRawBody,
    ListenTakeHeaders,
    ListenBearer,
    JwtVerify,
    JwtText,
    RateClock,
    Timestamp,
    ListenStop,
    HttpReceive,
    Trim,
    CompareOrdinal,
    DelegateTarget,
    Contains,
    StringIndexOf,
    StartsWith,
    EndsWith,
    ByteIndexOf,
    ByteRange,
    XxHash32,
    ByteSequenceEqual,
    ParseSlice,
    Replace,
    Split,
    SplitView,
    ViewLength,
    ViewText,
    ViewInteger,
    Join,
    Substring,
    ReadFile,
    WriteFile { append: bool },
    FileExists,
    Sqrt,
    Abs,
    Min,
    Max,
    Align(i32),
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy)]
pub enum Requirement {
    Range,
    Argument,
    Key,
    Operation,
}

impl Requirement {
    pub fn exception(self) -> &'static str {
        match self {
            Self::Range => "System.ArgumentOutOfRangeException",
            Self::Argument => "System.ArgumentException",
            Self::Key => "System.Collections.Generic.KeyNotFoundException",
            Self::Operation => "System.InvalidOperationException",
        }
    }
}
