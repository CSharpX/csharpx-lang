//! The runtime ABI uses i32 flags across C boundaries. Internally bool is i1.
use super::{Emitter, Expr, ExprKind, Type, ty};
use crate::hir::Builtin;

// Payload codes used by transfer.c. Owning handles need a
// destructor when a queued transfer is canceled or never observed.
pub(super) fn payload_kind(item: &Type) -> i32 {
    match item {
        Type::String => 1,
        Type::Class(_) => 2,
        t if t.native_buffer() => 4,
        t if t.native_arena() => 5,
        Type::Decimal | Type::Struct(_) => 3,
        _ => 0,
    }
}

pub(super) const DECLARATIONS: &str = r#"
%csxx.object = type { ptr, ptr, i64, i16, i16, i32 }
%csxx.instance = type { %csxx.object, ptr, i64, [0 x i8] }
%csxx.text = type { %csxx.object, i32, i32, [0 x i8] }
%csxx.span = type { ptr, i32, i32, i64 }
@csxx_gc_due = external thread_local global i32
@csxx_pending = external thread_local global ptr
declare void @csxx_unhandled(ptr) noreturn
declare void @csxx_enable_faults(ptr, i32)
declare void @csxx_enable_classes(ptr, i64)
declare void @csxx_record_frame(ptr, i32) cold nounwind
declare ptr @csxx_exception_trace(ptr, i32)
declare void @csxx_raise(i64, ptr) cold
declare void @csxx_raise_com(i64, i32) cold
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
declare ptr @csxx_from_char(i32)
declare i32 @csxx_string_char(ptr, i32)
declare ptr @csxx_string_chars(ptr)
declare ptr @csxx_chars_string(ptr)
declare i32 @csxx_char_op(i32, i32) nounwind willreturn
declare i64 @csxx_utc_now_ticks()
declare i32 @csxx_local_offset_minutes(i64)
declare ptr @csxx_random_guid()
declare i64 @csxx_random_u64() nounwind
declare void @csxx_regex_validate(ptr, i32)
declare i32 @csxx_regex_match(ptr, i32, ptr, i32, ptr)
declare ptr @csxx_env_get(ptr)
declare void @csxx_env_set(ptr, ptr)
declare ptr @csxx_env_all()
declare ptr @csxx_get_cwd()
declare void @csxx_set_cwd(ptr)
declare i64 @csxx_env_info(i32)
declare ptr @csxx_env_text(i32)
declare ptr @csxx_env_args()
declare void @csxx_env_exit(i32) noreturn
declare i32 @csxx_process_run(ptr, ptr, ptr, ptr, ptr)
declare ptr @csxx_ffi_enter(ptr) nounwind
declare void @csxx_ffi_leave(ptr) nounwind
declare ptr @csxx_ffi_current() nounwind
declare ptr @csxx_ffi_bind_delegate(ptr, ptr, ptr, i32) nounwind
declare ptr @csxx_ffi_delegate_target(ptr) nounwind
declare i32 @csxx_ffi_local_delegate(ptr) nounwind
declare void @csxx_keep_alive(ptr) nounwind
declare ptr @csxx_ffi_resolve(ptr, ptr, ptr)
declare void @csxx_capture_last_error() nounwind
declare i32 @csxx_get_last_error() nounwind
declare void @csxx_set_last_error(i32) nounwind
declare i32 @csxx_get_system_error() nounwind
declare void @csxx_set_system_error(i32) nounwind
declare ptr @csxx_sock_err_text(i32)
declare i64 @csxx_sock_create(i32, i32, i32, ptr)
declare i32 @csxx_sock_bind_ip(i64, ptr, i32)
declare i32 @csxx_sock_bind_unix(i64, ptr)
declare i32 @csxx_sock_listen(i64, i32)
declare i32 @csxx_sock_connect_ip(i64, ptr, i32)
declare i32 @csxx_sock_connect_unix(i64, ptr)
declare i64 @csxx_sock_accept(i64, ptr)
declare i32 @csxx_sock_send_raw(i64, ptr, i32, ptr)
declare i32 @csxx_sock_recv_raw(i64, ptr, i32, ptr)
declare i32 @csxx_sock_send_arr(i64, ptr, i32, i32, ptr)
declare i32 @csxx_sock_recv_arr(i64, ptr, i32, i32, ptr)
declare i32 @csxx_sock_sendto_arr(i64, ptr, i32, i32, ptr, i32, ptr)
declare i32 @csxx_sock_recvfrom_arr(i64, ptr, i32, i32, ptr, ptr, ptr)
declare i32 @csxx_sock_setopt(i64, i32, i32)
declare i32 @csxx_sock_info(i64, i32)
declare ptr @csxx_sock_addr_text(i64, i32)
declare i32 @csxx_sock_shutdown(i64, i32)
declare void @csxx_sock_close(i64)
declare i64 @csxx_pipe_create_server(ptr, i32, i32)
declare i32 @csxx_pipe_wait_connection(i64)
declare void @csxx_pipe_disconnect(i64)
declare i64 @csxx_pipe_create_client(ptr, ptr, i32)
declare i32 @csxx_pipe_connect_client(i64, i32)
declare i32 @csxx_pipe_is_connected(i64)
declare i32 @csxx_pipe_read_arr(i64, ptr, i32, i32)
declare void @csxx_pipe_write_arr(i64, ptr, i32, i32)
declare void @csxx_pipe_flush(i64)
declare void @csxx_pipe_close(i64)
declare i64 @csxx_proc_start(ptr, ptr, ptr, ptr, i32, ptr)
declare void @csxx_proc_write_stdin(i64, ptr)
declare void @csxx_proc_close_stdin(i64)
declare i32 @csxx_proc_read_arr(i64, i32, ptr, i32, i32)
declare ptr @csxx_proc_read_line(i64, i32)
declare ptr @csxx_proc_read_to_end(i64, i32)
declare i32 @csxx_proc_wait(i64, i32, ptr)
declare void @csxx_proc_kill(i64)
declare void @csxx_proc_kill_pid(i32)
declare void @csxx_proc_close(i64)
declare void @csxx_stream_lock(ptr, i64, i64, i32)
declare i64 @csxx_mmf_create_from_file(ptr, i64, i32)
declare i64 @csxx_mmf_create_named(ptr, i64, i32)
declare i64 @csxx_mmf_map_view(i64, i64, i64, i32, ptr, ptr, ptr)
declare ptr @csxx_mmf_view_ptr(i64)
declare void @csxx_mmf_view_flush(i64)
declare void @csxx_mmf_view_close(i64)
declare void @csxx_mmf_close(i64)
declare i32 @csxx_fs_stat(ptr, ptr, ptr, ptr)
declare void @csxx_fs_chmod(ptr, i32)
declare void @csxx_fs_symlink(ptr, ptr, i32)
declare ptr @csxx_fs_readlink(ptr)
declare void @csxx_fs_hardlink(ptr, ptr)
declare i64 @csxx_reg_open(i64, ptr, i32, i32)
declare i32 @csxx_reg_query_value(i64, ptr, ptr, ptr)
declare ptr @csxx_reg_query_bytes(i64, ptr)
declare void @csxx_reg_set_value(i64, ptr, i32, ptr, i64, ptr)
declare i32 @csxx_reg_delete_value(i64, ptr)
declare i32 @csxx_reg_delete_tree(i64, ptr)
declare ptr @csxx_reg_enum_names(i64, i32)
declare void @csxx_reg_close(i64)
declare i64 @csxx_natlib_load(ptr, i32)
declare i64 @csxx_natlib_export(i64, ptr, i32)
declare void @csxx_natlib_free(i64)
declare i64 @csxx_marshal_alloc(i64)
declare void @csxx_marshal_free(i64)
declare i64 @csxx_marshal_str_to_utf8(ptr)
declare ptr @csxx_marshal_utf8_to_str(i64, i32)
declare i64 @csxx_marshal_read(i64, i32, i32)
declare void @csxx_marshal_write(i64, i32, i32, i64)
declare void @csxx_marshal_copy_to_ptr(ptr, i32, i64, i32)
declare void @csxx_marshal_copy_from_ptr(i64, ptr, i32, i32)
declare i32 @csxx_buffer_byte_length(ptr, i32)
declare void @csxx_buffer_block_copy(ptr, i64, ptr, i64, i32, i32)
declare i64 @csxx_marshal_str_to_utf16(ptr, i32)
declare ptr @csxx_marshal_utf16_to_str(i64, i32, i32)
declare void @csxx_free_cotaskmem(i64)
declare void @csxx_free_bstr(i64)
declare ptr @csxx_com_adopt(ptr)
declare void @csxx_com_register_factory(i64, i64, i64)
declare ptr @csxx_com_create(ptr, ptr, ptr)
declare ptr @csxx_com_require_punk(ptr, ptr)
declare ptr @csxx_com_arg_punk(ptr, ptr)
declare ptr @csxx_com_qi(ptr, ptr, ptr)
declare i32 @csxx_com_release_slot(ptr, i32)
declare i64 @csxx_com_get_iunknown(ptr, ptr)
declare ptr @csxx_com_wrap_iunknown(i64, ptr, ptr)
declare i32 @csxx_com_raw_addref(i64)
declare i32 @csxx_com_raw_release(i64)
declare i64 @csxx_com_raw_qi(i64, ptr, ptr)
declare ptr @csxx_native_mem_alloc(i64, i64, i32)
declare ptr @csxx_native_mem_aligned_alloc(i64, i64)
declare void @csxx_native_mem_free(ptr) nounwind
declare void @csxx_native_mem_aligned_free(ptr) nounwind
declare void @csxx_native_mem_clear(ptr, i64)
declare void @csxx_native_mem_fill(ptr, i64, i8)
declare void @csxx_native_mem_copy(ptr, ptr, i64)
declare void @csxx_native_mem_set_allocator(ptr, ptr) nounwind
declare i64 @csxx_native_buf_alloc(i32, i32, i32, ptr)
declare i32 @csxx_native_buf_is_disposed(i64, i64) nounwind
declare i32 @csxx_native_buf_length(i64, i64)
declare ptr @csxx_native_buf_slot(i64, i64, i32)
declare ptr @csxx_native_buf_ptr(i64, i64)
declare void @csxx_native_buf_clear(i64, i64)
declare ptr @csxx_native_buf_view(i64, i64, i32, i32, ptr)
declare i64 @csxx_native_buf_move(i64, i64)
declare void @csxx_native_buf_dispose(i64, i64) nounwind
declare i64 @csxx_native_arena_create(i32, ptr)
declare i32 @csxx_native_arena_is_disposed(i64, i64) nounwind
declare i64 @csxx_native_arena_bytes_used(i64, i64)
declare i64 @csxx_native_arena_capacity_bytes(i64, i64)
declare ptr @csxx_native_arena_alloc_span(i64, i64, i32, i64, i32, ptr)
declare ptr @csxx_native_arena_alloc_aligned(i64, i64, i32, i32, i32)
declare void @csxx_native_arena_reset(i64, i64)
declare i64 @csxx_native_arena_move(i64, i64)
declare void @csxx_native_arena_dispose(i64, i64) nounwind
declare i32 @csxx_parse_bool(ptr)
declare i32 @csxx_try_parse_bool(ptr, ptr)
declare i32 @csxx_parse_char(ptr)
declare i32 @csxx_try_parse_char(ptr, ptr)
declare i32 @csxx_try_parse_double(ptr, i32, ptr)
declare void @csxx_decimal_op(i32, i64, i64, i64, i64, ptr)
declare i32 @csxx_decimal_cmp(i64, i64, i64, i64) nounwind willreturn
declare ptr @csxx_decimal_format(i64, i64, ptr)
declare i32 @csxx_decimal_parse(ptr, i32, ptr)
declare void @csxx_decimal_from_i64(i64, i32, ptr) nounwind willreturn
declare i64 @csxx_decimal_to_i64(i64, i64, i32, i32)
declare void @csxx_decimal_from_f64(double, i32, ptr)
declare double @csxx_decimal_to_f64(i64, i64) nounwind willreturn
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
declare i64 @csxx_task_take_native(ptr)
declare i64 @csxx_worker_transfer(i64, i32, i32)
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
declare ptr @csxx_listen_v2(i32, i32, i32, i32, i32, i32, i64, i32, i32, ptr, ptr, ptr, i64)
declare i32 @csxx_listener_signal(i32)
declare void @csxx_listener_drain(ptr)
declare i32 @csxx_listener_buffered(ptr)
declare i32 @csxx_listener_port(ptr)
declare i32 @csxx_listener_tls(ptr, ptr, ptr)
declare void @csxx_listener_stop(ptr)
declare ptr @csxx_listener_accept(ptr, i32, ptr)
declare ptr @csxx_listener_reply(ptr, ptr, i32, ptr, ptr, i32)
declare ptr @csxx_listener_reply_v2(ptr, ptr, i32, ptr, ptr, ptr, i32)
declare ptr @csxx_listener_take_raw_body(ptr)
declare ptr @csxx_listener_take_headers(ptr)
declare ptr @csxx_listener_stream_chunk(ptr, ptr, ptr, i32)
declare void @csxx_listener_close_conn(ptr, ptr)
declare i32 @csxx_listener_is_open(ptr, ptr)
declare ptr @csxx_listener_ws_key(ptr)
declare ptr @csxx_listener_ws_recv(ptr, ptr)
declare ptr @csxx_task_start_accept(ptr, i32, ptr, i64, i32)
declare ptr @csxx_listener_take(ptr, ptr)
declare i32 @csxx_listener_bearer(ptr, ptr)
declare i64 @csxx_jwt_verify(ptr, ptr, ptr)
declare i32 @csxx_jwt_text(ptr, i32)
declare i64 @csxx_rate_clock()
declare i64 @csxx_timestamp()
declare ptr @csxx_listener_reply_async(ptr, ptr, i32, ptr, ptr, i32, ptr, i64, i64)
declare ptr @csxx_listener_reply_v2_async(ptr, ptr, i32, ptr, ptr, ptr, i32, ptr, i64, i64)
declare ptr @csxx_listener_stream_chunk_async(ptr, ptr, ptr, i32, ptr, i64, i64)
declare ptr @csxx_listener_stream_start_async(ptr, ptr, ptr, ptr, i64, i64)
declare ptr @csxx_listener_send_file_async(ptr, ptr, ptr, ptr, i64, ptr, i64, i64)
declare ptr @csxx_listener_ws_recv_async(ptr, ptr, ptr, i64, i64, i64)
declare ptr @csxx_task_completed()
declare ptr @csxx_task_faulted(ptr)
declare ptr @csxx_encode_utf8(ptr)
declare ptr @csxx_http_receive(ptr)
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
declare ptr @csxx_trim_ex(ptr, i32, i32, i32)
declare ptr @csxx_trim_chars(ptr, i32, ptr)
declare i32 @csxx_is_null_or_ws(ptr) nounwind readonly
declare ptr @csxx_string_case(ptr, i32)
declare ptr @csxx_string_pad(ptr, i32, i32, i32)
declare ptr @csxx_string_repeat_char(i32, i32)
declare ptr @csxx_chars_slice_string(ptr, i32, i32, i32)
declare i32 @csxx_string_search_ex(ptr, ptr, i32, i32, i32, i32)
declare ptr @csxx_string_edit(ptr, i32, i32, ptr, i32)
declare ptr @csxx_split(ptr, ptr)
declare ptr @csxx_split_ex(ptr, ptr, i32, i32)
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
declare ptr @csxx_path_full(ptr)
declare ptr @csxx_path_temp()
declare ptr @csxx_path_temp_file()
declare i32 @csxx_dir_exists(ptr)
declare ptr @csxx_dir_create(ptr)
declare void @csxx_dir_delete(ptr, i32)
declare ptr @csxx_dir_list(ptr, i32)
declare void @csxx_file_delete(ptr)
declare void @csxx_fs_move(ptr, ptr, i32)
declare void @csxx_file_copy(ptr, ptr, i32)
declare ptr @csxx_read_lines(ptr)
declare void @csxx_write_lines(ptr, ptr, i32)
declare ptr @csxx_object(i64, ptr, i64)
declare ptr @csxx_matrix(i32,i32,i64,ptr)
declare ptr @csxx_at2(ptr,i32,i32,i64)
declare ptr @csxx_rectangular(i32,ptr,i64,ptr)
declare ptr @csxx_at_rank(ptr,i32,ptr,i64)
declare ptr @csxx_erase_array(ptr,i32)
declare ptr @csxx_try_array(ptr,i32,i32)
declare i64 @csxx_object_tag(ptr)
declare ptr @csxx_flat_array_view(ptr, i32, i64)
declare ptr @csxx_rectangular_copy(ptr,ptr,i64,ptr,i32)
declare i32 @csxx_rank(ptr)
declare i32 @csxx_dimension(ptr,i32)
declare ptr @csxx_array(i32, i64, ptr)
declare ptr @csxx_at(ptr, i32, i64)
declare ptr @csxx_index_data(ptr, i64, ptr nocapture writeonly)
declare ptr @csxx_span_data(ptr)
declare ptr @csxx_span_words(ptr, i32)
declare ptr @csxx_span_elements(ptr, i64)
declare void @csxx_span_move(ptr, ptr, ptr, ptr, i32)
declare void @csxx_span_fill(ptr, ptr, i32, i32)
declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1 immarg)
declare void @llvm.memset.p0.i64(ptr, i8, i64, i1 immarg)
declare i32 @csxx_length(ptr)
declare ptr @csxx_args(i32, ptr)
declare void @csxx_fail(ptr) noreturn
declare { i8, i1 } @llvm.sadd.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.ssub.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.smul.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.uadd.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.usub.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.umul.with.overflow.i8(i8, i8)
declare { i16, i1 } @llvm.sadd.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.ssub.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.smul.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.uadd.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.usub.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.umul.with.overflow.i16(i16, i16)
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
declare double @llvm.floor.f64(double)
declare double @llvm.ceil.f64(double)
declare double @llvm.copysign.f64(double, double)
declare double @llvm.fma.f64(double, double, double)
declare double @sin(double) nounwind
declare double @cos(double) nounwind
declare double @tan(double) nounwind
declare double @asin(double) nounwind
declare double @acos(double) nounwind
declare double @atan(double) nounwind
declare double @atan2(double, double) nounwind
declare double @sinh(double) nounwind
declare double @cosh(double) nounwind
declare double @tanh(double) nounwind
declare double @asinh(double) nounwind
declare double @acosh(double) nounwind
declare double @atanh(double) nounwind
declare double @exp(double) nounwind
declare double @log(double) nounwind
declare double @log2(double) nounwind
declare double @log10(double) nounwind
declare double @pow(double, double) nounwind
declare double @cbrt(double) nounwind
declare double @remainder(double, double) nounwind
declare double @csxx_round_f64(double, i32, i32)
declare void @csxx_decimal_round(i64, i64, i32, i32, ptr)
declare i32 @llvm.ctlz.i32(i32, i1 immarg) nounwind willreturn
declare i64 @llvm.ctlz.i64(i64, i1 immarg) nounwind willreturn
declare i32 @llvm.cttz.i32(i32, i1 immarg) nounwind willreturn
declare i64 @llvm.cttz.i64(i64, i1 immarg) nounwind willreturn
declare i32 @llvm.ctpop.i32(i32) nounwind willreturn
declare i64 @llvm.ctpop.i64(i64) nounwind willreturn
"#;

