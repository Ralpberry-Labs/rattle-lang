//! Type checker. Resolves names, infers literal types, checks mutability,
//! exhaustiveness and moves, and rewrites the tree into resolved forms.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::error::{CompileError, Result};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct Sig {
    pub cname: String,
    pub self_kind: Option<SelfKind>,
    pub self_ty: Option<Type>,
    pub params: Vec<Type>,
    pub ret: Type,
}

#[derive(Debug, Clone)]
struct VarInfo {
    cname: String,
    ty: Type,
}

pub struct Checker {
    pub structs: HashMap<String, Vec<(String, Type)>>,
    pub enums: HashMap<String, Vec<(String, Vec<Type>)>>,
    pub sigs: HashMap<String, Sig>,
    pub consts: HashMap<String, (Type, String, Option<i128>)>,
    fns: HashMap<String, String>,
    methods: HashMap<(String, String), String>,
    scopes: Vec<HashMap<String, VarInfo>>,
    mutable: HashMap<String, bool>,
    display: HashMap<String, String>,
    var_loop: HashMap<String, usize>,
    moved: HashSet<String>,
    loop_depth: usize,
    loop_breaks: Vec<bool>,
    ret: Type,
    self_ty: Option<String>,
    counter: usize,
    copy_memo: HashMap<String, bool>,
    subst: Vec<Option<Type>>,
}

fn err<T>(msg: impl Into<String>, e: &Expr) -> Result<T> {
    Err(CompileError::new(msg, e.line, e.col))
}

fn prim(name: &str) -> Option<Type> {
    Some(match name {
        "i8" => Type::I8,
        "i16" => Type::I16,
        "i32" => Type::I32,
        "i64" | "isize" => Type::I64,
        "u8" => Type::U8,
        "u16" => Type::U16,
        "u32" => Type::U32,
        "u64" | "usize" => Type::U64,
        "f32" => Type::F32,
        "f64" => Type::F64,
        "bool" => Type::Bool,
        "str" => Type::Str,
        _ => return None,
    })
}

fn is_untyped_lit(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_, None) | ExprKind::Float(_, None) => true,
        ExprKind::Unary(UnOp::Neg, inner) => is_untyped_lit(inner),
        _ => false,
    }
}

fn is_place(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Var(_) | ExprKind::Deref(_) => true,
        ExprKind::Field(b, _) | ExprKind::Index(b, _) => is_place(b),
        _ => false,
    }
}

fn mismatch(expected: &Type, found: &Type, e: &Expr) -> CompileError {
    CompileError::new(
        format!(
            "mismatched types: expected `{}`, found `{}`",
            expected.name(),
            found.name()
        ),
        e.line,
        e.col,
    )
}

fn wrap(kind: ExprKind, ty: Type, at: &Expr) -> Expr {
    Expr::typed(kind, at.line, at.col, ty)
}

/// Inserts `*` until the expression is no longer a reference.
fn deref_all(mut e: Expr) -> Expr {
    while let Type::Ref(_, inner) = e.ty.clone() {
        let (l, c) = (e.line, e.col);
        e = Expr::typed(ExprKind::Deref(Box::new(e)), l, c, *inner);
    }
    e
}

pub fn parse_fmt(s: &[u8], at: &Expr) -> Result<Vec<FmtPiece>> {
    let mut pieces = Vec::new();
    let mut lit = Vec::new();
    let mut i = 0;
    let mut n = 0;
    while i < s.len() {
        let c = s[i];
        if c == b'{' && i + 1 < s.len() && s[i + 1] == b'{' {
            lit.push(b'{');
            i += 2;
        } else if c == b'}' && i + 1 < s.len() && s[i + 1] == b'}' {
            lit.push(b'}');
            i += 2;
        } else if c == b'{' {
            let start = i + 1;
            let mut j = start;
            while j < s.len() && s[j] != b'}' {
                j += 1;
            }
            if j >= s.len() {
                return err(
                    "unterminated `{` in format string (use `{{` for a literal brace)",
                    at,
                );
            }
            let spec = std::str::from_utf8(&s[start..j]).unwrap_or("");
            let prec = if spec.is_empty() || spec == ":?" {
                None
            } else if let Some(p) = spec.strip_prefix(":.") {
                match p.parse::<u32>() {
                    Ok(v) if v <= 30 => Some(v),
                    _ => return err(format!("invalid precision in `{{{}}}`", spec), at),
                }
            } else {
                return err(
                    format!(
                        "unsupported format spec `{{{}}}`; use `{{}}` or `{{:.N}}`",
                        spec
                    ),
                    at,
                );
            };
            if !lit.is_empty() {
                pieces.push(FmtPiece::Lit(std::mem::take(&mut lit)));
            }
            pieces.push(FmtPiece::Arg(n, prec));
            n += 1;
            i = j + 1;
        } else if c == b'}' {
            return err(
                "unmatched `}` in format string (use `}}` for a literal brace)",
                at,
            );
        } else {
            lit.push(c);
            i += 1;
        }
    }
    if !lit.is_empty() {
        pieces.push(FmtPiece::Lit(lit));
    }
    Ok(pieces)
}

