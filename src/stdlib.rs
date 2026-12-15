//! These sources travel inside the compiler. Only referenced templates enter
//! the specialization queue, so programs using neither collection pay no cost.
use crate::{ast::File, parser};
use anyhow::Result;
use std::{collections::HashSet, path::Path};

pub const LINQ: &str = "System.Linq.Enumerable";
pub const LOOKUP: &str = "System.Linq.ILookup";
pub const ORDERED: &str = "System.Linq.IOrderedEnumerable";
pub const GROUPING: &str = "System.Linq.IGrouping";
pub const SEQUENCE: &str = "System.Collections.Generic.IEnumerable";
pub const ITERATOR: &str = "System.Collections.Generic.IEnumerator";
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
pub const DISPOSABLE: &str = "System.IDisposable";
pub const STREAM: &str = "System.IO.Stream";
pub const FILE_STREAM: &str = "System.IO.FileStream";
pub const STREAM_HANDLE: &str = "System.IO.StreamHandle";
pub const MEMORY_STREAM: &str = "System.IO.MemoryStream";
const STREAM_TYPES: &[&str] = &[STREAM, FILE_STREAM, STREAM_HANDLE, MEMORY_STREAM];

pub const LISTENER: &str = "System.Net.HttpListener";
pub const LISTENER_HANDLE: &str = "System.Net.ListenerHandle";
pub const LISTENER_RESPONSE: &str = "System.Net.HttpListenerResponse";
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
        DISPOSABLE,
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
        ENCODING,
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
            .chain(STREAM_TYPES)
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

pub fn is_queue(name: &str) -> bool {
    name.split('<').next() == Some(QUEUE)
}

pub fn is_pair(name: &str) -> bool {
    name.split('<').next() == Some(PAIR)
}

pub fn collection(name: &str) -> bool {
    matches!(name.split('<').next(), Some(LIST | DICTIONARY))
}

pub fn append(files: &mut Vec<File>, required: &HashSet<String>) -> Result<()> {
    let streams = STREAM_TYPES.iter().any(|name| required.contains(*name));
    let listener = LISTENER_TYPES.iter().any(|name| required.contains(*name));
    let linq = [LINQ, GROUPING, ORDERED, LOOKUP, SEQUENCE, ITERATOR]
        .iter()
        .any(|name| required.contains(*name));
    let json = JSON_TYPES.iter().any(|name| required.contains(*name));
    let http = HTTP_TYPES.iter().any(|name| required.contains(*name));
    let tasks = http
        || [TASK, THREAD, TOKEN, TOKEN_SOURCE, CANCELED]
            .iter()
            .any(|t| required.contains(*t));
    for (name, path, source) in [
        (
            DISPOSABLE,
            "stdlib/Disposable.csxx",
            include_str!("../stdlib/Disposable.csxx"),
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
            ENCODING,
            "stdlib/Encoding.csxx",
            include_str!("../stdlib/Encoding.csxx"),
        ),
        (
            LISTENER,
            "stdlib/Listener.csxx",
            include_str!("../stdlib/Listener.csxx"),
        ),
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
    ] {
        if !(required.contains(name)
            || name == EXCEPTION && FAULT_TYPES.iter().any(|ty| required.contains(*ty))
            || linq && matches!(name, LINQ | LIST | EXCEPTION | DICTIONARY | PAIR)
            || streams && matches!(name, STREAM | DISPOSABLE | EXCEPTION)
            || listener && matches!(name, LISTENER | DISPOSABLE | EXCEPTION)
            || tasks && matches!(name, TASK | TOKEN | EXCEPTION)
            || name == PAIR && required.contains(DICTIONARY)
            || json && matches!(name, JSON_ELEMENT | EXCEPTION | PAIR | DICTIONARY)
            || http && matches!(name, HTTP_CLIENT | ENCODING))
        {
            continue;
        }
        // The reserved System namespace cannot be provided by user code.
        let mut units = parser::parse_units(Path::new(path), source)?;
        for file in &mut units {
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
#[derive(Debug, Clone, Copy)]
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
