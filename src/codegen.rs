//! Lowers a checked program to a single C11 (GNU) translation unit.
//!
//! Everything is `static` and lives in one file, so the C compiler sees the
//! whole program at once and can inline across every function.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::check::Checker;
use crate::error::{CompileError, Result};

pub struct Opts {
    pub bounds_checks: bool,
    pub file: String,
}

#[derive(Clone)]
enum Dest {
    Discard,
    Return,
    Assign(String),
}

pub struct Gen<'a> {
    ck: &'a Checker,
    opts: &'a Opts,
    out: String,
    ind: usize,
    tmp: usize,
    fn_temps: Vec<(String, String)>,
    vecs: Vec<Type>,
    arrays: Vec<Type>,
    seen: HashSet<Type>,
    /// Known value ranges of loop variables, for static bounds-check elimination.
    ranges: HashMap<String, (i128, i128)>,
}

const C_KEYWORDS: &[&str] = &[
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else",
    "enum", "extern", "float", "for", "goto", "if", "inline", "int", "long", "register",
    "restrict", "return", "short", "signed", "sizeof", "static", "struct", "switch", "typedef",
    "union", "unsigned", "void", "volatile", "while", "bool", "true", "false", "asm", "typeof",
    "main", "errno", "stdin", "stdout", "stderr", "NULL",
];

fn cfield(n: &str) -> String {
    if C_KEYWORDS.contains(&n) || n.starts_with("__") {
        format!("{}_", n)
    } else {
        n.to_string()
    }
}

pub fn mangle(t: &Type) -> String {
    match t {
        Type::Struct(n) | Type::Enum(n) => n.clone(),
        Type::Vec(e) => format!("vec_{}", mangle(e)),
        Type::Array(e, n) => format!("arr{}_{}", n, mangle(e)),
        Type::Ref(_, e) => format!("ref_{}", mangle(e)),
        Type::Unit | Type::Never => "unit".into(),
        t => t.name(),
    }
}

pub fn cty(t: &Type) -> String {
    match t {
        Type::I8 => "int8_t".into(),
        Type::I16 => "int16_t".into(),
        Type::I32 => "int32_t".into(),
        Type::I64 => "int64_t".into(),
        Type::U8 => "uint8_t".into(),
        Type::U16 => "uint16_t".into(),
        Type::U32 => "uint32_t".into(),
        Type::U64 => "uint64_t".into(),
        Type::F32 => "float".into(),
        Type::F64 => "double".into(),
        Type::Bool => "bool".into(),
        Type::Str => "rt_str".into(),
        Type::Unit | Type::Never | Type::Unknown | Type::Infer(_) => "void".into(),
        Type::Struct(n) | Type::Enum(n) => format!("r_{}", n),
        Type::Vec(e) => format!("rv_{}", mangle(e)),
        Type::Array(e, n) => format!("ra{}_{}", n, mangle(e)),
        Type::Ref(_, e) => format!("{}*", cty(e)),
    }
}

fn is_place(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Var(_) | ExprKind::Deref(_) | ExprKind::Const(_) => {
            !matches!(e.kind, ExprKind::Const(_))
        }
        ExprKind::Field(b, _) | ExprKind::Index(b, _) => is_place(b),
        _ => false,
    }
}

fn is_ctl(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Block(_)
            | ExprKind::If(..)
            | ExprKind::Match(..)
            | ExprKind::While(..)
            | ExprKind::Loop(_)
            | ExprKind::For(..)
            | ExprKind::Return(_)
            | ExprKind::Break
            | ExprKind::Continue
    )
}

fn c_string(bytes: &[u8]) -> String {
    let mut s = String::from("\"");
    for &b in bytes {
        match b {
            b'"' => s += "\\\"",
            b'\\' => s += "\\\\",
            b'\n' => s += "\\n",
            b'\t' => s += "\\t",
            b'\r' => s += "\\r",
            b'?' => s += "\\?",
            0x20..=0x7e => s.push(b as char),
            _ => s += &format!("\\{:03o}", b),
        }
    }
    s.push('"');
    s
}

fn float_lit(v: f64, t: &Type) -> String {
    let mut s = format!("{:?}", v);
    if s == "inf" {
        s = "(1.0/0.0)".into();
    } else if !s.contains('.') && !s.contains('e') && !s.contains("inf") && !s.contains("NaN") {
        s += ".0";
    }
    if *t == Type::F32 {
        format!("{}f", s)
    } else {
        s
    }
}

fn is_zero_lit(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(0, _) | ExprKind::Bool(false) | ExprKind::Char(0) => true,
        ExprKind::Float(v, _) => *v == 0.0 && v.is_sign_positive(),
        _ => false,
    }
}

impl<'a> Gen<'a> {
    pub fn new(ck: &'a Checker, opts: &'a Opts) -> Self {
        Gen {
            ck,
            opts,
            out: String::new(),
            ind: 0,
            tmp: 0,
            fn_temps: vec![],
            vecs: vec![],
            arrays: vec![],
            seen: HashSet::new(),
            ranges: HashMap::new(),
        }
    }

