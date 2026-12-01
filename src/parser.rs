//! Tokenizer and recursive-descent parser. Errors carry the byte offset of the offending token.

use crate::ast::*;
use crate::error::{Error, Result};
use crate::value::{ColType, Value};

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String), // bare word (keyword or identifier), original case kept
    Quoted(String), // "x" or `x`
    Int(i64),
    Real(f64),
    Str(String),
    Blob(Vec<u8>),
    Param(Option<usize>),
    Sym(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    pos: usize,
}

fn perr<T>(pos: usize, msg: impl Into<String>) -> Result<T> {
    Err(Error::Parse { pos, msg: msg.into() })
}

fn lex(src: &str) -> Result<Vec<Token>> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        let start = i;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 >= b.len() {
                return perr(start, "unterminated comment");
            }
            i += 2;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            // X'..' blob literal
            if (c == b'x' || c == b'X') && b.get(i + 1) == Some(&b'\'') {
                let mut j = i + 2;
                let mut hex = String::new();
                while j < b.len() && b[j] != b'\'' {
                    hex.push(b[j] as char);
                    j += 1;
                }
                if j >= b.len() {
                    return perr(start, "unterminated blob literal");
                }
                if hex.len() % 2 != 0 || !hex.bytes().all(|x| x.is_ascii_hexdigit()) {
                    return perr(start, "invalid blob literal");
                }
                let bytes = (0..hex.len() / 2).map(|k| u8::from_str_radix(&hex[2 * k..2 * k + 2], 16).unwrap()).collect();
                out.push(Token { tok: Tok::Blob(bytes), pos: start });
                i = j + 1;
                continue;
            }
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Token { tok: Tok::Ident(src[start..i].to_string()), pos: start });
            continue;
        }
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(|x| x.is_ascii_digit())) {
            let mut real = false;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i < b.len() && b[i] == b'.' {
                real = true;
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                let mut j = i + 1;
                if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                    j += 1;
                }
                if j < b.len() && b[j].is_ascii_digit() {
                    while j < b.len() && b[j].is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                    real = true;
                }
            }
            let text = &src[start..i];
            let tok = if real {
                Tok::Real(text.parse().map_err(|_| Error::Parse { pos: start, msg: "bad number".into() })?)
            } else {
                match text.parse::<i64>() {
                    Ok(v) => Tok::Int(v),
                    Err(_) => Tok::Real(text.parse().map_err(|_| Error::Parse { pos: start, msg: "bad number".into() })?),
                }
            };
            out.push(Token { tok, pos: start });
            continue;
        }
        match c {
            b'\'' => {
                let mut s = Vec::new();
                i += 1;
                loop {
                    if i >= b.len() {
                        return perr(start, "unterminated string");
                    }
                    if b[i] == b'\'' {
                        if b.get(i + 1) == Some(&b'\'') {
                            s.push(b'\'');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    s.push(b[i]);
                    i += 1;
                }
                out.push(Token { tok: Tok::Str(String::from_utf8_lossy(&s).into_owned()), pos: start });
            }
            b'"' | b'`' => {
                let q = c;
                i += 1;
                let s0 = i;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                if i >= b.len() {
                    return perr(start, "unterminated quoted identifier");
                }
                out.push(Token { tok: Tok::Quoted(src[s0..i].to_string()), pos: start });
                i += 1;
            }
            b'?' => {
                i += 1;
                let s0 = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                let n = if i > s0 { Some(src[s0..i].parse::<usize>().unwrap()) } else { None };
                out.push(Token { tok: Tok::Param(n), pos: start });
            }
            _ => {
                let two = if i + 1 < b.len() { &src[i..i + 2] } else { "" };
                let sym2: Option<&'static str> = match two {
                    "<=" => Some("<="),
                    ">=" => Some(">="),
                    "<>" => Some("<>"),
                    "!=" => Some("!="),
                    "==" => Some("=="),
                    "||" => Some("||"),
                    _ => None,
                };
                if let Some(s) = sym2 {
                    out.push(Token { tok: Tok::Sym(s), pos: start });
                    i += 2;
                    continue;
                }
                let sym1: Option<&'static str> = match c {
                    b'(' => Some("("),
                    b')' => Some(")"),
                    b',' => Some(","),
                    b';' => Some(";"),
                    b'*' => Some("*"),
                    b'+' => Some("+"),
                    b'-' => Some("-"),
                    b'/' => Some("/"),
                    b'%' => Some("%"),
                    b'=' => Some("="),
                    b'<' => Some("<"),
                    b'>' => Some(">"),
                    b'.' => Some("."),
                    _ => None,
                };
                match sym1 {
                    Some(s) => {
                        out.push(Token { tok: Tok::Sym(s), pos: start });
                        i += 1;
                    }
                    None => return perr(start, format!("unexpected character '{}'", src[i..].chars().next().unwrap())),
                }
            }
        }
    }
    out.push(Token { tok: Tok::Eof, pos: src.len() });
    Ok(out)
}

/// Words that cannot be used as bare identifiers / implicit aliases.
const RESERVED: &[&str] = &[
    "select", "from", "where", "group", "having", "order", "limit", "offset", "join", "inner", "left", "right", "full", "cross", "outer", "on", "and", "or", "not", "as", "union", "intersect", "except", "values", "set", "into", "by", "is", "in", "like", "between", "case", "when", "then", "else", "end", "null", "distinct", "natural", "using", "window",
];

struct Parser {
    src: String,
    toks: Vec<Token>,
    i: usize,
    nparams: usize,
}

pub fn parse(sql: &str) -> Result<Vec<Stmt>> {
    let mut p = Parser { src: sql.to_string(), toks: lex(sql)?, i: 0, nparams: 0 };
    let mut out = Vec::new();
    loop {
        while p.eat_sym(";") {}
        if p.peek() == &Tok::Eof {
            break;
        }
        out.push(p.statement()?);
        if p.peek() != &Tok::Eof && !p.eat_sym(";") {
            return p.err_here("expected ';' or end of statement");
        }
    }
    Ok(out)
}

