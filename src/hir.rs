//! Resolved, typed program. Function and local indices are stable within one build.
pub use crate::ast::Type;

#[derive(Debug)]
pub struct Program {
    pub entry: usize,
    pub functions: Vec<Function>,
}

#[derive(Debug)]
pub struct Function {
    pub ret: Type,
    pub param_count: usize, // params occupy the first N local slots
    pub locals: Vec<Type>,
    pub body: Stmt,
}

#[derive(Debug)]
pub enum Stmt {
    Block(Vec<Stmt>),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    Return(Option<Expr>),
    Break,
    Continue,
}

#[derive(Debug)]
pub struct Expr {
    pub ty: Type,
    pub kind: ExprKind,
}

#[derive(Debug)]
pub enum ExprKind {
    Const(i64),     // Bool 0/1, Int or Long
    String(String), // literal argument for WriteLine only
    Load(usize),
    Widen(Box<Expr>),         // sign-extend int to long
    Unary(String, Box<Expr>), // -, ~, !
    Binary(String, Box<Expr>, Box<Expr>),
    Store(usize, Box<Expr>), // local init & assignment, evaluates to new value
    PostStep(usize, bool),   // evaluates to old value, increment if true
    Call(usize, Vec<Expr>),
    WriteLine(Option<Box<Expr>>),
}
