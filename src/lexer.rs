//! Turns Rattle source text into tokens.

use crate::error::{CompileError, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    Kw(&'static str),
    Int(u64, Option<String>),
    Float(f64, Option<String>),
    Str(Vec<u8>),
    Char(u8),
    P(&'static str),
    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
    pub col: u32,
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "if", "else", "while", "loop", "for", "in", "break", "continue", "return",
    "struct", "enum", "impl", "match", "true", "false", "as", "const", "self", "Self", "pub",
];

const PUNCT: &[&str] = &[
    "..=", "<<=", ">>=", "::", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=",
    "/=", "%=", "&=", "|=", "^=", "<<", ">>", "..", "+", "-", "*", "/", "%", "=", "<", ">", "!",
    "&", "|", "^", "(", ")", "{", "}", "[", "]", ",", ";", ":", ".", "#", "?", "@", "_",
];

pub fn lex(src: &str) -> Result<Vec<Token>> {
    let b = src.as_bytes();
    let mut i = 0usize;
    let mut line = 1u32;
    let mut col = 1u32;
    let mut out = Vec::new();

    macro_rules! adv {
        () => {{
            if b[i] == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
            i += 1;
        }};
    }

    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            adv!();
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                adv!();
            }
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let (sl, sc) = (line, col);
            let mut depth = 0;
            loop {
                if i + 1 >= b.len() {
                    return Err(CompileError::new("unterminated block comment", sl, sc));
                }
                if b[i] == b'/' && b[i + 1] == b'*' {
                    depth += 1;
                    adv!();
                    adv!();
                } else if b[i] == b'*' && b[i + 1] == b'/' {
                    depth -= 1;
                    adv!();
                    adv!();
                    if depth == 0 {
                        break;
                    }
                } else {
                    adv!();
                }
            }
            continue;
        }
        let (tl, tc) = (line, col);
        let push = |out: &mut Vec<Token>, tok: Tok| {
            out.push(Token {
                tok,
                line: tl,
                col: tc,
            })
        };

        if c.is_ascii_alphabetic()
            || (c == b'_'
                && i + 1 < b.len()
                && (b[i + 1].is_ascii_alphanumeric() || b[i + 1] == b'_'))
        {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                adv!();
            }
            let word = &src[s..i];
            match KEYWORDS.iter().find(|k| **k == word) {
                Some(k) => push(&mut out, Tok::Kw(k)),
                None => push(&mut out, Tok::Ident(word.to_string())),
            }
            continue;
        }

        if c.is_ascii_digit() {
            let mut radix = 10;
            if c == b'0' && i + 1 < b.len() && matches!(b[i + 1], b'x' | b'b' | b'o') {
                radix = match b[i + 1] {
                    b'x' => 16,
                    b'b' => 2,
                    _ => 8,
                };
                adv!();
                adv!();
            }
            let mut digits = String::new();
            let mut is_float = false;
            while i < b.len() {
                let d = b[i];
                if d == b'_' {
                    adv!();
                } else if (d as char).is_digit(radix) {
                    digits.push(d as char);
                    adv!();
                } else if radix == 10
                    && d == b'.'
                    && !is_float
                    && i + 1 < b.len()
                    && b[i + 1].is_ascii_digit()
                {
                    is_float = true;
                    digits.push('.');
                    adv!();
                } else if radix == 10
                    && (d == b'e' || d == b'E')
                    && i + 1 < b.len()
                    && (b[i + 1].is_ascii_digit()
                        || ((b[i + 1] == b'-' || b[i + 1] == b'+')
                            && i + 2 < b.len()
                            && b[i + 2].is_ascii_digit()))
                {
                    is_float = true;
                    digits.push('e');
                    adv!();
                    if b[i] == b'-' || b[i] == b'+' {
                        digits.push(b[i] as char);
                        adv!();
                    }
                } else {
                    break;
                }
            }
            let mut suffix = None;
            if i < b.len() && (b[i].is_ascii_alphabetic()) {
                let s = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    adv!();
                }
                let suf = &src[s..i];
                const OK: &[&str] = &[
                    "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "usize", "isize", "f32",
                    "f64",
                ];
                if !OK.contains(&suf) {
                    return Err(CompileError::new(
                        format!("invalid number suffix `{}`", suf),
                        tl,
                        tc,
                    ));
                }
                if suf.starts_with('f') {
                    is_float = true;
                }
                suffix = Some(suf.to_string());
            }
            if is_float {
                if radix != 10 {
                    return Err(CompileError::new("float literals must be decimal", tl, tc));
                }
                let v: f64 = digits
                    .parse()
                    .map_err(|_| CompileError::new("invalid float literal", tl, tc))?;
                push(&mut out, Tok::Float(v, suffix));
            } else {
                let v = u64::from_str_radix(&digits, radix)
                    .map_err(|_| CompileError::new("integer literal too large", tl, tc))?;
                push(&mut out, Tok::Int(v, suffix));
            }
            continue;
        }

        if c == b'"' {
            adv!();
            let mut s = Vec::new();
            loop {
                if i >= b.len() {
                    return Err(CompileError::new("unterminated string literal", tl, tc));
                }
                let d = b[i];
                if d == b'"' {
                    adv!();
                    break;
                }
                if d == b'\\' {
                    adv!();
                    let (el, ec) = (line, col);
                    let e = read_escape(b, &mut i).map_err(|m| CompileError::new(m, el, ec))?;
                    col += 1;
                    s.extend_from_slice(&e);
                    continue;
                }
                s.push(d);
                adv!();
            }
            push(&mut out, Tok::Str(s));
            continue;
        }

        if c == b'\'' {
            adv!();
            if i >= b.len() {
                return Err(CompileError::new("unterminated char literal", tl, tc));
            }
            let v = if b[i] == b'\\' {
                adv!();
                let e = read_escape(b, &mut i).map_err(|m| CompileError::new(m, tl, tc))?;
                if e.len() != 1 {
                    return Err(CompileError::new(
                        "char literals must be a single byte (ASCII)",
                        tl,
                        tc,
                    ));
                }
                e[0]
            } else {
                if b[i] >= 0x80 {
                    return Err(CompileError::new(
                        "char literals must be ASCII (they are u8)",
                        tl,
                        tc,
                    ));
                }
                let v = b[i];
                adv!();
                v
            };
            if i >= b.len() || b[i] != b'\'' {
                return Err(CompileError::new("unterminated char literal", tl, tc));
            }
            adv!();
            push(&mut out, Tok::Char(v));
            continue;
        }

        let rest = &src[i..];
        match PUNCT.iter().find(|p| rest.starts_with(**p)) {
            Some(p) => {
                for _ in 0..p.len() {
                    adv!();
                }
                push(&mut out, Tok::P(p));
            }
            None => {
                let ch = rest.chars().next().unwrap();
                return Err(CompileError::new(
                    format!("unexpected character `{}`", ch),
                    tl,
                    tc,
                ));
            }
        }
    }
    out.push(Token {
        tok: Tok::Eof,
        line,
        col,
    });
    Ok(out)
}

