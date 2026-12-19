//! Syntax tree. The checker rewrites surface forms (paths, calls, method calls)
//! into resolved forms (`Var`, `FnCall`, `Builtin`, ...) and fills in `ty`.

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Bool,
    Str,
    Unit,
    Never,
    Struct(String),
    Enum(String),
    Vec(Box<Type>),
    Array(Box<Type>, u64),
    Ref(bool, Box<Type>),
    /// An inference variable (e.g. the element type of `Vec::new()`), solved by the checker.
    Infer(u32),
    Unknown,
}

impl Type {
    pub fn is_int(&self) -> bool {
        matches!(
            self,
            Type::I8
                | Type::I16
                | Type::I32
                | Type::I64
                | Type::U8
                | Type::U16
                | Type::U32
                | Type::U64
        )
    }
    pub fn is_signed(&self) -> bool {
        matches!(self, Type::I8 | Type::I16 | Type::I32 | Type::I64)
    }
    pub fn is_float(&self) -> bool {
        matches!(self, Type::F32 | Type::F64)
    }
    pub fn is_numeric(&self) -> bool {
        self.is_int() || self.is_float()
    }
    pub fn bits(&self) -> u32 {
        match self {
            Type::I8 | Type::U8 => 8,
            Type::I16 | Type::U16 => 16,
            Type::I32 | Type::U32 | Type::F32 => 32,
            _ => 64,
        }
    }
    pub fn is_unitish(&self) -> bool {
        matches!(self, Type::Unit | Type::Never)
    }
    pub fn int_range(&self) -> (i128, i128) {
        match self {
            Type::I8 => (i8::MIN as i128, i8::MAX as i128),
            Type::I16 => (i16::MIN as i128, i16::MAX as i128),
            Type::I32 => (i32::MIN as i128, i32::MAX as i128),
            Type::I64 => (i64::MIN as i128, i64::MAX as i128),
            Type::U8 => (0, u8::MAX as i128),
            Type::U16 => (0, u16::MAX as i128),
            Type::U32 => (0, u32::MAX as i128),
            Type::U64 => (0, u64::MAX as i128),
            _ => (0, 0),
        }
    }
    pub fn name(&self) -> String {
        match self {
            Type::I8 => "i8".into(),
            Type::I16 => "i16".into(),
            Type::I32 => "i32".into(),
            Type::I64 => "i64".into(),
            Type::U8 => "u8".into(),
            Type::U16 => "u16".into(),
            Type::U32 => "u32".into(),
            Type::U64 => "u64".into(),
            Type::F32 => "f32".into(),
            Type::F64 => "f64".into(),
            Type::Bool => "bool".into(),
            Type::Str => "str".into(),
            Type::Unit => "()".into(),
            Type::Never => "!".into(),
            Type::Struct(n) | Type::Enum(n) => n.clone(),
            Type::Vec(t) => format!("Vec<{}>", t.name()),
            Type::Array(t, n) => format!("[{}; {}]", t.name(), n),
            Type::Ref(m, t) => format!("&{}{}", if *m { "mut " } else { "" }, t.name()),
            Type::Infer(_) => "_".into(),
            Type::Unknown => "{unknown}".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Len {
    Lit(u64),
    Name(String),
}

#[derive(Debug, Clone)]
pub enum TypeExpr {
    Named(String, Vec<TypeExpr>, u32, u32),
    Ref(bool, Box<TypeExpr>),
    Array(Box<TypeExpr>, Len, u32, u32),
    Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl BinOp {
    pub fn is_cmp(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }
    pub fn c_op(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::And => "&&",
            BinOp::Or => "||",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone)]
pub enum FmtPiece {
    Lit(Vec<u8>),
    Arg(usize, Option<u32>),
}

#[derive(Debug, Clone)]
pub enum Builtin {
    Print {
        pieces: Vec<FmtPiece>,
        newline: bool,
        stderr: bool,
    },
    Panic {
        pieces: Vec<FmtPiece>,
    },
    Assert {
        pieces: Option<Vec<FmtPiece>>,
    },
    AssertEq,
    NowNs,
    Exit,
    Drop,
    ArgsLen,
    Arg,
    BlackBox,
    VecNew,
    VecWithCap,
    VecLit,
    VecRepeat,
    VecPush,
    VecPop,
    VecLen,
    VecClear,
    VecLast,
    VecSwap,
    VecClone,
    VecTruncate,
    StrLen,
    StrParseI64,
    StrParseF64,
    ArrLen(u64),
    FloatFn(&'static str),
    FloatBin(&'static str),
    FloatPowi,
    IntAbs,
    IntMin,
    IntMax,
    IntPow,
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub line: u32,
    pub col: u32,
    pub ty: Type,
}

impl Expr {
    pub fn new(kind: ExprKind, line: u32, col: u32) -> Self {
        Expr {
            kind,
            line,
            col,
            ty: Type::Unknown,
        }
    }
    pub fn typed(kind: ExprKind, line: u32, col: u32, ty: Type) -> Self {
        Expr {
            kind,
            line,
            col,
            ty,
        }
    }
    pub fn take(&mut self) -> Expr {
        let line = self.line;
        let col = self.col;
        std::mem::replace(self, Expr::new(ExprKind::Placeholder, line, col))
    }
    /// Control-flow forms that end a statement without a `;`.
    pub fn is_block_like(&self) -> bool {
        matches!(
            self.kind,
            ExprKind::Block(_)
                | ExprKind::If(..)
                | ExprKind::While(..)
                | ExprKind::Loop(_)
                | ExprKind::For(..)
                | ExprKind::Match(..)
        )
    }
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Int(u64, Option<String>),
    Float(f64, Option<String>),
    Bool(bool),
    Str(Vec<u8>),
    Char(u8),
    UnitLit,
    Path(Vec<String>),
    Call(Box<Expr>, Vec<Expr>),
    Macro(String, Vec<Expr>),
    MethodCall(Box<Expr>, String, Vec<Expr>),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Assign(Option<BinOp>, Box<Expr>, Box<Expr>),
    Cast(Box<Expr>, TypeExpr),
    AddrOf(bool, Box<Expr>),
    Deref(Box<Expr>),
    StructLit(String, Vec<(String, Expr)>),
    ArrayLit(Vec<Expr>),
    ArrayRepeat(Box<Expr>, Len),
    Block(Block),
    If(Box<Expr>, Block, Option<Box<Expr>>),
    While(Box<Expr>, Block),
    Loop(Block),
    /// name, C name (filled by checker), iterable, body
    For(String, String, Box<Expr>, Block),
    /// lo, hi, inclusive, reversed
    Range(Box<Expr>, Box<Expr>, bool, bool),
    Match(Box<Expr>, Vec<Arm>),
    Break,
    Continue,
    Return(Option<Box<Expr>>),
    // ---- resolved forms (produced by the checker) ----
    Var(String),
    Const(String),
    FnCall(String, Vec<Expr>),
    Variant(String, usize, Vec<Expr>),
    Builtin(Builtin, Vec<Expr>),
    Placeholder,
}

#[derive(Debug, Clone)]
pub struct Arm {
    pub pat: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Debug, Clone)]
pub struct Pattern {
    pub kind: PatKind,
    pub line: u32,
    pub col: u32,
    pub ty: Type,
}

#[derive(Debug, Clone)]
pub enum PatKind {
    Wild,
    /// name, C name
    Bind(String, String),
    Int(i128),
    Bool(bool),
    Range(i128, i128, bool),
    /// path, sub-patterns, resolved variant index
    Variant(Vec<String>, Vec<Pattern>, usize),
    Or(Vec<Pattern>),
    /// `..` inside a variant pattern: the remaining fields (expanded by the checker).
    Rest,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum Stmt {
    Let {
        name: String,
        mutable: bool,
        ty: Option<TypeExpr>,
        init: Option<Expr>,
        cname: String,
        rty: Type,
        line: u32,
        col: u32,
    },
    Expr(Expr, bool),
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfKind {
    Value,
    Ref,
    RefMut,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: TypeExpr,
    pub mutable: bool,
    pub cname: String,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone)]
pub struct Func {
    pub name: String,
    pub owner: Option<String>,
    pub self_kind: Option<SelfKind>,
    pub self_mut: bool,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Block,
    pub cname: String,
    pub line: u32,
    pub col: u32,
    pub inline: bool,
}

#[derive(Debug, Clone)]
pub struct StructDef {
    pub name: String,
    pub fields: Vec<(String, TypeExpr)>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: String,
    pub variants: Vec<(String, Vec<TypeExpr>)>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone)]
pub struct ConstDef {
    pub name: String,
    pub ty: TypeExpr,
    pub value: Expr,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Program {
    pub structs: Vec<StructDef>,
    pub enums: Vec<EnumDef>,
    pub consts: Vec<ConstDef>,
    pub fns: Vec<Func>,
}
