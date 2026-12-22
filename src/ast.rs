use serde::{Deserialize, Serialize};

use std::fmt;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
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

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Void,
    Bool,
    Char,
    SByte,
    Byte,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
    Float,
    Double,
    Decimal,
    String,
    Struct(String),
    Class(String),
    Enum(std::sync::Arc<EnumType>),
    Generic(String, Vec<Type>),
    Task(Box<Type>),
    Annotated(Box<Type>),
    Matrix(Box<Type>),
    Array(Box<Type>),
    Pointer(Box<Type>),
    ByRef(Box<Type>, bool), // true for out parameters
    Null,
}

pub const TOP_LEVEL_CLASS: &str = "#top";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Import {
    pub loc: Loc,
    pub scope: String,
    pub path: String,
    #[serde(default)]
    pub global: bool,
    #[serde(default)]
    pub implicit: bool,
}

/// A source unit represents one lexical namespace scope within a file.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct File {
    pub loc: Loc,
    pub namespace: String,
    pub imports: Vec<Import>,
    pub using_system: bool,
    pub using_io: bool,
    pub top_level: Vec<Stmt>,
    pub classes: Vec<Class>,
    pub structs: Vec<Struct>,
    pub enums: Vec<EnumDecl>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct EnumDecl {
    pub loc: Loc,
    pub name: String,
    pub wide: bool,
    pub flags: bool,
    pub members: Vec<(Loc, String, Option<Expr>)>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct EnumType {
    pub name: String,
    pub wide: bool,
    pub flags: bool,
    pub members: Vec<(String, i64)>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Variance {
    #[default]
    Invariant,
    In,
    Out,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ParameterRule {
    pub name: String,
    pub variance: Variance,
    pub reference: Option<bool>,
    pub constructor: bool,
    pub bounds: Vec<Type>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Struct {
    pub loc: Loc,
    pub name: String,
    #[serde(default)]
    pub readonly: bool,
    pub record: Option<RecordStruct>,
    // Explicit fields follow positional properties in the native layout.
    pub stored_fields: Vec<(Access, Setter)>,
    pub type_params: Vec<String>,
    pub rules: Vec<ParameterRule>,
    pub fields: Vec<(Loc, Type, String)>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordStruct {
    Mutable,
    ReadOnly,
}

// Record structs use a private method table so they share method binding,
// overload resolution and generic specialization with classes. Their value
// representation remains the original inline struct, including in arrays.
pub fn struct_members(owner: &str) -> String {
    let mut name = owner.to_owned();
    name.insert_str(owner.find('<').unwrap_or(owner.len()), "#members");
    name
}

pub fn struct_owner(table: &str) -> Option<String> {
    table.split('<').next()?.strip_suffix("#members")?;
    Some(table.replacen("#members", "", 1))
}

// The binder implements these members on inline values. Share the source
// signatures with the early expression resolver and the editor.
pub struct RecordMember {
    pub name: &'static str,
    pub result: Type,
    pub params: Vec<(Type, String)>,
}

impl Struct {
    pub fn positional_fields(&self) -> &[(Loc, Type, String)] {
        &self.fields[..self.fields.len() - self.stored_fields.len()]
    }

    pub fn stored_field(&self, index: usize) -> Option<(Access, Setter)> {
        let offset = index.checked_sub(self.positional_fields().len())?;
        self.stored_fields.get(offset).copied()
    }

    pub fn record_members(&self) -> Vec<RecordMember> {
        if self.record.is_none() {
            return vec![];
        }
        let mut methods = vec![];
        let mut add = |name, result, params| {
            methods.push(RecordMember {
                name,
                result,
                params,
            })
        };
        if !self.positional_fields().is_empty() {
            add(
                "<ctor>",
                Type::Void,
                self.positional_fields()
                    .iter()
                    .map(|(_, ty, id)| (ty.clone(), id.clone()))
                    .collect(),
            );
        }
        add("<ctor>", Type::Void, vec![]);
        let receiver = if self.type_params.is_empty() {
            Type::Struct(self.name.clone())
        } else {
            Type::Generic(
                self.name.clone(),
                self.type_params.iter().cloned().map(Type::Struct).collect(),
            )
        };
        add("Equals", Type::Bool, vec![(receiver, "other".into())]);
        add("GetHashCode", Type::Int, vec![]);
        add("ToString", Type::String, vec![]);
        if !self.positional_fields().is_empty() {
            add(
                "Deconstruct",
                Type::Void,
                self.positional_fields()
                    .iter()
                    .map(|(_, ty, id)| (Type::ByRef(Box::new(ty.clone()), true), id.clone()))
                    .collect(),
            );
        }
        methods
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Class {
    pub delegate: bool,
    pub record: bool,
    pub loc: Loc,
    pub name: String,
    pub type_params: Vec<String>,
    pub rules: Vec<ParameterRule>,
    pub static_class: bool,
    pub abstract_class: bool,
    pub sealed: bool,
    pub interface: bool,
    pub interfaces: Vec<(Loc, Type)>,
    pub fields: Vec<ClassField>,
    pub methods: Vec<Method>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setter {
    Public,
    Protected,
    Private,
    Constructor,
    Init,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Private,
    Protected,
    Internal,
    Public,
}

impl Access {
    // All source projects participate in a single compilation.
    pub fn visible(self) -> bool {
        matches!(self, Self::Public | Self::Internal)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ClassField {
    pub loc: Loc,
    pub name: String,
    pub ty: Type,
    pub access: Access,
    pub property: bool,
    pub required: bool,
    pub setter: Setter,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dispatch {
    #[default]
    Normal,
    Virtual,
    Abstract,
    Override,
    SealedOverride,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Contract {
    pub loc: Loc,
    pub kind: ContractKind,
    pub predicate: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractKind {
    Requires,
    Ensures,
    Invariant,
    Decreases,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum FfiAttr {
    Import {
        library: String,
        entry_point: Option<String>,
    },
    Export {
        entry_point: Option<String>,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Method {
    pub contracts: Vec<Contract>,
    pub is_async: bool,
    pub dispatch: Dispatch,
    pub base_args: Option<Vec<Expr>>,
    pub loc: Loc,
    pub name: String,
    pub type_params: Vec<String>,
    pub rules: Vec<ParameterRule>,
    pub instance: bool,
    pub external: bool,
    #[serde(default)]
    pub ffi: Option<FfiAttr>,
    pub access: Access,
    pub ret: Type,
    pub params: Vec<(Loc, Type, String)>,
    pub body: Stmt,
}

// Computed properties are zero-argument instance methods with an internal
// name that cannot collide with a user-callable identifier.
const GETTER_PREFIX: &str = "#get_";
const SETTER_PREFIX: &str = "#set_";

pub fn getter_name(property: &str) -> String {
    format!("{GETTER_PREFIX}{property}")
}

pub fn setter_name(property: &str) -> String {
    format!("{SETTER_PREFIX}{property}")
}

impl Method {
    pub fn computed_property(&self) -> Option<&str> {
        self.name.strip_prefix(GETTER_PREFIX)
    }

    pub fn computed_setter(&self) -> Option<&str> {
        self.name.strip_prefix(SETTER_PREFIX)
    }

    /// Async signatures expose Task<T>, but the worker body itself returns T.
    pub fn result(&self) -> &Type {
        if self.is_async
            && let Type::Task(inner) = &self.ret
        {
            inner
        } else {
            &self.ret
        }
    }

    pub fn entry_point(&self) -> bool {
        self.name == "Main"
            && self.type_params.is_empty()
            && !self.instance
            && !self.external
            && (self.params.is_empty()
                || matches!(self.params.as_slice(),
                [(_, Type::Array(inner), _)] if **inner == Type::String))
            && matches!(self.result(), Type::Int | Type::Void)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Stmt {
    pub loc: Loc,
    pub kind: StmtKind,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Catch {
    pub loc: Loc,
    pub ty: Option<Type>,
    pub name: Option<String>,
    pub body: Stmt,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub enum Disposal {
    Sync,
    Async,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum StmtKind {
    Throw(Option<Expr>),
    Try {
        body: Box<Stmt>,
        catches: Vec<Catch>,
        finally: Option<Box<Stmt>>,
    },
    Uninitialized(Type, String),
    Block(Vec<Stmt>),
    Unsafe(Box<Stmt>),
    Overflow(bool, Box<Stmt>),
    Local(Option<Type>, String, Expr),
    Using(Option<Type>, String, Expr, Disposal),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    Do(Expr, Box<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    ForEach(Option<Type>, String, Expr, Box<Stmt>),
    Return(Option<Expr>),
    Break,
    Continue,
    Empty,
}

/// A dotted call is ambiguous until the lexical scopes have been collected.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Qualifier {
    OutDiscard,       // An out declaration discard or a bare out _ awaiting name lookup.
    Deconstruction,   // An implicit Deconstruct call or an ambiguous '_' target.
    IterationDiscard, // A bare '_' in a foreach pattern must be a discard.
    CaseGuard,        // Pattern names belong to this switch section and its guard.
    IterationElement, // Read-only local extracted from a foreach item.
    TaskLambda,       // Parser marker until the enclosing Task.Run has been resolved.
    Collection,       // A target-typed collection argument, not an inferred new[].
    Value,
    SharedPool,
    SpanExtension, // The receiver is a value and System is in scope here.
    Predefined,
    Type(Box<str>), // Original spelling before namespace expansion.
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Expr {
    pub loc: Loc,
    pub qualifier: Option<Qualifier>,
    pub kind: ExprKind,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Initializers {
    pub by_index: bool,
    pub entries: Vec<Vec<Expr>>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Lambda {
    pub params: Vec<(Loc, Option<Type>, String)>,
    pub body: Stmt,
    pub expression: bool,
    pub is_static: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum ExprKind {
    Lambda(Box<Lambda>),
    ScalarConstant(Type, i64),
    Cast(Type, Box<Expr>),
    Default(Option<Type>),
    Integer(String),
    Float(String),
    Decimal(String),
    Null,
    Bool(bool),
    String(String),
    Name(String),
    This,
    Base,
    ByRef(Box<Expr>, bool),
    OutVar(Option<Type>, String),
    Group(Box<Expr>), // grouping matters for the signed minimum literal rule
    // Pattern input, its initializer, test and per-evaluation cache flags.
    Bind(String, Box<Expr>, Box<Expr>, Vec<String>),
    Guard(String, Box<Expr>, Box<Expr>),
    Choice(Box<Expr>, Box<Expr>, Box<Expr>),
    Switch(Vec<(Expr, Expr)>, Box<Expr>),
    Pattern(String, Box<Expr>, Box<Expr>),
    // Property patterns first check the subject without invoking user equality.
    Present(Option<Type>, Box<Expr>),
    // Match a synthesized record's positional data, excluding explicit fields.
    // Subject, zero-based position, arity and optional Deconstruct label.
    Position(Box<Expr>, usize, usize, Option<String>),
    Property(Vec<(String, Expr)>, Box<Expr>, bool), // path, terminal test, needs value
    // Runs only once the entire pattern has succeeded.
    Capture(Option<Type>, String, Box<Expr>),
    Unary(String, Box<Expr>),
    Binary(String, Box<Expr>, Box<Expr>),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Cell(Box<Expr>, Box<Expr>, Box<Expr>),
    NewMatrix(Type, Box<Expr>, Box<Expr>, Vec<Expr>),
    StackAlloc(Type, Box<Expr>),
    NewArray(Option<Type>, Option<Box<Expr>>, Vec<Expr>),
    NewInstance(Type, Vec<Expr>, Vec<(String, Expr)>),
    With(Box<Expr>, Vec<(String, Expr)>),
    CollectionInit(Box<Expr>, Initializers),
    Invoke(Box<Expr>, String, Vec<Expr>),
    GenericInvoke(Box<Expr>, String, Vec<Type>, Vec<Expr>),
    TypeName(Type), // Constructed static receiver, e.g. Box<int>.Create().
    Assign(Box<Expr>, String, Box<Expr>),
    Increment(Box<Expr>, bool, bool),
    Call(String, Vec<Expr>), // possibly qualified
    GenericCall(String, Vec<Type>, Vec<Expr>),
}

// A source identifier cannot collide with this per-match readiness flag.
pub fn property_ready(path: &str) -> String {
    format!("#ready.{path}")
}

impl ExprKind {
    pub fn integer_bound(ty: Type, name: &str) -> Option<Self> {
        let (low, high) = match ty {
            Type::SByte => (i64::from(i8::MIN), i64::from(i8::MAX)),
            Type::Byte => (0, i64::from(u8::MAX)),
            Type::Short => (i64::from(i16::MIN), i64::from(i16::MAX)),
            Type::UShort | Type::Char => (0, i64::from(u16::MAX)),
            Type::Int => (i64::from(i32::MIN), i64::from(i32::MAX)),
            Type::UInt => (0, i64::from(u32::MAX)),
            Type::Long => (i64::MIN, i64::MAX),
            Type::ULong => (0, u64::MAX as i64),
            _ => return None,
        };
        Some(Self::ScalarConstant(
            ty,
            match name {
                "MinValue" => low,
                "MaxValue" => high,
                _ => return None,
            },
        ))
    }

    pub fn decimal_bound(name: &str) -> Option<Self> {
        Some(Self::Decimal(
            match name {
                "Zero" => "0m",
                "One" => "1m",
                "MinusOne" => "-1m",
                "MaxValue" => "79228162514264337593543950335m",
                "MinValue" => "-79228162514264337593543950335m",
                _ => return None,
            }
            .to_owned(),
        ))
    }
}

// Only dots outside the specialized method's type arguments qualify the call.
pub fn call_parts(name: &str) -> Option<(&str, &str)> {
    let base = name.split('<').next()?;
    let dot = base.rfind('.')?;
    Some((&name[..dot], &name[dot + 1..]))
}

impl Type {
    // The closure pass needs the same result shape as the final binder
    // when a composition feeds a lambda, worker or LINQ expression.
    pub fn task_group(method: &str, result: Type) -> Type {
        let output = match method {
            "WhenAny" => Self::Task(Box::new(result)),
            "WhenAll" if result == Self::Void => Self::Void,
            "WhenAll" => Self::Array(Box::new(result)),
            _ => unreachable!("unknown task composition"),
        };
        Self::Task(Box::new(output))
    }

    pub fn integer_alias(name: &str) -> Option<Self> {
        Some(match name {
            "sbyte" | "System.SByte" => Type::SByte,
            "byte" | "System.Byte" => Type::Byte,
            "short" | "System.Int16" => Type::Short,
            "ushort" | "System.UInt16" => Type::UShort,
            "char" | "System.Char" => Type::Char,
            "int" | "System.Int32" => Type::Int,
            "uint" | "System.UInt32" => Type::UInt,
            "long" | "System.Int64" => Type::Long,
            "ulong" | "System.UInt64" => Type::ULong,
            _ => return None,
        })
    }

    pub fn scalar_alias(name: &str) -> Option<Self> {
        Self::integer_alias(name).or_else(|| {
            Some(match name {
                "bool" | "System.Boolean" => Type::Bool,
                "float" | "System.Single" => Type::Float,
                "double" | "System.Double" => Type::Double,
                "decimal" | "System.Decimal" => Type::Decimal,
                "string" | "System.String" => Type::String,
                _ => return None,
            })
        })
    }

    pub fn integer_width(&self) -> u32 {
        match self {
            Type::Bool => 1,
            Type::Byte | Type::SByte => 8,
            Type::Short | Type::UShort | Type::Char => 16,
            Type::Int | Type::UInt => 32,
            Type::Long | Type::ULong => 64,
            Type::Enum(def) => {
                if def.wide {
                    64
                } else {
                    32
                }
            }
            _ => unreachable!("expected an integer, found {self}"),
        }
    }

    pub fn unsigned(&self) -> bool {
        matches!(
            self,
            Type::Byte | Type::UShort | Type::Char | Type::UInt | Type::ULong
        )
    }

    pub fn narrow_promoted(&self) -> bool {
        matches!(
            self,
            Type::Byte | Type::SByte | Type::Short | Type::UShort | Type::Char
        )
    }

    pub fn shared_cell(&self) -> bool {
        matches!(self, Type::Class(name) if name.starts_with("#Shared<"))
    }
    pub fn validation_witness(&self) -> bool {
        matches!(self, Type::Struct(name) | Type::Class(name) if name.starts_with('<'))
    }
    pub fn is_native_int(&self) -> bool {
        matches!(
            self,
            Type::Struct(name)
                if matches!(
                    name.as_str(),
                    crate::stdlib::INT_PTR | crate::stdlib::UINT_PTR
                )
        )
    }
    pub fn shareable_element(&self) -> bool {
        matches!(
            self,
            Type::Char
                | Type::SByte
                | Type::Byte
                | Type::Short
                | Type::UShort
                | Type::Int
                | Type::UInt
                | Type::Long
                | Type::ULong
                | Type::Float
                | Type::Double
                | Type::Bool
                | Type::Enum(_)
        )
    }
}