    /// The range of values an integer expression can take, if it can be proven.
    fn interval(&self, e: &Expr) -> Option<(i128, i128)> {
        let r = match &e.kind {
            ExprKind::Int(v, _) => (*v as i128, *v as i128),
            ExprKind::Char(c) => (*c as i128, *c as i128),
            ExprKind::Var(c) => *self.ranges.get(c)?,
            ExprKind::Const(c) => {
                let v = self.ck.consts.values().find(|x| &x.1 == c)?.2?;
                (v, v)
            }
            ExprKind::Cast(x, _) if x.ty.is_int() => self.interval(x)?,
            ExprKind::Unary(UnOp::Neg, x) => {
                let (lo, hi) = self.interval(x)?;
                (-hi, -lo)
            }
            ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), a, b) => {
                let (al, ah) = self.interval(a)?;
                let (bl, bh) = self.interval(b)?;
                match op {
                    BinOp::Add => (al + bl, ah + bh),
                    BinOp::Sub => (al - bh, ah - bl),
                    _ => {
                        let c = [al * bl, al * bh, ah * bl, ah * bh];
                        (*c.iter().min().unwrap(), *c.iter().max().unwrap())
                    }
                }
            }
            _ => return None,
        };
        // Wrapping arithmetic could leave the range: only trust results that fit the type.
        let (tl, th) = e.ty.int_range();
        if e.ty.is_int() && r.0 >= tl && r.1 <= th {
            Some(r)
        } else {
            None
        }
    }

    fn line(&mut self, s: &str) {
        for _ in 0..self.ind {
            self.out.push_str("    ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn fresh(&mut self, base: &str) -> String {
        self.tmp += 1;
        format!("__{}{}", base, self.tmp)
    }

    // ---------------------------------------------------------- type collection

    fn note_type(&mut self, t: &Type) {
        if self.seen.contains(t) {
            return;
        }
        match t {
            Type::Vec(e) => {
                self.note_type(e);
                self.seen.insert(t.clone());
                self.vecs.push(t.clone());
            }
            Type::Array(e, _) => {
                self.note_type(e);
                self.seen.insert(t.clone());
                self.arrays.push(t.clone());
            }
            Type::Ref(_, e) => self.note_type(e),
            _ => {}
        }
    }

    fn collect_block(&mut self, b: &Block) {
        for s in &b.stmts {
            match s {
                Stmt::Let { init, rty, .. } => {
                    self.note_type(rty);
                    if let Some(e) = init {
                        self.collect_expr(e);
                    }
                }
                Stmt::Expr(e, _) => self.collect_expr(e),
            }
        }
        if let Some(t) = &b.tail {
            self.collect_expr(t);
        }
    }

    fn collect_expr(&mut self, e: &Expr) {
        self.note_type(&e.ty);
        match &e.kind {
            ExprKind::Call(a, args) | ExprKind::MethodCall(a, _, args) => {
                self.collect_expr(a);
                args.iter().for_each(|x| self.collect_expr(x));
            }
            ExprKind::Macro(_, args)
            | ExprKind::FnCall(_, args)
            | ExprKind::Variant(_, _, args)
            | ExprKind::Builtin(_, args)
            | ExprKind::ArrayLit(args) => args.iter().for_each(|x| self.collect_expr(x)),
            ExprKind::Field(a, _)
            | ExprKind::Unary(_, a)
            | ExprKind::Cast(a, _)
            | ExprKind::AddrOf(_, a)
            | ExprKind::Deref(a)
            | ExprKind::ArrayRepeat(a, _) => self.collect_expr(a),
            ExprKind::Index(a, b)
            | ExprKind::Binary(_, a, b)
            | ExprKind::Assign(_, a, b)
            | ExprKind::Range(a, b, _, _) => {
                self.collect_expr(a);
                self.collect_expr(b);
            }
            ExprKind::StructLit(_, f) => f.iter().for_each(|x| self.collect_expr(&x.1)),
            ExprKind::Block(b) | ExprKind::Loop(b) => self.collect_block(b),
            ExprKind::If(c, t, e2) => {
                self.collect_expr(c);
                self.collect_block(t);
                if let Some(x) = e2 {
                    self.collect_expr(x);
                }
            }
            ExprKind::While(c, b) | ExprKind::For(_, _, c, b) => {
                self.collect_expr(c);
                self.collect_block(b);
            }
            ExprKind::Match(s, arms) => {
                self.collect_expr(s);
                for a in arms {
                    if let Some(g) = &a.guard {
                        self.collect_expr(g);
                    }
                    self.collect_expr(&a.body);
                }
            }
            ExprKind::Return(Some(v)) => self.collect_expr(v),
            _ => {}
        }
    }

    // ---------------------------------------------------------- program

    pub fn program(mut self, prog: &Program) -> Result<String> {
        // collect every compound type in use
        for s in &prog.structs {
            for (_, t) in &self.ck.structs[&s.name] {
                self.note_type(t);
            }
        }
        for en in &prog.enums {
            for (_, ts) in &self.ck.enums[&en.name] {
                for t in ts {
                    self.note_type(t);
                }
            }
        }
        for f in &prog.fns {
            let sig = &self.ck.sigs[&f.cname];
            for t in sig
                .params
                .iter()
                .chain(std::iter::once(&sig.ret))
                .chain(sig.self_ty.iter())
            {
                self.note_type(t);
            }
            self.collect_block(&f.body);
        }

        self.out.push_str(&prelude(self.opts));

        // forward declarations
        self.line("/* ---- types ---- */");
        for s in &prog.structs {
            self.line(&format!("typedef struct r_{0} r_{0};", s.name));
        }
        for e in &prog.enums {
            self.line(&format!("typedef struct r_{0} r_{0};", e.name));
        }
        for a in self.arrays.clone() {
            let c = cty(&a);
            self.line(&format!("typedef struct {0} {0};", c));
        }
        for v in self.vecs.clone() {
            let c = cty(&v);
            let Type::Vec(e) = &v else { unreachable!() };
            self.line(&format!(
                "typedef struct {0} {{ {1}* ptr; int64_t len; int64_t cap; }} {0};",
                c,
                cty(e)
            ));
        }

        // bodies, in dependency order
        let order = self.type_order(prog)?;
        for t in order {
            self.emit_type_body(&t);
        }

        // vec helpers
        self.line("");
        self.line("/* ---- Vec helpers ---- */");
        for v in self.vecs.clone() {
            self.emit_vec_helpers(&v);
        }

        // consts
        self.line("");
        self.line("/* ---- consts ---- */");
        for c in &prog.consts {
            let (t, cname, _) = &self.ck.consts[&c.name];
            let v = self.expr(&c.value);
            self.line(&format!("#define {} (({})({}))", cname, cty(t), v));
        }

        // prototypes
        self.line("");
        self.line("/* ---- functions ---- */");
        for f in &prog.fns {
            let proto = self.proto(f);
            self.line(&format!("{};", proto));
        }
        for f in &prog.fns {
            self.function(f);
        }

        // entry point
        let main_ret = self.ck.sigs["r_main"].ret.clone();
        self.line("");
        self.line("int main(int argc, char** argv) {");
        self.line("    rt_argc = argc;");
        self.line("    rt_argv = argv;");
        self.line("    static char rt_outbuf[1 << 16];");
        self.line("    if (!isatty(1)) setvbuf(stdout, rt_outbuf, _IOFBF, sizeof rt_outbuf);");
        if main_ret == Type::Unit {
            self.line("    r_main();");
            self.line("    fflush(stdout);");
            self.line("    return 0;");
        } else {
            self.line("    int code = (int)r_main();");
            self.line("    fflush(stdout);");
            self.line("    return code;");
        }
        self.line("}");
        Ok(self.out)
    }

    fn type_order(&self, prog: &Program) -> Result<Vec<Type>> {
        let mut nodes: Vec<Type> = Vec::new();
        for s in &prog.structs {
            nodes.push(Type::Struct(s.name.clone()));
        }
        for e in &prog.enums {
            nodes.push(Type::Enum(e.name.clone()));
        }
        nodes.extend(self.arrays.iter().cloned());
        let deps = |t: &Type| -> Vec<Type> {
            let fields: Vec<Type> = match t {
                Type::Struct(n) => self.ck.structs[n].iter().map(|f| f.1.clone()).collect(),
                Type::Enum(n) => self.ck.enums[n].iter().flat_map(|v| v.1.clone()).collect(),
                Type::Array(e, _) => vec![(**e).clone()],
                _ => vec![],
            };
            fields
                .into_iter()
                .filter(|f| matches!(f, Type::Struct(_) | Type::Enum(_) | Type::Array(..)))
                .collect()
        };
        let mut state: HashMap<Type, u8> = HashMap::new();
        let mut order = Vec::new();
        fn visit(
            t: &Type,
            deps: &dyn Fn(&Type) -> Vec<Type>,
            state: &mut HashMap<Type, u8>,
            order: &mut Vec<Type>,
        ) -> std::result::Result<(), String> {
            match state.get(t) {
                Some(2) => return Ok(()),
                Some(1) => return Err(t.name()),
                _ => {}
            }
            state.insert(t.clone(), 1);
            for d in deps(t) {
                visit(&d, deps, state, order)?;
            }
            state.insert(t.clone(), 2);
            order.push(t.clone());
            Ok(())
        }
        for n in &nodes {
            if let Err(name) = visit(n, &deps, &mut state, &mut order) {
                let (l, c) = prog
                    .structs
                    .iter()
                    .find(|s| s.name == name)
                    .map(|s| (s.line, s.col))
                    .or_else(|| {
                        prog.enums
                            .iter()
                            .find(|e| e.name == name)
                            .map(|e| (e.line, e.col))
                    })
                    .unwrap_or((1, 1));
                return Err(CompileError::new(
                    format!(
                        "type `{}` contains itself and would be infinitely large",
                        name
                    ),
                    l,
                    c,
                )
                .with_note(
                    "put the recursive part in a `Vec` (for example `children: Vec<Node>`)",
                ));
            }
        }
        Ok(order)
    }

    fn emit_type_body(&mut self, t: &Type) {
        match t {
            Type::Struct(n) => {
                let fields = self.ck.structs[n].clone();
                if fields.is_empty() {
                    self.line(&format!("struct r_{} {{ char _unused; }};", n));
                    return;
                }
                self.line(&format!("struct r_{} {{", n));
                for (f, ft) in fields {
                    self.line(&format!("    {} {};", cty(&ft), cfield(&f)));
                }
                self.line("};");
            }
            Type::Enum(n) => {
                let vs = self.ck.enums[n].clone();
                self.line(&format!("struct r_{} {{", n));
                self.line("    int32_t tag;");
                if vs.iter().any(|v| !v.1.is_empty()) {
                    self.line("    union {");
                    for (i, (_, ts)) in vs.iter().enumerate() {
                        if ts.is_empty() {
                            continue;
                        }
                        let fs: Vec<String> = ts
                            .iter()
                            .enumerate()
                            .map(|(j, t)| format!("{} _{};", cty(t), j))
                            .collect();
                        self.line(&format!("        struct {{ {} }} v{};", fs.join(" "), i));
                    }
                    self.line("    } u;");
                }
                self.line("};");
            }
            Type::Array(e, n) => {
                self.line(&format!(
                    "struct {} {{ {} a[{}]; }};",
                    cty(t),
                    cty(e),
                    (*n).max(1)
                ));
            }
            _ => {}
        }
    }

    fn emit_vec_helpers(&mut self, v: &Type) {
        let Type::Vec(e) = v else { return };
        let x = cty(v);
        let et = cty(e);
        let elem_is_vec = matches!(**e, Type::Vec(_));
        let lines = [
            format!("static inline {x} {x}_new(void) {{ {x} v = {{0, 0, 0}}; return v; }}"),
            format!("static inline {x} {x}_with_cap(int64_t n) {{ {x} v = {{0, 0, 0}}; if (n > 0) {{ v.ptr = ({et}*)rt_alloc((size_t)n * sizeof({et})); v.cap = n; }} return v; }}"),
            format!("__attribute__((noinline)) static void {x}_grow({x}* v) {{ int64_t c = v->cap ? v->cap * 2 : 4; v->ptr = ({et}*)rt_realloc(v->ptr, (size_t)c * sizeof({et})); v->cap = c; }}"),
            format!("static inline void {x}_push({x}* v, {et} x) {{ if (__builtin_expect(v->len == v->cap, 0)) {x}_grow(v); v->ptr[v->len++] = x; }}"),
            format!("static inline {et} {x}_pop({x}* v, int line) {{ if (__builtin_expect(v->len == 0, 0)) rt_empty(line); return v->ptr[--v->len]; }}"),
            format!("static inline {et}* {x}_at({x}* v, int64_t i, int line) {{ (void)line; return &v->ptr[rt_bound(i, v->len, line)]; }}"),
            format!("static inline {et} {x}_last({x}* v, int line) {{ if (__builtin_expect(v->len == 0, 0)) rt_empty(line); return v->ptr[v->len - 1]; }}"),
            format!("static inline void {x}_swap({x}* v, int64_t i, int64_t j, int line) {{ {et}* a = {x}_at(v, i, line); {et}* b = {x}_at(v, j, line); {et} t = *a; *a = *b; *b = t; }}"),
            format!("static inline void {x}_truncate({x}* v, int64_t n) {{ if (n >= 0 && n < v->len) v->len = n; }}"),
        ];
        for l in lines {
            self.line(&l);
        }
        if elem_is_vec {
            let inner = cty(e);
            self.line(&format!("static {x} {x}_clone({x}* v) {{ {x} r = {x}_with_cap(v->len); for (int64_t i = 0; i < v->len; i++) r.ptr[i] = {inner}_clone(&v->ptr[i]); r.len = v->len; return r; }}"));
            self.line(&format!("static {x} {x}_repeat({et} x, int64_t n) {{ {x} v = {x}_with_cap(n); for (int64_t i = 0; i < n; i++) v.ptr[i] = {inner}_clone(&x); v.len = n > 0 ? n : 0; free(x.ptr); return v; }}"));
        } else {
            self.line(&format!("static {x} {x}_clone({x}* v) {{ {x} r = {x}_with_cap(v->len); if (v->len) memcpy(r.ptr, v->ptr, (size_t)v->len * sizeof({et})); r.len = v->len; return r; }}"));
            self.line(&format!("static {x} {x}_repeat({et} x, int64_t n) {{ {x} v = {{0, 0, 0}}; if (n <= 0) return v; if (rt_is_zero(&x, sizeof x)) {{ v.ptr = ({et}*)rt_calloc((size_t)n, sizeof({et})); }} else {{ v.ptr = ({et}*)rt_alloc((size_t)n * sizeof({et})); for (int64_t i = 0; i < n; i++) v.ptr[i] = x; }} v.len = n; v.cap = n; return v; }}"));
        }
    }

    fn proto(&self, f: &Func) -> String {
        let sig = &self.ck.sigs[&f.cname];
        let mut ps = Vec::new();
        if let Some(st) = &sig.self_ty {
            ps.push(format!("{} self_", cty(st)));
        }
        for (p, t) in f.params.iter().zip(sig.params.iter()) {
            ps.push(format!("{} {}", cty(t), p.cname));
        }
        if ps.is_empty() {
            ps.push("void".into());
        }
        let attr = if f.inline {
            "static inline __attribute__((always_inline)) "
        } else {
            "static "
        };
        format!("{}{} {}({})", attr, cty(&sig.ret), f.cname, ps.join(", "))
    }

    fn function(&mut self, f: &Func) {
        let sig = self.ck.sigs[&f.cname].clone();
        let proto = self.proto(f);
        self.fn_temps.clear();
        let saved = std::mem::take(&mut self.out);
        self.ind = 1;
        let dest = if sig.ret == Type::Unit {
            Dest::Discard
        } else {
            Dest::Return
        };
        self.block_body(&f.body, &dest);
        if sig.ret != Type::Unit {
            self.line("__builtin_unreachable();");
        }
        let body = std::mem::replace(&mut self.out, saved);
        self.ind = 0;
        self.line("");
        self.line(&format!("{} {{", proto));
        for (t, n) in self.fn_temps.clone() {
            self.line(&format!("    {} {};", t, n));
        }
        self.out.push_str(&body);
        self.line("}");
    }

    // ---------------------------------------------------------- statements

    fn block_body(&mut self, b: &Block, dest: &Dest) {
        for s in &b.stmts {
            self.stmt(s);
        }
        if let Some(t) = &b.tail {
            self.into(t, dest);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let {
                init, cname, rty, ..
            } => {
                if rty.is_unitish() {
                    if let Some(e) = init {
                        self.into(e, &Dest::Discard);
                    }
                    return;
                }
                let ct = cty(rty);
                match init {
                    None => self.line(&format!("{} {} = {{0}};", ct, cname)),
                    Some(e) if e.ty == Type::Never => self.into(e, &Dest::Discard),
                    Some(e) if is_ctl(e) => {
                        self.line(&format!("{} {};", ct, cname));
                        self.into(e, &Dest::Assign(cname.clone()));
                    }
                    Some(e) => {
                        let v = self.expr(e);
                        self.line(&format!("{} {} = {};", ct, cname, v));
                    }
                }
            }
            Stmt::Expr(e, _) => self.into(e, &Dest::Discard),
        }
    }

    fn finish(&mut self, value: String, ty: &Type, dest: &Dest) {
        if *ty == Type::Never {
            self.line(&format!("{};", value));
            return;
        }
        match dest {
            Dest::Discard => self.line(&format!("{};", value)),
            Dest::Return => {
                if ty.is_unitish() {
                    self.line(&format!("{};", value));
                    self.line("return;");
                } else {
                    self.line(&format!("return {};", value));
                }
            }
            Dest::Assign(t) => {
                if ty.is_unitish() {
                    self.line(&format!("{};", value));
                } else {
                    self.line(&format!("{} = {};", t, value));
                }
            }
        }
    }

    /// Emits `e` as statements, delivering its value to `dest`.
    fn into(&mut self, e: &Expr, dest: &Dest) {
        match &e.kind {
            ExprKind::Block(b) => {
                self.line("{");
                self.ind += 1;
                self.block_body(b, dest);
                self.ind -= 1;
                self.line("}");
            }
            ExprKind::If(c, then, els) => {
                let cv = self.expr(c);
                self.line(&format!("if ({}) {{", cv));
                self.ind += 1;
                self.block_body(then, dest);
                self.ind -= 1;
                match els {
                    Some(el) => {
                        self.line("} else {");
                        self.ind += 1;
                        match &el.kind {
                            ExprKind::Block(b) => self.block_body(b, dest),
                            _ => self.into(el, dest),
                        }
                        self.ind -= 1;
                        self.line("}");
                    }
                    None => self.line("}"),
                }
                if matches!(dest, Dest::Return) && e.ty == Type::Unit && els.is_none() {
                    self.line("return;");
                }
            }
            ExprKind::While(c, body) => {
                let cv = self.expr(c);
                self.line(&format!("while ({}) {{", cv));
                self.ind += 1;
                self.block_body(body, &Dest::Discard);
                self.ind -= 1;
                self.line("}");
                if matches!(dest, Dest::Return) {
                    self.line("return;");
                }
            }
            ExprKind::Loop(body) => {
                self.line("for (;;) {");
                self.ind += 1;
                self.block_body(body, &Dest::Discard);
                self.ind -= 1;
                self.line("}");
                if matches!(dest, Dest::Return) && e.ty == Type::Unit {
                    self.line("return;");
                }
            }
            ExprKind::For(_, cname, iter, body) => {
                self.for_loop(cname, iter, body);
                if matches!(dest, Dest::Return) {
                    self.line("return;");
                }
            }
            ExprKind::Match(scrut, arms) => self.match_into(scrut, arms, dest),
            ExprKind::Return(v) => match v {
                None => self.line("return;"),
                Some(v) => self.into(v, &Dest::Return),
            },
            ExprKind::Break => self.line("break;"),
            ExprKind::Continue => self.line("continue;"),
            _ => {
                let v = self.expr(e);
                self.finish(v, &e.ty, dest);
            }
        }
    }

    fn for_loop(&mut self, var: &str, iter: &Expr, body: &Block) {
        if let ExprKind::Range(lo, hi, incl, rev) = &iter.kind {
            let t = cty(&iter.ty);
            let lv = self.expr(lo);
            let hv = self.expr(hi);
            if let (Some((lmin, _)), Some((_, hmax))) = (self.interval(lo), self.interval(hi)) {
                let top = if *incl { hmax } else { hmax - 1 };
                if lmin <= top {
                    self.ranges.insert(var.to_string(), (lmin, top));
                }
            }
            let i = self.fresh("i");
            let s = self.fresh("e");
            let go = self.fresh("go");
            match (*incl, *rev) {
                (false, false) => self.line(&format!(
                    "for ({t} {var} = {lv}, {s} = {hv}; {var} < {s}; {var}++) {{"
                )),
                (true, false) => {
                    self.line(&format!("for ({t} {i} = {lv}, {s} = {hv}, {go} = {i} <= {s}; {go}; {go} = {i} != {s}, {i}++) {{"));
                    self.line(&format!("    const {t} {var} = {i};"));
                }
                (false, true) => {
                    self.line(&format!("for ({t} {i} = {hv}, {s} = {lv}; {i} > {s}; ) {{"));
                    self.line(&format!("    const {t} {var} = --{i};"));
                }
                (true, true) => {
                    self.line(&format!("for ({t} {i} = {hv}, {s} = {lv}, {go} = {i} >= {s}; {go}; {go} = {i} != {s}, {i}--) {{"));
                    self.line(&format!("    const {t} {var} = {i};"));
                }
            }
            self.ind += 1;
            self.block_body(body, &Dest::Discard);
            self.ind -= 1;
            self.line("}");
            return;
        }
        // collections
        let mut refs = 0;
        let mut base = iter.ty.clone();
        while let Type::Ref(_, inner) = base {
            refs += 1;
            base = *inner;
        }
        let i = self.fresh("i");
        let p = self.fresh("p");
        self.line("{");
        self.ind += 1;
        match &base {
            Type::Str => {
                let v = self.expr(iter);
                let mut sv = v;
                for _ in 0..refs {
                    sv = format!("(*{})", sv);
                }
                self.line(&format!("rt_str {} = {};", p, sv));
                self.line(&format!("for (int64_t {i} = 0; {i} < {p}.len; {i}++) {{"));
                self.line(&format!(
                    "    const uint8_t {} = (uint8_t){}.p[{}];",
                    var, p, i
                ));
            }
            Type::Vec(e) | Type::Array(e, _) => {
                let ptr = if refs == 0 {
                    self.addr_of(iter)
                } else {
                    let mut v = self.expr(iter);
                    for _ in 1..refs {
                        v = format!("(*{})", v);
                    }
                    v
                };
                self.line(&format!("{}* {} = {};", cty(&base), p, ptr));
                let (len, at) = match &base {
                    Type::Vec(_) => (format!("{}->len", p), format!("{}->ptr[{}]", p, i)),
                    Type::Array(_, n) => (n.to_string(), format!("{}->a[{}]", p, i)),
                    _ => unreachable!(),
                };
                self.line(&format!("for (int64_t {i} = 0; {i} < {len}; {i}++) {{"));
                self.line(&format!("    const {} {} = {};", cty(e), var, at));
            }
            _ => unreachable!(),
        }
        self.ind += 1;
        self.block_body(body, &Dest::Discard);
        self.ind -= 1;
        self.line("}");
        self.ind -= 1;
        self.line("}");
    }

    fn pat_cond(&self, p: &Pattern, m: &str) -> String {
        match &p.kind {
            PatKind::Wild | PatKind::Bind(..) | PatKind::Rest => "1".into(),
            PatKind::Int(v) => format!("({} == ({}){})", m, cty(&p.ty), self.int_text(*v, &p.ty)),
            PatKind::Bool(b) => format!("({} == {})", m, b),
            PatKind::Range(lo, hi, incl) => format!(
                "({m} >= ({t}){} && {m} {} ({t}){})",
                self.int_text(*lo, &p.ty),
                if *incl { "<=" } else { "<" },
                self.int_text(*hi, &p.ty),
                t = cty(&p.ty)
            ),
            PatKind::Variant(_, _, i) => format!("({}.tag == {})", m, i),
            PatKind::Or(alts) => {
                let cs: Vec<String> = alts.iter().map(|a| self.pat_cond(a, m)).collect();
                format!("({})", cs.join(" || "))
            }
        }
    }

    fn int_text(&self, v: i128, t: &Type) -> String {
        if t.is_signed() {
            if v == i64::MIN as i128 {
                "INT64_MIN".into()
            } else {
                format!("INT64_C({})", v)
            }
        } else {
            format!("UINT64_C({})", v)
        }
    }

    fn pat_bindings(&mut self, p: &Pattern, m: &str) {
        match &p.kind {
            PatKind::Bind(_, c) => self.line(&format!("{} {} = {};", cty(&p.ty), c, m)),
            PatKind::Variant(_, subs, i) => {
                for (j, s) in subs.iter().enumerate() {
                    if let PatKind::Bind(_, c) = &s.kind {
                        self.line(&format!("{} {} = {}.u.v{}._{};", cty(&s.ty), c, m, i, j));
                    }
                }
            }
            _ => {}
        }
    }

    fn match_into(&mut self, scrut: &Expr, arms: &[Arm], dest: &Dest) {
        let m = self.fresh("m");
        let end = self.fresh("end");
        let sv = self.expr(scrut);
        self.line("{");
        self.ind += 1;
        self.line(&format!("{} {} = {};", cty(&scrut.ty), m, sv));
        for arm in arms {
            let cond = self.pat_cond(&arm.pat, &m);
            self.line(&format!("if ({}) {{", cond));
            self.ind += 1;
            self.pat_bindings(&arm.pat, &m);
            let mut depth = 0;
            if let Some(g) = &arm.guard {
                let gv = self.expr(g);
                self.line(&format!("if ({}) {{", gv));
                self.ind += 1;
                depth = 1;
            }
            self.into(&arm.body, dest);
            self.line(&format!("goto {};", end));
            if depth == 1 {
                self.ind -= 1;
                self.line("}");
            }
            self.ind -= 1;
            self.line("}");
        }
        self.line("__builtin_unreachable();");
        self.ind -= 1;
        self.line(&format!("{}: ;", end));
        self.line("}");
    }

    // ---------------------------------------------------------- expressions

    /// A control-flow expression used where a value is needed: a GNU statement expression.
    fn ctl_value(&mut self, e: &Expr) -> String {
        let saved = std::mem::take(&mut self.out);
        let saved_ind = self.ind;
        self.ind = 0;
        if e.ty.is_unitish() {
            self.into(e, &Dest::Discard);
        } else {
            let t = self.fresh("v");
            self.line(&format!("{} {};", cty(&e.ty), t));
            self.into(e, &Dest::Assign(t.clone()));
            self.line(&format!("{};", t));
        }
        let inner = std::mem::replace(&mut self.out, saved);
        self.ind = saved_ind;
        format!("({{ {} }})", inner.trim_end().replace('\n', " "))
    }

    fn addr_of(&mut self, e: &Expr) -> String {
        if is_place(e) {
            let v = self.expr(e);
            format!("(&{})", v)
        } else {
            let t = self.fresh("t");
            self.fn_temps.push((cty(&e.ty), t.clone()));
            let v = self.expr(e);
            format!("({} = {}, &{})", t, v, t)
        }
    }

    fn vec_of(t: &Type) -> Type {
        match t {
            Type::Ref(_, i) => Self::vec_of(i),
            t => t.clone(),
        }
    }

    pub fn expr(&mut self, e: &Expr) -> String {
        if is_ctl(e) {
            return self.ctl_value(e);
        }
        let line = e.line;
        match &e.kind {
            ExprKind::Int(v, _) => {
                if e.ty.is_float() {
                    return float_lit(*v as f64, &e.ty);
                }
                match e.ty {
                    Type::I64 => format!("((int64_t)UINT64_C({}))", v),
                    Type::U64 => format!("UINT64_C({})", v),
                    _ => format!("(({}){})", cty(&e.ty), v),
                }
            }
            ExprKind::Float(v, _) => float_lit(*v, &e.ty),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Char(c) => format!("((uint8_t){})", c),
            ExprKind::Str(s) => format!("((rt_str){{{}, {}}})", c_string(s), s.len()),
            ExprKind::UnitLit => "((void)0)".into(),
            ExprKind::Var(c) | ExprKind::Const(c) => c.clone(),
            ExprKind::FnCall(c, args) => {
                let a: Vec<String> = args.iter().map(|x| self.expr(x)).collect();
                format!("{}({})", c, a.join(", "))
            }
            ExprKind::Variant(en, i, args) => {
                if args.is_empty() {
                    format!("((r_{}){{ .tag = {} }})", en, i)
                } else {
                    let a: Vec<String> = args
                        .iter()
                        .enumerate()
                        .map(|(j, x)| format!("._{} = {}", j, self.expr(x)))
                        .collect();
                    format!(
                        "((r_{}){{ .tag = {}, .u.v{} = {{ {} }} }})",
                        en,
                        i,
                        i,
                        a.join(", ")
                    )
                }
            }
            ExprKind::Field(b, f) => {
                let bv = self.expr(b);
                format!("({}).{}", bv, cfield(f))
            }
            ExprKind::Index(b, i) => {
                let iv = self.expr(i);
                match &b.ty {
                    Type::Array(_, n) => {
                        let bv = self.expr(b);
                        match self.interval(i) {
                            Some((lo, hi)) if lo >= 0 && hi < *n as i128 => {
                                format!("({}).a[{}]", bv, iv)
                            }
                            _ => {
                                format!("({}).a[rt_bound((int64_t)({}), {}, {})]", bv, iv, n, line)
                            }
                        }
                    }
                    Type::Vec(_) => {
                        let p = self.addr_of(b);
                        format!("(*{}_at({}, (int64_t)({}), {}))", cty(&b.ty), p, iv, line)
                    }
                    Type::Str => {
                        let bv = self.expr(b);
                        format!("rt_str_at({}, (int64_t)({}), {})", bv, iv, line)
                    }
                    _ => unreachable!("index on {:?}", b.ty),
                }
            }
            ExprKind::Unary(op, x) => {
                let xv = self.expr(x);
                let t = &e.ty;
                match op {
                    UnOp::Neg if t.is_float() => format!("(-({}))", xv),
                    UnOp::Neg => format!("(({})(0 - ({})))", cty(t), xv),
                    UnOp::Not if *t == Type::Bool => format!("(!({}))", xv),
                    UnOp::Not => format!("(({})~({}))", cty(t), xv),
                }
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, &l.ty.clone(), line),
            ExprKind::Assign(op, l, r) => {
                let lv = self.expr(l);
                match op {
                    None => {
                        let rv = self.expr(r);
                        format!("({} = {})", lv, rv)
                    }
                    Some(o @ (BinOp::Div | BinOp::Rem | BinOp::Shl | BinOp::Shr)) => {
                        let bv = self.binary(*o, l, r, &l.ty.clone(), line);
                        format!("({} = {})", lv, bv)
                    }
                    Some(o) => {
                        let rv = self.expr(r);
                        format!("({} {}= {})", lv, o.c_op(), rv)
                    }
                }
            }
            ExprKind::Cast(x, _) => {
                let xv = self.expr(x);
                format!("(({})({}))", cty(&e.ty), xv)
            }
            ExprKind::AddrOf(_, x) => self.addr_of(x),
            ExprKind::Deref(x) => {
                let xv = self.expr(x);
                format!("(*{})", xv)
            }
            ExprKind::StructLit(n, fields) => {
                if fields.is_empty() {
                    return format!("((r_{}){{0}})", n);
                }
                let fs: Vec<String> = fields
                    .iter()
                    .map(|(f, v)| format!(".{} = {}", cfield(f), self.expr(v)))
                    .collect();
                format!("((r_{}){{ {} }})", n, fs.join(", "))
            }
            ExprKind::ArrayLit(items) => {
                let is: Vec<String> = items.iter().map(|x| self.expr(x)).collect();
                format!("(({}){{ .a = {{ {} }} }})", cty(&e.ty), is.join(", "))
            }
            ExprKind::ArrayRepeat(v, _) => {
                let ct = cty(&e.ty);
                if is_zero_lit(v) {
                    return format!("(({}){{0}})", ct);
                }
                let Type::Array(et, n) = &e.ty else {
                    unreachable!()
                };
                let a = self.fresh("a");
                let x = self.fresh("x");
                let vv = self.expr(v);
                format!(
                    "({{ {ct} {a}; {et} {x} = {vv}; for (int64_t __k = 0; __k < {n}; __k++) {a}.a[__k] = {x}; {a}; }})",
                    et = cty(et)
                )
            }
            ExprKind::Builtin(b, args) => self.builtin(b, args, e),
            other => unreachable!("unresolved expression reached codegen: {:?}", other),
        }
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr, t: &Type, line: u32) -> String {
        let lv = self.expr(l);
        let rv = self.expr(r);
        let ct = cty(t);
        match op {
            BinOp::And | BinOp::Or => format!("({} {} {})", lv, op.c_op(), rv),
            _ if op.is_cmp() => {
                if *t == Type::Str {
                    match op {
                        BinOp::Eq => format!("rt_str_eq({}, {})", lv, rv),
                        _ => format!("(!rt_str_eq({}, {}))", lv, rv),
                    }
                } else {
                    format!("({} {} {})", lv, op.c_op(), rv)
                }
            }
            BinOp::Div | BinOp::Rem if t.is_int() => {
                let f = if op == BinOp::Div { "div" } else { "rem" };
                format!("rt_{}_{}({}, {}, {})", f, mangle(t), lv, rv, line)
            }
            BinOp::Rem if t.is_float() => {
                let f = if *t == Type::F32 { "fmodf" } else { "fmod" };
                format!("{}({}, {})", f, lv, rv)
            }
            BinOp::Shl | BinOp::Shr => {
                let w = t.bits() - 1;
                if op == BinOp::Shl {
                    let ut = cty(&match t {
                        Type::I8 => Type::U8,
                        Type::I16 => Type::U16,
                        Type::I32 => Type::U32,
                        Type::I64 => Type::U64,
                        x => x.clone(),
                    });
                    format!("(({})(({})({}) << (({}) & {})))", ct, ut, lv, rv, w)
                } else {
                    format!("(({})(({}) >> (({}) & {})))", ct, lv, rv, w)
                }
            }
            _ => {
                if t.is_float() || *t == Type::I64 || *t == Type::U64 {
                    format!("({} {} {})", lv, op.c_op(), rv)
                } else {
                    format!("(({})({} {} {}))", ct, lv, op.c_op(), rv)
                }
            }
        }
    }

    fn print_arg(&self, f: &str, v: &str, t: &Type, prec: Option<u32>) -> String {
        match t {
            t if t.is_signed() => format!("rt_w_i64({}, (int64_t)({}))", f, v),
            t if t.is_int() => format!("rt_w_u64({}, (uint64_t)({}))", f, v),
            t if t.is_float() => match prec {
                Some(p) => format!("rt_w_fp({}, (double)({}), {})", f, v, p),
                None => format!(
                    "rt_w_float({}, (double)({}), {})",
                    f,
                    v,
                    if *t == Type::F32 { 1 } else { 0 }
                ),
            },
            Type::Bool => format!("rt_w_bool({}, {})", f, v),
            Type::Str => format!("rt_w_str({}, {})", f, v),
            _ => "0".into(),
        }
    }

    fn fmt_calls(&mut self, f: &str, pieces: &[FmtPiece], args: &[Expr]) -> Vec<String> {
        let vals: Vec<String> = args.iter().map(|a| self.expr(a)).collect();
        let mut calls = Vec::new();
        for p in pieces {
            match p {
                FmtPiece::Lit(s) => {
                    calls.push(format!("rt_w_lit({}, {}, {})", f, c_string(s), s.len()))
                }
                FmtPiece::Arg(i, prec) => {
                    calls.push(self.print_arg(f, &vals[*i], &args[*i].ty, *prec))
                }
            }
        }
        calls
    }

    fn builtin(&mut self, b: &Builtin, args: &[Expr], e: &Expr) -> String {
        let (line, col) = (e.line, e.col);
        match b {
            Builtin::Print {
                pieces,
                newline,
                stderr,
            } => {
                let f = if *stderr { "stderr" } else { "stdout" };
                let mut calls = Vec::new();
                if *stderr {
                    calls.push("fflush(stdout)".to_string());
                }
                calls.extend(self.fmt_calls(f, pieces, args));
                if *newline {
                    calls.push(format!("fputc('\\n', {})", f));
                }
                format!("({{ {}; }})", calls.join("; "))
            }
            Builtin::Panic { pieces } => {
                let calls = self.fmt_calls("stderr", pieces, args);
                format!(
                    "({{ rt_panic_begin({}, {}); {}; rt_panic_end(); }})",
                    line,
                    col,
                    calls.join("; ")
                )
            }
            Builtin::Assert { pieces } => {
                let c = self.expr(&args[0]);
                let msg = match pieces {
                    None => vec!["rt_w_lit(stderr, \"assertion failed\", 16)".to_string()],
                    Some(p) => self.fmt_calls("stderr", p, &args[1..]),
                };
                format!(
                    "({{ if (__builtin_expect(!({}), 0)) {{ rt_panic_begin({}, {}); {}; rt_panic_end(); }} }})",
                    c,
                    line,
                    col,
                    msg.join("; ")
                )
            }
            Builtin::AssertEq => {
                let t = &args[0].ty;
                let ct = cty(t);
                let a = self.fresh("a");
                let bb = self.fresh("b");
                let av = self.expr(&args[0]);
                let bv = self.expr(&args[1]);
                let eq = if *t == Type::Str {
                    format!("rt_str_eq({}, {})", a, bb)
                } else {
                    format!("({} == {})", a, bb)
                };
                format!(
                    "({{ {ct} {a} = {av}; {ct} {bb} = {bv}; if (__builtin_expect(!{eq}, 0)) {{ rt_panic_begin({line}, {col}); fputs(\"assertion `left == right` failed\\n  left: \", stderr); {}; fputs(\"\\n right: \", stderr); {}; rt_panic_end(); }} }})",
                    self.print_arg("stderr", &a, t, None),
                    self.print_arg("stderr", &bb, t, None),
                )
            }
            Builtin::NowNs => "rt_now_ns()".into(),
            Builtin::Exit => format!("rt_exit({})", self.expr(&args[0])),
            Builtin::Drop => {
                let v = self.expr(&args[0]);
                if let Type::Vec(_) = &args[0].ty {
                    let d = self.fresh("d");
                    format!(
                        "({{ {} {} = {}; free({}.ptr); }})",
                        cty(&args[0].ty),
                        d,
                        v,
                        d
                    )
                } else {
                    format!("((void)({}))", v)
                }
            }
            Builtin::ArgsLen => "((int64_t)rt_argc)".into(),
            Builtin::Arg => format!("rt_arg({}, {})", self.expr(&args[0]), line),
            Builtin::BlackBox => {
                let x = self.fresh("bb");
                let v = self.expr(&args[0]);
                format!("({{ {} {x} = {v}; __asm__ volatile(\"\" : \"+m\"({x}) : : \"memory\"); {x}; }})", cty(&e.ty))
            }
            Builtin::VecNew => format!("{}_new()", cty(&e.ty)),
            Builtin::VecWithCap => format!("{}_with_cap({})", cty(&e.ty), self.expr(&args[0])),
            Builtin::VecLit => {
                let ct = cty(&e.ty);
                let v = self.fresh("vl");
                let mut parts = vec![format!("{ct} {v} = {ct}_with_cap({})", args.len())];
                for (i, a) in args.iter().enumerate() {
                    let av = self.expr(a);
                    parts.push(format!("{}.ptr[{}] = {}", v, i, av));
                }
                parts.push(format!("{}.len = {}", v, args.len()));
                parts.push(v);
                format!("({{ {}; }})", parts.join("; "))
            }
            Builtin::VecRepeat => {
                let x = self.expr(&args[0]);
                let n = self.expr(&args[1]);
                format!("{}_repeat({}, (int64_t)({}))", cty(&e.ty), x, n)
            }
            Builtin::VecPush
            | Builtin::VecPop
            | Builtin::VecLen
            | Builtin::VecClear
            | Builtin::VecLast
            | Builtin::VecSwap
            | Builtin::VecClone
            | Builtin::VecTruncate => {
                let vt = Self::vec_of(&args[0].ty);
                let x = cty(&vt);
                let p = self.expr(&args[0]);
                let rest: Vec<String> = args[1..].iter().map(|a| self.expr(a)).collect();
                match b {
                    Builtin::VecPush => format!("{}_push({}, {})", x, p, rest[0]),
                    Builtin::VecPop => format!("{}_pop({}, {})", x, p, line),
                    Builtin::VecLen => format!("(({})->len)", p),
                    Builtin::VecClear => format!("((void)(({})->len = 0))", p),
                    Builtin::VecLast => format!("{}_last({}, {})", x, p, line),
                    Builtin::VecSwap => {
                        format!("{}_swap({}, {}, {}, {})", x, p, rest[0], rest[1], line)
                    }
                    Builtin::VecClone => format!("{}_clone({})", x, p),
                    Builtin::VecTruncate => format!("{}_truncate({}, {})", x, p, rest[0]),
                    _ => unreachable!(),
                }
            }
            Builtin::StrLen => format!("(({}).len)", self.expr(&args[0])),
            Builtin::StrParseI64 => format!("rt_parse_i64({}, {})", self.expr(&args[0]), line),
            Builtin::StrParseF64 => format!("rt_parse_f64({}, {})", self.expr(&args[0]), line),
            Builtin::ArrLen(n) => format!("((int64_t){})", n),
            Builtin::FloatFn(name) => {
                let c = match *name {
                    "abs" => "fabs",
                    "ln" => "log",
                    n => n,
                };
                let suf = if e.ty == Type::F32 { "f" } else { "" };
                format!("{}{}({})", c, suf, self.expr(&args[0]))
            }
            Builtin::FloatBin(name) => {
                let c = match *name {
                    "powf" => "pow",
                    "min" => "fmin",
                    "max" => "fmax",
                    n => n,
                };
                let suf = if e.ty == Type::F32 { "f" } else { "" };
                let a = self.expr(&args[0]);
                let bv = self.expr(&args[1]);
                format!("{}{}({}, {})", c, suf, a, bv)
            }
            Builtin::FloatPowi => {
                let f = if e.ty == Type::F32 {
                    "__builtin_powif"
                } else {
                    "__builtin_powi"
                };
                let a = self.expr(&args[0]);
                let n = self.expr(&args[1]);
                format!("{}({}, (int)({}))", f, a, n)
            }
            Builtin::IntAbs | Builtin::IntMin | Builtin::IntMax | Builtin::IntPow => {
                let ct = cty(&e.ty);
                let a = self.fresh("a");
                let av = self.expr(&args[0]);
                match b {
                    Builtin::IntAbs => {
                        format!("({{ {ct} {a} = {av}; ({ct})({a} < 0 ? 0 - {a} : {a}); }})")
                    }
                    Builtin::IntMin | Builtin::IntMax => {
                        let bb = self.fresh("b");
                        let bv = self.expr(&args[1]);
                        let op = if matches!(b, Builtin::IntMin) {
                            "<"
                        } else {
                            ">"
                        };
                        format!("({{ {ct} {a} = {av}; {ct} {bb} = {bv}; {a} {op} {bb} ? {a} : {bb}; }})")
                    }
                    _ => {
                        let ex = self.fresh("x");
                        let r = self.fresh("r");
                        let bv = self.expr(&args[1]);
                        format!("({{ {ct} {a} = {av}; uint32_t {ex} = {bv}; {ct} {r} = 1; while ({ex}) {{ if ({ex} & 1) {r} = ({ct})({r} * {a}); {a} = ({ct})({a} * {a}); {ex} >>= 1; }} {r}; }})")
                    }
                }
            }
        }
    }
}

fn prelude(opts: &Opts) -> String {
    let file = c_string(opts.file.as_bytes());
    let bounds = if opts.bounds_checks { 1 } else { 0 };
    format!(
        r#"/* Generated by the Rattle compiler. Do not edit. */
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <time.h>
#include <unistd.h>

#define RT_BOUNDS {bounds}
typedef struct {{ const char* p; int64_t len; }} rt_str;
static const char* rt_file = {file};
static int rt_argc;
static char** rt_argv;

__attribute__((cold)) static void rt_panic_begin(int line, int col) {{
    fflush(stdout);
    if (col > 0) fprintf(stderr, "panic at %s:%d:%d: ", rt_file, line, col);
    else fprintf(stderr, "panic at %s:%d: ", rt_file, line);
}}
__attribute__((noreturn, cold)) static void rt_panic_end(void) {{
    fputc('\n', stderr);
    fflush(stderr);
    exit(101);
}}
__attribute__((noreturn, cold, noinline)) static void rt_oob(int64_t i, int64_t n, int line) {{
    rt_panic_begin(line, 0);
    fprintf(stderr, "index out of bounds: the len is %lld but the index is %lld", (long long)n, (long long)i);
    rt_panic_end();
}}
__attribute__((noreturn, cold, noinline)) static void rt_div0(int line) {{
    rt_panic_begin(line, 0);
    fputs("attempt to divide by zero", stderr);
    rt_panic_end();
}}
__attribute__((noreturn, cold, noinline)) static void rt_empty(int line) {{
    rt_panic_begin(line, 0);
    fputs("called pop()/last() on an empty Vec", stderr);
    rt_panic_end();
}}
__attribute__((noreturn)) static void rt_exit(int code) {{
    fflush(stdout);
    exit(code);
}}
#if RT_BOUNDS
static inline int64_t rt_bound(int64_t i, int64_t n, int line) {{
    if (__builtin_expect((uint64_t)i >= (uint64_t)n, 0)) rt_oob(i, n, line);
    return i;
}}
#else
#define rt_bound(i, n, line) (i)
#endif
static void* rt_alloc(size_t n) {{
    void* p = malloc(n ? n : 1);
    if (!p) {{ fputs("out of memory\n", stderr); exit(101); }}
    return p;
}}
static void* rt_calloc(size_t n, size_t s) {{
    void* p = calloc(n ? n : 1, s);
    if (!p) {{ fputs("out of memory\n", stderr); exit(101); }}
    return p;
}}
static void* rt_realloc(void* q, size_t n) {{
    void* p = realloc(q, n);
    if (!p) {{ fputs("out of memory\n", stderr); exit(101); }}
    return p;
}}
static int rt_is_zero(const void* p, size_t n) {{
    const unsigned char* b = (const unsigned char*)p;
    for (size_t i = 0; i < n; i++) if (b[i]) return 0;
    return 1;
}}

#define RT_DIV_S(M, T) \
static inline T rt_div_##M(T a, T b, int line) {{ if (__builtin_expect(b == 0, 0)) rt_div0(line); if (__builtin_expect(b == -1, 0)) return (T)(0 - (uint64_t)a); return a / b; }} \
static inline T rt_rem_##M(T a, T b, int line) {{ if (__builtin_expect(b == 0, 0)) rt_div0(line); if (__builtin_expect(b == -1, 0)) return 0; return a % b; }}
#define RT_DIV_U(M, T) \
static inline T rt_div_##M(T a, T b, int line) {{ if (__builtin_expect(b == 0, 0)) rt_div0(line); return a / b; }} \
static inline T rt_rem_##M(T a, T b, int line) {{ if (__builtin_expect(b == 0, 0)) rt_div0(line); return a % b; }}
RT_DIV_S(i8, int8_t) RT_DIV_S(i16, int16_t) RT_DIV_S(i32, int32_t) RT_DIV_S(i64, int64_t)
RT_DIV_U(u8, uint8_t) RT_DIV_U(u16, uint16_t) RT_DIV_U(u32, uint32_t) RT_DIV_U(u64, uint64_t)

static inline bool rt_str_eq(rt_str a, rt_str b) {{
    return a.len == b.len && (a.len == 0 || memcmp(a.p, b.p, (size_t)a.len) == 0);
}}
static inline uint8_t rt_str_at(rt_str s, int64_t i, int line) {{
    (void)line;
    return (uint8_t)s.p[rt_bound(i, s.len, line)];
}}
static int64_t rt_now_ns(void) {{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}}
static rt_str rt_arg(int64_t i, int line) {{
    (void)line;
    if (i < 0 || i >= rt_argc) rt_oob(i, rt_argc, line);
    rt_str s = {{ rt_argv[i], (int64_t)strlen(rt_argv[i]) }};
    return s;
}}
__attribute__((noreturn, cold, noinline)) static void rt_bad_parse(rt_str s, const char* what, int line) {{
    rt_panic_begin(line, 0);
    fprintf(stderr, "cannot parse \"%.*s\" as %s", (int)s.len, s.p, what);
    rt_panic_end();
}}
static int64_t rt_parse_i64(rt_str s, int line) {{
    int64_t i = 0;
    bool neg = false;
    if (s.len > 0 && (s.p[0] == '-' || s.p[0] == '+')) {{ neg = s.p[0] == '-'; i = 1; }}
    if (i >= s.len) rt_bad_parse(s, "i64", line);
    uint64_t v = 0;
    for (; i < s.len; i++) {{
        char c = s.p[i];
        if (c < '0' || c > '9') rt_bad_parse(s, "i64", line);
        uint64_t nv = v * 10 + (uint64_t)(c - '0');
        if (nv / 10 != v || nv > (uint64_t)INT64_MAX + (neg ? 1 : 0)) rt_bad_parse(s, "i64", line);
        v = nv;
    }}
    return neg ? (int64_t)(0 - v) : (int64_t)v;
}}
static double rt_parse_f64(rt_str s, int line) {{
    char buf[128];
    if (s.len <= 0 || s.len >= (int64_t)sizeof buf) rt_bad_parse(s, "f64", line);
    memcpy(buf, s.p, (size_t)s.len);
    buf[s.len] = 0;
    char* end;
    double v = strtod(buf, &end);
    if (*end) rt_bad_parse(s, "f64", line);
    return v;
}}

static inline void rt_w_lit(FILE* f, const char* p, size_t n) {{ fwrite(p, 1, n, f); }}
static inline void rt_w_str(FILE* f, rt_str s) {{ fwrite(s.p, 1, (size_t)s.len, f); }}
static void rt_w_u64(FILE* f, uint64_t u) {{
    char b[24];
    int n = 24;
    do {{ b[--n] = (char)('0' + u % 10); u /= 10; }} while (u);
    fwrite(b + n, 1, (size_t)(24 - n), f);
}}
static void rt_w_i64(FILE* f, int64_t v) {{
    if (v < 0) {{ fputc('-', f); rt_w_u64(f, (uint64_t)0 - (uint64_t)v); }}
    else rt_w_u64(f, (uint64_t)v);
}}
static inline void rt_w_bool(FILE* f, bool b) {{ if (b) fwrite("true", 1, 4, f); else fwrite("false", 1, 5, f); }}
static void rt_w_fp(FILE* f, double v, int prec) {{ fprintf(f, "%.*f", prec, v); }}
/* Shortest digits that round-trip, printed without an exponent (like Rust's Display). */
static void rt_w_float(FILE* f, double v, int is32) {{
    if (isnan(v)) {{ fputs("NaN", f); return; }}
    if (isinf(v)) {{ fputs(v < 0 ? "-inf" : "inf", f); return; }}
    if (v == 0) {{ fputs(signbit(v) ? "-0" : "0", f); return; }}
    char buf[48];
    for (int p = 1; p <= 17; p++) {{
        snprintf(buf, sizeof buf, "%.*e", p - 1, v);
        if (is32 ? (strtof(buf, 0) == (float)v) : (strtod(buf, 0) == v)) break;
    }}
    char digits[24];
    int nd = 0;
    const char* s = buf;
    bool neg = false;
    if (*s == '-') {{ neg = true; s++; }}
    while (*s && *s != 'e') {{ if (*s != '.') digits[nd++] = *s; s++; }}
    int exp = atoi(s + 1);
    while (nd > 1 && digits[nd - 1] == '0') nd--;
    char out[400];
    int o = 0;
    if (neg) out[o++] = '-';
    if (exp >= 0) {{
        for (int i = 0; i <= exp; i++) out[o++] = i < nd ? digits[i] : '0';
        if (nd > exp + 1) {{ out[o++] = '.'; for (int i = exp + 1; i < nd; i++) out[o++] = digits[i]; }}
    }} else {{
        out[o++] = '0';
        out[o++] = '.';
        for (int i = 0; i < -exp - 1; i++) out[o++] = '0';
        for (int i = 0; i < nd; i++) out[o++] = digits[i];
    }}
    fwrite(out, 1, (size_t)o, f);
}}

"#
    )
}