pub(super) const FREESTANDING_DECLARATIONS: &str = r#"
%csxx.object = type { ptr, ptr, i64, i16, i16, i32 }
%csxx.text = type { %csxx.object, i32, i32, [0 x i8] }
%csxx.span = type { ptr, i32, i32, i64 }
declare void @csxx_fail(ptr) noreturn
declare void @csxx_env_exit(i32) noreturn
declare i64 @csxx_env_info(i32)
declare void @csxx_print(ptr, i32, i32)
declare void @csxx_print_i64(i64, i32, i32)
declare void @csxx_print_u64(i64, i32, i32)
declare void @csxx_print_f64(double, i32, i32, i32)
declare void @csxx_print_char(i32, i32, i32)
declare void @csxx_print_decimal(i64, i64, i32, i32)
declare i32 @csxx_equal(ptr, ptr)
declare i32 @csxx_strlen(ptr)
declare i32 @csxx_string_char(ptr, i32)
declare i32 @csxx_char_op(i32, i32) nounwind willreturn
declare i64 @csxx_timestamp()
declare i64 @csxx_utc_now_ticks()
declare i32 @csxx_local_offset_minutes(i64)
declare void @csxx_decimal_op(i32, i64, i64, i64, i64, ptr)
declare i32 @csxx_decimal_cmp(i64, i64, i64, i64) nounwind willreturn
declare void @csxx_decimal_from_i64(i64, i32, ptr) nounwind willreturn
declare i64 @csxx_decimal_to_i64(i64, i64, i32, i32)
declare void @csxx_decimal_from_f64(double, i32, ptr)
declare double @csxx_decimal_to_f64(i64, i64) nounwind willreturn
declare i32 @csxx_byte_range(ptr nocapture readonly, ptr nocapture readonly, i32, i32, i32) readonly nounwind willreturn
declare i32 @csxx_xxh32(ptr nocapture readonly, ptr nocapture readonly, i32, i32) readonly nounwind willreturn
declare i32 @csxx_byte_index(ptr nocapture readonly, ptr nocapture readonly, i32, i32) readonly nounwind willreturn
declare i32 @csxx_byte_equal(ptr nocapture readonly, ptr nocapture readonly, i32, ptr nocapture readonly, ptr nocapture readonly, i32) readonly nounwind willreturn
declare i64 @csxx_parse_utf8(ptr, ptr, i32, i32)
declare i32 @csxx_try_utf8(ptr, ptr, i32, i32, ptr, ptr)
declare ptr @csxx_ffi_enter(ptr) nounwind
declare void @csxx_ffi_leave(ptr) nounwind
declare ptr @csxx_ffi_current() nounwind
declare ptr @csxx_ffi_resolve(ptr, ptr, ptr)
declare void @csxx_capture_last_error() nounwind
declare i32 @csxx_get_last_error() nounwind
declare void @csxx_set_last_error(i32) nounwind
declare i32 @csxx_get_system_error() nounwind
declare void @csxx_set_system_error(i32) nounwind
declare i64 @csxx_marshal_alloc(i64)
declare void @csxx_marshal_free(i64)
declare i64 @csxx_marshal_str_to_utf8(ptr)
declare i64 @csxx_marshal_read(i64, i32, i32)
declare void @csxx_marshal_write(i64, i32, i32, i64)
declare i64 @csxx_marshal_str_to_utf16(ptr, i32)
declare ptr @csxx_marshal_utf16_to_str(i64, i32, i32)
declare void @csxx_free_cotaskmem(i64)
declare void @csxx_free_bstr(i64)
declare ptr @csxx_com_adopt(ptr)
declare void @csxx_com_register_factory(i64, i64, i64)
declare ptr @csxx_com_create(ptr, ptr, ptr)
declare ptr @csxx_com_require_punk(ptr, ptr)
declare ptr @csxx_com_arg_punk(ptr, ptr)
declare ptr @csxx_com_qi(ptr, ptr, ptr)
declare i32 @csxx_com_release_slot(ptr, i32)
declare i64 @csxx_com_get_iunknown(ptr, ptr)
declare ptr @csxx_com_wrap_iunknown(i64, ptr, ptr)
declare i32 @csxx_com_raw_addref(i64)
declare i32 @csxx_com_raw_release(i64)
declare i64 @csxx_com_raw_qi(i64, ptr, ptr)
declare ptr @csxx_native_mem_alloc(i64, i64, i32)
declare ptr @csxx_native_mem_aligned_alloc(i64, i64)
declare void @csxx_native_mem_free(ptr) nounwind
declare void @csxx_native_mem_aligned_free(ptr) nounwind
declare void @csxx_native_mem_clear(ptr, i64)
declare void @csxx_native_mem_fill(ptr, i64, i8)
declare void @csxx_native_mem_copy(ptr, ptr, i64)
declare void @csxx_native_mem_set_allocator(ptr, ptr) nounwind
declare i64 @csxx_native_buf_alloc(i32, i32, i32, ptr)
declare i32 @csxx_native_buf_is_disposed(i64, i64) nounwind
declare i32 @csxx_native_buf_length(i64, i64)
declare ptr @csxx_native_buf_slot(i64, i64, i32)
declare ptr @csxx_native_buf_ptr(i64, i64)
declare void @csxx_native_buf_clear(i64, i64)
declare ptr @csxx_native_buf_view(i64, i64, i32, i32, ptr)
declare i64 @csxx_native_buf_move(i64, i64)
declare void @csxx_native_buf_dispose(i64, i64) nounwind
declare i64 @csxx_native_arena_create(i32, ptr)
declare i32 @csxx_native_arena_is_disposed(i64, i64) nounwind
declare i64 @csxx_native_arena_bytes_used(i64, i64)
declare i64 @csxx_native_arena_capacity_bytes(i64, i64)
declare ptr @csxx_native_arena_alloc_span(i64, i64, i32, i64, i32, ptr)
declare ptr @csxx_native_arena_alloc_aligned(i64, i64, i32, i32, i32)
declare void @csxx_native_arena_reset(i64, i64)
declare i64 @csxx_native_arena_move(i64, i64)
declare void @csxx_native_arena_dispose(i64, i64) nounwind
declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1 immarg)
declare void @llvm.memset.p0.i64(ptr, i8, i64, i1 immarg)
declare { i8, i1 } @llvm.sadd.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.ssub.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.smul.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.uadd.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.usub.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.umul.with.overflow.i8(i8, i8)
declare { i16, i1 } @llvm.sadd.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.ssub.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.smul.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.uadd.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.usub.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.umul.with.overflow.i16(i16, i16)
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
declare double @llvm.floor.f64(double)
declare double @llvm.ceil.f64(double)
declare double @llvm.copysign.f64(double, double)
declare double @llvm.fma.f64(double, double, double)
declare double @sin(double) nounwind
declare double @cos(double) nounwind
declare double @tan(double) nounwind
declare double @asin(double) nounwind
declare double @acos(double) nounwind
declare double @atan(double) nounwind
declare double @atan2(double, double) nounwind
declare double @sinh(double) nounwind
declare double @cosh(double) nounwind
declare double @tanh(double) nounwind
declare double @asinh(double) nounwind
declare double @acosh(double) nounwind
declare double @atanh(double) nounwind
declare double @exp(double) nounwind
declare double @log(double) nounwind
declare double @log2(double) nounwind
declare double @log10(double) nounwind
declare double @pow(double, double) nounwind
declare double @cbrt(double) nounwind
declare double @remainder(double, double) nounwind
declare double @csxx_round_f64(double, i32, i32)
declare void @csxx_decimal_round(i64, i64, i32, i32, ptr)
declare i32 @llvm.ctlz.i32(i32, i1 immarg) nounwind willreturn
declare i64 @llvm.ctlz.i64(i64, i1 immarg) nounwind willreturn
declare i32 @llvm.cttz.i32(i32, i1 immarg) nounwind willreturn
declare i64 @llvm.cttz.i64(i64, i1 immarg) nounwind willreturn
declare i32 @llvm.ctpop.i32(i32) nounwind willreturn
declare i64 @llvm.ctpop.i64(i64) nounwind willreturn
"#;

