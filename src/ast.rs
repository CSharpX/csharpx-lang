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

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Void,
    Bool,
    Int,
    Long,
    Float,
    Double,
    String,
    Struct(String),
    Generic(String, Vec<Type>),
    Array(Box<Type>),
    Pointer(Box<Type>),
    Null,
}

#[derive(Clone, Debug)]
pub struct Import {
    pub loc: Loc,
    pub scope: String,
    pub path: String,
}

/// A source unit represents one lexical namespace scope within a file.
#[derive(Clone, Debug)]
pub struct File {
    pub loc: Loc,
    pub namespace: String,
    pub imports: Vec<Import>,
    pub using_system: bool,
    pub using_io: bool,
    pub top_level: Vec<Stmt>,
    pub classes: Vec<Class>,
    pub structs: Vec<Struct>,
}

#[derive(Clone, Debug)]
pub struct Struct {
    pub loc: Loc,
    pub name: String,
    pub type_params: Vec<String>,
    pub fields: Vec<(Loc, Type, String)>,
}

#[derive(Clone, Debug)]
pub struct Class {
    pub loc: Loc,
    pub name: String,
    pub methods: Vec<Method>,
}

#[derive(Clone, Debug)]
pub struct Method {
    pub loc: Loc,
    pub name: String,
    pub type_params: Vec<String>,
    pub external: bool,
    pub public: bool,
    pub ret: Type,
    pub params: Vec<(Loc, Type, String)>,
    pub body: Stmt,
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub loc: Loc,
    pub kind: StmtKind,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Block(Vec<Stmt>),
    Unsafe(Box<Stmt>),
    Local(Option<Type>, String, Expr),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    ForEach(Option<Type>, String, Expr, Box<Stmt>),
    Return(Option<Expr>),
    Break,
    Continue,
    Empty,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub loc: Loc,
    // Keep the spelling used for local shadow checks after name resolution.
    pub qualifier: Option<Box<str>>,
    pub kind: ExprKind,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Integer(String),
    Float(String),
    Null,
    Bool(bool),
    String(String),
    Name(String),
    Group(Box<Expr>), // grouping matters for the signed minimum literal rule
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    NewArray(Option<Type>, Option<Box<Expr>>, Vec<Expr>),
    NewStruct(Type, Vec<(String, Expr)>),
    Assign(Box<Expr>, String, Box<Expr>),
    Increment(Box<Expr>, bool, bool),
    Call(String, Vec<Expr>), // possibly qualified
    GenericCall(String, Vec<Type>, Vec<Expr>),
}

// Only dots outside the specialized method's type arguments qualify the call.
pub fn call_parts(name: &str) -> Option<(&str, &str)> {
    let base = name.split('<').next()?;
    let dot = base.rfind('.')?;
    Some((&name[..dot], &name[dot + 1..]))
}
