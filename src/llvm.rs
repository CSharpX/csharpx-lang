//! Lower the checked program directly to LLVM IR for 64-bit targets.
use crate::hir::{Expr, ExprKind, Function, Program, Stmt, Type};
use std::collections::HashMap;
use std::fmt::{self, Display, Write};

mod bounds;
mod choices;
mod collections;
mod com;
mod coroutines;
mod debug;
mod enums;
mod exceptions;
mod faults;
pub(crate) mod ffi;
mod gc;
mod library;
mod numbers;
mod objects;
mod shared;
mod simd;
mod spans;
mod tasks;

pub(crate) fn has_custom_layout(s: &crate::ast::Struct) -> bool {
    s.inline_array.is_some()
        || s.layout.is_some_and(|l| {
            l.kind == crate::ast::StructLayoutKind::Explicit
                || l.pack.is_some_and(|p| p > 0)
                || l.size.is_some_and(|sz| sz > 0)
        })
}

fn reachable_freestanding(program: &Program) -> std::collections::HashSet<usize> {
    use crate::hir::Builtin;
    let mut seen = std::collections::HashSet::new();
    let mut queue = std::collections::VecDeque::new();
    if let Some(entry) = program.entry
        && seen.insert(entry)
    {
        queue.push_back(entry);
    }
    if let Some((panic_id, _)) = program.panic_handler
        && seen.insert(panic_id)
    {
        queue.push_back(panic_id);
    }
    for &cctor in &program.cctors {
        if seen.insert(cctor) {
            queue.push_back(cctor);
        }
    }
    for (id, f) in program.functions.iter().enumerate() {
        if (matches!(f.ffi, Some(crate::ast::FfiAttr::Export { .. })) || f.linker_section.is_some())
            && seen.insert(id)
        {
            queue.push_back(id);
        }
    }
    fn visit_expr(
        e: &Expr,
        program: &Program,
        seen: &mut std::collections::HashSet<usize>,
        queue: &mut std::collections::VecDeque<usize>,
    ) {
        match &e.kind {
            ExprKind::Static(sid) => {
                if let Some(cctor) = program.statics.get(*sid).and_then(|s| s.cctor)
                    && seen.insert(cctor)
                {
                    queue.push_back(cctor);
                }
            }
            ExprKind::Call(id, args) => {
                if seen.insert(*id) {
                    queue.push_back(*id);
                }
                for a in args {
                    visit_expr(a, program, seen, queue);
                }
            }
            ExprKind::Builtin(Builtin::CallbackPtr(id), _) => {
                if seen.insert(*id) {
                    queue.push_back(*id);
                }
            }
            ExprKind::Builtin(_, args) => {
                for a in args {
                    visit_expr(a, program, seen, queue);
                }
            }
            ExprKind::Borrow(x)
            | ExprKind::Deref(x)
            | ExprKind::Widen(x)
            | ExprKind::Unary(_, x)
            | ExprKind::Length(x)
            | ExprKind::Field(x, _) => visit_expr(x, program, seen, queue),
            ExprKind::Binary(_, a, b)
            | ExprKind::Sequence(a, b)
            | ExprKind::Index(a, b)
            | ExprKind::Assign {
                target: a,
                value: b,
                ..
            } => {
                visit_expr(a, program, seen, queue);
                visit_expr(b, program, seen, queue);
            }
            ExprKind::Choice(a, b, c) => {
                visit_expr(a, program, seen, queue);
                visit_expr(b, program, seen, queue);
                if let Some(alt) = c {
                    visit_expr(alt, program, seen, queue);
                }
            }
            ExprKind::Struct(base, fields) => {
                if let Some(b) = base {
                    visit_expr(b, program, seen, queue);
                }
                for (_, v) in fields {
                    visit_expr(v, program, seen, queue);
                }
            }
            _ => {}
        }
    }
    fn visit_stmt(
        s: &Stmt,
        program: &Program,
        seen: &mut std::collections::HashSet<usize>,
        queue: &mut std::collections::VecDeque<usize>,
    ) {
        match s {
            Stmt::Located(_, inner) => visit_stmt(inner, program, seen, queue),
            Stmt::Block(items) => {
                for i in items {
                    visit_stmt(i, program, seen, queue);
                }
            }
            // In Freestanding, Throw lowers directly to csxx_fail without invoking NewObject.
            Stmt::Throw(_) => {}
            Stmt::Return(Some(e)) | Stmt::Expr(e) => visit_expr(e, program, seen, queue),
            Stmt::If(c, y, n) => {
                visit_expr(c, program, seen, queue);
                visit_stmt(y, program, seen, queue);
                if let Some(alt) = n {
                    visit_stmt(alt, program, seen, queue);
                }
            }
            Stmt::While(c, b) | Stmt::Do(c, b) => {
                visit_expr(c, program, seen, queue);
                visit_stmt(b, program, seen, queue);
            }
            Stmt::For(init, cond, step, body) => {
                if let Some(i) = init {
                    visit_stmt(i, program, seen, queue);
                }
                if let Some(c) = cond {
                    visit_expr(c, program, seen, queue);
                }
                if let Some(st) = step {
                    visit_expr(st, program, seen, queue);
                }
                visit_stmt(body, program, seen, queue);
            }
            Stmt::Try { body, finally, .. } => {
                visit_stmt(body, program, seen, queue);
                if let Some(fin) = finally {
                    visit_stmt(fin, program, seen, queue);
                }
            }
            Stmt::TypeSwitch { receiver, cases } => {
                visit_expr(receiver, program, seen, queue);
                for (_, body) in cases {
                    visit_stmt(body, program, seen, queue);
                }
            }
            _ => {}
        }
    }
    while let Some(id) = queue.pop_front() {
        visit_stmt(&program.functions[id].body, program, &mut seen, &mut queue);
    }
    seen
}