pub(super) const KERNEL_DECLARATIONS: &str = r#"
%csxx.object = type { ptr, ptr, i64, i16, i16, i32 }
%csxx.text = type { %csxx.object, i32, i32, [0 x i8] }
%csxx.span = type { ptr, i32, i32, i64 }
declare void @csxx_fail(ptr) noreturn
declare void @csxx_kernel_halt() noreturn nounwind
declare i32 @csxx_equal(ptr, ptr)
declare i32 @csxx_strlen(ptr)
declare i32 @csxx_string_char(ptr, i32)
declare i32 @csxx_char_op(i32, i32) nounwind willreturn
declare i32 @csxx_byte_range(ptr nocapture readonly, ptr nocapture readonly, i32, i32, i32) readonly nounwind willreturn
declare i32 @csxx_xxh32(ptr nocapture readonly, ptr nocapture readonly, i32, i32) readonly nounwind willreturn
declare i32 @csxx_byte_index(ptr nocapture readonly, ptr nocapture readonly, i32, i32) readonly nounwind willreturn
declare i32 @csxx_byte_equal(ptr nocapture readonly, ptr nocapture readonly, i32, ptr nocapture readonly, ptr nocapture readonly, i32) readonly nounwind willreturn
declare i64 @csxx_parse_utf8(ptr, ptr, i32, i32)
declare i32 @csxx_try_utf8(ptr, ptr, i32, i32, ptr, ptr)
declare ptr @csxx_ffi_enter(ptr) nounwind
declare void @csxx_ffi_leave(ptr) nounwind
declare ptr @csxx_ffi_current() nounwind
declare i64 @csxx_marshal_read(i64, i32, i32)
declare void @csxx_marshal_write(i64, i32, i32, i64)
declare ptr @csxx_native_mem_alloc(i64, i64, i32)
declare ptr @csxx_native_mem_aligned_alloc(i64, i64)
declare void @csxx_native_mem_free(ptr) nounwind
declare void @csxx_native_mem_aligned_free(ptr) nounwind
declare void @csxx_native_mem_clear(ptr, i64)
declare void @csxx_native_mem_fill(ptr, i64, i8)
declare void @csxx_native_mem_copy(ptr, ptr, i64)
declare void @csxx_native_mem_set_allocator(ptr, ptr) nounwind
declare i64 @csxx_native_buf_alloc(i32, i32, i32, ptr)
declare i32 @csxx_native_buf_is_disposed(i64, i64) nounwind
declare i32 @csxx_native_buf_length(i64, i64)
declare ptr @csxx_native_buf_slot(i64, i64, i32)
declare ptr @csxx_native_buf_ptr(i64, i64)
declare void @csxx_native_buf_clear(i64, i64)
declare ptr @csxx_native_buf_view(i64, i64, i32, i32, ptr)
declare i64 @csxx_native_buf_move(i64, i64)
declare void @csxx_native_buf_dispose(i64, i64) nounwind
declare i64 @csxx_native_arena_create(i32, ptr)
declare i32 @csxx_native_arena_is_disposed(i64, i64) nounwind
declare i64 @csxx_native_arena_bytes_used(i64, i64)
declare i64 @csxx_native_arena_capacity_bytes(i64, i64)
declare ptr @csxx_native_arena_alloc_span(i64, i64, i32, i64, i32, ptr)
declare ptr @csxx_native_arena_alloc_aligned(i64, i64, i32, i32, i32)
declare void @csxx_native_arena_reset(i64, i64)
declare i64 @csxx_native_arena_move(i64, i64)
declare void @csxx_native_arena_dispose(i64, i64) nounwind
declare void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1 immarg)
declare void @llvm.memset.p0.i64(ptr, i8, i64, i1 immarg)
declare { i8, i1 } @llvm.sadd.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.ssub.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.smul.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.uadd.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.usub.with.overflow.i8(i8, i8)
declare { i8, i1 } @llvm.umul.with.overflow.i8(i8, i8)
declare { i16, i1 } @llvm.sadd.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.ssub.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.smul.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.uadd.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.usub.with.overflow.i16(i16, i16)
declare { i16, i1 } @llvm.umul.with.overflow.i16(i16, i16)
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
declare double @llvm.floor.f64(double)
declare double @llvm.ceil.f64(double)
declare double @llvm.copysign.f64(double, double)
declare double @llvm.fma.f64(double, double, double)
declare i32 @llvm.ctlz.i32(i32, i1 immarg) nounwind willreturn
declare i64 @llvm.ctlz.i64(i64, i1 immarg) nounwind willreturn
declare i32 @llvm.cttz.i32(i32, i1 immarg) nounwind willreturn
declare i64 @llvm.cttz.i64(i64, i1 immarg) nounwind willreturn
declare i32 @llvm.ctpop.i32(i32) nounwind willreturn
declare i64 @llvm.ctpop.i64(i64) nounwind willreturn
"#;

