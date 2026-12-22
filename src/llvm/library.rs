//! The runtime ABI uses i32 flags across C boundaries. Internally bool is i1.
use super::{Emitter, Expr, ExprKind, Type, ty};
use crate::hir::Builtin;

pub(super) const DECLARATIONS: &str = r#"
%csxx.object = type { ptr, ptr, i64, i16, i16, i32 }
%csxx.instance = type { %csxx.object, ptr, i64, [0 x i8] }
%csxx.text = type { %csxx.object, i32, i32, [0 x i8] }
%csxx.span = type { ptr, i32, i32, i64 }
@csxx_gc_due = external thread_local global i32
@csxx_pending = external thread_local global ptr
declare void @csxx_unhandled(ptr) noreturn
declare void @csxx_enable_faults(ptr, i32)
declare void @csxx_raise(i64, ptr) cold
declare void @csxx_gc_collect(ptr)
declare ptr @csxx_pool_rent(i32)
declare void @csxx_pool_return(ptr, i32)
declare void @csxx_pool_check(ptr)
declare ptr @csxx_concat(ptr, ptr)
declare ptr @csxx_align(ptr, i32)
declare i32 @csxx_equal(ptr, ptr)
declare i32 @csxx_hash(ptr, i32)
declare i32 @csxx_strlen(ptr)
declare ptr @csxx_read_line()
declare ptr @csxx_split_view(ptr, ptr, ptr)
declare i32 @csxx_view_length(ptr)
declare ptr @csxx_view_text(ptr, i32)
declare i64 @csxx_view_integer(ptr, i32, i32)
declare ptr @csxx_decode_utf8(ptr, i32, i32)
declare void @csxx_print(ptr, i32, i32)
declare ptr @csxx_from_i64(i64)
declare ptr @csxx_format_integer(i64, i32, ptr)
declare ptr @csxx_from_double(double, i32)
declare ptr @csxx_format_double(double, i32, ptr)
declare ptr @csxx_cancel_new(i64)
declare void @csxx_cancel(ptr)
declare i32 @csxx_cancelled(ptr)
declare ptr @csxx_shared_new(i64)
declare ptr @csxx_shared_slot(ptr)
declare ptr @csxx_shared_read_text(ptr)
declare void @csxx_shared_write_text(ptr, ptr)
declare i32 @csxx_array_equal(ptr, ptr)
declare void @csxx_channel_init(ptr, i32)
declare void @csxx_channel_bind(ptr, ptr)
declare i32 @csxx_channel_complete(ptr)
declare ptr @csxx_channel_completion(ptr)
declare i32 @csxx_channel_equal(ptr, ptr)
declare ptr @csxx_channel_async(ptr, i32, i64, i32, ptr, i64, i64)
declare ptr @csxx_queue_new(i64)
declare i32 @csxx_queue_equal(ptr, ptr)
declare i32 @csxx_queue_query(ptr, i32)
declare void @csxx_queue_limit(ptr, i32)
declare i32 @csxx_queue_complete(ptr)
declare ptr @csxx_queue_snapshot(ptr, i64, ptr)
declare i32 @csxx_queue_push(ptr, i64, i32)
declare i32 @csxx_queue_read(ptr, i32, ptr)
declare i32 @csxx_queue_wait_push(ptr, i64, i32, i32, ptr)
declare i32 @csxx_queue_wait_take(ptr, ptr, i32, ptr)
declare void @csxx_queue_clear(ptr, i32)
declare ptr @csxx_task_start_shared(ptr, i32, ptr, i64, i64, i64, i32)
declare ptr @csxx_task_start_tokens(ptr, i32, ptr, i64, i64, i32)
declare ptr @csxx_task_start(ptr, i32, ptr, i64, i32)
declare ptr @csxx_task_start_http(ptr, i32, ptr, i64, i32)
declare ptr @csxx_when(ptr, i32, i64, ptr, i64)
declare ptr @csxx_file_async(i32, ptr, ptr, ptr, i64)
declare i64 @csxx_task_wait(ptr)
declare i32 @csxx_task_ready(ptr)
declare void @csxx_sleep(i32)
declare ptr @csxx_json_scan(ptr)
declare i32 @csxx_json_integer(ptr, i32, i32, ptr, i32)
declare i32 @csxx_json_equals(ptr, i32, i32, ptr)
declare ptr @csxx_json_text(ptr, i32, i32, i32)
declare ptr @csxx_json_quote(ptr)
declare ptr @csxx_sqlite_open(ptr, i32, ptr, ptr, i64)
declare void @csxx_sqlite_close(ptr)
declare i64 @csxx_sqlite_last_id(ptr)
declare ptr @csxx_sqlite_run(ptr, ptr, ptr, i32, ptr, ptr)
declare ptr @csxx_postgres_open(ptr, i32, ptr, ptr, i64)
declare ptr @csxx_postgres_new(i64)
declare i32 @csxx_postgres_state(ptr)
declare ptr @csxx_postgres_completed()
declare ptr @csxx_postgres_async(ptr, i32, ptr, ptr, i32, i32, ptr, ptr, i64, i64)
declare void @csxx_postgres_close(ptr)
declare i32 @csxx_postgres_clear_pool()
declare ptr @csxx_postgres_run(ptr, ptr, ptr, i32, ptr, ptr)
declare ptr @csxx_listen(i32, i32, i32, i32, i32, i32, i32, ptr, ptr, ptr, i64)
declare i32 @csxx_listener_signal(i32)
declare void @csxx_listener_drain(ptr)
declare i32 @csxx_listener_buffered(ptr)
declare i32 @csxx_listener_port(ptr)
declare i32 @csxx_listener_tls(ptr, ptr, ptr)
declare void @csxx_listener_stop(ptr)
declare ptr @csxx_listener_accept(ptr, i32, ptr)
declare ptr @csxx_listener_reply(ptr, ptr, i32, ptr, ptr, i32)
declare ptr @csxx_task_start_accept(ptr, i32, ptr, i64, i32)
declare ptr @csxx_listener_take(ptr, ptr)
declare i32 @csxx_listener_bearer(ptr, ptr)
declare i64 @csxx_jwt_verify(ptr, ptr, ptr)
declare i32 @csxx_jwt_text(ptr, i32)
declare i64 @csxx_rate_clock()
declare i64 @csxx_timestamp()
declare ptr @csxx_listener_reply_async(ptr, ptr, i32, ptr, ptr, i32, ptr, i64, i64)
declare ptr @csxx_http_receive()
declare i64 @csxx_parse_i64(ptr, i32)
declare i64 @csxx_parse_slice(ptr, i32, i32, i32, i32)
declare i32 @csxx_string_search(ptr, ptr, i32)
declare i32 @csxx_byte_range(ptr nocapture readonly, ptr nocapture readonly, i32, i32, i32) readonly nounwind willreturn
declare i32 @csxx_xxh32(ptr nocapture readonly, ptr nocapture readonly, i32, i32) readonly nounwind willreturn
declare i32 @csxx_byte_index(ptr nocapture readonly, ptr nocapture readonly, i32, i32) readonly nounwind willreturn
declare i32 @csxx_byte_equal(ptr nocapture readonly, ptr nocapture readonly, i32, ptr nocapture readonly, ptr nocapture readonly, i32) readonly nounwind willreturn
declare i64 @csxx_parse_utf8(ptr, ptr, i32, i32)
declare i32 @csxx_try_utf8(ptr, ptr, i32, i32, ptr, ptr)
declare i32 @csxx_try_parse_i64(ptr, ptr, i32)
declare ptr @csxx_trim(ptr)
declare ptr @csxx_split(ptr, ptr)
declare i32 @csxx_compare_ordinal(ptr,ptr)
declare i32 @csxx_contains(ptr, ptr)
declare ptr @csxx_replace(ptr, ptr, ptr)
declare ptr @csxx_join(ptr, ptr)
declare ptr @csxx_substring(ptr, i32, i32, i32)
declare double @csxx_parse_double(ptr)
declare ptr @csxx_read_bytes(ptr)
declare void @csxx_write_bytes(ptr, ptr)
declare ptr @csxx_stream_open(ptr, i32, i64)
declare i64 @csxx_stream_length(ptr)
declare ptr @csxx_stream_slot(ptr, i32)
declare i32 @csxx_stream_busy(ptr)
declare ptr @csxx_stream_completed(i32, ptr, i64)
declare ptr @csxx_stream_transfer(i32, ptr, ptr, ptr, ptr, ptr, ptr, i32, i32, ptr, i64)
declare i32 @csxx_stream_read(ptr, ptr, i32, i32, i64)
declare void @csxx_stream_write(ptr, ptr, i32, i32, i64)
declare void @csxx_stream_flush(ptr)
declare void @csxx_stream_sync(ptr)
declare void @csxx_stream_close(ptr)
declare void @csxx_copy_bytes(ptr, i32, ptr, i32, i32)
declare ptr @csxx_read_file(ptr)
declare void @csxx_write_file(ptr, ptr, i32)
declare i32 @csxx_file_exists(ptr)
declare ptr @csxx_object(i64, ptr, i64)
declare ptr @csxx_matrix(i32,i32,i64,ptr)
declare ptr @csxx_at2(ptr,i32,i32,i64)
declare i32 @csxx_rank(ptr)
declare i32 @csxx_dimension(ptr,i32)
declare ptr @csxx_array(i32, i64, ptr)
declare ptr @csxx_at(ptr, i32, i64)
declare ptr @csxx_index_data(ptr, i64, ptr nocapture writeonly)
declare ptr @csxx_span_data(ptr)
declare ptr @csxx_span_words(ptr, i32)
declare void @csxx_span_move(ptr, ptr, ptr, ptr, i32)
declare void @csxx_span_fill(ptr, ptr, i32, i32)
declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1 immarg)
declare void @llvm.memset.p0.i64(ptr, i8, i64, i1 immarg)
declare i32 @csxx_length(ptr)
declare ptr @csxx_args(i32, ptr)
declare void @csxx_fail(ptr) noreturn
declare { i32, i1 } @llvm.sadd.with.overflow.i32(i32, i32)
declare { i32, i1 } @llvm.ssub.with.overflow.i32(i32, i32)
declare { i32, i1 } @llvm.smul.with.overflow.i32(i32, i32)
declare { i32, i1 } @llvm.uadd.with.overflow.i32(i32, i32)
declare { i32, i1 } @llvm.usub.with.overflow.i32(i32, i32)
declare { i32, i1 } @llvm.umul.with.overflow.i32(i32, i32)
declare { i64, i1 } @llvm.sadd.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.ssub.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.smul.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.uadd.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.usub.with.overflow.i64(i64, i64)
declare { i64, i1 } @llvm.umul.with.overflow.i64(i64, i64)
declare double @llvm.trunc.f64(double)
declare i32 @llvm.fptosi.sat.i32.f64(double)
declare i32 @llvm.fptoui.sat.i32.f64(double)
declare i64 @llvm.fptosi.sat.i64.f64(double)
declare i64 @llvm.fptoui.sat.i64.f64(double)
declare double @llvm.sqrt.f64(double)
declare double @llvm.fabs.f64(double)
declare float @llvm.fabs.f32(float)
declare double @llvm.minimum.f64(double, double)
declare float @llvm.minimum.f32(float, float)
declare double @llvm.maximum.f64(double, double)
declare float @llvm.maximum.f32(float, float)
"#;