fn lower(
    program: &Program,
    debug: bool,
    trace_frames: bool,
    target: Option<crate::target::TargetSpec>,
) -> Emitter {
    let mut ir = Emitter {
        debug_enabled: debug,
        freestanding: program.memory_profile.is_no_gc(),
        kernel: program.memory_profile == crate::ast::MemoryProfile::Kernel,
        target_spec: target,
        ..Default::default()
    };
    if let Some(spec) = target {
        ir.target_arch = spec.arch;
    }
    ir.records.clone_from(&program.records);
    ir.ret_types = program.functions.iter().map(|f| f.ret.clone()).collect();
    ir.stream_classes.clone_from(&program.stream_classes);
    ir.com_calls.clone_from(&program.com_calls);
    ir.structs_map = program
        .structs
        .iter()
        .map(|s| (s.name.clone(), s.clone()))
        .collect();
    ir.gc.analyze(program);
    ir.trace_frames = !ir.freestanding
        && trace_frames
        && (ir.gc.recover || program.entry.is_some_and(|e| ir.gc.throws(e)));
    ir.shared_arrays = ir.gc.array_workers
        || program.functions.iter().any(|f| {
            f.source
                .as_ref()
                .is_some_and(|(name, _)| name.contains("#worker"))
                && f.locals[..f.param_count]
                    .iter()
                    .any(|t| matches!(t, Type::Array(_) | Type::Matrix(_, _) | Type::ArrayBase))
        });
    ir.shared_references = ir.shared_arrays
        || ir.gc.stream_leases
        || (program.tasks && program.statics.iter().any(|s| s.ty.shareable_element()))
        || program
            .structs
            .iter()
            .any(|s| s.name.starts_with("#Shared<"));
    ir.cctors = program.cctors.iter().copied().collect();
    ir.static_cctors = program.statics.iter().map(|s| s.cctor).collect();
    // The WebAssembly runtime currently has one thread, as for the GC and
    // pending exception slots. Native targets need real TLS even in a
    // library with no Task.Run calls, since a foreign thread can enter it.
    if ir.target_arch != ffi::TargetArch::Wasm32 && program.statics.iter().any(|s| s.thread_local) {
        ir.thread_statics = program.statics.iter().map(|s| s.thread_local).collect();
        ir.globals
            .push_str("declare ptr @llvm.threadlocal.address.p0(ptr)\n");
    }
    ir.inline = !debug
        && crate::frontend::optimization("CSXX_INLINE")
        && ir.target_arch != ffi::TargetArch::Wasm32;
    ir.local_vectors =
        !debug && !program.array_bounds.is_empty() && ir.target_arch != ffi::TargetArch::Wasm32;
    ir.task_layout = program.tasks;
    ir.array_views = program.array_views;
    if ir.local_vectors {
        ir.globals
            .push_str("declare i32 @csxx_private_equal(ptr nocapture readonly, ptr nocapture readonly, ptr nocapture readonly, ptr nocapture readonly, i32) readonly nounwind willreturn\n");
    }
    ir.has_pool = program
        .structs
        .iter()
        .any(|s| crate::stdlib::is_pool(&s.name));
    // Reuse addresses only in code that cannot migrate between workers.
    let single = ir.gc.single_thread(program.entry);
    if !ir.freestanding && ir.inline && (single || ir.gc.worker_tls.contains(&true)) {
        ir.globals.push_str("declare ptr @csxx_due_slot() readnone nounwind willreturn speculatable\ndeclare ptr @csxx_pending_slot() readnone nounwind willreturn speculatable\n");
    }
    for (ordinal, s) in program.structs.iter().enumerate() {
        if s.name == crate::stdlib::POSTGRES {
            let field = |name: &str| s.fields.iter().position(|(_, _, n)| n == name).unwrap();
            ir.postgres_property = Some((field("IsOpen"), field("handle")));
        }
        if s.name == crate::stdlib::POSTGRES_EXCEPTION {
            // Native database jobs construct both fields on the completion heap.
            assert!(
                matches!(&s.fields[..],
                    [(_, Type::String, message), (_, Type::String, state)]
                    if message == "Message" && state == "SqlState"
                ),
                "invalid PostgresException layout"
            );
        }
        if s.name == crate::stdlib::COM_EXCEPTION {
            assert!(
                matches!(&s.fields[..],
                    [(_, Type::String, message), (_, Type::Int, hr)]
                    if message == "Message" && hr == "HResult"
                ),
                "invalid COMException layout"
            );
        }
        if s.name == crate::stdlib::WEBSOCKET_MESSAGE {
            assert!(
                matches!(&s.fields[..],
                    [(_, Type::Enum(_), kind), (_, Type::String, text), (_, Type::Array(elem), data)]
                    if kind == "MessageType" && text == "Text" && **elem == Type::Byte && data == "Data"
                ),
                "invalid WebSocketMessage layout"
            );
        }
        if ir.stream_classes.contains(&s.name) {
            // Stream property access in objects.rs relies on this shared prefix.
            assert!(
                matches!(&s.fields[..],
                    [(_, Type::Array(element), cursor), (_, Type::Long, position), (_, Type::Long, length), ..]
                    if **element == Type::Long && cursor == "cursor" && position == "Position" && length == "Length"
                ),
                "invalid Stream layout"
            );
        }
        // Identity is independent of field layout. Even empty classes and
        // distinct concrete generic types need separate tags in this program.
        ir.class_tags.insert(s.name.clone(), ordinal + 1);
        if !ir.freestanding && crate::stdlib::is_pool(&s.name) {
            // Shared has no mutable fields. A GC_LITERAL header keeps its
            // identity stable across heaps without allocating a wrapper.
            assert!(s.fields.is_empty());
            writeln!(ir.globals, "@csxx.pool.{0} = private constant %csxx.instance {{ %csxx.object zeroinitializer, ptr null, i64 {0}, [0 x i8] zeroinitializer }}", ordinal + 1).unwrap();
        }
        if !ir.freestanding && s.name == crate::stdlib::RANDOM {
            assert_eq!(s.fields.len(), 4);
            writeln!(
                ir.globals,
                "@csxx.pool.{0} = private constant {{ %csxx.object, ptr, i64, [32 x i8] }} {{ %csxx.object zeroinitializer, ptr null, i64 {0}, [32 x i8] zeroinitializer }}",
                ordinal + 1
            )
            .unwrap();
        }
        ir.field_types.insert(
            s.name.clone(),
            s.fields.iter().map(|(_, t, _)| t.clone()).collect(),
        );
        if has_custom_layout(s) {
            let computed = ffi::compute_struct_layout(s, &ir.structs_map, ir.target_arch);
            ir.custom_layouts.insert(s.name.clone(), computed);
        }
        if Type::span_layout(&s.name) {
            // All scalar views lower to %csxx.span. Their different
            // write permissions are enforced before code generation.
            spans::validate_layout(s);
        } else if crate::stdlib::is_simd_vector(&s.name) {
            // SIMD vectors lower directly to first-class LLVM `<N x T>` types.
        } else {
            writeln!(
                ir.globals,
                "{}",
                struct_declaration_with_map(s, &ir.structs_map, ir.target_arch)
            )
            .unwrap();
        }
    }
    for &cctor in &program.cctors {
        writeln!(
            ir.globals,
            "@csxx.cctor_done.{cctor} = internal global i1 false"
        )
        .unwrap();
    }
    for (id, item) in program.statics.iter().enumerate() {
        if let Some(sec) = &item.linker_section {
            ir.used_symbols.push(format!("@csxx.static.{id}"));
            writeln!(
                ir.globals,
                "@csxx.static.{id} = global {} zeroinitializer, section \"{}\", align 16",
                ty(&item.ty),
                escape(sec.as_bytes())
            )
            .unwrap();
        } else {
            let storage = if ir.thread_statics.get(id) == Some(&true) {
                "thread_local "
            } else {
                ""
            };
            // A worker can switch between isolated heaps. Its TLS address
            // identifies the field, but only the owning heap holds GC roots.
            let mut field_ty = ty(&item.ty);
            if item.thread_local {
                let layout = ir.reference_layout(&item.ty);
                if layout != "null" {
                    if ir.managed_statics.is_empty() {
                        ir.globals
                            .push_str("declare ptr @csxx_gc_thread_slot(ptr, i64, ptr) nounwind\n");
                    }
                    ir.managed_statics.insert(id, layout);
                    field_ty = "i8".into();
                }
            }
            writeln!(
                ir.globals,
                "@csxx.static.{id} = internal {storage}global {field_ty} zeroinitializer, align 16"
            )
            .unwrap();
        }
    }
    ir.register_ffi(program);
    for (id, f) in program.functions.iter().enumerate() {
        if ir.inline && ir.local_vectors && crate::hir::bounds::slice_helper(f) {
            ir.slice_helpers.insert(id);
        }
        if ir.inline
            && f.param_count == 1
            && f.ret == Type::ULong
            && f.locals[0] == Type::Struct(crate::stdlib::BYTE_VIEW.into())
            && f.source.as_ref().is_some_and(|(name, loc)| {
                loc.file == std::path::Path::new("stdlib/BinaryPrimitives.csxx")
                    && name == "System.Buffers.Binary.BinaryPrimitives.ReadUInt64LittleEndian"
            })
        {
            ir.read_le = Some(id);
            ir.globals
                .push_str("declare i64 @csxx_read_u64le(ptr nocapture readonly, ptr nocapture readonly) readonly nounwind willreturn\n");
        }
    }
    let reachable_fs =
        (ir.freestanding && program.entry.is_some()).then(|| reachable_freestanding(program));
    for (id, f) in program.functions.iter().enumerate() {
        if let Some(ref keep) = reachable_fs
            && !keep.contains(&id)
        {
            continue;
        }
        if !matches!(f.ffi, Some(crate::ast::FfiAttr::Import { .. })) && f.external.is_none() {
            ir.local_tls = !ir.freestanding
                && ir.inline
                && (single || ir.gc.worker_tls.get(id) == Some(&true));
            ir.bounds = program.array_bounds.get(id).cloned().unwrap_or_default();
            ir.function(id, f, debug);
        }
    }
    ir.emit_ffi_exports(program);
    if let Some((panic_id, takes_span)) = program.panic_handler {
        if takes_span {
            writeln!(
                ir.code,
                "\ndefine void @csxx_user_panic_handler(ptr %msg, i32 %len) nounwind {{\nentry:\n  %bits = ptrtoint ptr %msg to i64\n  %s0 = insertvalue %csxx.span zeroinitializer, i32 %len, 2\n  %s1 = insertvalue %csxx.span %s0, i64 %bits, 3\n  call void @csxx.{panic_id}(%csxx.span %s1)\n  ret void\n}}"
            )
            .unwrap();
        } else {
            writeln!(
                ir.code,
                "\ndefine void @csxx_user_panic_handler(ptr %msg, i32 %len) nounwind {{\nentry:\n  call void @csxx.{panic_id}()\n  ret void\n}}"
            )
            .unwrap();
        }
    }
    if !ir.used_symbols.is_empty() {
        let items: Vec<String> = ir.used_symbols.iter().map(|s| format!("ptr {s}")).collect();
        writeln!(
            ir.globals,
            "@llvm.used = appending global [{} x ptr] [{}], section \"llvm.metadata\"",
            items.len(),
            items.join(", ")
        )
        .unwrap();
    }
    ir
}

// Validation accepts libraries without an entry point. Reuse exactly the
// release lowering, stopping before the executable's bootstrap is emitted.
pub fn emit_functions(program: &Program) -> String {
    lower(program, false, false, None).code
}

