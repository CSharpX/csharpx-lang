//! These sources travel inside the compiler. Only referenced templates enter
//! the specialization queue, so programs using neither collection pay no cost.
use crate::{ast::File, parser};
use anyhow::Result;
use std::{collections::HashSet, path::Path};

pub const NULLABLE: &str = "System.Nullable";
pub const OPTION: &str = "System.Option";
pub const OPTION_FACTORY: &str = "System.Option#factory";
pub const RESULT: &str = "System.Result";
pub const RESULT_FACTORY: &str = "System.Result#factory";
pub const MUST_DISPOSE_ATTR: &str = "System.MustDisposeAttribute";
pub const INLINE_ARRAY_ATTR: &str = "System.Runtime.CompilerServices.InlineArrayAttribute";
pub const FIELD_OFFSET_ATTR: &str = "System.Runtime.InteropServices.FieldOffsetAttribute";
pub const LINKER_SECTION_ATTR: &str = "System.Runtime.InteropServices.LinkerSectionAttribute";
pub const PANIC_HANDLER_ATTR: &str = "System.Runtime.InteropServices.PanicHandlerAttribute";
pub const VOLATILE: &str = "System.Threading.Volatile";
pub const VECTOR128: &str = "System.Runtime.Intrinsics.Vector128";
pub const VECTOR128_FACTORY: &str = "System.Runtime.Intrinsics.Vector128#factory";
pub const VECTOR256: &str = "System.Runtime.Intrinsics.Vector256";
pub const VECTOR256_FACTORY: &str = "System.Runtime.Intrinsics.Vector256#factory";
pub const SSE2: &str = "System.Runtime.Intrinsics.X86.Sse2";
pub const AVX2: &str = "System.Runtime.Intrinsics.X86.Avx2";
pub const ADVSIMD: &str = "System.Runtime.Intrinsics.Arm.AdvSimd";
const INTRINSICS_TYPES: &[&str] = &[
    INLINE_ARRAY_ATTR,
    FIELD_OFFSET_ATTR,
    LINKER_SECTION_ATTR,
    PANIC_HANDLER_ATTR,
    VOLATILE,
    VECTOR128,
    VECTOR256,
    SSE2,
    AVX2,
    ADVSIMD,
];
pub const TIME_SPAN: &str = "System.TimeSpan";
pub const DATE_TIME: &str = "System.DateTime";
pub const DATE_TIME_OFFSET: &str = "System.DateTimeOffset";
pub const GUID: &str = "System.Guid";
pub const STRING_BUILDER: &str = "System.Text.StringBuilder";
pub const REGEX: &str = "System.Text.RegularExpressions.Regex";
pub const REGEX_MATCH: &str = "System.Text.RegularExpressions.Match";
pub const REGEX_OPTIONS: &str = "System.Text.RegularExpressions.RegexOptions";
pub const ENVIRONMENT: &str = "System.Environment";
pub const OPERATING_SYSTEM: &str = "System.OperatingSystem";
pub const PROCESS: &str = "System.Diagnostics.Process";
pub const PROCESS_START_INFO: &str = "System.Diagnostics.ProcessStartInfo";
pub const PROCESS_RESULT: &str = "System.Diagnostics.ProcessResult";
pub const INT_PTR: &str = "System.IntPtr";
pub const UINT_PTR: &str = "System.UIntPtr";
pub const MARSHAL: &str = "System.Runtime.InteropServices.Marshal";
pub const NATIVE_LIBRARY: &str = "System.Runtime.InteropServices.NativeLibrary";
pub const NATIVE_MEMORY: &str = "System.Runtime.InteropServices.NativeMemory";
pub const COM_EXCEPTION: &str = "System.Runtime.InteropServices.COMException";
pub const COM_INTERFACE_TYPE: &str = "System.Runtime.InteropServices.ComInterfaceType";
pub const UNMANAGED_TYPE: &str = "System.Runtime.InteropServices.UnmanagedType";
pub const LAYOUT_KIND: &str = "System.Runtime.InteropServices.LayoutKind";
pub const ARCHITECTURE: &str = "System.Runtime.InteropServices.Architecture";
pub const CALLING_CONVENTION: &str = "System.Runtime.InteropServices.CallingConvention";
pub const OS_PLATFORM: &str = "System.Runtime.InteropServices.OSPlatform";
pub const RUNTIME_INFORMATION: &str = "System.Runtime.InteropServices.RuntimeInformation";
pub const INVALID_CAST_EXCEPTION: &str = "System.InvalidCastException";
pub const NATIVE_BUFFER: &str = "System.Buffers.NativeBuffer";
pub const NATIVE_ARENA: &str = "System.Buffers.NativeArena";
pub const MATHF: &str = "System.MathF";
pub const BIT_CONVERTER: &str = "System.BitConverter";
pub const STRING_COMPARISON: &str = "System.StringComparison";
pub const STRING_SPLIT_OPTIONS: &str = "System.StringSplitOptions";
pub const MIDPOINT_ROUNDING: &str = "System.MidpointRounding";
pub const RANDOM: &str = "System.Random";
pub const COMPLEX: &str = "System.Numerics.Complex";
pub const BIT_OPERATIONS: &str = "System.Numerics.BitOperations";
pub const CONVERT: &str = "System.Convert";
pub const OBJECT: &str = "System.Object";
pub const ARRAY_CLASS: &str = "System.Array";
pub const BUFFER: &str = "System.Buffer";
pub const GENERIC_QUEUE: &str = "System.Collections.Generic.Queue";
pub const STACK: &str = "System.Collections.Generic.Stack";
pub const PRIORITY_QUEUE: &str = "System.Collections.Generic.PriorityQueue";
pub const PATH: &str = "System.IO.Path";
pub const DIRECTORY: &str = "System.IO.Directory";
pub const DIRECTORY_INFO: &str = "System.IO.DirectoryInfo";
pub const FILE_INFO: &str = "System.IO.FileInfo";
pub const UNIX_FILE_MODE: &str = "System.IO.UnixFileMode";
pub const MEMORY_MAPPED_FILE: &str = "System.IO.MemoryMappedFiles.MemoryMappedFile";
pub const MMF_VIEW_ACCESSOR: &str = "System.IO.MemoryMappedFiles.MemoryMappedViewAccessor";
pub const MMF_ACCESS: &str = "System.IO.MemoryMappedFiles.MemoryMappedFileAccess";
const MMF_TYPES: &[&str] = &[MEMORY_MAPPED_FILE, MMF_VIEW_ACCESSOR, MMF_ACCESS];
pub const REGISTRY: &str = "Microsoft.Win32.Registry";
pub const REGISTRY_KEY: &str = "Microsoft.Win32.RegistryKey";
pub const REGISTRY_HIVE: &str = "Microsoft.Win32.RegistryHive";
pub const REGISTRY_VALUE_KIND: &str = "Microsoft.Win32.RegistryValueKind";
const REGISTRY_TYPES: &[&str] = &[REGISTRY, REGISTRY_KEY, REGISTRY_HIVE, REGISTRY_VALUE_KIND];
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

