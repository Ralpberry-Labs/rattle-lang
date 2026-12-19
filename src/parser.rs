//! Recursive-descent parser with Rust-like precedence.

use crate::ast::*;
use crate::error::{CompileError, Result};
use crate::lexer::{Tok, Token};

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    no_struct: bool,
    pending: Option<Expr>,
}

pub fn parse(toks: Vec<Token>) -> Result<Program> {
    let mut p = Parser {
        toks,
        pos: 0,
        no_struct: false,
        pending: None,
    };
    p.program()
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn peek_at(&self, n: usize) -> &Tok {
        let i = (self.pos + n).min(self.toks.len() - 1);
        &self.toks[i].tok
    }
    fn here(&self) -> (u32, u32) {
        let t = &self.toks[self.pos];
        (t.line, t.col)
    }
    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    fn is_p(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::P(q) if *q == p)
    }
    fn is_p_at(&self, n: usize, p: &str) -> bool {
        matches!(self.peek_at(n), Tok::P(q) if *q == p)
    }
    fn eat_p(&mut self, p: &str) -> bool {
        if self.is_p(p) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn is_kw(&self, k: &str) -> bool {
        matches!(self.peek(), Tok::Kw(q) if *q == k)
    }
    fn eat_kw(&mut self, k: &str) -> bool {
        if self.is_kw(k) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn err<T>(&self, msg: impl Into<String>) -> Result<T> {
        let (l, c) = self.here();
        Err(CompileError::new(msg, l, c))
    }
    fn describe(&self) -> String {
        match self.peek() {
            Tok::Ident(s) => format!("identifier `{}`", s),
            Tok::Kw(k) => format!("keyword `{}`", k),
            Tok::Int(v, _) => format!("number `{}`", v),
            Tok::Float(v, _) => format!("number `{}`", v),
            Tok::Str(_) => "string literal".into(),
            Tok::Char(_) => "char literal".into(),
            Tok::P(p) => format!("`{}`", p),
            Tok::Eof => "end of file".into(),
        }
    }
    fn expect_p(&mut self, p: &str) -> Result<()> {
        if self.eat_p(p) {
            Ok(())
        } else {
            self.err(format!("expected `{}`, found {}", p, self.describe()))
        }
    }
    /// Accepts `>` even when the lexer produced `>>` (as in `Vec<Vec<i64>>`).
    fn expect_close_angle(&mut self) -> Result<()> {
        if self.eat_p(">") {
            return Ok(());
        }
        if self.is_p(">>") {
            self.toks[self.pos].tok = Tok::P(">");
            self.toks[self.pos].col += 1;
            return Ok(());
        }
        if self.is_p(">=") {
            self.toks[self.pos].tok = Tok::P("=");
            return Ok(());
        }
        self.err(format!("expected `>`, found {}", self.describe()))
    }
    fn ident(&mut self) -> Result<String> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.bump();
                Ok(s)
            }
            _ => self.err(format!("expected identifier, found {}", self.describe())),
        }
    }

    // ---------------------------------------------------------------- items

    fn program(&mut self) -> Result<Program> {
        let mut prog = Program::default();
        while !matches!(self.peek(), Tok::Eof) {
            let mut inline = false;
            while self.is_p("#") {
                self.bump();
                self.expect_p("[")?;
                let name = self.ident()?;
                if name == "inline" {
                    inline = true;
                }
                let mut depth = 1;
                while depth > 0 {
                    if matches!(self.peek(), Tok::Eof) {
                        return self.err("unterminated attribute");
                    }
                    if self.is_p("[") {
                        depth += 1;
                    } else if self.is_p("]") {
                        depth -= 1;
                    }
                    self.bump();
                }
            }
            self.eat_kw("pub");
            if self.is_kw("fn") {
                let mut f = self.func(None)?;
                f.inline = inline;
                prog.fns.push(f);
            } else if self.is_kw("struct") {
                prog.structs.push(self.struct_def()?);
            } else if self.is_kw("enum") {
                prog.enums.push(self.enum_def()?);
            } else if self.is_kw("impl") {
                self.impl_block(&mut prog)?;
            } else if self.is_kw("const") {
                prog.consts.push(self.const_def()?);
            } else if matches!(self.peek(), Tok::Ident(s) if s == "use" || s == "mod" || s == "trait")
            {
                return self.err(format!(
                    "{} is not supported yet: Rattle programs are a single file in this version",
                    self.describe()
                ));
            } else {
                return self.err(format!(
                    "expected an item (`fn`, `struct`, `enum`, `impl`, `const`), found {}",
                    self.describe()
                ));
            }
        }
        Ok(prog)
    }

    fn struct_def(&mut self) -> Result<StructDef> {
        let (line, col) = self.here();
        self.bump();
        let name = self.ident()?;
        if self.is_p("<") {
            return self.err("generic structs are not supported yet");
        }
        let mut fields = Vec::new();
        if self.eat_p(";") {
            return Ok(StructDef {
                name,
                fields,
                line,
                col,
            });
        }
        self.expect_p("{")?;
        while !self.is_p("}") {
            self.eat_kw("pub");
            let f = self.ident()?;
            self.expect_p(":")?;
            let t = self.type_expr()?;
            fields.push((f, t));
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p("}")?;
        Ok(StructDef {
            name,
            fields,
            line,
            col,
        })
    }

    fn enum_def(&mut self) -> Result<EnumDef> {
        let (line, col) = self.here();
        self.bump();
        let name = self.ident()?;
        if self.is_p("<") {
            return self.err("generic enums are not supported yet");
        }
        self.expect_p("{")?;
        let mut variants = Vec::new();
        while !self.is_p("}") {
            let v = self.ident()?;
            let mut tys = Vec::new();
            if self.eat_p("(") {
                while !self.is_p(")") {
                    tys.push(self.type_expr()?);
                    if !self.eat_p(",") {
                        break;
                    }
                }
                self.expect_p(")")?;
            } else if self.is_p("{") {
                return self.err("struct-like enum variants are not supported yet; use tuple variants like `V(i64, f64)`");
            }
            variants.push((v, tys));
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p("}")?;
        Ok(EnumDef {
            name,
            variants,
            line,
            col,
        })
    }

    fn impl_block(&mut self, prog: &mut Program) -> Result<()> {
        self.bump();
        let owner = self.ident()?;
        if self.is_kw("for") {
            return self.err("traits are not supported yet");
        }
        self.expect_p("{")?;
        while !self.is_p("}") {
            let mut inline = false;
            while self.is_p("#") {
                self.bump();
                self.expect_p("[")?;
                if self.ident()? == "inline" {
                    inline = true;
                }
                while !self.eat_p("]") {
                    if matches!(self.peek(), Tok::Eof) {
                        return self.err("unterminated attribute");
                    }
                    self.bump();
                }
            }
            self.eat_kw("pub");
            if !self.is_kw("fn") {
                return self.err(format!(
                    "expected `fn` inside impl, found {}",
                    self.describe()
                ));
            }
            let mut f = self.func(Some(owner.clone()))?;
            f.inline = inline;
            prog.fns.push(f);
        }
        self.expect_p("}")?;
        Ok(())
    }

    fn const_def(&mut self) -> Result<ConstDef> {
        let (line, col) = self.here();
        self.bump();
        let name = self.ident()?;
        self.expect_p(":")?;
        let ty = self.type_expr()?;
        self.expect_p("=")?;
        let value = self.expr()?;
        self.expect_p(";")?;
        Ok(ConstDef {
            name,
            ty,
            value,
            line,
            col,
        })
    }

    fn func(&mut self, owner: Option<String>) -> Result<Func> {
        let (line, col) = self.here();
        self.bump(); // fn
        let name = self.ident()?;
        if self.is_p("<") {
            return self.err("generic functions are not supported yet");
        }
        self.expect_p("(")?;
        let mut params = Vec::new();
        let mut self_kind = None;
        let mut self_mut = false;
        // receiver
        if owner.is_some() {
            if self.is_p("&") && matches!(self.peek_at(1), Tok::Kw("self")) {
                self.bump();
                self.bump();
                self_kind = Some(SelfKind::Ref);
            } else if self.is_p("&")
                && matches!(self.peek_at(1), Tok::Kw("mut"))
                && matches!(self.peek_at(2), Tok::Kw("self"))
            {
                self.bump();
                self.bump();
                self.bump();
                self_kind = Some(SelfKind::RefMut);
            } else if self.is_kw("mut") && matches!(self.peek_at(1), Tok::Kw("self")) {
                self.bump();
                self.bump();
                self_kind = Some(SelfKind::Value);
                self_mut = true;
            } else if self.is_kw("self") {
                self.bump();
                self_kind = Some(SelfKind::Value);
            }
            if self_kind.is_some() && !self.is_p(")") {
                self.expect_p(",")?;
            }
        }
        while !self.is_p(")") {
            let (pl, pc) = self.here();
            let mutable = self.eat_kw("mut");
            if self.is_kw("self") {
                return self.err("`self` is only allowed as the first parameter of a method");
            }
            let pname = self.ident()?;
            self.expect_p(":")?;
            let ty = self.type_expr()?;
            params.push(Param {
                name: pname,
                ty,
                mutable,
                cname: String::new(),
                line: pl,
                col: pc,
            });
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p(")")?;
        let ret = if self.eat_p("->") {
            Some(self.type_expr()?)
        } else {
            None
        };
        let body = self.block()?;
        Ok(Func {
            name,
            owner,
            self_kind,
            self_mut,
            params,
            ret,
            body,
            cname: String::new(),
            line,
            col,
            inline: false,
        })
    }

    fn type_expr(&mut self) -> Result<TypeExpr> {
        let (line, col) = self.here();
        if self.eat_p("&") {
            let m = self.eat_kw("mut");
            return Ok(TypeExpr::Ref(m, Box::new(self.type_expr()?)));
        }
        if self.eat_p("&&") {
            let m = self.eat_kw("mut");
            return Ok(TypeExpr::Ref(
                false,
                Box::new(TypeExpr::Ref(m, Box::new(self.type_expr()?))),
            ));
        }
        if self.eat_p("(") {
            self.expect_p(")")?;
            return Ok(TypeExpr::Unit);
        }
        if self.eat_p("[") {
            let elem = self.type_expr()?;
            self.expect_p(";")?;
            let len = match self.peek().clone() {
                Tok::Int(v, _) => {
                    self.bump();
                    Len::Lit(v)
                }
                Tok::Ident(s) => {
                    self.bump();
                    Len::Name(s)
                }
                _ => return self.err("array length must be an integer literal or a const name"),
            };
            self.expect_p("]")?;
            return Ok(TypeExpr::Array(Box::new(elem), len, line, col));
        }
        if self.eat_kw("Self") {
            return Ok(TypeExpr::Named("Self".into(), vec![], line, col));
        }
        let name = self.ident()?;
        let mut args = Vec::new();
        if self.eat_p("<") {
            loop {
                args.push(self.type_expr()?);
                if !self.eat_p(",") {
                    break;
                }
            }
            self.expect_close_angle()?;
        }
        Ok(TypeExpr::Named(name, args, line, col))
    }

    // ----------------------------------------------------------- statements

    fn block(&mut self) -> Result<Block> {
        let (line, col) = self.here();
        self.expect_p("{")?;
        let saved = self.no_struct;
        self.no_struct = false;
        let mut stmts = Vec::new();
        let mut tail = None;
        loop {
            if self.eat_p("}") {
                break;
            }
            if self.eat_p(";") {
                continue;
            }
            if self.is_kw("let") {
                stmts.push(self.let_stmt()?);
                continue;
            }
            if self.is_kw("fn") || self.is_kw("struct") || self.is_kw("enum") || self.is_kw("impl")
            {
                return self.err("nested items are not supported; move this to the top level");
            }
            // As in Rust, a statement that starts with a block-like expression ends at its `}`:
            // `loop { .. }` on one line and `-1` on the next are two statements.
            let starts_block = matches!(
                self.peek(),
                Tok::Kw("if")
                    | Tok::Kw("while")
                    | Tok::Kw("loop")
                    | Tok::Kw("for")
                    | Tok::Kw("match")
                    | Tok::P("{")
            );
            let e = if starts_block {
                let e = self.primary()?;
                if self.is_p(".")
                    || self.is_p("=")
                    || self.bin_op().is_some()
                        && !self.is_p("-")
                        && !self.is_p("*")
                        && !self.is_p("&")
                {
                    // e.g. `match x { .. }.len()` or `if c { a } else { b } + 1`: keep parsing
                    self.continue_expr(e)?
                } else {
                    e
                }
            } else {
                self.expr()?
            };
            if self.eat_p(";") {
                stmts.push(Stmt::Expr(e, true));
            } else if self.is_p("}") {
                self.bump();
                tail = Some(Box::new(e));
                break;
            } else if e.is_block_like() {
                stmts.push(Stmt::Expr(e, false));
            } else {
                return self.err(format!("expected `;` or `}}`, found {}", self.describe()));
            }
        }
        self.no_struct = saved;
        Ok(Block {
            stmts,
            tail,
            line,
            col,
        })
    }

    fn let_stmt(&mut self) -> Result<Stmt> {
        let (line, col) = self.here();
        self.bump();
        let mutable = self.eat_kw("mut");
        let name = if self.eat_p("_") {
            "_".to_string()
        } else {
            self.ident()?
        };
        let ty = if self.eat_p(":") {
            Some(self.type_expr()?)
        } else {
            None
        };
        let init = if self.eat_p("=") {
            Some(self.expr()?)
        } else {
            None
        };
        self.expect_p(";")?;
        Ok(Stmt::Let {
            name,
            mutable,
            ty,
            init,
            cname: String::new(),
            rty: Type::Unknown,
            line,
            col,
        })
    }

    // ---------------------------------------------------------- expressions

    pub fn expr(&mut self) -> Result<Expr> {
        self.assign()
    }

    fn expr_no_struct(&mut self) -> Result<Expr> {
        let saved = self.no_struct;
        self.no_struct = true;
        let r = self.expr();
        self.no_struct = saved;
        r
    }

    fn assign(&mut self) -> Result<Expr> {
        let lhs = self.range()?;
        let (line, col) = self.here();
        let op = match self.peek() {
            Tok::P("=") => None,
            Tok::P("+=") => Some(BinOp::Add),
            Tok::P("-=") => Some(BinOp::Sub),
            Tok::P("*=") => Some(BinOp::Mul),
            Tok::P("/=") => Some(BinOp::Div),
            Tok::P("%=") => Some(BinOp::Rem),
            Tok::P("&=") => Some(BinOp::BitAnd),
            Tok::P("|=") => Some(BinOp::BitOr),
            Tok::P("^=") => Some(BinOp::BitXor),
            Tok::P("<<=") => Some(BinOp::Shl),
            Tok::P(">>=") => Some(BinOp::Shr),
            _ => return Ok(lhs),
        };
        self.bump();
        let rhs = self.assign()?;
        Ok(Expr::new(
            ExprKind::Assign(op, Box::new(lhs), Box::new(rhs)),
            line,
            col,
        ))
    }

    fn range(&mut self) -> Result<Expr> {
        let lhs = self.binary(1)?;
        let (line, col) = self.here();
        let incl = if self.is_p("..") {
            false
        } else if self.is_p("..=") {
            true
        } else {
            return Ok(lhs);
        };
        self.bump();
        let rhs = self.binary(1)?;
        Ok(Expr::new(
            ExprKind::Range(Box::new(lhs), Box::new(rhs), incl, false),
            line,
            col,
        ))
    }

    fn bin_op(&self) -> Option<(BinOp, u8)> {
        Some(match self.peek() {
            Tok::P("||") => (BinOp::Or, 1),
            Tok::P("&&") => (BinOp::And, 2),
            Tok::P("==") => (BinOp::Eq, 3),
            Tok::P("!=") => (BinOp::Ne, 3),
            Tok::P("<") => (BinOp::Lt, 3),
            Tok::P("<=") => (BinOp::Le, 3),
            Tok::P(">") => (BinOp::Gt, 3),
            Tok::P(">=") => (BinOp::Ge, 3),
            Tok::P("|") => (BinOp::BitOr, 4),
            Tok::P("^") => (BinOp::BitXor, 5),
            Tok::P("&") => (BinOp::BitAnd, 6),
            Tok::P("<<") => (BinOp::Shl, 7),
            Tok::P(">>") => (BinOp::Shr, 7),
            Tok::P("+") => (BinOp::Add, 8),
            Tok::P("-") => (BinOp::Sub, 8),
            Tok::P("*") => (BinOp::Mul, 9),
            Tok::P("/") => (BinOp::Div, 9),
            Tok::P("%") => (BinOp::Rem, 9),
            _ => return None,
        })
    }

    fn binary(&mut self, min: u8) -> Result<Expr> {
        let mut lhs = self.cast()?;
        while let Some((op, prec)) = self.bin_op() {
            if prec < min {
                break;
            }
            let (line, col) = self.here();
            self.bump();
            let rhs = self.binary(prec + 1)?;
            if op.is_cmp() {
                if let Some((op2, p2)) = self.bin_op() {
                    if p2 == 3 && op2.is_cmp() {
                        return self.err("comparison operators cannot be chained; use `&&`");
                    }
                }
            }
            lhs = Expr::new(
                ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)),
                line,
                col,
            );
        }
        Ok(lhs)
    }

    fn cast(&mut self) -> Result<Expr> {
        let mut e = self.unary()?;
        while self.is_kw("as") {
            let (line, col) = self.here();
            self.bump();
            let t = self.type_expr()?;
            e = Expr::new(ExprKind::Cast(Box::new(e), t), line, col);
        }
        Ok(e)
    }

    fn unary(&mut self) -> Result<Expr> {
        let (line, col) = self.here();
        if self.eat_p("-") {
            let e = self.unary()?;
            return Ok(Expr::new(
                ExprKind::Unary(UnOp::Neg, Box::new(e)),
                line,
                col,
            ));
        }
        if self.eat_p("!") {
            let e = self.unary()?;
            return Ok(Expr::new(
                ExprKind::Unary(UnOp::Not, Box::new(e)),
                line,
                col,
            ));
        }
        if self.eat_p("*") {
            let e = self.unary()?;
            return Ok(Expr::new(ExprKind::Deref(Box::new(e)), line, col));
        }
        if self.eat_p("&") {
            let m = self.eat_kw("mut");
            let e = self.unary()?;
            return Ok(Expr::new(ExprKind::AddrOf(m, Box::new(e)), line, col));
        }
        if self.eat_p("&&") {
            let m = self.eat_kw("mut");
            let e = self.unary()?;
            let inner = Expr::new(ExprKind::AddrOf(m, Box::new(e)), line, col);
            return Ok(Expr::new(
                ExprKind::AddrOf(false, Box::new(inner)),
                line,
                col,
            ));
        }
        self.postfix()
    }

    fn call_args(&mut self, close: &str) -> Result<Vec<Expr>> {
        let saved = self.no_struct;
        self.no_struct = false;
        let mut args = Vec::new();
        while !self.is_p(close) {
            args.push(self.expr()?);
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p(close)?;
        self.no_struct = saved;
        Ok(args)
    }

    /// Continues parsing an expression whose first primary was already parsed.
    fn continue_expr(&mut self, first: Expr) -> Result<Expr> {
        self.pending = Some(first);
        self.expr()
    }

    fn postfix(&mut self) -> Result<Expr> {
        let mut e = match self.pending.take() {
            Some(e) => e,
            None => self.primary()?,
        };
        loop {
            let (line, col) = self.here();
            if self.eat_p(".") {
                let name = match self.peek().clone() {
                    Tok::Ident(s) => {
                        self.bump();
                        s
                    }
                    Tok::Int(..) => return self.err("tuples are not supported yet"),
                    _ => {
                        return self.err(format!(
                            "expected field or method name, found {}",
                            self.describe()
                        ))
                    }
                };
                if self.eat_p("(") {
                    let args = self.call_args(")")?;
                    e = Expr::new(ExprKind::MethodCall(Box::new(e), name, args), line, col);
                } else {
                    e = Expr::new(ExprKind::Field(Box::new(e), name), line, col);
                }
            } else if self.is_p("(") {
                self.bump();
                let args = self.call_args(")")?;
                e = Expr::new(ExprKind::Call(Box::new(e), args), line, col);
            } else if self.is_p("[") {
                self.bump();
                let saved = self.no_struct;
                self.no_struct = false;
                let idx = self.expr()?;
                self.no_struct = saved;
                self.expect_p("]")?;
                e = Expr::new(ExprKind::Index(Box::new(e), Box::new(idx)), line, col);
            } else if self.is_p("?") {
                return self.err("the `?` operator is not supported yet");
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn primary(&mut self) -> Result<Expr> {
        let (line, col) = self.here();
        let t = self.peek().clone();
        let mk = |k| Ok(Expr::new(k, line, col));
        match t {
            Tok::Int(v, s) => {
                self.bump();
                mk(ExprKind::Int(v, s))
            }
            Tok::Float(v, s) => {
                self.bump();
                mk(ExprKind::Float(v, s))
            }
            Tok::Str(s) => {
                self.bump();
                mk(ExprKind::Str(s))
            }
            Tok::Char(c) => {
                self.bump();
                mk(ExprKind::Char(c))
            }
            Tok::Kw("true") => {
                self.bump();
                mk(ExprKind::Bool(true))
            }
            Tok::Kw("false") => {
                self.bump();
                mk(ExprKind::Bool(false))
            }
            Tok::P("(") => {
                self.bump();
                if self.eat_p(")") {
                    return mk(ExprKind::UnitLit);
                }
                let saved = self.no_struct;
                self.no_struct = false;
                let e = self.expr()?;
                self.no_struct = saved;
                if self.is_p(",") {
                    return self.err("tuples are not supported yet");
                }
                self.expect_p(")")?;
                Ok(e)
            }
            Tok::P("[") => {
                self.bump();
                let saved = self.no_struct;
                self.no_struct = false;
                if self.eat_p("]") {
                    self.no_struct = saved;
                    return self.err("empty array literals need a type; use `[0; N]`");
                }
                let first = self.expr()?;
                let r = if self.eat_p(";") {
                    let len =
                        match self.peek().clone() {
                            Tok::Int(v, _) => {
                                self.bump();
                                Len::Lit(v)
                            }
                            Tok::Ident(s) => {
                                self.bump();
                                Len::Name(s)
                            }
                            _ => return self.err(
                                "array repeat length must be an integer literal or a const name",
                            ),
                        };
                    self.expect_p("]")?;
                    ExprKind::ArrayRepeat(Box::new(first), len)
                } else {
                    let mut items = vec![first];
                    while self.eat_p(",") {
                        if self.is_p("]") {
                            break;
                        }
                        items.push(self.expr()?);
                    }
                    self.expect_p("]")?;
                    ExprKind::ArrayLit(items)
                };
                self.no_struct = saved;
                mk(r)
            }
            Tok::P("{") => {
                let b = self.block()?;
                mk(ExprKind::Block(b))
            }
            Tok::Kw("if") => self.if_expr(),
            Tok::Kw("while") => {
                self.bump();
                let c = self.expr_no_struct()?;
                let b = self.block()?;
                mk(ExprKind::While(Box::new(c), b))
            }
            Tok::Kw("loop") => {
                self.bump();
                let b = self.block()?;
                mk(ExprKind::Loop(b))
            }
            Tok::Kw("for") => {
                self.bump();
                let name = if self.eat_p("_") {
                    "_".to_string()
                } else {
                    self.ident()?
                };
                if !self.eat_kw("in") {
                    return self.err("expected `in`");
                }
                let it = self.expr_no_struct()?;
                let b = self.block()?;
                mk(ExprKind::For(name, String::new(), Box::new(it), b))
            }
            Tok::Kw("match") => self.match_expr(),
            Tok::Kw("break") => {
                self.bump();
                mk(ExprKind::Break)
            }
            Tok::Kw("continue") => {
                self.bump();
                mk(ExprKind::Continue)
            }
            Tok::Kw("return") => {
                self.bump();
                if self.is_p(";") || self.is_p("}") || self.is_p(",") {
                    mk(ExprKind::Return(None))
                } else {
                    let e = self.expr()?;
                    mk(ExprKind::Return(Some(Box::new(e))))
                }
            }
            Tok::Kw("self") => {
                self.bump();
                mk(ExprKind::Path(vec!["self".into()]))
            }
            Tok::Ident(_) | Tok::Kw("Self") => self.path_expr(),
            _ => self.err(format!("expected expression, found {}", self.describe())),
        }
    }

    fn path_expr(&mut self) -> Result<Expr> {
        let (line, col) = self.here();
        let first = if self.eat_kw("Self") {
            "Self".to_string()
        } else {
            self.ident()?
        };
        // macros: name!(...) / vec![...]
        if self.is_p("!") && (self.is_p_at(1, "(") || self.is_p_at(1, "[")) {
            self.bump();
            if first == "vec" {
                self.expect_p("[")?;
                let saved = self.no_struct;
                self.no_struct = false;
                if self.eat_p("]") {
                    self.no_struct = saved;
                    return Ok(Expr::new(ExprKind::Macro("vec".into(), vec![]), line, col));
                }
                let first_e = self.expr()?;
                let r = if self.eat_p(";") {
                    let n = self.expr()?;
                    self.expect_p("]")?;
                    ExprKind::Macro("vec_repeat".into(), vec![first_e, n])
                } else {
                    let mut items = vec![first_e];
                    while self.eat_p(",") {
                        if self.is_p("]") {
                            break;
                        }
                        items.push(self.expr()?);
                    }
                    self.expect_p("]")?;
                    ExprKind::Macro("vec".into(), items)
                };
                self.no_struct = saved;
                return Ok(Expr::new(r, line, col));
            }
            self.expect_p("(")?;
            let args = self.call_args(")")?;
            return Ok(Expr::new(ExprKind::Macro(first, args), line, col));
        }
        let mut segs = vec![first];
        while self.is_p("::") {
            self.bump();
            if self.is_p("<") {
                // turbofish: Vec::<i64>::new()
                self.bump();
                let mut depth = 1;
                let mut txt = String::from("<");
                while depth > 0 {
                    match self.peek().clone() {
                        Tok::P("<") => depth += 1,
                        Tok::P(">") => depth -= 1,
                        Tok::P(">>") => depth -= 2,
                        Tok::Eof => return self.err("unterminated turbofish"),
                        _ => {}
                    }
                    txt += &tok_text(self.peek());
                    self.bump();
                }
                let last = segs.pop().unwrap();
                segs.push(format!("{}{}", last, txt));
                continue;
            }
            segs.push(self.ident()?);
        }
        let last = segs.last().unwrap();
        let upper = last
            .chars()
            .next()
            .map(|c| c.is_ascii_uppercase())
            .unwrap_or(false);
        if self.is_p("{") && !self.no_struct && upper {
            self.bump();
            let name = segs.join("::");
            let mut fields = Vec::new();
            while !self.is_p("}") {
                let (fl, fc) = self.here();
                let f = self.ident()?;
                let v = if self.eat_p(":") {
                    self.expr()?
                } else {
                    Expr::new(ExprKind::Path(vec![f.clone()]), fl, fc)
                };
                fields.push((f, v));
                if !self.eat_p(",") {
                    break;
                }
            }
            self.expect_p("}")?;
            return Ok(Expr::new(ExprKind::StructLit(name, fields), line, col));
        }
        Ok(Expr::new(ExprKind::Path(segs), line, col))
    }

    fn if_expr(&mut self) -> Result<Expr> {
        let (line, col) = self.here();
        self.bump();
        if self.is_kw("let") {
            return self.err("`if let` is not supported yet; use `match`");
        }
        let c = self.expr_no_struct()?;
        let then = self.block()?;
        let els = if self.eat_kw("else") {
            if self.is_kw("if") {
                Some(Box::new(self.if_expr()?))
            } else {
                let (bl, bc) = self.here();
                let b = self.block()?;
                Some(Box::new(Expr::new(ExprKind::Block(b), bl, bc)))
            }
        } else {
            None
        };
        Ok(Expr::new(ExprKind::If(Box::new(c), then, els), line, col))
    }

    fn match_expr(&mut self) -> Result<Expr> {
        let (line, col) = self.here();
        self.bump();
        let scrut = self.expr_no_struct()?;
        self.expect_p("{")?;
        let saved = self.no_struct;
        self.no_struct = false;
        let mut arms = Vec::new();
        while !self.is_p("}") {
            let pat = self.pattern()?;
            let guard = if self.eat_kw("if") {
                Some(self.expr()?)
            } else {
                None
            };
            self.expect_p("=>")?;
            let body = self.expr()?;
            let block_like = body.is_block_like();
            arms.push(Arm { pat, guard, body });
            if !self.eat_p(",") && !block_like && !self.is_p("}") {
                return self.err(format!(
                    "expected `,` after match arm, found {}",
                    self.describe()
                ));
            }
        }
        self.expect_p("}")?;
        self.no_struct = saved;
        Ok(Expr::new(ExprKind::Match(Box::new(scrut), arms), line, col))
    }

    fn pattern(&mut self) -> Result<Pattern> {
        let (line, col) = self.here();
        self.eat_p("|");
        let first = self.pattern_one()?;
        if !self.is_p("|") {
            return Ok(first);
        }
        let mut alts = vec![first];
        while self.eat_p("|") {
            alts.push(self.pattern_one()?);
        }
        Ok(Pattern {
            kind: PatKind::Or(alts),
            line,
            col,
            ty: Type::Unknown,
        })
    }

    fn pat_int(&mut self) -> Result<Option<i128>> {
        let neg = if self.is_p("-") && matches!(self.peek_at(1), Tok::Int(..)) {
            self.bump();
            true
        } else {
            false
        };
        match self.peek().clone() {
            Tok::Int(v, _) => {
                self.bump();
                Ok(Some(if neg { -(v as i128) } else { v as i128 }))
            }
            Tok::Char(c) => {
                self.bump();
                Ok(Some(c as i128))
            }
            _ => Ok(None),
        }
    }

    fn pattern_one(&mut self) -> Result<Pattern> {
        let (line, col) = self.here();
        let mk = |k| {
            Ok(Pattern {
                kind: k,
                line,
                col,
                ty: Type::Unknown,
            })
        };
        if self.eat_p("_") {
            return mk(PatKind::Wild);
        }
        if self.eat_kw("true") {
            return mk(PatKind::Bool(true));
        }
        if self.eat_kw("false") {
            return mk(PatKind::Bool(false));
        }
        if let Some(v) = self.pat_int()? {
            if self.is_p("..=") || self.is_p("..") {
                let incl = self.is_p("..=");
                self.bump();
                let hi = match self.pat_int()? {
                    Some(h) => h,
                    None => return self.err("expected integer at end of range pattern"),
                };
                return mk(PatKind::Range(v, hi, incl));
            }
            return mk(PatKind::Int(v));
        }
        let mut segs = vec![if self.eat_kw("Self") {
            "Self".to_string()
        } else {
            self.ident()?
        }];
        while self.eat_p("::") {
            segs.push(self.ident()?);
        }
        let mut subs = Vec::new();
        let has_parens = self.eat_p("(");
        if has_parens {
            while !self.is_p(")") {
                let (sl, sc) = self.here();
                if self.eat_p("..") {
                    subs.push(Pattern {
                        kind: PatKind::Rest,
                        line: sl,
                        col: sc,
                        ty: Type::Unknown,
                    });
                } else if self.eat_p("_") {
                    subs.push(Pattern {
                        kind: PatKind::Wild,
                        line: sl,
                        col: sc,
                        ty: Type::Unknown,
                    });
                } else {
                    let n = self.ident()?;
                    subs.push(Pattern {
                        kind: PatKind::Bind(n, String::new()),
                        line: sl,
                        col: sc,
                        ty: Type::Unknown,
                    });
                }
                if !self.eat_p(",") {
                    break;
                }
            }
            self.expect_p(")")?;
        }
        if segs.len() == 1 && !has_parens {
            return mk(PatKind::Bind(segs.pop().unwrap(), String::new()));
        }
        mk(PatKind::Variant(segs, subs, 0))
    }
}

pub fn parse_type_text(text: &str, line: u32, col: u32) -> Result<TypeExpr> {
    let toks = crate::lexer::lex(text).map_err(|e| CompileError::new(e.msg, line, col))?;
    let mut p = Parser {
        toks,
        pos: 0,
        no_struct: false,
        pending: None,
    };
    let t = p
        .type_expr()
        .map_err(|e| CompileError::new(e.msg, line, col))?;
    if !matches!(p.peek(), Tok::Eof) {
        return Err(CompileError::new("bad type in turbofish", line, col));
    }
    Ok(t)
}

fn tok_text(t: &Tok) -> String {
    match t {
        Tok::Ident(s) => s.clone(),
        Tok::Kw(k) => k.to_string(),
        Tok::P(p) => p.to_string(),
        Tok::Int(v, _) => v.to_string(),
        _ => String::new(),
    }
}