// No host bootstrap, argument conversion, startup constructors or C runtime.
// Clang still lowers and optimizes the same CSharpX function bodies.
pub fn emit_exit(program: &Program, entry: usize) -> String {
    let ir = lower(program, false, false, None);
    let prof_meta = ir.cold_prof_metadata();
    format!(
        r#"target triple = "x86_64-unknown-linux-gnu"
{}
{}{}
define void @_start() noreturn nounwind section ".csxx" {{
entry:
  %answer = call i32 @csxx.{entry}()
  call void asm sideeffect "syscall", "{{rax}},{{rdi}},~{{rcx}},~{{r11}},~{{memory}}"(i64 231, i32 %answer)
  unreachable
}}
{prof_meta}"#,
        library::DECLARATIONS,
        ir.globals,
        ir.code
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FuzzParamKind {
    SpanByte,
    ByteArray,
}

pub fn emit_library_for_target(
    program: &Program,
    debug: bool,
    target: Option<crate::target::TargetSpec>,
) -> String {
    let mut ir = lower(program, debug, true, target);
    ir.emit_workers(program);
    let is_wasm = target.is_some_and(|t| t.is_wasm());
    let windows_codeview = target.map_or(cfg!(windows), |t| t.is_windows());
    let mut target_header = String::new();
    if let Some(spec) = target {
        if spec.is_wasm() {
            writeln!(
                target_header,
                "target datalayout = \"e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-n32:64-S128-ni:1:10:20\""
            )
            .unwrap();
        }
        writeln!(target_header, "target triple = \"{}\"", spec.llvm_triple()).unwrap();
    }
    let raw_decls = if ir.kernel {
        library::KERNEL_DECLARATIONS
    } else if ir.freestanding {
        library::FREESTANDING_DECLARATIONS
    } else {
        library::DECLARATIONS
    };
    let declarations = if is_wasm {
        std::borrow::Cow::Owned(raw_decls.replace("thread_local ", ""))
    } else {
        std::borrow::Cow::Borrowed(raw_decls)
    };
    let prof_meta = ir.cold_prof_metadata();
    format!(
        "; CSharpX\nsource_filename = \"CSharpX\"\n{target_header}\n{declarations}\n{}{}\n{}{prof_meta}",
        ir.globals,
        ir.code,
        ir.debug.finish(windows_codeview)
    )
}

pub fn emit_fuzz_for_target(
    program: &Program,
    target_fn_id: usize,
    param_kind: FuzzParamKind,
    target: Option<crate::target::TargetSpec>,
) -> String {
    let mut ir = lower(program, false, true, target);
    ir.emit_workers(program);
    let mut faults = ir.fault_setup();
    faults.push_str(&ir.class_setup(program));
    let mut target_header = String::new();
    if let Some(spec) = target {
        writeln!(target_header, "target triple = \"{}\"", spec.llvm_triple()).unwrap();
    }
    let raw_decls = if ir.kernel {
        library::KERNEL_DECLARATIONS
    } else if ir.freestanding {
        library::FREESTANDING_DECLARATIONS
    } else {
        library::DECLARATIONS
    };
    let f = &program.functions[target_fn_id];
    let mut call_args = Vec::new();
    let prep = match param_kind {
        FuzzParamKind::SpanByte => {
            call_args.push("%csxx.span %s1".to_owned());
            "  %bits = ptrtoint ptr %data to i64\n  %s0 = insertvalue %csxx.span zeroinitializer, i32 %len, 2\n  %s1 = insertvalue %csxx.span %s0, i64 %bits, 3"
        }
        FuzzParamKind::ByteArray => {
            call_args.push("ptr %arr".to_owned());
            "  %arr = call ptr @csxx_fuzz_make_byte_array(ptr %data, i32 %len)"
        }
    };
    if ir.gc.polls(target_fn_id) {
        call_args.push("ptr null".to_owned());
    }
    let joined_args = call_args.join(", ");
    let (invoke, ret_val) = match f.ret {
        Type::Void => (
            format!("  call void @csxx.{target_fn_id}({joined_args})"),
            "0",
        ),
        Type::Int => (
            format!("  %fres = call i32 @csxx.{target_fn_id}({joined_args})"),
            "%fres",
        ),
        _ => unreachable!("validated fuzz target return type"),
    };
    let check_exc = if !ir.freestanding && ir.gc.throws(target_fn_id) {
        "\n  %err = load ptr, ptr @csxx_pending\n  %has_err = icmp ne ptr %err, null\n  br i1 %has_err, label %unhandled, label %after_exc\nunhandled:\n  call void @csxx_unhandled(ptr %err)\n  unreachable\nafter_exc:"
    } else {
        ""
    };
    let gc_sweep = if !ir.freestanding {
        "\n  %due = load i32, ptr @csxx_gc_due\n  %need_gc = icmp ne i32 %due, 0\n  br i1 %need_gc, label %do_gc, label %done\ndo_gc:\n  call void @csxx_gc_collect(ptr null)\n  br label %done\ndone:"
    } else {
        ""
    };
    let extra_decl = if matches!(param_kind, FuzzParamKind::ByteArray) {
        "declare ptr @csxx_fuzz_make_byte_array(ptr, i32)\n"
    } else {
        ""
    };
    let prof_meta = ir.cold_prof_metadata();
    format!(
        r#"; CSharpX Fuzz Harness
source_filename = "CSharpX"
{target_header}
{raw_decls}
{extra_decl}{}{}
define void @csxx_fuzz_setup() {{
entry:{faults}
  ret void
}}

define i32 @csxx_fuzz_one_input(ptr %data, i32 %len) {{
entry:
{prep}
{invoke}{check_exc}{gc_sweep}
  ret i32 {ret_val}
}}
{prof_meta}"#,
        ir.globals, ir.code
    )
}

#[allow(dead_code)]
pub fn emit(program: &Program, debug: bool) -> String {
    emit_for_target(program, debug, None)
}

pub fn emit_for_target(
    program: &Program,
    debug: bool,
    target: Option<crate::target::TargetSpec>,
) -> String {
    let mut ir = lower(program, debug, true, target);
    ir.emit_workers(program);
    let mut faults = ir.fault_setup();
    faults.push_str(&ir.class_setup(program));
    let entry = program.entry.expect("only executable programs are emitted");
    let f = &program.functions[entry];
    let mut args = Vec::new();
    if f.param_count == 1 {
        args.push("ptr %args");
    }
    if ir.gc.polls(entry) {
        args.push("ptr null");
    }
    let arg = args.join(", ");
    let (main, status) = match f.ret {
        Type::Int | Type::Void if ir.gc.suspends(entry) => (
            format!(
                "call {} @csxx.{entry}({arg})\n  %result = call i32 @csxx_main_status()",
                ty(&f.ret)
            ),
            "%result",
        ),
        Type::Void => (format!("call void @csxx.{entry}({arg})"), "0"),
        Type::Int => (
            format!("%result = call i32 @csxx.{entry}({arg})"),
            "%result",
        ),
        _ => unreachable!("invalid entry point"),
    };
    let check = if ir.gc.throws(entry) {
        "
  %error = load ptr, ptr @csxx_pending
  %failed = icmp ne ptr %error, null
  br i1 %failed, label %unhandled, label %done
unhandled:
  call void @csxx_unhandled(ptr %error)
  unreachable
done:"
    } else {
        ""
    };
    let is_wasm = target.is_some_and(|t| t.is_wasm());
    let is_bare_metal = target.is_some_and(|t| t.is_bare_metal());
    let is_uefi = target.is_some_and(|t| t.is_uefi());
    let windows_codeview = target.map_or(cfg!(windows), |t| t.is_windows());
    let mut target_header = String::new();
    if let Some(spec) = target {
        if spec.is_wasm() {
            writeln!(
                target_header,
                "target datalayout = \"e-m:e-p:32:32-p10:8:8-p20:8:8-i64:64-n32:64-S128-ni:1:10:20\""
            )
            .unwrap();
        }
        writeln!(target_header, "target triple = \"{}\"", spec.llvm_triple()).unwrap();
    }
    let raw_decls = if ir.kernel {
        library::KERNEL_DECLARATIONS
    } else if ir.freestanding {
        library::FREESTANDING_DECLARATIONS
    } else {
        library::DECLARATIONS
    };
    let declarations = if is_wasm {
        std::borrow::Cow::Owned(raw_decls.replace("thread_local ", ""))
    } else {
        std::borrow::Cow::Borrowed(raw_decls)
    };
    let prof_meta = ir.cold_prof_metadata();
    if is_uefi {
        let status64 = if f.ret == Type::Int {
            "\n  %efi_status = sext i32 %result to i64"
        } else {
            ""
        };
        let efi_ret = if f.ret == Type::Int {
            "%efi_status"
        } else {
            "0"
        };
        return format!(
            r#"; CSharpX
source_filename = "CSharpX"
{target_header}
{declarations}
{}{}
define i64 @efi_main(ptr %image_handle, ptr %system_table) {{
entry:{faults}
  {main}{status64}
  ret i64 {efi_ret}
}}
{}{prof_meta}"#,
            ir.globals,
            ir.code,
            ir.debug.finish(windows_codeview)
        );
    }
    if is_bare_metal {
        return format!(
            r#"; CSharpX
source_filename = "CSharpX"
{target_header}
{declarations}
{}{}
define void @_start() noreturn nounwind {{
entry:{faults}
  {main}
  call void @csxx_kernel_halt()
  unreachable
}}
{}{prof_meta}"#,
            ir.globals,
            ir.code,
            ir.debug.finish(windows_codeview)
        );
    }
    let main_attr = if is_wasm {
        " \"wasm-export-name\"=\"main\""
    } else {
        ""
    };
    let args_setup = if ir.freestanding {
        ""
    } else {
        "\n  %args = call ptr @csxx_args(i32 %argc, ptr %argv)"
    };
    format!(
        r#"; CSharpX
source_filename = "CSharpX"
{target_header}
{declarations}
{}{}
define i32 @main(i32 %argc, ptr %argv){main_attr} {{
entry:{faults}{args_setup}
  {main}{check}
  ret i32 {status}
}}
{}{prof_meta}"#,
        ir.globals,
        ir.code,
        ir.debug.finish(windows_codeview)
    )
}

// The standalone C ABI probe must use exactly the same LLVM record type.
#[allow(dead_code)]
pub(super) fn struct_declaration(s: &crate::ast::Struct) -> String {
    let mut map = HashMap::new();
    map.insert(s.name.clone(), s.clone());
    struct_declaration_with_map(s, &map, ffi::TargetArch::host())
}

pub(crate) fn struct_declaration_with_map(
    s: &crate::ast::Struct,
    structs_map: &HashMap<String, crate::ast::Struct>,
    arch: ffi::TargetArch,
) -> String {
    let ir_name = ty(&Type::Struct(s.name.clone()));
    if let Some(count) = s.inline_array {
        let elem_ir = ty(&s.fields[0].1);
        return format!("{ir_name} = type {{ [{} x {elem_ir}] }}", count.max(1));
    }
    if has_custom_layout(s) {
        let info = ffi::compute_struct_layout(s, structs_map, arch);
        let (word_ty, word_bytes, packed) = match info.align {
            32.. if info.size.is_multiple_of(32) => ("<4 x i64>", 32, false),
            16.. if info.size.is_multiple_of(16) => ("<2 x i64>", 16, false),
            8 if info.size.is_multiple_of(8) => ("i64", 8, false),
            4 if info.size.is_multiple_of(4) => ("i32", 4, false),
            2 if info.size.is_multiple_of(2) => ("i16", 2, false),
            1 => ("i8", 1, true),
            _ => ("i8", 1, true),
        };
        let words = (info.size / word_bytes).max(1);
        return if packed {
            format!("{ir_name} = type <{{ [{words} x {word_ty}] }}>")
        } else {
            format!("{ir_name} = type {{ [{words} x {word_ty}] }}")
        };
    }
    let mut fields = s.fields.iter().map(|(_, t, _)| ty(t)).collect::<Vec<_>>();
    if fields.is_empty() {
        fields.push("i8".to_owned());
    }
    format!("{ir_name} = type {{ {} }}", fields.join(", "))
}

pub(super) fn ty(t: &Type) -> String {
    if let Some((_, lane_ty, lanes)) = crate::sema::simd::parse_simd_vector(t) {
        return format!("<{lanes} x {}>", ty(&lane_ty));
    }
    match t {
        Type::Void => "void",
        Type::Bool => "i1",
        Type::Byte | Type::SByte => "i8",
        Type::Short | Type::UShort | Type::Char | Type::Half | Type::BFloat16 => "i16",
        Type::Int | Type::UInt => "i32",
        Type::Long | Type::ULong => "i64",
        Type::Decimal => "i128",
        Type::Enum(def) => return ty(&def.underlying()),
        Type::Float => "float",
        Type::Double => "double",
        Type::Annotated(_) | Type::Generic(..) => {
            unreachable!("generic types must be specialized before lowering")
        }
        Type::Struct(_) if t.span_view() => "%csxx.span",
        Type::Struct(name) => return format!("%\"struct.{name}\""),
        Type::Task(_)
        | Type::Matrix(_, _)
        | Type::ArrayBase
        | Type::Array(_)
        | Type::Pointer(_)
        | Type::ByRef(..)
        | Type::Null
        | Type::String
        | Type::Class(_) => "ptr",
    }
    .into()
}

fn escape(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for &byte in bytes {
        if (32..=126).contains(&byte) && !matches!(byte, b'"' | b'\\') {
            text.push(byte as char);
        } else {
            write!(text, "\\{byte:02X}").unwrap();
        }
    }
    text
}

// Query LLVM's target data layout, including struct padding and pointer width.
fn stride(t: &Type) -> String {
    format!(
        "ptrtoint (ptr getelementptr ({}, ptr null, i32 1) to i64)",
        ty(t)
    )
}

#[derive(Clone, Copy)]
struct Label(&'static str, usize);

impl Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.0, self.1)
    }
}