pub fn is_native_buffer(name: &str) -> bool {
    name.split('<').next() == Some(NATIVE_BUFFER)
}

pub fn is_generic_value_task(name: &str) -> bool {
    name.contains('<') && name.split('<').next() == Some(VALUE_TASK)
}

pub fn is_immutable_array(name: &str) -> bool {
    name.split('<').next() == Some(IMMUTABLE_ARRAY)
}

pub fn is_option(name: &str) -> bool {
    name.split('<').next() == Some(OPTION)
}

pub fn is_result(name: &str) -> bool {
    name.split('<').next() == Some(RESULT)
}

pub fn is_vector128(name: &str) -> bool {
    name.split('<').next() == Some(VECTOR128)
}

pub fn is_vector256(name: &str) -> bool {
    name.split('<').next() == Some(VECTOR256)
}

pub fn is_simd_vector(name: &str) -> bool {
    is_vector128(name) || is_vector256(name)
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
pub const ILIST: &str = "System.Collections.Generic.IList";
pub const ICOLLECTION: &str = "System.Collections.Generic.ICollection";
pub const READONLY_LIST: &str = "System.Collections.Generic.IReadOnlyList";
pub const READONLY_COLLECTION: &str = "System.Collections.Generic.IReadOnlyCollection";
pub const ARRAY_LIST_VIEW: &str = "System.Collections.Generic.ArrayListView";
pub fn list_interface(name: &str) -> bool {
    matches!(
        name,
        ILIST | ICOLLECTION | READONLY_LIST | READONLY_COLLECTION
    )
}
pub const ITERATOR: &str = "System.Collections.Generic.IEnumerator";
pub const ASYNC_SEQUENCE: &str = "System.Collections.Generic.IAsyncEnumerable";
pub const ASYNC_ITERATOR: &str = "System.Collections.Generic.IAsyncEnumerator";
pub const IMMUTABLE_ARRAY: &str = "System.Collections.Immutable.ImmutableArray";
pub const IMMUTABLE_ARRAY_FACTORY: &str = "System.Collections.Immutable.ImmutableArray#factory";
pub const STOPWATCH: &str = "System.Diagnostics.Stopwatch";
pub const TASK: &str = "System.Threading.Tasks.Task";
pub const VALUE_TASK: &str = "System.Threading.Tasks.ValueTask";
pub const VALUE_TASK_VOID: &str = "System.Threading.Tasks.ValueTask#0";
pub const TOKEN: &str = "System.Threading.CancellationToken";
pub const TOKEN_SOURCE: &str = "System.Threading.CancellationTokenSource";
pub const CANCELED: &str = "System.OperationCanceledException";
pub const INTERLOCKED: &str = "System.Threading.Interlocked";
pub const THREAD: &str = "System.Threading.Thread";
pub const JSON_ELEMENT: &str = "System.Text.Json.JsonElement";
pub const JSON_SERIALIZER: &str = "System.Text.Json.JsonSerializer";
pub const JSON_TYPE_INFO: &str = "System.Text.Json.Serialization.JsonTypeInfo";
pub const JSON_SERIALIZER_CONTEXT: &str = "System.Text.Json.Serialization.JsonSerializerContext";
const JSON_TYPES: &[&str] = &[
    JSON_ELEMENT,
    JSON_SERIALIZER,
    JSON_TYPE_INFO,
    JSON_SERIALIZER_CONTEXT,
    "System.Text.Json.JsonDocument",
    "System.Text.Json.JsonException",
    "System.Text.Json.Serialization.JsonSerializableAttribute",
];
pub const ASYNC_DISPOSABLE: &str = "System.IAsyncDisposable";
pub const DISPOSABLE: &str = "System.IDisposable";
pub const STREAM: &str = "System.IO.Stream";
pub const FILE_STREAM: &str = "System.IO.FileStream";
pub const FILE_MODE: &str = "System.IO.FileMode";
pub const STREAM_HANDLE: &str = "System.IO.StreamHandle";
pub const MEMORY_STREAM: &str = "System.IO.MemoryStream";
const BINARY_READER: &str = "System.IO.BinaryReader";
const BINARY_WRITER: &str = "System.IO.BinaryWriter";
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
pub const LISTENER_CONTEXT: &str = "System.Net.HttpListenerContext";
pub const EVENT_STREAM: &str = "System.Net.HttpEventStream";
pub const RESPONSE_STREAM: &str = "System.Net.HttpResponseStream";
pub const WEBSOCKET: &str = "System.Net.HttpWebSocket";
pub const WEBSOCKET_MESSAGE: &str = "System.Net.WebSocketMessage";
pub const WEBSOCKET_MESSAGE_TYPE: &str = "System.Net.WebSocketMessageType";
pub const MULTIPART_PART: &str = "System.Net.MultipartPart";
pub const JWT: &str = "System.Net.JwtBearer";
pub const RATE_LIMIT: &str = "System.Net.HttpRateLimit";
const ACCESS_TYPES: &[&str] = &[JWT, RATE_LIMIT, "System.Net.JwtIdentity"];
const LISTENER_TYPES: &[&str] = &[
    LISTENER,
    LISTENER_HANDLE,
    LISTENER_RESPONSE,
    LISTENER_CONTEXT,
    EVENT_STREAM,
    RESPONSE_STREAM,
    WEBSOCKET,
    WEBSOCKET_MESSAGE,
    WEBSOCKET_MESSAGE_TYPE,
    MULTIPART_PART,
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
    "System.Net.Http.ByteArrayContent",
    "System.Net.Http.HttpRequestMessage",
    "System.Net.Http.HttpResponseMessage",
    "System.Net.Http.HttpRequestException",
];

pub const IP_END_POINT: &str = "System.Net.IPEndPoint";
pub const ADDRESS_FAMILY: &str = "System.Net.Sockets.AddressFamily";
pub const SOCKET_TYPE: &str = "System.Net.Sockets.SocketType";
pub const PROTOCOL_TYPE: &str = "System.Net.Sockets.ProtocolType";
pub const SOCKET_SHUTDOWN: &str = "System.Net.Sockets.SocketShutdown";
pub const SOCKET_EXCEPTION: &str = "System.Net.Sockets.SocketException";
pub const UNIX_DOMAIN_SOCKET_END_POINT: &str = "System.Net.Sockets.UnixDomainSocketEndPoint";
pub const SOCKET: &str = "System.Net.Sockets.Socket";
pub const NETWORK_STREAM: &str = "System.Net.Sockets.NetworkStream";
pub const TCP_CLIENT: &str = "System.Net.Sockets.TcpClient";
pub const TCP_LISTENER: &str = "System.Net.Sockets.TcpListener";
pub const UDP_CLIENT: &str = "System.Net.Sockets.UdpClient";
const SOCKET_TYPES: &[&str] = &[
    IP_END_POINT,
    ADDRESS_FAMILY,
    SOCKET_TYPE,
    PROTOCOL_TYPE,
    SOCKET_SHUTDOWN,
    SOCKET_EXCEPTION,
    UNIX_DOMAIN_SOCKET_END_POINT,
    SOCKET,
    NETWORK_STREAM,
    TCP_CLIENT,
    TCP_LISTENER,
    UDP_CLIENT,
];

pub const PIPE_DIRECTION: &str = "System.IO.Pipes.PipeDirection";
pub const NAMED_PIPE_SERVER: &str = "System.IO.Pipes.NamedPipeServerStream";
pub const NAMED_PIPE_CLIENT: &str = "System.IO.Pipes.NamedPipeClientStream";
const PIPE_TYPES: &[&str] = &[PIPE_DIRECTION, NAMED_PIPE_SERVER, NAMED_PIPE_CLIENT];

const FAULT_TYPES: &[&str] = &[
    "System.SystemException",
    "System.InvalidCastException",
    "System.ArithmeticException",
    "System.DivideByZeroException",
    "System.OverflowException",
    "System.IndexOutOfRangeException",
    "System.NullReferenceException",
    "System.InvalidOperationException",
    "System.ObjectDisposedException",
    "System.NotSupportedException",
    "System.PlatformNotSupportedException",
    "System.TimeoutException",
    "System.FormatException",
    "System.ArgumentException",
    "System.ArgumentNullException",
    "System.ArgumentOutOfRangeException",
    "System.UnauthorizedAccessException",
    "System.DllNotFoundException",
    "System.EntryPointNotFoundException",
    "System.IO.IOException",
    "System.IO.EndOfStreamException",
    "System.IO.InvalidDataException",
    "System.IO.FileNotFoundException",
    "System.Collections.Generic.KeyNotFoundException",
];

pub fn value_types() -> HashSet<String> {
    [
        NULLABLE,
        OPTION,
        RESULT,
        MUST_DISPOSE_ATTR,
        INLINE_ARRAY_ATTR,
        FIELD_OFFSET_ATTR,
        LINKER_SECTION_ATTR,
        PANIC_HANDLER_ATTR,
        VECTOR128,
        VECTOR256,
        COMPLEX,
        TIME_SPAN,
        DATE_TIME,
        DATE_TIME_OFFSET,
        GUID,
        INT_PTR,
        UINT_PTR,
        OS_PLATFORM,
        NATIVE_BUFFER,
        NATIVE_ARENA,
        VALUE_TASK,
        VALUE_TASK_VOID,
        IMMUTABLE_ARRAY,
        OPTION,
        RESULT,
        PAIR,
        SPAN,
        READONLY_SPAN,
        MEMORY,
        READONLY_MEMORY,
        WRITABLE_MEMORY,
        BYTE_MEMORY,
        HTTP_METHOD,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

pub fn types() -> HashSet<String> {
    [
        "System.Boolean",
        "System.Char",
        "System.SByte",
        "System.Byte",
        "System.Int16",
        "System.UInt16",
        "System.UInt32",
        "System.UInt64",
        "System.Int32",
        "System.Int64",
        "System.Single",
        "System.Half",
        "CSharpX.BFloat16",
        "System.Double",
        "System.Decimal",
        "System.String",
        NULLABLE,
        OPTION,
        RESULT,
        MUST_DISPOSE_ATTR,
        INLINE_ARRAY_ATTR,
        FIELD_OFFSET_ATTR,
        LINKER_SECTION_ATTR,
        PANIC_HANDLER_ATTR,
        VECTOR128,
        VECTOR256,
        COMPLEX,
        TIME_SPAN,
        DATE_TIME,
        DATE_TIME_OFFSET,
        GUID,
        STRING_BUILDER,
        REGEX,
        REGEX_MATCH,
        REGEX_OPTIONS,
        ENVIRONMENT,
        OPERATING_SYSTEM,
        PROCESS,
        PROCESS_START_INFO,
        PROCESS_RESULT,
        "System.GC",
        INT_PTR,
        UINT_PTR,
        MARSHAL,
        NATIVE_LIBRARY,
        NATIVE_MEMORY,
        COM_EXCEPTION,
        COM_INTERFACE_TYPE,
        UNMANAGED_TYPE,
        LAYOUT_KIND,
        ARCHITECTURE,
        CALLING_CONVENTION,
        OS_PLATFORM,
        RUNTIME_INFORMATION,
        NATIVE_BUFFER,
        MATHF,
        BIT_CONVERTER,
        STRING_COMPARISON,
        STRING_SPLIT_OPTIONS,
        MIDPOINT_ROUNDING,
        RANDOM,
        BIT_OPERATIONS,
        CONVERT,
        OBJECT,
        ARRAY_CLASS,
        BUFFER,
        GENERIC_QUEUE,
        STACK,
        PRIORITY_QUEUE,
        PATH,
        DIRECTORY,
        DIRECTORY_INFO,
        FILE_INFO,
        UNIX_FILE_MODE,
        HASH_SET,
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
        ILIST,
        ICOLLECTION,
        READONLY_LIST,
        READONLY_COLLECTION,
        ARRAY_LIST_VIEW,
        "System.Collections.Generic.ListCursor",
        ITERATOR,
        ASYNC_SEQUENCE,
        ASYNC_ITERATOR,
        IMMUTABLE_ARRAY,
        NATIVE_ARENA,
        VALUE_TASK,
        VALUE_TASK_VOID,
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
        REFERENCE_TUPLE,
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
        BINARY_READER,
        BINARY_WRITER,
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
            .chain(SOCKET_TYPES)
            .chain(PIPE_TYPES)
            .chain(MMF_TYPES)
            .chain(REGISTRY_TYPES)
            .chain(FAULT_TYPES)
            .chain(INTRINSICS_TYPES)
            .copied(),
    )
    .map(str::to_owned)
    .collect()
}

pub const EXCEPTION: &str = "System.Exception";
pub const PAIR: &str = "System.Collections.Generic.KeyValuePair";
pub const REFERENCE_TUPLE: &str = "System.Tuple";

// A static factory and the homonymous generic type share the public name
// but not the internal owner. Keep declaration loading and calls in sync.
pub fn static_factory(owner: &str) -> Option<&'static str> {
    match owner {
        CHANNEL => Some(CHANNEL_FACTORY),
        OPTION => Some(OPTION_FACTORY),
        RESULT => Some(RESULT_FACTORY),
        VECTOR128 => Some(VECTOR128_FACTORY),
        VECTOR256 => Some(VECTOR256_FACTORY),
        IMMUTABLE_ARRAY => Some(IMMUTABLE_ARRAY_FACTORY),
        REFERENCE_TUPLE => Some("System.Tuple#factory"),
        _ => None,
    }
}

pub const LIST: &str = "System.Collections.Generic.List";
pub const HASH_SET: &str = "System.Collections.Generic.HashSet";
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

pub fn indexable_collection(name: &str) -> bool {
    matches!(name.split('<').next(), Some(LIST | DICTIONARY))
}

pub fn collection(name: &str) -> bool {
    matches!(
        name.split('<').next(),
        Some(LIST | DICTIONARY | HASH_SET | GENERIC_QUEUE | STACK)
    )
}

pub fn is_priority_queue(name: &str) -> bool {
    name.split('<').next() == Some(PRIORITY_QUEUE)
}

pub fn regex_options() -> Result<&'static crate::ast::Type> {
    use std::sync::OnceLock;
    static OPTIONS: OnceLock<crate::ast::Type> = OnceLock::new();
    if let Some(ty) = OPTIONS.get() {
        return Ok(ty);
    }
    let units = parser::parse_units(
        Path::new("stdlib/Regex.csxx"),
        include_str!("../stdlib/Regex.csxx"),
    )?;
    let (namespace, name) = REGEX_OPTIONS.rsplit_once('.').unwrap();
    let mut decl = units
        .into_iter()
        .filter(|unit| unit.namespace == namespace)
        .flat_map(|unit| unit.enums)
        .find(|decl| decl.name == name)
        .ok_or_else(|| anyhow::anyhow!("missing {REGEX_OPTIONS} declaration"))?;
    decl.name = REGEX_OPTIONS.into();
    let ty = crate::sema::enums::define(&decl)?;
    Ok(OPTIONS.get_or_init(|| ty))
}

pub fn websocket_message_type() -> Result<&'static crate::ast::Type> {
    use std::sync::OnceLock;
    static KIND: OnceLock<crate::ast::Type> = OnceLock::new();
    if let Some(ty) = KIND.get() {
        return Ok(ty);
    }
    let units = parser::parse_units(
        Path::new("stdlib/Listener.csxx"),
        include_str!("../stdlib/Listener.csxx"),
    )?;
    let (namespace, name) = WEBSOCKET_MESSAGE_TYPE.rsplit_once('.').unwrap();
    let mut decl = units
        .into_iter()
        .filter(|unit| unit.namespace == namespace)
        .flat_map(|unit| unit.enums)
        .find(|decl| decl.name == name)
        .ok_or_else(|| anyhow::anyhow!("missing {WEBSOCKET_MESSAGE_TYPE} declaration"))?;
    decl.name = WEBSOCKET_MESSAGE_TYPE.into();
    let ty = crate::sema::enums::define(&decl)?;
    Ok(KIND.get_or_init(|| ty))
}

