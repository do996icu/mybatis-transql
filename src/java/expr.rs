//! Java 表达式解析（文本级递归下降，无 PSI）。
//!
//! 覆盖 Wrapper 链静态还原所需的表达式子集：字面量/标识符/lambda/
//! 方法引用/类引用/方法调用链/new/泛型方法/字符串拼接/三元。
//! 解析不了的子表达式降级为 `Expr::Unknown(原文)`，不阻断链上其余调用的还原。

use super::lexer::Tok;

#[derive(Clone, Debug)]
pub enum Expr {
    /// 字符串/数字/布尔/null 字面量
    Literal(String),
    /// 标识符（变量名 / 类名）
    Ident(String),
    /// `a.b`（含 `this.x`）
    FieldAccess(Box<Expr>, String),
    /// `User::getName`
    MethodRef(Box<Expr>, String),
    /// `User.class`
    ClassRef(String),
    /// 方法调用；`receiver=None` 表示顶层静态调用（如 `Wrappers.lambdaQuery()`）
    MethodCall {
        receiver: Option<Box<Expr>>,
        name: String,
        args: Vec<Expr>,
        /// `Wrappers.<User>lambda()` 泛型位
        type_arg: Option<String>,
    },
    /// `new LambdaQueryWrapper<User>()`
    New {
        type_name: String,
        type_arg: Option<String>,
        args: Vec<Expr>,
    },
    /// 单表达式体 lambda：`w -> w.eq(...)`
    Lambda {
        params: Vec<String>,
        body: Box<Expr>,
    },
    /// 语句块体 lambda：`w -> { a; b; }`
    LambdaBlock {
        params: Vec<String>,
        stmts: Vec<Expr>,
    },
    /// 二元（`+`、`&&` 等）
    Binary(Box<Expr>, String, Box<Expr>),
    /// 一元（`!`、`-`）
    Unary(String, Box<Expr>),
    /// 三元
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    /// 下标 `arr[0]`
    Index(Box<Expr>, Box<Expr>),
    /// 强转 `(String) x`
    Cast(String, Box<Expr>),
    /// 无法解析的子表达式原文（留痕用）
    Unknown(String),
    /// `if (cond) { stmts } else { stmts }`（语句级，仅 parse_program 产出）
    If {
        cond: Box<Expr>,
        then: Vec<Expr>,
        otherwise: Vec<Expr>,
    },
}

impl Expr {
    /// 原文摘要（占位参数来源 / 留痕标签用）。
    pub fn source_text(&self) -> String {
        match self {
            Expr::Literal(s) => s.clone(),
            Expr::Ident(s) => s.clone(),
            Expr::FieldAccess(r, f) => format!("{}.{}", r.source_text(), f),
            Expr::MethodRef(r, m) => format!("{}::{}", r.source_text(), m),
            Expr::ClassRef(c) => format!("{}.class", c),
            Expr::MethodCall { receiver, name, args, .. } => match receiver {
                Some(r) => format!(
                    "{}.{}({})",
                    r.source_text(),
                    name,
                    args.iter().map(|a| a.source_text()).collect::<Vec<_>>().join(", ")
                ),
                None => format!("{}({})", name, args.iter().map(|a| a.source_text()).collect::<Vec<_>>().join(", ")),
            },
            Expr::New { type_name, .. } => format!("new {}(..)", type_name),
            Expr::Lambda { params, .. } => format!("{} -> ..", params.join(", ")),
            Expr::LambdaBlock { params, .. } => format!("{} -> {{ .. }}", params.join(", ")),
            Expr::Binary(l, op, r) => format!("{} {} {}", l.source_text(), op, r.source_text()),
            Expr::Unary(op, e) => format!("{}{}", op, e.source_text()),
            Expr::Ternary(c, a, b) => format!("{} ? {} : {}", c.source_text(), a.source_text(), b.source_text()),
            Expr::Index(a, b) => format!("{}[{}]", a.source_text(), b.source_text()),
            Expr::Cast(t, e) => format!("({}) {}", t, e.source_text()),
            Expr::Unknown(s) => s.clone(),
            Expr::If { cond, .. } => format!("if ({}) {{ .. }}", cond.source_text()),
        }
    }

    pub fn literal_str(&self) -> Option<&str> {
        match self {
            Expr::Literal(s) if s.len() >= 2 && s.starts_with('"') => Some(&s[1..s.len() - 1]),
            _ => None,
        }
    }
}

