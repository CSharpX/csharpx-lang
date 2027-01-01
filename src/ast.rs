use serde::{Deserialize, Serialize};

use std::fmt;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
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

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MemoryProfile {
    #[default]
    Managed,
    Hybrid,
    Freestanding,
    Kernel,
}

impl MemoryProfile {
    pub fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("managed") {
            Some(Self::Managed)
        } else if value.eq_ignore_ascii_case("hybrid") {
            Some(Self::Hybrid)
        } else if value.eq_ignore_ascii_case("freestanding")
            || value.eq_ignore_ascii_case("no-gc")
            || value.eq_ignore_ascii_case("nogc")
        {
            Some(Self::Freestanding)
        } else if value.eq_ignore_ascii_case("kernel")
            || value.eq_ignore_ascii_case("bare-metal")
            || value.eq_ignore_ascii_case("baremetal")
        {
            Some(Self::Kernel)
        } else {
            None
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Managed => "Managed",
            Self::Hybrid => "Hybrid",
            Self::Freestanding => "Freestanding",
            Self::Kernel => "Kernel",
        }
    }

    pub fn is_no_gc(self) -> bool {
        matches!(self, Self::Freestanding | Self::Kernel)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Type {
    #[default]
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
    ArrayBase,
    Matrix(Box<Type>, usize),
    Array(Box<Type>),
    Pointer(Box<Type>),
    ByRef(Box<Type>, bool), // true for out parameters
    Null,
    Half,
    BFloat16,
}

pub const TOP_LEVEL_CLASS: &str = "#top";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Import {
    pub loc: Loc,
    pub scope: String,
    pub path: String,
    #[serde(default)]
    pub is_static: bool,
    #[serde(default)]
    pub global: bool,
    #[serde(default)]
    pub implicit: bool,
}

/// An alias is local to this declaration space. Its right-hand side is
/// resolved without the other using directives at the same lexical level.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UsingAlias {
    pub loc: Loc,
    pub scope: String,
    pub name: String,
    pub target: Type,
    pub global: bool,
    pub namespace: bool,
}

/// A source unit represents one lexical namespace scope within a file.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct File {
    pub loc: Loc,
    pub namespace: String,
    pub imports: Vec<Import>,
    #[serde(default)]
    pub aliases: Vec<UsingAlias>,
    // Filled at namespace resolution before partial classes (including
    // instance and static initializers) move between source units.
    #[serde(skip)]
    pub linq_sites: Vec<(usize, usize)>,
    pub top_level: Vec<Stmt>,
    pub classes: Vec<Class>,
    pub structs: Vec<Struct>,
    pub enums: Vec<EnumDecl>,
}

/// An enum has the exact storage, ABI and ordering of its integral base.
/// Keep this closed set separate from Type to avoid invalid or recursive bases.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EnumRepr {
    SByte,
    Byte,
    Short,
    UShort,
    Int,
    UInt,
    Long,
    ULong,
}

impl EnumRepr {
    pub fn ty(self) -> Type {
        match self {
            Self::SByte => Type::SByte,
            Self::Byte => Type::Byte,
            Self::Short => Type::Short,
            Self::UShort => Type::UShort,
            Self::Int => Type::Int,
            Self::UInt => Type::UInt,
            Self::Long => Type::Long,
            Self::ULong => Type::ULong,
        }
    }

    pub fn bytes(self) -> u32 {
        self.ty().integer_width() / 8
    }
}