// Enum constants are bound before the library classes are appended. Parse
// this declaration on first use, independently of stream and task support.
pub fn is_builtin_enum_short_name(name: &str) -> bool {
    matches!(
        name,
        "FileMode"
            | "RegexOptions"
            | "WebSocketMessageType"
            | "StringComparison"
            | "StringSplitOptions"
            | "MidpointRounding"
            | "ComInterfaceType"
            | "UnmanagedType"
            | "LayoutKind"
            | "Architecture"
            | "CallingConvention"
            | "AddressFamily"
            | "SocketType"
            | "ProtocolType"
            | "SocketShutdown"
            | "PipeDirection"
            | "UnixFileMode"
            | "MemoryMappedFileAccess"
            | "RegistryHive"
            | "RegistryValueKind"
    )
}

fn load_stdlib_enum(
    slot: &'static std::sync::OnceLock<crate::ast::Type>,
    full_name: &str,
    rel_path: &str,
    src: &str,
) -> Result<&'static crate::ast::Type> {
    if let Some(ty) = slot.get() {
        return Ok(ty);
    }
    let units = parser::parse_units(Path::new(rel_path), src)?;
    let (namespace, name) = full_name.rsplit_once('.').unwrap();
    let mut decl = units
        .into_iter()
        .filter(|unit| unit.namespace == namespace)
        .flat_map(|unit| unit.enums)
        .find(|decl| decl.name == name)
        .ok_or_else(|| anyhow::anyhow!("missing {full_name} declaration"))?;
    decl.name = full_name.into();
    let ty = crate::sema::enums::define(&decl)?;
    Ok(slot.get_or_init(|| ty))
}