fn read_escape(b: &[u8], i: &mut usize) -> std::result::Result<Vec<u8>, String> {
    if *i >= b.len() {
        return Err("unterminated escape".into());
    }
    let c = b[*i];
    *i += 1;
    Ok(match c {
        b'n' => vec![b'\n'],
        b't' => vec![b'\t'],
        b'r' => vec![b'\r'],
        b'0' => vec![0],
        b'\\' => vec![b'\\'],
        b'"' => vec![b'"'],
        b'\'' => vec![b'\''],
        b'x' => {
            if *i + 2 > b.len() {
                return Err("bad \\x escape".into());
            }
            let h = std::str::from_utf8(&b[*i..*i + 2]).map_err(|_| "bad \\x escape")?;
            let v = u8::from_str_radix(h, 16).map_err(|_| "bad \\x escape")?;
            *i += 2;
            vec![v]
        }
        b'u' => {
            if *i >= b.len() || b[*i] != b'{' {
                return Err("expected `{` after \\u".into());
            }
            *i += 1;
            let s = *i;
            while *i < b.len() && b[*i] != b'}' {
                *i += 1;
            }
            let h = std::str::from_utf8(&b[s..*i]).map_err(|_| "bad \\u escape")?;
            *i += 1;
            let v = u32::from_str_radix(h, 16).map_err(|_| "bad \\u escape")?;
            let ch = char::from_u32(v).ok_or("invalid unicode scalar")?;
            let mut buf = [0u8; 4];
            ch.encode_utf8(&mut buf).as_bytes().to_vec()
        }
        _ => return Err(format!("unknown escape `\\{}`", c as char)),
    })
}