#[derive(Default)]
struct Emitter {
    bounds: crate::hir::bounds::Facts,
    debug_enabled: bool,
    has_cold_prof: bool,
    freestanding: bool,
    kernel: bool,
    local_vectors: bool,
    task_layout: bool,
    array_views: bool,
    has_pool: bool,
    inline: bool,
    local_tls: bool,
    read_le: Option<usize>,
    slice_helpers: std::collections::HashSet<usize>,
    ranges: Vec<(usize, usize)>, // vector slot and induction slot of an active loop
    records: std::collections::HashSet<String>,
    ret_types: Vec<Type>,
    postgres_property: Option<(usize, usize)>,
    stream_classes: std::collections::HashSet<String>,
    shared_arrays: bool,
    shared_references: bool,
    workers: std::collections::BTreeSet<usize>,
    coroutine: Option<coroutines::Coroutine>,
    has_coroutines: bool,
    trace_frames: bool,
    current_fn: Option<usize>,
    cctors: std::collections::HashSet<usize>,
    static_cctors: Vec<Option<usize>>,
    thread_statics: Vec<bool>,
    managed_statics: HashMap<usize, String>,
    current_method: Option<(String, String)>,
    current_line: usize,
    frames: HashMap<String, usize>,
    strings: HashMap<String, usize>,
    enum_text_helpers: HashMap<String, usize>,
    class_tags: HashMap<String, usize>,
    // Exact element type identities live in this linked program, like class tags.
    array_tags: HashMap<Type, u32>,
    box_tags: HashMap<Type, u64>,
    field_types: HashMap<String, Vec<Type>>,
    target_arch: ffi::TargetArch,
    target_spec: Option<crate::target::TargetSpec>,
    com_calls: Vec<crate::hir::ComCallSpec>,
    structs_map: HashMap<String, crate::ast::Struct>,
    custom_layouts: HashMap<String, ffi::ComputedStructLayout>,
    simd_decls: std::collections::HashSet<String>,
    used_symbols: Vec<String>,
    guid_globals: HashMap<[u8; 16], String>,
    ffi_imports: HashMap<usize, ffi::FfiImport>,
    ffi_exports: HashMap<usize, ffi::FfiExport>,
    ffi_cstrings: usize,
    globals: String,
    code: String,
    stack_slots: String,
    debug: debug::DebugInfo,
    gc: gc::Collector,
    exceptions: exceptions::Exceptions,
    location: Option<usize>,
    next: usize,
    open: Option<Label>,               // None immediately after a terminator
    loops: Vec<(Label, Label, usize)>, // break, continue, enclosing finally depth
}

impl Emitter {
    fn literal(&mut self, text: &str) -> String {
        if let Some(id) = self.strings.get(text) {
            return format!("@.str.{id}");
        }
        let id = self.strings.len();
        self.strings.insert(text.to_owned(), id);
        let symbol = format!("@.str.{id}");
        // Mirror the immutable Text header from runtime/csxx.c. Repeated
        // evaluation of a literal, including in loops, allocates nothing.
        let data = format!("[{} x i8]", text.len() + 1);
        write!(
            self.globals,
            "{symbol} = private unnamed_addr constant {{ %csxx.object, i32, i32, {data} }} {{ %csxx.object zeroinitializer, i32 {}, i32 {}, {data} c\"",
            text.len(),
            text.encode_utf16().count()
        )
        .unwrap();
        self.globals.push_str(&escape(text.as_bytes()));
        self.globals.push_str("\\00\" }, align 8\n");
        symbol
    }

    fn function(&mut self, id: usize, function: &Function, debug: bool) {
        self.next = 0;
        self.current_fn = Some(id);
        self.current_method = function.source.as_ref().and_then(|(name, loc)| {
            let clean = name.strip_suffix(".#beforeAwait").unwrap_or(name);
            (!clean.starts_with('#')).then(|| (clean.to_owned(), loc.file.display().to_string()))
        });
        self.current_line = function.source.as_ref().map_or(0, |(_, loc)| loc.line);
        if let Some((name, _)) = &function.source
            && name == crate::sema::linq::FUSED
        {
            writeln!(self.code, "; {name}").unwrap();
        }
        self.gc.begin(id, function);
        let param_types = &function.locals[..function.param_count];
        let mut params = Vec::new();
        for (i, t) in param_types.iter().enumerate() {
            params.push(format!("{} %arg{i}", ty(t)));
        }
        if self.gc.polls(id) {
            params.push("ptr %gc.parent".to_owned());
        }
        let metadata = if debug {
            self.debug.function(id, function)
        } else {
            String::new()
        };
        let attr = if self.gc.suspends(id) {
            " presplitcoroutine"
        } else if function.separate_frame {
            // Keep bounded stack storage out of the coroutine frame.
            " noinline"
        } else if self.slice_helpers.contains(&id) || self.read_le == Some(id) {
            // Valid byte reads and slices are already lowered at the call site.
            // Keep the exception constructor out of the hot caller.
            " cold noinline"
        } else if self.inline && !self.gc.polls(id) && self.bounds.inline(function) {
            // Expose range guards and constants even when cold exception
            // paths exceed LLVM's ordinary inlining budget.
            " alwaysinline"
        } else {
            ""
        };
        let nounwind_attr = if !debug && !self.gc.throws(id) && !self.gc.suspends(id) {
            " nounwind"
        } else {
            ""
        };
        let section_attr = if let Some(sec) = &function.linker_section {
            if function.ffi.is_none() {
                self.used_symbols.push(format!("@csxx.{id}"));
            }
            format!(" section \"{}\"", escape(sec.as_bytes()))
        } else {
            String::new()
        };
        let fn_linkage = if function.linker_section.is_some() && function.ffi.is_none() {
            ""
        } else {
            "internal "
        };
        writeln!(
            self.code,
            "\ndefine {fn_linkage}{} @csxx.{id}({}){attr}{nounwind_attr}{section_attr}{metadata} {{",
            ty(&function.ret),
            params.join(", ")
        )
        .unwrap();
        self.start(Label("entry", 0));
        if self.gc.suspends(id) {
            self.begin_coroutine(&function.ret);
        }
        let entry = self.code.len();
        // Keep mutable locals in the entry block so mem2reg can construct SSA.
        for (i, t) in function.locals.iter().enumerate() {
            if let Some(word) = self.gc.frame_slot(i) {
                self.line(format_args!(
                    "%slot{i} = getelementptr ptr, ptr %gc.frame, i64 {word}"
                ));
                if i >= function.param_count {
                    self.line(format_args!("store ptr null, ptr %slot{i}"));
                }
                continue;
            }
            self.line(format_args!("%slot{i} = alloca {}", ty(t)));
            // SplitView can read its own previous scratch table. Functions
            // without safepoints skip init_roots, even on the first use.
            if !self.gc.polls(id)
                && i >= function.param_count
                && matches!(t, Type::Array(elem) if **elem == Type::String)
            {
                self.line(format_args!("store ptr null, ptr %slot{i}"));
            }
        }
        for (i, t) in param_types.iter().enumerate() {
            if self.gc.suspends(id)
                && let Type::ByRef(inner, false) = t
            {
                let copy = self.value(format_args!("alloca {}", ty(inner)));
                let loaded = self.value(format_args!("load {}, ptr %arg{i}", ty(inner)));
                self.line(format_args!("store {} {loaded}, ptr {copy}", ty(inner)));
                self.line(format_args!("store ptr {copy}, ptr %slot{i}"));
            } else {
                self.line(format_args!("store {} %arg{i}, ptr %slot{i}", ty(t)));
            }
        }
        if debug {
            self.debug
                .declare_locals(function, self.gc.suspends(id), &mut self.code);
        }
        self.begin_exceptions(function);
        self.init_roots(function.param_count);
        self.init_bounds(id, function);
        if self.cctors.contains(&id) {
            let done = self.value(format_args!("load i1, ptr @csxx.cctor_done.{id}"));
            let skip = self.label("cctor.skip");
            let run = self.label("cctor.run");
            self.branch(&done, skip, run);
            self.start(skip);
            self.emit_return(None);
            self.start(run);
            self.line(format_args!("store i1 true, ptr @csxx.cctor_done.{id}"));
        }
        self.stmt(&function.body);
        if self.open.is_some() {
            // Non-void fallthrough was rejected by the type checker. A loop
            // with no exit may still have an unreferenced end block.
            if function.ret == Type::Void {
                self.emit_return(None);
            } else {
                self.end("unreachable");
            }
        }
        self.finish_exceptions(&function.ret);
        self.finish_coroutine();
        self.finish_frame(entry);
        if !self.stack_slots.is_empty() {
            self.code.insert_str(entry, &self.stack_slots);
            self.stack_slots.clear();
        }
        self.code.push_str("}\n");
        self.current_fn = None;
        self.current_method = None;
        self.current_line = 0;
    }

