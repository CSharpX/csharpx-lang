//! These sources travel inside the compiler. Only referenced templates enter
//! the specialization queue, so programs using neither collection pay no cost.
use crate::{ast::File, parser};
use anyhow::Result;
use std::{collections::HashSet, path::Path};

pub const MEMORY: &str = "System.Memory";
pub const READONLY_MEMORY: &str = "System.ReadOnlyMemory";
pub const WRITABLE_MEMORY: &str = "System.Memory<byte>";
pub const BYTE_MEMORY: &str = "System.ReadOnlyMemory<byte>";
pub const MEMORY_OPS: &str = "System.#MemoryOps";
pub const ARRAY_POOL: &str = "System.Buffers.ArrayPool";
pub const MEMORY_POOL: &str = "System.Buffers.MemoryPool";
pub const MEMORY_OWNER: &str = "System.Buffers.IMemoryOwner";
pub const BYTE_ARRAY_POOL: &str = "System.Buffers.ArrayPool<byte>";
pub const BYTE_MEMORY_POOL: &str = "System.Buffers.MemoryPool<byte>";
pub const BYTE_MEMORY_OWNER: &str = "System.Buffers.IMemoryOwner<byte>";

pub fn is_pool(name: &str) -> bool {
    matches!(name, BYTE_ARRAY_POOL | BYTE_MEMORY_POOL)
}

pub const SPAN: &str = "System.Span";
pub const WRITABLE_VIEW: &str = "System.Span<byte>";
pub const READONLY_SPAN: &str = "System.ReadOnlySpan";
pub const BYTE_VIEW: &str = "System.ReadOnlySpan<byte>";
// '#' cannot appear in a source identifier.
pub const BYTE_VIEW_OPS: &str = "System.#ByteViewOps";

pub const LINQ: &str = "System.Linq.Enumerable";
pub const LOOKUP: &str = "System.Linq.ILookup";
pub const ORDERED: &str = "System.Linq.IOrderedEnumerable";
pub const GROUPING: &str = "System.Linq.IGrouping";
pub const SEQUENCE: &str = "System.Collections.Generic.IEnumerable";
pub const ITERATOR: &str = "System.Collections.Generic.IEnumerator";
pub const STOPWATCH: &str = "System.Diagnostics.Stopwatch";
pub const TASK: &str = "System.Threading.Tasks.Task";
pub const TOKEN: &str = "System.Threading.CancellationToken";
pub const TOKEN_SOURCE: &str = "System.Threading.CancellationTokenSource";
pub const CANCELED: &str = "System.OperationCanceledException";
pub const INTERLOCKED: &str = "System.Threading.Interlocked";
pub const THREAD: &str = "System.Threading.Thread";
pub const JSON_ELEMENT: &str = "System.Text.Json.JsonElement";
pub const JSON_SERIALIZER: &str = "System.Text.Json.JsonSerializer";
const JSON_TYPES: &[&str] = &[
    JSON_ELEMENT,
    JSON_SERIALIZER,
    "System.Text.Json.JsonDocument",
    "System.Text.Json.JsonException",
];
pub const ASYNC_DISPOSABLE: &str = "System.IAsyncDisposable";
pub const DISPOSABLE: &str = "System.IDisposable";
pub const STREAM: &str = "System.IO.Stream";
pub const FILE_STREAM: &str = "System.IO.FileStream";
pub const FILE_MODE: &str = "System.IO.FileMode";
pub const STREAM_HANDLE: &str = "System.IO.StreamHandle";
pub const MEMORY_STREAM: &str = "System.IO.MemoryStream";
const STREAM_TYPES: &[&str] = &[STREAM, FILE_STREAM, STREAM_HANDLE, MEMORY_STREAM];

pub const SQLITE: &str = "System.Data.Sqlite.SqliteConnection";
pub const SQLITE_HANDLE: &str = "System.Data.Sqlite.SqliteHandle";
const SQLITE_TYPES: &[&str] = &[SQLITE, SQLITE_HANDLE, "System.Data.Sqlite.SqliteException"];
pub const POSTGRES: &str = "System.Data.Postgres.PostgresConnection";
pub const POSTGRES_HANDLE: &str = "System.Data.Postgres.PostgresHandle";
pub const POSTGRES_EXCEPTION: &str = "System.Data.Postgres.PostgresException";
pub const POSTGRES_TRANSACTION: &str = "System.Data.Postgres.PostgresTransaction";
const POSTGRES_TYPES: &[&str] = &[
    POSTGRES,
    POSTGRES_HANDLE,
    POSTGRES_EXCEPTION,
    POSTGRES_TRANSACTION,
];

