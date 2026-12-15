//! Lower checked HIR directly to opaque-pointer LLVM IR for 64-bit Unix targets.
use crate::hir::{Expr, ExprKind, Function, Program, Stmt, Type};
use std::collections::HashMap;
use std::fmt::{self, Display, Write};

pub fn emit(program: &Program) -> String {
    let mut ir = Emitter::default();
    for (id, function) in program.functions.iter().enumerate() {
        ir.function(id, function);
    }
    let entry = program.entry;
    let main = match program.functions[entry].ret {
        Type::Void => format!("call void @csxx.{entry}()\n  ret i32 0"),
        Type::Int => format!("%result = call i32 @csxx.{entry}()\n  ret i32 %result"),
        _ => unreachable!("invalid entry point"),
    };
    format!(
        r#"; CSharpX
source_filename = "CSharpX"

declare i32 @puts(ptr)
declare i32 @printf(ptr, ...)
declare i64 @write(i32, ptr, i64)
declare void @exit(i32) noreturn

{}{}
define i32 @main() {{
entry:
  {main}
}}
"#,
        ir.globals, ir.code
    )
}

fn ty(t: Type) -> &'static str {
    match t {
        Type::Void => "void",
        Type::Bool => "i1",
        Type::Int => "i32",
        Type::Long => "i64",
        Type::String => "ptr",
    }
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
    strings: HashMap<String, usize>,
    globals: String,
    code: String,
    next: usize,
    open: Option<Label>,        // None immediately after a terminator
    loops: Vec<(Label, Label)>, // break, continue
}

impl Emitter {
    fn literal(&mut self, text: &str) -> String {
        if let Some(id) = self.strings.get(text) {
            return format!("@.str.{id}");
        }
        let id = self.strings.len();
        self.strings.insert(text.to_owned(), id);
        let symbol = format!("@.str.{id}");
        write!(
            self.globals,
            "{symbol} = private unnamed_addr constant [{} x i8] c\"",
            text.len() + 1
        )
        .unwrap();
        for byte in text.bytes() {
            if (32..=126).contains(&byte) && !matches!(byte, b'"' | b'\\') {
                self.globals.push(byte as char);
            } else {
                write!(self.globals, "\\{byte:02X}").unwrap();
            }
        }
        self.globals.push_str("\\00\"\n");
        symbol
    }

    fn function(&mut self, id: usize, function: &Function) {
        self.next = 0;
        let mut params = Vec::new();
        for (i, &t) in function.locals[..function.param_count].iter().enumerate() {
            params.push(format!("{} %arg{i}", ty(t)));
        }
        writeln!(
            self.code,
            "\ndefine internal {} @csxx.{id}({}) {{",
            ty(function.ret),
            params.join(", ")
        )
        .unwrap();
        self.start(Label("entry", 0));
        // Keep mutable locals in the entry block so mem2reg can construct SSA.
        for (i, &t) in function.locals.iter().enumerate() {
            self.line(format_args!("%slot{i} = alloca {}", ty(t)));
        }
        for i in 0..function.param_count {
            self.line(format_args!(
                "store {} %arg{i}, ptr %slot{i}",
                ty(function.locals[i])
            ));
        }
        self.stmt(&function.body);
        if self.open.is_some() {
            // Non-void fallthrough was rejected by the type checker. A loop
            // with no exit may still have an unreferenced end block.
            self.end(if function.ret == Type::Void {
                "ret void"
            } else {
                "unreachable"
            });
        }
        self.code.push_str("}\n");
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
        writeln!(self.code, "  {op}").unwrap();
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

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Block(items) => {
                for item in items {
                    if self.open.is_none() {
                        break;
                    }
                    self.stmt(item);
                }
            }
            Stmt::Expr(e) => {
                self.expr(e);
            }
            Stmt::If(cond, yes, no) => {
                let test = self.expr(cond);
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
            Stmt::While(test, body) => self.loop_body(Some(test), None, body),
            Stmt::For(init, test, step, body) => {
                if let Some(init) = init {
                    self.stmt(init);
                }
                self.loop_body(test.as_ref(), step.as_ref(), body);
            }
            Stmt::Return(Some(e)) => {
                let value = self.expr(e);
                self.end(format_args!("ret {} {value}", ty(e.ty)));
            }
            Stmt::Return(None) => self.end("ret void"),
            Stmt::Break => self.jump(self.loops.last().unwrap().0),
            Stmt::Continue => self.jump(self.loops.last().unwrap().1),
        }
    }

    fn loop_body(&mut self, test: Option<&Expr>, step: Option<&Expr>, body: &Stmt) {
        let head = self.label("loop.test");
        let body_label = self.label("loop.body");
        let next = step.map(|_| self.label("loop.step")).unwrap_or(head);
        let exit = self.label("loop.end");
        self.jump(head);
        self.start(head);
        if let Some(test) = test {
            let value = self.expr(test);
            self.branch(&value, body_label, exit);
        } else {
            self.jump(body_label);
        }
        self.start(body_label);
        self.loops.push((exit, next));
        self.stmt(body);
        self.loops.pop();
        self.jump(next);
        if let Some(step) = step {
            self.start(next);
            self.expr(step);
            self.jump(head);
        }
        self.start(exit);
    }