    pub(super) fn emit_record_frame(&mut self, reset: bool) {
        if !self.trace_frames {
            return;
        }
        let Some((method, file)) = &self.current_method else {
            return;
        };
        let text = if self.current_line > 0 {
            format!("   at {method}() in {file}:line {}", self.current_line)
        } else {
            format!("   at {method}()")
        };
        let id = if let Some(&existing) = self.frames.get(&text) {
            existing
        } else {
            let id = self.frames.len();
            let len = text.len() + 1;
            writeln!(
                self.globals,
                "@csxx.frame.{id} = private unnamed_addr constant [{len} x i8] c\"{}\\00\"",
                escape(text.as_bytes())
            )
            .unwrap();
            self.frames.insert(text, id);
            id
        };
        self.line(format_args!(
            "call void @csxx_record_frame(ptr @csxx.frame.{id}, i32 {})",
            i32::from(reset)
        ));
    }

    fn label(&mut self, name: &'static str) -> Label {
        self.next += 1;
        Label(name, self.next)
    }

    fn start(&mut self, label: Label) {
        debug_assert!(self.open.is_none());
        writeln!(self.code, "{label}:").unwrap();
        self.open = Some(label);
    }

    fn line(&mut self, op: impl Display) {
        debug_assert!(self.open.is_some());
        write!(self.code, "  {op}").unwrap();
        if let Some(id) = self.location {
            write!(self.code, ", !dbg !{id}").unwrap();
        }
        self.code.push('\n');
    }

    fn value(&mut self, op: impl Display) -> String {
        self.next += 1;
        let name = format!("%v{}", self.next);
        self.line(format_args!("{name} = {op}"));
        name
    }

    fn end(&mut self, op: impl Display) {
        self.line(op);
        self.open = None;
    }

    fn jump(&mut self, target: Label) {
        if self.open.is_some() {
            self.end(format_args!("br label %{target}"));
        }
    }

    fn branch(&mut self, cond: &str, yes: Label, no: Label) {
        self.end(format_args!("br i1 {cond}, label %{yes}, label %{no}"));
    }

    pub(super) fn branch_cold_yes(&mut self, cond: &str, cold_yes: Label, hot_no: Label) {
        if !self.debug_enabled {
            self.has_cold_prof = true;
            self.end(format_args!(
                "br i1 {cond}, label %{cold_yes}, label %{hot_no}, !prof !0"
            ));
        } else {
            self.branch(cond, cold_yes, hot_no);
        }
    }