pub const LISTENER: &str = "System.Net.HttpListener";
pub const LISTENER_HANDLE: &str = "System.Net.ListenerHandle";
pub const LISTENER_RESPONSE: &str = "System.Net.HttpListenerResponse";
pub const JWT: &str = "System.Net.JwtBearer";
pub const RATE_LIMIT: &str = "System.Net.HttpRateLimit";
const ACCESS_TYPES: &[&str] = &[JWT, RATE_LIMIT, "System.Net.JwtIdentity"];
const LISTENER_TYPES: &[&str] = &[
    LISTENER,
    LISTENER_HANDLE,
    LISTENER_RESPONSE,
    "System.Net.HttpListenerContext",
    "System.Net.HttpListenerRequest",
    "System.Net.HttpListenerException",
];
pub const HTTP_CLIENT: &str = "System.Net.Http.HttpClient";
pub const HTTP_METHOD: &str = "System.Net.Http.HttpMethod";
pub const BINARY_PRIMITIVES: &str = "System.Buffers.Binary.BinaryPrimitives";
pub const XXHASH32: &str = "System.IO.Hashing.XxHash32";
pub const UTF8_PARSER: &str = "System.Buffers.Text.Utf8Parser";
pub const ENCODING: &str = "System.Text.Encoding";
const HTTP_TYPES: &[&str] = &[
    HTTP_CLIENT,
    HTTP_METHOD,
    "System.Net.Http.StringContent",
    "System.Net.Http.HttpRequestMessage",
    "System.Net.Http.HttpResponseMessage",
    "System.Net.Http.HttpRequestException",
];

const FAULT_TYPES: &[&str] = &[
    "System.SystemException",
    "System.ArithmeticException",
    "System.DivideByZeroException",
    "System.OverflowException",
    "System.IndexOutOfRangeException",
    "System.NullReferenceException",
    "System.InvalidOperationException",
    "System.ObjectDisposedException",
    "System.NotSupportedException",
    "System.FormatException",
    "System.ArgumentException",
    "System.ArgumentNullException",
    "System.ArgumentOutOfRangeException",
    "System.UnauthorizedAccessException",
    "System.IO.IOException",
    "System.IO.FileNotFoundException",
    "System.Collections.Generic.KeyNotFoundException",
];

pub fn types() -> HashSet<String> {
    [
        "System.Byte",
        "System.UInt32",
        "System.UInt64",
        "System.Int32",
        "System.Int64",
        READONLY_SPAN,
        SPAN,
        MEMORY,
        READONLY_MEMORY,
        ARRAY_POOL,
        MEMORY_POOL,
        MEMORY_OWNER,
        FILE_MODE,
        DISPOSABLE,
        ASYNC_DISPOSABLE,
        LINQ,
        GROUPING,
        ORDERED,
        LOOKUP,
        "System.Linq.Grouped",
        "System.Linq.GroupResults",
        "System.Linq.KeyedFold",
        "System.Linq.Joined",
        "System.Linq.QueryPair",
        SEQUENCE,
        ITERATOR,
        "System.Linq.RangeIterator",
        "System.Linq.Source",
        "System.Linq.Filter",
        "System.Linq.Projection",
        "System.Linq.Flatten",
        "System.Linq.Window",
        "System.Linq.Tail",
        "System.Linq.Chunks",
        "System.Linq.Defaulted",
        "System.Linq.Zipped",
        "System.Linq.Combined",
        "System.Linq.LookupKey",
        "System.Linq.IndexOrder",
        "System.Linq.OrderPlan",
        "System.Linq.OrderLevel",
        "System.Linq.PreparedOrder",
        "System.Linq.Unique",
        "System.Linq.Generator",
        "System.Linq.Reversed",
        "System.Func",
        "System.Action",
        "System.Predicate",
        "System.Comparison",
        EXCEPTION,
        PAIR,
        LIST,
        DICTIONARY,
        QUEUE,
        BLOCKING,
        CHANNEL,
        CHANNEL_READER,
        CHANNEL_WRITER,
        CHANNEL_CLOSED,
        ENCODING,
        UTF8_PARSER,
        BINARY_PRIMITIVES,
        XXHASH32,
        STOPWATCH,
        TASK,
        THREAD,
        INTERLOCKED,
        TOKEN,
        TOKEN_SOURCE,
        CANCELED,
    ]
    .into_iter()
    .chain(
        HTTP_TYPES
            .iter()
            .chain(JSON_TYPES)
            .chain(LISTENER_TYPES)
            .chain(ACCESS_TYPES)
            .chain(STREAM_TYPES)
            .chain(SQLITE_TYPES)
            .chain(POSTGRES_TYPES)
            .chain(FAULT_TYPES)
            .copied(),
    )
    .map(str::to_owned)
    .collect()
}