    // The returned operand is empty for void expressions, which the checker
    // permits only when their result is unused.
    fn expr(&mut self, expr: &Expr) -> String {
        let t = ty(expr.ty);
        match &expr.kind {
            ExprKind::Const(n) => n.to_string(),
            ExprKind::String(s) => self.literal(s),
            ExprKind::Load(i) => self.value(format_args!("load {t}, ptr %slot{i}")),
            ExprKind::Widen(e) => {
                let arg = self.expr(e);
                self.value(format_args!("sext i32 {arg} to i64"))
            }
            ExprKind::Unary(op, e) => {
                let arg = self.expr(e);
                match op.as_str() {
                    "-" => self.value(format_args!("sub {t} 0, {arg}")),
                    "~" | "!" => self.value(format_args!("xor {t} {arg}, -1")),
                    _ => unreachable!("unknown unary operator {op}"),
                }
            }
            ExprKind::Binary(op, a, b) => self.binary(op, a, b),
            ExprKind::Store(i, e) => {
                let arg = self.expr(e);
                self.line(format_args!("store {} {arg}, ptr %slot{i}", ty(e.ty)));
                arg
            }
            ExprKind::PostStep(i, increment) => {
                let old = self.value(format_args!("load {t}, ptr %slot{i}"));
                let op = if *increment { "add" } else { "sub" };
                let new = self.value(format_args!("{op} {t} {old}, 1"));
                self.line(format_args!("store {t} {new}, ptr %slot{i}"));
                old
            }
            ExprKind::Call(id, args) => {
                let mut operands = Vec::new();
                for e in args {
                    operands.push(format!("{} {}", ty(e.ty), self.expr(e)));
                }
                let call = format!("call {t} @csxx.{id}({})", operands.join(", "));
                if expr.ty == Type::Void {
                    self.line(call);
                    String::new()
                } else {
                    self.value(call)
                }
            }
            ExprKind::WriteLine(arg) => {
                self.write_line(arg.as_deref());
                String::new()
            }
        }
    }

    fn binary(&mut self, op: &str, a: &Expr, b: &Expr) -> String {
        let t = ty(a.ty);
        let left = self.expr(a);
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
        if matches!(op, "/" | "%") {
            // Both sdiv and srem have undefined behavior for these inputs.
            let zero = self.value(format_args!("icmp eq {t} {right}, 0"));
            self.fail_if(&zero, "CSharpX runtime error: division by zero\n");
            let min = if a.ty == Type::Int {
                i32::MIN as i64
            } else {
                i64::MIN
            };
            let is_min = self.value(format_args!("icmp eq {t} {left}, {min}"));
            let neg_one = self.value(format_args!("icmp eq {t} {right}, -1"));
            let overflow = self.value(format_args!("and i1 {is_min}, {neg_one}"));
            self.fail_if(
                &overflow,
                "CSharpX runtime error: integer division overflow\n",
            );
        } else if matches!(op, "<<" | ">>" | ">>>") {
            // C# takes the low five or six bits of an int shift count.
            let mask = if a.ty == Type::Int { 31 } else { 63 };
            right = self.value(format_args!("and i32 {right}, {mask}"));
            if a.ty == Type::Long {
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
            ">>" => "ashr",
            ">>>" => "lshr",
            "==" => "icmp eq",
            "!=" => "icmp ne",
            "<" => "icmp slt",
            "<=" => "icmp sle",
            ">" => "icmp sgt",
            ">=" => "icmp sge",
            _ => unreachable!("unknown binary operator {op}"),
        };
        self.value(format_args!("{instruction} {t} {left}, {right}"))
    }

    fn fail_if(&mut self, cond: &str, message: &str) {
        let fail = self.label("div.error");
        let ok = self.label("div.ok");
        self.branch(cond, fail, ok);
        self.start(fail);
        let text = self.literal(message);
        self.line(format_args!(
            "call i64 @write(i32 2, ptr {text}, i64 {})",
            message.len()
        ));
        self.line("call void @exit(i32 1)");
        self.end("unreachable");
        self.start(ok);
    }

    fn write_line(&mut self, arg: Option<&Expr>) {
        let text = if let Some(e) = arg {
            let value = self.expr(e);
            match e.ty {
                Type::Int | Type::Long => {
                    let format = self.literal(if e.ty == Type::Int { "%d\n" } else { "%lld\n" });
                    self.line(format_args!(
                        "call i32 (ptr, ...) @printf(ptr {format}, {} {value})",
                        ty(e.ty)
                    ));
                    return;
                }
                Type::Bool => {
                    let yes = self.literal("True");
                    let no = self.literal("False");
                    self.value(format_args!("select i1 {value}, ptr {yes}, ptr {no}"))
                }
                Type::String => value,
                Type::Void => unreachable!("void argument to WriteLine"),
            }
        } else {
            self.literal("")
        };
        self.line(format_args!("call i32 @puts(ptr {text})"));
    }
}