    fn cold_prof_metadata(&self) -> &'static str {
        if self.has_cold_prof {
            "\n!0 = !{!\"branch_weights\", i32 1, i32 2000}\n"
        } else {
            ""
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Try {
                body,
                catches,
                finally,
            } => self.try_block(body, catches, finally.as_deref()),
            Stmt::Throw(e) => self.throw_exception(e),
            Stmt::Located(line, inner) => {
                let outer = self.location;
                let outer_line = self.current_line;
                self.current_line = *line;
                self.location = self.debug.location(*line);
                self.stmt(inner);
                self.location = outer;
                self.current_line = outer_line;
            }
            Stmt::Block(items) => {
                for item in items {
                    if self.open.is_none() {
                        break;
                    }
                    self.stmt(item);
                }
            }
            Stmt::Expr(e) => {
                self.full_expr(e);
            }
            Stmt::If(cond, yes, no) => {
                let test = self.full_expr(cond);
                let then_block = self.label("if.then");
                let join = self.label("if.end");
                let otherwise = no.as_ref().map(|_| self.label("if.else")).unwrap_or(join);
                self.branch(&test, then_block, otherwise);
                self.start(then_block);
                self.stmt(yes);
                let then_falls_through = self.open.is_some();
                self.jump(join);
                if let Some(no) = no {
                    self.start(otherwise);
                    self.stmt(no);
                    if !then_falls_through && self.open.is_none() {
                        return;
                    }
                    self.jump(join);
                }
                self.start(join);
            }
            Stmt::Do(test, body) => {
                let start = self.label("do.body");
                let next = self.label("do.test");
                let end = self.label("do.end");
                self.jump(start);
                self.start(start);
                self.poll(Some(test), None, body);
                self.loops.push((end, next, self.exceptions.depth()));
                self.stmt(body);
                self.loops.pop();
                self.jump(next);
                self.start(next);
                let flag = self.full_expr(test);
                self.branch(&flag, start, end);
                self.start(end);
            }
            Stmt::While(test, body) => {
                if self.local_vectors
                    && let Some(scan) = self.bounds.byte_comparison(test, body)
                {
                    self.compare_loop(&scan, test, body);
                } else {
                    self.loop_body(Some(test), None, body);
                }
            }
            Stmt::For(init, test, step, body) => {
                if let Some(init) = init {
                    self.stmt(init);
                }
                let depth = self.ranges.len();
                self.ranges.extend(self.bounds.for_range(
                    init.as_deref(),
                    test.as_ref(),
                    step.as_ref(),
                ));
                self.loop_body(test.as_ref(), step.as_ref(), body);
                self.ranges.truncate(depth);
            }
            Stmt::Return(e) => self.return_value(e.as_ref()),
            Stmt::Unreachable => self.fail("CSharpX runtime error: invalid interface dispatch\n"),
            Stmt::TypeSwitch { receiver, cases } => {
                let obj = self.full_expr(receiver);
                self.check_receiver(&obj);
                let miss = self.label("typeswitch.miss");
                let mut valid_cases: Vec<(usize, &Stmt)> = Vec::with_capacity(cases.len());
                for (class, body) in cases {
                    if let Some(&id) = self.class_tags.get(class.as_str()) {
                        valid_cases.push((id, body));
                    }
                }
                if valid_cases.is_empty() {
                    self.jump(miss);
                    self.start(miss);
                    self.fail("CSharpX runtime error: invalid interface dispatch\n");
                } else {
                    let tag64 = self.instance_tag(&obj);
                    let tag = self.value(format_args!("trunc i64 {tag64} to i32"));
                    let join = self.label("typeswitch.end");
                    let mut targets = Vec::with_capacity(valid_cases.len());
                    let mut table = String::new();
                    for &(id, _) in &valid_cases {
                        let lbl = self.label("typeswitch.case");
                        write!(table, " i32 {id}, label %{lbl}").unwrap();
                        targets.push(lbl);
                    }
                    self.end(format_args!("switch i32 {tag}, label %{miss} [{table} ]"));
                    let mut any_falls_through = false;
                    for (lbl, (_, body)) in targets.into_iter().zip(valid_cases) {
                        self.start(lbl);
                        self.stmt(body);
                        if self.open.is_some() {
                            any_falls_through = true;
                            self.jump(join);
                        }
                    }
                    self.start(miss);
                    self.fail("CSharpX runtime error: invalid interface dispatch\n");
                    if any_falls_through {
                        self.start(join);
                    }
                }
            }
            Stmt::Break | Stmt::Continue => {
                let (exit, next, depth) = *self.loops.last().unwrap();
                self.transfer(
                    if matches!(stmt, Stmt::Break) {
                        exit
                    } else {
                        next
                    },
                    depth,
                );
            }
        }
    }

    fn loop_body(&mut self, test: Option<&Expr>, step: Option<&Expr>, body: &Stmt) {
        let head = self.label("loop.test");
        let body_label = self.label("loop.body");
        let next = step.map(|_| self.label("loop.step")).unwrap_or(head);
        let exit = self.label("loop.end");
        self.jump(head);
        self.start(head);
        self.poll(test, step, body);
        if let Some(test) = test {
            let value = self.full_expr(test);
            self.branch(&value, body_label, exit);
        } else {
            self.jump(body_label);
        }
        self.start(body_label);
        self.loops.push((exit, next, self.exceptions.depth()));
        self.stmt(body);
        self.loops.pop();
        self.jump(next);
        if let Some(step) = step {
            self.start(next);
            self.full_expr(step);
            self.jump(head);
        }
        self.start(exit);
    }

    fn full_expr(&mut self, expr: &Expr) -> String {
        let result = self.expr(expr);
        self.gc.temporaries.clear();
        result
    }

    // An operand stays live until its enclosing expression has consumed it.
    // This includes array owners while computing indices or assignment RHSs.
    fn expr(&mut self, expr: &Expr) -> String {
        if let ExprKind::Borrow(target) = &expr.kind {
            // Keep the storage owner alive while the raw address is passed
            // through the remaining arguments and into the native call.
            return self.address(target);
        }
        let base = self.gc.temporaries.len();
        let result = self.operand(expr);
        self.gc.temporaries.truncate(base);
        self.gc.hold(&expr.ty, &result);
        result
    }

    // The returned operand is empty for void expressions, which the checker
    // permits only when their result is unused.
    fn operand(&mut self, expr: &Expr) -> String {
        let t = ty(&expr.ty);
        match &expr.kind {
            ExprKind::Sequence(init, value) => {
                self.expr(init);
                self.expr(value)
            }
            ExprKind::Choice(test, yes, Some(no))
                if matches!(
                    no.kind,
                    ExprKind::Builtin(crate::hir::Builtin::UnreachableValue, _)
                ) =>
            {
                let _ = self.expr(test);
                self.expr(yes)
            }
            ExprKind::Choice(test, yes, no) => {
                let flag = self.expr(test);
                self.select_branch(
                    &flag,
                    &expr.ty,
                    |ir| ir.expr(yes),
                    |ir| no.as_deref().map_or_else(String::new, |v| ir.expr(v)),
                )
            }
            ExprKind::Const(n) => n.to_string(),
            ExprKind::Float(v) => format!("0x{:016X}", v.to_bits()),
            ExprKind::Decimal([lo, hi]) => ((u128::from(*hi) << 64) | u128::from(*lo)).to_string(),
            ExprKind::Null => "null".into(),
            ExprKind::String(s) => self.literal(s),
            ExprKind::AsInterface(inner) => self.expr(inner),
            ExprKind::IsInstance(inner, class) => {
                let object = self.expr(inner);
                self.is_instance(&object, class)
            }
            ExprKind::Address(i) => format!("%slot{i}"),
            ExprKind::Borrow(_) => unreachable!("borrow retains its target's owner"),
            ExprKind::ObjectField(obj, index)
                if matches!(&obj.ty, Type::Class(name) if name == crate::stdlib::POSTGRES)
                    && self
                        .postgres_property
                        .is_some_and(|(property, _)| property == *index) =>
            {
                // An async completion updates only the native, retained lease.
                let receiver = self.expr(obj);
                let slot = self.object_field(&obj.ty, &receiver, self.postgres_property.unwrap().1);
                let handle = self.value(format_args!("load ptr, ptr {slot}"));
                let state = self.value(format_args!("call i32 @csxx_postgres_state(ptr {handle})"));
                self.value(format_args!("trunc i32 {state} to i1"))
            }
            ExprKind::ObjectField(obj, _) if obj.ty.shared_cell() && expr.ty == Type::String => {
                let receiver = self.expr(obj);
                self.value(format_args!(
                    "call ptr @csxx_shared_read_text(ptr {receiver})"
                ))
            }
            ExprKind::Load(_)
            | ExprKind::Static(_)
            | ExprKind::Cell(..)
            | ExprKind::Index(..)
            | ExprKind::Deref(_)
            | ExprKind::ObjectField(..) => {
                let address = self.address(expr);
                self.load_at(expr, &address)
            }
            ExprKind::Field(base, field) => {
                if let Type::Struct(name) = &base.ty
                    && self.custom_layouts.contains_key(name)
                {
                    if Self::is_addressable_expr(base) {
                        let address = self.address(expr);
                        return self.load_at(expr, &address);
                    }
                    let obj = self.expr(base);
                    let info = self.custom_layouts[name].clone();
                    let base_ir = ty(&base.ty);
                    let slot = self.entry_alloca(&base_ir, info.align);
                    self.line(format_args!(
                        "store {base_ir} {obj}, ptr {slot}, align {}",
                        info.align
                    ));
                    let off = info.field_offsets[*field];
                    let al = info.field_aligns[*field];
                    let faddr = if off == 0 {
                        slot
                    } else {
                        self.value(format_args!("getelementptr i8, ptr {slot}, i64 {off}"))
                    };
                    return self.value(format_args!("load {t}, ptr {faddr}, align {al}"));
                }
                let obj = self.expr(base);
                self.value(format_args!("extractvalue {} {obj}, {field}", ty(&base.ty)))
            }
            ExprKind::Struct(base, fields) => {
                if let Type::Struct(name) = &expr.ty
                    && self.custom_layouts.contains_key(name)
                {
                    let info = self.custom_layouts[name].clone();
                    let slot = self.entry_alloca(&t, info.align);
                    match base {
                        Some(value) => {
                            let snap = self.expr(value);
                            self.line(format_args!(
                                "store {t} {snap}, ptr {slot}, align {}",
                                info.align
                            ));
                        }
                        None => {
                            self.line(format_args!(
                                "store {t} zeroinitializer, ptr {slot}, align {}",
                                info.align
                            ));
                        }
                    }
                    for (index, e) in fields {
                        let v = self.expr(e);
                        let off = info.field_offsets[*index];
                        let al = info.field_aligns[*index];
                        let faddr = if off == 0 {
                            slot.clone()
                        } else {
                            self.value(format_args!("getelementptr i8, ptr {slot}, i64 {off}"))
                        };
                        self.line(format_args!(
                            "store {} {v}, ptr {faddr}, align {al}",
                            ty(&e.ty)
                        ));
                    }
                    return self.value(format_args!("load {t}, ptr {slot}, align {}", info.align));
                }
                // Capture the whole value before evaluating the first update.
                // self.expr also roots nested references through later calls.
                let mut object = match base {
                    Some(value) => self.expr(value),
                    None => "zeroinitializer".to_owned(),
                };
                for (index, e) in fields {
                    let v = self.expr(e);
                    object = self.value(format_args!(
                        "insertvalue {t} {object}, {} {v}, {index}",
                        ty(&e.ty)
                    ));
                }
                object
            }
            ExprKind::NewObject {
                constructor,
                args,
                fields,
            } => self.new_object(&expr.ty, *constructor, args, fields),
            ExprKind::RecordCopy(base, fields) => self.copy_record(base, fields),
            ExprKind::CollectionInit(object, calls) => {
                let receiver = self.expr(object);
                let retained = self.gc.temporaries.len();
                for (id, args) in calls {
                    let operands = self.arguments(args);
                    let ret = self.ret_types[*id].clone();
                    self.invoke(*id, &ret, Some(&receiver), operands);
                    self.gc.temporaries.truncate(retained);
                }
                receiver
            }
            ExprKind::Length(base) => {
                let v = self.expr(base);
                if let Some(slot) = self.bounds.vector(base) {
                    return self.vector_length(slot, &v);
                }
                if self.local_vectors
                    && matches!(&base.kind, ExprKind::ObjectField(..))
                    && matches!(base.ty, Type::Array(_))
                {
                    return self.field_length(&v);
                }
                self.check_length(&v, &base.ty);
                let len = if base.ty == Type::String {
                    "csxx_strlen"
                } else {
                    "csxx_length"
                };
                self.value(format_args!("call i32 @{len}(ptr {v})"))
            }
            ExprKind::Array(_, values) | ExprKind::Matrix(_, values) => {
                let (Type::Array(item) | Type::Matrix(item, _)) = &expr.ty else {
                    unreachable!()
                };
                let call = match &expr.kind {
                    ExprKind::Matrix(dims, _) => {
                        let dims: Vec<_> = dims.iter().map(|dim| self.expr(dim)).collect();
                        if let [rows, cols] = dims.as_slice() {
                            format!("@csxx_matrix(i32 {rows}, i32 {cols}")
                        } else {
                            let shape = self.dimension_vector(&dims);
                            format!("@csxx_rectangular(i32 {}, ptr {shape}", dims.len())
                        }
                    }
                    ExprKind::Array(len, _) => format!("@csxx_array(i32 {}", self.expr(len)),
                    _ => unreachable!(),
                };
                let size = stride(item);
                let layout = self.reference_layout(item);
                let array = self.value(format_args!("call ptr {call}, i64 {size}, ptr {layout})"));
                self.checked_pointer(&array);
                self.gc.hold(&expr.ty, &array);
                let base = self.gc.temporaries.len();
                for (index, e) in values.iter().enumerate() {
                    let v = self.expr(e);
                    let slot = self.value(format_args!(
                        "call ptr @csxx_at(ptr {array}, i32 {index}, i64 {size})"
                    ));
                    self.line(format_args!("store {} {v}, ptr {slot}", ty(item)));
                    self.gc.temporaries.truncate(base);
                }
                array
            }
            ExprKind::Widen(e) => {
                let arg = self.expr(e);
                if let (Type::Struct(src), Type::Struct(dst)) = (&e.ty, &expr.ty) {
                    let src_in = &self.field_types[src][0].clone();
                    let dst_in = &self.field_types[dst][0].clone();
                    let src_t = ty(&e.ty);
                    let dst_t = ty(&expr.ty);
                    let has = self.value(format_args!("extractvalue {src_t} {arg}, 1"));
                    return self.select_branch(
                        &has,
                        &expr.ty,
                        |ir| {
                            let raw = ir.value(format_args!("extractvalue {src_t} {arg}, 0"));
                            let wide = ir.numeric_cast(src_in, dst_in, raw, false);
                            let s1 = ir.value(format_args!(
                                "insertvalue {dst_t} zeroinitializer, {} {wide}, 0",
                                ty(dst_in)
                            ));
                            ir.value(format_args!("insertvalue {dst_t} {s1}, i1 true, 1"))
                        },
                        |_| "zeroinitializer".into(),
                    );
                }
                self.numeric_cast(&e.ty, &expr.ty, arg, false)
            }
            ExprKind::Unary(op, e) => {
                let arg = self.expr(e);
                match op.as_str() {
                    "-" if expr.ty == Type::Decimal => {
                        self.value(format_args!("xor i128 {arg}, {}", 1u128 << 127))
                    }
                    "-" if expr.ty.floating() => self.value(format_args!("fneg {t} {arg}")),
                    "checked-" => self.checked_arithmetic("-", &expr.ty, "0", &arg),
                    "-" => self.value(format_args!("sub {t} 0, {arg}")),
                    "~" | "!" => self.value(format_args!("xor {t} {arg}, -1")),
                    _ => unreachable!("unknown unary operator {op}"),
                }
            }
            ExprKind::Binary(op, a, b) => {
                let left = self.expr(a);
                self.binary(op, &a.ty, left, b)
            }
            ExprKind::Assign {
                target,
                op,
                value,
                postfix,
            } => {
                if let ExprKind::ObjectField(obj, _) = &target.kind
                    && obj.ty.shared_cell()
                    && target.ty == Type::String
                {
                    return self.assign_text(obj, op.as_deref(), value);
                }
                if matches!(target.kind, ExprKind::Item { .. }) {
                    return self.assign_item(target, op.as_deref(), value, *postfix);
                }
                // Direct stores check the receiver and bounds after evaluating
                // the RHS. Compound assignments must load the old value first.
                if op.is_none()
                    && let ExprKind::Cell(base, indices) = &target.kind
                {
                    let array = self.expr(base);
                    let indices: Vec<_> = indices.iter().map(|index| self.expr(index)).collect();
                    let new = self.expr(value);
                    let address = self.cell_slot(&array, &indices, &target.ty);
                    self.store_at(target, &new, &address);
                    return new;
                }
                if op.is_none()
                    && let ExprKind::Index(array, index) = &target.kind
                    // A span or inline-array indexer acquires the checked address directly.
                    && !array.ty.span_view()
                    && self.inline_array_count(&array.ty).is_none()
                {
                    let base = self.expr(array);
                    let ix = self.expr(index);
                    let new = self.expr(value);
                    let address = self.index_slot(target, &base, &ix);
                    self.store_at(target, &new, &address);
                    return new;
                }
                if op.is_none()
                    && let ExprKind::ObjectField(obj, field) = &target.kind
                {
                    let receiver = self.expr(obj);
                    let new = self.expr(value);
                    let address = self.object_field(&obj.ty, &receiver, *field);
                    self.store_at(target, &new, &address);
                    return new;
                }
                if op.is_none() && matches!(target.kind, ExprKind::Static(_)) {
                    let new = self.expr(value);
                    let address = self.address(target);
                    self.store_at(target, &new, &address);
                    return new;
                }
                let address = self.address(target);
                let (new, old) = if let Some(op) = op {
                    let old = self.load_at(target, &address);
                    self.gc.hold(&target.ty, &old);
                    if op == "??" {
                        let flag = if target.ty.reference() {
                            self.value(format_args!("icmp eq ptr {old}, null"))
                        } else {
                            let has = self
                                .value(format_args!("extractvalue {} {old}, 1", ty(&target.ty)));
                            self.value(format_args!("xor i1 {has}, true"))
                        };
                        return self.select_branch(
                            &flag,
                            &target.ty,
                            |ir| {
                                let new = ir.expr(value);
                                ir.store_at(target, &new, &address);
                                new
                            },
                            |_| old,
                        );
                    }
                    (self.binary(op, &target.ty, old.clone(), value), Some(old))
                } else {
                    (self.expr(value), None)
                };
                self.store_at(target, &new, &address);
                if let Some(slot) = self.bounds.vector(target) {
                    self.save_vector(slot, &target.ty, &new);
                }
                if *postfix { old.unwrap() } else { new }
            }
            ExprKind::Call(id, args) if self.read_le == Some(*id) => {
                self.read_little_endian(*id, &args[0])
            }
            ExprKind::Call(id, args) if self.ffi_imports.contains_key(id) => {
                self.invoke_ffi(*id, args)
            }
            ExprKind::Call(id, args) if self.slice_helpers.contains(id) => {
                self.slice_call(*id, &expr.ty, args)
            }
            ExprKind::Call(id, args) => {
                let operands = self.arguments(args);
                self.invoke(*id, &expr.ty, None, operands)
            }
            ExprKind::InstanceCall(id, obj, args) => {
                let receiver = self.expr(obj);
                let operands = self.arguments(args);
                self.check_receiver(&receiver);
                self.invoke(*id, &expr.ty, Some(&receiver), operands)
            }
            ExprKind::Item {
                receiver,
                index,
                get,
                ..
            } => {
                let object = self.expr(receiver);
                let key = self.argument(index);
                self.check_receiver(&object);
                self.invoke(*get, &expr.ty, Some(&object), vec![key])
            }
            ExprKind::Builtin(op, args) => self.builtin(*op, &expr.ty, args),
        }
    }

    fn arguments(&mut self, args: &[Expr]) -> Vec<String> {
        args.iter().map(|e| self.argument(e)).collect()
    }

    fn argument(&mut self, expr: &Expr) -> String {
        format!("{} {}", ty(&expr.ty), self.expr(expr))
    }

    fn invoke(
        &mut self,
        id: usize,
        ret: &Type,
        receiver: Option<&str>,
        mut operands: Vec<String>,
    ) -> String {
        if let Some(object) = receiver {
            operands.insert(0, format!("ptr {object}"));
        }
        if self.gc.polls(id) {
            operands.push(format!("ptr {}", self.frame()));
        }
        let name = format!("csxx.{id}");
        let call = format!("call {} @{name}({})", ty(ret), operands.join(", "));
        let result = if *ret == Type::Void {
            self.line(call);
            String::new()
        } else {
            self.value(call)
        };
        if self.gc.throws(id) {
            self.check_exception();
        }
        result
    }

    // Keep coordinate vectors off the managed heap. This is an entry-block
    // alloca even when the access is nested in a long-running loop. Evaluate
    // all operands before materializing it, in C# source order.
    fn dimension_vector(&mut self, coordinates: &[String]) -> String {
        let vector = self.entry_alloca(&format!("[{} x i32]", coordinates.len()), 4);
        for (i, value) in coordinates.iter().enumerate() {
            let slot = self.value(format_args!("getelementptr i32, ptr {vector}, i32 {i}"));
            self.line(format_args!("store i32 {value}, ptr {slot}, align 4"));
        }
        vector
    }

    fn cell_slot(&mut self, base: &str, indices: &[String], element: &Type) -> String {
        let size = stride(element);
        let address = if let [row, col] = indices {
            self.value(format_args!(
                "call ptr @csxx_at2(ptr {base}, i32 {row}, i32 {col}, i64 {size})"
            ))
        } else {
            let vector = self.dimension_vector(indices);
            self.value(format_args!(
                "call ptr @csxx_at_rank(ptr {base}, i32 {}, ptr {vector}, i64 {size})",
                indices.len()
            ))
        };
        self.checked_pointer(&address);
        address
    }

    fn array_slot(&mut self, base: &str, index: &str, element: &Type) -> String {
        let address = self.value(format_args!(
            "call ptr @csxx_at(ptr {base}, i32 {index}, i64 {})",
            stride(element)
        ));
        self.checked_pointer(&address);
        address
    }

    fn is_addressable_expr(target: &Expr) -> bool {
        match &target.kind {
            ExprKind::Load(_)
            | ExprKind::Static(_)
            | ExprKind::Deref(_)
            | ExprKind::ObjectField(..)
            | ExprKind::Cell(..) => true,
            ExprKind::Field(obj, _) => Self::is_addressable_expr(obj),
            ExprKind::Index(arr, _) => {
                arr.ty.reference() || arr.ty.span_view() || Self::is_addressable_expr(arr)
            }
            _ => false,
        }
    }

    fn inline_array_count(&self, t: &Type) -> Option<u32> {
        let Type::Struct(name) = t else {
            return None;
        };
        self.structs_map.get(name)?.inline_array
    }

    fn address(&mut self, target: &Expr) -> String {
        match &target.kind {
            ExprKind::Load(i) => format!("%slot{i}"),
            ExprKind::Static(id) => {
                if let Some(Some(cctor)) = self.static_cctors.get(*id).copied()
                    && self.current_fn != Some(cctor)
                {
                    let saved = self.location;
                    if self.location.is_none() && self.current_line > 0 {
                        self.location = self.debug.location(self.current_line);
                    }
                    let done = self.value(format_args!("load i1, ptr @csxx.cctor_done.{cctor}"));
                    let ready = self.label("cctor.ready");
                    let init = self.label("cctor.init");
                    self.branch(&done, ready, init);
                    self.start(init);
                    self.invoke(cctor, &Type::Void, None, vec![]);
                    self.jump(ready);
                    self.start(ready);
                    self.location = saved;
                }
                let key = if self.thread_statics.get(*id) == Some(&true) {
                    self.value(format_args!(
                        "call ptr @llvm.threadlocal.address.p0(ptr @csxx.static.{id})"
                    ))
                } else {
                    format!("@csxx.static.{id}")
                };
                if let Some(layout) = self.managed_statics.get(id).cloned() {
                    self.value(format_args!(
                        "call ptr @csxx_gc_thread_slot(ptr {key}, i64 ptrtoint (ptr getelementptr ({}, ptr null, i32 1) to i64), ptr {layout})",
                        ty(&target.ty)
                    ))
                } else {
                    key
                }
            }
            ExprKind::Deref(ptr) => self.expr(ptr),
            ExprKind::Field(obj, field) => {
                let base = self.address(obj);
                self.field_address(&obj.ty, &base, *field)
            }
            ExprKind::ObjectField(obj, field) => {
                let receiver = self.expr(obj);
                self.object_field(&obj.ty, &receiver, *field)
            }
            ExprKind::Cell(array, indices) => {
                let base = self.expr(array);
                let indices: Vec<_> = indices.iter().map(|index| self.expr(index)).collect();
                self.cell_slot(&base, &indices, &target.ty)
            }
            ExprKind::Index(array, index) => {
                if let Some(count) = self.inline_array_count(&array.ty) {
                    let base_ptr = if Self::is_addressable_expr(array) {
                        self.address(array)
                    } else {
                        let val = self.expr(array);
                        let arr_ir = ty(&array.ty);
                        let align = if let Type::Struct(name) = &array.ty
                            && let Some(info) = self.custom_layouts.get(name)
                        {
                            info.align
                        } else {
                            8
                        };
                        let slot = self.entry_alloca(&arr_ir, align);
                        self.line(format_args!(
                            "store {arr_ir} {val}, ptr {slot}, align {align}"
                        ));
                        slot
                    };
                    let ix = self.expr(index);
                    let bad = self.value(format_args!("icmp uge i32 {ix}, {count}"));
                    self.fault_if(
                        &bad,
                        "System.IndexOutOfRangeException",
                        "inline array index out of bounds",
                    );
                    let elem_ir = ty(&target.ty);
                    return self.value(format_args!(
                        "getelementptr {elem_ir}, ptr {base_ptr}, i32 {ix}"
                    ));
                }
                let base = self.expr(array);
                let ix = self.expr(index);
                if array.ty.span_view() {
                    if let (ExprKind::Load(view), ExprKind::Load(i)) = (&array.kind, &index.kind)
                        && self.ranges.contains(&(*view, *i))
                    {
                        self.span_address(&base, Some(&ix), &target.ty)
                    } else {
                        self.span_slot(&base, &ix, &target.ty)
                    }
                } else {
                    self.index_slot(target, &base, &ix)
                }
            }
            _ => unreachable!("assignment target checked during binding"),
        }
    }

    fn binary(&mut self, op: &str, lhs: &Type, left: String, b: &Expr) -> String {
        if lhs.reduced_float() && b.ty == Type::Float {
            let wide = self.numeric_cast(lhs, &Type::Float, left, false);
            let result = self.binary(op, &Type::Float, wide, b);
            return self.numeric_cast(&Type::Float, lhs, result, false);
        }
        if lhs.narrow_promoted() && b.ty == Type::Int {
            // Only compound updates retain a narrow integer/char lvalue in HIR.
            let wide = self.numeric_cast(lhs, &Type::Int, left, false);
            let result = self.binary(op, &Type::Int, wide, b);
            return self.numeric_cast(&Type::Int, lhs, result, op.starts_with("checked"));
        }
        let checked = op.starts_with("checked");
        let op = op.strip_prefix("checked").unwrap_or(op);
        let t = ty(lhs);
        if op == "unwrap??" {
            let has = self.value(format_args!("extractvalue {t} {left}, 1"));
            let missing = self.value(format_args!("xor i1 {has}, true"));
            return self.select_branch(
                &missing,
                &b.ty,
                |ir| ir.expr(b),
                |ir| ir.value(format_args!("extractvalue {t} {left}, 0")),
            );
        }
        if op == "??" {
            let flag = if lhs.reference() || *lhs == Type::Null {
                self.value(format_args!("icmp eq ptr {left}, null"))
            } else {
                let has = self.value(format_args!("extractvalue {t} {left}, 1"));
                self.value(format_args!("xor i1 {has}, true"))
            };
            return self.select_branch(&flag, lhs, |ir| ir.expr(b), |_| left);
        }
        if op == "&&" || op == "||" {
            let lhs_end = self.open.unwrap();
            let rhs = self.label("logic.rhs");
            let join = self.label("logic.end");
            if op == "&&" {
                self.branch(&left, rhs, join);
            } else {
                self.branch(&left, join, rhs);
            }
            self.start(rhs);
            let right = self.expr(b);
            // Nested expressions can split the RHS into multiple blocks.
            let rhs_end = self.open.unwrap();
            self.jump(join);
            self.start(join);
            return self.value(format_args!(
                "phi i1 [ {left}, %{lhs_end} ], [ {right}, %{rhs_end} ]"
            ));
        }

        let mut right = self.expr(b);
        if op == "revptr+" {
            let Type::Pointer(elem) = &b.ty else {
                unreachable!()
            };
            return self.value(format_args!(
                "getelementptr {}, ptr {right}, i64 {left}",
                ty(elem)
            ));
        }
        if op == "ptrdiff" {
            let Type::Pointer(elem) = lhs else {
                unreachable!()
            };
            let a = self.value(format_args!("ptrtoint ptr {left} to i64"));
            let b = self.value(format_args!("ptrtoint ptr {right} to i64"));
            let bytes = self.value(format_args!("sub i64 {a}, {b}"));
            return self.value(format_args!("sdiv i64 {bytes}, {}", stride(elem)));
        }
        if matches!(op, "ptr+" | "ptr-") {
            let Type::Pointer(elem) = lhs else {
                unreachable!("pointer arithmetic expects a pointer")
            };
            let idx = if op == "ptr-" {
                self.value(format_args!("sub i64 0, {right}"))
            } else {
                right
            };
            return self.value(format_args!(
                "getelementptr {}, ptr {left}, i64 {idx}",
                ty(elem)
            ));
        }
        if matches!(op, "ref==" | "ref!=") {
            let pred = if op == "ref==" { "eq" } else { "ne" };
            return self.value(format_args!("icmp {pred} ptr {left}, {right}"));
        }
        if matches!(lhs, Type::Class(name) if self.records.contains(name))
            && matches!(op, "==" | "!=")
        {
            let same = self.equals(lhs, &left, &right);
            return if op == "==" {
                same
            } else {
                self.value(format_args!("xor i1 {same}, true"))
            };
        }
        if matches!(lhs, Type::Class(n) if self.queue_identity(n)) && matches!(op, "==" | "!=") {
            let eq = self.queue_equal(lhs, &left, &right);
            let pred = if op == "==" { "ne" } else { "eq" };
            return self.value(format_args!("icmp {pred} i32 {eq}, 0"));
        }
        if self.shared_arrays
            && matches!(lhs, Type::Array(_) | Type::Matrix(_, _) | Type::ArrayBase)
            && matches!(op, "==" | "!=")
        {
            let eq = self.value(format_args!(
                "call i32 @csxx_array_equal(ptr {left}, ptr {right})"
            ));
            let pred = if op == "==" { "ne" } else { "eq" };
            return self.value(format_args!("icmp {pred} i32 {eq}, 0"));
        }
        if op == "+" && (*lhs == Type::String || b.ty == Type::String) {
            let a = self.stringify(lhs, left);
            let b = self.stringify(&b.ty, right);
            return self.value(format_args!("call ptr @csxx_concat(ptr {a}, ptr {b})"));
        }
        if *lhs == Type::String {
            let result = self.value(format_args!(
                "call i32 @csxx_equal(ptr {left}, ptr {right})"
            ));
            let pred = if op == "==" { "ne" } else { "eq" };
            return self.value(format_args!("icmp {pred} i32 {result}, 0"));
        }
        if *lhs == Type::Decimal {
            return self.decimal_binary(op, &left, &right);
        }
        if lhs.floating() {
            let op = match op {
                "+" => "fadd",
                "-" => "fsub",
                "*" => "fmul",
                "/" => "fdiv",
                "%" => "frem",
                "==" => "fcmp oeq",
                "!=" => "fcmp une",
                "<" => "fcmp olt",
                "<=" => "fcmp ole",
                ">" => "fcmp ogt",
                ">=" => "fcmp oge",
                _ => unreachable!(),
            };
            return self.value(format_args!("{op} {t} {left}, {right}"));
        }
        if checked && matches!(op, "+" | "-" | "*") {
            return self.checked_arithmetic(op, lhs, &left, &right);
        }
        if matches!(op, "/" | "%") {
            let zero = self.value(format_args!("icmp eq {t} {right}, 0"));
            self.fault_if(&zero, "System.DivideByZeroException", "division by zero");
            if lhs.unsigned() {
                let instruction = if op == "/" { "udiv" } else { "urem" };
                return self.value(format_args!("{instruction} {t} {left}, {right}"));
            }
            // Both sdiv and srem have undefined behavior at MinValue / -1.
            let min = if *lhs == Type::Int {
                i32::MIN as i64
            } else {
                i64::MIN
            };
            let is_min = self.value(format_args!("icmp eq {t} {left}, {min}"));
            let neg_one = self.value(format_args!("icmp eq {t} {right}, -1"));
            let overflow = self.value(format_args!("and i1 {is_min}, {neg_one}"));
            self.fault_if(
                &overflow,
                "System.OverflowException",
                "integer division overflow",
            );
        } else if matches!(op, "<<" | ">>" | ">>>") {
            // C# takes the low five or six bits of an int shift count.
            let mask = if t == "i32" { 31 } else { 63 };
            right = self.value(format_args!("and i32 {right}, {mask}"));
            if t == "i64" {
                right = self.value(format_args!("zext i32 {right} to i64"));
            }
        }
        let instruction = match op {
            "+" => "add",
            "-" => "sub",
            "*" => "mul",
            "/" => "sdiv",
            "%" => "srem",
            "&" => "and",
            "|" => "or",
            "^" => "xor",
            "<<" => "shl",
            ">>" if lhs.unsigned() => "lshr",
            ">>" => "ashr",
            ">>>" => "lshr",
            "==" => "icmp eq",
            "!=" => "icmp ne",
            "<" if lhs.unsigned() => "icmp ult",
            "<=" if lhs.unsigned() => "icmp ule",
            ">" if lhs.unsigned() => "icmp ugt",
            ">=" if lhs.unsigned() => "icmp uge",
            "<" => "icmp slt",
            "<=" => "icmp sle",
            ">" => "icmp sgt",
            ">=" => "icmp sge",
            _ => unreachable!("unknown binary operator {op}"),
        };
        self.value(format_args!("{instruction} {t} {left}, {right}"))
    }

    fn fail(&mut self, message: &str) {
        let text = self.literal(message);
        // csxx_fail takes the NUL-terminated data after the object and lengths.
        self.line(format_args!(
            "call void @csxx_fail(ptr getelementptr (%csxx.text, ptr {text}, i32 0, i32 3))"
        ));
        self.end("unreachable");
    }
}