pub struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    /// 与 toks 对齐的字节偏移（语句区间定位用）
    bytes: Vec<usize>,
    /// 浅源文本
    pub src: String,
}

impl Parser {
    pub fn new(toks: Vec<Tok>, bytes: Vec<usize>, src: &str) -> Self {
        Self { toks, pos: 0, bytes, src: src.to_string() }
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn peek_at(&self, off: usize) -> Option<&Tok> {
        self.toks.get(self.pos + off)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn eat_sym(&mut self, s: &str) -> bool {
        if self.peek().is_some_and(|t| t.is_sym(s)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn ident(&mut self) -> Option<String> {
        match self.peek() {
            Some(Tok::Ident(s)) => {
                let v = s.clone();
                self.pos += 1;
                Some(v)
            }
            _ => None,
        }
    }

    /// 顶层：`expr (; expr)* EOS`（容忍缺分号）。记录每条语句起始字节。
    /// 语句级 `if/else` 解析为 [`Expr::If`]（块内语句递归入 then/otherwise）。
    pub fn parse_program_spanned(&mut self) -> Vec<(Expr, usize)> {
        let mut out = Vec::new();
        loop {
            while self.eat_sym(";") {}
            if self.peek().is_none() {
                break;
            }
            let save = self.pos;
            // if/else 语句级支持
            if matches!(self.peek(), Some(Tok::Ident(k)) if k == "if") {
                let start_byte = self.bytes.get(save).copied().unwrap_or(self.src.len());
                if let Some(e) = self.parse_if_stmt() {
                    out.push((e, start_byte));
                }
                continue;
            }
            // 孤儿 else（容错）：吞到下一个语句
            if matches!(self.peek(), Some(Tok::Ident(k)) if k == "else") {
                self.pos += 1;
                continue;
            }
            match self.parse_expr() {
                Some(e) => {
                    let start_byte = self.bytes.get(save).copied().unwrap_or(self.src.len());
                    out.push((e, start_byte));
                }
                None => {
                    self.pos = save;
                    // 吞一个 token 防死循环，原文留痕
                    let start = self.pos;
                    if self.next().is_none() {
                        break;
                    }
                    while self.peek().is_some() && !self.eat_sym(";") {
                        self.pos += 1;
                    }
                    let raw: String = self.toks[start..self.pos]
                        .iter()
                        .map(tok_text)
                        .collect::<Vec<_>>()
                        .join(" ");
                    if raw.trim().is_empty() {
                        break;
                    }
                    let start_byte = self.bytes.get(start).copied().unwrap_or(self.src.len());
                    out.push((Expr::Unknown(raw), start_byte));
                    if self.peek().is_none() {
                        break;
                    }
                }
            }
        }
        out
    }

    /// `if (cond) { stmts } [else ...]`：cond 为可解析表达式；块内为语句列表（容忍缺分号）。
    fn parse_if_stmt(&mut self) -> Option<Expr> {
        if !matches!(self.peek(), Some(Tok::Ident(k)) if k == "if") {
            return None;
        }
        self.pos += 1; // if
        self.eat_sym("(");
        let cond = self.parse_expr()?;
        self.eat_sym(")");
        let then = self.parse_stmt_block();
        let mut otherwise = Vec::new();
        if matches!(self.peek(), Some(Tok::Ident(k)) if k == "else") {
            self.pos += 1; // else
            if matches!(self.peek(), Some(Tok::Ident(k)) if k == "if") {
                // else if 链：递归单语句
                if let Some(nested) = self.parse_if_stmt() {
                    otherwise.push(nested);
                }
            } else {
                otherwise = self.parse_stmt_block();
            }
        }
        Some(Expr::If { cond: cond.into(), then, otherwise })
    }

    /// 语句块：`{ stmt* }` 或无括号单语句；无块时返回空 vec。
    fn parse_stmt_block(&mut self) -> Vec<Expr> {
        let mut out = Vec::new();
        if self.eat_sym("{") {
            loop {
                while self.eat_sym(";") {}
                if self.peek().is_none() {
                    break; // 容错：缺 }
                }
                if self.eat_sym("}") {
                    break;
                }
                let save = self.pos;
                if matches!(self.peek(), Some(Tok::Ident(k)) if k == "if") {
                    if let Some(e) = self.parse_if_stmt() {
                        out.push(e);
                    }
                    continue;
                }
                match self.parse_expr() {
                    Some(e) => out.push(e),
                    None => {
                        self.pos = save;
                        if self.next().is_none() {
                            break;
                        }
                        while self.peek().is_some() && !self.eat_sym(";") {
                            self.pos += 1;
                        }
                    }
                }
            }
        } else {
            // 无括号单语句
            while self.eat_sym(";") {}
            if let Some(Tok::Ident(k)) = self.peek() {
                if k == "if" {
                    if let Some(e) = self.parse_if_stmt() {
                        out.push(e);
                    }
                    return out;
                }
            }
            if let Some(e) = self.parse_expr() {
                out.push(e);
            }
        }
        out
    }

    /// 顶层：
    /// `expr (; expr)* EOS`，丢弃字节信息。
    pub fn parse_program(&mut self) -> Vec<Expr> {
        self.parse_program_spanned().into_iter().map(|(e, _)| e).collect()
    }

    // ------------------------------------------------------------------
    // 表达式层级
    // ------------------------------------------------------------------

    pub fn parse_expr(&mut self) -> Option<Expr> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Option<Expr> {
        if let Some(l) = self.try_parse_lambda() {
            return Some(l);
        }
        let lhs = self.parse_ternary()?;
        let ops = ["=", "+=", "-=", "*=", "/=", "%=", "<<=", ">>="];
        if let Some(Tok::Sym(op)) = self.peek() {
            if ops.contains(&op.as_str()) {
                let op = op.clone();
                self.pos += 1;
                let rhs = self.parse_assignment()?;
                return Some(Expr::Binary(lhs.into(), op, rhs.into()));
            }
        }
        Some(lhs)
    }

    /// lambda 预判：`ident ->` / `(a, b) ->`。
    fn try_parse_lambda(&mut self) -> Option<Expr> {
        let save = self.pos;
        if let Some(Tok::Ident(_)) = self.peek() {
            if self.peek_at(1).is_some_and(|t| t.is_sym("->")) {
                let p = self.ident().unwrap();
                self.pos += 1; // ->
                return Some(self.parse_lambda_body(vec![p]));
            }
        }
        if self.peek().is_some_and(|t| t.is_sym("(")) {
            let mut depth = 0usize;
            let mut j = self.pos;
            let mut params_raw: Vec<String> = Vec::new();
            let mut cur = String::new();
            let mut closed = false;
            while j < self.toks.len() {
                match &self.toks[j] {
                    Tok::Sym(s) if s == "(" => {
                        depth += 1;
                        if depth == 1 {
                            j += 1;
                            continue;
                        }
                    }
                    Tok::Sym(s) if s == ")" => {
                        depth -= 1;
                        if depth == 0 {
                            if !cur.trim().is_empty() {
                                params_raw.push(cur.trim().to_string());
                            }
                            closed = true;
                            j += 1;
                            break;
                        }
                    }
                    Tok::Sym(s) if s == "," && depth == 1 => {
                        params_raw.push(cur.trim().to_string());
                        cur.clear();
                        j += 1;
                        continue;
                    }
                    _ => {}
                }
                cur.push_str(&tok_text(&self.toks[j]));
                cur.push(' ');
                j += 1;
            }
            let arrow_follows = closed && self.toks.get(j).is_some_and(|t| t.is_sym("->"));
            if !arrow_follows {
                self.pos = save;
                return None;
            }
            let mut params = Vec::new();
            for p in &params_raw {
                let words: Vec<&str> = p.split_whitespace().collect();
                let Some(last) = words.last() else {
                    continue;
                };
                if words.len() > 2 || !last.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') {
                    self.pos = save;
                    return None;
                }
                params.push(last.to_string());
            }
            self.pos = j + 1;
            return Some(self.parse_lambda_body(params));
        }
        self.pos = save;
        None
    }

    fn parse_lambda_body(&mut self, params: Vec<String>) -> Expr {
        if self.peek().is_some_and(|t| t.is_sym("{")) {
            self.pos += 1;
            let mut stmts = Vec::new();
            loop {
                while self.eat_sym(";") {}
                if self.peek().is_none() || self.peek().is_some_and(|t| t.is_sym("}")) {
                    self.eat_sym("}");
                    break;
                }
                match self.parse_expr() {
                    Some(e) => stmts.push(e),
                    None => {
                        if self.next().is_none() {
                            break;
                        }
                    }
                }
            }
            Expr::LambdaBlock { params, stmts }
        } else {
            match self.parse_expr() {
                Some(e) => Expr::Lambda { params, body: e.into() },
                None => Expr::Unknown("->".into()),
            }
        }
    }

    fn parse_ternary(&mut self) -> Option<Expr> {
        let cond = self.parse_binary(1)?;
        if self.peek().is_some_and(|t| t.is_sym("?")) {
            self.pos += 1;
            let a = self.parse_expr()?;
            if !self.eat_sym(":") {
                return Some(cond);
            }
            let b = self.parse_assignment()?;
            return Some(Expr::Ternary(cond.into(), a.into(), b.into()));
        }
        Some(cond)
    }

    /// 二元优先级爬升：prec 越大优先级越高；`min_prec` 为左侧已绑定的层级。
    fn parse_binary(&mut self, min_prec: u8) -> Option<Expr> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Sym(s)) if s != "?" && s != ":" => s.clone(),
                _ => break,
            };
            let prec = match binary_prec(&op) {
                Some(p) => p,
                None => break,
            };
            if prec < min_prec {
                break;
            }
            self.pos += 1;
            let rhs = self.parse_binary(prec + 1)?;
            lhs = Expr::Binary(lhs.into(), op, rhs.into());
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        match self.peek() {
            Some(Tok::Sym(s)) if s == "!" || s == "-" || s == "+" || s == "~" => {
                let op = s.clone();
                self.pos += 1;
                let e = self.parse_unary()?;
                Some(Expr::Unary(op, e.into()))
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Option<Expr> {
        let mut e = self.parse_primary()?;
        loop {
            if self.peek().is_some_and(|t| t.is_sym(".")) {
                let save = self.pos;
                self.pos += 1;
                let Some(name) = self.ident() else {
                    self.pos = save;
                    break;
                };
                // 泛型方法实参 `.name<...>(`
                if self.peek().is_some_and(|t| t.is_sym("(")) {
                    let args = self.parse_call_args();
                    e = Expr::MethodCall { receiver: Some(e.into()), name, args, type_arg: None };
                } else if self.peek().is_some_and(|t| t.is_sym("<")) {
                    if let Some(ta) = self.try_eat_type_args() {
                        if self.peek().is_some_and(|t| t.is_sym("(")) {
                            let args = self.parse_call_args();
                            e = Expr::MethodCall { receiver: Some(e.into()), name, args, type_arg: Some(ta) };
                            continue;
                        }
                    }
                    self.pos = save;
                    break;
                } else {
                    e = Expr::FieldAccess(e.into(), name);
                }
                continue;
            }
            if self.peek().is_some_and(|t| t.is_sym("::")) {
                let save = self.pos;
                self.pos += 1;
                match self.next() {
                    Some(Tok::Ident(m)) if m == "new" => {
                        e = Expr::Unknown(format!("{}::new", e.source_text()));
                    }
                    // 其他非 ident 形态（如基本类型数组 `int[]::new`）→ 回退
                    Some(Tok::Ident(m)) => {
                        e = Expr::MethodRef(e.into(), m);
                    }
                    _ => {
                        self.pos = save;
                        break;
                    }
                }
                continue;
            }
            if self.peek().is_some_and(|t| t.is_sym("[")) {
                self.pos += 1;
                let idx = self.parse_expr()?;
                if !self.eat_sym("]") {
                    break;
                }
                e = Expr::Index(e.into(), idx.into());
                continue;
            }
            break;
        }
        Some(e)
    }

    fn parse_call_args(&mut self) -> Vec<Expr> {
        let mut args = Vec::new();
        if !self.eat_sym("(") {
            return args;
        }
        if self.eat_sym(")") {
            return args;
        }
        loop {
            match self.parse_assignment() {
                Some(a) => args.push(a),
                None => self.skip_to_arg_boundary(),
            }
            if self.eat_sym(",") {
                continue;
            }
            self.eat_sym(")");
            break;
        }
        args
    }

    fn skip_to_arg_boundary(&mut self) {
        let mut depth = 0usize;
        while let Some(t) = self.peek() {
            match t {
                Tok::Sym(s) if s == "(" => {
                    depth += 1;
                    self.pos += 1;
                }
                Tok::Sym(s) if s == ")" => {
                    if depth == 0 {
                        return;
                    }
                    depth -= 1;
                    self.pos += 1;
                }
                Tok::Sym(s) if s == "," && depth == 0 => return,
                _ => self.pos += 1,
            }
        }
    }

    /// 尝试吞掉 `<Type>` 泛型段，返回第一个类型参数；不匹配则回退。
    fn try_eat_type_args(&mut self) -> Option<String> {
        let save = self.pos;
        if !self.eat_sym("<") {
            return None;
        }
        let mut depth = 1usize;
        let mut first: Option<String> = None;
        let mut cur = String::new();
        while self.pos < self.toks.len() {
            match &self.toks[self.pos] {
                Tok::Sym(s) if s == "<" => {
                    depth += 1;
                    self.pos += 1;
                }
                Tok::Sym(s) if s == ">" => {
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        if first.is_none() && !cur.is_empty() {
                            first = Some(cur.clone());
                        }
                        return first;
                    }
                }
                Tok::Sym(s) if s == ">>" => {
                    depth -= 2;
                    self.pos += 1;
                    if depth <= 0 {
                        if first.is_none() && !cur.is_empty() {
                            first = Some(cur.clone());
                        }
                        return first;
                    }
                }
                Tok::Sym(s) if s == "," => {
                    if depth == 1 && first.is_none() && !cur.is_empty() {
                        first = Some(cur.clone());
                    }
                    cur.clear();
                    self.pos += 1;
                }
                Tok::Ident(s) => {
                    if cur.is_empty() {
                        cur = s.clone();
                    }
                    self.pos += 1;
                }
                Tok::Sym(s) if s == "?" || s == "." => {
                    cur.clear();
                    self.pos += 1;
                }
                _ => {
                    self.pos = save;
                    return None;
                }
            }
        }
        self.pos = save;
        None
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        match self.peek().cloned() {
            Some(Tok::StrLit(s)) => {
                self.pos += 1;
                Some(Expr::Literal(s))
            }
            Some(Tok::NumLit(s)) => {
                self.pos += 1;
                Some(Expr::Literal(s))
            }
            Some(Tok::CharLit(s)) => {
                self.pos += 1;
                Some(Expr::Literal(s))
            }
            Some(Tok::Ident(s)) if s == "new" => {
                self.pos += 1;
                let mut type_name = self.ident()?;
                while self.peek().is_some_and(|t| t.is_sym(".")) {
                    self.pos += 1;
                    type_name.push('.');
                    type_name.push_str(&self.ident().unwrap_or_default());
                }
                let type_arg = if self.peek().is_some_and(|t| t.is_sym("<")) {
                    self.try_eat_type_args()
                } else {
                    None
                };
                let args = if self.peek().is_some_and(|t| t.is_sym("(")) {
                    self.parse_call_args()
                } else {
                    vec![]
                };
                Some(Expr::New { type_name, type_arg, args })
            }
            Some(Tok::Ident(id)) => {
                self.pos += 1;
                match id.as_str() {
                    "true" | "false" | "null" => return Some(Expr::Literal(id)),
                    _ => {}
                }
                if id == "this" {
                    return Some(Expr::Ident("this".into()));
                }
                // User.class
                if self.peek().is_some_and(|t| t.is_sym(".")) && self.peek_at(1).is_some_and(|t| matches!(t, Tok::Ident(f) if f == "class")) {
                    self.pos += 2;
                    return Some(Expr::ClassRef(id));
                }
                Some(Expr::Ident(id))
            }
            Some(Tok::Sym(s)) if s == "(" => {
                // 强转或括号子式
                if matches!(self.peek_at(1), Some(Tok::Ident(t)) if matches!(t.as_str(), "String" | "int" | "long" | "double" | "float" | "boolean" | "short" | "byte" | "char" | "Object"))
                    && self.peek_at(2).is_some_and(|t| t.is_sym(")"))
                {
                    let t = match self.next() {
                        Some(Tok::Ident(t)) => t,
                        _ => unreachable!(),
                    };
                    self.pos += 1; // )
                    let inner = self.parse_unary()?;
                    return Some(Expr::Cast(t, inner.into()));
                }
                self.pos += 1; // (
                let save = self.pos;
                let inner = self.parse_expr();
                match inner {
                    Some(e) if self.eat_sym(")") => Some(e),
                    _ => {
                        self.pos = save;
                        None
                    }
                }
            }
            _ => None,
        }
    }
}

fn tok_text(t: &Tok) -> String {
    match t {
        Tok::StrLit(s) | Tok::CharLit(s) | Tok::NumLit(s) | Tok::Sym(s) | Tok::Ident(s) => s.clone(),
    }
}

fn binary_prec(op: &str) -> Option<u8> {
    Some(match op {
        "||" => 1,
        "&&" => 2,
        "|" => 3,
        "^" => 4,
        "&" => 5,
        "==" | "!=" => 6,
        "<" | ">" | "<=" | ">=" => 7,
        "<<" | ">>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        _ => return None,
    })
}

/// 便捷入口：Java 源片段 → 顶层表达式列表（注释已由 lexer 跳过）。
pub fn parse_java(src: &str) -> Vec<Expr> {
    parse_java_spanned(src).into_iter().map(|(e, _)| e).collect()
}

/// 便捷入口（带语句起始字节）：顶层表达式 + 每条顶层语句首 token 的字节偏移。
pub fn parse_java_spanned(src: &str) -> Vec<(Expr, usize)> {
    let spanned = super::lexer::lex_spanned(src);
    let mut toks = Vec::with_capacity(spanned.len());
    let mut bytes = Vec::with_capacity(spanned.len());
    for s in spanned {
        toks.push(s.tok);
        bytes.push(s.byte);
    }
    let mut p = Parser::new(toks, bytes, src);
    p.parse_program_spanned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chain_and_lambda() {
        let exprs = parse_java(
            r#"userMapper.selectList(new LambdaQueryWrapper<User>().eq(User::getName, "Tom").gt(User::getAge, 18))"#,
        );
        assert_eq!(exprs.len(), 1, "exprs = {exprs:#?}");
        match &exprs[0] {
            Expr::MethodCall { receiver, name, args, .. } => {
                assert_eq!(name, "selectList");
                assert!(receiver.is_none() || matches!(receiver.as_deref(), Some(Expr::Ident(_))));
                match &args[0] {
                    Expr::MethodCall { name, .. } if name == "gt" => {}
                    other => panic!("expected chain tail gt, got {other:?}"),
                }
            }
            other => panic!("expected selectList call, got {other:?}"),
        }
    }

    #[test]
    fn lambda_block() {
        let exprs = parse_java("w -> { w.eq(User::getId, 1); w.orderByDesc(User::getAge); }");
        match &exprs[0] {
            Expr::LambdaBlock { params, stmts } => {
                assert_eq!(params, &vec!["w".to_string()]);
                assert_eq!(stmts.len(), 2);
            }
            other => panic!("expected lambda block, got {other:?}"),
        }
    }

    #[test]
    fn string_concat_binary() {
        let exprs = parse_java(r#"wrapper.apply("amount = amount * " + rate)"#);
        match &exprs[0] {
            Expr::MethodCall { args, .. } => match &args[0] {
                Expr::Binary(l, op, r) => {
                    assert_eq!(op, "+");
                    assert!(matches!(l.as_ref(), Expr::Literal(_)));
                    assert!(matches!(r.as_ref(), Expr::Ident(_)));
                }
                other => panic!("expected binary, got {other:?}"),
            },
            other => panic!("expected call, got {other:?}"),
        }
    }

    #[test]
    fn ternary_and_boolean() {
        let exprs = parse_java("w.eq(flag ? a : b, c > 1 ? 'x' : 'y')");
        assert_eq!(exprs.len(), 1, "exprs = {exprs:#?}");
        match &exprs[0] {
            Expr::MethodCall { args, .. } => {
                assert!(matches!(args[0], Expr::Ternary(..)));
                assert!(matches!(args[1], Expr::Ternary(..)));
            }
            other => panic!("expected call, got {other:?}"),
        }
    }

    #[test]
    fn assignment_and_variable_chain() {
        let exprs = parse_java("LambdaQueryWrapper<User> w = new LambdaQueryWrapper<>();");
        // 声明语句含泛型声明 `LambdaQueryWrapper<User> w`——文本级解析降级容忍。
        // 只要没有 panic 且产出非空即可（具体形态不限定）。
        assert!(!exprs.is_empty());
        let wrapped = parse_java("x = wrapper.eq(User::getId, 1)");
        match &wrapped[0] {
            Expr::Binary(l, op, _) => {
                assert_eq!(op, "=");
                assert!(matches!(l.as_ref(), Expr::Ident(x) if x == "x"));
            }
            other => panic!("expected assignment, got {other:?}"),
        }
    }
}