/// Parse exactly one statement.
pub fn parse_one(sql: &str) -> Result<Stmt> {
    let mut v = parse(sql)?;
    match v.len() {
        1 => Ok(v.pop().unwrap()),
        0 => perr(0, "empty statement"),
        _ => perr(0, "expected a single statement"),
    }
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].tok
    }
    fn pos(&self) -> usize {
        self.toks[self.i].pos
    }
    fn bump(&mut self) -> Tok {
        let t = self.toks[self.i].tok.clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }
    fn err_here<T>(&self, msg: &str) -> Result<T> {
        perr(self.pos(), format!("{msg}, found {}", self.describe()))
    }
    fn describe(&self) -> String {
        match self.peek() {
            Tok::Eof => "end of input".into(),
            Tok::Ident(s) | Tok::Quoted(s) => format!("'{s}'"),
            Tok::Int(i) => format!("'{i}'"),
            Tok::Real(r) => format!("'{r}'"),
            Tok::Str(s) => format!("string '{s}'"),
            Tok::Blob(_) => "blob literal".into(),
            Tok::Param(_) => "'?'".into(),
            Tok::Sym(s) => format!("'{s}'"),
        }
    }

    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s.eq_ignore_ascii_case(kw))
    }
    fn is_kw_at(&self, off: usize, kw: &str) -> bool {
        matches!(self.toks.get(self.i + off).map(|t| &t.tok), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case(kw))
    }
    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(kw) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn expect_kw(&mut self, kw: &str) -> Result<()> {
        if self.eat_kw(kw) {
            Ok(())
        } else {
            self.err_here(&format!("expected {}", kw.to_uppercase()))
        }
    }
    fn eat_sym(&mut self, s: &str) -> bool {
        if matches!(self.peek(), Tok::Sym(x) if *x == s) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn expect_sym(&mut self, s: &str) -> Result<()> {
        if self.eat_sym(s) {
            Ok(())
        } else {
            self.err_here(&format!("expected '{s}'"))
        }
    }

    fn ident(&mut self) -> Result<String> {
        match self.peek().clone() {
            Tok::Quoted(s) => {
                self.bump();
                Ok(s)
            }
            Tok::Ident(s) if !RESERVED.contains(&s.to_ascii_lowercase().as_str()) => {
                self.bump();
                Ok(s)
            }
            _ => self.err_here("expected identifier"),
        }
    }

    fn ident_list(&mut self) -> Result<Vec<String>> {
        self.expect_sym("(")?;
        let mut v = vec![self.ident()?];
        while self.eat_sym(",") {
            v.push(self.ident()?);
        }
        self.expect_sym(")")?;
        Ok(v)
    }

    // ------------------------------------------------------------ statements

    fn statement(&mut self) -> Result<Stmt> {
        let pos = self.pos();
        let word = match self.peek() {
            Tok::Ident(s) => s.to_ascii_lowercase(),
            _ => return self.err_here("expected a statement"),
        };
        match word.as_str() {
            "create" => self.create(),
            "drop" => self.drop_stmt(),
            "insert" | "replace" => self.insert(),
            "select" | "with" => Ok(Stmt::Select(Box::new(self.select()?))),
            "update" => self.update(),
            "delete" => self.delete(),
            "begin" => {
                self.bump();
                self.eat_kw("transaction");
                Ok(Stmt::Begin)
            }
            "commit" | "end" => {
                self.bump();
                self.eat_kw("transaction");
                Ok(Stmt::Commit)
            }
            "rollback" => {
                self.bump();
                self.eat_kw("transaction");
                Ok(Stmt::Rollback)
            }
            "explain" => {
                self.bump();
                self.eat_kw("query");
                self.eat_kw("plan");
                let inner = self.statement()?;
                Ok(Stmt::Explain(Box::new(inner)))
            }
            "alter" => {
                self.bump();
                self.expect_kw("table")?;
                let table = self.ident()?;
                if self.eat_kw("rename") {
                    if self.eat_kw("to") {
                        let new_name = self.ident()?;
                        return Ok(Stmt::AlterRenameTable { table, new_name });
                    }
                    self.eat_kw("column");
                    let old = self.ident()?;
                    self.expect_kw("to")?;
                    let new = self.ident()?;
                    return Ok(Stmt::AlterRenameColumn { table, old, new });
                }
                if self.eat_kw("drop") {
                    self.eat_kw("column");
                    let column = self.ident()?;
                    return Ok(Stmt::AlterDropColumn { table, column });
                }
                if !self.is_kw("add") {
                    return self.err_here("unsupported ALTER TABLE action (expected ADD, DROP or RENAME)");
                }
                self.bump();
                self.eat_kw("column");
                let column = self.col_def()?;
                Ok(Stmt::AlterAddColumn { table, column })
            }
            "analyze" => {
                self.bump();
                let t = if matches!(self.peek(), Tok::Ident(_) | Tok::Quoted(_)) { Some(self.ident()?) } else { None };
                Ok(Stmt::Analyze(t))
            }
            "vacuum" => {
                self.bump();
                Ok(Stmt::Vacuum)
            }
            "pragma" => {
                self.bump();
                let name = self.ident()?.to_ascii_lowercase();
                let arg = if self.eat_sym("(") {
                    let a = self.ident()?;
                    self.expect_sym(")")?;
                    Some(a)
                } else if self.eat_sym("=") {
                    Some(self.ident()?)
                } else {
                    None
                };
                Ok(Stmt::Pragma { name, arg })
            }
            other => perr(pos, format!("unsupported or unknown statement '{other}'")),
        }
    }

    fn if_not_exists(&mut self) -> Result<bool> {
        if self.is_kw("if") {
            self.bump();
            self.expect_kw("not")?;
            self.expect_kw("exists")?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn create(&mut self) -> Result<Stmt> {
        self.bump(); // CREATE
        let unique = self.eat_kw("unique");
        if self.is_kw("view") && !unique {
            self.bump();
            let if_not_exists = self.if_not_exists()?;
            let name = self.ident()?;
            let cols = if matches!(self.peek(), Tok::Sym("(")) { self.ident_list()? } else { Vec::new() };
            self.expect_kw("as")?;
            let start = self.pos();
            let select = self.select()?;
            let end = self.pos();
            let sql = self.src[start..end].trim().to_string();
            return Ok(Stmt::CreateView { name, if_not_exists, cols, sql, select: Box::new(select) });
        }
        if self.is_kw("table") && !unique {
            self.bump();
            let if_not_exists = self.if_not_exists()?;
            let name = self.ident()?;
            self.expect_sym("(")?;
            let mut columns = Vec::new();
            let mut pk: Vec<String> = Vec::new();
            let mut uniques = Vec::new();
            loop {
                if self.is_kw("primary") {
                    self.bump();
                    self.expect_kw("key")?;
                    if !pk.is_empty() {
                        return perr(self.pos(), "multiple PRIMARY KEY definitions");
                    }
                    pk = self.ident_list()?;
                } else if self.is_kw("unique") {
                    self.bump();
                    uniques.push(self.ident_list()?);
                } else if self.is_kw("foreign") || self.is_kw("check") || self.is_kw("constraint") {
                    return perr(self.pos(), format!("unsupported table constraint '{}'", self.describe_word()));
                } else {
                    columns.push(self.col_def()?);
                }
                if self.eat_sym(",") {
                    continue;
                }
                break;
            }
            self.expect_sym(")")?;
            if columns.is_empty() {
                return perr(self.pos(), "table needs at least one column");
            }
            // column-level PRIMARY KEY
            let col_pks: Vec<String> = columns.iter().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
            if !col_pks.is_empty() {
                if !pk.is_empty() || col_pks.len() > 1 {
                    return perr(self.pos(), "multiple PRIMARY KEY definitions");
                }
                pk = col_pks;
            }
            return Ok(Stmt::CreateTable { name, if_not_exists, columns, pk, uniques });
        }
        if self.is_kw("index") {
            self.bump();
            let if_not_exists = self.if_not_exists()?;
            let name = self.ident()?;
            self.expect_kw("on")?;
            let table = self.ident()?;
            let columns = self.ident_list()?;
            return Ok(Stmt::CreateIndex { name, table, columns, unique, if_not_exists });
        }
        perr(self.pos(), format!("unsupported CREATE target {}", self.describe()))
    }

    fn describe_word(&self) -> String {
        match self.peek() {
            Tok::Ident(s) => s.to_uppercase(),
            _ => "?".into(),
        }
    }

    fn col_def(&mut self) -> Result<ColDef> {
        let name = self.ident()?;
        let ty_pos = self.pos();
        let ty_word = match self.peek().clone() {
            Tok::Ident(s) => {
                self.bump();
                s.to_ascii_lowercase()
            }
            _ => return self.err_here("expected column type"),
        };
        let ty = match ty_word.as_str() {
            "integer" | "int" | "bigint" | "smallint" => ColType::Integer,
            "real" | "double" | "float" => ColType::Real,
            "text" | "varchar" | "char" | "string" => ColType::Text,
            "blob" => ColType::Blob,
            "boolean" | "bool" => ColType::Boolean,
            other => return perr(ty_pos, format!("unsupported column type '{other}'")),
        };
        // optional (n) or (p, s) after type
        if matches!(self.peek(), Tok::Sym("(")) && matches!(ty_word.as_str(), "varchar" | "char") {
            self.bump();
            while !self.eat_sym(")") {
                if self.peek() == &Tok::Eof {
                    return self.err_here("expected ')'");
                }
                self.bump();
            }
        }
        let mut def = ColDef { name, ty, primary_key: false, unique: false, not_null: false, default: None };
        loop {
            if self.is_kw("primary") {
                self.bump();
                self.expect_kw("key")?;
                def.primary_key = true;
            } else if self.is_kw("not") {
                self.bump();
                self.expect_kw("null")?;
                def.not_null = true;
            } else if self.is_kw("null") {
                self.bump();
            } else if self.is_kw("unique") {
                self.bump();
                def.unique = true;
            } else if self.is_kw("default") {
                self.bump();
                def.default = Some(self.default_literal()?);
            } else if self.is_kw("references") || self.is_kw("check") || self.is_kw("autoincrement") || self.is_kw("collate") {
                return perr(self.pos(), format!("unsupported column constraint '{}'", self.describe_word()));
            } else {
                break;
            }
        }
        Ok(def)
    }

    fn default_literal(&mut self) -> Result<Value> {
        let neg = self.eat_sym("-");
        if !neg {
            self.eat_sym("+");
        }
        let v = match self.peek().clone() {
            Tok::Int(i) => Value::Int(if neg { -i } else { i }),
            Tok::Real(r) => Value::Real(if neg { -r } else { r }),
            Tok::Str(s) if !neg => Value::Text(s),
            Tok::Blob(b) if !neg => Value::Blob(b),
            Tok::Ident(s) if !neg && s.eq_ignore_ascii_case("null") => Value::Null,
            Tok::Ident(s) if !neg && s.eq_ignore_ascii_case("true") => Value::Int(1),
            Tok::Ident(s) if !neg && s.eq_ignore_ascii_case("false") => Value::Int(0),
            _ => return self.err_here("expected literal after DEFAULT"),
        };
        self.bump();
        Ok(v)
    }

    fn drop_stmt(&mut self) -> Result<Stmt> {
        self.bump();
        if self.eat_kw("view") {
            let if_exists = if self.is_kw("if") {
                self.bump();
                self.expect_kw("exists")?;
                true
            } else {
                false
            };
            let name = self.ident()?;
            return Ok(Stmt::DropView { name, if_exists });
        }
        let is_table = if self.eat_kw("table") {
            true
        } else if self.eat_kw("index") {
            false
        } else {
            return perr(self.pos(), format!("unsupported DROP target {}", self.describe()));
        };
        let if_exists = if self.is_kw("if") {
            self.bump();
            self.expect_kw("exists")?;
            true
        } else {
            false
        };
        let name = self.ident()?;
        Ok(if is_table { Stmt::DropTable { name, if_exists } } else { Stmt::DropIndex { name, if_exists } })
    }

    fn insert(&mut self) -> Result<Stmt> {
        let first = self.bump();
        let mut conflict = if matches!(&first, Tok::Ident(s) if s.eq_ignore_ascii_case("replace")) { Conflict::Replace } else { Conflict::Abort };
        if conflict == Conflict::Abort && self.eat_kw("or") {
            conflict = if self.eat_kw("replace") {
                Conflict::Replace
            } else if self.eat_kw("ignore") {
                Conflict::Ignore
            } else if self.eat_kw("abort") {
                Conflict::Abort
            } else if self.eat_kw("fail") {
                Conflict::Fail
            } else if self.eat_kw("rollback") {
                Conflict::Rollback
            } else {
                return self.err_here("expected REPLACE, IGNORE, ABORT, FAIL or ROLLBACK");
            };
        }
        self.expect_kw("into")?;
        let table = self.ident()?;
        let columns = if matches!(self.peek(), Tok::Sym("(")) { Some(self.ident_list()?) } else { None };
        if self.is_kw("select") || self.is_kw("with") {
            let sel = self.select()?;
            return Ok(Stmt::Insert { table, columns, rows: Vec::new(), select: Some(Box::new(sel)), conflict });
        }
        self.expect_kw("values")?;
        let mut rows = Vec::new();
        loop {
            self.expect_sym("(")?;
            let mut row = vec![self.expr()?];
            while self.eat_sym(",") {
                row.push(self.expr()?);
            }
            self.expect_sym(")")?;
            rows.push(row);
            if !self.eat_sym(",") {
                break;
            }
        }
        Ok(Stmt::Insert { table, columns, rows, select: None, conflict })
    }

    fn update(&mut self) -> Result<Stmt> {
        self.bump();
        let table = self.ident()?;
        self.expect_kw("set")?;
        let mut sets = Vec::new();
        loop {
            let c = self.ident()?;
            self.expect_sym("=")?;
            sets.push((c, self.expr()?));
            if !self.eat_sym(",") {
                break;
            }
        }
        let filter = if self.eat_kw("where") { Some(self.expr()?) } else { None };
        Ok(Stmt::Update { table, sets, filter })
    }

    fn delete(&mut self) -> Result<Stmt> {
        self.bump();
        self.expect_kw("from")?;
        let table = self.ident()?;
        let filter = if self.eat_kw("where") { Some(self.expr()?) } else { None };
        Ok(Stmt::Delete { table, filter })
    }

    fn table_ref(&mut self) -> Result<TableRef> {
        let mut subquery = None;
        let name = if matches!(self.peek(), Tok::Sym("(")) {
            self.bump();
            if !(self.is_kw("select") || self.is_kw("with")) {
                return self.err_here("expected SELECT in parenthesized FROM item");
            }
            subquery = Some(Box::new(self.select()?));
            self.expect_sym(")")?;
            String::new()
        } else {
            self.ident()?
        };
        let alias = if self.eat_kw("as") {
            Some(self.ident()?)
        } else if matches!(self.peek(), Tok::Quoted(_)) || matches!(self.peek(), Tok::Ident(s) if !RESERVED.contains(&s.to_ascii_lowercase().as_str())) {
            Some(self.ident()?)
        } else {
            None
        };
        Ok(TableRef { name, alias, subquery })
    }

    /// A full SELECT: one core, any number of UNION / INTERSECT / EXCEPT cores, then the
    /// ORDER BY / LIMIT that apply to the combined result.
    /// `WITH name [(col, ...)] AS (select) [, ...]` (the keyword is already consumed)
    fn cte_list(&mut self) -> Result<Vec<Cte>> {
        let recursive = self.eat_kw("recursive");
        let mut out = Vec::new();
        loop {
            let name = self.ident()?;
            let cols = if matches!(self.peek(), Tok::Sym("(")) { self.ident_list()? } else { Vec::new() };
            self.expect_kw("as")?;
            self.expect_sym("(")?;
            let select = self.select()?;
            self.expect_sym(")")?;
            out.push(Cte { recursive, name, cols, select });
            if !self.eat_sym(",") {
                break;
            }
        }
        Ok(out)
    }

    fn select(&mut self) -> Result<Select> {
        let ctes = if self.eat_kw("with") { self.cte_list()? } else { Vec::new() };
        let mut sel = self.select_core()?;
        sel.ctes = ctes;
        loop {
            let op = if self.is_kw("union") {
                self.bump();
                if self.eat_kw("all") {
                    SetOp::UnionAll
                } else {
                    SetOp::Union
                }
            } else if self.is_kw("intersect") {
                self.bump();
                SetOp::Intersect
            } else if self.is_kw("except") {
                self.bump();
                SetOp::Except
            } else {
                break;
            };
            let next = self.select_core()?;
            sel.compound.push((op, next));
        }
        self.order_limit(&mut sel)?;
        Ok(sel)
    }

    fn select_core(&mut self) -> Result<Select> {
        self.expect_kw("select")?;
        let mut sel = Select::default();
        if self.eat_kw("distinct") {
            sel.distinct = true;
        } else {
            self.eat_kw("all");
        }
        loop {
            sel.items.push(self.select_item()?);
            if !self.eat_sym(",") {
                break;
            }
        }
        if self.eat_kw("from") {
            sel.from = Some(self.table_ref()?);
            loop {
                if self.eat_sym(",") {
                    sel.joins.push(Join { kind: JoinKind::Cross, table: self.table_ref()?, on: None, using: Vec::new(), natural: false });
                    continue;
                }
                let mut natural = false;
                let kind = if self.is_kw("join") {
                    self.bump();
                    JoinKind::Inner
                } else if self.is_kw("inner") {
                    self.bump();
                    self.expect_kw("join")?;
                    JoinKind::Inner
                } else if self.is_kw("left") {
                    self.bump();
                    self.eat_kw("outer");
                    self.expect_kw("join")?;
                    JoinKind::Left
                } else if self.is_kw("right") {
                    self.bump();
                    self.eat_kw("outer");
                    self.expect_kw("join")?;
                    JoinKind::Right
                } else if self.is_kw("full") {
                    self.bump();
                    self.eat_kw("outer");
                    self.expect_kw("join")?;
                    JoinKind::Full
                } else if self.is_kw("cross") {
                    self.bump();
                    self.expect_kw("join")?;
                    JoinKind::Cross
                } else if self.is_kw("natural") {
                    self.bump();
                    let k = if self.eat_kw("left") {
                        self.eat_kw("outer");
                        JoinKind::Left
                    } else if self.eat_kw("right") {
                        self.eat_kw("outer");
                        JoinKind::Right
                    } else if self.eat_kw("full") {
                        self.eat_kw("outer");
                        JoinKind::Full
                    } else {
                        self.eat_kw("inner");
                        JoinKind::Inner
                    };
                    self.expect_kw("join")?;
                    natural = true;
                    k
                } else {
                    break;
                };
                let table = self.table_ref()?;
                let mut using = Vec::new();
                let on = if kind == JoinKind::Cross {
                    None
                } else if natural {
                    None
                } else if self.eat_kw("using") {
                    using = self.ident_list()?;
                    None
                } else {
                    self.expect_kw("on")?;
                    Some(self.expr()?)
                };
                sel.joins.push(Join { kind, table, on, using, natural });
            }
        }
        if self.eat_kw("where") {
            sel.filter = Some(self.expr()?);
        }
        if self.is_kw("group") {
            self.bump();
            self.expect_kw("by")?;
            loop {
                sel.group_by.push(self.expr()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
        }
        if self.eat_kw("having") {
            sel.having = Some(self.expr()?);
        }
        if self.eat_kw("window") {
            loop {
                let name = self.ident()?;
                self.expect_kw("as")?;
                self.expect_sym("(")?;
                let (base, partition, order, frame) = self.window_spec()?;
                sel.windows.push(WindowDef { name, base, partition, order, frame });
                if !self.eat_sym(",") {
                    break;
                }
            }
        }
        Ok(sel)
    }

    fn order_limit(&mut self, sel: &mut Select) -> Result<()> {
        if self.is_kw("order") {
            self.bump();
            self.expect_kw("by")?;
            loop {
                let e = self.expr()?;
                let desc = if self.eat_kw("desc") {
                    true
                } else {
                    self.eat_kw("asc");
                    false
                };
                sel.order_by.push((e, desc));
                if !self.eat_sym(",") {
                    break;
                }
            }
        }
        if self.eat_kw("limit") {
            sel.limit = Some(self.expr()?);
            if self.eat_kw("offset") {
                sel.offset = Some(self.expr()?);
            } else if self.eat_sym(",") {
                // LIMIT offset, count
                let count = self.expr()?;
                sel.offset = sel.limit.take();
                sel.limit = Some(count);
            }
        }
        Ok(())
    }

    fn select_item(&mut self) -> Result<SelectItem> {
        if self.eat_sym("*") {
            return Ok(SelectItem::Star);
        }
        // t.*
        if matches!(self.peek(), Tok::Ident(_) | Tok::Quoted(_))
            && matches!(self.toks.get(self.i + 1).map(|t| &t.tok), Some(Tok::Sym(".")))
            && matches!(self.toks.get(self.i + 2).map(|t| &t.tok), Some(Tok::Sym("*")))
        {
            let t = self.ident()?;
            self.bump();
            self.bump();
            return Ok(SelectItem::QualStar(t));
        }
        let e = self.expr()?;
        let alias = if self.eat_kw("as") {
            Some(self.ident()?)
        } else if matches!(self.peek(), Tok::Quoted(_)) || matches!(self.peek(), Tok::Ident(s) if !RESERVED.contains(&s.to_ascii_lowercase().as_str())) {
            Some(self.ident()?)
        } else {
            None
        };
        Ok(SelectItem::Expr(e, alias))
    }

    // ------------------------------------------------------------ expressions

    pub fn expr(&mut self) -> Result<Expr> {
        self.or_expr()
    }

    fn or_expr(&mut self) -> Result<Expr> {
        let mut l = self.and_expr()?;
        while self.eat_kw("or") {
            let r = self.and_expr()?;
            l = Expr::Binary(BinOp::Or, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn and_expr(&mut self) -> Result<Expr> {
        let mut l = self.not_expr()?;
        while self.eat_kw("and") {
            let r = self.not_expr()?;
            l = Expr::Binary(BinOp::And, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn not_expr(&mut self) -> Result<Expr> {
        if self.is_kw("not") {
            self.bump();
            let e = self.not_expr()?;
            return Ok(Expr::Unary(UnOp::Not, Box::new(e)));
        }
        self.equality()
    }

    fn equality(&mut self) -> Result<Expr> {
        let mut l = self.relational()?;
        loop {
            let op = match self.peek() {
                Tok::Sym("=") | Tok::Sym("==") => Some(BinOp::Eq),
                Tok::Sym("!=") | Tok::Sym("<>") => Some(BinOp::Ne),
                _ => None,
            };
            if let Some(op) = op {
                self.bump();
                let r = self.relational()?;
                l = Expr::Binary(op, Box::new(l), Box::new(r));
                continue;
            }
            if self.is_kw("is") {
                self.bump();
                let negated = self.eat_kw("not");
                if self.eat_kw("null") {
                    l = Expr::IsNull { expr: Box::new(l), negated };
                } else {
                    return perr(self.pos(), "unsupported: IS [NOT] <expr>; only IS [NOT] NULL");
                }
                continue;
            }
            let neg_pos = self.is_kw("not") && (self.is_kw_at(1, "like") || self.is_kw_at(1, "in") || self.is_kw_at(1, "between"));
            if neg_pos {
                self.bump();
            }
            if self.is_kw("like") {
                self.bump();
                let pattern = self.relational()?;
                l = Expr::Like { expr: Box::new(l), pattern: Box::new(pattern), negated: neg_pos };
                continue;
            }
            if self.is_kw("in") {
                self.bump();
                self.expect_sym("(")?;
                if self.is_kw("select") || self.is_kw("with") {
                    let sub = self.select()?;
                    self.expect_sym(")")?;
                    l = Expr::InSelect { expr: Box::new(l), select: Box::new(sub), negated: neg_pos };
                    continue;
                }
                let mut list = vec![self.expr()?];
                while self.eat_sym(",") {
                    list.push(self.expr()?);
                }
                self.expect_sym(")")?;
                l = Expr::InList { expr: Box::new(l), list, negated: neg_pos };
                continue;
            }
            if self.is_kw("between") {
                self.bump();
                let lo = self.relational()?;
                self.expect_kw("and")?;
                let hi = self.relational()?;
                l = Expr::Between { expr: Box::new(l), lo: Box::new(lo), hi: Box::new(hi), negated: neg_pos };
                continue;
            }
            break;
        }
        Ok(l)
    }

    fn relational(&mut self) -> Result<Expr> {
        let mut l = self.additive()?;
        loop {
            let op = match self.peek() {
                Tok::Sym("<") => BinOp::Lt,
                Tok::Sym("<=") => BinOp::Le,
                Tok::Sym(">") => BinOp::Gt,
                Tok::Sym(">=") => BinOp::Ge,
                _ => break,
            };
            self.bump();
            let r = self.additive()?;
            l = Expr::Binary(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn additive(&mut self) -> Result<Expr> {
        let mut l = self.multiplicative()?;
        loop {
            let op = match self.peek() {
                Tok::Sym("+") => BinOp::Add,
                Tok::Sym("-") => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let r = self.multiplicative()?;
            l = Expr::Binary(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn multiplicative(&mut self) -> Result<Expr> {
        let mut l = self.concat()?;
        loop {
            let op = match self.peek() {
                Tok::Sym("*") => BinOp::Mul,
                Tok::Sym("/") => BinOp::Div,
                Tok::Sym("%") => BinOp::Mod,
                _ => break,
            };
            self.bump();
            let r = self.concat()?;
            l = Expr::Binary(op, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn concat(&mut self) -> Result<Expr> {
        let mut l = self.unary()?;
        while self.eat_sym("||") {
            let r = self.unary()?;
            l = Expr::Binary(BinOp::Concat, Box::new(l), Box::new(r));
        }
        Ok(l)
    }

    fn unary(&mut self) -> Result<Expr> {
        if self.eat_sym("-") {
            let e = self.unary()?;
            return Ok(match e {
                Expr::Lit(Value::Int(i)) => Expr::Lit(Value::Int(i.wrapping_neg())),
                Expr::Lit(Value::Real(r)) => Expr::Lit(Value::Real(-r)),
                other => Expr::Unary(UnOp::Neg, Box::new(other)),
            });
        }
        if self.eat_sym("+") {
            return self.unary();
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr> {
        let pos = self.pos();
        match self.peek().clone() {
            Tok::Int(i) => {
                self.bump();
                Ok(Expr::Lit(Value::Int(i)))
            }
            Tok::Real(r) => {
                self.bump();
                Ok(Expr::Lit(Value::Real(r)))
            }
            Tok::Str(s) => {
                self.bump();
                Ok(Expr::Lit(Value::Text(s)))
            }
            Tok::Blob(b) => {
                self.bump();
                Ok(Expr::Lit(Value::Blob(b)))
            }
            Tok::Param(n) => {
                self.bump();
                let idx = match n {
                    Some(0) => return perr(pos, "parameter numbers start at 1"),
                    Some(n) => n - 1,
                    None => {
                        let i = self.nparams;
                        self.nparams += 1;
                        i
                    }
                };
                Ok(Expr::Param(idx))
            }
            Tok::Sym("(") => {
                self.bump();
                if self.is_kw("select") || self.is_kw("with") {
                    let sub = self.select()?;
                    self.expect_sym(")")?;
                    return Ok(Expr::Subquery(Box::new(sub)));
                }
                let e = self.expr()?;
                self.expect_sym(")")?;
                Ok(e)
            }
            Tok::Quoted(_) => self.column_or_call(),
            Tok::Ident(s) => {
                let l = s.to_ascii_lowercase();
                match l.as_str() {
                    "null" => {
                        self.bump();
                        Ok(Expr::Lit(Value::Null))
                    }
                    "true" => {
                        self.bump();
                        Ok(Expr::Lit(Value::Int(1)))
                    }
                    "false" => {
                        self.bump();
                        Ok(Expr::Lit(Value::Int(0)))
                    }
                    "case" => self.case_expr(),
                    "exists" => {
                        self.bump();
                        self.expect_sym("(")?;
                        let sub = self.select()?;
                        self.expect_sym(")")?;
                        Ok(Expr::Exists(Box::new(sub)))
                    }
                    "cast" => {
                        self.bump();
                        self.expect_sym("(")?;
                        let e = self.expr()?;
                        self.expect_kw("as")?;
                        let tpos = self.pos();
                        let word = match self.bump() {
                            Tok::Ident(w) => w.to_ascii_lowercase(),
                            _ => return perr(tpos, "expected a type name after AS"),
                        };
                        let ty = match word.as_str() {
                            "integer" | "int" | "bigint" | "smallint" | "boolean" | "bool" => ColType::Integer,
                            "real" | "double" | "float" => ColType::Real,
                            "text" | "varchar" | "char" | "string" => ColType::Text,
                            "blob" => ColType::Blob,
                            other => return perr(tpos, format!("unsupported CAST type '{other}'")),
                        };
                        self.expect_sym(")")?;
                        Ok(Expr::Cast { expr: Box::new(e), ty })
                    }
                    "over" => perr(pos, format!("unsupported expression '{}'", s.to_uppercase())),
                    _ => {
                        if RESERVED.contains(&l.as_str()) {
                            return self.err_here("expected expression");
                        }
                        self.column_or_call()
                    }
                }
            }
            _ => self.err_here("expected expression"),
        }
    }

    fn case_expr(&mut self) -> Result<Expr> {
        self.bump();
        if !self.is_kw("when") {
            return perr(self.pos(), "unsupported: simple CASE <expr>; use CASE WHEN");
        }
        let mut whens = Vec::new();
        while self.eat_kw("when") {
            let c = self.expr()?;
            self.expect_kw("then")?;
            let r = self.expr()?;
            whens.push((c, r));
        }
        let else_ = if self.eat_kw("else") { Some(Box::new(self.expr()?)) } else { None };
        self.expect_kw("end")?;
        Ok(Expr::Case { whens, else_ })
    }

    /// The inside of `OVER ( ... )` or `WINDOW name AS ( ... )`, after the opening parenthesis; consumes the closing one.
    #[allow(clippy::type_complexity)]
    fn window_spec(&mut self) -> Result<(Option<String>, Vec<Expr>, Vec<(Expr, bool)>, Option<Frame>)> {
        let mut base = None;
        if matches!(self.peek(), Tok::Ident(s) if !["partition", "order", "rows", "range", "groups"].contains(&s.to_ascii_lowercase().as_str())) || matches!(self.peek(), Tok::Quoted(_)) {
            base = Some(self.ident()?);
        }
        let mut partition = Vec::new();
        if self.eat_kw("partition") {
            self.expect_kw("by")?;
            loop {
                partition.push(self.expr()?);
                if !self.eat_sym(",") {
                    break;
                }
            }
        }
        let mut order = Vec::new();
        if self.eat_kw("order") {
            self.expect_kw("by")?;
            loop {
                let e = self.expr()?;
                let desc = if self.eat_kw("desc") {
                    true
                } else {
                    self.eat_kw("asc");
                    false
                };
                order.push((e, desc));
                if !self.eat_sym(",") {
                    break;
                }
            }
        }
        let mut frame = None;
        if self.is_kw("rows") || self.is_kw("range") || self.is_kw("groups") {
            let pos = self.pos();
            let unit = if self.eat_kw("rows") {
                FrameUnit::Rows
            } else if self.eat_kw("range") {
                FrameUnit::Range
            } else {
                self.bump();
                FrameUnit::Groups
            };
            let (start, end) = if self.eat_kw("between") {
                let s = self.frame_bound()?;
                self.expect_kw("and")?;
                (s, self.frame_bound()?)
            } else {
                (self.frame_bound()?, FrameBound::CurrentRow)
            };
            let rank = |b: &FrameBound| match b {
                FrameBound::UnboundedPreceding => 0,
                FrameBound::Preceding(_) => 1,
                FrameBound::CurrentRow => 2,
                FrameBound::Following(_) => 3,
                FrameBound::UnboundedFollowing => 4,
            };
            if matches!(start, FrameBound::UnboundedFollowing) || matches!(end, FrameBound::UnboundedPreceding) || rank(&start) > rank(&end) {
                return perr(pos, "unsupported frame: the frame start cannot come after its end");
            }
            if self.is_kw("exclude") {
                return self.err_here("unsupported: EXCLUDE in a window frame");
            }
            frame = Some(Frame { unit, start, end });
        }
        self.expect_sym(")")?;
        Ok((base, partition, order, frame))
    }

    fn frame_bound(&mut self) -> Result<FrameBound> {
        if self.eat_kw("unbounded") {
            return if self.eat_kw("preceding") {
                Ok(FrameBound::UnboundedPreceding)
            } else {
                self.expect_kw("following")?;
                Ok(FrameBound::UnboundedFollowing)
            };
        }
        if self.eat_kw("current") {
            self.expect_kw("row")?;
            return Ok(FrameBound::CurrentRow);
        }
        let e = self.additive()?;
        if self.eat_kw("preceding") {
            Ok(FrameBound::Preceding(Box::new(e)))
        } else {
            self.expect_kw("following")?;
            Ok(FrameBound::Following(Box::new(e)))
        }
    }

    fn column_or_call(&mut self) -> Result<Expr> {
        let first_pos = self.pos();
        let quoted = matches!(self.peek(), Tok::Quoted(_));
        let name = match self.bump() {
            Tok::Ident(s) | Tok::Quoted(s) => s,
            _ => unreachable!(),
        };
        if !quoted && matches!(self.peek(), Tok::Sym("(")) {
            self.bump();
            let lname = name.to_ascii_lowercase();
            let mut distinct = false;
            let mut star = false;
            let mut args = Vec::new();
            if self.eat_sym("*") {
                star = true;
            } else if !matches!(self.peek(), Tok::Sym(")")) {
                if self.eat_kw("distinct") {
                    distinct = true;
                }
                args.push(self.expr()?);
                while self.eat_sym(",") {
                    args.push(self.expr()?);
                }
            }
            self.expect_sym(")")?;
            if self.is_kw("over") {
                self.bump();
                if distinct {
                    return perr(first_pos, "DISTINCT is not supported in window functions");
                }
                let (base, partition, order, frame) = if matches!(self.peek(), Tok::Sym("(")) {
                    self.bump();
                    self.window_spec()?
                } else {
                    (Some(self.ident()?), Vec::new(), Vec::new(), None)
                };
                if star && lname != "count" {
                    return perr(first_pos, format!("'*' is only valid in COUNT(*), not {lname}"));
                }
                return Ok(Expr::Window(Box::new(WindowCall { name: lname, args, star, base, partition, order, frame })));
            }
            if star && lname != "count" {
                return perr(first_pos, format!("'*' is only valid in COUNT(*), not {lname}"));
            }
            return Ok(Expr::Func { name: lname, args, distinct, star });
        }
        if self.eat_sym(".") {
            let col = self.ident()?;
            return Ok(Expr::Column { table: Some(name), name: col });
        }
        Ok(Expr::Column { table: None, name })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(sql: &str) -> Stmt {
        parse_one(sql).unwrap_or_else(|e| panic!("{sql}: {e}"))
    }
    fn err_pos(sql: &str) -> usize {
        match parse(sql) {
            Err(Error::Parse { pos, .. }) => pos,
            other => panic!("expected parse error for {sql}, got {other:?}"),
        }
    }

    #[test]
    fn create_table_variants() {
        match ok("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT NOT NULL DEFAULT 'x', score REAL UNIQUE, ok BOOLEAN DEFAULT TRUE, b BLOB)") {
            Stmt::CreateTable { columns, pk, .. } => {
                assert_eq!(columns.len(), 5);
                assert_eq!(pk, vec!["id"]);
                assert!(columns[1].not_null);
                assert_eq!(columns[1].default, Some(Value::Text("x".into())));
                assert!(columns[2].unique);
                assert_eq!(columns[3].default, Some(Value::Int(1)));
            }
            _ => panic!(),
        }
        match ok("create table if not exists t2 (a int, b int, primary key (a, b), unique (b))") {
            Stmt::CreateTable { pk, uniques, if_not_exists, .. } => {
                assert_eq!(pk, vec!["a", "b"]);
                assert_eq!(uniques, vec![vec!["b".to_string()]]);
                assert!(if_not_exists);
            }
            _ => panic!(),
        }
        assert!(matches!(ok("CREATE UNIQUE INDEX i ON t (a, b)"), Stmt::CreateIndex { unique: true, .. }));
        assert!(matches!(ok("DROP TABLE IF EXISTS t"), Stmt::DropTable { if_exists: true, .. }));
    }

    #[test]
    fn select_full_shape() {
        let s = match ok("SELECT DISTINCT a.x, COUNT(*) AS n, SUM(b.y) total FROM a JOIN b ON a.id = b.aid LEFT JOIN c ON c.k = a.k \
                         WHERE a.x > 5 AND b.y IS NOT NULL GROUP BY a.x HAVING COUNT(*) > 1 ORDER BY n DESC, a.x LIMIT 10 OFFSET 2") {
            Stmt::Select(s) => s,
            _ => panic!(),
        };
        assert!(s.distinct);
        assert_eq!(s.items.len(), 3);
        assert_eq!(s.joins.len(), 2);
        assert_eq!(s.joins[1].kind, JoinKind::Left);
        assert_eq!(s.group_by.len(), 1);
        assert!(s.having.is_some());
        assert_eq!(s.order_by.len(), 2);
        assert!(s.order_by[0].1);
        assert!(s.limit.is_some() && s.offset.is_some());
    }

    #[test]
    fn expression_precedence() {
        // 1 + 2 * 3 = 7 shape; a OR b AND c groups AND first
        match ok("SELECT 1 + 2 * 3") {
            Stmt::Select(s) => match &s.items[0] {
                SelectItem::Expr(Expr::Binary(BinOp::Add, _, r), _) => assert!(matches!(**r, Expr::Binary(BinOp::Mul, _, _))),
                x => panic!("{x:?}"),
            },
            _ => panic!(),
        }
        match ok("SELECT a OR b AND c") {
            Stmt::Select(s) => match &s.items[0] {
                SelectItem::Expr(Expr::Binary(BinOp::Or, _, r), _) => assert!(matches!(**r, Expr::Binary(BinOp::And, _, _))),
                x => panic!("{x:?}"),
            },
            _ => panic!(),
        }
        ok("SELECT x FROM t WHERE a BETWEEN 1 AND 5 AND b NOT IN (1,2,3) AND c NOT LIKE 'a%' AND NOT d");
        ok("SELECT -5, - -3, 'it''s', X'0aFF', 1.5e3, ?, ?2 FROM t");
        ok("SELECT CASE WHEN a > 1 THEN 'x' ELSE 'y' END FROM t");
        ok("SELECT COUNT(DISTINCT a), COUNT(*), min(a), coalesce(a, 0) FROM t");
    }

    #[test]
    fn dml_and_txn() {
        assert!(matches!(ok("INSERT INTO t (a, b) VALUES (1, 'x'), (2, 'y')"), Stmt::Insert { rows, .. } if rows.len() == 2));
        assert!(matches!(ok("UPDATE t SET a = a + 1, b = 'z' WHERE id = 3"), Stmt::Update { sets, .. } if sets.len() == 2));
        assert!(matches!(ok("DELETE FROM t WHERE a < 5"), Stmt::Delete { .. }));
        assert!(matches!(ok("BEGIN"), Stmt::Begin));
        assert!(matches!(ok("COMMIT;"), Stmt::Commit));
        assert!(matches!(ok("ROLLBACK"), Stmt::Rollback));
        assert!(matches!(ok("EXPLAIN SELECT * FROM t"), Stmt::Explain(_)));
        assert_eq!(parse("SELECT 1; SELECT 2;").unwrap().len(), 2);
    }

    #[test]
    fn parameters_are_numbered() {
        match ok("SELECT * FROM t WHERE a = ? AND b = ?") {
            Stmt::Select(s) => assert_eq!(s.filter.unwrap().param_count(), 2),
            _ => panic!(),
        }
    }

    #[test]
    fn errors_are_position_tagged_and_unsupported_rejected() {
        assert_eq!(err_pos("SELEC 1"), 0);
        assert_eq!(err_pos("SELECT 1 FROM"), 13);
        assert_eq!(err_pos("SELECT * FROM t WHERE"), 21);
        assert_eq!(err_pos("SELECT 1 +"), 10);
        assert_eq!(err_pos("SELECT 'abc"), 7);
        assert_eq!(err_pos("SELECT 1 # 2"), 9);
        ok("CREATE VIEW v AS SELECT 1");
        ok("WITH t AS (SELECT 1) SELECT * FROM t");
        assert_eq!(err_pos("SELECT * FROM t UNION"), 21);
        assert_eq!(err_pos("SELECT CAST(1 AS FANCY)"), 17);
        ok("SELECT * FROM (SELECT 1) AS s");
        assert_eq!(err_pos("SELECT * FROM (1)"), 15);
        ok("SELECT * FROM t RIGHT JOIN u ON 1");
        ok("SELECT * FROM t FULL OUTER JOIN u ON 1");
        ok("SELECT * FROM t NATURAL JOIN u");
        ok("SELECT * FROM t NATURAL LEFT JOIN u");
        ok("SELECT * FROM t JOIN u USING (a, b)");
        assert_eq!(err_pos("SELECT * FROM t NATURAL u"), 24);
        ok("SELECT row_number() OVER (PARTITION BY b ORDER BY a DESC) FROM t");
        ok("SELECT sum(a) OVER (ORDER BY a ROWS BETWEEN 1 PRECEDING AND CURRENT ROW) FROM t");
        ok("SELECT sum(a) OVER (ORDER BY a RANGE BETWEEN UNBOUNDED PRECEDING AND 2 FOLLOWING) FROM t");
        ok("SELECT sum(a) OVER (ORDER BY a GROUPS 1 PRECEDING) FROM t");
        ok("SELECT sum(a) OVER w FROM t WINDOW w AS (ORDER BY a)");
        ok("SELECT sum(a) OVER (w ORDER BY a) FROM t WINDOW w AS (PARTITION BY b), v AS (w)");
        assert_eq!(err_pos("SELECT sum(a) OVER (ORDER BY a ROWS BETWEEN CURRENT ROW AND 1 PRECEDING) FROM t"), 31);
        assert_eq!(err_pos("SELECT sum(a) OVER (ORDER BY a ROWS BETWEEN 1 PRECEDING AND CURRENT ROW EXCLUDE NO OTHERS) FROM t"), 72);
        ok("ALTER TABLE t RENAME TO u");
        ok("ALTER TABLE t RENAME COLUMN a TO b");
        ok("ALTER TABLE t DROP COLUMN a");
        ok("INSERT OR FAIL INTO t VALUES (1)");
        ok("INSERT OR ROLLBACK INTO t VALUES (1)");
        assert_eq!(err_pos("CREATE TABLE t (a FANCYTYPE)"), 18);
        assert_eq!(err_pos("SELECT 1 2"), 9);
    }
}