// Retain the original C ABI for byte, int and long. A negative code
// selects the unsigned range at that width for parsing and formatting.
fn integer_code(kind: &Type) -> i32 {
    match kind {
        Type::Byte => 8,
        Type::Int => 32,
        Type::Long => 64,
        Type::UInt => -32,
        Type::ULong => -64,
        _ => unreachable!("expected an integral type"),
    }
}

impl Emitter {
    fn integer_text(&mut self, t: &Type, value: String, format: &str) -> String {
        let n = self.numeric_cast(t, &Type::Long, value, false);
        let code = integer_code(t);
        self.value(format_args!(
            "call ptr @csxx_format_integer(i64 {n}, i32 {code}, ptr {format})"
        ))
    }

    pub(super) fn stringify(&mut self, t: &Type, v: String) -> String {
        match t {
            Type::Enum(def) => self.enum_text(def, &v),
            Type::Null | Type::String => v,
            Type::Bool => {
                let yes = self.literal("True");
                let no = self.literal("False");
                self.value(format_args!("select i1 {v}, ptr {yes}, ptr {no}"))
            }
            Type::Byte | Type::Int | Type::Long | Type::UInt => {
                let value = self.numeric_cast(t, &Type::Long, v, false);
                self.value(format_args!("call ptr @csxx_from_i64(i64 {value})"))
            }
            Type::ULong => self.integer_text(t, v, "null"),
            Type::Double | Type::Float => {
                let single = t == &Type::Float;
                let value = if single {
                    self.value(format_args!("fpext float {v} to double"))
                } else {
                    v
                };
                self.value(format_args!(
                    "call ptr @csxx_from_double(double {value}, i32 {})",
                    i32::from(single)
                ))
            }
            _ => unreachable!("non-printable type"),
        }
    }

    fn check_queue_disposed(&mut self, receiver: &Type, status: &str, snapshot: bool) {
        if matches!(receiver, Type::Class(name) if crate::stdlib::is_blocking_collection(name)) {
            let disposed = if snapshot {
                self.value(format_args!("icmp eq ptr {status}, null"))
            } else {
                self.value(format_args!("icmp eq i32 {status}, -2"))
            };
            self.fault_if(
                &disposed,
                "System.ObjectDisposedException",
                "BlockingCollection was disposed",
            );
        }
    }

