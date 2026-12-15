use std::fmt;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Loc {
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
}

impl fmt::Display for Loc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file.display(), self.line, self.column)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Void,
    Bool,
    Int,
    Long,
    String,
}

#[derive(Debug)]
pub struct File {
    pub loc: Loc,
    pub using_system: bool,
    pub top_level: Vec<Stmt>,
    pub classes: Vec<Class>,
}

#[derive(Debug)]
pub struct Class {
    pub loc: Loc,
    pub name: String,
    pub methods: Vec<Method>,
}

#[derive(Debug)]
pub struct Method {
    pub loc: Loc,
    pub name: String,
    pub public: bool,
    pub ret: Type,
    pub params: Vec<(Loc, Type, String)>,
    pub body: Stmt,
}

#[derive(Debug)]
pub struct Stmt {
    pub loc: Loc,
    pub kind: StmtKind,
}

#[derive(Debug)]
pub enum StmtKind {
    Block(Vec<Stmt>),
    Local(Option<Type>, String, Expr),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    Return(Option<Expr>),
    Break,
    Continue,
    Empty,
}

#[derive(Debug)]
pub struct Expr {
    pub loc: Loc,
    pub kind: ExprKind,
}

#[derive(Debug)]
pub enum ExprKind {
    Integer(String),
    Bool(bool),
    String(String),
    Name(String),
    Group(Box<Expr>), // grouping matters for the signed minimum literal rule
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Assign(String, String, Box<Expr>), // variable, operator, value
    Increment(String, bool, bool),     // variable, increment (vs decrement), prefix
    Call(String, Vec<Expr>),           // possibly qualified
}