// Retain the original C ABI for byte, int and long. A negative code
// selects the unsigned range at that width for parsing and formatting.
pub(super) fn integer_code(kind: &Type) -> i32 {
    match kind {
        Type::Byte => 8,
        Type::SByte => 108,
        Type::Short => 16,
        Type::UShort | Type::Half | Type::BFloat16 => -16,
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

    // Match the runtime's round-trip precision tags. Widen the numeric
    // value, not the unsigned storage representation used for the ABI.
    fn display_float(&mut self, t: &Type, v: String) -> (String, i32) {
        let kind = match t {
            Type::Double => return (v, 0),
            Type::Float => 1,
            Type::Half => 2,
            Type::BFloat16 => 3,
            _ => unreachable!("non-floating display"),
        };
        let f32 = self.numeric_cast(t, &Type::Float, v, false);
        (
            self.value(format_args!("fpext float {f32} to double")),
            kind,
        )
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
            Type::Char => {
                let wide = self.value(format_args!("zext i16 {v} to i32"));
                let s = self.value(format_args!("call ptr @csxx_from_char(i32 {wide})"));
                self.checked_pointer(&s);
                s
            }
            Type::SByte
            | Type::Byte
            | Type::Short
            | Type::UShort
            | Type::Int
            | Type::Long
            | Type::UInt => {
                let value = self.numeric_cast(t, &Type::Long, v, false);
                self.value(format_args!("call ptr @csxx_from_i64(i64 {value})"))
            }
            Type::ULong => self.integer_text(t, v, "null"),
            Type::Decimal => {
                let (lo, hi) = self.decimal_parts(&v);
                let s = self.value(format_args!(
                    "call ptr @csxx_decimal_format(i64 {lo}, i64 {hi}, ptr null)"
                ));
                self.checked_pointer(&s);
                s
            }
            Type::Double | Type::Float | Type::Half | Type::BFloat16 => {
                let (value, kind) = self.display_float(t, v);
                self.value(format_args!(
                    "call ptr @csxx_from_double(double {value}, i32 {kind})"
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

    fn array_element_tag(&mut self, element: &Type) -> u32 {
        // Match the signed / unsigned CLI vector pairs admitted by array_pattern.
        // Bool, Char, enums and user structs retain distinct nominal identities.
        let key = match element {
            Type::SByte => Type::Byte,
            Type::UShort => Type::Short,
            Type::UInt => Type::Int,
            Type::ULong => Type::Long,
            _ => element.clone(),
        };
        let next = u32::try_from(self.array_tags.len() + 1).expect("too many array element types");
        // CLI casts compare the low 31 bits. Interop also needs the
        // original declared signedness to infer a buffer's numeric dtype.
        let sign = if &key == element { 0 } else { 1 << 31 };
        *self.array_tags.entry(key).or_insert(next) | sign
    }

    pub(super) fn builtin(&mut self, op: Builtin, result: &Type, args: &[Expr]) -> String {
        use Builtin::*;
        match op {
            VolatileRead => return self.emit_volatile_read(result, args),
            VolatileWrite => return self.emit_volatile_write(args),
            Simd(simd_op) => return self.emit_simd(simd_op, result, args),
            InlineArraySpan { count } => {
                let data_ptr = if matches!(args[0].kind, ExprKind::Borrow(_)) {
                    self.expr(&args[0])
                } else {
                    let val = self.expr(&args[0]);
                    let ir_t = ty(&args[0].ty);
                    let align = if let Type::Struct(name) = &args[0].ty
                        && let Some(info) = self.custom_layouts.get(name)
                    {
                        info.align
                    } else {
                        16
                    };
                    let slot = self.entry_alloca(&ir_t, align);
                    self.line(format_args!(
                        "store {ir_t} {val}, ptr {slot}, align {align}"
                    ));
                    slot
                };
                let count_str = count.to_string();
                return self.byte_view("null", &count_str, &data_ptr);
            }
            InlineArrayIndex { count } => {
                let ptr = self.expr(&args[0]);
                let ix = self.expr(&args[1]);
                let bad = self.value(format_args!("icmp uge i32 {ix}, {count}"));
                self.fault_if(
                    &bad,
                    "System.IndexOutOfRangeException",
                    "inline array index out of bounds",
                );
                let elem_ir = ty(result);
                let addr = self.value(format_args!("getelementptr {elem_ir}, ptr {ptr}, i32 {ix}"));
                return self.value(format_args!("load {elem_ir}, ptr {addr}"));
            }
            _ => {}
        }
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
                let text = if *t == Type::Decimal {
                    let (lo, hi) = self.decimal_parts(&values[0]);
                    self.value(format_args!(
                        "call ptr @csxx_decimal_format(i64 {lo}, i64 {hi}, ptr {})",
                        values[1]
                    ))
                } else if t.floating() || t.reduced_float() {
                    let (n, kind) = self.display_float(t, values[0].clone());
                    self.value(format_args!(
                        "call ptr @csxx_format_double(double {n}, i32 {kind}, ptr {})",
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
            FlatArrayView => {
                let Type::Array(element) = result else { unreachable!() };
                let tag = self.array_element_tag(element);
                let stride = super::stride(element);
                self.value(format_args!(
                    "call ptr @csxx_flat_array_view(ptr {}, i32 {tag}, i64 {stride})", values[0]))
            }
            RectangularCopy => {
                let Type::Array(element)=&args[0].ty else {unreachable!()};
                let tag=self.array_element_tag(element);
                let layout=self.reference_layout(element);
                let stride=super::stride(element);
                let array=self.value(format_args!(
                    "call ptr @csxx_rectangular_copy(ptr {}, ptr {}, i64 {stride}, ptr {layout}, i32 {tag})",
                    values[0],values[1]));
                self.checked_pointer(&array);
                array
            }
            BoxValue => self.box_value(&args[0].ty, &values[0]),
            UnboxValue => self.unbox_value(result, &values[0]),
            ObjectIs => self.object_is(&args[1].ty, &values[0]),
            EraseArray | TryArrayCast => {
                let concrete=if matches!(op,EraseArray) { &args[0].ty } else { result };
                let (element,rank)=match concrete {
                    Type::Array(t)=>(t,1),
                    Type::Matrix(t,n)=>(t,*n),
                    _=>unreachable!(),
                };
                let tag=self.array_element_tag(element);
                if matches!(op,EraseArray) {
                    self.value(format_args!("call ptr @csxx_erase_array(ptr {}, i32 {tag})",values[0]))
                } else {
                    self.value(format_args!("call ptr @csxx_try_array(ptr {}, i32 {tag}, i32 {rank})",values[0]))
                }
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
            Spawn { id, instance } => {
                if instance && args.first().is_some_and(|a| a.ty.reference()) {
                    self.check_receiver(&values[0]);
                }
                self.workers.insert(id);
                let params = args
                    .iter()
                    .zip(values)
                    .map(|(arg, value)| format!("{} {value}", ty(&arg.ty)))
                    .collect::<Vec<_>>()
                    .join(", ");
                let task = self.value(format_args!("call ptr @csxx.spawn.{id}({params})"));
                if args.iter().any(|a| a.ty.native_buffer() || a.ty.native_arena()) {
                    self.check_exception();
                }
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
                let wait = if result.native_arena() || result.native_buffer() {
                    "csxx_task_take_native"
                } else {
                    "csxx_task_wait"
                };
                let bits = self.value(format_args!("call i64 @{wait}(ptr {})", values[0]));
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
                let (bits, kind, token_index) = if op == crate::hir::ChannelOp::Write {
                    (
                        self.pack(&args[1].ty, values[1].clone()),
                        payload_kind(&args[1].ty),
                        2,
                    )
                } else {
                    (
                        "0".to_owned(),
                        match result {
                            Type::Task(t) => payload_kind(t),
                            _ => 0,
                        },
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
                    "call ptr @csxx_channel_async(ptr {}, i32 {}, i64 {bits}, i32 {kind}, ptr {token}, i64 {canceled}, i64 {closed})",
                    values[0], op as i32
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
            QueueQuery(crate::hir::QueueProperty::Unsupported) => {
                self.check_receiver(&values[0]);
                "false".to_owned()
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
                let text = payload_kind(&args[1].ty);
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
            ThrowValue => {
                self.throw_operand(&values[0]);
                let dead = self.label("throw.dead");
                self.start(dead);
                if *result == Type::Void {
                    String::new()
                } else {
                    "zeroinitializer".to_owned()
                }
            }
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
                let nl = i32::from(newline);
                let err = i32::from(stderr);
                if self.freestanding {
                    let Some(arg) = args.first() else {
                        self.line(format_args!("call void @csxx_print(ptr null, i32 {nl}, i32 {err})"));
                        return String::new();
                    };
                    let v = values[0].clone();
                    match &arg.ty {
                        Type::Null | Type::String => {
                            self.line(format_args!(
                                "call void @csxx_print(ptr {v}, i32 {nl}, i32 {err})"
                            ));
                        }
                        Type::Bool => {
                            let yes = self.literal("True");
                            let no = self.literal("False");
                            let s = self.value(format_args!("select i1 {v}, ptr {yes}, ptr {no}"));
                            self.line(format_args!(
                                "call void @csxx_print(ptr {s}, i32 {nl}, i32 {err})"
                            ));
                        }
                        Type::Char => {
                            let wide = self.value(format_args!("zext i16 {v} to i32"));
                            self.line(format_args!(
                                "call void @csxx_print_char(i32 {wide}, i32 {nl}, i32 {err})"
                            ));
                        }
                        Type::Byte | Type::UShort | Type::UInt | Type::ULong => {
                            let wide = self.numeric_cast(&arg.ty, &Type::ULong, v, false);
                            self.line(format_args!(
                                "call void @csxx_print_u64(i64 {wide}, i32 {nl}, i32 {err})"
                            ));
                        }
                        Type::SByte | Type::Short | Type::Int | Type::Long => {
                            let wide = self.numeric_cast(&arg.ty, &Type::Long, v, false);
                            self.line(format_args!(
                                "call void @csxx_print_i64(i64 {wide}, i32 {nl}, i32 {err})"
                            ));
                        }
                        Type::Float | Type::Double | Type::Half | Type::BFloat16 => {
                            let (wide, kind) = self.display_float(&arg.ty, v);
                            self.line(format_args!(
                                "call void @csxx_print_f64(double {wide}, i32 {}, i32 {nl}, i32 {err})",
                                i32::from(kind != 0)
                            ));
                        }
                        Type::Decimal => {
                            let (lo, hi) = self.decimal_parts(&v);
                            self.line(format_args!(
                                "call void @csxx_print_decimal(i64 {lo}, i64 {hi}, i32 {nl}, i32 {err})"
                            ));
                        }
                        Type::Enum(def) => {
                            let underlying = def.underlying();
                            let scalar = ty(&underlying);
                            let done_lbl = self.label("enum.printed");
                            let other_lbl = self.label("enum.num");
                            let mut members = def.members.iter().collect::<Vec<_>>();
                            members.sort_by_key(|(_, val)| std::cmp::Reverse(*val as u64));
                            members.dedup_by_key(|(_, val)| *val);
                            let mut cases = String::new();
                            let mut blocks = Vec::new();
                            for (name, n) in members {
                                let lbl = self.label("enum.case");
                                let lit = self.literal(name);
                                cases.push_str(&format!(" {scalar} {n}, label %{lbl}"));
                                blocks.push((lbl, lit));
                            }
                            self.end(format_args!(
                                "switch {scalar} {v}, label %{other_lbl} [{cases} ]"
                            ));
                            for (lbl, lit) in blocks {
                                self.start(lbl);
                                self.line(format_args!(
                                    "call void @csxx_print(ptr {lit}, i32 {nl}, i32 {err})"
                                ));
                                self.jump(done_lbl);
                            }
                            self.start(other_lbl);
                            if underlying.unsigned() {
                                let wide = self.numeric_cast(&underlying, &Type::ULong, v, false);
                                self.line(format_args!(
                                    "call void @csxx_print_u64(i64 {wide}, i32 {nl}, i32 {err})"
                                ));
                            } else {
                                let wide = self.numeric_cast(&underlying, &Type::Long, v, false);
                                self.line(format_args!(
                                    "call void @csxx_print_i64(i64 {wide}, i32 {nl}, i32 {err})"
                                ));
                            }
                            self.jump(done_lbl);
                            self.start(done_lbl);
                        }
                        _ => unreachable!("non-printable freestanding type"),
                    }
                    return String::new();
                }
                let text = if let Some(arg) = args.first() {
                    self.stringify(&arg.ty, values[0].clone())
                } else {
                    "null".to_owned()
                };
                self.line(format_args!(
                    "call void @csxx_print(ptr {text}, i32 {nl}, i32 {err})"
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
            BufferByteLength => self.value(format_args!(
                "call i32 @csxx_buffer_byte_length(ptr {}, i32 {})", values[0], values[1]
            )),
            StreamWrite | StreamFlush | StreamSync | StreamClose | CopyBytes | WriteBytes | BufferBlockCopy => {
                let function = match op {
                    StreamWrite => "csxx_stream_write",
                    StreamFlush => "csxx_stream_flush",
                    StreamSync => "csxx_stream_sync",
                    StreamClose => "csxx_stream_close",
                    CopyBytes => "csxx_copy_bytes",
                    BufferBlockCopy => "csxx_buffer_block_copy",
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
            PointerSize => {
                let wide = super::stride(&Type::Pointer(Box::new(Type::Void)));
                self.value(format_args!("trunc i64 {wide} to i32"))
            }
            PtrCast => self.ptr_cast(&args[0].ty, result, values[0].clone()),
            SizeOf => {
                let wide = super::stride(&args[0].ty);
                self.value(format_args!("trunc i64 {wide} to i32"))
            }
            StructureToPtr => {
                let zero = self.value(format_args!("icmp eq i64 {}, 0", values[1]));
                self.fault_if(
                    &zero,
                    "System.ArgumentNullException",
                    "null destination pointer in Marshal.StructureToPtr",
                );
                let dst = self.ptr_cast(
                    &Type::Long,
                    &Type::Pointer(Box::new(Type::Void)),
                    values[1].clone(),
                );
                self.line(format_args!(
                    "store {} {}, ptr {dst}, align 1",
                    ty(&args[0].ty),
                    values[0]
                ));
                String::new()
            }
            PtrToStructure => {
                let zero = self.value(format_args!("icmp eq i64 {}, 0", values[0]));
                self.fault_if(
                    &zero,
                    "System.ArgumentNullException",
                    "null source pointer in Marshal.PtrToStructure",
                );
                let src = self.ptr_cast(
                    &Type::Long,
                    &Type::Pointer(Box::new(Type::Void)),
                    values[0].clone(),
                );
                self.value(format_args!("load {t}, ptr {src}, align 1"))
            }
            IsLocalDelegatePointer => {
                let ptr = self.ptr_cast(&args[0].ty,&Type::Pointer(Box::new(Type::Void)),values[0].clone());
                let raw = self.value(format_args!("call i32 @csxx_ffi_local_delegate(ptr {ptr})"));
                self.value(format_args!("icmp ne i32 {raw}, 0"))
            }
            KeepAlive => {
                self.line(format_args!("call void @csxx_keep_alive(ptr {})",values[0]));
                String::new()
            }
            DelegatePtr(invoke) => self.delegate_ptr(invoke,&values[0],&t),
            CallbackPtr(cb_id) => {
                let sym = &self.ffi_exports[&cb_id].wrapper_symbol.clone();
                if matches!(result, Type::Pointer(_)) {
                    format!("@{sym}")
                } else {
                    let raw = self.ptr_cast(
                        &Type::Pointer(Box::new(Type::Void)),
                        &Type::Long,
                        format!("@{sym}"),
                    );
                    self.value(format_args!(
                        "insertvalue {t} zeroinitializer, i64 {raw}, 0"
                    ))
                }
            }
            NatLibLoad { throw_on_fail } => self.value(format_args!(
                "call i64 @csxx_natlib_load(ptr {}, i32 {})",
                values[0],
                i32::from(throw_on_fail)
            )),
            NatLibExport { throw_on_fail } => self.value(format_args!(
                "call i64 @csxx_natlib_export(i64 {}, ptr {}, i32 {})",
                values[0],
                values[1],
                i32::from(throw_on_fail)
            )),
            NatLibFree => {
                self.line(format_args!("call void @csxx_natlib_free(i64 {})", values[0]));
                String::new()
            }
            MarshalAlloc => self.value(format_args!(
                "call i64 @csxx_marshal_alloc(i64 {})",
                values[0]
            )),
            MarshalFree => {
                self.line(format_args!("call void @csxx_marshal_free(i64 {})", values[0]));
                String::new()
            }
            MarshalGetLastError => self.value("call i32 @csxx_get_last_error()"),
            MarshalSetLastError => {
                self.line(format_args!(
                    "call void @csxx_set_last_error(i32 {})",
                    values[0]
                ));
                String::new()
            }
            MarshalGetSystemError => self.value("call i32 @csxx_get_system_error()"),
            MarshalSetSystemError => {
                self.line(format_args!(
                    "call void @csxx_set_system_error(i32 {})",
                    values[0]
                ));
                String::new()
            }
            MarshalStrToUtf8 => self.value(format_args!(
                "call i64 @csxx_marshal_str_to_utf8(ptr {})",
                values[0]
            )),
            MarshalUtf8ToStr => self.value(format_args!(
                "call ptr @csxx_marshal_utf8_to_str(i64 {}, i32 {})",
                values[0], values[1]
            )),
            MarshalRead { width } => self.value(format_args!(
                "call i64 @csxx_marshal_read(i64 {}, i32 {}, i32 {})",
                values[0], values[1], i32::from(width)
            )),
            MarshalWrite { width } => {
                self.line(format_args!(
                    "call void @csxx_marshal_write(i64 {}, i32 {}, i32 {}, i64 {})",
                    values[0], values[1], i32::from(width), values[2]
                ));
                String::new()
            }
            MarshalCopyToPtr => {
                self.line(format_args!(
                    "call void @csxx_marshal_copy_to_ptr(ptr {}, i32 {}, i64 {}, i32 {})",
                    values[0], values[1], values[2], values[3]
                ));
                String::new()
            }
            MarshalCopyFromPtr => {
                self.line(format_args!(
                    "call void @csxx_marshal_copy_from_ptr(i64 {}, ptr {}, i32 {}, i32 {})",
                    values[0], values[1], values[2], values[3]
                ));
                String::new()
            }
            NativeMemAlloc => {
                let zeroed = self.value(format_args!("zext i1 {} to i32", values[2]));
                self.value(format_args!(
                    "call ptr @csxx_native_mem_alloc(i64 {}, i64 {}, i32 {zeroed})",
                    values[0], values[1]
                ))
            }
            NativeMemAlignedAlloc => self.value(format_args!(
                "call ptr @csxx_native_mem_aligned_alloc(i64 {}, i64 {})",
                values[0], values[1]
            )),
            NativeMemFree => {
                self.line(format_args!(
                    "call void @csxx_native_mem_free(ptr {})",
                    values[0]
                ));
                String::new()
            }
            NativeMemAlignedFree => {
                self.line(format_args!(
                    "call void @csxx_native_mem_aligned_free(ptr {})",
                    values[0]
                ));
                String::new()
            }
            NativeMemClear => {
                self.line(format_args!(
                    "call void @csxx_native_mem_clear(ptr {}, i64 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            NativeMemFill => {
                self.line(format_args!(
                    "call void @csxx_native_mem_fill(ptr {}, i64 {}, i8 {})",
                    values[0], values[1], values[2]
                ));
                String::new()
            }
            NativeMemCopy => {
                self.line(format_args!(
                    "call void @csxx_native_mem_copy(ptr {}, ptr {}, i64 {})",
                    values[0], values[1], values[2]
                ));
                String::new()
            }
            NativeMemSetAllocator => {
                self.line(format_args!(
                    "call void @csxx_native_mem_set_allocator(ptr {}, ptr {})",
                    values[0], values[1]
                ));
                String::new()
            }
            NativeBufAlloc => {
                let stride = args[1].ty.span_width();
                let zeroed = self.value(format_args!("zext i1 {} to i32", values[2]));
                self.value(format_args!(
                    "call i64 @csxx_native_buf_alloc(i32 {}, i32 {stride}, i32 {zeroed}, ptr {})",
                    values[0], values[3]
                ))
            }
            NativeBufIsDisposed => {
                let flag = self.value(format_args!(
                    "call i32 @csxx_native_buf_is_disposed(i64 {}, i64 {})",
                    values[0], values[1]
                ));
                self.value(format_args!("icmp ne i32 {flag}, 0"))
            }
            NativeBufLength => self.value(format_args!(
                "call i32 @csxx_native_buf_length(i64 {}, i64 {})",
                values[0], values[1]
            )),
            NativeBufClear => {
                self.line(format_args!(
                    "call void @csxx_native_buf_clear(i64 {}, i64 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            NativeBufSpan => {
                self.next += 1;
                let count_slot = format!("%nbuf.cnt.{}", self.next);
                self.stack_slots
                    .push_str(&format!("  {count_slot} = alloca i32, align 4\n"));
                let data = self.value(format_args!(
                    "call ptr @csxx_native_buf_view(i64 {}, i64 {}, i32 {}, i32 {}, ptr {count_slot})",
                    values[0], values[1], values[2], values[3]
                ));
                self.checked_pointer(&data);
                let count = self.value(format_args!("load i32, ptr {count_slot}, align 4"));
                self.byte_view("null", &count, &data)
            }
            NativeBufPtr => self.value(format_args!(
                "call ptr @csxx_native_buf_ptr(i64 {}, i64 {})",
                values[0], values[1]
            )),
            NativeBufMove => self.value(format_args!(
                "call i64 @csxx_native_buf_move(i64 {}, i64 {})",
                values[0], values[1]
            )),
            NativeBufDispose => {
                self.line(format_args!(
                    "call void @csxx_native_buf_dispose(i64 {}, i64 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            NativeArenaCreate => self.value(format_args!(
                "call i64 @csxx_native_arena_create(i32 {}, ptr {})",
                values[0], values[1]
            )),
            NativeArenaIsDisposed => {
                let flag = self.value(format_args!(
                    "call i32 @csxx_native_arena_is_disposed(i64 {}, i64 {})",
                    values[0], values[1]
                ));
                self.value(format_args!("icmp ne i32 {flag}, 0"))
            }
            NativeArenaBytesUsed => self.value(format_args!(
                "call i64 @csxx_native_arena_bytes_used(i64 {}, i64 {})",
                values[0], values[1]
            )),
            NativeArenaCapacityBytes => self.value(format_args!(
                "call i64 @csxx_native_arena_capacity_bytes(i64 {}, i64 {})",
                values[0], values[1]
            )),
            NativeArenaAllocSpan => {
                self.next += 1;
                let count_slot = format!("%narena.cnt.{}", self.next);
                self.stack_slots
                    .push_str(&format!("  {count_slot} = alloca i32, align 4\n"));
                let stride = super::stride(&args[3].ty);
                let zeroed = self.value(format_args!("zext i1 {} to i32", values[4]));
                let data = self.value(format_args!(
                    "call ptr @csxx_native_arena_alloc_span(i64 {}, i64 {}, i32 {}, i64 {stride}, i32 {zeroed}, ptr {count_slot})",
                    values[0], values[1], values[2]
                ));
                self.checked_pointer(&data);
                let count = self.value(format_args!("load i32, ptr {count_slot}, align 4"));
                self.byte_view("null", &count, &data)
            }
            NativeArenaAllocAligned => {
                let zeroed = self.value(format_args!("zext i1 {} to i32", values[4]));
                let ptr = self.value(format_args!(
                    "call ptr @csxx_native_arena_alloc_aligned(i64 {}, i64 {}, i32 {}, i32 {}, i32 {zeroed})",
                    values[0], values[1], values[2], values[3]
                ));
                self.checked_pointer(&ptr);
                ptr
            }
            NativeArenaReset => {
                self.line(format_args!(
                    "call void @csxx_native_arena_reset(i64 {}, i64 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            NativeArenaMove => self.value(format_args!(
                "call i64 @csxx_native_arena_move(i64 {}, i64 {})",
                values[0], values[1]
            )),
            NativeArenaDispose => {
                self.line(format_args!(
                    "call void @csxx_native_arena_dispose(i64 {}, i64 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            DecodeUtf8 => self.value(format_args!(
                "call ptr @csxx_decode_utf8(ptr {}, i32 {}, i32 {})",
                values[0], values[1], values[2]
            )),
            EncodeUtf8 => self.value(format_args!("call ptr @csxx_encode_utf8(ptr {})", values[0])),
            TaskCompleted => self.value("call ptr @csxx_task_completed()"),
            TaskFaulted => self.value(format_args!("call ptr @csxx_task_faulted(ptr {})",values[0])),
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
            ListenV2 => {
                let tag = self.class_tags[crate::stdlib::LISTENER_HANDLE];
                self.value(format_args!(
                    "call ptr @csxx_listen_v2(i32 {}, i32 {}, i32 {}, i32 {}, i32 {}, i32 {}, i64 {}, i32 {}, i32 {}, ptr {}, ptr {}, ptr {}, i64 {tag})",
                    values[0], values[1], values[2], values[3], values[4], values[5], values[6],
                    values[7], values[8], values[9], values[10], values[11]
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
            ListenTakeRawBody => self.value(format_args!(
                "call ptr @csxx_listener_take_raw_body(ptr {})",
                values[0]
            )),
            ListenTakeHeaders => self.value(format_args!(
                "call ptr @csxx_listener_take_headers(ptr {})",
                values[0]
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
            Compare => {
                let item_ty = &args[0].ty;
                let a = &values[0];
                let b = &values[1];
                if *item_ty == Type::String {
                    self.value(format_args!("call i32 @csxx_compare_ordinal(ptr {a}, ptr {b})"))
                } else if *item_ty == Type::Decimal {
                    let (alo, ahi) = self.decimal_parts(a);
                    let (blo, bhi) = self.decimal_parts(b);
                    self.value(format_args!(
                        "call i32 @csxx_decimal_cmp(i64 {alo}, i64 {ahi}, i64 {blo}, i64 {bhi})"
                    ))
                } else if item_ty.floating() {
                    let ft = ty(item_ty);
                    let nan_a = self.value(format_args!("fcmp uno {ft} {a}, 0.0"));
                    let nan_b = self.value(format_args!("fcmp uno {ft} {b}, 0.0"));
                    let both_nan = self.value(format_args!("and i1 {nan_a}, {nan_b}"));
                    let gt = self.value(format_args!("fcmp ogt {ft} {a}, {b}"));
                    let lt = self.value(format_args!("fcmp olt {ft} {a}, {b}"));
                    let gti = self.value(format_args!("zext i1 {gt} to i32"));
                    let lti = self.value(format_args!("zext i1 {lt} to i32"));
                    let ord = self.value(format_args!("sub i32 {gti}, {lti}"));
                    let only_b_nan = self.value(format_args!("select i1 {nan_b}, i32 1, i32 {ord}"));
                    let only_a_nan =
                        self.value(format_args!("select i1 {nan_a}, i32 -1, i32 {only_b_nan}"));
                    self.value(format_args!("select i1 {both_nan}, i32 0, i32 {only_a_nan}"))
                } else {
                    let it = ty(item_ty);
                    let (gt_p, lt_p) = if item_ty.unsigned() || matches!(item_ty, Type::Bool | Type::Char)
                    {
                        ("ugt", "ult")
                    } else {
                        ("sgt", "slt")
                    };
                    let gt = self.value(format_args!("icmp {gt_p} {it} {a}, {b}"));
                    let lt = self.value(format_args!("icmp {lt_p} {it} {a}, {b}"));
                    let gti = self.value(format_args!("zext i1 {gt} to i32"));
                    let lti = self.value(format_args!("zext i1 {lt} to i32"));
                    self.value(format_args!("sub i32 {gti}, {lti}"))
                }
            }
            PathFull => {
                let s = self.value(format_args!("call ptr @csxx_path_full(ptr {})", values[0]));
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            PathTemp => {
                let s = self.value("call ptr @csxx_path_temp()");
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            PathTempFile => {
                let s = self.value("call ptr @csxx_path_temp_file()");
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            DirExists => {
                let r = self.value(format_args!("call i32 @csxx_dir_exists(ptr {})", values[0]));
                self.value(format_args!("icmp ne i32 {r}, 0"))
            }
            DirCreate => {
                let s = self.value(format_args!("call ptr @csxx_dir_create(ptr {})", values[0]));
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            DirDelete => {
                let rec = self.value(format_args!("zext i1 {} to i32", values[1]));
                self.line(format_args!(
                    "call void @csxx_dir_delete(ptr {}, i32 {rec})",
                    values[0]
                ));
                String::new()
            }
            DirList => {
                let arr = self.value(format_args!(
                    "call ptr @csxx_dir_list(ptr {}, i32 {})",
                    values[0], values[1]
                ));
                self.checked_pointer(&arr);
                self.gc.hold(result, &arr);
                arr
            }
            FileDelete => {
                self.line(format_args!("call void @csxx_file_delete(ptr {})", values[0]));
                String::new()
            }
            FsMove => {
                let ov = self.value(format_args!("zext i1 {} to i32", values[2]));
                self.line(format_args!(
                    "call void @csxx_fs_move(ptr {}, ptr {}, i32 {ov})",
                    values[0], values[1]
                ));
                String::new()
            }
            FileCopy => {
                let ov = self.value(format_args!("zext i1 {} to i32", values[2]));
                self.line(format_args!(
                    "call void @csxx_file_copy(ptr {}, ptr {}, i32 {ov})",
                    values[0], values[1]
                ));
                String::new()
            }
            FileReadLines => {
                let arr = self.value(format_args!(
                    "call ptr @csxx_read_lines(ptr {})",
                    values[0]
                ));
                self.checked_pointer(&arr);
                self.gc.hold(result, &arr);
                arr
            }
            FileWriteLines { append } => {
                self.line(format_args!(
                    "call void @csxx_write_lines(ptr {}, ptr {}, i32 {})",
                    values[0],
                    values[1],
                    i32::from(append)
                ));
                String::new()
            }
            RateClock => self.value("call i64 @csxx_rate_clock()"),
            UtcNowTicks => self.value("call i64 @csxx_utc_now_ticks()"),
            LocalOffsetMinutes => self.value(format_args!(
                "call i32 @csxx_local_offset_minutes(i64 {})",
                values[0]
            )),
            RandomGuidBytes => self.value("call ptr @csxx_random_guid()"),
            RegexValidate => {
                self.line(format_args!(
                    "call void @csxx_regex_validate(ptr {}, i32 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            RegexMatch => self.value(format_args!(
                "call i32 @csxx_regex_match(ptr {}, i32 {}, ptr {}, i32 {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4]
            )),
            EnvGet => self.value(format_args!("call ptr @csxx_env_get(ptr {})", values[0])),
            EnvSet => {
                self.line(format_args!(
                    "call void @csxx_env_set(ptr {}, ptr {})",
                    values[0], values[1]
                ));
                String::new()
            }
            EnvAll => self.value("call ptr @csxx_env_all()"),
            EnvGetCwd => self.value("call ptr @csxx_get_cwd()"),
            EnvSetCwd => {
                self.line(format_args!("call void @csxx_set_cwd(ptr {})", values[0]));
                String::new()
            }
            EnvInfo(code) => match code {
                0 | 1 | 7 => {
                    let raw = self.value(format_args!("call i64 @csxx_env_info(i32 {code})"));
                    self.value(format_args!("trunc i64 {raw} to i32"))
                }
                2 => {
                    let raw = self.value("call i64 @csxx_env_info(i32 2)");
                    self.value(format_args!("icmp ne i64 {raw}, 0"))
                }
                3 | 4 | 8 | 9 => self.value(format_args!("call ptr @csxx_env_text(i32 {code})")),
                5 => self.value("call i64 @csxx_env_info(i32 5)"),
                6 => self.value("call ptr @csxx_env_args()"),
                10 => {
                    let wide = super::stride(&Type::Pointer(Box::new(Type::Void)));
                    self.value(format_args!("icmp eq i64 {wide}, 8"))
                }
                _ => unreachable!("invalid EnvInfo code"),
            },
            TargetInfo(code) => {
                let spec = self
                    .target_spec
                    .unwrap_or_else(crate::target::TargetSpec::host);
                match code {
                    0 => self.value(format_args!("add i32 0, {}", spec.os_code())),
                    1 => self.value(format_args!("add i32 0, {}", spec.arch_code())),
                    2 => self.literal(spec.rid()),
                    _ => unreachable!("invalid TargetInfo code"),
                }
            }
            EnvExit => {
                self.line(format_args!("call void @csxx_env_exit(i32 {})", values[0]));
                String::new()
            }
            ProcessRun => self.value(format_args!(
                "call i32 @csxx_process_run(ptr {}, ptr {}, ptr {}, ptr {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4]
            )),
            SocketCreate => self.value(format_args!(
                "call i64 @csxx_sock_create(i32 {}, i32 {}, i32 {}, ptr {})",
                values[0], values[1], values[2], values[3]
            )),
            SocketErrorText => self.value(format_args!(
                "call ptr @csxx_sock_err_text(i32 {})",
                values[0]
            )),
            SocketBindIp => self.value(format_args!(
                "call i32 @csxx_sock_bind_ip(i64 {}, ptr {}, i32 {})",
                values[0], values[1], values[2]
            )),
            SocketBindUnix => self.value(format_args!(
                "call i32 @csxx_sock_bind_unix(i64 {}, ptr {})",
                values[0], values[1]
            )),
            SocketListen => self.value(format_args!(
                "call i32 @csxx_sock_listen(i64 {}, i32 {})",
                values[0], values[1]
            )),
            SocketConnectIp => self.value(format_args!(
                "call i32 @csxx_sock_connect_ip(i64 {}, ptr {}, i32 {})",
                values[0], values[1], values[2]
            )),
            SocketConnectUnix => self.value(format_args!(
                "call i32 @csxx_sock_connect_unix(i64 {}, ptr {})",
                values[0], values[1]
            )),
            SocketAccept => self.value(format_args!(
                "call i64 @csxx_sock_accept(i64 {}, ptr {})",
                values[0], values[1]
            )),
            SocketSendArr => self.value(format_args!(
                "call i32 @csxx_sock_send_arr(i64 {}, ptr {}, i32 {}, i32 {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4]
            )),
            SocketRecvArr => self.value(format_args!(
                "call i32 @csxx_sock_recv_arr(i64 {}, ptr {}, i32 {}, i32 {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4]
            )),
            SocketSendSpan => {
                let len = self.value(format_args!("extractvalue %csxx.span {}, 2", values[1]));
                let data = self.span_address(&values[1], None, &Type::Byte);
                self.value(format_args!(
                    "call i32 @csxx_sock_send_raw(i64 {}, ptr {data}, i32 {len}, ptr {})",
                    values[0], values[2]
                ))
            }
            SocketRecvSpan => {
                let len = self.value(format_args!("extractvalue %csxx.span {}, 2", values[1]));
                let data = self.span_address(&values[1], None, &Type::Byte);
                self.value(format_args!(
                    "call i32 @csxx_sock_recv_raw(i64 {}, ptr {data}, i32 {len}, ptr {})",
                    values[0], values[2]
                ))
            }
            SocketSendPtr => {
                let ptr = self.ptr_cast(
                    &Type::Long,
                    &Type::Pointer(Box::new(Type::Void)),
                    values[1].clone(),
                );
                self.value(format_args!(
                    "call i32 @csxx_sock_send_raw(i64 {}, ptr {ptr}, i32 {}, ptr {})",
                    values[0], values[2], values[3]
                ))
            }
            SocketRecvPtr => {
                let ptr = self.ptr_cast(
                    &Type::Long,
                    &Type::Pointer(Box::new(Type::Void)),
                    values[1].clone(),
                );
                self.value(format_args!(
                    "call i32 @csxx_sock_recv_raw(i64 {}, ptr {ptr}, i32 {}, ptr {})",
                    values[0], values[2], values[3]
                ))
            }
            SocketSendToArr => self.value(format_args!(
                "call i32 @csxx_sock_sendto_arr(i64 {}, ptr {}, i32 {}, i32 {}, ptr {}, i32 {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4], values[5], values[6]
            )),
            SocketRecvFromArr => self.value(format_args!(
                "call i32 @csxx_sock_recvfrom_arr(i64 {}, ptr {}, i32 {}, i32 {}, ptr {}, ptr {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4], values[5], values[6]
            )),
            SocketSetOpt => self.value(format_args!(
                "call i32 @csxx_sock_setopt(i64 {}, i32 {}, i32 {})",
                values[0], values[1], values[2]
            )),
            SocketInfo => self.value(format_args!(
                "call i32 @csxx_sock_info(i64 {}, i32 {})",
                values[0], values[1]
            )),
            SocketAddr => self.value(format_args!(
                "call ptr @csxx_sock_addr_text(i64 {}, i32 {})",
                values[0], values[1]
            )),
            SocketShutdown => self.value(format_args!(
                "call i32 @csxx_sock_shutdown(i64 {}, i32 {})",
                values[0], values[1]
            )),
            SocketClose => {
                self.line(format_args!("call void @csxx_sock_close(i64 {})", values[0]));
                String::new()
            }
            PipeCreateServer => self.value(format_args!(
                "call i64 @csxx_pipe_create_server(ptr {}, i32 {}, i32 {})",
                values[0], values[1], values[2]
            )),
            PipeWaitConnection => self.value(format_args!(
                "call i32 @csxx_pipe_wait_connection(i64 {})",
                values[0]
            )),
            PipeDisconnect => {
                self.line(format_args!(
                    "call void @csxx_pipe_disconnect(i64 {})",
                    values[0]
                ));
                String::new()
            }
            PipeCreateClient => self.value(format_args!(
                "call i64 @csxx_pipe_create_client(ptr {}, ptr {}, i32 {})",
                values[0], values[1], values[2]
            )),
            PipeConnectClient => self.value(format_args!(
                "call i32 @csxx_pipe_connect_client(i64 {}, i32 {})",
                values[0], values[1]
            )),
            PipeIsConnected => self.value(format_args!(
                "call i32 @csxx_pipe_is_connected(i64 {})",
                values[0]
            )),
            PipeRead => self.value(format_args!(
                "call i32 @csxx_pipe_read_arr(i64 {}, ptr {}, i32 {}, i32 {})",
                values[0], values[1], values[2], values[3]
            )),
            PipeWrite => {
                self.line(format_args!(
                    "call void @csxx_pipe_write_arr(i64 {}, ptr {}, i32 {}, i32 {})",
                    values[0], values[1], values[2], values[3]
                ));
                String::new()
            }
            PipeFlush => {
                self.line(format_args!("call void @csxx_pipe_flush(i64 {})", values[0]));
                String::new()
            }
            PipeClose => {
                self.line(format_args!("call void @csxx_pipe_close(i64 {})", values[0]));
                String::new()
            }
            ProcStart => self.value(format_args!(
                "call i64 @csxx_proc_start(ptr {}, ptr {}, ptr {}, ptr {}, i32 {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4], values[5]
            )),
            ProcWriteStdin => {
                self.line(format_args!(
                    "call void @csxx_proc_write_stdin(i64 {}, ptr {})",
                    values[0], values[1]
                ));
                String::new()
            }
            ProcCloseStdin => {
                self.line(format_args!(
                    "call void @csxx_proc_close_stdin(i64 {})",
                    values[0]
                ));
                String::new()
            }
            ProcReadArr => self.value(format_args!(
                "call i32 @csxx_proc_read_arr(i64 {}, i32 {}, ptr {}, i32 {}, i32 {})",
                values[0], values[1], values[2], values[3], values[4]
            )),
            ProcReadLine => self.value(format_args!(
                "call ptr @csxx_proc_read_line(i64 {}, i32 {})",
                values[0], values[1]
            )),
            ProcReadToEnd => self.value(format_args!(
                "call ptr @csxx_proc_read_to_end(i64 {}, i32 {})",
                values[0], values[1]
            )),
            ProcWait => self.value(format_args!(
                "call i32 @csxx_proc_wait(i64 {}, i32 {}, ptr {})",
                values[0], values[1], values[2]
            )),
            ProcKill => {
                self.line(format_args!("call void @csxx_proc_kill(i64 {})", values[0]));
                String::new()
            }
            ProcKillPid => {
                self.line(format_args!(
                    "call void @csxx_proc_kill_pid(i32 {})",
                    values[0]
                ));
                String::new()
            }
            ProcClose => {
                self.line(format_args!("call void @csxx_proc_close(i64 {})", values[0]));
                String::new()
            }
            StreamLock => {
                let unlock = self.value(format_args!("zext i1 {} to i32", values[3]));
                self.line(format_args!(
                    "call void @csxx_stream_lock(ptr {}, i64 {}, i64 {}, i32 {unlock})",
                    values[0], values[1], values[2]
                ));
                String::new()
            }
            MmfCreateFromFile => self.value(format_args!(
                "call i64 @csxx_mmf_create_from_file(ptr {}, i64 {}, i32 {})",
                values[0], values[1], values[2]
            )),
            MmfCreateNamed => self.value(format_args!(
                "call i64 @csxx_mmf_create_named(ptr {}, i64 {}, i32 {})",
                values[0], values[1], values[2]
            )),
            MmfMapView => self.value(format_args!(
                "call i64 @csxx_mmf_map_view(i64 {}, i64 {}, i64 {}, i32 {}, ptr {}, ptr {}, ptr {})",
                values[0], values[1], values[2], values[3], values[4], values[5], values[6]
            )),
            MmfViewPtr => self.value(format_args!(
                "call ptr @csxx_mmf_view_ptr(i64 {})",
                values[0]
            )),
            MmfViewFlush => {
                self.line(format_args!(
                    "call void @csxx_mmf_view_flush(i64 {})",
                    values[0]
                ));
                String::new()
            }
            MmfViewClose => {
                self.line(format_args!(
                    "call void @csxx_mmf_view_close(i64 {})",
                    values[0]
                ));
                String::new()
            }
            MmfClose => {
                self.line(format_args!("call void @csxx_mmf_close(i64 {})", values[0]));
                String::new()
            }
            FsStat => self.value(format_args!(
                "call i32 @csxx_fs_stat(ptr {}, ptr {}, ptr {}, ptr {})",
                values[0], values[1], values[2], values[3]
            )),
            FsChmod => {
                self.line(format_args!(
                    "call void @csxx_fs_chmod(ptr {}, i32 {})",
                    values[0], values[1]
                ));
                String::new()
            }
            FsSymLink => {
                self.line(format_args!(
                    "call void @csxx_fs_symlink(ptr {}, ptr {}, i32 {})",
                    values[0], values[1], values[2]
                ));
                String::new()
            }
            FsReadLink => self.value(format_args!(
                "call ptr @csxx_fs_readlink(ptr {})",
                values[0]
            )),
            FsHardLink => {
                self.line(format_args!(
                    "call void @csxx_fs_hardlink(ptr {}, ptr {})",
                    values[0], values[1]
                ));
                String::new()
            }
            RegOpen => self.value(format_args!(
                "call i64 @csxx_reg_open(i64 {}, ptr {}, i32 {}, i32 {})",
                values[0], values[1], values[2], values[3]
            )),
            RegQuery => self.value(format_args!(
                "call i32 @csxx_reg_query_value(i64 {}, ptr {}, ptr {}, ptr {})",
                values[0], values[1], values[2], values[3]
            )),
            RegQueryBytes => self.value(format_args!(
                "call ptr @csxx_reg_query_bytes(i64 {}, ptr {})",
                values[0], values[1]
            )),
            RegSet => {
                self.line(format_args!(
                    "call void @csxx_reg_set_value(i64 {}, ptr {}, i32 {}, ptr {}, i64 {}, ptr {})",
                    values[0], values[1], values[2], values[3], values[4], values[5]
                ));
                String::new()
            }
            RegDeleteValue => self.value(format_args!(
                "call i32 @csxx_reg_delete_value(i64 {}, ptr {})",
                values[0], values[1]
            )),
            RegDeleteTree => self.value(format_args!(
                "call i32 @csxx_reg_delete_tree(i64 {}, ptr {})",
                values[0], values[1]
            )),
            RegEnumNames => self.value(format_args!(
                "call ptr @csxx_reg_enum_names(i64 {}, i32 {})",
                values[0], values[1]
            )),
            RegClose => {
                self.line(format_args!("call void @csxx_reg_close(i64 {})", values[0]));
                String::new()
            }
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
            ListenReplyBytes => self.value(format_args!(
                "call ptr @csxx_listener_reply_v2(ptr {}, ptr {}, i32 {}, ptr {}, ptr {}, ptr {}, i32 {})",
                values[0], values[1], values[2], values[3], values[4], values[5], values[6]
            )),
            ListenReplyBytesAsync => {
                let fault = self.class_tags["System.Net.HttpListenerException"];
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let task = self.value(format_args!(
                    "call ptr @csxx_listener_reply_v2_async(ptr {}, ptr {}, i32 {}, ptr {}, ptr {}, ptr {}, i32 {}, ptr {}, i64 {fault}, i64 {canceled})",
                    values[0], values[1], values[2], values[3], values[4], values[5], values[6], values[7]
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            ListenStreamChunk => {
                let close = self.value(format_args!("zext i1 {} to i32", values[3]));
                self.value(format_args!(
                    "call ptr @csxx_listener_stream_chunk(ptr {}, ptr {}, ptr {}, i32 {close})",
                    values[0], values[1], values[2]
                ))
            }
            ListenStreamChunkAsync => {
                let close = self.value(format_args!("zext i1 {} to i32", values[3]));
                let fault = self.class_tags["System.Net.HttpListenerException"];
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let task = self.value(format_args!(
                    "call ptr @csxx_listener_stream_chunk_async(ptr {}, ptr {}, ptr {}, i32 {close}, ptr {}, i64 {fault}, i64 {canceled})",
                    values[0], values[1], values[2], values[4]
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            ListenStreamStartAsync => {
                let fault = self.class_tags["System.Net.HttpListenerException"];
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let task = self.value(format_args!(
                    "call ptr @csxx_listener_stream_start_async(ptr {}, ptr {}, ptr {}, ptr {}, i64 {fault}, i64 {canceled})",
                    values[0], values[1], values[2], values[3]
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            ListenSendFileAsync => {
                let fault = self.class_tags["System.Net.HttpListenerException"];
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let task = self.value(format_args!(
                    "call ptr @csxx_listener_send_file_async(ptr {}, ptr {}, ptr {}, ptr {}, i64 {}, ptr {}, i64 {fault}, i64 {canceled})",
                    values[0], values[1], values[2], values[3], values[4], values[5]
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            ListenCloseConn => {
                self.line(format_args!(
                    "call void @csxx_listener_close_conn(ptr {}, ptr {})",
                    values[0], values[1]
                ));
                String::new()
            }
            ListenIsOpen => {
                let ok = self.value(format_args!(
                    "call i32 @csxx_listener_is_open(ptr {}, ptr {})",
                    values[0], values[1]
                ));
                self.value(format_args!("icmp ne i32 {ok}, 0"))
            }
            ListenWsKey => self.value(format_args!(
                "call ptr @csxx_listener_ws_key(ptr {})",
                values[0]
            )),
            ListenWsRecv => self.value(format_args!(
                "call ptr @csxx_listener_ws_recv(ptr {}, ptr {})",
                values[0], values[1]
            )),
            ListenWsRecvAsync => {
                let msg_tag = self.class_tags[crate::stdlib::WEBSOCKET_MESSAGE];
                let fault = self.class_tags["System.Net.HttpListenerException"];
                let canceled = self.class_tags[crate::stdlib::CANCELED];
                let task = self.value(format_args!(
                    "call ptr @csxx_listener_ws_recv_async(ptr {}, ptr {}, ptr {}, i64 {msg_tag}, i64 {fault}, i64 {canceled})",
                    values[0], values[1], values[2]
                ));
                self.check_null(
                    &task,
                    "System.InvalidOperationException",
                    "Task scheduler capacity exhausted.",
                );
                task
            }
            HttpReceive => self.value(format_args!("call ptr @csxx_http_receive(ptr {})", values[0])),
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
                match output.as_ref() {
                    Type::Bool => {
                        let ok = self.value(format_args!(
                            "call i32 @csxx_try_parse_bool(ptr {}, ptr {})",
                            values[0], values[1]
                        ));
                        return self.value(format_args!("icmp ne i32 {ok}, 0"));
                    }
                    Type::Char => {
                        let ok = self.value(format_args!(
                            "call i32 @csxx_try_parse_char(ptr {}, ptr {})",
                            values[0], values[1]
                        ));
                        return self.value(format_args!("icmp ne i32 {ok}, 0"));
                    }
                    Type::Float | Type::Double => {
                        let single = i32::from(**output == Type::Float);
                        let ok = self.value(format_args!(
                            "call i32 @csxx_try_parse_double(ptr {}, i32 {single}, ptr {})",
                            values[0], values[1]
                        ));
                        return self.value(format_args!("icmp ne i32 {ok}, 0"));
                    }
                    Type::Decimal => {
                        let ok = self.value(format_args!(
                            "call i32 @csxx_decimal_parse(ptr {}, i32 0, ptr {})",
                            values[0], values[1]
                        ));
                        return self.value(format_args!("icmp ne i32 {ok}, 0"));
                    }
                    _ => {}
                }
                let code = integer_code(output);
                debug_assert_eq!(code.abs(), i32::from(bits));
                if args[0].ty.span_view() {
                    if self.inline
                        && !self.shared_arrays
                        && !self.gc.stream_leases
                        && matches!(
                            output.as_ref(),
                            Type::Byte | Type::Int | Type::UInt | Type::Long | Type::ULong
                        )
                    {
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
            ExceptionStackTrace | ExceptionToString => {
                let full = i32::from(matches!(op, ExceptionToString));
                let result = self.value(format_args!(
                    "call ptr @csxx_exception_trace(ptr {}, i32 {full})",
                    values[0]
                ));
                self.checked_pointer(&result);
                result
            }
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
            ReferenceEquals => self.value(format_args!("icmp eq ptr {}, {}", values[0], values[1])),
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
            StringChar => {
                let c = self.value(format_args!(
                    "call i32 @csxx_string_char(ptr {}, i32 {})",
                    values[0], values[1]
                ));
                self.value(format_args!("trunc i32 {c} to i16"))
            }
            StringToCharArray => {
                let arr = self.value(format_args!(
                    "call ptr @csxx_string_chars(ptr {})",
                    values[0]
                ));
                self.checked_pointer(&arr);
                self.gc.hold(result, &arr);
                arr
            }
            StringFromChars => {
                let s = self.value(format_args!(
                    "call ptr @csxx_chars_string(ptr {})",
                    values[0]
                ));
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            CharOp(kind) => {
                let wide = self.value(format_args!("zext i16 {} to i32", values[0]));
                let res = self.value(format_args!(
                    "call i32 @csxx_char_op(i32 {}, i32 {wide})",
                    i32::from(kind)
                ));
                if *result == Type::Bool {
                    self.value(format_args!("icmp ne i32 {res}, 0"))
                } else {
                    self.value(format_args!("trunc i32 {res} to i16"))
                }
            }
            Parse if *result == Type::Bool => {
                let b = self.value(format_args!(
                    "call i32 @csxx_parse_bool(ptr {})",
                    values[0]
                ));
                self.value(format_args!("icmp ne i32 {b}, 0"))
            }
            Parse if *result == Type::Char => {
                let c = self.value(format_args!(
                    "call i32 @csxx_parse_char(ptr {})",
                    values[0]
                ));
                self.value(format_args!("trunc i32 {c} to i16"))
            }
            Parse if *result == Type::Decimal => {
                let slot = self.decimal_slot();
                self.line(format_args!(
                    "call i32 @csxx_decimal_parse(ptr {}, i32 1, ptr {slot})",
                    values[0]
                ));
                self.value(format_args!("load i128, ptr {slot}, align 8"))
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
            Math1(code) => {
                if *result == Type::Decimal {
                    let mode = match code {
                        14 => 3, // Floor -> ToNegativeInfinity
                        15 => 4, // Ceiling -> ToPositiveInfinity
                        _ => 2,  // Truncate -> ToZero
                    };
                    let (lo, hi) = self.decimal_parts(&values[0]);
                    let slot = self.decimal_slot();
                    self.line(format_args!(
                        "call void @csxx_decimal_round(i64 {lo}, i64 {hi}, i32 0, i32 {mode}, ptr {slot})"
                    ));
                    self.value(format_args!("load i128, ptr {slot}, align 8"))
                } else {
                    let callee = match code {
                        0 => "@sin",
                        1 => "@cos",
                        2 => "@tan",
                        3 => "@asin",
                        4 => "@acos",
                        5 => "@atan",
                        6 => "@sinh",
                        7 => "@cosh",
                        8 => "@tanh",
                        9 => "@exp",
                        10 => "@log",
                        11 => "@log2",
                        12 => "@log10",
                        13 => "@cbrt",
                        14 => "@llvm.floor.f64",
                        15 => "@llvm.ceil.f64",
                        16 => "@llvm.trunc.f64",
                        17 => "@asinh",
                        18 => "@acosh",
                        19 => "@atanh",
                        _ => unreachable!("unknown unary math operation {code}"),
                    };
                    self.value(format_args!("call double {callee}(double {})", values[0]))
                }
            }
            Math2(code) => match code {
                0 => self.value(format_args!(
                    "call double @pow(double {}, double {})",
                    values[0], values[1]
                )),
                1 => self.value(format_args!(
                    "call double @atan2(double {}, double {})",
                    values[0], values[1]
                )),
                2 => {
                    let la = self.value(format_args!("call double @log(double {})", values[0]));
                    let lb = self.value(format_args!("call double @log(double {})", values[1]));
                    self.value(format_args!("fdiv double {la}, {lb}"))
                }
                3 => self.value(format_args!(
                    "call double @llvm.copysign.f64(double {}, double {})",
                    values[0], values[1]
                )),
                4 | 5 => {
                    let ax = self.value(format_args!(
                        "call double @llvm.fabs.f64(double {})",
                        values[0]
                    ));
                    let ay = self.value(format_args!(
                        "call double @llvm.fabs.f64(double {})",
                        values[1]
                    ));
                    let any_nan =
                        self.value(format_args!("fcmp uno double {}, {}", values[0], values[1]));
                    let pred = if code == 4 { "ogt" } else { "olt" };
                    let pick_x = self.value(format_args!("fcmp {pred} double {ax}, {ay}"));
                    let tie = self.value(format_args!("fcmp oeq double {ax}, {ay}"));
                    let tie_fn = if code == 4 {
                        "@llvm.maximum.f64"
                    } else {
                        "@llvm.minimum.f64"
                    };
                    let tie_val = self.value(format_args!(
                        "call double {tie_fn}(double {}, double {})",
                        values[0], values[1]
                    ));
                    let non_tie = self.value(format_args!(
                        "select i1 {pick_x}, double {}, double {}",
                        values[0], values[1]
                    ));
                    let ordered = self.value(format_args!(
                        "select i1 {tie}, double {tie_val}, double {non_tie}"
                    ));
                    let nan_val = self.value(format_args!(
                        "fadd double {}, {}",
                        values[0], values[1]
                    ));
                    self.value(format_args!(
                        "select i1 {any_nan}, double {nan_val}, double {ordered}"
                    ))
                }
                _ => self.value(format_args!(
                    "call double @remainder(double {}, double {})",
                    values[0], values[1]
                )),
            },
            MathFma => self.value(format_args!(
                "call double @llvm.fma.f64(double {}, double {}, double {})",
                values[0], values[1], values[2]
            )),
            MathRound => {
                if *result == Type::Decimal {
                    let (lo, hi) = self.decimal_parts(&values[0]);
                    let slot = self.decimal_slot();
                    self.line(format_args!(
                        "call void @csxx_decimal_round(i64 {lo}, i64 {hi}, i32 {}, i32 {}, ptr {slot})",
                        values[1], values[2]
                    ));
                    if self.gc.recover {
                        self.check_exception();
                    }
                    self.value(format_args!("load i128, ptr {slot}, align 8"))
                } else {
                    self.value(format_args!(
                        "call double @csxx_round_f64(double {}, i32 {}, i32 {})",
                        values[0], values[1], values[2]
                    ))
                }
            }
            MathSign => {
                let v = &values[0];
                let vt = &args[0].ty;
                if *vt == Type::Decimal {
                    let zero = "0";
                    let gt = self.decimal_binary(">", v, zero);
                    let lt = self.decimal_binary("<", v, zero);
                    let pos = self.value(format_args!("select i1 {gt}, i32 1, i32 0"));
                    self.value(format_args!("select i1 {lt}, i32 -1, i32 {pos}"))
                } else if vt.floating() {
                    let ft = ty(vt);
                    let is_nan = self.value(format_args!("fcmp uno {ft} {v}, 0.0"));
                    self.fault_if(
                        &is_nan,
                        "System.ArithmeticException",
                        "Math.Sign does not accept NaN",
                    );
                    let gt = self.value(format_args!("fcmp ogt {ft} {v}, 0.0"));
                    let lt = self.value(format_args!("fcmp olt {ft} {v}, 0.0"));
                    let pos = self.value(format_args!("select i1 {gt}, i32 1, i32 0"));
                    self.value(format_args!("select i1 {lt}, i32 -1, i32 {pos}"))
                } else {
                    let it = ty(vt);
                    let gt = self.value(format_args!("icmp sgt {it} {v}, 0"));
                    let lt = self.value(format_args!("icmp slt {it} {v}, 0"));
                    let pos = self.value(format_args!("select i1 {gt}, i32 1, i32 0"));
                    self.value(format_args!("select i1 {lt}, i32 -1, i32 {pos}"))
                }
            }
            MathClamp => {
                let val = &values[0];
                let min_v = &values[1];
                let max_v = &values[2];
                if *result == Type::Decimal {
                    let bad = self.decimal_binary(">", min_v, max_v);
                    self.fault_if(&bad, "System.ArgumentException", "min cannot exceed max");
                    let lt_min = self.decimal_binary("<", val, min_v);
                    let gt_max = self.decimal_binary(">", val, max_v);
                    let c1 = self.value(format_args!(
                        "select i1 {lt_min}, i128 {min_v}, i128 {val}"
                    ));
                    self.value(format_args!(
                        "select i1 {gt_max}, i128 {max_v}, i128 {c1}"
                    ))
                } else if result.floating() {
                    let bad = self.value(format_args!("fcmp ogt {t} {min_v}, {max_v}"));
                    self.fault_if(&bad, "System.ArgumentException", "min cannot exceed max");
                    let width = if *result == Type::Float { 32 } else { 64 };
                    let c1 = self.value(format_args!(
                        "call {t} @llvm.maximum.f{width}({t} {val}, {t} {min_v})"
                    ));
                    self.value(format_args!(
                        "call {t} @llvm.minimum.f{width}({t} {c1}, {t} {max_v})"
                    ))
                } else {
                    let (gt_p, lt_p) = if result.unsigned() {
                        ("ugt", "ult")
                    } else {
                        ("sgt", "slt")
                    };
                    let bad = self.value(format_args!("icmp {gt_p} {t} {min_v}, {max_v}"));
                    self.fault_if(&bad, "System.ArgumentException", "min cannot exceed max");
                    let lt_min = self.value(format_args!("icmp {lt_p} {t} {val}, {min_v}"));
                    let gt_max = self.value(format_args!("icmp {gt_p} {t} {val}, {max_v}"));
                    let c1 = self.value(format_args!(
                        "select i1 {lt_min}, {t} {min_v}, {t} {val}"
                    ));
                    self.value(format_args!(
                        "select i1 {gt_max}, {t} {max_v}, {t} {c1}"
                    ))
                }
            }
            BigMul128 => {
                let ext = if result.unsigned() { "zext" } else { "sext" };
                let a128 = self.value(format_args!("{ext} i64 {} to i128", values[0]));
                let b128 = self.value(format_args!("{ext} i64 {} to i128", values[1]));
                let prod = self.value(format_args!("mul i128 {a128}, {b128}"));
                let low = self.value(format_args!("trunc i128 {prod} to i64"));
                if self.shared_references {
                    self.atomic_store(result, &low, &values[2]);
                } else {
                    self.line(format_args!("store i64 {low}, ptr {}", values[2]));
                }
                let shifted = self.value(format_args!("lshr i128 {prod}, 64"));
                self.value(format_args!("trunc i128 {shifted} to i64"))
            }
            FloatPred(kind) => {
                let v = &values[0];
                let single = args[0].ty == Type::Float;
                let (ft, it, width, exp_mask, mant_mask, pos_inf, neg_inf) = if single {
                    (
                        "float",
                        "i32",
                        32,
                        0x7F80_0000_u64,
                        0x007F_FFFF_u64,
                        "0x7FF0000000000000",
                        "0xFFF0000000000000",
                    )
                } else {
                    (
                        "double",
                        "i64",
                        64,
                        0x7FF0_0000_0000_0000_u64,
                        0x000F_FFFF_FFFF_FFFF_u64,
                        "0x7FF0000000000000",
                        "0xFFF0000000000000",
                    )
                };
                match kind {
                    0 => self.value(format_args!("fcmp uno {ft} {v}, 0.0")),
                    1 => {
                        let av = self.value(format_args!(
                            "call {ft} @llvm.fabs.f{width}({ft} {v})"
                        ));
                        self.value(format_args!("fcmp oeq {ft} {av}, {pos_inf}"))
                    }
                    2 => self.value(format_args!("fcmp oeq {ft} {v}, {pos_inf}")),
                    3 => self.value(format_args!("fcmp oeq {ft} {v}, {neg_inf}")),
                    4 => {
                        let av = self.value(format_args!(
                            "call {ft} @llvm.fabs.f{width}({ft} {v})"
                        ));
                        self.value(format_args!("fcmp olt {ft} {av}, {pos_inf}"))
                    }
                    5 => {
                        let bits = self.value(format_args!("bitcast {ft} {v} to {it}"));
                        let exp = self.value(format_args!("and {it} {bits}, {exp_mask}"));
                        let nz = self.value(format_args!("icmp ne {it} {exp}, 0"));
                        let nmax = self.value(format_args!("icmp ne {it} {exp}, {exp_mask}"));
                        self.value(format_args!("and i1 {nz}, {nmax}"))
                    }
                    _ => {
                        let bits = self.value(format_args!("bitcast {ft} {v} to {it}"));
                        let exp = self.value(format_args!("and {it} {bits}, {exp_mask}"));
                        let mant = self.value(format_args!("and {it} {bits}, {mant_mask}"));
                        let ez = self.value(format_args!("icmp eq {it} {exp}, 0"));
                        let mnz = self.value(format_args!("icmp ne {it} {mant}, 0"));
                        self.value(format_args!("and i1 {ez}, {mnz}"))
                    }
                }
            }
            BitCast => {
                let src_ty = ty(&args[0].ty);
                self.value(format_args!("bitcast {src_ty} {} to {t}", values[0]))
            }
            ThreadRandomU64 => self.value(format_args!("call i64 @csxx_random_u64()")),
            BitOp { op: kind, wide } => {
                let (it, suf) = if wide { ("i64", "i64") } else { ("i32", "i32") };
                let raw = match kind {
                    0 => self.value(format_args!(
                        "call {it} @llvm.ctlz.{suf}({it} {}, i1 false)",
                        values[0]
                    )),
                    1 => self.value(format_args!(
                        "call {it} @llvm.cttz.{suf}({it} {}, i1 false)",
                        values[0]
                    )),
                    _ => self.value(format_args!(
                        "call {it} @llvm.ctpop.{suf}({it} {})",
                        values[0]
                    )),
                };
                if wide {
                    self.value(format_args!("trunc i64 {raw} to i32"))
                } else {
                    raw
                }
            }
            StringIsNullOrEmpty => {
                let s = &values[0];
                let is_null = self.value(format_args!("icmp eq ptr {s}, null"));
                let chk_bb = self.label("str.nonnull");
                let done_bb = self.label("str.empty.done");
                let cur_bb = self.open.unwrap();
                self.branch(&is_null, done_bb, chk_bb);
                self.start(chk_bb);
                let len = self.value(format_args!("call i32 @csxx_strlen(ptr {s})"));
                let is_zero = self.value(format_args!("icmp eq i32 {len}, 0"));
                let chk_end = self.open.unwrap();
                self.jump(done_bb);
                self.start(done_bb);
                self.value(format_args!(
                    "phi i1 [ true, %{cur_bb} ], [ {is_zero}, %{chk_end} ]"
                ))
            }
            StringIsNullOrWhiteSpace => {
                let r = self.value(format_args!(
                    "call i32 @csxx_is_null_or_ws(ptr {})",
                    values[0]
                ));
                self.value(format_args!("icmp ne i32 {r}, 0"))
            }
            StringCase { upper } => {
                self.check_length(&values[0], &Type::String);
                let s = self.value(format_args!(
                    "call ptr @csxx_string_case(ptr {}, i32 {})",
                    values[0],
                    i32::from(upper)
                ));
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            StringTrimEx { mode } => {
                self.check_length(&values[0], &Type::String);
                let s = if values.len() == 2 && args[1].ty != Type::Char {
                    self.value(format_args!(
                        "call ptr @csxx_trim_chars(ptr {}, i32 {}, ptr {})",
                        values[0],
                        i32::from(mode),
                        values[1]
                    ))
                } else {
                    let (has_c, ch) = if let Some(c) = values.get(1) {
                        (1, self.value(format_args!("zext i16 {c} to i32")))
                    } else {
                        (0, "0".to_owned())
                    };
                    self.value(format_args!(
                        "call ptr @csxx_trim_ex(ptr {}, i32 {}, i32 {has_c}, i32 {ch})",
                        values[0],
                        i32::from(mode)
                    ))
                };
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            StringPad { right } => {
                self.check_length(&values[0], &Type::String);
                let ch = self.value(format_args!("zext i16 {} to i32", values[2]));
                let s = self.value(format_args!(
                    "call ptr @csxx_string_pad(ptr {}, i32 {}, i32 {ch}, i32 {})",
                    values[0],
                    values[1],
                    i32::from(right)
                ));
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            StringRepeatChar => {
                let ch = self.value(format_args!("zext i16 {} to i32", values[0]));
                let s = self.value(format_args!(
                    "call ptr @csxx_string_repeat_char(i32 {ch}, i32 {})",
                    values[1]
                ));
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            StringFromCharSlice => {
                let s = self.value(format_args!(
                    "call ptr @csxx_chars_slice_string(ptr {}, i32 {}, i32 {}, i32 1)",
                    values[0], values[1], values[2]
                ));
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            StringSearchEx { op: search_op } => {
                if search_op < 5 {
                    self.check_length(&values[0], &Type::String);
                }
                let r = self.value(format_args!(
                    "call i32 @csxx_string_search_ex(ptr {}, ptr {}, i32 {}, i32 {}, i32 {}, i32 {})",
                    values[0],
                    values[1],
                    values[2],
                    values[3],
                    values[4],
                    i32::from(search_op)
                ));
                if *result == Type::Bool {
                    self.value(format_args!("icmp ne i32 {r}, 0"))
                } else {
                    r
                }
            }
            StringEdit { op: edit_op } => {
                self.check_length(&values[0], &Type::String);
                let s = match edit_op {
                    0 => self.value(format_args!(
                        "call ptr @csxx_string_edit(ptr {}, i32 {}, i32 0, ptr {}, i32 0)",
                        values[0], values[1], values[2]
                    )),
                    1 => {
                        let count = if let Some(c) = values.get(2) {
                            let neg = self.value(format_args!("icmp slt i32 {c}, 0"));
                            self.fault_if(
                                &neg,
                                "System.ArgumentOutOfRangeException",
                                "remove count cannot be negative",
                            );
                            c.as_str()
                        } else {
                            "-1"
                        };
                        self.value(format_args!(
                            "call ptr @csxx_string_edit(ptr {}, i32 {}, i32 {count}, ptr null, i32 1)",
                            values[0], values[1]
                        ))
                    }
                    _ => {
                        let c1 = self.value(format_args!("zext i16 {} to i32", values[1]));
                        let c2 = self.value(format_args!("zext i16 {} to i32", values[2]));
                        self.value(format_args!(
                            "call ptr @csxx_string_edit(ptr {}, i32 {c1}, i32 {c2}, ptr null, i32 2)",
                            values[0]
                        ))
                    }
                };
                self.checked_pointer(&s);
                self.gc.hold(result, &s);
                s
            }
            StringSplitEx => {
                self.check_length(&values[0], &Type::String);
                let arr = self.value(format_args!(
                    "call ptr @csxx_split_ex(ptr {}, ptr {}, i32 {}, i32 {})",
                    values[0], values[1], values[2], values[3]
                ));
                self.checked_pointer(&arr);
                self.gc.hold(result, &arr);
                arr
            }
            Abs | Min | Max if *result == Type::Decimal => {
                if matches!(op, Abs) {
                    self.value(format_args!(
                        "and i128 {}, {}",
                        values[0],
                        (1u128 << 127) - 1
                    ))
                } else {
                    let cmp_op = if matches!(op, Min) { "<" } else { ">" };
                    let cond = self.decimal_binary(cmp_op, &values[0], &values[1]);
                    self.value(format_args!(
                        "select i1 {cond}, i128 {}, i128 {}",
                        values[0], values[1]
                    ))
                }
            }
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
                let min: i64 = match result {
                    Type::SByte => i8::MIN as i64,
                    Type::Short => i16::MIN as i64,
                    Type::Int => i32::MIN as i64,
                    _ => i64::MIN,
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
            MarshalStrToUtf16 { .. }
            | MarshalUtf16ToStr { .. }
            | MarshalFreeCoTaskMem
            | MarshalFreeBstr
            | InvalidCast
            | ComCreate { .. }
            | ComQueryInterface { .. }
            | ComCall(_)
            | ComRelease { .. }
            | ComGetIUnknown
            | ComWrapIUnknown { .. }
            | ComRawAddRef
            | ComRawRelease
            | ComRawQueryInterface
            | ComRegisterFactory => self.com_builtin(op, result, args, &values),
            UnreachableValue
            | VolatileRead
            | VolatileWrite
            | InlineArraySpan { .. }
            | InlineArrayIndex { .. }
            | Simd(_) => unreachable!("handled directly before generic builtin dispatch"),
        };
        if self.gc.recover
            && matches!(
                op,
                Dimension
                    | StringChar
                    | StringToCharArray
                    | StringFromChars
                    | PoolRent
                    | PoolCheck
                    | PoolReturn
                    | Substring
                    | Parse
                    | ParseSlice
                    | ReadFile
                    | WriteFile { .. }
                    | DecodeUtf8
                    | EncodeUtf8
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
                    | BufferByteLength
                    | BufferBlockCopy
                    | NatLibLoad {
                        throw_on_fail: true
                    }
                    | NatLibExport {
                        throw_on_fail: true
                    }
                    | MarshalAlloc
                    | MarshalUtf8ToStr
                    | MarshalRead { .. }
                    | MarshalWrite { .. }
                    | MarshalCopyToPtr
                    | MarshalCopyFromPtr
                    | NativeMemAlloc
                    | NativeMemAlignedAlloc
                    | NativeMemClear
                    | NativeMemFill
                    | NativeMemCopy
                    | NativeBufAlloc
                    | NativeBufLength
                    | NativeBufClear
                    | NativeBufPtr
                    | NativeBufMove
                    | NativeArenaCreate
                    | NativeArenaBytesUsed
                    | NativeArenaCapacityBytes
                    | NativeArenaAllocSpan
                    | NativeArenaAllocAligned
                    | NativeArenaReset
                    | NativeArenaMove
                    | MathRound
                    | StringSearchEx { .. }
                    | DirDelete
                    | FileDelete
                    | FsMove
                    | FileCopy
                    | FileWriteLines { .. }
                    | SocketBindIp
                    | SocketBindUnix
                    | SocketListen
                    | SocketConnectIp
                    | SocketConnectUnix
                    | SocketAccept
                    | SocketSendArr
                    | SocketRecvArr
                    | SocketSendSpan
                    | SocketRecvSpan
                    | SocketSendPtr
                    | SocketRecvPtr
                    | SocketSendToArr
                    | SocketRecvFromArr
                    | SocketSetOpt
                    | SocketInfo
                    | SocketAddr
                    | SocketShutdown
                    | PipeCreateServer
                    | PipeWaitConnection
                    | PipeCreateClient
                    | PipeRead
                    | PipeWrite
                    | ProcStart
                    | ProcWriteStdin
                    | ProcReadArr
                    | ProcReadLine
                    | ProcReadToEnd
                    | ProcWait
                    | ProcKill
                    | ProcKillPid
                    | StreamLock
                    | MmfCreateFromFile
                    | MmfCreateNamed
                    | MmfMapView
                    | MmfViewPtr
                    | MmfViewFlush
                    | FsChmod
                    | FsSymLink
                    | FsReadLink
                    | FsHardLink
                    | RegOpen
                    | RegQuery
                    | RegQueryBytes
                    | RegSet
                    | RegDeleteValue
                    | RegDeleteTree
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
