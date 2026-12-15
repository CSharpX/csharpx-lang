//! LLVM splits suspending functions into a ramp and stackless continuations.
//! Live SSA values and allocas (including GC frame storage, exception slots
//! and pending finally exits) survive in a stable, native coroutine frame.
use super::{Emitter, Label, Type, ty};

const ABI: &str = r#"
declare token @llvm.coro.id(i32, ptr, ptr, ptr)
declare i64 @llvm.coro.size.i64()
declare ptr @llvm.coro.begin(token, ptr)
declare i8 @llvm.coro.suspend(token, i1)
declare i1 @llvm.coro.end(ptr, i1)
declare void @llvm.coro.resume(ptr)
declare ptr @csxx_frame_allocate(i64)
declare i32 @csxx_park(ptr, ptr, ptr, i32, i32)
declare void @csxx_coro_result(ptr, i64)
declare i32 @csxx_main_status()

define internal void @csxx.resume(ptr %frame) {
entry:
  call void @llvm.coro.resume(ptr %frame)
  ret void
}
"#;

pub(super) struct Coroutine {
    result: Type,
    exit: Label,
    destroy: Label,
}

impl Emitter {
    pub(super) fn begin_coroutine(&mut self, result: &Type) {
        if !self.has_coroutines {
            self.globals.push_str(ABI);
            self.has_coroutines = true;
        }
        self.coroutine = Some(Coroutine {
            result: result.clone(),
            exit: self.label("coro.exit"),
            destroy: self.label("coro.destroy"),
        });
        self.line("%coro.id = call token @llvm.coro.id(i32 0, ptr null, ptr null, ptr null)");
        self.line("%coro.size = call i64 @llvm.coro.size.i64()");
        self.line("%coro.mem = call ptr @csxx_frame_allocate(i64 %coro.size)");
        self.line("%coro.frame = call ptr @llvm.coro.begin(token %coro.id, ptr %coro.mem)");
    }

    pub(super) fn suspend(&mut self, task: Option<&str>, ms: &str) {
        let suspend = self.label("coro.suspend");
        let next = self.label("coro.continue");
        let delay = i32::from(task.is_none());
        let handle = task.unwrap_or("null");
        // The runtime records the requested dependency but cannot enqueue a
        // continuation before this invocation has returned to the scheduler.
        let wait = self.value(format_args!("call i32 @csxx_park(ptr %coro.frame, ptr @csxx.resume, ptr {handle}, i32 {ms}, i32 {delay})"));
        let pending = self.value(format_args!("icmp ne i32 {wait}, 0"));
        self.branch(&pending, suspend, next);
        self.start(suspend);
        let action = self.value("call i8 @llvm.coro.suspend(token none, i1 false)");
        let state = self.coroutine.as_ref().expect("suspending function");
        self.end(format!(
            "switch i8 {action}, label %{} [ i8 0, label %{next} i8 1, label %{} ]",
            state.exit, state.destroy
        ));
        self.start(next);
    }

    pub(super) fn emit_return(&mut self, result: Option<(String, String)>) {
        if let Some(state) = &self.coroutine {
            let exit = state.exit;
            let ret = state.result.clone();
            let bits = result.map_or_else(|| "0".to_owned(), |(_, value)| self.pack(&ret, value));
            self.line(format_args!(
                "call void @csxx_coro_result(ptr %coro.frame, i64 {bits})"
            ));
            self.jump(exit);
        } else if let Some((t, value)) = result {
            self.end(format_args!("ret {t} {value}"));
        } else {
            self.end("ret void");
        }
    }

    pub(super) fn finish_coroutine(&mut self) {
        let Some(state) = self.coroutine.take() else {
            return;
        };
        // Cancellation is cooperative. The scheduler always resumes a job
        // through its language-level cleanup, never through coro.destroy.
        self.start(state.destroy);
        self.end("unreachable");
        self.start(state.exit);
        self.line("call i1 @llvm.coro.end(ptr %coro.frame, i1 false)");
        // The original signature is retained for the ramp. The actual return
        // value travels through csxx_coro_result, including on the fast path.
        if state.result == Type::Void {
            self.end("ret void");
        } else {
            self.end(format_args!("ret {} zeroinitializer", ty(&state.result)));
        }
    }
}