pub const EXCEPTION: &str = "System.Exception";
pub const PAIR: &str = "System.Collections.Generic.KeyValuePair";
pub const LIST: &str = "System.Collections.Generic.List";
pub const DICTIONARY: &str = "System.Collections.Generic.Dictionary";
pub const QUEUE: &str = "System.Collections.Concurrent.ConcurrentQueue";
pub const BLOCKING: &str = "System.Collections.Concurrent.BlockingCollection";

pub const CHANNEL: &str = "System.Threading.Channels.Channel";
pub const CHANNEL_READER: &str = "System.Threading.Channels.ChannelReader";
pub const CHANNEL_WRITER: &str = "System.Threading.Channels.ChannelWriter";
pub const CHANNEL_CLOSED: &str = "System.Threading.Channels.ChannelClosedException";
pub const CHANNEL_FACTORY: &str = "System.Threading.Channels.Channel#factory";

pub fn is_channel(name: &str) -> bool {
    matches!(
        name.split('<').next(),
        Some(CHANNEL | CHANNEL_READER | CHANNEL_WRITER)
    )
}

pub fn is_queue(name: &str) -> bool {
    is_channel(name) || matches!(name.split('<').next(), Some(QUEUE | BLOCKING))
}

pub fn is_blocking_collection(name: &str) -> bool {
    name.split('<').next() == Some(BLOCKING)
}

// Both contextual type inference and binding need the native property types.
pub fn queue_property(
    name: &str,
    field: &str,
) -> Option<(crate::hir::QueueProperty, crate::ast::Type)> {
    use crate::{ast::Type, hir::QueueProperty::*};
    match (name.split('<').next()?, field) {
        (QUEUE | BLOCKING | CHANNEL_READER, "Count") => Some((Count, Type::Int)),
        (CHANNEL_READER, "CanCount" | "CanPeek") => Some((Supported, Type::Bool)),
        (CHANNEL_READER, "Completion") => Some((Completion, Type::Task(Box::new(Type::Void)))),
        (QUEUE, "IsEmpty") => Some((Count, Type::Bool)),
        (BLOCKING, "BoundedCapacity") => Some((Capacity, Type::Int)),
        (BLOCKING, "IsAddingCompleted") => Some((AddingCompleted, Type::Bool)),
        (BLOCKING, "IsCompleted") => Some((Completed, Type::Bool)),
        _ => None,
    }
}

pub fn is_pair(name: &str) -> bool {
    name.split('<').next() == Some(PAIR)
}

pub fn collection(name: &str) -> bool {
    matches!(name.split('<').next(), Some(LIST | DICTIONARY))
}

// Enum constants are bound before the library classes are appended. Parse
// this declaration on first use, independently of stream and task support.
pub fn file_mode() -> Result<&'static crate::ast::Type> {
    use std::sync::OnceLock;
    static MODE: OnceLock<crate::ast::Type> = OnceLock::new();
    if let Some(ty) = MODE.get() {
        return Ok(ty);
    }
    let units = parser::parse_units(
        Path::new("stdlib/FileMode.csxx"),
        include_str!("../stdlib/FileMode.csxx"),
    )?;
    let (namespace, name) = FILE_MODE.rsplit_once('.').unwrap();
    let mut decl = units
        .into_iter()
        .filter(|unit| unit.namespace == namespace)
        .flat_map(|unit| unit.enums)
        .find(|decl| decl.name == name)
        .ok_or_else(|| anyhow::anyhow!("missing System.IO.FileMode declaration"))?;
    decl.name = FILE_MODE.into();
    let ty = crate::sema::enums::define(&decl)?;
    Ok(MODE.get_or_init(|| ty))
}