    fn queue_wait_options(&mut self, values: &[String]) -> String {
        let timeout = &values[2];
        let invalid = self.value(format_args!("icmp slt i32 {timeout}, -1"));
        self.fault_if(
            &invalid,
            "System.ArgumentOutOfRangeException",
            "millisecondsTimeout must be -1 or nonnegative",
        );
        let token = if let Some(token) = values.get(3) {
            // The native ABI uses null for overloads without a token.
            let null = self.value(format_args!("icmp eq ptr {token}, null"));
            self.fault_if(
                &null,
                "System.ArgumentNullException",
                "null cancellation token",
            );
            token.as_str()
        } else {
            "null"
        };
        format!("i32 {timeout}, ptr {token}")
    }

    fn check_queue_wait(&mut self, status: &str) {
        let canceled = self.value(format_args!("icmp eq i32 {status}, -3"));
        self.fault_if(
            &canceled,
            crate::stdlib::CANCELED,
            "The operation was canceled.",
        );
        let unavailable = self.value(format_args!("icmp eq i32 {status}, -4"));
        self.fault_if(
            &unavailable,
            "System.InvalidOperationException",
            "Cannot block during shutdown or without a spare worker.",
        );
    }

    fn utf8_range(&mut self, span: &str) -> String {
        let owner = if self.shared_arrays || self.gc.stream_leases {
            self.value(format_args!("extractvalue %csxx.span {span}, 0"))
        } else {
            "null".into()
        };
        let len = self.value(format_args!("extractvalue %csxx.span {span}, 2"));
        let data = self.span_address(span, None, &Type::Byte);
        format!("ptr {owner}, ptr {data}, i32 {len}")
    }