fn fmt_arg_count(p: &[FmtPiece]) -> usize {
    p.iter().filter(|x| matches!(x, FmtPiece::Arg(..))).count()
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl Checker {
    pub fn new() -> Self {
        Checker {
            structs: HashMap::new(),
            enums: HashMap::new(),
            sigs: HashMap::new(),
            consts: HashMap::new(),
            fns: HashMap::new(),
            methods: HashMap::new(),
            scopes: vec![],
            mutable: HashMap::new(),
            display: HashMap::new(),
            var_loop: HashMap::new(),
            moved: HashSet::new(),
            loop_depth: 0,
            loop_breaks: vec![],
            ret: Type::Unit,
            self_ty: None,
            counter: 0,
            copy_memo: HashMap::new(),
            subst: Vec::new(),
        }
    }

    // ------------------------------------------------------------ inference

    fn new_infer(&mut self) -> Type {
        self.subst.push(None);
        Type::Infer(self.subst.len() as u32 - 1)
    }

    pub fn resolve(&self, t: &Type) -> Type {
        match t {
            Type::Infer(i) => match &self.subst[*i as usize] {
                Some(b) => self.resolve(b),
                None => t.clone(),
            },
            Type::Vec(e) => Type::Vec(Box::new(self.resolve(e))),
            Type::Array(e, n) => Type::Array(Box::new(self.resolve(e)), *n),
            Type::Ref(m, e) => Type::Ref(*m, Box::new(self.resolve(e))),
            t => t.clone(),
        }
    }

    fn has_infer(t: &Type) -> bool {
        match t {
            Type::Infer(_) => true,
            Type::Vec(e) | Type::Array(e, _) | Type::Ref(_, e) => Self::has_infer(e),
            _ => false,
        }
    }

    fn unify(&mut self, a: &Type, b: &Type) -> bool {
        let (a, b) = (self.resolve(a), self.resolve(b));
        match (&a, &b) {
            (Type::Infer(i), Type::Infer(j)) if i == j => true,
            (Type::Infer(i), t) | (t, Type::Infer(i)) => {
                if *t == Type::Never || *t == Type::Unknown {
                    return true;
                }
                self.subst[*i as usize] = Some(t.clone());
                true
            }
            (Type::Vec(x), Type::Vec(y)) => self.unify(x, y),
            (Type::Array(x, n), Type::Array(y, m)) => n == m && self.unify(x, y),
            (Type::Ref(m1, x), Type::Ref(m2, y)) => m1 == m2 && self.unify(x, y),
            _ => a == b,
        }
    }

    fn coerce(&mut self, actual: &Type, expected: &Type) -> bool {
        let (a, e) = (self.resolve(actual), self.resolve(expected));
        if a == Type::Never {
            return true;
        }
        if let (Type::Ref(true, x), Type::Ref(false, y)) = (&a, &e) {
            let (x, y) = ((**x).clone(), (**y).clone());
            return self.unify(&x, &y);
        }
        self.unify(&a, &e)
    }

    /// Replaces solved inference variables everywhere in a function body.
    fn zonk_block(&self, b: &mut Block) -> Result<()> {
        for s in b.stmts.iter_mut() {
            match s {
                Stmt::Let {
                    init,
                    rty,
                    line,
                    col,
                    name,
                    ..
                } => {
                    *rty = self.resolve(rty);
                    if Self::has_infer(rty) {
                        return Err(CompileError::new(
                            format!("cannot infer the type of `{}`", name),
                            *line,
                            *col,
                        )
                        .with_note("add a type annotation, like `let v: Vec<i64> = Vec::new();`"));
                    }
                    if let Some(e) = init {
                        self.zonk_expr(e)?;
                    }
                }
                Stmt::Expr(e, _) => self.zonk_expr(e)?,
            }
        }
        if let Some(t) = &mut b.tail {
            self.zonk_expr(t)?;
        }
        Ok(())
    }

    fn zonk_pat(&self, p: &mut Pattern) {
        p.ty = self.resolve(&p.ty);
        match &mut p.kind {
            PatKind::Variant(_, subs, _) | PatKind::Or(subs) => {
                subs.iter_mut().for_each(|s| self.zonk_pat(s))
            }
            _ => {}
        }
    }

    fn zonk_expr(&self, e: &mut Expr) -> Result<()> {
        e.ty = self.resolve(&e.ty);
        if Self::has_infer(&e.ty) {
            return Err(CompileError::new(
                "cannot infer the element type of this Vec",
                e.line,
                e.col,
            )
            .with_note("add a type annotation, like `let v: Vec<i64> = Vec::new();`"));
        }
        match &mut e.kind {
            ExprKind::Call(a, args) | ExprKind::MethodCall(a, _, args) => {
                self.zonk_expr(a)?;
                for x in args {
                    self.zonk_expr(x)?;
                }
            }
            ExprKind::Macro(_, args)
            | ExprKind::FnCall(_, args)
            | ExprKind::Variant(_, _, args)
            | ExprKind::Builtin(_, args)
            | ExprKind::ArrayLit(args) => {
                for x in args {
                    self.zonk_expr(x)?;
                }
            }
            ExprKind::Field(a, _)
            | ExprKind::Unary(_, a)
            | ExprKind::Cast(a, _)
            | ExprKind::AddrOf(_, a)
            | ExprKind::Deref(a)
            | ExprKind::ArrayRepeat(a, _) => self.zonk_expr(a)?,
            ExprKind::Index(a, b)
            | ExprKind::Binary(_, a, b)
            | ExprKind::Assign(_, a, b)
            | ExprKind::Range(a, b, _, _) => {
                self.zonk_expr(a)?;
                self.zonk_expr(b)?;
            }
            ExprKind::StructLit(_, f) => {
                for x in f {
                    self.zonk_expr(&mut x.1)?;
                }
            }
            ExprKind::Block(b) | ExprKind::Loop(b) => self.zonk_block(b)?,
            ExprKind::If(c, t, e2) => {
                self.zonk_expr(c)?;
                self.zonk_block(t)?;
                if let Some(x) = e2 {
                    self.zonk_expr(x)?;
                }
            }
            ExprKind::While(c, b) | ExprKind::For(_, _, c, b) => {
                self.zonk_expr(c)?;
                self.zonk_block(b)?;
            }
            ExprKind::Match(s, arms) => {
                self.zonk_expr(s)?;
                for a in arms {
                    self.zonk_pat(&mut a.pat);
                    if let Some(g) = &mut a.guard {
                        self.zonk_expr(g)?;
                    }
                    self.zonk_expr(&mut a.body)?;
                }
            }
            ExprKind::Return(Some(v)) => self.zonk_expr(v)?,
            _ => {}
        }
        Ok(())
    }

    // ------------------------------------------------------------ types

    fn named_type(&self, n: &str) -> Option<Type> {
        if self.structs.contains_key(n) {
            Some(Type::Struct(n.to_string()))
        } else if self.enums.contains_key(n) {
            Some(Type::Enum(n.to_string()))
        } else {
            None
        }
    }

    fn self_type_name(&self, n: &str) -> Option<String> {
        if n == "Self" {
            self.self_ty.clone()
        } else {
            Some(n.to_string())
        }
    }

    fn len_value(&self, len: &Len, line: u32, col: u32) -> Result<u64> {
        match len {
            Len::Lit(v) => Ok(*v),
            Len::Name(n) => match self.consts.get(n) {
                Some((_, _, Some(v))) if *v >= 0 => Ok(*v as u64),
                Some(_) => Err(CompileError::new(
                    format!("const `{}` is not a non-negative integer", n),
                    line,
                    col,
                )),
                None => Err(CompileError::new(
                    format!("cannot find const `{}`", n),
                    line,
                    col,
                )),
            },
        }
    }

    pub fn resolve_type(&self, t: &TypeExpr) -> Result<Type> {
        Ok(match t {
            TypeExpr::Unit => Type::Unit,
            TypeExpr::Ref(m, inner) => Type::Ref(*m, Box::new(self.resolve_type(inner)?)),
            TypeExpr::Array(elem, len, l, c) => Type::Array(
                Box::new(self.resolve_type(elem)?),
                self.len_value(len, *l, *c)?,
            ),
            TypeExpr::Named(n, args, l, c) => {
                let e = |m: String| Err(CompileError::new(m, *l, *c));
                if n == "Vec" {
                    if args.len() != 1 {
                        return e("`Vec` takes exactly one type argument, like `Vec<i64>`".into());
                    }
                    return Ok(Type::Vec(Box::new(self.resolve_type(&args[0])?)));
                }
                if !args.is_empty() {
                    return e(format!("type `{}` does not take type arguments", n));
                }
                if let Some(p) = prim(n) {
                    return Ok(p);
                }
                if n == "String" {
                    return e("there is no `String` type yet; use `str` for text".into());
                }
                if n == "char" {
                    return e("there is no `char` type; use `u8` for bytes (char literals like 'a' are u8)".into());
                }
                let name = match self.self_type_name(n) {
                    Some(x) => x,
                    None => return e("`Self` is only valid inside an impl block".into()),
                };
                match self.named_type(&name) {
                    Some(t) => t,
                    None => return e(format!("cannot find type `{}`", n)),
                }
            }
        })
    }

    pub fn is_copy(&mut self, t: &Type) -> bool {
        match t {
            Type::Vec(_) => false,
            Type::Array(e, _) => self.is_copy(e),
            Type::Struct(n) | Type::Enum(n) => {
                if let Some(v) = self.copy_memo.get(n) {
                    return *v;
                }
                self.copy_memo.insert(n.clone(), true);
                let fields: Vec<Type> = if let Some(f) = self.structs.get(n) {
                    f.iter().map(|x| x.1.clone()).collect()
                } else {
                    self.enums
                        .get(n)
                        .map(|v| v.iter().flat_map(|x| x.1.clone()).collect())
                        .unwrap_or_default()
                };
                let r = fields.iter().all(|f| self.is_copy(f));
                self.copy_memo.insert(n.clone(), r);
                r
            }
            _ => true,
        }
    }

    fn printable(t: &Type) -> bool {
        t.is_numeric() || matches!(t, Type::Bool | Type::Str)
    }

    // ------------------------------------------------------------ scopes

    fn declare(&mut self, name: &str, ty: Type, mutable: bool) -> String {
        self.counter += 1;
        let cname = format!("{}_{}", sanitize(name), self.counter);
        self.scopes.last_mut().unwrap().insert(
            name.to_string(),
            VarInfo {
                cname: cname.clone(),
                ty,
            },
        );
        self.mutable.insert(cname.clone(), mutable);
        self.display.insert(cname.clone(), name.to_string());
        self.var_loop.insert(cname.clone(), self.loop_depth);
        cname
    }

    fn lookup(&self, name: &str) -> Option<VarInfo> {
        for s in self.scopes.iter().rev() {
            if let Some(v) = s.get(name) {
                let mut v = v.clone();
                v.ty = self.resolve(&v.ty);
                return Some(v);
            }
        }
        None
    }

    fn move_var(&mut self, e: &Expr) -> Result<()> {
        if let ExprKind::Var(c) = &e.kind {
            if self.is_copy(&e.ty) {
                return Ok(());
            }
            let name = self.display.get(c).cloned().unwrap_or_default();
            if self.var_loop.get(c).copied().unwrap_or(0) < self.loop_depth {
                return Err(CompileError::new(
                    format!(
                        "`{}` is moved inside a loop, so it would be used after being moved",
                        name
                    ),
                    e.line,
                    e.col,
                )
                .with_note("borrow it with `&` instead, or `.clone()` it"));
            }
            self.moved.insert(c.clone());
        }
        Ok(())
    }

    fn check_mutable(&self, e: &Expr) -> Result<()> {
        match &e.kind {
            ExprKind::Var(c) => {
                if !self.mutable.get(c).copied().unwrap_or(false) {
                    let n = self.display.get(c).cloned().unwrap_or_default();
                    return Err(CompileError::new(
                        format!("cannot mutate `{}`: it is not declared as mutable", n),
                        e.line,
                        e.col,
                    )
                    .with_note(format!("declare it with `let mut {}`", n)));
                }
                Ok(())
            }
            ExprKind::Field(b, _) => self.check_mutable(b),
            ExprKind::Index(b, _) => {
                if b.ty == Type::Str {
                    return err("strings are immutable", e);
                }
                self.check_mutable(b)
            }
            ExprKind::Deref(p) => match &p.ty {
                Type::Ref(true, _) => Ok(()),
                _ => Err(
                    CompileError::new("cannot mutate through a `&` reference", e.line, e.col)
                        .with_note("use a `&mut` reference"),
                ),
            },
            _ => err("cannot assign to this expression", e),
        }
    }

    /// Turns `e` into a pointer (`&T` / `&mut T`) to its value, for receivers.
    fn as_ptr(&mut self, mut e: Expr, need_mut: bool) -> Result<Expr> {
        loop {
            match e.ty.clone() {
                Type::Ref(m, inner) => {
                    if let Type::Ref(..) = *inner {
                        let (l, c) = (e.line, e.col);
                        e = Expr::typed(ExprKind::Deref(Box::new(e)), l, c, *inner);
                        continue;
                    }
                    if need_mut && !m {
                        return Err(CompileError::new(
                            "cannot mutate through a `&` reference",
                            e.line,
                            e.col,
                        )
                        .with_note("use a `&mut` reference"));
                    }
                    return Ok(e);
                }
                t => {
                    if need_mut && is_place(&e) {
                        self.check_mutable(&e)?;
                    }
                    let ty = Type::Ref(need_mut, Box::new(t));
                    let (l, c) = (e.line, e.col);
                    return Ok(Expr::typed(
                        ExprKind::AddrOf(need_mut, Box::new(e)),
                        l,
                        c,
                        ty,
                    ));
                }
            }
        }
    }

    // ------------------------------------------------------------ program

    pub fn check_program(&mut self, prog: &mut Program) -> Result<()> {
        for s in &prog.structs {
            if prim(&s.name).is_some() || self.named_type(&s.name).is_some() || s.name == "Vec" {
                return Err(CompileError::new(
                    format!("type `{}` is defined twice", s.name),
                    s.line,
                    s.col,
                ));
            }
            self.structs.insert(s.name.clone(), vec![]);
        }
        for e in &prog.enums {
            if prim(&e.name).is_some() || self.named_type(&e.name).is_some() || e.name == "Vec" {
                return Err(CompileError::new(
                    format!("type `{}` is defined twice", e.name),
                    e.line,
                    e.col,
                ));
            }
            self.enums.insert(e.name.clone(), vec![]);
        }
        self.scopes = vec![HashMap::new()];
        for c in prog.consts.iter_mut() {
            let t = self.resolve_type(&c.ty)?;
            if !(t.is_numeric() || t == Type::Bool || t == Type::Str) {
                return Err(CompileError::new(
                    "consts must be numbers, bools or str",
                    c.line,
                    c.col,
                ));
            }
            if self.consts.contains_key(&c.name) {
                return Err(CompileError::new(
                    format!("const `{}` is defined twice", c.name),
                    c.line,
                    c.col,
                ));
            }
            let vt = self.check_expr(&mut c.value, Some(&t))?;
            if !self.coerce(&vt, &t) {
                return Err(mismatch(&t, &vt, &c.value));
            }
            if !self.is_const_expr(&c.value) {
                return err(
                    "const values must be literals or arithmetic on other consts",
                    &c.value,
                );
            }
            let iv = if t.is_int() {
                self.const_eval(&c.value)
            } else {
                None
            };
            self.consts
                .insert(c.name.clone(), (t, format!("RC_{}", c.name), iv));
        }
        for s in &prog.structs {
            let mut fields = Vec::new();
            for (n, te) in &s.fields {
                if fields.iter().any(|(m, _): &(String, Type)| m == n) {
                    return Err(CompileError::new(
                        format!("field `{}` is declared twice", n),
                        s.line,
                        s.col,
                    ));
                }
                fields.push((n.clone(), self.resolve_type(te)?));
            }
            self.structs.insert(s.name.clone(), fields);
        }
        for e in &prog.enums {
            let mut vs = Vec::new();
            for (n, tes) in &e.variants {
                if vs.iter().any(|(m, _): &(String, Vec<Type>)| m == n) {
                    return Err(CompileError::new(
                        format!("variant `{}` is declared twice", n),
                        e.line,
                        e.col,
                    ));
                }
                let tys = tes
                    .iter()
                    .map(|t| self.resolve_type(t))
                    .collect::<Result<Vec<_>>>()?;
                vs.push((n.clone(), tys));
            }
            if vs.is_empty() {
                return Err(CompileError::new(
                    "enums need at least one variant",
                    e.line,
                    e.col,
                ));
            }
            self.enums.insert(e.name.clone(), vs);
        }
        for f in prog.fns.iter_mut() {
            self.self_ty = f.owner.clone();
            let cname = match &f.owner {
                Some(o) => {
                    if self.named_type(o).is_none() {
                        return Err(CompileError::new(
                            format!("cannot find type `{}` for impl", o),
                            f.line,
                            f.col,
                        ));
                    }
                    format!("r_{}__{}", o, f.name)
                }
                None => format!("r_{}", f.name),
            };
            let mut params = Vec::new();
            for p in &f.params {
                params.push(self.resolve_type(&p.ty)?);
            }
            let ret = match &f.ret {
                Some(t) => self.resolve_type(t)?,
                None => Type::Unit,
            };
            let self_ty = match (&f.owner, f.self_kind) {
                (Some(o), Some(k)) => {
                    let base = self.named_type(o).unwrap();
                    Some(match k {
                        SelfKind::Value => base,
                        SelfKind::Ref => Type::Ref(false, Box::new(base)),
                        SelfKind::RefMut => Type::Ref(true, Box::new(base)),
                    })
                }
                _ => None,
            };
            let dup = match &f.owner {
                Some(o) => self
                    .methods
                    .insert((o.clone(), f.name.clone()), cname.clone())
                    .is_some(),
                None => self.fns.insert(f.name.clone(), cname.clone()).is_some(),
            };
            if dup {
                return Err(CompileError::new(
                    format!("function `{}` is defined twice", f.name),
                    f.line,
                    f.col,
                ));
            }
            if let Some(o) = &f.owner {
                if let Some(vs) = self.enums.get(o) {
                    if vs.iter().any(|v| v.0 == f.name) {
                        return Err(CompileError::new(
                            format!(
                                "method `{}` has the same name as a variant of `{}`",
                                f.name, o
                            ),
                            f.line,
                            f.col,
                        ));
                    }
                }
            }
            f.cname = cname.clone();
            self.sigs.insert(
                cname.clone(),
                Sig {
                    cname,
                    self_kind: f.self_kind,
                    self_ty,
                    params,
                    ret,
                },
            );
        }
        match self.fns.get("main") {
            None => return Err(CompileError::new("no `main` function found", 1, 1)),
            Some(c) => {
                let s = &self.sigs[c];
                if !s.params.is_empty() {
                    return Err(CompileError::new(
                        "`main` takes no parameters; use `args_len()` and `arg(i)`",
                        1,
                        1,
                    ));
                }
                if !(s.ret == Type::Unit || s.ret == Type::I32 || s.ret == Type::I64) {
                    return Err(CompileError::new(
                        "`main` must return nothing, `i32` or `i64`",
                        1,
                        1,
                    ));
                }
            }
        }
        for f in prog.fns.iter_mut() {
            self.check_fn(f)?;
        }
        Ok(())
    }

    fn is_const_expr(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Int(..)
            | ExprKind::Float(..)
            | ExprKind::Bool(_)
            | ExprKind::Str(_)
            | ExprKind::Char(_) => true,
            ExprKind::Const(_) => true,
            ExprKind::Unary(_, a) => self.is_const_expr(a),
            ExprKind::Binary(_, a, b) => self.is_const_expr(a) && self.is_const_expr(b),
            ExprKind::Cast(a, _) => self.is_const_expr(a),
            _ => false,
        }
    }

    fn const_eval(&self, e: &Expr) -> Option<i128> {
        match &e.kind {
            ExprKind::Int(v, _) => Some(*v as i128),
            ExprKind::Char(c) => Some(*c as i128),
            ExprKind::Const(c) => self.consts.values().find(|x| &x.1 == c).and_then(|x| x.2),
            ExprKind::Unary(UnOp::Neg, a) => self.const_eval(a).map(|v| -v),
            ExprKind::Cast(a, _) => self.const_eval(a),
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.const_eval(a)?, self.const_eval(b)?);
                match op {
                    BinOp::Add => a.checked_add(b),
                    BinOp::Sub => a.checked_sub(b),
                    BinOp::Mul => a.checked_mul(b),
                    BinOp::Div if b != 0 => Some(a / b),
                    BinOp::Rem if b != 0 => Some(a % b),
                    BinOp::Shl if (0..64).contains(&b) => Some(a << b),
                    BinOp::Shr if (0..64).contains(&b) => Some(a >> b),
                    BinOp::BitAnd => Some(a & b),
                    BinOp::BitOr => Some(a | b),
                    BinOp::BitXor => Some(a ^ b),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn check_fn(&mut self, f: &mut Func) -> Result<()> {
        self.self_ty = f.owner.clone();
        self.scopes = vec![HashMap::new()];
        self.moved.clear();
        self.loop_depth = 0;
        self.loop_breaks.clear();
        let sig = self.sigs[&f.cname].clone();
        if let Some(st) = &sig.self_ty {
            let c = self.declare("self", st.clone(), f.self_mut);
            // `self` always has a fixed C name so codegen can find it
            let info = self.scopes[0].remove("self").unwrap();
            let _ = info;
            self.scopes[0].insert(
                "self".into(),
                VarInfo {
                    cname: "self_".into(),
                    ty: st.clone(),
                },
            );
            self.mutable.insert("self_".into(), f.self_mut);
            self.display.insert("self_".into(), "self".into());
            self.var_loop.insert("self_".into(), 0);
            let _ = c;
        }
        let mut seen = HashSet::new();
        for (p, t) in f.params.iter_mut().zip(sig.params.iter()) {
            if !seen.insert(p.name.clone()) {
                return Err(CompileError::new(
                    format!("parameter `{}` appears twice", p.name),
                    p.line,
                    p.col,
                ));
            }
            p.cname = self.declare(&p.name, t.clone(), p.mutable);
        }
        self.ret = sig.ret.clone();
        let bt = self.check_block(&mut f.body, Some(&sig.ret))?;
        let ok = sig.ret == Type::Unit || self.coerce(&bt, &sig.ret);
        self.zonk_block(&mut f.body)?;
        if !ok {
            let (l, c) = match &f.body.tail {
                Some(t) => (t.line, t.col),
                None => (f.line, f.col),
            };
            let msg = if bt == Type::Unit {
                format!(
                    "function `{}` must return `{}`, but its body ends without a value",
                    f.name,
                    sig.ret.name()
                )
            } else {
                format!(
                    "mismatched types: `{}` returns `{}`, found `{}`",
                    f.name,
                    sig.ret.name(),
                    bt.name()
                )
            };
            return Err(CompileError::new(msg, l, c));
        }
        Ok(())
    }

    // ------------------------------------------------------------ blocks

    fn check_block(&mut self, b: &mut Block, expected: Option<&Type>) -> Result<Type> {
        self.scopes.push(HashMap::new());
        let mut diverges = false;
        for s in b.stmts.iter_mut() {
            match s {
                Stmt::Let {
                    name,
                    mutable,
                    ty,
                    init,
                    cname,
                    rty,
                    line,
                    col,
                } => {
                    let declared = match ty {
                        Some(t) => Some(self.resolve_type(t)?),
                        None => None,
                    };
                    let t = match init {
                        Some(e) => {
                            let it = self.check_expr(e, declared.as_ref())?;
                            if it == Type::Never {
                                diverges = true;
                            }
                            match &declared {
                                Some(d) => {
                                    if !self.coerce(&it, d) {
                                        return Err(mismatch(d, &it, e));
                                    }
                                    d.clone()
                                }
                                None => {
                                    if it == Type::Never {
                                        Type::Unit
                                    } else {
                                        it
                                    }
                                }
                            }
                        }
                        None => match declared {
                            Some(d) => d,
                            None => {
                                return Err(CompileError::new(
                                    format!("type annotation needed for `{}`", name),
                                    *line,
                                    *col,
                                ))
                            }
                        },
                    };
                    *rty = t.clone();
                    *cname = self.declare(name, t, *mutable);
                }
                Stmt::Expr(e, _) => {
                    let t = self.check_expr(e, None)?;
                    if t == Type::Never {
                        diverges = true;
                    }
                }
            }
        }
        let t = match &mut b.tail {
            Some(tail) => {
                let t = self.check_expr(tail, expected)?;
                if diverges {
                    Type::Never
                } else {
                    t
                }
            }
            None => {
                if diverges {
                    Type::Never
                } else {
                    Type::Unit
                }
            }
        };
        self.scopes.pop();
        Ok(t)
    }

    // ------------------------------------------------------------ exprs

    pub fn check_expr(&mut self, e: &mut Expr, expected: Option<&Type>) -> Result<Type> {
        let t = self.check_inner(e, expected, false)?;
        let t = self.resolve(&t);
        e.ty = t.clone();
        Ok(t)
    }

    fn check_place(&mut self, e: &mut Expr) -> Result<Type> {
        let t = self.check_inner(e, None, true)?;
        let t = self.resolve(&t);
        e.ty = t.clone();
        Ok(t)
    }

    fn check_pair(
        &mut self,
        l: &mut Expr,
        r: &mut Expr,
        expected: Option<&Type>,
    ) -> Result<(Type, Type)> {
        if is_untyped_lit(l) && !is_untyped_lit(r) {
            let rt = self.check_expr(r, expected)?;
            let lt = self.check_expr(l, Some(&rt))?;
            Ok((lt, rt))
        } else {
            let lt = self.check_expr(l, expected)?;
            let rt = self.check_expr(r, Some(&lt))?;
            Ok((lt, rt))
        }
    }

    fn check_int_lit(&mut self, e: &mut Expr, expected: Option<&Type>, neg: bool) -> Result<Type> {
        let (v, suffix) = match &e.kind {
            ExprKind::Int(v, s) => (*v, s.clone()),
            _ => unreachable!(),
        };
        let t = match suffix {
            Some(s) => prim(&s).unwrap(),
            None => match expected {
                Some(t) if t.is_int() => t.clone(),
                Some(t) if t.is_float() => {
                    e.kind = ExprKind::Float(v as f64, None);
                    return Ok(t.clone());
                }
                _ => Type::I64,
            },
        };
        let val = if neg { -(v as i128) } else { v as i128 };
        let (lo, hi) = t.int_range();
        if val < lo || val > hi {
            return err(
                format!("literal `{}` does not fit in `{}`", val, t.name()),
                e,
            );
        }
        Ok(t)
    }

    fn check_args(
        &mut self,
        args: &mut [Expr],
        params: &[Type],
        at: &Expr,
        what: &str,
    ) -> Result<()> {
        if args.len() != params.len() {
            return err(
                format!(
                    "{} takes {} argument(s) but {} were given",
                    what,
                    params.len(),
                    args.len()
                ),
                at,
            );
        }
        for (a, p) in args.iter_mut().zip(params) {
            let t = self.check_expr(a, Some(p))?;
            if !self.coerce(&t, p) {
                return Err(mismatch(p, &t, a));
            }
        }
        Ok(())
    }

    fn join(&mut self, a: &Type, b: &Type, at: &Expr, what: &str) -> Result<Type> {
        if *a == Type::Never {
            return Ok(b.clone());
        }
        if *b == Type::Never || self.coerce(b, a) {
            return Ok(a.clone());
        }
        if self.coerce(a, b) {
            return Ok(b.clone());
        }
        err(
            format!(
                "{} have incompatible types: `{}` and `{}`",
                what,
                a.name(),
                b.name()
            ),
            at,
        )
    }

    fn check_inner(&mut self, e: &mut Expr, expected: Option<&Type>, place: bool) -> Result<Type> {
        let at = Expr::new(ExprKind::Placeholder, e.line, e.col);
        match &mut e.kind {
            ExprKind::Int(..) => self.check_int_lit(e, expected, false),
            ExprKind::Float(_, s) => Ok(match s.as_deref() {
                Some("f32") => Type::F32,
                Some(_) => Type::F64,
                None => match expected {
                    Some(Type::F32) => Type::F32,
                    _ => Type::F64,
                },
            }),
            ExprKind::Bool(_) => Ok(Type::Bool),
            ExprKind::Str(_) => Ok(Type::Str),
            ExprKind::Char(_) => Ok(Type::U8),
            ExprKind::UnitLit => Ok(Type::Unit),
            ExprKind::Path(segs) => {
                let segs = segs.clone();
                self.check_path(e, &segs, place)
            }
            ExprKind::Call(..) => self.check_call(e, expected),
            ExprKind::MethodCall(..) => self.check_method(e, expected),
            ExprKind::Macro(..) => self.check_macro(e, expected),
            ExprKind::Field(base, fname) => {
                let fname = fname.clone();
                self.check_place(base)?;
                let b = deref_all(base.take());
                **base = b;
                let ft = match &base.ty {
                    Type::Struct(n) => {
                        let fields = &self.structs[n];
                        match fields.iter().find(|f| f.0 == fname) {
                            Some(f) => f.1.clone(),
                            None => {
                                return err(format!("struct `{}` has no field `{}`", n, fname), &at)
                            }
                        }
                    }
                    Type::Vec(_) | Type::Array(..) | Type::Str if fname == "len" => {
                        return Err(CompileError::new("`len` is a method", at.line, at.col)
                            .with_note("write `.len()`"))
                    }
                    t => return err(format!("type `{}` has no fields", t.name()), &at),
                };
                if !place && !self.is_copy(&ft) {
                    return Err(CompileError::new(
                        format!(
                            "cannot move field `{}` of type `{}` out of a struct",
                            fname,
                            ft.name()
                        ),
                        at.line,
                        at.col,
                    )
                    .with_note("borrow it with `&` (for example `&s.field`), or call `.clone()`"));
                }
                Ok(ft)
            }
            ExprKind::Index(base, idx) => {
                if matches!(idx.kind, ExprKind::Range(..)) {
                    return err("slicing is not supported yet", &at);
                }
                self.check_place(base)?;
                let b = deref_all(base.take());
                **base = b;
                let it = self.check_expr(idx, Some(&Type::I64))?;
                if !it.is_int() {
                    return err(
                        format!("index must be an integer, found `{}`", it.name()),
                        idx,
                    );
                }
                let et = match &base.ty {
                    Type::Array(t, _) | Type::Vec(t) => (**t).clone(),
                    Type::Str => Type::U8,
                    t => {
                        return err(
                            format!("cannot index into a value of type `{}`", t.name()),
                            &at,
                        )
                    }
                };
                if !place && !self.is_copy(&et) {
                    return Err(CompileError::new(
                        format!("cannot move `{}` out of an index", et.name()),
                        at.line,
                        at.col,
                    )
                    .with_note("borrow it with `&v[i]`, or call `.clone()`"));
                }
                Ok(et)
            }
            ExprKind::Unary(op, inner) => {
                let op = *op;
                match op {
                    UnOp::Neg => {
                        let t = if matches!(inner.kind, ExprKind::Int(..)) {
                            let t = self.check_int_lit(inner, expected, true)?;
                            inner.ty = t.clone();
                            t
                        } else {
                            self.check_expr(inner, expected)?
                        };
                        if !(t.is_signed() || t.is_float()) {
                            return err(
                                format!("cannot negate a value of type `{}`", t.name()),
                                &at,
                            );
                        }
                        Ok(t)
                    }
                    UnOp::Not => {
                        let t = self.check_expr(inner, expected)?;
                        if !(t == Type::Bool || t.is_int()) {
                            return err(format!("cannot apply `!` to type `{}`", t.name()), &at);
                        }
                        Ok(t)
                    }
                }
            }
            ExprKind::Binary(op, l, r) => {
                let op = *op;
                match op {
                    BinOp::And | BinOp::Or => {
                        for side in [l, r] {
                            let t = self.check_expr(side, Some(&Type::Bool))?;
                            if t != Type::Bool && t != Type::Never {
                                return Err(mismatch(&Type::Bool, &t, side));
                            }
                        }
                        Ok(Type::Bool)
                    }
                    _ if op.is_cmp() => {
                        let (lt, rt) = self.check_pair(l, r, None)?;
                        if lt != rt {
                            return Err(mismatch(&lt, &rt, r));
                        }
                        let ok = lt.is_numeric()
                            || lt == Type::Bool
                            || (lt == Type::Str && matches!(op, BinOp::Eq | BinOp::Ne));
                        if !ok {
                            let note = match lt {
                                Type::Enum(_) => "use `match` to inspect enum values",
                                _ => "only numbers, bools and str can be compared",
                            };
                            return Err(CompileError::new(
                                format!(
                                    "cannot compare values of type `{}` with `{}`",
                                    lt.name(),
                                    op.c_op()
                                ),
                                at.line,
                                at.col,
                            )
                            .with_note(note));
                        }
                        Ok(Type::Bool)
                    }
                    BinOp::Shl | BinOp::Shr => {
                        let lt = self.check_expr(l, expected.filter(|t| t.is_int()))?;
                        let rt = self.check_expr(r, Some(&Type::U32))?;
                        if !lt.is_int() || !rt.is_int() {
                            return err("shifts need integer operands", &at);
                        }
                        Ok(lt)
                    }
                    _ => {
                        let exp = expected.filter(|t| t.is_numeric() || **t == Type::Bool);
                        let (lt, rt) = self.check_pair(l, r, exp)?;
                        if lt != rt {
                            return Err(CompileError::new(
                                format!(
                                    "mismatched types: `{}` {} `{}`",
                                    lt.name(),
                                    op.c_op(),
                                    rt.name()
                                ),
                                at.line,
                                at.col,
                            )
                            .with_note("Rattle never converts numbers implicitly; use `as`"));
                        }
                        let bitwise = matches!(op, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor);
                        let ok = if bitwise {
                            lt.is_int() || lt == Type::Bool
                        } else {
                            lt.is_numeric()
                        };
                        if !ok {
                            return err(
                                format!("cannot use `{}` on type `{}`", op.c_op(), lt.name()),
                                &at,
                            );
                        }
                        Ok(lt)
                    }
                }
            }
            ExprKind::Assign(op, l, r) => {
                let op = *op;
                let lt = match &l.kind {
                    ExprKind::Path(segs) if segs.len() == 1 && self.lookup(&segs[0]).is_some() => {
                        let v = self.lookup(&segs[0]).unwrap();
                        if op.is_some() && self.moved.contains(&v.cname) {
                            return err(format!("use of moved value `{}`", segs[0]), l);
                        }
                        l.kind = ExprKind::Var(v.cname.clone());
                        l.ty = v.ty.clone();
                        v.ty
                    }
                    _ => self.check_place(l)?,
                };
                if !is_place(l) {
                    return err("invalid left-hand side of assignment", l);
                }
                self.check_mutable(l)?;
                let rt = match op {
                    Some(BinOp::Shl) | Some(BinOp::Shr) => self.check_expr(r, Some(&Type::U32))?,
                    _ => self.check_expr(r, Some(&lt))?,
                };
                match op {
                    None => {
                        if !self.coerce(&rt, &lt) {
                            return Err(mismatch(&lt, &rt, r));
                        }
                        if let ExprKind::Var(c) = &l.kind {
                            self.moved.remove(c);
                        }
                    }
                    Some(BinOp::Shl) | Some(BinOp::Shr) => {
                        if !lt.is_int() || !rt.is_int() {
                            return err("shifts need integer operands", &at);
                        }
                    }
                    Some(o) => {
                        if lt != rt {
                            return Err(mismatch(&lt, &rt, r));
                        }
                        let bitwise = matches!(o, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor);
                        let ok = if bitwise {
                            lt.is_int() || lt == Type::Bool
                        } else {
                            lt.is_numeric()
                        };
                        if !ok {
                            return err(
                                format!("cannot use `{}=` on type `{}`", o.c_op(), lt.name()),
                                &at,
                            );
                        }
                    }
                }
                Ok(Type::Unit)
            }
            ExprKind::Cast(inner, te) => {
                let t = self.resolve_type(te)?;
                let src = if is_untyped_lit(inner) && t.is_numeric() {
                    self.check_expr(inner, Some(&t))?
                } else {
                    self.check_expr(inner, None)?
                };
                let ok = (src.is_numeric() && t.is_numeric())
                    || (src == Type::Bool && t.is_int())
                    || src == t;
                if !ok {
                    return err(
                        format!("cannot cast `{}` as `{}`", src.name(), t.name()),
                        &at,
                    );
                }
                Ok(t)
            }
            ExprKind::AddrOf(m, inner) => {
                let m = *m;
                let exp_inner = match expected {
                    Some(Type::Ref(_, t)) => Some((**t).clone()),
                    _ => None,
                };
                let it = if exp_inner.is_some() && is_untyped_lit(inner) {
                    self.check_expr(inner, exp_inner.as_ref())?
                } else {
                    self.check_place(inner)?
                };
                if m && is_place(inner) {
                    self.check_mutable(inner)?;
                }
                Ok(Type::Ref(m, Box::new(it)))
            }
            ExprKind::Deref(inner) => {
                let t = self.check_place(inner)?;
                match t {
                    Type::Ref(_, t) => {
                        if !place && !self.is_copy(&t) {
                            return Err(CompileError::new(
                                format!("cannot move `{}` out of a reference", t.name()),
                                at.line,
                                at.col,
                            )
                            .with_note("keep using the reference, or call `.clone()`"));
                        }
                        Ok(*t)
                    }
                    t => err(
                        format!("cannot dereference a value of type `{}`", t.name()),
                        &at,
                    ),
                }
            }
            ExprKind::StructLit(name, fields) => {
                let n = match self.self_type_name(name) {
                    Some(n) => n,
                    None => return err("`Self` is only valid inside an impl block", &at),
                };
                let defs = match self.structs.get(&n) {
                    Some(d) => d.clone(),
                    None => {
                        if self.enums.contains_key(&n) || name.contains("::") {
                            return err(
                                "struct-like enum variants are not supported; use `E::V(a, b)`",
                                &at,
                            );
                        }
                        return err(format!("cannot find struct `{}`", name), &at);
                    }
                };
                let mut given = std::mem::take(fields);
                for (f, _) in &given {
                    if !defs.iter().any(|d| &d.0 == f) {
                        return err(format!("struct `{}` has no field `{}`", n, f), &at);
                    }
                }
                let mut ordered = Vec::new();
                for (dn, dt) in &defs {
                    let pos = given.iter().position(|g| &g.0 == dn);
                    let mut v = match pos {
                        Some(p) => given.remove(p).1,
                        None => return err(format!("missing field `{}` in `{}`", dn, n), &at),
                    };
                    if given.iter().any(|g| &g.0 == dn) {
                        return err(format!("field `{}` is given twice", dn), &at);
                    }
                    let vt = self.check_expr(&mut v, Some(dt))?;
                    if !self.coerce(&vt, dt) {
                        return Err(mismatch(dt, &vt, &v));
                    }
                    ordered.push((dn.clone(), v));
                }
                *fields = ordered;
                *name = n.clone();
                Ok(Type::Struct(n))
            }
            ExprKind::ArrayLit(items) => {
                let exp_elem = match expected {
                    Some(Type::Array(t, _)) => Some((**t).clone()),
                    _ => None,
                };
                let mut et = exp_elem;
                for it in items.iter_mut() {
                    let t = self.check_expr(it, et.as_ref())?;
                    match &et {
                        Some(x) if !self.coerce(&t, x) => return Err(mismatch(x, &t, it)),
                        Some(_) => {}
                        None => et = Some(t),
                    }
                }
                Ok(Type::Array(Box::new(et.unwrap()), items.len() as u64))
            }
            ExprKind::ArrayRepeat(v, len) => {
                let n = self.len_value(len, at.line, at.col)?;
                let exp_elem = match expected {
                    Some(Type::Array(t, _)) => Some((**t).clone()),
                    _ => None,
                };
                let t = self.check_expr(v, exp_elem.as_ref())?;
                if !self.is_copy(&t) {
                    return err("`[x; N]` needs a Copy element; use a Vec for this", &at);
                }
                Ok(Type::Array(Box::new(t), n))
            }
            ExprKind::Block(b) => self.check_block(b, expected),
            ExprKind::If(c, then, els) => {
                let ct = self.check_expr(c, Some(&Type::Bool))?;
                if ct != Type::Bool && ct != Type::Never {
                    return Err(mismatch(&Type::Bool, &ct, c));
                }
                let before = self.moved.clone();
                let tt = self.check_block(then, expected)?;
                match els {
                    None => Ok(Type::Unit),
                    Some(el) => {
                        let after_then = std::mem::replace(&mut self.moved, before);
                        let exp2 = if tt != Type::Never {
                            Some(tt.clone())
                        } else {
                            expected.cloned()
                        };
                        let et = self.check_expr(el, exp2.as_ref().or(expected))?;
                        self.moved.extend(after_then);
                        self.join(&tt, &et, el, "`if` and `else`")
                    }
                }
            }
            ExprKind::While(c, body) => {
                self.loop_depth += 1;
                self.loop_breaks.push(false);
                let ct = self.check_expr(c, Some(&Type::Bool))?;
                if ct != Type::Bool {
                    return Err(mismatch(&Type::Bool, &ct, c));
                }
                self.check_block(body, None)?;
                self.loop_breaks.pop();
                self.loop_depth -= 1;
                Ok(Type::Unit)
            }
            ExprKind::Loop(body) => {
                self.loop_depth += 1;
                self.loop_breaks.push(false);
                self.check_block(body, None)?;
                let broke = self.loop_breaks.pop().unwrap();
                self.loop_depth -= 1;
                Ok(if broke { Type::Unit } else { Type::Never })
            }
            ExprKind::For(name, cname, iter, body) => {
                // `(a..b).rev()`
                if let ExprKind::MethodCall(recv, m, args) = &mut iter.kind {
                    if m == "rev" && args.is_empty() && matches!(recv.kind, ExprKind::Range(..)) {
                        let mut r = recv.take();
                        if let ExprKind::Range(_, _, _, rev) = &mut r.kind {
                            *rev = true;
                        }
                        **iter = r;
                    }
                }
                let elem = if let ExprKind::Range(lo, hi, _, _) = &mut iter.kind {
                    let (lt, ht) = self.check_pair(lo, hi, None)?;
                    if lt != ht {
                        return Err(mismatch(&lt, &ht, hi));
                    }
                    if !lt.is_int() {
                        return err("range bounds must be integers", &at);
                    }
                    lt
                } else {
                    if let ExprKind::MethodCall(_, m, _) = &iter.kind {
                        if m == "rev" || m == "step_by" || m == "enumerate" {
                            return err(
                                format!(
                                    "`.{}()` is only supported on ranges like `(0..n).rev()`",
                                    m
                                ),
                                iter,
                            );
                        }
                    }
                    let t = self.check_place(iter)?;
                    let mut base = &t;
                    while let Type::Ref(_, i) = base {
                        base = i;
                    }
                    let elem = match base {
                        Type::Vec(t) | Type::Array(t, _) => (**t).clone(),
                        Type::Str => Type::U8,
                        _ => {
                            return err(
                                format!(
                                    "cannot iterate over `{}`; use a range, Vec, array or str",
                                    t.name()
                                ),
                                iter,
                            )
                        }
                    };
                    if !self.is_copy(&elem) {
                        return err(
                            format!("iterating over `{}` by value is not supported yet; loop over indices", t.name()),
                            iter,
                        );
                    }
                    elem
                };
                iter.ty = if matches!(iter.kind, ExprKind::Range(..)) {
                    elem.clone()
                } else {
                    iter.ty.clone()
                };
                self.scopes.push(HashMap::new());
                *cname = self.declare(name, elem, false);
                self.loop_depth += 1;
                self.loop_breaks.push(false);
                self.check_block(body, None)?;
                self.loop_breaks.pop();
                self.loop_depth -= 1;
                self.scopes.pop();
                Ok(Type::Unit)
            }
            ExprKind::Range(..) => err(
                "ranges can only be used in `for` loops (and `match` patterns)",
                &at,
            ),
            ExprKind::Match(scrut, arms) => {
                self.check_place(scrut)?;
                let s = deref_all(scrut.take());
                **scrut = s;
                let st = scrut.ty.clone();
                if !(st.is_int() || st == Type::Bool || matches!(st, Type::Enum(_))) {
                    return err(
                        format!(
                            "cannot match on type `{}`; match works on integers, bools and enums",
                            st.name()
                        ),
                        &at,
                    );
                }
                if arms.is_empty() {
                    return err("`match` needs at least one arm", &at);
                }
                let before = self.moved.clone();
                let mut all_moved = before.clone();
                let mut result: Option<Type> = expected.cloned();
                let mut first: Option<Type> = None;
                for arm in arms.iter_mut() {
                    self.moved = before.clone();
                    self.scopes.push(HashMap::new());
                    self.check_pattern(&mut arm.pat, &st, true)?;
                    if let Some(g) = &mut arm.guard {
                        let gt = self.check_expr(g, Some(&Type::Bool))?;
                        if gt != Type::Bool {
                            return Err(mismatch(&Type::Bool, &gt, g));
                        }
                    }
                    let at2 = self.check_expr(&mut arm.body, result.as_ref())?;
                    self.scopes.pop();
                    all_moved.extend(self.moved.drain());
                    first = Some(match first {
                        None => at2.clone(),
                        Some(f) => self.join(&f, &at2, &arm.body, "`match` arms")?,
                    });
                    if result.is_none() && at2 != Type::Never {
                        result = Some(at2);
                    }
                }
                self.moved = all_moved;
                self.check_exhaustive(&st, arms, &at)?;
                Ok(first.unwrap())
            }
            ExprKind::Break | ExprKind::Continue => {
                match self.loop_breaks.last_mut() {
                    None => return err("`break`/`continue` outside of a loop", &at),
                    Some(b) => {
                        if matches!(e.kind, ExprKind::Break) {
                            *b = true;
                        }
                    }
                }
                Ok(Type::Never)
            }
            ExprKind::Return(v) => {
                let rt = self.ret.clone();
                match v {
                    Some(v) => {
                        let t = self.check_expr(v, Some(&rt))?;
                        if !self.coerce(&t, &rt) && !(rt == Type::Unit && t == Type::Unit) {
                            return Err(mismatch(&rt, &t, v));
                        }
                    }
                    None => {
                        if rt != Type::Unit {
                            return err(
                                format!("`return` needs a value of type `{}`", rt.name()),
                                &at,
                            );
                        }
                    }
                }
                Ok(Type::Never)
            }
            ExprKind::Var(_)
            | ExprKind::Const(_)
            | ExprKind::FnCall(..)
            | ExprKind::Variant(..)
            | ExprKind::Builtin(..)
            | ExprKind::Placeholder => Ok(e.ty.clone()),
        }
    }

    fn check_path(&mut self, e: &mut Expr, segs: &[String], place: bool) -> Result<Type> {
        if segs.len() == 1 {
            let n = &segs[0];
            if let Some(v) = self.lookup(n) {
                if self.moved.contains(&v.cname) {
                    return Err(CompileError::new(format!("use of moved value `{}`", n), e.line, e.col)
                        .with_note("it was moved earlier (Vec values move on assignment and when passed by value); borrow it with `&` instead, or `.clone()` it"));
                }
                e.kind = ExprKind::Var(v.cname.clone());
                e.ty = v.ty.clone();
                if !place {
                    self.move_var(e)?;
                }
                return Ok(v.ty);
            }
            if let Some((t, c, _)) = self.consts.get(n) {
                let t = t.clone();
                e.kind = ExprKind::Const(c.clone());
                return Ok(t);
            }
            if self.fns.contains_key(n) {
                return err(
                    format!("functions are not values yet; call it like `{}(...)`", n),
                    e,
                );
            }
            return err(format!("cannot find value `{}` in this scope", n), e);
        }
        if segs.len() == 2 {
            let tn = match self.self_type_name(&segs[0]) {
                Some(t) => t,
                None => return err("`Self` is only valid inside an impl block", e),
            };
            if let Some(vs) = self.enums.get(&tn) {
                if let Some(i) = vs.iter().position(|v| v.0 == segs[1]) {
                    if !vs[i].1.is_empty() {
                        return err(
                            format!("variant `{}::{}` holds {} value(s); construct it like `{}::{}(...)`", tn, segs[1], vs[i].1.len(), tn, segs[1]),
                            e,
                        );
                    }
                    e.kind = ExprKind::Variant(tn.clone(), i, vec![]);
                    return Ok(Type::Enum(tn));
                }
                return err(format!("enum `{}` has no variant `{}`", tn, segs[1]), e);
            }
        }
        err(format!("cannot find `{}`", segs.join("::")), e)
    }

    fn check_call(&mut self, e: &mut Expr, expected: Option<&Type>) -> Result<Type> {
        let at = Expr::new(ExprKind::Placeholder, e.line, e.col);
        let (callee, mut args) = match e.kind.clone() {
            ExprKind::Call(c, a) => (c, a),
            _ => unreachable!(),
        };
        let segs = match &callee.kind {
            ExprKind::Path(s) => s.clone(),
            _ => return err("only named functions can be called", &at),
        };
        let builtin = |k: Builtin, args: Vec<Expr>| ExprKind::Builtin(k, args);
        if segs.len() == 1 {
            let name = segs[0].as_str();
            if self.lookup(name).is_none() {
                match name {
                    "now_ns" | "args_len" => {
                        self.check_args(&mut args, &[], &at, name)?;
                        let k = if name == "now_ns" {
                            Builtin::NowNs
                        } else {
                            Builtin::ArgsLen
                        };
                        e.kind = builtin(k, args);
                        return Ok(Type::I64);
                    }
                    "arg" => {
                        self.check_args(&mut args, &[Type::I64], &at, name)?;
                        e.kind = builtin(Builtin::Arg, args);
                        return Ok(Type::Str);
                    }
                    "exit" => {
                        self.check_args(&mut args, &[Type::I32], &at, name)?;
                        e.kind = builtin(Builtin::Exit, args);
                        return Ok(Type::Never);
                    }
                    "drop" => {
                        if args.len() != 1 {
                            return err("drop takes 1 argument", &at);
                        }
                        self.check_expr(&mut args[0], None)?;
                        e.kind = builtin(Builtin::Drop, args);
                        return Ok(Type::Unit);
                    }
                    "black_box" => {
                        if args.len() != 1 {
                            return err("black_box takes 1 argument", &at);
                        }
                        let t = self.check_expr(&mut args[0], expected)?;
                        if !self.is_copy(&t) {
                            return err("black_box needs a Copy value", &at);
                        }
                        e.kind = builtin(Builtin::BlackBox, args);
                        return Ok(t);
                    }
                    "println" | "print" | "panic" | "assert" | "assert_eq" | "eprintln" => {
                        return Err(CompileError::new(
                            format!("`{}` is a macro", name),
                            at.line,
                            at.col,
                        )
                        .with_note(format!("write `{}!(...)`", name)));
                    }
                    _ => {}
                }
            }
            let cname = match self.fns.get(name) {
                Some(c) => c.clone(),
                None => {
                    if self.structs.contains_key(name) {
                        return err(
                            format!(
                                "`{}` is a struct; build it with `{} {{ field: value }}`",
                                name, name
                            ),
                            &at,
                        );
                    }
                    return err(format!("cannot find function `{}`", name), &at);
                }
            };
            let sig = self.sigs[&cname].clone();
            self.check_args(&mut args, &sig.params, &at, &format!("`{}`", name))?;
            e.kind = ExprKind::FnCall(cname, args);
            return Ok(sig.ret);
        }
        if segs.len() == 2 {
            let (tn, fname) = (segs[0].clone(), segs[1].clone());
            if tn == "Vec" || tn.starts_with("Vec<") {
                let vt = if tn == "Vec" {
                    match expected {
                        Some(t @ Type::Vec(_)) => t.clone(),
                        _ => Type::Vec(Box::new(self.new_infer())),
                    }
                } else {
                    let te = crate::parser::parse_type_text(&tn, at.line, at.col)?;
                    self.resolve_type(&te)?
                };
                match fname.as_str() {
                    "new" => {
                        self.check_args(&mut args, &[], &at, "Vec::new")?;
                        e.kind = builtin(Builtin::VecNew, args);
                    }
                    "with_capacity" => {
                        self.check_args(&mut args, &[Type::I64], &at, "Vec::with_capacity")?;
                        e.kind = builtin(Builtin::VecWithCap, args);
                    }
                    _ => {
                        return err(
                            format!(
                                "no function `Vec::{}`; try `Vec::new` or `Vec::with_capacity`",
                                fname
                            ),
                            &at,
                        )
                    }
                }
                return Ok(vt);
            }
            let tn = match self.self_type_name(&tn) {
                Some(t) => t,
                None => return err("`Self` is only valid inside an impl block", &at),
            };
            if let Some(vs) = self.enums.get(&tn).cloned() {
                if let Some(i) = vs.iter().position(|v| v.0 == fname) {
                    if vs[i].1.is_empty() {
                        return err(
                            format!(
                                "variant `{}::{}` holds no values; write it without `()`",
                                tn, fname
                            ),
                            &at,
                        );
                    }
                    self.check_args(&mut args, &vs[i].1, &at, &format!("`{}::{}`", tn, fname))?;
                    e.kind = ExprKind::Variant(tn.clone(), i, args);
                    return Ok(Type::Enum(tn));
                }
            }
            if self.named_type(&tn).is_none() {
                return err(format!("cannot find type `{}`", tn), &at);
            }
            let cname = match self.methods.get(&(tn.clone(), fname.clone())) {
                Some(c) => c.clone(),
                None => return err(format!("no function `{}` in `impl {}`", fname, tn), &at),
            };
            let sig = self.sigs[&cname].clone();
            let mut params = sig.params.clone();
            if let Some(st) = &sig.self_ty {
                params.insert(0, st.clone());
            }
            self.check_args(&mut args, &params, &at, &format!("`{}::{}`", tn, fname))?;
            e.kind = ExprKind::FnCall(cname, args);
            return Ok(sig.ret);
        }
        err(format!("cannot find function `{}`", segs.join("::")), &at)
    }

    fn check_method(&mut self, e: &mut Expr, _expected: Option<&Type>) -> Result<Type> {
        let at = Expr::new(ExprKind::Placeholder, e.line, e.col);
        let (mut recv, name, mut args) = match std::mem::replace(&mut e.kind, ExprKind::Placeholder)
        {
            ExprKind::MethodCall(r, n, a) => (*r, n, a),
            _ => unreachable!(),
        };
        let rt = self.check_place(&mut recv)?;
        let mut base = rt.clone();
        while let Type::Ref(_, i) = base {
            base = *i;
        }
        let nargs = |args: &Vec<Expr>, n: usize| -> Result<()> {
            if args.len() != n {
                return err(
                    format!(
                        "`{}` takes {} argument(s) but {} were given",
                        name,
                        n,
                        args.len()
                    ),
                    &at,
                );
            }
            Ok(())
        };
        let value = |r: Expr| deref_all(r);
        let (kind, ty) = match &base {
            Type::Vec(elem) => {
                let elem = self.resolve(elem);
                match name.as_str() {
                    "push" => {
                        nargs(&args, 1)?;
                        let p = self.as_ptr(recv, true)?;
                        let hint = if Self::has_infer(&elem) {
                            None
                        } else {
                            Some(elem.clone())
                        };
                        let t = self.check_expr(&mut args[0], hint.as_ref())?;
                        if !self.coerce(&t, &elem) {
                            return Err(mismatch(&elem, &t, &args[0]));
                        }
                        let x = args.pop().unwrap();
                        (ExprKind::Builtin(Builtin::VecPush, vec![p, x]), Type::Unit)
                    }
                    "pop" => {
                        nargs(&args, 0)?;
                        (
                            ExprKind::Builtin(Builtin::VecPop, vec![self.as_ptr(recv, true)?]),
                            elem,
                        )
                    }
                    "len" => {
                        nargs(&args, 0)?;
                        (
                            ExprKind::Builtin(Builtin::VecLen, vec![self.as_ptr(recv, false)?]),
                            Type::I64,
                        )
                    }
                    "is_empty" => {
                        nargs(&args, 0)?;
                        let len = wrap(
                            ExprKind::Builtin(Builtin::VecLen, vec![self.as_ptr(recv, false)?]),
                            Type::I64,
                            &at,
                        );
                        let zero = wrap(ExprKind::Int(0, None), Type::I64, &at);
                        (
                            ExprKind::Binary(BinOp::Eq, Box::new(len), Box::new(zero)),
                            Type::Bool,
                        )
                    }
                    "clear" => {
                        nargs(&args, 0)?;
                        (
                            ExprKind::Builtin(Builtin::VecClear, vec![self.as_ptr(recv, true)?]),
                            Type::Unit,
                        )
                    }
                    "truncate" => {
                        nargs(&args, 1)?;
                        let p = self.as_ptr(recv, true)?;
                        self.check_args(&mut args, &[Type::I64], &at, "truncate")?;
                        (
                            ExprKind::Builtin(Builtin::VecTruncate, vec![p, args.pop().unwrap()]),
                            Type::Unit,
                        )
                    }
                    "last" => {
                        nargs(&args, 0)?;
                        if !self.is_copy(&elem) {
                            return err("`last()` needs a Copy element type", &at);
                        }
                        (
                            ExprKind::Builtin(Builtin::VecLast, vec![self.as_ptr(recv, false)?]),
                            elem,
                        )
                    }
                    "swap" => {
                        let p = self.as_ptr(recv, true)?;
                        self.check_args(&mut args, &[Type::I64, Type::I64], &at, "swap")?;
                        let mut v = vec![p];
                        v.extend(args.drain(..));
                        (ExprKind::Builtin(Builtin::VecSwap, v), Type::Unit)
                    }
                    "clone" => {
                        nargs(&args, 0)?;
                        let ok = self.is_copy(&elem)
                            || matches!(&elem, Type::Vec(inner) if self.is_copy(inner));
                        if !ok {
                            return err(
                                format!(
                                    "cannot clone `{}` yet: elements must be Copy (or Vec of Copy)",
                                    base.name()
                                ),
                                &at,
                            );
                        }
                        (
                            ExprKind::Builtin(Builtin::VecClone, vec![self.as_ptr(recv, false)?]),
                            base.clone(),
                        )
                    }
                    "iter" => {
                        nargs(&args, 0)?;
                        let p = self.as_ptr(recv, false)?;
                        let t = p.ty.clone();
                        (p.kind, t)
                    }
                    _ => return err(format!("no method `{}` on `{}`", name, base.name()), &at),
                }
            }
            Type::Array(_, n) => match name.as_str() {
                "len" => {
                    nargs(&args, 0)?;
                    (ExprKind::Builtin(Builtin::ArrLen(*n), vec![]), Type::I64)
                }
                "iter" => {
                    nargs(&args, 0)?;
                    let p = self.as_ptr(recv, false)?;
                    let t = p.ty.clone();
                    (p.kind, t)
                }
                _ => return err(format!("no method `{}` on `{}`", name, base.name()), &at),
            },
            Type::Str => {
                nargs(&args, 0)?;
                let k = match name.as_str() {
                    "len" => (Builtin::StrLen, Type::I64),
                    "parse_i64" => (Builtin::StrParseI64, Type::I64),
                    "parse_f64" => (Builtin::StrParseF64, Type::F64),
                    _ => {
                        return err(
                            format!(
                                "no method `{}` on `str` (try len, parse_i64, parse_f64)",
                                name
                            ),
                            &at,
                        )
                    }
                };
                (ExprKind::Builtin(k.0, vec![value(recv)]), k.1)
            }
            t if t.is_float() => {
                const UNARY: &[&str] = &[
                    "sqrt", "cbrt", "sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh",
                    "tanh", "abs", "floor", "ceil", "round", "trunc", "exp", "exp2", "ln", "log2",
                    "log10",
                ];
                const BIN: &[&str] = &["powf", "min", "max", "atan2", "hypot"];
                let t = t.clone();
                if let Some(f) = UNARY.iter().find(|x| **x == name) {
                    nargs(&args, 0)?;
                    (ExprKind::Builtin(Builtin::FloatFn(f), vec![value(recv)]), t)
                } else if let Some(f) = BIN.iter().find(|x| **x == name) {
                    self.check_args(&mut args, &[t.clone()], &at, &name)?;
                    (
                        ExprKind::Builtin(
                            Builtin::FloatBin(f),
                            vec![value(recv), args.pop().unwrap()],
                        ),
                        t,
                    )
                } else if name == "powi" {
                    self.check_args(&mut args, &[Type::I32], &at, &name)?;
                    (
                        ExprKind::Builtin(
                            Builtin::FloatPowi,
                            vec![value(recv), args.pop().unwrap()],
                        ),
                        t,
                    )
                } else {
                    return err(format!("no method `{}` on `{}`", name, t.name()), &at);
                }
            }
            t if t.is_int() => {
                let t = t.clone();
                match name.as_str() {
                    "abs" => {
                        nargs(&args, 0)?;
                        if !t.is_signed() {
                            return err("`abs` is only for signed integers", &at);
                        }
                        (ExprKind::Builtin(Builtin::IntAbs, vec![value(recv)]), t)
                    }
                    "min" | "max" => {
                        self.check_args(&mut args, &[t.clone()], &at, &name)?;
                        let k = if name == "min" {
                            Builtin::IntMin
                        } else {
                            Builtin::IntMax
                        };
                        (
                            ExprKind::Builtin(k, vec![value(recv), args.pop().unwrap()]),
                            t,
                        )
                    }
                    "pow" => {
                        self.check_args(&mut args, &[Type::U32], &at, &name)?;
                        (
                            ExprKind::Builtin(
                                Builtin::IntPow,
                                vec![value(recv), args.pop().unwrap()],
                            ),
                            t,
                        )
                    }
                    _ => return err(format!("no method `{}` on `{}`", name, t.name()), &at),
                }
            }
            Type::Struct(tn) | Type::Enum(tn) => {
                let tn = tn.clone();
                let cname = match self.methods.get(&(tn.clone(), name.clone())) {
                    Some(c) => c.clone(),
                    None => return err(format!("no method `{}` on type `{}`", name, tn), &at),
                };
                let sig = self.sigs[&cname].clone();
                let kind = match sig.self_kind {
                    Some(k) => k,
                    None => {
                        return err(
                            format!(
                                "`{}::{}` has no `self`; call it as `{}::{}(...)`",
                                tn, name, tn, name
                            ),
                            &at,
                        )
                    }
                };
                let r = match kind {
                    SelfKind::Value => {
                        let from_ref = matches!(rt, Type::Ref(..));
                        let v = value(recv);
                        if !self.is_copy(&v.ty) {
                            if from_ref {
                                return err(format!("`{}` takes `self` by value, which would move out of a reference", name), &at);
                            }
                            if !matches!(v.kind, ExprKind::Var(_)) && is_place(&v) {
                                return err(format!("`{}` takes `self` by value, which would move out of a field or index", name), &at);
                            }
                            self.move_var(&v)?;
                        }
                        v
                    }
                    SelfKind::Ref => self.as_ptr(recv, false)?,
                    SelfKind::RefMut => self.as_ptr(recv, true)?,
                };
                self.check_args(&mut args, &sig.params, &at, &format!("`{}`", name))?;
                let mut all = vec![r];
                all.extend(args);
                (ExprKind::FnCall(cname, all), sig.ret.clone())
            }
            t => return err(format!("no method `{}` on type `{}`", name, t.name()), &at),
        };
        e.kind = kind;
        Ok(ty)
    }

    fn check_fmt_args(&mut self, pieces: &[FmtPiece], args: &mut [Expr], at: &Expr) -> Result<()> {
        let n = fmt_arg_count(pieces);
        if n != args.len() {
            return err(
                format!(
                    "format string has {} placeholder(s) but {} argument(s) were given",
                    n,
                    args.len()
                ),
                at,
            );
        }
        for a in args.iter_mut() {
            let t = self.check_place(a)?;
            let v = deref_all(a.take());
            *a = v;
            if !Self::printable(&a.ty) {
                return err(
                    format!(
                        "cannot print a value of type `{}` (print numbers, bools and str)",
                        t.name()
                    ),
                    a,
                );
            }
        }
        for p in pieces {
            if let FmtPiece::Arg(i, Some(_)) = p {
                if !args[*i].ty.is_float() {
                    return err("precision `{:.N}` is only for floats", &args[*i]);
                }
            }
        }
        Ok(())
    }

    fn check_macro(&mut self, e: &mut Expr, expected: Option<&Type>) -> Result<Type> {
        let at = Expr::new(ExprKind::Placeholder, e.line, e.col);
        let (name, mut args) = match std::mem::replace(&mut e.kind, ExprKind::Placeholder) {
            ExprKind::Macro(n, a) => (n, a),
            _ => unreachable!(),
        };
        let take_fmt = |args: &mut Vec<Expr>, at: &Expr| -> Result<Vec<FmtPiece>> {
            if args.is_empty() {
                return Ok(vec![]);
            }
            match &args[0].kind {
                ExprKind::Str(s) => {
                    let p = parse_fmt(s, &args[0])?;
                    args.remove(0);
                    Ok(p)
                }
                _ => err(
                    "the first argument must be a string literal format string",
                    at,
                ),
            }
        };
        let (kind, ty) = match name.as_str() {
            "println" | "print" | "eprintln" | "eprint" => {
                let pieces = take_fmt(&mut args, &at)?;
                self.check_fmt_args(&pieces, &mut args, &at)?;
                let newline = name.ends_with("ln");
                let stderr = name.starts_with('e');
                (
                    ExprKind::Builtin(
                        Builtin::Print {
                            pieces,
                            newline,
                            stderr,
                        },
                        args,
                    ),
                    Type::Unit,
                )
            }
            "panic" | "unreachable" | "todo" => {
                let mut pieces = take_fmt(&mut args, &at)?;
                if pieces.is_empty() {
                    let msg: &[u8] = match name.as_str() {
                        "panic" => b"explicit panic",
                        "unreachable" => b"entered unreachable code",
                        _ => b"not yet implemented",
                    };
                    pieces.push(FmtPiece::Lit(msg.to_vec()));
                }
                self.check_fmt_args(&pieces, &mut args, &at)?;
                (
                    ExprKind::Builtin(Builtin::Panic { pieces }, args),
                    Type::Never,
                )
            }
            "assert" => {
                if args.is_empty() {
                    return err("assert! needs a condition", &at);
                }
                let mut cond = args.remove(0);
                let t = self.check_expr(&mut cond, Some(&Type::Bool))?;
                if t != Type::Bool {
                    return Err(mismatch(&Type::Bool, &t, &cond));
                }
                let pieces = if args.is_empty() {
                    None
                } else {
                    let p = take_fmt(&mut args, &at)?;
                    self.check_fmt_args(&p, &mut args, &at)?;
                    Some(p)
                };
                let mut all = vec![cond];
                all.extend(args);
                (
                    ExprKind::Builtin(Builtin::Assert { pieces }, all),
                    Type::Unit,
                )
            }
            "assert_eq" => {
                if args.len() != 2 {
                    return err("assert_eq! takes two arguments", &at);
                }
                let (a, b) = args.split_at_mut(1);
                let (lt, rt) = self.check_pair(&mut a[0], &mut b[0], None)?;
                if lt != rt {
                    return Err(mismatch(&lt, &rt, &b[0]));
                }
                if !Self::printable(&lt) {
                    return err(
                        format!(
                            "assert_eq! works on numbers, bools and str, not `{}`",
                            lt.name()
                        ),
                        &at,
                    );
                }
                (ExprKind::Builtin(Builtin::AssertEq, args), Type::Unit)
            }
            "vec" => {
                let exp_elem = match expected {
                    Some(Type::Vec(t)) => Some((**t).clone()),
                    _ => None,
                };
                if args.is_empty() {
                    match exp_elem {
                        Some(t) => (
                            ExprKind::Builtin(Builtin::VecNew, vec![]),
                            Type::Vec(Box::new(t)),
                        ),
                        None => (
                            ExprKind::Builtin(Builtin::VecNew, vec![]),
                            Type::Vec(Box::new(self.new_infer())),
                        ),
                    }
                } else {
                    let mut et = exp_elem;
                    for it in args.iter_mut() {
                        let t = self.check_expr(it, et.as_ref())?;
                        match &et {
                            Some(x) if !self.coerce(&t, x) => return Err(mismatch(x, &t, it)),
                            Some(_) => {}
                            None => et = Some(t),
                        }
                    }
                    (
                        ExprKind::Builtin(Builtin::VecLit, args),
                        Type::Vec(Box::new(et.unwrap())),
                    )
                }
            }
            "vec_repeat" => {
                let exp_elem = match expected {
                    Some(Type::Vec(t)) => Some((**t).clone()),
                    _ => None,
                };
                let t = self.check_expr(&mut args[0], exp_elem.as_ref())?;
                let ok = self.is_copy(&t) || matches!(&t, Type::Vec(inner) if self.is_copy(inner));
                if !ok {
                    return err("`vec![x; n]` needs a Copy element (or a Vec of Copy)", &at);
                }
                let nt = self.check_expr(&mut args[1], Some(&Type::I64))?;
                if !nt.is_int() {
                    return Err(mismatch(&Type::I64, &nt, &args[1]));
                }
                (
                    ExprKind::Builtin(Builtin::VecRepeat, args),
                    Type::Vec(Box::new(t)),
                )
            }
            _ => return err(format!("unknown macro `{}!`", name), &at),
        };
        e.kind = kind;
        Ok(ty)
    }

    fn check_pattern(&mut self, p: &mut Pattern, t: &Type, allow_bind: bool) -> Result<()> {
        p.ty = t.clone();
        let perr = |m: String, p: &Pattern| Err(CompileError::new(m, p.line, p.col));
        // A bare name that matches a unit variant of the scrutinee's enum is that variant.
        if let PatKind::Bind(n, _) = &p.kind {
            if let Type::Enum(en) = t {
                if self.enums[en].iter().any(|v| &v.0 == n) {
                    p.kind = PatKind::Variant(vec![n.clone()], vec![], 0);
                }
            }
        }
        let snapshot = p.clone();
        match &mut p.kind {
            PatKind::Wild => Ok(()),
            PatKind::Rest => perr(
                "`..` is only allowed inside a variant pattern like `E::V(..)`".into(),
                &snapshot,
            ),
            PatKind::Bind(n, cname) => {
                if !allow_bind {
                    return perr(
                        "bindings are not allowed inside `|` patterns".into(),
                        &snapshot,
                    );
                }
                if !self.is_copy(t) {
                    return perr(
                        format!(
                            "cannot bind a non-Copy value of type `{}` in a pattern yet",
                            t.name()
                        ),
                        &snapshot,
                    );
                }
                *cname = self.declare(n, t.clone(), false);
                Ok(())
            }
            PatKind::Int(v) => {
                if !t.is_int() {
                    return perr(
                        format!("integer pattern used on a value of type `{}`", t.name()),
                        &snapshot,
                    );
                }
                let (lo, hi) = t.int_range();
                if *v < lo || *v > hi {
                    return perr(
                        format!("pattern `{}` does not fit in `{}`", v, t.name()),
                        &snapshot,
                    );
                }
                Ok(())
            }
            PatKind::Bool(_) => {
                if *t != Type::Bool {
                    return perr(
                        format!("bool pattern used on a value of type `{}`", t.name()),
                        &snapshot,
                    );
                }
                Ok(())
            }
            PatKind::Range(lo, hi, incl) => {
                if !t.is_int() {
                    return perr(
                        format!("range pattern used on a value of type `{}`", t.name()),
                        &snapshot,
                    );
                }
                if *lo > *hi || (!*incl && lo == hi) {
                    return perr("empty range pattern".into(), &snapshot);
                }
                Ok(())
            }
            PatKind::Variant(path, subs, idx) => {
                let en = match t {
                    Type::Enum(en) => en.clone(),
                    _ => {
                        return perr(
                            format!("enum pattern used on a value of type `{}`", t.name()),
                            &snapshot,
                        )
                    }
                };
                let vname = match path.len() {
                    1 => path[0].clone(),
                    2 => {
                        let tn = self.self_type_name(&path[0]).unwrap_or_default();
                        if tn != en {
                            return perr(
                                format!(
                                    "expected a variant of `{}`, found `{}`",
                                    en,
                                    path.join("::")
                                ),
                                &snapshot,
                            );
                        }
                        path[1].clone()
                    }
                    _ => return perr("invalid pattern path".into(), &snapshot),
                };
                let vs = self.enums[&en].clone();
                let i = match vs.iter().position(|v| v.0 == vname) {
                    Some(i) => i,
                    None => {
                        return perr(
                            format!("enum `{}` has no variant `{}`", en, vname),
                            &snapshot,
                        )
                    }
                };
                if let Some(r) = subs.iter().position(|s| matches!(s.kind, PatKind::Rest)) {
                    if subs
                        .iter()
                        .filter(|s| matches!(s.kind, PatKind::Rest))
                        .count()
                        > 1
                    {
                        return perr("`..` can appear only once in a pattern".into(), &snapshot);
                    }
                    let fill = (vs[i].1.len() + 1).saturating_sub(subs.len());
                    let at = subs[r].clone();
                    subs.splice(
                        r..r + 1,
                        std::iter::repeat_n(
                            Pattern {
                                kind: PatKind::Wild,
                                ..at
                            },
                            fill,
                        ),
                    );
                }
                if subs.len() != vs[i].1.len() {
                    return perr(
                        format!(
                            "variant `{}::{}` has {} field(s), but the pattern has {}",
                            en,
                            vname,
                            vs[i].1.len(),
                            subs.len()
                        ),
                        &snapshot,
                    );
                }
                for (s, ft) in subs.iter_mut().zip(vs[i].1.iter()) {
                    self.check_pattern(s, ft, allow_bind)?;
                }
                *idx = i;
                Ok(())
            }
            PatKind::Or(alts) => {
                for a in alts.iter_mut() {
                    self.check_pattern(a, t, false)?;
                }
                Ok(())
            }
        }
    }

    fn check_exhaustive(&self, st: &Type, arms: &[Arm], at: &Expr) -> Result<()> {
        fn catch_all(p: &Pattern) -> bool {
            match &p.kind {
                PatKind::Wild | PatKind::Bind(..) => true,
                PatKind::Or(a) => a.iter().any(catch_all),
                _ => false,
            }
        }
        fn collect(p: &Pattern, vs: &mut HashSet<usize>, bools: &mut HashSet<bool>) {
            match &p.kind {
                PatKind::Variant(_, subs, i) => {
                    if subs.iter().all(catch_all) {
                        vs.insert(*i);
                    }
                }
                PatKind::Bool(b) => {
                    bools.insert(*b);
                }
                PatKind::Or(a) => a.iter().for_each(|x| collect(x, vs, bools)),
                _ => {}
            }
        }
        let unguarded: Vec<&Arm> = arms.iter().filter(|a| a.guard.is_none()).collect();
        if unguarded.iter().any(|a| catch_all(&a.pat)) {
            return Ok(());
        }
        let mut vs = HashSet::new();
        let mut bools = HashSet::new();
        for a in &unguarded {
            collect(&a.pat, &mut vs, &mut bools);
        }
        match st {
            Type::Enum(en) => {
                let missing: Vec<String> = self.enums[en]
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !vs.contains(i))
                    .map(|(_, v)| format!("`{}::{}`", en, v.0))
                    .collect();
                if missing.is_empty() {
                    Ok(())
                } else {
                    Err(CompileError::new(
                        format!("non-exhaustive match: {} not covered", missing.join(", ")),
                        at.line,
                        at.col,
                    )
                    .with_note("add the missing arms, or a `_ =>` arm"))
                }
            }
            Type::Bool if bools.len() == 2 => Ok(()),
            _ => Err(CompileError::new("non-exhaustive match", at.line, at.col)
                .with_note("add a `_ =>` arm")),
        }
    }
}