pub fn append(files: &mut Vec<File>, required: &HashSet<String>) -> Result<()> {
    let sqlite = SQLITE_TYPES.iter().any(|name| required.contains(*name));
    let postgres = POSTGRES_TYPES.iter().any(|name| required.contains(*name));
    let streams = STREAM_TYPES.iter().any(|name| required.contains(*name));
    let pools = [ARRAY_POOL, MEMORY_POOL, MEMORY_OWNER]
        .iter()
        .any(|name| required.contains(*name));
    let memory =
        pools || streams || required.contains(MEMORY) || required.contains(READONLY_MEMORY);
    let access = ACCESS_TYPES.iter().any(|name| required.contains(*name));
    let listener = access || LISTENER_TYPES.iter().any(|name| required.contains(*name));
    let linq = [LINQ, GROUPING, ORDERED, LOOKUP, SEQUENCE, ITERATOR]
        .iter()
        .any(|name| required.contains(*name));
    let json = access || JSON_TYPES.iter().any(|name| required.contains(*name));
    let http = HTTP_TYPES.iter().any(|name| required.contains(*name));
    let channels = [CHANNEL, CHANNEL_READER, CHANNEL_WRITER, CHANNEL_CLOSED]
        .iter()
        .any(|name| required.contains(*name));
    let tasks = http
        || postgres
        || listener
        || channels
        || required.contains(BLOCKING)
        || streams
        || required.contains(ASYNC_DISPOSABLE)
        || [TASK, THREAD, TOKEN, TOKEN_SOURCE, CANCELED]
            .iter()
            .any(|t| required.contains(*t));
    for (name, path, source) in [
        (
            STOPWATCH,
            "stdlib/Stopwatch.csxx",
            include_str!("../stdlib/Stopwatch.csxx"),
        ),
        (
            MEMORY,
            "stdlib/Memory.csxx",
            include_str!("../stdlib/Memory.csxx"),
        ),
        (
            ARRAY_POOL,
            "stdlib/Buffers.csxx",
            include_str!("../stdlib/Buffers.csxx"),
        ),
        (
            READONLY_SPAN,
            "stdlib/ReadOnlySpan.csxx",
            include_str!("../stdlib/ReadOnlySpan.csxx"),
        ),
        (
            ASYNC_DISPOSABLE,
            "stdlib/AsyncDisposable.csxx",
            include_str!("../stdlib/AsyncDisposable.csxx"),
        ),
        (
            DISPOSABLE,
            "stdlib/Disposable.csxx",
            include_str!("../stdlib/Disposable.csxx"),
        ),
        (
            SQLITE,
            "stdlib/Sqlite.csxx",
            include_str!("../stdlib/Sqlite.csxx"),
        ),
        (
            POSTGRES,
            "stdlib/Postgres.csxx",
            include_str!("../stdlib/Postgres.csxx"),
        ),
        (
            STREAM,
            "stdlib/Stream.csxx",
            include_str!("../stdlib/Stream.csxx"),
        ),
        (
            LINQ,
            "stdlib/Linq.csxx",
            include_str!("../stdlib/Linq.csxx"),
        ),
        (
            TOKEN,
            "stdlib/Cancellation.csxx",
            include_str!("../stdlib/Cancellation.csxx"),
        ),
        (
            TASK,
            "stdlib/Task.csxx",
            include_str!("../stdlib/Task.csxx"),
        ),
        (
            JSON_ELEMENT,
            "stdlib/Json.csxx",
            include_str!("../stdlib/Json.csxx"),
        ),
        (
            BINARY_PRIMITIVES,
            "stdlib/BinaryPrimitives.csxx",
            include_str!("../stdlib/BinaryPrimitives.csxx"),
        ),
        (
            XXHASH32,
            "stdlib/XxHash32.csxx",
            include_str!("../stdlib/XxHash32.csxx"),
        ),
        (
            UTF8_PARSER,
            "stdlib/Utf8Parser.csxx",
            include_str!("../stdlib/Utf8Parser.csxx"),
        ),
        (
            ENCODING,
            "stdlib/Encoding.csxx",
            include_str!("../stdlib/Encoding.csxx"),
        ),
        (
            LISTENER,
            "stdlib/Listener.csxx",
            include_str!("../stdlib/Listener.csxx"),
        ),
        (JWT, "stdlib/Jwt.csxx", include_str!("../stdlib/Jwt.csxx")),
        (
            HTTP_CLIENT,
            "stdlib/Http.csxx",
            include_str!("../stdlib/Http.csxx"),
        ),
        (
            EXCEPTION,
            "stdlib/Exception.csxx",
            include_str!("../stdlib/Exception.csxx"),
        ),
        (
            PAIR,
            "stdlib/KeyValuePair.csxx",
            include_str!("../stdlib/KeyValuePair.csxx"),
        ),
        (
            LIST,
            "stdlib/List.csxx",
            include_str!("../stdlib/List.csxx"),
        ),
        (
            DICTIONARY,
            "stdlib/Dictionary.csxx",
            include_str!("../stdlib/Dictionary.csxx"),
        ),
        (
            QUEUE,
            "stdlib/ConcurrentQueue.csxx",
            include_str!("../stdlib/ConcurrentQueue.csxx"),
        ),
        (
            CHANNEL,
            "stdlib/Channel.csxx",
            include_str!("../stdlib/Channel.csxx"),
        ),
        (
            BLOCKING,
            "stdlib/BlockingCollection.csxx",
            include_str!("../stdlib/BlockingCollection.csxx"),
        ),
    ] {
        let views = memory
            || required.contains(BINARY_PRIMITIVES)
            || required.contains(XXHASH32)
            || required.contains(UTF8_PARSER)
            || required.contains(READONLY_SPAN)
            || required.contains(SPAN);
        if !(required.contains(name)
            || name == READONLY_SPAN && views
            || name == MEMORY && memory
            || pools && matches!(name, ARRAY_POOL | DISPOSABLE)
            || name == EXCEPTION && (views || FAULT_TYPES.iter().any(|ty| required.contains(*ty)))
            || linq && matches!(name, LINQ | LIST | EXCEPTION | DICTIONARY | PAIR)
            || streams && matches!(name, STREAM | DISPOSABLE | ASYNC_DISPOSABLE | EXCEPTION)
            || sqlite && matches!(name, SQLITE | DISPOSABLE | EXCEPTION)
            || postgres && matches!(name, POSTGRES | DISPOSABLE | ASYNC_DISPOSABLE | EXCEPTION)
            || listener && matches!(name, LISTENER | DISPOSABLE | EXCEPTION)
            || access && name == JWT
            || channels && name == CHANNEL
            || tasks && matches!(name, TASK | TOKEN | EXCEPTION)
            || name == PAIR && required.contains(DICTIONARY)
            || required.contains(BLOCKING) && matches!(name, DISPOSABLE | EXCEPTION)
            || json && matches!(name, JSON_ELEMENT | EXCEPTION | PAIR | DICTIONARY)
            || http && matches!(name, HTTP_CLIENT | ENCODING))
        {
            continue;
        }
        // The reserved System namespace cannot be provided by user code.
        let mut units = parser::parse_units(Path::new(path), source)?;
        for file in &mut units {
            // Span and Memory have private layouts and compiler-only operations.
            if name == ARRAY_POOL {
                for class in &mut file.classes {
                    class.name.push_str("<byte>");
                }
            }
            if matches!(name, READONLY_SPAN | MEMORY) {
                if name == MEMORY {
                    for s in &mut file.structs {
                        s.name.push_str("<byte>");
                    }
                }
                for class in &mut file.classes {
                    class.name.insert(0, '#');
                }
            }
            // Keep the C# spelling of both Channel declarations in the
            // library. Give only the static factory a private compiler name.
            if name == CHANNEL {
                for class in &mut file.classes {
                    if class.static_class && class.name == "Channel" {
                        class.name.push_str("#factory");
                    }
                }
            }
            for ty in file
                .classes
                .iter_mut()
                .map(|c| &mut c.name)
                .chain(file.structs.iter_mut().map(|s| &mut s.name))
            {
                *ty = format!("{}.{}", file.namespace, ty);
            }
        }
        files.extend(units);
    }
    Ok(())
}