    pub(super) fn builtin(&mut self, op: Builtin, result: &Type, args: &[Expr]) -> String {
        use Builtin::*;
        let mut values: Vec<_> = args.iter().map(|a| self.expr(a)).collect();
        // Borrow keeps an interior address and its owner live through all
        // argument evaluations. Load once before comparing or writing outs.
        let receiver_type = if matches!(op, Equal | DeconstructValue)
            && let ExprKind::Borrow(receiver) = &args[0].kind
        {
            values[0] = self.load_at(receiver, &values[0]);
            Some(&receiver.ty)
        } else {
            None
        };
        let t = ty(result);
        // Evaluate every argument before checking the receiver, as for
        // ordinary instance calls. The address of an array element is
        // checked when it is acquired, before evaluating later arguments.
        if self.gc.recover {
            match op {
                Rank | Dimension | Trim | Split | SplitView | Substring | ParseSlice
                | StringIndexOf | StartsWith | EndsWith | Contains | Replace => {
                    self.check_length(&values[0], &args[0].ty)
                }
                Join => self.check_null(
                    &values[1],
                    "System.ArgumentNullException",
                    "null array reference",
                ),
                Await | Wait | Ready => self.check_null(
                    &values[0],
                    "System.NullReferenceException",
                    "expected a task",
                ),
                Cancelled => self.check_null(
                    &values[0],
                    "System.NullReferenceException",
                    "expected a cancellation token",
                ),
                Parse if !args[0].ty.span_view() => self.check_null(
                    &values[0],
                    "System.ArgumentNullException",
                    "null numeric input",
                ),
                Hash if args[0].ty.reference() => self.check_null(
                    &values[0],
                    "System.ArgumentNullException",
                    "null dictionary key",
                ),
                Sleep | Delay => {
                    let negative = self.value(format_args!("icmp slt i32 {}, 0", values[0]));
                    self.fault_if(
                        &negative,
                        "System.ArgumentOutOfRangeException",
                        "negative sleep duration",
                    );
                }
                _ => {}
            }
            if matches!(
                op,
                StringIndexOf | StartsWith | EndsWith | Contains | Replace
            ) {
                self.check_null(
                    &values[1],
                    "System.ArgumentNullException",
                    "null string reference",
                );
                if matches!(op, Replace) {
                    let length =
                        self.value(format_args!("call i32 @csxx_strlen(ptr {})", values[1]));
                    let empty = self.value(format_args!("icmp eq i32 {length}, 0"));
                    self.fault_if(
                        &empty,
                        "System.ArgumentException",
                        "cannot replace an empty string",
                    );
                }
            }
        }
        let operand = match op {
            DeconstructValue => {
                // Acquire all output locations before storing any fields.
                // Aliased destinations observe writes in declaration order.
                for (i, output) in args[1..].iter().enumerate() {
                    let ExprKind::Borrow(target) = &output.kind else {
                        unreachable!()
                    };
                    let value = self.value(format_args!(
                        "extractvalue {} {}, {i}",
                        ty(receiver_type.unwrap_or(&args[0].ty)),
                        values[0]
                    ));
                    self.store_at(target, &value, &values[i + 1]);
                }
                String::new()
            }
            StackBytes(bytes) => self.stack_bytes(bytes, result),
            ArrayOffset => {
                let Type::Pointer(item) = result else {
                    unreachable!()
                };
                debug_assert!(matches!(**item, Type::Int | Type::Long));
                self.value(format_args!(
                    "getelementptr {}, ptr {}, i32 {}",
                    ty(item),
                    values[0],
                    values[1]
                ))
            }
            ViewArray => self.array_view(result, &values[0]),
            PoolShared => {
                let Type::Class(name) = result else {
                    unreachable!()
                };
                format!("@csxx.pool.{}", self.class_tags[name])
            }
            PoolRent => self.value(format_args!("call ptr @csxx_pool_rent(i32 {})", values[0])),
            PoolCheck => {
                self.line(format_args!(
                    "call void @csxx_pool_check(ptr {})",
                    values[0]
                ));
                String::new()
            }
            PoolReturn => {
                let clear = self.value(format_args!("zext i1 {} to i32", values[1]));
                self.line(format_args!(
                    "call void @csxx_pool_return(ptr {}, i32 {clear})",
                    values[0]
                ));
                String::new()
            }
            ViewCast => values[0].clone(),
            ViewCopy => self.copy_view(result, &args[0].ty, &values[0], &values[1]),
            ViewFill => self.fill_view(&args[1].ty, &values[0], &values[1]),
            NumericCast | CheckedNumericCast => self.numeric_cast(
                &args[0].ty,
                result,
                values[0].clone(),
                matches!(op, CheckedNumericCast),
            ),
            ScalarText if values.len() == 2 => {
                let t = &args[0].ty;
                let text = if t.floating() {
                    let n = self.numeric_cast(t, &Type::Double, values[0].clone(), false);
                    self.value(format_args!(
                        "call ptr @csxx_format_double(double {n}, i32 {}, ptr {})",
                        i32::from(t == &Type::Float),
                        values[1]
                    ))
                } else {
                    self.integer_text(t, values[0].clone(), &values[1])
                };
                self.checked_pointer(&text);
                text
            }
            ScalarText => self.stringify(&args[0].ty, values[0].clone()),
            HasFlag => {
                let source = ty(&args[0].ty);
                let bits = self.value(format_args!("and {source} {}, {}", values[0], values[1]));
                self.value(format_args!("icmp eq {source} {bits}, {}", values[1]))
            }
            Rank => self.value(format_args!("call i32 @csxx_rank(ptr {})", values[0])),
            Dimension => self.value(format_args!(
                "call i32 @csxx_dimension(ptr {}, i32 {})",
                values[0], values[1]
            )),
            NewToken => {
                let tag = self.class_tags[crate::stdlib::TOKEN];
                self.value(format_args!("call ptr @csxx_cancel_new(i64 {tag})"))
            }
            Cancel => {
                self.line(format_args!("call void @csxx_cancel(ptr {})", values[0]));
                String::new()
            }
            Cancelled => {
                let flag = self.value(format_args!("call i32 @csxx_cancelled(ptr {})", values[0]));
                self.value(format_args!("icmp ne i32 {flag}, 0"))
            }
            WhenAll | WhenAny => {
                let any = i32::from(matches!(op, WhenAny));
                let (size, layout) = match result {
                    Type::Task(inner) if any == 0 && **inner != Type::Void => {
                        let Type::Array(element) = inner.as_ref() else {
                            unreachable!()
                        };
                        (super::stride(element), self.reference_layout(element))
                    }
                    _ => ("0".to_owned(), "null".to_owned()),
                };
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let task = self.value(format_args!(
                    "call ptr @csxx_when(ptr {}, i32 {any}, i64 {size}, ptr {layout}, i64 {canceled})",
                    values[0]));
                self.checked_pointer(&task);
                task
            }
            FileAsync(operation) => {
                let path = &values[0];
                self.check_null(path, "System.ArgumentNullException", "null file path");
                let length = self.value(format_args!("call i32 @csxx_strlen(ptr {path})"));
                let empty = self.value(format_args!("icmp eq i32 {length}, 0"));
                self.fault_if(&empty, "System.ArgumentException", "empty file path");
                let mode = operation as i32;
                let (contents, last) = if operation.read() {
                    ("null", 1)
                } else {
                    if operation.lines() || operation.bytes() {
                        self.check_null(
                            &values[1],
                            "System.ArgumentNullException",
                            if operation.bytes() {
                                "null byte array"
                            } else {
                                "null line array"
                            },
                        );
                    }
                    if operation.bytes() {
                        self.line(format_args!(
                            "call void @csxx_pool_check(ptr {})",
                            values[1]
                        ));
                        if self.gc.recover {
                            self.check_exception();
                        }
                    }
                    (values[1].as_str(), 2)
                };
                let token = if let Some(arg) = values.get(last) {
                    self.check_null(
                        arg,
                        "System.ArgumentNullException",
                        "null cancellation token",
                    );
                    arg.as_str()
                } else {
                    "null"
                };
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let task = self.value(format_args!("call ptr @csxx_file_async(i32 {mode}, ptr {path}, ptr {contents}, ptr {token}, i64 {canceled})"));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            Spawn(id) => {
                self.workers.insert(id);
                let params = args
                    .iter()
                    .zip(values)
                    .map(|(arg, value)| format!("{} {value}", ty(&arg.ty)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let task = self.value(format_args!("call ptr @csxx.spawn.{id}({params})"));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            Delay => {
                let token = values.get(1).map_or("null", String::as_str);
                self.suspend(token, Some(&values[0]));
                String::new()
            }
            Await | Wait => {
                if matches!(op, Await) {
                    self.suspend(&values[0], None);
                }
                let bits = self.value(format_args!("call i64 @csxx_task_wait(ptr {})", values[0]));
                self.check_exception();
                self.unpack(result, bits)
            }
            Ready => {
                let flag = self.value(format_args!("call i32 @csxx_task_ready(ptr {})", values[0]));
                self.value(format_args!("icmp ne i32 {flag}, 0"))
            }
            Interlocked(op) => self.interlocked(op, &t, &values),
            ChannelInit => {
                self.line(format_args!(
                    "call void @csxx_channel_init(ptr {}, i32 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            ChannelBind => {
                self.line(format_args!(
                    "call void @csxx_channel_bind(ptr {}, ptr {})",
                    values[0], values[1]
                ));
                String::new()
            }
            ChannelComplete => {
                let status = self.value(format_args!(
                    "call i32 @csxx_channel_complete(ptr {})",
                    values[0]
                ));
                self.value(format_args!("icmp ne i32 {status}, 0"))
            }
            ChannelAsync(op) => {
                let (bits, text, token_index) = if op == crate::hir::ChannelOp::Write {
                    (
                        self.pack(&args[1].ty, values[1].clone()),
                        args[1].ty == Type::String,
                        2,
                    )
                } else {
                    (
                        "0".to_owned(),
                        matches!(result, Type::Task(t) if **t == Type::String),
                        1,
                    )
                };
                let token = if let Some(token) = values.get(token_index) {
                    self.check_null(
                        token,
                        "System.ArgumentNullException",
                        "null cancellation token",
                    );
                    token.as_str()
                } else {
                    "null"
                };
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let closed = self.class_tags[crate::stdlib::CHANNEL_CLOSED];
                let task = self.value(format_args!(
                    "call ptr @csxx_channel_async(ptr {}, i32 {}, i64 {bits}, i32 {}, ptr {token}, i64 {canceled}, i64 {closed})",
                    values[0], op as i32, i32::from(text)
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Channel waiter capacity exhausted.",
                );
                task
            }
            QueueQuery(crate::hir::QueueProperty::Supported) => {
                self.check_receiver(&values[0]);
                "true".to_owned()
            }
            QueueQuery(crate::hir::QueueProperty::Completion) => {
                self.check_receiver(&values[0]);
                self.value(format_args!(
                    "call ptr @csxx_channel_completion(ptr {})",
                    values[0]
                ))
            }
            QueueQuery(property) => {
                self.check_receiver(&values[0]);
                let status = self.value(format_args!(
                    "call i32 @csxx_queue_query(ptr {}, i32 {})",
                    values[0], property as i32
                ));
                self.check_queue_disposed(&args[0].ty, &status, false);
                match (*result == Type::Bool, property) {
                    (false, _) => status,
                    (true, crate::hir::QueueProperty::Count) => {
                        self.value(format_args!("icmp eq i32 {status}, 0"))
                    }
                    (true, _) => self.value(format_args!("icmp ne i32 {status}, 0")),
                }
            }
            QueueLimit => {
                self.line(format_args!(
                    "call void @csxx_queue_limit(ptr {}, i32 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            QueueComplete => {
                let status = self.value(format_args!(
                    "call i32 @csxx_queue_complete(ptr {})",
                    values[0]
                ));
                self.check_queue_disposed(&args[0].ty, &status, false);
                String::new()
            }
            QueueSnapshot => {
                let Type::Array(item) = result else {
                    unreachable!("expected array snapshot")
                };
                let stride = super::stride(item);
                let layout = self.reference_layout(item);
                let snapshot = self.value(format_args!(
                    "call ptr @csxx_queue_snapshot(ptr {}, i64 {stride}, ptr {layout})",
                    values[0]
                ));
                self.check_queue_disposed(&args[0].ty, &snapshot, true);
                snapshot
            }
            QueuePush => {
                let bits = self.pack(&args[1].ty, values[1].clone());
                let text = i32::from(args[1].ty == Type::String);
                let status = if values.len() > 2 {
                    let options = self.queue_wait_options(&values);
                    let status = self.value(format_args!(
                        "call i32 @csxx_queue_wait_push(ptr {}, i64 {bits}, i32 {text}, {options})",
                        values[0]
                    ));
                    self.check_queue_wait(&status);
                    status
                } else {
                    self.value(format_args!(
                        "call i32 @csxx_queue_push(ptr {}, i64 {bits}, i32 {text})",
                        values[0]
                    ))
                };
                if *result == Type::Bool {
                    self.check_queue_disposed(&args[0].ty, &status, false);
                    let closed = self.value(format_args!("icmp eq i32 {status}, -1"));
                    self.fault_if(
                        &closed,
                        "System.InvalidOperationException",
                        "Adding was completed",
                    );
                    self.value(format_args!("icmp ne i32 {status}, 0"))
                } else {
                    String::new()
                }
            }
            QueueClear { dispose } => {
                self.line(format_args!(
                    "call void @csxx_queue_clear(ptr {}, i32 {})",
                    values[0],
                    i32::from(dispose)
                ));
                String::new()
            }
            QueueRead { remove } => {
                let Type::ByRef(item, true) = &args[1].ty else {
                    unreachable!("missing queue output")
                };
                // This operation appears once in a small library method.
                // Keep the native ABI independent of the element's width.
                let slot = self.value("alloca i64");
                let take = i32::from(remove);
                let flag = if values.len() > 2 {
                    let options = self.queue_wait_options(&values);
                    self.value(format_args!(
                        "call i32 @csxx_queue_wait_take(ptr {}, ptr {slot}, {options})",
                        values[0]
                    ))
                } else {
                    self.value(format_args!(
                        "call i32 @csxx_queue_read(ptr {}, i32 {take}, ptr {slot})",
                        values[0]
                    ))
                };
                self.check_queue_disposed(&args[0].ty, &flag, false);
                let bits = self.value(format_args!("load i64, ptr {slot}"));
                let item_value = self.unpack(item, bits);
                if self.shared_references && item.shareable_element() {
                    self.atomic_store(item, &item_value, &values[1]);
                } else {
                    self.line(format_args!(
                        "store {} {item_value}, ptr {}",
                        ty(item),
                        values[1]
                    ));
                }
                // A canceled TryTake writes default(T) before throwing.
                // Disposal and argument errors leave the destination intact.
                if values.len() > 2 {
                    self.check_queue_wait(&flag);
                }
                self.value(format_args!("icmp ne i32 {flag}, 0"))
            }
            Sleep => {
                self.line(format_args!("call void @csxx_sleep(i32 {})", values[0]));
                String::new()
            }
            Hash => self.hash_code(&args[0].ty, &values[0], false),
            Equal => self.equals(receiver_type.unwrap_or(&args[0].ty), &values[0], &values[1]),
            DefaultValue => "zeroinitializer".to_owned(),
            Require(exception) => {
                let ExprKind::String(message) = &args[1].kind else {
                    unreachable!("Require expects a literal diagnostic")
                };
                let failed = self.value(format_args!("xor i1 {}, true", values[0]));
                let prefix = "CSharpX runtime error: ";
                let reason = message.strip_prefix(prefix).unwrap_or(message);
                self.fault_if(&failed, exception.exception(), reason);
                String::new()
            }
            Print { newline, stderr } => {
                let text = if let Some(arg) = args.first() {
                    self.stringify(&arg.ty, values[0].clone())
                } else {
                    "null".to_owned()
                };
                self.line(format_args!(
                    "call void @csxx_print(ptr {text}, i32 {}, i32 {})",
                    i32::from(newline),
                    i32::from(stderr)
                ));
                String::new()
            }
            ReadLine => self.value("call ptr @csxx_read_line()"),
            SqliteOpen => {
                let tag = self.class_tags[crate::stdlib::SQLITE_HANDLE];
                self.value(format_args!(
                    "call ptr @csxx_sqlite_open(ptr {}, i32 {}, ptr {}, ptr {}, i64 {tag})",
                    values[0], values[1], values[2], values[3]
                ))
            }
            SqliteClose => {
                self.line(format_args!(
                    "call void @csxx_sqlite_close(ptr {})",
                    values[0]
                ));
                String::new()
            }
            SqliteLastId => self.value(format_args!(
                "call i64 @csxx_sqlite_last_id(ptr {})",
                values[0]
            )),
            SqliteRun => self.value(format_args!(
                "call ptr @csxx_sqlite_run(ptr {}, ptr {}, ptr {}, i32 {}, ptr {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4], values[5]
            )),
            PostgresNew => {
                let tag = self.class_tags[crate::stdlib::POSTGRES_HANDLE];
                self.value(format_args!("call ptr @csxx_postgres_new(i64 {tag})"))
            }
            PostgresState => self.value(format_args!(
                "call i32 @csxx_postgres_state(ptr {})",
                values[0]
            )),
            PostgresCompleted => self.value("call ptr @csxx_postgres_completed()"),
            PostgresAsync => {
                let error = self.class_tags[crate::stdlib::POSTGRES_EXCEPTION];
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let params = args
                    .iter()
                    .zip(&values)
                    .map(|(a, v)| format!("{} {v}", ty(&a.ty)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let task = self.value(format_args!(
                    "call ptr @csxx_postgres_async({params}, i64 {error}, i64 {canceled})"
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            PostgresOpen => {
                let tag = self.class_tags[crate::stdlib::POSTGRES_HANDLE];
                self.value(format_args!(
                    "call ptr @csxx_postgres_open(ptr {}, i32 {}, ptr {}, ptr {}, i64 {tag})",
                    values[0], values[1], values[2], values[3]
                ))
            }
            PostgresClose => {
                self.line(format_args!(
                    "call void @csxx_postgres_close(ptr {})",
                    values[0]
                ));
                String::new()
            }
            PostgresClearPool => {
                let ok = self.value("call i32 @csxx_postgres_clear_pool()");
                self.value(format_args!("icmp ne i32 {ok}, 0"))
            }
            PostgresRun => self.value(format_args!(
                "call ptr @csxx_postgres_run(ptr {}, ptr {}, ptr {}, i32 {}, ptr {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4], values[5]
            )),
            ReadBytes => self.value(format_args!("call ptr @csxx_read_bytes(ptr {})", values[0])),
            StreamBusy => {
                let busy = self.value(format_args!(
                    "call i32 @csxx_stream_busy(ptr {})",
                    values[0]
                ));
                self.value(format_args!("icmp ne i32 {busy}, 0"))
            }
            StreamTransfer | StreamCompleted => {
                let function = if matches!(op, StreamCompleted) {
                    "completed"
                } else {
                    "transfer"
                };
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let params = args
                    .iter()
                    .zip(&values)
                    .map(|(a, v)| format!("{} {v}", ty(&a.ty)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let task = self.value(format_args!(
                    "call ptr @csxx_stream_{function}({params}, i64 {canceled})"
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            StreamOpen => {
                let tag = self.class_tags[crate::stdlib::STREAM_HANDLE];
                self.value(format_args!(
                    "call ptr @csxx_stream_open(ptr {}, i32 {}, i64 {tag})",
                    values[0], values[1]
                ))
            }
            StreamLength => self.value(format_args!(
                "call i64 @csxx_stream_length(ptr {})",
                values[0]
            )),
            StreamRead => self.value(format_args!(
                "call i32 @csxx_stream_read(ptr {}, ptr {}, i32 {}, i32 {}, i64 {})",
                values[0], values[1], values[2], values[3], values[4]
            )),
            StreamWrite | StreamFlush | StreamSync | StreamClose | CopyBytes | WriteBytes => {
                let function = match op {
                    StreamWrite => "csxx_stream_write",
                    StreamFlush => "csxx_stream_flush",
                    StreamSync => "csxx_stream_sync",
                    StreamClose => "csxx_stream_close",
                    CopyBytes => "csxx_copy_bytes",
                    WriteBytes => "csxx_write_bytes",
                    _ => unreachable!(),
                };
                let params = args
                    .iter()
                    .zip(&values)
                    .map(|(a, v)| format!("{} {v}", ty(&a.ty)))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.line(format_args!("call void @{function}({params})"));
                String::new()
            }
            ReadFile => self.value(format_args!("call ptr @csxx_read_file(ptr {})", values[0])),
            WriteFile { append } => {
                self.line(format_args!(
                    "call void @csxx_write_file(ptr {}, ptr {}, i32 {})",
                    values[0],
                    values[1],
                    i32::from(append)
                ));
                String::new()
            }
            FileExists => {
                let exists = self.value(format_args!(
                    "call i32 @csxx_file_exists(ptr {})",
                    values[0]
                ));
                self.value(format_args!("icmp ne i32 {exists}, 0"))
            }
            DecodeUtf8 => self.value(format_args!(
                "call ptr @csxx_decode_utf8(ptr {}, i32 {}, i32 {})",
                values[0], values[1], values[2]
            )),
            JsonScan => self.value(format_args!("call ptr @csxx_json_scan(ptr {})", values[0])),
            JsonInteger => {
                let Type::ByRef(output, true) = &args[3].ty else {
                    unreachable!("JSON integer reads require an out argument")
                };
                let bits = integer_code(output);
                let ok = self.value(format_args!(
                    "call i32 @csxx_json_integer(ptr {}, i32 {}, i32 {}, ptr {}, i32 {bits})",
                    values[0], values[1], values[2], values[3]
                ));
                self.value(format_args!("icmp ne i32 {ok}, 0"))
            }
            JsonEquals => {
                let ok = self.value(format_args!(
                    "call i32 @csxx_json_equals(ptr {}, i32 {}, i32 {}, ptr {})",
                    values[0], values[1], values[2], values[3]
                ));
                self.value(format_args!("icmp ne i32 {ok}, 0"))
            }
            JsonQuote => self.value(format_args!("call ptr @csxx_json_quote(ptr {})", values[0])),
            JsonText => self.value(format_args!(
                "call ptr @csxx_json_text(ptr {}, i32 {}, i32 {}, i32 {})",
                values[0], values[1], values[2], values[3]
            )),
            Listen => {
                let tag = self.class_tags[crate::stdlib::LISTENER_HANDLE];
                self.value(format_args!(
                    "call ptr @csxx_listen(i32 {}, i32 {}, i32 {}, i32 {}, i32 {}, i32 {}, i32 {}, ptr {}, ptr {}, ptr {}, i64 {tag})",
                    values[0], values[1], values[2], values[3], values[4], values[5], values[6],
                    values[7], values[8], values[9]
                ))
            }
            ListenSignal => {
                let ok = self.value(format_args!(
                    "call i32 @csxx_listener_signal(i32 {})",
                    values[0]
                ));
                self.value(format_args!("icmp ne i32 {ok}, 0"))
            }
            ListenDrain => {
                self.line(format_args!(
                    "call void @csxx_listener_drain(ptr {})",
                    values[0]
                ));
                String::new()
            }
            ListenBuffered => self.value(format_args!(
                "call i32 @csxx_listener_buffered(ptr {})",
                values[0]
            )),
            ListenTls => {
                let enabled = self.value(format_args!(
                    "call i32 @csxx_listener_tls(ptr {}, ptr {}, ptr {})",
                    values[0], values[1], values[2]
                ));
                self.value(format_args!("icmp ne i32 {enabled}, 0"))
            }
            ListenPort => self.value(format_args!(
                "call i32 @csxx_listener_port(ptr {})",
                values[0]
            )),
            ListenStop => {
                self.line(format_args!(
                    "call void @csxx_listener_stop(ptr {})",
                    values[0]
                ));
                String::new()
            }
            ListenAccept => self.value(format_args!(
                "call ptr @csxx_listener_accept(ptr {}, i32 {}, ptr {})",
                values[0], values[1], values[2]
            )),
            ListenTakeRequest => self.value(format_args!(
                "call ptr @csxx_listener_take(ptr {}, ptr {})",
                values[0], values[1]
            )),
            ListenBearer => self.value(format_args!(
                "call i32 @csxx_listener_bearer(ptr {}, ptr {})",
                values[0], values[1]
            )),
            JwtVerify => self.value(format_args!(
                "call i64 @csxx_jwt_verify(ptr {}, ptr {}, ptr {})",
                values[0], values[1], values[2]
            )),
            JwtText => self.value(format_args!(
                "call i32 @csxx_jwt_text(ptr {}, i32 {})",
                values[0], values[1]
            )),
            Timestamp => self.value("call i64 @csxx_timestamp()"),
            RateClock => self.value("call i64 @csxx_rate_clock()"),
            ListenReplyAsync => {
                let fault = self.class_tags["System.Net.HttpListenerException"];
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let task = self.value(format_args!(
                    "call ptr @csxx_listener_reply_async(ptr {}, ptr {}, i32 {}, ptr {}, ptr {}, i32 {}, ptr {}, i64 {fault}, i64 {canceled})",
                    values[0], values[1], values[2], values[3], values[4], values[5], values[6]
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            ListenReply => self.value(format_args!(
                "call ptr @csxx_listener_reply(ptr {}, ptr {}, i32 {}, ptr {}, ptr {}, i32 {})",
                values[0], values[1], values[2], values[3], values[4], values[5]
            )),
            HttpReceive => self.value("call ptr @csxx_http_receive()"),
            ByteRange => {
                let range = self.utf8_range(&values[0]);
                let lo = self.value(format_args!("zext i8 {} to i32", values[1]));
                let hi = self.value(format_args!("zext i8 {} to i32", values[2]));
                self.value(format_args!(
                    "call i32 @csxx_byte_range({range}, i32 {lo}, i32 {hi})"
                ))
            }
            XxHash32 => {
                let range = self.utf8_range(&values[0]);
                self.value(format_args!(
                    "call i32 @csxx_xxh32({range}, i32 {})",
                    values[1]
                ))
            }
            ByteIndexOf => {
                let range = self.utf8_range(&values[0]);
                let needle = self.value(format_args!("zext i8 {} to i32", values[1]));
                self.value(format_args!(
                    "call i32 @csxx_byte_index({range}, i32 {needle})"
                ))
            }
            ByteSequenceEqual => {
                let a = self.utf8_range(&values[0]);
                let b = self.utf8_range(&values[1]);
                let same = self.value(format_args!("call i32 @csxx_byte_equal({a}, {b})"));
                self.value(format_args!("icmp ne i32 {same}, 0"))
            }
            StringIndexOf | StartsWith | EndsWith => {
                let mode = match op {
                    StringIndexOf => 0,
                    StartsWith => 1,
                    _ => 2,
                };
                let found = self.value(format_args!(
                    "call i32 @csxx_string_search(ptr {}, ptr {}, i32 {mode})",
                    values[0], values[1]
                ));
                if mode == 0 {
                    found
                } else {
                    self.value(format_args!("icmp ne i32 {found}, 0"))
                }
            }
            TryParse { bits } => {
                let Type::ByRef(output, true) = &args[1].ty else {
                    unreachable!("TryParse requires an out parameter")
                };
                let code = integer_code(output);
                debug_assert_eq!(code.abs(), i32::from(bits));
                if args[0].ty.span_view() {
                    if self.inline && !self.shared_arrays && !self.gc.stream_leases {
                        return self.try_parse_utf8(
                            &values[0],
                            &values[1],
                            values.get(2).map(String::as_str),
                            output,
                            code,
                        );
                    }
                    let range = self.utf8_range(&values[0]);
                    let count = values.get(2).map_or("null", String::as_str);
                    let ok = self.value(format_args!(
                        "call i32 @csxx_try_utf8({range}, i32 {code}, ptr {}, ptr {count})",
                        values[1]
                    ));
                    return self.value(format_args!("icmp ne i32 {ok}, 0"));
                }
                let ok = self.value(format_args!(
                    "call i32 @csxx_try_parse_i64(ptr {}, ptr {}, i32 {code})",
                    values[0], values[1]
                ));
                self.value(format_args!("icmp ne i32 {ok}, 0"))
            }
            Trim => self.value(format_args!("call ptr @csxx_trim(ptr {})", values[0])),
            Align(width) => {
                let text = self.stringify(&args[0].ty, values[0].clone());
                self.value(format_args!(
                    "call ptr @csxx_align(ptr {text}, i32 {width})"
                ))
            }
            SplitView => self.value(format_args!(
                "call ptr @csxx_split_view(ptr {}, ptr {}, ptr {})",
                values[0], values[1], values[2]
            )),
            ViewLength => self.value(format_args!(
                "call i32 @csxx_view_length(ptr {})",
                values[0]
            )),
            ViewText => self.value(format_args!(
                "call ptr @csxx_view_text(ptr {}, i32 {})",
                values[0], values[1]
            )),
            Split | Join => {
                let function = if matches!(op, Split) { "split" } else { "join" };
                self.value(format_args!(
                    "call ptr @csxx_{function}(ptr {}, ptr {})",
                    values[0], values[1]
                ))
            }
            DelegateTarget => self.value(format_args!("ptrtoint ptr {} to i64", values[0])),
            CompareOrdinal => self.value(format_args!(
                "call i32 @csxx_compare_ordinal(ptr {}, ptr {})",
                values[0], values[1]
            )),
            Contains => {
                let found = self.value(format_args!(
                    "call i32 @csxx_contains(ptr {}, ptr {})",
                    values[0], values[1]
                ));
                self.value(format_args!("icmp ne i32 {found}, 0"))
            }
            Replace => self.value(format_args!(
                "call ptr @csxx_replace(ptr {}, ptr {}, ptr {})",
                values[0], values[1], values[2]
            )),
            Substring => {
                let count = values.get(2).map_or("0", String::as_str);
                self.value(format_args!(
                    "call ptr @csxx_substring(ptr {}, i32 {}, i32 {count}, i32 {})",
                    values[0],
                    values[1],
                    i32::from(values.len() == 3)
                ))
            }
            Parse if result.floating() => {
                let n = self.value(format_args!(
                    "call double @csxx_parse_double(ptr {})",
                    values[0]
                ));
                if *result == Type::Float {
                    self.value(format_args!("fptrunc double {n} to float"))
                } else {
                    n
                }
            }
            Parse | ViewInteger | ParseSlice => {
                let bits = integer_code(result);
                let n = if matches!(op, ParseSlice) {
                    let count = values.get(2).map_or("0", String::as_str);
                    self.value(format_args!(
                        "call i64 @csxx_parse_slice(ptr {}, i32 {}, i32 {count}, i32 {}, i32 {bits})",
                        values[0], values[1], i32::from(values.len() == 3)
                    ))
                } else if args[0].ty.span_view() {
                    let range = self.utf8_range(&values[0]);
                    self.value(format_args!(
                        "call i64 @csxx_parse_utf8({range}, i32 {bits})"
                    ))
                } else if matches!(op, ViewInteger) {
                    self.value(format_args!(
                        "call i64 @csxx_view_integer(ptr {}, i32 {}, i32 {bits})",
                        values[0], values[1]
                    ))
                } else {
                    self.value(format_args!(
                        "call i64 @csxx_parse_i64(ptr {}, i32 {bits})",
                        values[0]
                    ))
                };
                if bits.abs() != 64 {
                    self.value(format_args!("trunc i64 {n} to {t}"))
                } else {
                    n
                }
            }
            Sqrt => self.value(format_args!(
                "call double @llvm.sqrt.f64(double {})",
                values[0]
            )),
            Abs | Min | Max if result.floating() => {
                let name = match op {
                    Min => "minimum",
                    Max => "maximum",
                    _ => "fabs",
                };
                let width = if *result == Type::Float { 32 } else { 64 };
                let args = values
                    .iter()
                    .map(|v| format!("{t} {v}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.value(format_args!("call {t} @llvm.{name}.f{width}({args})"))
            }
            Abs => {
                let min = if *result == Type::Int {
                    i32::MIN as i64
                } else {
                    i64::MIN
                };
                let v = &values[0];
                let overflow = self.value(format_args!("icmp eq {t} {v}, {min}"));
                self.fault_if(
                    &overflow,
                    "System.OverflowException",
                    "absolute value overflow",
                );
                let neg = self.value(format_args!("icmp slt {t} {v}, 0"));
                let abs = self.value(format_args!("sub {t} 0, {v}"));
                self.value(format_args!("select i1 {neg}, {t} {abs}, {t} {v}"))
            }
            Min | Max => {
                let pred = match (result.unsigned(), op) {
                    (true, Min) => "ult",
                    (true, _) => "ugt",
                    (false, Min) => "slt",
                    (false, _) => "sgt",
                };
                let cmp = self.value(format_args!("icmp {pred} {t} {}, {}", values[0], values[1]));
                self.value(format_args!(
                    "select i1 {cmp}, {t} {}, {t} {}",
                    values[0], values[1]
                ))
            }
        };
        if self.gc.recover
            && matches!(
                op,
                Dimension
                    | PoolRent
                    | PoolCheck
                    | PoolReturn
                    | Substring
                    | Parse
                    | ParseSlice
                    | ReadFile
                    | WriteFile { .. }
                    | DecodeUtf8
                    | ViewLength
                    | ViewText
                    | ViewInteger
                    | ReadBytes
                    | WriteBytes
                    | StreamOpen
                    | StreamLength
                    | StreamRead
                    | StreamWrite
                    | StreamFlush
                    | StreamSync
                    | StreamClose
                    | CopyBytes
            )
        {
            self.check_exception();
        }
        operand
    }

    fn try_parse_utf8(
        &mut self,
        view: &str,
        out_value: &str,
        out_consumed: Option<&str>,
        target: &Type,
        code: i32,
    ) -> String {
        let count = self.value(format_args!("extractvalue %csxx.span {view}, 2"));
        let nonempty = self.value(format_args!("icmp sgt i32 {count}, 0"));
        let first_bb = self.label("utf8.first");
        let pre_bb = self.label("utf8.pre");
        let loop_bb = self.label("utf8.loop");
        let read_bb = self.label("utf8.read");
        let step_bb = self.label("utf8.step");
        let limit_bb = self.label("utf8.limit");
        let finish_bb = self.label("utf8.finish");
        let slow_bb = self.label("utf8.slow");
        let done_bb = self.label("utf8.done");
        self.branch(&nonempty, first_bb, slow_bb);

        self.start(first_bb);
        let data = self.span_address(view, None, &Type::Byte);
        let b0 = self.value(format_args!("load i8, ptr {data}, align 1"));
        let z0 = self.value(format_args!("zext i8 {b0} to i32"));
        let d0 = self.value(format_args!("sub i32 {z0}, 48"));
        let ok0 = self.value(format_args!("icmp ult i32 {d0}, 10"));
        self.branch(&ok0, pre_bb, slow_bb);

        self.start(pre_bb);
        let gt9 = self.value(format_args!("icmp sgt i32 {count}, 9"));
        let limit = self.value(format_args!("select i1 {gt9}, i32 9, i32 {count}"));
        self.jump(loop_bb);

        self.start(loop_bb);
        self.next += 1;
        let idx_next = format!("%utf8.idx.{}", self.next);
        let acc_next = format!("%utf8.acc.{}", self.next);
        let idx = self.value(format_args!(
            "phi i32 [ 1, %{pre_bb} ], [ {idx_next}, %{step_bb} ]"
        ));
        let acc = self.value(format_args!(
            "phi i32 [ {d0}, %{pre_bb} ], [ {acc_next}, %{step_bb} ]"
        ));
        let more = self.value(format_args!("icmp slt i32 {idx}, {limit}"));
        self.branch(&more, read_bb, limit_bb);

        self.start(read_bb);
        let ptr_i = self.value(format_args!("getelementptr i8, ptr {data}, i32 {idx}"));
        let bi = self.value(format_args!("load i8, ptr {ptr_i}, align 1"));
        let zi = self.value(format_args!("zext i8 {bi} to i32"));
        let di = self.value(format_args!("sub i32 {zi}, 48"));
        let oki = self.value(format_args!("icmp ult i32 {di}, 10"));
        if out_consumed.is_some() {
            self.branch(&oki, step_bb, finish_bb);
        } else {
            self.branch(&oki, step_bb, slow_bb);
        }

        self.start(step_bb);
        let mul10 = self.value(format_args!("mul i32 {acc}, 10"));
        self.line(format_args!("{acc_next} = add i32 {mul10}, {di}"));
        self.line(format_args!("{idx_next} = add i32 {idx}, 1"));
        self.jump(loop_bb);

        self.start(limit_bb);
        let at_end = self.value(format_args!("icmp eq i32 {idx}, {count}"));
        if out_consumed.is_some() {
            let tail9_bb = self.label("utf8.tail9");
            self.branch(&at_end, finish_bb, tail9_bb);
            self.start(tail9_bb);
            let p9 = self.value(format_args!("getelementptr i8, ptr {data}, i32 9"));
            let b9 = self.value(format_args!("load i8, ptr {p9}, align 1"));
            let z9 = self.value(format_args!("zext i8 {b9} to i32"));
            let d9 = self.value(format_args!("sub i32 {z9}, 48"));
            let delim9 = self.value(format_args!("icmp uge i32 {d9}, 10"));
            self.branch(&delim9, finish_bb, slow_bb);
        } else {
            self.branch(&at_end, finish_bb, slow_bb);
        }

        self.start(finish_bb);
        if *target == Type::Byte {
            let store_bb = self.label("utf8.store");
            let fits8 = self.value(format_args!("icmp ule i32 {acc}, 255"));
            self.branch(&fits8, store_bb, slow_bb);
            self.start(store_bb);
        }
        let converted = match target {
            Type::Byte => self.value(format_args!("trunc i32 {acc} to i8")),
            Type::Int | Type::UInt => acc,
            Type::Long | Type::ULong => self.value(format_args!("zext i32 {acc} to i64")),
            _ => unreachable!("invalid integer TryParse target"),
        };
        if self.shared_references {
            self.atomic_store(target, &converted, out_value);
        } else {
            self.line(format_args!(
                "store {} {converted}, ptr {out_value}",
                ty(target)
            ));
        }
        if let Some(consumed) = out_consumed {
            if self.shared_references {
                self.atomic_store(&Type::Int, &idx, consumed);
            } else {
                self.line(format_args!("store i32 {idx}, ptr {consumed}"));
            }
        }
        let fast_end = self.open.unwrap();
        self.jump(done_bb);

        self.start(slow_bb);
        let range = self.utf8_range(view);
        let count_ptr = out_consumed.unwrap_or("null");
        let ok = self.value(format_args!(
            "call i32 @csxx_try_utf8({range}, i32 {code}, ptr {out_value}, ptr {count_ptr})"
        ));
        let slow_ok = self.value(format_args!("icmp ne i32 {ok}, 0"));
        let slow_end = self.open.unwrap();
        self.jump(done_bb);

        self.start(done_bb);
        self.value(format_args!(
            "phi i1 [ true, %{fast_end} ], [ {slow_ok}, %{slow_end} ]"
        ))
    }
}