pub fn builtin_enum(name: &str) -> Result<Option<&'static crate::ast::Type>> {
    use std::sync::OnceLock;
    static STRING_COMP: OnceLock<crate::ast::Type> = OnceLock::new();
    static SPLIT_OPTS: OnceLock<crate::ast::Type> = OnceLock::new();
    static ROUND_MODE: OnceLock<crate::ast::Type> = OnceLock::new();
    static COM_IFACE_KIND: OnceLock<crate::ast::Type> = OnceLock::new();
    static UNMANAGED_KIND: OnceLock<crate::ast::Type> = OnceLock::new();
    static LAYOUT_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static ARCH_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static CALLCONV_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static AF_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static SOCKTYPE_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static PROTOTYPE_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static SOCKSHUT_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static PIPEDIR_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static UNIXMODE_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static MMFACCESS_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static REGHIVE_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    static REGKIND_ENUM: OnceLock<crate::ast::Type> = OnceLock::new();
    match name {
        FILE_MODE => file_mode().map(Some),
        REGEX_OPTIONS => regex_options().map(Some),
        WEBSOCKET_MESSAGE_TYPE => websocket_message_type().map(Some),
        COM_INTERFACE_TYPE => load_stdlib_enum(
            &COM_IFACE_KIND,
            COM_INTERFACE_TYPE,
            "stdlib/Interop.csxx",
            include_str!("../stdlib/Interop.csxx"),
        )
        .map(Some),
        UNMANAGED_TYPE => load_stdlib_enum(
            &UNMANAGED_KIND,
            UNMANAGED_TYPE,
            "stdlib/Interop.csxx",
            include_str!("../stdlib/Interop.csxx"),
        )
        .map(Some),
        LAYOUT_KIND => load_stdlib_enum(
            &LAYOUT_ENUM,
            LAYOUT_KIND,
            "stdlib/Interop.csxx",
            include_str!("../stdlib/Interop.csxx"),
        )
        .map(Some),
        ARCHITECTURE => load_stdlib_enum(
            &ARCH_ENUM,
            ARCHITECTURE,
            "stdlib/Interop.csxx",
            include_str!("../stdlib/Interop.csxx"),
        )
        .map(Some),
        CALLING_CONVENTION => load_stdlib_enum(
            &CALLCONV_ENUM,
            CALLING_CONVENTION,
            "stdlib/Interop.csxx",
            include_str!("../stdlib/Interop.csxx"),
        )
        .map(Some),
        ADDRESS_FAMILY => load_stdlib_enum(
            &AF_ENUM,
            ADDRESS_FAMILY,
            "stdlib/Sockets.csxx",
            include_str!("../stdlib/Sockets.csxx"),
        )
        .map(Some),
        SOCKET_TYPE => load_stdlib_enum(
            &SOCKTYPE_ENUM,
            SOCKET_TYPE,
            "stdlib/Sockets.csxx",
            include_str!("../stdlib/Sockets.csxx"),
        )
        .map(Some),
        PROTOCOL_TYPE => load_stdlib_enum(
            &PROTOTYPE_ENUM,
            PROTOCOL_TYPE,
            "stdlib/Sockets.csxx",
            include_str!("../stdlib/Sockets.csxx"),
        )
        .map(Some),
        SOCKET_SHUTDOWN => load_stdlib_enum(
            &SOCKSHUT_ENUM,
            SOCKET_SHUTDOWN,
            "stdlib/Sockets.csxx",
            include_str!("../stdlib/Sockets.csxx"),
        )
        .map(Some),
        PIPE_DIRECTION => load_stdlib_enum(
            &PIPEDIR_ENUM,
            PIPE_DIRECTION,
            "stdlib/Pipes.csxx",
            include_str!("../stdlib/Pipes.csxx"),
        )
        .map(Some),
        UNIX_FILE_MODE => load_stdlib_enum(
            &UNIXMODE_ENUM,
            UNIX_FILE_MODE,
            "stdlib/FileSystem.csxx",
            include_str!("../stdlib/FileSystem.csxx"),
        )
        .map(Some),
        MMF_ACCESS => load_stdlib_enum(
            &MMFACCESS_ENUM,
            MMF_ACCESS,
            "stdlib/MemoryMappedFile.csxx",
            include_str!("../stdlib/MemoryMappedFile.csxx"),
        )
        .map(Some),
        REGISTRY_HIVE => load_stdlib_enum(
            &REGHIVE_ENUM,
            REGISTRY_HIVE,
            "stdlib/Registry.csxx",
            include_str!("../stdlib/Registry.csxx"),
        )
        .map(Some),
        REGISTRY_VALUE_KIND => load_stdlib_enum(
            &REGKIND_ENUM,
            REGISTRY_VALUE_KIND,
            "stdlib/Registry.csxx",
            include_str!("../stdlib/Registry.csxx"),
        )
        .map(Some),
        STRING_COMPARISON => load_stdlib_enum(
            &STRING_COMP,
            STRING_COMPARISON,
            "stdlib/Math.csxx",
            include_str!("../stdlib/Math.csxx"),
        )
        .map(Some),
        STRING_SPLIT_OPTIONS => load_stdlib_enum(
            &SPLIT_OPTS,
            STRING_SPLIT_OPTIONS,
            "stdlib/Math.csxx",
            include_str!("../stdlib/Math.csxx"),
        )
        .map(Some),
        MIDPOINT_ROUNDING => load_stdlib_enum(
            &ROUND_MODE,
            MIDPOINT_ROUNDING,
            "stdlib/Math.csxx",
            include_str!("../stdlib/Math.csxx"),
        )
        .map(Some),
        _ => Ok(None),
    }
}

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
    let sockets = SOCKET_TYPES.iter().any(|name| required.contains(*name));
    let pipes = PIPE_TYPES.iter().any(|name| required.contains(*name));
    let access = ACCESS_TYPES.iter().any(|name| required.contains(*name));
    let listener = access || LISTENER_TYPES.iter().any(|name| required.contains(*name));
    let binary_io = required.contains(BINARY_READER) || required.contains(BINARY_WRITER);
    let streams = sockets
        || pipes
        || listener
        || binary_io
        || STREAM_TYPES.iter().any(|name| required.contains(*name));
    let pools = [ARRAY_POOL, MEMORY_POOL, MEMORY_OWNER]
        .iter()
        .any(|name| required.contains(*name));
    let memory =
        pools || streams || required.contains(MEMORY) || required.contains(READONLY_MEMORY);
    let lists = required.iter().any(|name| list_interface(name));
    let linq = lists
        || [LINQ, GROUPING, ORDERED, LOOKUP, SEQUENCE, ITERATOR]
            .iter()
            .any(|name| required.contains(*name));
    let has_com = files
        .iter()
        .flat_map(|f| &f.classes)
        .any(|c| c.com_import.is_some());
    let mmf = MMF_TYPES.iter().any(|name| required.contains(*name));
    let interop = has_com
        || sockets
        || mmf
        || [
            INT_PTR,
            UINT_PTR,
            MARSHAL,
            NATIVE_LIBRARY,
            NATIVE_MEMORY,
            COM_EXCEPTION,
            COM_INTERFACE_TYPE,
            UNMANAGED_TYPE,
            LAYOUT_KIND,
            ARCHITECTURE,
            CALLING_CONVENTION,
            OS_PLATFORM,
            RUNTIME_INFORMATION,
        ]
        .iter()
        .any(|name| required.contains(*name));
    let registry = REGISTRY_TYPES.iter().any(|name| required.contains(*name));
    let fs_ext = [PATH, DIRECTORY, DIRECTORY_INFO, FILE_INFO, UNIX_FILE_MODE]
        .iter()
        .any(|name| required.contains(*name));
    let time_guid = [TIME_SPAN, DATE_TIME, DATE_TIME_OFFSET, GUID, STOPWATCH]
        .iter()
        .any(|name| required.contains(*name))
        || interop
        || fs_ext;
    let regex = [REGEX, REGEX_MATCH, REGEX_OPTIONS]
        .iter()
        .any(|name| required.contains(*name));
    let proc = [PROCESS, PROCESS_START_INFO, PROCESS_RESULT]
        .iter()
        .any(|name| required.contains(*name));
    let sys_env = proc
        || registry
        || [ENVIRONMENT, OPERATING_SYSTEM]
            .iter()
            .any(|name| required.contains(*name));
    let math_ext = mmf
        || binary_io
        || [
            MATHF,
            BIT_CONVERTER,
            STRING_COMPARISON,
            STRING_SPLIT_OPTIONS,
            MIDPOINT_ROUNDING,
            CONVERT,
        ]
        .iter()
        .any(|name| required.contains(*name));
    let json = access || JSON_TYPES.iter().any(|name| required.contains(*name));
    let http = HTTP_TYPES.iter().any(|name| required.contains(*name));
    let async_seq = required.contains(ASYNC_SEQUENCE) || required.contains(ASYNC_ITERATOR);
    let channels = async_seq
        || [CHANNEL, CHANNEL_READER, CHANNEL_WRITER, CHANNEL_CLOSED]
            .iter()
            .any(|name| required.contains(*name));
    let value_task =
        async_seq || required.contains(VALUE_TASK) || required.contains(VALUE_TASK_VOID);
    let tasks = http
        || proc
        || postgres
        || listener
        || channels
        || required.contains(BLOCKING)
        || streams
        || async_seq
        || value_task
        || required.contains(ASYNC_DISPOSABLE)
        || [TASK, THREAD, TOKEN, TOKEN_SOURCE, CANCELED]
            .iter()
            .any(|t| required.contains(*t));
    for (name, path, source) in [
        (
            NULLABLE,
            "stdlib/Nullable.csxx",
            include_str!("../stdlib/Nullable.csxx"),
        ),
        (
            OPTION,
            "stdlib/Option.csxx",
            include_str!("../stdlib/Option.csxx"),
        ),
        (
            RESULT,
            "stdlib/Result.csxx",
            include_str!("../stdlib/Result.csxx"),
        ),
        (
            TIME_SPAN,
            "stdlib/TimeAndGuid.csxx",
            include_str!("../stdlib/TimeAndGuid.csxx"),
        ),
        (
            STRING_BUILDER,
            "stdlib/StringBuilder.csxx",
            include_str!("../stdlib/StringBuilder.csxx"),
        ),
        (
            REGEX,
            "stdlib/Regex.csxx",
            include_str!("../stdlib/Regex.csxx"),
        ),
        (
            ENVIRONMENT,
            "stdlib/SystemEnv.csxx",
            include_str!("../stdlib/SystemEnv.csxx"),
        ),
        (
            PROCESS,
            "stdlib/Process.csxx",
            include_str!("../stdlib/Process.csxx"),
        ),
        (
            INT_PTR,
            "stdlib/Interop.csxx",
            include_str!("../stdlib/Interop.csxx"),
        ),
        (
            NATIVE_MEMORY,
            "stdlib/NativeMemory.csxx",
            include_str!("../stdlib/NativeMemory.csxx"),
        ),
        (
            NATIVE_BUFFER,
            "stdlib/NativeBuffer.csxx",
            include_str!("../stdlib/NativeBuffer.csxx"),
        ),
        (
            NATIVE_ARENA,
            "stdlib/NativeArena.csxx",
            include_str!("../stdlib/NativeArena.csxx"),
        ),
        (
            IMMUTABLE_ARRAY,
            "stdlib/ImmutableArray.csxx",
            include_str!("../stdlib/ImmutableArray.csxx"),
        ),
        (
            VALUE_TASK,
            "stdlib/ValueTask.csxx",
            include_str!("../stdlib/ValueTask.csxx"),
        ),
        (
            ASYNC_SEQUENCE,
            "stdlib/AsyncEnumerable.csxx",
            include_str!("../stdlib/AsyncEnumerable.csxx"),
        ),
        (
            JSON_TYPE_INFO,
            "stdlib/JsonContext.csxx",
            include_str!("../stdlib/JsonContext.csxx"),
        ),
        (
            MATHF,
            "stdlib/Math.csxx",
            include_str!("../stdlib/Math.csxx"),
        ),
        (
            RANDOM,
            "stdlib/Random.csxx",
            include_str!("../stdlib/Random.csxx"),
        ),
        (
            COMPLEX,
            "stdlib/Complex.csxx",
            include_str!("../stdlib/Complex.csxx"),
        ),
        (
            BIT_OPERATIONS,
            "stdlib/BitOperations.csxx",
            include_str!("../stdlib/BitOperations.csxx"),
        ),
        (
            CONVERT,
            "stdlib/Convert.csxx",
            include_str!("../stdlib/Convert.csxx"),
        ),
        (
            OBJECT,
            "stdlib/Object.csxx",
            include_str!("../stdlib/Object.csxx"),
        ),
        (
            ARRAY_CLASS,
            "stdlib/ArrayOps.csxx",
            include_str!("../stdlib/ArrayOps.csxx"),
        ),
        (
            BUFFER,
            "stdlib/Buffer.csxx",
            include_str!("../stdlib/Buffer.csxx"),
        ),
        (
            GENERIC_QUEUE,
            "stdlib/Queue.csxx",
            include_str!("../stdlib/Queue.csxx"),
        ),
        (
            STACK,
            "stdlib/Stack.csxx",
            include_str!("../stdlib/Stack.csxx"),
        ),
        (
            PRIORITY_QUEUE,
            "stdlib/PriorityQueue.csxx",
            include_str!("../stdlib/PriorityQueue.csxx"),
        ),
        (
            PATH,
            "stdlib/FileSystem.csxx",
            include_str!("../stdlib/FileSystem.csxx"),
        ),
        (
            HASH_SET,
            "stdlib/HashSet.csxx",
            include_str!("../stdlib/HashSet.csxx"),
        ),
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
            BINARY_READER,
            "stdlib/BinaryIO.csxx",
            include_str!("../stdlib/BinaryIO.csxx"),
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
            VECTOR128,
            "stdlib/Intrinsics.csxx",
            include_str!("../stdlib/Intrinsics.csxx"),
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
            SOCKET,
            "stdlib/Sockets.csxx",
            include_str!("../stdlib/Sockets.csxx"),
        ),
        (
            NAMED_PIPE_SERVER,
            "stdlib/Pipes.csxx",
            include_str!("../stdlib/Pipes.csxx"),
        ),
        (
            MEMORY_MAPPED_FILE,
            "stdlib/MemoryMappedFile.csxx",
            include_str!("../stdlib/MemoryMappedFile.csxx"),
        ),
        (
            REGISTRY,
            "stdlib/Registry.csxx",
            include_str!("../stdlib/Registry.csxx"),
        ),
        (
            EXCEPTION,
            "stdlib/Exception.csxx",
            include_str!("../stdlib/Exception.csxx"),
        ),
        (
            REFERENCE_TUPLE,
            "stdlib/Tuple.csxx",
            include_str!("../stdlib/Tuple.csxx"),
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
            ILIST,
            "stdlib/ListInterfaces.csxx",
            include_str!("../stdlib/ListInterfaces.csxx"),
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
            || sockets
            || mmf
            || fs_ext
            || required.contains(BINARY_PRIMITIVES)
            // Math.csxx always includes the span-based BitConverter overloads,
            // even when only MathF or a rounding enum triggered the import.
            || math_ext
            || required.contains(RANDOM)
            || required.contains(XXHASH32)
            || required.contains(UTF8_PARSER)
            || required.contains(NATIVE_BUFFER)
            || required.contains(NATIVE_ARENA)
            || required.contains(IMMUTABLE_ARRAY)
            || required.contains(READONLY_SPAN)
            || required.contains(SPAN);
        let simd = INTRINSICS_TYPES.iter().any(|ty| required.contains(*ty));
        if !(required.contains(name)
            || lists && name == ILIST
            || name == VECTOR128 && simd
            || name == MATHF && math_ext
            || name == PATH && fs_ext
            || fs_ext && matches!(name, RANDOM | LIST | ARRAY_CLASS | EXCEPTION)
            || required.contains(ARRAY_CLASS) && matches!(name, LIST | EXCEPTION)
            || required.contains(BUFFER) && name == EXCEPTION
            || required.contains(PRIORITY_QUEUE) && name == EXCEPTION
            || name == READONLY_SPAN && views
            || name == MEMORY && memory
            || pools && matches!(name, ARRAY_POOL | DISPOSABLE)
            || name == EXCEPTION
                && (views
                    || time_guid
                    || regex
                    || sys_env
                    || interop
                    || math_ext
                    || required.contains(NULLABLE)
                    || required.contains(OPTION)
                    || required.contains(RESULT)
                    || required.contains(STRING_BUILDER)
                    || required.contains(HASH_SET)
                    || required.contains(GENERIC_QUEUE)
                    || required.contains(STACK)
                    || FAULT_TYPES.iter().any(|ty| required.contains(*ty)))
            || time_guid && name == TIME_SPAN
            || regex && matches!(name, REGEX | STRING_BUILDER | LIST)
            || sys_env && matches!(name, ENVIRONMENT | LIST | DICTIONARY | PAIR)
            || proc && matches!(name, PROCESS | DISPOSABLE)
            || interop && name == INT_PTR
            || linq
                && matches!(
                    name,
                    LINQ | LIST
                        | HASH_SET
                        | GENERIC_QUEUE
                        | STACK
                        | EXCEPTION
                        | DICTIONARY
                        | PAIR
                        | DISPOSABLE
                )
            || streams && matches!(name, STREAM | DISPOSABLE | ASYNC_DISPOSABLE | EXCEPTION)
            || binary_io && matches!(name, BINARY_READER | BINARY_PRIMITIVES | ENCODING)
            || sqlite && matches!(name, SQLITE | DISPOSABLE | EXCEPTION)
            || postgres && matches!(name, POSTGRES | DISPOSABLE | ASYNC_DISPOSABLE | EXCEPTION)
            || listener
                && matches!(
                    name,
                    LISTENER
                        | DISPOSABLE
                        | ASYNC_DISPOSABLE
                        | EXCEPTION
                        | DICTIONARY
                        | PAIR
                        | LIST
                        | STRING_BUILDER
                        | ENCODING
                        | NULLABLE
                )
            || access && name == JWT
            || channels && name == CHANNEL
            || tasks && matches!(name, TASK | TOKEN | EXCEPTION)
            || name == PAIR && required.contains(DICTIONARY)
            || required.contains(BLOCKING) && matches!(name, DISPOSABLE | EXCEPTION)
            || value_task && name == VALUE_TASK
            || async_seq && matches!(name, ASYNC_SEQUENCE | ASYNC_DISPOSABLE)
            || required.contains(NATIVE_ARENA) && matches!(name, DISPOSABLE | EXCEPTION)
            || required.contains(IMMUTABLE_ARRAY) && matches!(name, LIST | EXCEPTION)
            || json
                && matches!(
                    name,
                    JSON_ELEMENT | JSON_TYPE_INFO | EXCEPTION | PAIR | DICTIONARY
                )
            || http && matches!(name, HTTP_CLIENT | ENCODING)
            || sockets && name == SOCKET
            || pipes && name == NAMED_PIPE_SERVER
            || mmf && matches!(name, MEMORY_MAPPED_FILE | DISPOSABLE | EXCEPTION)
            || registry && matches!(name, REGISTRY | DISPOSABLE | EXCEPTION)
            || name == FILE_MODE && mmf)
        {
            continue;
        }
        // The reserved System namespace cannot be provided by user code.
        let mut units = parser::parse_units(Path::new(path), source)?;
        for file in &mut units {
            file.enums.clear();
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
            if static_factory(name).is_some() {
                for class in &mut file.classes {
                    if class.static_class
                        && static_factory(&format!("{}.{}", file.namespace, class.name)).is_some()
                    {
                        class.name.push_str("#factory");
                    }
                }
            }
            if name == VALUE_TASK {
                for s in &mut file.structs {
                    if s.name == "ValueTask" && s.type_params.is_empty() {
                        s.name.push_str("#0");
                    }
                }
                for class in &mut file.classes {
                    if class.name == "ValueTask#members" && class.type_params.is_empty() {
                        class.name = "ValueTask#0#members".into();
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