// The discriminants match the mode argument in runtime/files.c.
#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Copy)]
pub enum FileOp {
    ReadText = 0,
    WriteText,
    AppendText,
    ReadLines,
    WriteLines,
    AppendLines,
    ReadBytes,
    WriteBytes,
}

impl FileOp {
    pub fn parse(method: &str) -> Option<Self> {
        Some(match method {
            "ReadAllBytesAsync" => Self::ReadBytes,
            "WriteAllBytesAsync" => Self::WriteBytes,
            "ReadAllTextAsync" => Self::ReadText,
            "WriteAllTextAsync" => Self::WriteText,
            "AppendAllTextAsync" => Self::AppendText,
            "ReadAllLinesAsync" => Self::ReadLines,
            "WriteAllLinesAsync" => Self::WriteLines,
            "AppendAllLinesAsync" => Self::AppendLines,
            _ => return None,
        })
    }

    pub fn read(self) -> bool {
        matches!(self, Self::ReadText | Self::ReadLines | Self::ReadBytes)
    }

    pub fn bytes(self) -> bool {
        matches!(self, Self::ReadBytes | Self::WriteBytes)
    }

    pub fn lines(self) -> bool {
        matches!(self, Self::ReadLines | Self::WriteLines | Self::AppendLines)
    }
}