impl EnumType {
    pub(crate) fn underlying(&self) -> Type {
        self.repr.ty()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct EnumDecl {
    #[serde(default)]
    pub declared_access: Option<Access>,
    pub loc: Loc,
    pub name: String,
    pub repr: EnumRepr,
    pub flags: bool,
    pub members: Vec<(Loc, String, Option<Expr>)>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub struct EnumType {
    pub name: String,
    pub repr: EnumRepr,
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
    #[serde(default)]
    pub unmanaged: bool,
    pub constructor: bool,
    pub bounds: Vec<Type>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StructLayoutKind {
    Sequential,
    Explicit,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StructLayoutAttr {
    pub kind: StructLayoutKind,
    pub pack: Option<u32>,
    pub size: Option<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Struct {
    #[serde(default)]
    pub declared_access: Option<Access>,
    pub loc: Loc,
    pub name: String,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub is_ref: bool,
    #[serde(default)]
    pub is_partial: bool,
    #[serde(default)]
    pub must_dispose: bool,
    #[serde(default)]
    pub interfaces: Vec<(Loc, Type)>,
    #[serde(default)]
    pub layout: Option<StructLayoutAttr>,
    #[serde(default)]
    pub field_offsets: Vec<Option<u32>>,
    #[serde(default)]
    pub inline_array: Option<u32>,
    #[serde(default)]
    pub fixed_buffer: Option<(Type, u32)>,
    #[serde(default)]
    pub contracts: Vec<Contract>,
    pub record: Option<RecordStruct>,
    // Explicit fields follow positional properties in the native layout.
    pub stored_fields: Vec<(Access, Setter)>,
    // Stored auto-properties share the field layout but have no address
    // accessible to user code. Names survive partial-struct concatenation.
    #[serde(default)]
    pub auto_properties: Vec<String>,
    pub type_params: Vec<String>,
    pub rules: Vec<ParameterRule>,
    pub fields: Vec<(Loc, Type, String)>,
    // Only compiler-created validation types can carry this evidence.
    #[serde(default)]
    pub unmanaged_witness: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordStruct {
    Mutable,
    ReadOnly,
}

pub const IMPLICIT_CONVERSION: &str = "#op_Implicit";
pub const EXPLICIT_CONVERSION: &str = "#op_Explicit";

pub fn conversion_operator(name: &str) -> bool {
    matches!(name, IMPLICIT_CONVERSION | EXPLICIT_CONVERSION)
}

// These names cannot be spelled by a source identifier. Sharing names with
// ordinary methods named op_Addition would accidentally make them operators.
pub fn user_operator(token: &str, arity: usize) -> Option<&'static str> {
    Some(match (token, arity) {
        ("+", 1) => "#op_UnaryPlus",
        ("-", 1) => "#op_UnaryNegation",
        ("+", 2) => "#op_Addition",
        ("-", 2) => "#op_Subtraction",
        ("*", 2) => "#op_Multiply",
        ("/", 2) => "#op_Division",
        ("%", 2) => "#op_Modulus",
        ("!", 1) => "#op_LogicalNot",
        ("~", 1) => "#op_OnesComplement",
        ("&", 2) => "#op_BitwiseAnd",
        ("|", 2) => "#op_BitwiseOr",
        ("^", 2) => "#op_ExclusiveOr",
        ("==", 2) => "#op_Equality",
        ("!=", 2) => "#op_Inequality",
        ("<", 2) => "#op_LessThan",
        (">", 2) => "#op_GreaterThan",
        ("<=", 2) => "#op_LessThanOrEqual",
        (">=", 2) => "#op_GreaterThanOrEqual",
        _ => return None,
    })
}

// Record structs use a private method table so they share method binding,
// overload resolution and generic specialization with classes. Their value
// representation remains the original inline struct, including in arrays.
pub fn struct_members(owner: &str) -> String {
    let mut name = owner.to_owned();
    name.insert_str(owner.find('<').unwrap_or(owner.len()), "#members");
    name
}

/// A type used as a lexical owner carries the cumulative arity at this
/// segment. This distinguishes A<T>.B<U> from A<T,U>.B without inventing
/// a second representation for closed types in the generic expander.
pub fn type_owner(name: &str, arity: usize) -> String {
    if arity == 0 {
        name.to_owned()
    } else {
        format!("{name}#arity{arity}")
    }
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

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComInterfaceKind {
    Dual,
    IUnknown,
    IDispatch,
    IInspectable,
}

impl ComInterfaceKind {
    pub fn vtable_offset(self) -> usize {
        match self {
            Self::Dual | Self::IDispatch => 7,
            Self::IUnknown => 3,
            Self::IInspectable => 6,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComMarshalAs {
    Bool,
    VariantBool,
    LPStr,
    LPWStr,
    LPUTF8Str,
    BStr,
    IUnknown,
    Interface,
    Scalar,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ComImportAttr {
    pub guid: Option<[u8; 16]>,
    pub interface_kind: ComInterfaceKind,
    pub coclass: Option<Type>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct ComMethodAttr {
    pub preserve_sig: bool,
    pub ret_marshal: Option<ComMarshalAs>,
    pub param_marshals: Vec<Option<ComMarshalAs>>,
}

pub fn parse_guid_bytes(input: &str) -> Option<[u8; 16]> {
    let s = input.trim();
    let s = if s.len() == 38
        && ((s.starts_with('{') && s.ends_with('}')) || (s.starts_with('(') && s.ends_with(')')))
    {
        &s[1..37]
    } else {
        s
    };
    let mut hex = String::with_capacity(32);
    if s.len() == 36 {
        let bytes = s.as_bytes();
        if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
            return None;
        }
        hex.push_str(&s[0..8]);
        hex.push_str(&s[9..13]);
        hex.push_str(&s[14..18]);
        hex.push_str(&s[19..23]);
        hex.push_str(&s[24..36]);
    } else if s.len() == 32 {
        hex.push_str(s);
    } else {
        return None;
    }
    let mut raw = [0u8; 16];
    for (i, slot) in raw.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    let mut out = [0u8; 16];
    out[0] = raw[3];
    out[1] = raw[2];
    out[2] = raw[1];
    out[3] = raw[0];
    out[4] = raw[5];
    out[5] = raw[4];
    out[6] = raw[7];
    out[7] = raw[6];
    out[8..16].copy_from_slice(&raw[8..16]);
    Some(out)
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Class {
    // A missing access modifier on one partial declaration inherits the
    // explicit modifier (if any) on the remaining declarations.
    #[serde(default)]
    pub declared_access: Option<Access>,
    pub delegate: bool,
    pub record: bool,
    #[serde(default)]
    pub is_partial: bool,
    #[serde(default)]
    pub com_import: Option<ComImportAttr>,
    #[serde(default)]
    pub json_serializable: Vec<(Loc, Type)>,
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

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Setter {
    Public,
    Protected,
    #[default]
    Private,
    Constructor,
    Init,
    Internal,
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

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StaticStorage {
    #[default]
    Global,
    Thread,
    // Requires namespace lookup, including global imports, before binding.
    UnqualifiedThread,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct ClassField {
    pub loc: Loc,
    pub name: String,
    pub ty: Type,
    pub access: Access,
    pub property: bool,
    pub required: bool,
    #[serde(default)]
    pub is_static: bool,
    #[serde(default)]
    pub storage: StaticStorage,
    #[serde(default)]
    pub is_const: bool,
    #[serde(default)]
    pub const_value: Option<Expr>,
    #[serde(default)]
    pub field_offset: Option<u32>,
    #[serde(default)]
    pub linker_section: Option<String>,
    #[serde(default)]
    pub fixed_buffer: Option<(Type, u32)>,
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
        #[serde(default)]
        set_last_error: bool,
    },
    Export {
        entry_point: Option<String>,
    },
    ComMethod(ComMethodAttr),
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Method {
    #[serde(default)]
    pub hides_base: bool,
    #[serde(default)]
    pub overload_priority: i32,
    pub contracts: Vec<Contract>,
    #[serde(default)]
    pub extension: bool,
    pub is_async: bool,
    #[serde(default)]
    pub is_partial: bool,
    pub dispatch: Dispatch,
    pub base_args: Option<Vec<Expr>>,
    #[serde(default)]
    pub this_init: bool,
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
    #[serde(default)]
    pub param_defaults: Vec<Option<Expr>>,
    #[serde(default)]
    pub param_in: Vec<bool>,
    #[serde(default)]
    pub param_scoped: Vec<bool>,
    #[serde(default)]
    pub is_params: bool,
    #[serde(default)]
    pub linker_section: Option<String>,
    #[serde(default)]
    pub is_panic_handler: bool,
    #[serde(default)]
    pub is_fuzz_target: bool,
    #[serde(default)]
    pub visit_fields: Option<String>,
    pub body: Stmt,
}

// Computed properties are zero-argument instance methods with an internal
// name that cannot collide with a user-callable identifier.
const GETTER_PREFIX: &str = "#get_";
pub const INDEX_GET: &str = "#index_get";
pub const INDEX_SET: &str = "#index_set";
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

    /// Async signatures expose Task<T> or ValueTask<T>, while the body returns T.
    pub fn result(&self) -> &Type {
        if self.is_async {
            if let Type::Task(inner) = &self.ret {
                return inner;
            }
            if let Type::Struct(n) = &self.ret
                && n == crate::stdlib::VALUE_TASK_VOID
            {
                return &Type::Void;
            }
            if let Type::Generic(n, args) = &self.ret
                && n == crate::stdlib::VALUE_TASK
                && let Some(inner) = args.first()
            {
                return inner;
            }
        }
        &self.ret
    }

    pub fn entry_point(&self) -> bool {
        self.name == "Main"
            && self.type_params.is_empty()
            && !self.instance
            && !self.external
            && (self.params.is_empty()
                || (!self.is_in_param(0)
                    && matches!(self.params.as_slice(),
                    [(_, Type::Array(inner), _)] if **inner == Type::String)))
            && matches!(self.result(), Type::Int | Type::Void)
    }

    pub fn conversion_source(&self) -> &Type {
        debug_assert!(conversion_operator(&self.name));
        match &self.params[0].1 {
            Type::ByRef(inner, false) if self.is_in_param(0) => inner,
            source => source,
        }
    }

    pub fn is_in_param(&self, index: usize) -> bool {
        self.param_in.get(index).copied().unwrap_or(false)
    }

    pub fn is_scoped_param(&self, index: usize) -> bool {
        self.param_scoped.get(index).copied().unwrap_or(false)
    }

    pub fn param_default(&self, index: usize) -> Option<&Expr> {
        self.param_defaults.get(index).and_then(Option::as_ref)
    }

    pub fn min_arity(&self) -> usize {
        self.params
            .iter()
            .enumerate()
            .filter(|&(i, _)| {
                self.param_default(i).is_none() && !(self.is_params && i + 1 == self.params.len())
            })
            .count()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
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

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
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
    Scoped(Box<Stmt>),
    Overflow(bool, Box<Stmt>),
    Const(Type, String, Expr),
    Local(Option<Type>, String, Expr),
    Using(Option<Type>, String, Expr, Disposal),
    Expr(Expr),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    Do(Expr, Box<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Expr>, Box<Stmt>),
    ForEach(Option<Type>, String, Expr, Box<Stmt>),
    YieldReturn(Expr),
    YieldBreak,
    Return(Option<Expr>),
    Break,
    Continue,
    #[default]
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
    UsingGuard,       // Compiler-synthesized guard or call in using cleanup.
    TaskLambda,       // Parser marker until the enclosing Task.Run has been resolved.
    Collection,       // A target-typed collection argument, not an inferred new[].
    Value,
    SharedPool,
    SpanExtension, // The receiver is a value and System is in scope here.
    Predefined,
    Type(Box<str>),                // Original spelling before namespace expansion.
    StaticImport(Box<[String]>),   // Declaring types in the nearest using-static scope.
    Extension(Box<[Vec<String>]>), // Declaring types, grouped in lexical lookup order.
    #[serde(alias = "ValueTypePattern")]
    OpenTypePattern, // Source or target was open before specialization.
    ArrayTypePattern,              // Test involved an array with an open element type.
    ImportedIntrinsic, // Unqualified System or System.IO call bound before merging partials.
    OutCell(Box<Type>), // Synthesized storage for an out local captured by a closure.
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Expr {
    pub loc: Loc,
    #[serde(default)]
    pub label: Option<Box<str>>,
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
    As(Box<Expr>, Type),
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
    InRef(Box<Expr>),
    OutVar(Option<Type>, String),
    Throw(Box<Expr>),
    TargetNew(Vec<Expr>, Vec<(String, Expr)>, Option<Initializers>),
    Group(Box<Expr>), // grouping matters for the signed minimum literal rule
    // Pattern input, its initializer, test and per-evaluation cache flags.
    Bind(String, Box<Expr>, Box<Expr>, Vec<String>),
    Guard(String, Box<Expr>, Box<Expr>),
    Choice(Box<Expr>, Box<Expr>, Box<Expr>),
    Switch(Vec<(Expr, Expr)>, Option<Box<Expr>>),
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
    Cell(Box<Expr>, Vec<Expr>),
    NewMatrix(Type, Vec<Expr>, Vec<Expr>),
    // Explicit lengths with an initializer. An axis below an empty row
    // has no observed length, so its declared size must survive lowering.
    SizedInit(Type, Vec<Expr>, Vec<Expr>, Vec<Option<usize>>),
    StackAlloc(Type, Box<Expr>),
    NewArray(Option<Type>, Option<Box<Expr>>, Vec<Expr>),
    NewInstance(Type, Vec<Expr>, Vec<(String, Expr)>),
    With(Box<Expr>, Vec<(String, Expr)>),
    CollectionInit(Box<Expr>, Initializers),
    Invoke(Box<Expr>, String, Vec<Expr>),
    GenericInvoke(Box<Expr>, String, Vec<Type>, Vec<Expr>),
    TypeName(Type), // Constructed static receiver, e.g. Box<int>.Create().
    Sequence(Vec<Expr>),
    NameOf(Box<Expr>, String),
    SizeOf(Type),
    Assign(Box<Expr>, String, Box<Expr>),
    Increment(Box<Expr>, bool, bool),
    Call(String, Vec<Expr>), // possibly qualified
    GenericCall(String, Vec<Type>, Vec<Expr>),
    // Identity after name resolution and specialization. The flag selects == vs !=.
    TypeEqual(Type, Type, bool),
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

    pub fn float_bound(single: bool, name: &str) -> Option<Self> {
        let (ty, val) = if single {
            let v: f32 = match name {
                "NaN" => f32::NAN,
                "PositiveInfinity" => f32::INFINITY,
                "NegativeInfinity" => f32::NEG_INFINITY,
                "Epsilon" => f32::from_bits(1),
                "MinValue" => f32::MIN,
                "MaxValue" => f32::MAX,
                _ => return None,
            };
            (Type::Float, f64::from(v))
        } else {
            let v: f64 = match name {
                "NaN" => f64::NAN,
                "PositiveInfinity" => f64::INFINITY,
                "NegativeInfinity" => f64::NEG_INFINITY,
                "Epsilon" => f64::from_bits(1),
                "MinValue" => f64::MIN,
                "MaxValue" => f64::MAX,
                _ => return None,
            };
            (Type::Double, v)
        };
        Some(Self::ScalarConstant(ty, val.to_bits() as i64))
    }

    pub fn math_constant(name: &str) -> Option<Self> {
        let v = match name {
            "PI" => std::f64::consts::PI,
            "E" => std::f64::consts::E,
            "Tau" => std::f64::consts::TAU,
            _ => return None,
        };
        Some(Self::ScalarConstant(Type::Double, v.to_bits() as i64))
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
                "System.Half" => Type::Half,
                "CSharpX.BFloat16" => Type::BFloat16,
                "double" | "System.Double" => Type::Double,
                "decimal" | "System.Decimal" => Type::Decimal,
                "string" | "System.String" => Type::String,
                _ => return None,
            })
        })
    }

    pub(crate) fn reduced_float(&self) -> bool {
        matches!(self, Self::Half | Self::BFloat16)
    }

    pub fn integer_width(&self) -> u32 {
        match self {
            Type::Bool => 1,
            Type::Byte | Type::SByte => 8,
            Type::Short | Type::UShort | Type::Char => 16,
            Type::Int | Type::UInt => 32,
            Type::Long | Type::ULong => 64,
            Type::Enum(def) => def.underlying().integer_width(),
            _ => unreachable!("expected an integer, found {self}"),
        }
    }

    pub fn unsigned(&self) -> bool {
        if let Type::Enum(def) = self {
            return def.underlying().unsigned();
        }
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

    pub fn native_buffer(&self) -> bool {
        match self {
            Type::Struct(name) => crate::stdlib::is_native_buffer(name),
            Type::Generic(name, _) => name == crate::stdlib::NATIVE_BUFFER,
            _ => false,
        }
    }

    pub fn native_arena(&self) -> bool {
        matches!(self, Type::Struct(name) if name == crate::stdlib::NATIVE_ARENA)
    }

    pub fn native_buffer_element(&self) -> Option<Type> {
        if !self.native_buffer() {
            return None;
        }
        match self {
            Type::Generic(_, args) => args.first().cloned(),
            Type::Struct(name) => Some(match name.split_once('<')?.1.strip_suffix('>')? {
                "char" => Type::Char,
                "sbyte" => Type::SByte,
                "byte" => Type::Byte,
                "short" => Type::Short,
                "ushort" => Type::UShort,
                "bool" => Type::Bool,
                "int" => Type::Int,
                "uint" => Type::UInt,
                "long" => Type::Long,
                "ulong" => Type::ULong,
                "float" => Type::Float,
                "System.Half" => Type::Half,
                "CSharpX.BFloat16" => Type::BFloat16,
                "double" => Type::Double,
                "decimal" => Type::Decimal,
                witness if witness.starts_with('<') => Type::Struct(witness.into()),
                _ => return None,
            }),
            _ => None,
        }
    }
    pub fn shareable_element(&self) -> bool {
        matches!(
            self,
            Type::Char
                | Type::SByte
                | Type::Byte
                | Type::Short
                | Type::UShort
                | Type::Half
                | Type::BFloat16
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
