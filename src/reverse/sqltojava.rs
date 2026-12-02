//! SQL → Java（MyBatis-Plus Wrapper 代码）反向生成。
//!
//! v1 支持矩阵（能力边界内映射，不能映射的结构给降级提示）：
//!  - SELECT：列/别名/DISTINCT、WHERE（AND/OR 层级 + IN/BETWEEN/LIKE/NULL）、
//!    GROUP BY、ORDER BY、LIMIT → QueryWrapper 链
//!  - UPDATE/DELETE：SET 值 / WHERE → UpdateWrapper / QueryWrapper
//!  - 子查询条件 → inSql / apply 透传；复杂函数列/JOIN → notes 降级说明

use crate::i18n::{Lang, tr};
use crate::names;

#[derive(Clone, Debug, Default)]
pub struct GeneratedJava {
    pub code: String,
    /// 降级/不支持提示（JOIN、UNION、HAVING 聚合等）
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------
// SQL 词法
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum SqlTok {
    Word(String),
    Str(String),
    Num(String),
    Sym(String),
}

const SQL_KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "AND", "OR", "NOT", "IN", "BETWEEN", "LIKE", "IS", "NULL",
    "GROUP", "BY", "HAVING", "ORDER", "ASC", "DESC", "LIMIT", "OFFSET", "DISTINCT",
    "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "JOIN", "INNER", "LEFT", "RIGHT",
    "FULL", "ON", "AS", "UNION", "ALL", "EXISTS", "CASE", "WHEN", "THEN", "ELSE", "END",
];

impl SqlTok {
    pub fn word(&self) -> Option<&str> {
        match self {
            SqlTok::Word(w) => Some(w),
            _ => None,
        }
    }
    pub fn is_kw(&self, kw: &str) -> bool {
        self.word().is_some_and(|w| w.eq_ignore_ascii_case(kw))
    }
}

pub fn lex_sql(sql: &str) -> Vec<SqlTok> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '-' && i + 1 < chars.len() && chars[i + 1] == '-' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '\'' {
            let mut j = i + 1;
            let mut s = String::new();
            while j < chars.len() {
                if chars[j] == '\'' && j + 1 < chars.len() && chars[j + 1] == '\'' {
                    s.push('\'');
                    j += 2;
                    continue;
                }
                if chars[j] == '\'' {
                    break;
                }
                s.push(chars[j]);
                j += 1;
            }
            out.push(SqlTok::Str(s));
            i = j + 1;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.' || chars[i] == 'e' || chars[i] == 'E') {
                i += 1;
            }
            out.push(SqlTok::Num(chars[start..i].iter().collect()));
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '.' || chars[i] == '`') {
                i += 1;
            }
            out.push(SqlTok::Word(chars[start..i].iter().collect()));
            continue;
        }
        out.push(SqlTok::Sym(c.to_string()));
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// 条件模型（解析产物）
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Cond {
    Cmp { col: String, op: String, val: Value },
    IsNull { col: String, negated: bool },
    InList { col: String, negated: bool, values: Vec<Value> },
    Between { col: String, from: Value, to: Value },
    Like { col: String, negated: bool, pattern: String },
    Raw { text: String },
    Group { negated: bool, connector: &'static str, children: Vec<Cond> },
}

#[derive(Clone, Debug)]
enum Value {
    Str(String),
    Num(String),
    Null,
    /// 子查询 / 函数（片段原文）
    Expr(String),
}

impl Value {
    fn java_literal(&self) -> String {
        match self {
            Value::Str(s) => jl(s),
            Value::Num(n) => n.clone(),
            Value::Null => "null".into(),
            Value::Expr(e) => e.clone(),
        }
    }
}

/// 转义 Java 字符串字面量内容：双引号、反斜杠与控制字符。
fn escape_java_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// 带引号并转义的 Java 字符串字面量。
fn jl(s: &str) -> String {
    format!("\"{}\"", escape_java_string(s))
}

// ---------------------------------------------------------------------------
// 主入口
// ---------------------------------------------------------------------------

pub fn sql_to_java(sql: &str, entity: Option<&str>) -> GeneratedJava {
    sql_to_java_lang(sql, entity, Lang::default())
}

/// 同 [`sql_to_java`]，但按指定语言生成 notes 文案。
pub fn sql_to_java_lang(sql: &str, entity: Option<&str>, lang: Lang) -> GeneratedJava {
    let toks = lex_sql(sql);
    let mut p = SqlParser { toks, pos: 0, lang };
    p.parse_statement(entity.unwrap_or("Entity"))
}

struct SqlParser {
    toks: Vec<SqlTok>,
    pos: usize,
    lang: Lang,
}

impl SqlParser {
    fn peek(&self) -> Option<&SqlTok> {
        self.toks.get(self.pos)
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.peek().is_some_and(|t| t.is_kw(kw)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn keyword_ahead(&self) -> Option<String> {
        self.peek()
            .and_then(|t| t.word())
            .map(|w| w.to_ascii_uppercase())
            .filter(|w| SQL_KEYWORDS.contains(&w.as_str()))
    }

    /// 扫到下一个 stop 关键字（不含），返回区间文本（吃掉所有 token 直到 stop/结尾/逗号）。
    fn scan_until_keyword(&mut self, stops: &[&str]) -> String {
        let start = self.pos;
        loop {
            if let Some(kw) = self.keyword_ahead() {
                if stops.contains(&kw.as_str()) {
                    break;
                }
            }
            if self.pos >= self.toks.len() {
                break;
            }
            // 逗号（顶层）为段边界
            if let Some(SqlTok::Sym(s)) = self.toks.get(self.pos) {
                if s == "," {
                    break;
                }
            }
            self.pos += 1;
        }
        render_tokens(&self.toks[start..self.pos])
    }

    fn parse_statement(&mut self, entity: &str) -> GeneratedJava {
        let mut out = GeneratedJava::default();
        if self.eat_kw("SELECT") {
            let distinct = self.eat_kw("DISTINCT");
            // SELECT 列（到 FROM）
            let cols = self.parse_select_columns();
            if !self.eat_kw("FROM") {
                out.notes.push(tr(self.lang, "note_no_from", &[]));
                return out;
            }
            let table = self.scan_until_keyword(&["WHERE", "GROUP", "ORDER", "LIMIT"]);
            if table.to_ascii_uppercase().contains(" JOIN ") || table.to_ascii_uppercase().contains(',') {
                out.notes.push(tr(self.lang, "note_join_raw", &[]));
            }
            let where_ = if self.eat_kw("WHERE") { self.parse_conditions() } else { vec![] };
            let mut group_by = Vec::new();
            if self.eat_kw("GROUP") && self.eat_kw("BY") {
                let g = self.scan_until_keyword(&["HAVING", "ORDER", "LIMIT"]);
                group_by = g.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
            let mut having = None;
            if self.eat_kw("HAVING") {
                let h = self.scan_until_keyword(&["ORDER", "LIMIT"]);
                having = Some(h);
            }
            let mut order_by = Vec::new();
            while self.eat_kw("ORDER") && self.eat_kw("BY") {
                loop {
                    let col = self.scan_until_keyword(&["ASC", "DESC", "LIMIT", "ORDER"]);
                    if col.is_empty() {
                        break;
                    }
                    let asc = if self.eat_kw("DESC") { false } else { self.eat_kw("ASC"); true };
                    order_by.push((col, asc));
                    if !matches!(self.peek(), Some(SqlTok::Sym(s)) if s == ",") {
                        break;
                    }
                    self.pos += 1;
                }
            }
            let mut limit = None;
            if self.eat_kw("LIMIT") {
                let a = self.scan_until_keyword(&["ORDER"]);
                limit = Some(a);
            }

            // ---- 生成：链式调用直接挂构造器，末行统一补分号 ----
            let mut b = JavaBuilder::new();
            b.line(format!("QueryWrapper<{}> wrapper = new QueryWrapper<{}>()", entity, entity), 0);
            let mut select_items: Vec<String> = Vec::new();
            if distinct {
                select_items.push(jl("DISTINCT"));
                out.notes.push(tr(self.lang, "note_distinct", &[]));
            }
            select_items.extend(cols.iter().map(|c| jl(c)));
            if !select_items.is_empty() {
                b.line(format!(".select({})", select_items.join(", ")), 1);
            }
            emit_where(&mut b, &where_, self.lang, &mut out);
            for g in group_by {
                b.line(format!(".groupBy({})", jl(&g)), 1);
            }
            if let Some(h) = having {
                b.line(format!(".having({})", jl(&h)), 1);
                out.notes.push(tr(self.lang, "note_having", &[]));
            }
            for (col, asc) in order_by {
                let m = if asc { "orderByAsc" } else { "orderByDesc" };
                b.line(format!(".{}({})", m, jl(&col)), 1);
            }
            if let Some(l) = limit {
                if l.to_ascii_lowercase().starts_with("limit") {
                    b.line(format!(".last({})", jl(&l)), 1);
                } else {
                    b.line(format!(".last({})", jl(&format!("LIMIT {}", l))), 1);
                }
            }
            b.finish();
            out.code = b.code;
            return out;
        }
        if self.eat_kw("UPDATE") {
            let table = self.scan_until_keyword(&["SET", "WHERE"]);
            let mut sets: Vec<(String, Value)> = Vec::new();
            let mut raw_sets: Vec<String> = Vec::new();
            if self.eat_kw("SET") {
                loop {
                    let col = self.scan_until_keyword(&["WHERE"]);
                    // col 形如 `name = 'Tom'` / `count = count + 1`
                    if col.is_empty() {
                        break;
                    }
                    if let Some(assign_idx) = col.find('=') {
                        let c = col[..assign_idx].trim().to_string();
                        let v = col[assign_idx + 1..].trim().to_string();
                        let parsed = if v.eq_ignore_ascii_case("null") {
                            Some(Value::Null)
                        } else if v.starts_with('\'') && v.ends_with('\'') && v.len() >= 2 {
                            Some(Value::Str(v[1..v.len() - 1].to_string()))
                        } else if !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') {
                            Some(Value::Num(v.clone()))
                        } else {
                            None
                        };
                        match parsed {
                            Some(val) => sets.push((c, val)),
                            None => raw_sets.push(format!("{} = {}", c, v)),
                        }
                    }
                    if !matches!(self.peek(), Some(SqlTok::Sym(s)) if s == ",") {
                        break;
                    }
                    self.pos += 1;
                }
            }
            let where_ = if self.eat_kw("WHERE") { self.parse_conditions() } else { vec![] };
            let mut b = JavaBuilder::new();
            b.line(format!("UpdateWrapper<{}> wrapper = new UpdateWrapper<{}>()", entity, entity), 0);
            let _ = table;
            for (c, v) in sets {
                b.line(format!(".set({}, {})", jl(&c), v.java_literal()), 1);
            }
            for r in raw_sets {
                b.line(format!(".setSql({})", jl(&r)), 1);
                out.notes.push(tr(self.lang, "note_setsql_expr", &[r.as_str()]));
            }
            emit_where(&mut b, &where_, self.lang, &mut out);
            b.finish();
            out.code = b.code;
            return out;
        }
        if self.eat_kw("DELETE") {
            self.eat_kw("FROM");
            let _table = self.scan_until_keyword(&["WHERE"]);
            let where_ = if self.eat_kw("WHERE") { self.parse_conditions() } else { vec![] };
            let mut b = JavaBuilder::new();
            b.line(format!("QueryWrapper<{}> wrapper = new QueryWrapper<{}>()", entity, entity), 0);
            emit_where(&mut b, &where_, self.lang, &mut out);
            b.finish();
            out.code = b.code;
            return out;
        }
        if self.eat_kw("INSERT") {
            out.notes.push(tr(self.lang, "note_insert", &[]));
            return out;
        }
        out.notes.push(tr(self.lang, "note_unknown_stmt", &[]));
        out
    }

    fn parse_select_columns(&mut self) -> Vec<String> {
        let mut cols = Vec::new();
        let mut start = self.pos;
        let mut depth = 0i32;
        let mut i = self.pos;
        while i < self.toks.len() {
            match &self.toks[i] {
                SqlTok::Word(w) if w.eq_ignore_ascii_case("FROM") && depth == 0 => break,
                SqlTok::Word(w) if w.eq_ignore_ascii_case("AS") => {
                    // 别名纳入列
                    i += 2;
                    continue;
                }
                SqlTok::Sym(s) if s == "(" => depth += 1,
                SqlTok::Sym(s) if s == ")" => depth -= 1,
                SqlTok::Sym(s) if s == "," && depth == 0 => {
                    let text = render_tokens(&self.toks[start..i]);
                    if !text.is_empty() {
                        cols.push(text);
                    }
                    start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        let text = render_tokens(&self.toks[start..i]);
        if !text.is_empty() {
            cols.push(text);
        }
        // 推进到 FROM 之前（i 即停点）
        self.pos = i;
        cols
    }

    /// WHERE 条件：OR 优先级最低；`a=1 AND b=2 OR c=3` → [(a AND b) OR c]。
    fn parse_conditions(&mut self) -> Vec<Cond> {
        let first = self.parse_and();
        if !self.peek_kw_is("OR") {
            return first;
        }
        // 存在 OR：and 组逐个折叠成 or 组
        let mut groups = vec![and_group(first)];
        while self.eat_kw("OR") {
            let right = self.parse_and();
            groups.push(and_group(right));
        }
        vec![Cond::Group { negated: false, connector: "or", children: groups }]
    }

    fn peek_kw_is(&self, kw: &str) -> bool {
        self.peek().is_some_and(|t| t.is_kw(kw))
    }

    fn parse_and(&mut self) -> Vec<Cond> {
        let mut out = vec![self.parse_unit()];
        while self.eat_kw("AND") {
            out.push(self.parse_unit());
        }
        out
    }

    fn parse_unit(&mut self) -> Cond {
        if matches!(self.peek(), Some(SqlTok::Sym(s)) if s == "(") {
            self.pos += 1;
            let inner = self.parse_conditions();
            // 与 my parse_conditions 的 OR 折叠协同：单元素直接返回避免双括号
            if self.peek().is_some_and(|t| matches!(t, SqlTok::Sym(s) if s == ")")) {
                self.pos += 1;
                if inner.len() == 1 {
                    return inner.into_iter().next().unwrap();
                }
                return Cond::Group { negated: false, connector: "and", children: inner };
            }
            return Cond::Group { negated: false, connector: "and", children: inner };
        }
        if self.eat_kw("NOT") {
            let c = self.parse_unit();
            return Cond::Group { negated: true, connector: "and", children: vec![c] };
        }
        // 列名：单个词（lexer 已把 `t.col` 合并为一个 Word）
        let col = match self.peek() {
            Some(SqlTok::Word(w)) => {
                let c = w.clone();
                self.pos += 1;
                c
            }
            _ => return Cond::Raw { text: render_tokens(&self.toks[self.pos.min(self.toks.len())..]) },
        };
        // 操作符：=、!=、<>、<、>、<=、>=
        let op = {
            let mut o = String::new();
            while let Some(t) = self.toks.get(self.pos) {
                match t {
                    SqlTok::Sym(s) if ["=", "!=", "<", ">", "<=", ">="].contains(&s.as_str()) => {
                        o.push_str(s);
                        self.pos += 1;
                    }
                    _ => break,
                }
            }
            o
        };
        if !col.is_empty() {
            if self.eat_kw("IS") {
                let negated = self.eat_kw("NOT");
                self.eat_kw("NULL");
                return Cond::IsNull { col, negated };
            }
            if self.eat_kw("IN") {
                // ( v, v, ... ) 或 ( SELECT ... )
                let inner = self.take_paren();
                if inner.to_ascii_uppercase().contains("SELECT") {
                    return Cond::Raw { text: format!("{} IN ({})", col, inner) };
                }
                let negated = false;
                let mut values = Vec::new();
                for piece in inner.split(',') {
                    if piece.trim().is_empty() {
                        continue;
                    }
                    values.push(value_from_token(piece.trim()));
                }
                if values.is_empty() {
                    return Cond::Raw { text: format!("{} IN ()", col) };
                }
                return Cond::InList { col, negated, values };
            }
            if self.eat_kw("BETWEEN") {
                let a = self.take_value();
                self.eat_kw("AND");
                let b = self.take_value();
                return Cond::Between { col, from: a, to: b };
            }
            if self.eat_kw("LIKE") {
                let v = self.take_value_text();
                return Cond::Like { col, negated: false, pattern: v };
            }
            if self.eat_kw("NOT") {
                if self.eat_kw("IN") {
                    let inner = self.take_paren();
                    if inner.to_ascii_uppercase().contains("SELECT") {
                        return Cond::Raw { text: format!("{} NOT IN ({})", col, inner) };
                    }
                    let mut values = Vec::new();
                    for piece in inner.split(',') {
                        if piece.trim().is_empty() {
                            continue;
                        }
                        values.push(value_from_token(piece.trim()));
                    }
                    return Cond::InList { col, negated: true, values };
                }
                if self.eat_kw("LIKE") {
                    let v = self.take_value_text();
                    return Cond::Like { col, negated: true, pattern: v };
                }
            }
            if !op.is_empty() {
                let val = match self.take_value() {
                    Value::Expr(text) if text.to_ascii_uppercase().starts_with("SELECT") => {
                        // 右侧子查询：吃掉括号内整段
                        Value::Expr(format!("{}", self.take_paren_for_sub(&text)))
                    }
                    other => other,
                };
                return Cond::Cmp { col, op, val };
            }
            // 无法识别 → raw 兜底（当前 token 起渲染）
            return Cond::Raw { text: format!("{} {}", col, op) };
        }
        Cond::Raw { text: render_tokens(&self.toks[self.pos.min(self.toks.len())..]) }
    }

    /// 取一个值 token（字符串/数字/词），关键词与 `,` 停止。
    fn take_value(&mut self) -> Value {
        match self.peek().cloned() {
            Some(SqlTok::Str(s)) => {
                self.pos += 1;
                Value::Str(s)
            }
            Some(SqlTok::Num(n)) => {
                self.pos += 1;
                Value::Num(n)
            }
            Some(SqlTok::Word(w)) => {
                if w.eq_ignore_ascii_case("null") {
                    self.pos += 1;
                    return Value::Null;
                }
                // 非 NULL 的词：表达式（列引用/函数名）
                self.pos += 1;
                // 函数形态：name( → 吞括号
                if matches!(self.peek(), Some(SqlTok::Sym(s)) if s == "(") {
                    let args = self.take_paren();
                    return Value::Expr(format!("{}({})", w, args));
                }
                if matches!(self.peek(), Some(SqlTok::Sym(s)) if s == "(") {
                    Value::Expr(w)
                } else {
                    Value::Expr(w)
                }
            }
            _ => Value::Expr(String::new()),
        }
    }

    /// 取值文本（LIKE 模式等）。
    fn take_value_text(&mut self) -> String {
        match self.peek().cloned() {
            Some(SqlTok::Str(s)) => {
                self.pos += 1;
                format!("'{}'", s)
            }
            Some(SqlTok::Num(n)) => {
                self.pos += 1;
                n
            }
            Some(SqlTok::Word(w)) => {
                self.pos += 1;
                w
            }
            _ => String::new(),
        }
    }

    /// 右侧子查询：把已取词与括号内容拼回。
    fn take_paren_for_sub(&mut self, head: &str) -> String {
        if matches!(self.peek(), Some(SqlTok::Sym(s)) if s == "(") {
            let inner = self.take_paren();
            format!("{} ({})", head, inner)
        } else {
            head.to_string()
        }
    }

    /// 吞掉 `( ... )` 返回内部渲染文本。
    fn take_paren(&mut self) -> String {
        if !matches!(self.peek(), Some(SqlTok::Sym(s)) if s == "(") {
            return String::new();
        }
        let mut depth = 0i32;
        let start = self.pos + 1;
        while let Some(t) = self.toks.get(self.pos) {
            if let SqlTok::Sym(s) = t {
                if s == "(" {
                    depth += 1;
                }
                if s == ")" {
                    depth -= 1;
                    if depth == 0 {
                        let inner = render_tokens(&self.toks[start..self.pos]);
                        self.pos += 1;
                        return inner;
                    }
                }
            }
            self.pos += 1;
        }
        render_tokens(&self.toks[start..])
    }
}

fn and_group(conds: Vec<Cond>) -> Cond {
    if conds.len() == 1 {
        conds.into_iter().next().unwrap()
    } else {
        Cond::Group { negated: false, connector: "and", children: conds }
    }
}

fn value_from_token(t: &str) -> Value {
    let t = t.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("null") {
        return Value::Null;
    }
    if t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2 {
        return Value::Str(t[1..t.len() - 1].to_string());
    }
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c == '+') {
        return Value::Num(t.to_string());
    }
    Value::Expr(t.to_string())
}

fn render_tokens(toks: &[SqlTok]) -> String {
    let mut out = String::new();
    let mut prev_word = false;
    for t in toks {
        let (text, is_word) = match t {
            SqlTok::Word(w) => (w.clone(), true),
            SqlTok::Str(s) => (format!("'{}'", s), false),
            SqlTok::Num(n) => (n.clone(), false),
            SqlTok::Sym(s) => (s.clone(), false),
        };
        if prev_word && is_word {
            out.push(' ');
        } else if !out.is_empty() && !matches!(t, SqlTok::Sym(s) if s == ",") {
            out.push(' ');
        } else if !out.is_empty() {
            out.push(' ');
        }
        // 修正：统一空格连接，逗号后加空格
        out.push_str(&text);
        prev_word = is_word;
    }
    // 清理符号前后多余空格
    out.replace(" (", "(").replace("( ", "(").replace(" )", ")").replace(" =", "=").replace("= ", "=").replace(" ,", ",").replace(", ", ", ").replace("  ", " ").trim().to_string()
}

fn emit_where(b: &mut JavaBuilder, conds: &[Cond], lang: Lang, out: &mut GeneratedJava) {
    for c in conds {
        match c {
            Cond::Cmp { col, op, val } => {
                let method = match op.as_str() {
                    "=" => "eq",
                    "!=" => "ne",
                    "<>" => "ne",
                    ">" => "gt",
                    ">=" => "ge",
                    "<" => "lt",
                    "<=" => "le",
                    other => {
                        out.notes.push(tr(lang, "note_op_apply", &[other]));
                        b.line(format!(".apply({})", jl(&format!("{} {} {}", col, other, val.java_literal()))), 1);
                        continue;
                    }
                };
                b.line(format!(".{}({}, {})", method, jl(col), val.java_literal()), 1);
                if matches!(val, Value::Expr(_)) {
                    out.notes.push(tr(lang, "note_expr_value", &[col]));
                }
            }
            Cond::IsNull { col, negated } => {
                let m = if *negated { "isNotNull" } else { "isNull" };
                b.line(format!(".{}({})", m, jl(col)), 1);
            }
            Cond::InList { col, negated, values } => {
                let items: Vec<String> = values.iter().map(|v| v.java_literal()).collect();
                let m = if *negated { "notIn" } else { "in" };
                b.line(format!(".{}({}, {})", m, jl(col), items.join(", ")), 1);
            }
            Cond::Between { col, from, to } => {
                b.line(format!(".between({}, {}, {})", jl(col), from.java_literal(), to.java_literal()), 1);
            }
            Cond::Like { col, negated, pattern } => {
                // 'x%' → likeRight，'%x' → likeLeft，'%x%' → like
                let p = pattern.trim_matches('\'');
                let (m, v) = if p.starts_with('%') && p.ends_with('%') && p.len() > 1 {
                    ("like", p[1..p.len() - 1].to_string())
                } else if p.starts_with('%') {
                    ("likeLeft", p[1..].to_string())
                } else if p.ends_with('%') {
                    ("likeRight", p[..p.len() - 1].to_string())
                } else {
                    ("like", p.to_string())
                };
                let m = if *negated { format!("not{}", capitalize(m)) } else { m.to_string() };
                b.line(format!(".{}({}, {})", m, jl(col), jl(&v)), 1);
            }
            Cond::Raw { text } => {
                if !text.trim().is_empty() {
                    out.notes.push(tr(lang, "note_raw_cond", &[text]));
                    b.line(format!(".apply({})", jl(text)), 1);
                }
            }
            Cond::Group { negated, connector, children } => {
                // MP 正确形态：`.and(w -> w.eq(a).or().eq(b))`
                // or 组用无参 .or() 链接（外层包 and / not），and 组直接链。
                let parts: Vec<String> = children
                    .iter()
                    .map(|c| cond_inline_text(c, lang, out))
                    .filter(|s| !s.is_empty())
                    .collect();
                if parts.is_empty() {
                    continue;
                }
                let joined = if *connector == "or" {
                    parts.join(".or()")
                } else {
                    parts.join("")
                };
                if *negated {
                    b.line(format!(".not(w -> w{})", joined), 1);
                } else {
                    b.line(format!(".and(w -> w{})", joined), 1);
                }
            }
        }
    }
}

/// 单条件的内联链文本（`.eq("a", 1)` 形态；组递归）。
fn cond_inline_text(c: &Cond, lang: Lang, out: &mut GeneratedJava) -> String {
    match c {
        Cond::Cmp { col, op, val } => {
            let method = match op.as_str() {
                "=" => "eq",
                "!=" | "<>" => "ne",
                ">" => "gt",
                ">=" => "ge",
                "<" => "lt",
                "<=" => "le",
                other => {
                    out.notes.push(tr(lang, "note_op_apply", &[other]));
                    return format!(".apply({})", jl(&format!("{} {} {}", col, other, val.java_literal())));
                }
            };
            if matches!(val, Value::Expr(_)) {
                out.notes.push(tr(lang, "note_expr_value", &[col]));
            }
            format!(".{}({}, {})", method, jl(col), val.java_literal())
        }
        Cond::IsNull { col, negated } => {
            let m = if *negated { "isNotNull" } else { "isNull" };
            format!(".{}({})", m, jl(col))
        }
        Cond::InList { col, negated, values } => {
            let items: Vec<String> = values.iter().map(|v| v.java_literal()).collect();
            let m = if *negated { "notIn" } else { "in" };
            format!(".{}({}, {})", m, jl(col), items.join(", "))
        }
        Cond::Between { col, from, to } => {
            format!(".between({}, {}, {})", jl(col), from.java_literal(), to.java_literal())
        }
        Cond::Like { col, negated, pattern } => {
            let p = pattern.trim_matches('\'');
            let (m, v) = if p.starts_with('%') && p.ends_with('%') && p.len() > 1 {
                ("like", p[1..p.len() - 1].to_string())
            } else if p.starts_with('%') {
                ("likeLeft", p[1..].to_string())
            } else if p.ends_with('%') {
                ("likeRight", p[..p.len() - 1].to_string())
            } else {
                ("like", p.to_string())
            };
            let m = if *negated { format!("not{}", capitalize(m)) } else { m.to_string() };
            format!(".{}({}, {})", m, jl(col), jl(&v))
        }
        Cond::Raw { text } => {
            if text.trim().is_empty() {
                return String::new();
            } else {
                out.notes.push(tr(lang, "note_raw_cond", &[text]));
                format!(".apply({})", jl(text))
            }
        }
        Cond::Group { negated, connector, children } => {
            let parts: Vec<String> = children
                .iter()
                .map(|c| cond_inline_text(c, lang, out))
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() {
                return String::new();
            }
            let joined = if *connector == "or" { parts.join(".or()") } else { parts.join("") };
            if *negated {
                format!(".not(w -> w{})", joined)
            } else {
                format!(".and(w -> w{})", joined)
            }
        }
    }
}

fn capitalize(s: &str) -> String {
    let mut cs = s.chars();
    match cs.next() {
        Some(f) => f.to_uppercase().collect::<String>() + cs.as_str(),
        None => String::new(),
    }
}

struct JavaBuilder {
    code: String,
    level: usize,
}

impl JavaBuilder {
    fn new() -> Self {
        Self { code: String::new(), level: 0 }
    }

    fn line(&mut self, text: impl AsRef<str>, extra_indent: usize) {
        let pad = "    ".repeat(self.level + extra_indent);
        let trimmed = text.as_ref().trim();
        if trimmed.is_empty() {
            return;
        }
        self.code.push_str(&format!("{}{}\n", pad, trimmed));
    }

    fn finish(&mut self) {
        // 首行无分号，链尾补分号
        let t = self.code.trim_end().to_string();
        self.code = if t.ends_with(';') { t } else { format!("{};", t) };
    }
}

/// snake 列名 → 驼峰属性名（生成 lambda 版注释用）。
pub fn column_to_property(col: &str) -> String {
    names::snake_to_camel(col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_select() {
        let g = sql_to_java(
            "SELECT id, name, age FROM user WHERE name = 'Tom' AND age > 18 AND dept_id IS NULL ORDER BY create_time DESC LIMIT 10",
            Some("User"),
        );
        let c = g.code;
        assert!(c.contains("QueryWrapper<User> wrapper = new QueryWrapper<User>()"), "{}", c);
        assert!(!c.contains("();"), "{}", c);
        assert!(c.contains(".select(\"id\", \"name\", \"age\")"), "{}", c);
        assert!(c.contains(".eq(\"name\", \"Tom\")"), "{}", c);
        assert!(c.contains(".gt(\"age\", 18)"), "{}", c);
        assert!(c.contains(".isNull(\"dept_id\")"), "{}", c);
        assert!(c.contains(".orderByDesc(\"create_time\")"), "{}", c);
        assert!(c.contains(".last(\"LIMIT 10\")"), "{}", c);
        assert!(c.ends_with(';'), "{}", c);
    }

    #[test]
    fn in_between_like() {
        let g = sql_to_java(
            "SELECT id FROM user WHERE status IN (1, 2, 3) AND create_time BETWEEN '2026-01-01' AND '2026-12-31' AND name LIKE '%tom%'",
            Some("User"),
        );
        let c = g.code;
        assert!(c.contains(".in(\"status\", 1, 2, 3)"), "{}", c);
        assert!(c.contains(".between(\"create_time\", \"2026-01-01\", \"2026-12-31\")"), "{}", c);
        assert!(c.contains(".like(\"name\", \"tom\")"), "{}", c);
    }

    #[test]
    fn like_left_right() {
        let g = sql_to_java("SELECT id FROM t WHERE a LIKE 'x%' AND b LIKE '%y'", None);
        let c = g.code;
        assert!(c.contains(".likeRight(\"a\", \"x\")"), "{}", c);
        assert!(c.contains(".likeLeft(\"b\", \"y\")"), "{}", c);
    }

    #[test]
    fn or_group_and_paren() {
        let g = sql_to_java("SELECT id FROM t WHERE (a = 1 OR b = 2) AND c = 3", None);
        let c = g.code;
        assert!(c.contains(".and(w ->"), "{}", c);
        assert!(c.contains(".eq(\"a\", 1)"), "{}", c);
        assert!(c.contains(".or(") || c.contains("or("), "{}", c);
    }

    #[test]
    fn update_with_sets() {
        let g = sql_to_java("UPDATE user SET name = 'Bob', status = 2, score = score + 1 WHERE id = 5", Some("User"));
        let c = g.code;
        assert!(c.contains("UpdateWrapper<User> wrapper = new UpdateWrapper<User>()"), "{}", c);
        assert!(!c.contains("();"), "{}", c);
        assert!(c.contains(".set(\"name\", \"Bob\")"), "{}", c);
        assert!(c.contains(".set(\"status\", 2)"), "{}", c);
        assert!(c.contains(".setSql(\"score = score + 1\")"), "{}", c);
        assert!(c.contains(".eq(\"id\", 5)"), "{}", c);
        assert!(g.notes.iter().any(|n| n.contains("setSql")), "{:?}", g.notes);
    }

    #[test]
    fn delete_where() {
        let g = sql_to_java("DELETE FROM user WHERE del_flag = 1", None);
        let c = g.code;
        assert!(c.contains("QueryWrapper<Entity> wrapper = new QueryWrapper<Entity>()"), "{}", c);
        assert!(!c.contains("();"), "{}", c);
        assert!(c.contains(".eq(\"del_flag\", 1)"), "{}", c);
    }

    #[test]
    fn select_chain_attached_to_constructor() {
        let g = sql_to_java("SELECT * FROM users WHERE name = 'Alice'", Some("User"));
        assert_eq!(
            g.code,
            "QueryWrapper<User> wrapper = new QueryWrapper<User>()\n    .select(\"*\")\n    .eq(\"name\", \"Alice\");"
        );
    }

    #[test]
    fn json_value_round_trip() {
        let g = sql_to_java("SELECT * FROM users WHERE metadata = '{\"x\":\"y\"}'", Some("User"));
        assert_eq!(
            g.code,
            "QueryWrapper<User> wrapper = new QueryWrapper<User>()\n    .select(\"*\")\n    .eq(\"metadata\", \"{\\\"x\\\":\\\"y\\\"}\");"
        );
    }

    #[test]
    fn quoted_and_backslash_values() {
        let g = sql_to_java("SELECT * FROM t WHERE name = 'a\"b' AND path = 'C:\\temp\\a.txt'", None);
        let c = g.code;
        assert!(c.contains(".eq(\"name\", \"a\\\"b\")"), "{}", c);
        assert!(c.contains(".eq(\"path\", \"C:\\\\temp\\\\a.txt\")"), "{}", c);
        assert!(!c.contains("\"a\"b\""), "{}", c);
        assert!(!c.contains("\"C:\\temp\\"), "{}", c);
    }

    #[test]
    fn like_in_set_escaped() {
        let g = sql_to_java("SELECT id FROM t WHERE name LIKE '%a\"b%' AND tag IN ('x\"y', 'p\\q')", None);
        let c = g.code;
        assert!(c.contains(".like(\"name\", \"a\\\"b\")"), "{}", c);
        assert!(c.contains(".in(\"tag\", \"x\\\"y\", \"p\\\\q\")"), "{}", c);
    }

    #[test]
    fn update_chain_attached_and_set_escaped() {
        let g = sql_to_java(
            "UPDATE user SET name = 'a\"b', score = score + 1 WHERE id = 5",
            Some("User"),
        );
        assert_eq!(
            g.code,
            "UpdateWrapper<User> wrapper = new UpdateWrapper<User>()\n    .set(\"name\", \"a\\\"b\")\n    .setSql(\"score = score + 1\")\n    .eq(\"id\", 5);"
        );
    }

    #[test]
    fn delete_chain_attached() {
        let g = sql_to_java("DELETE FROM user WHERE del_flag = 1", None);
        assert_eq!(
            g.code,
            "QueryWrapper<Entity> wrapper = new QueryWrapper<Entity>()\n    .eq(\"del_flag\", 1);"
        );
    }

    #[test]
    fn subquery_in_apply() {
        let g = sql_to_java("SELECT id FROM t WHERE dept_id IN (SELECT did FROM rel WHERE type = 3)", None);
        let c = g.code;
        assert!(c.contains("apply") || c.contains("inSql"), "{}", c);
        assert!(g.notes.iter().any(|n| n.contains("子查询") || n.contains("不支持自动")), "{:?}", g.notes);
    }

    #[test]
    fn ne_and_not_in() {
        let g = sql_to_java("SELECT id FROM t WHERE a <> 1 AND b NOT IN (1, 2)", None);
        let c = g.code;
        assert!(c.contains(".ne(\"a\", 1)"), "{}", c);
        assert!(c.contains(".notIn(\"b\", 1, 2)"), "{}", c);
    }

    #[test]
    fn group_by_having() {
        let g = sql_to_java("SELECT dept_id, COUNT(*) FROM user GROUP BY dept_id HAVING COUNT(*) > 5 ORDER BY dept_id ASC", None);
        let c = g.code;
        assert!(c.contains(".groupBy(\"dept_id\")"), "{}", c);
        assert!(c.contains(".having("), "{}", c);
        assert!(c.contains(".orderByAsc(\"dept_id\")"), "{}", c);
    }

    #[test]
    fn insert_not_supported_note() {
        let g = sql_to_java("INSERT INTO t (a) VALUES (1)", None);
        assert!(g.notes.iter().any(|n| n.contains("INSERT")));
    }

    #[test]
    fn column_to_property_camel() {
        assert_eq!(column_to_property("create_time"), "createTime");
        assert_eq!(column_to_property("id"), "id");
    }

    #[test]
    fn english_notes_and_code_unaffected() {
        // 英文模式：notes 为英文，生成代码本身不受语言影响
        let zh = sql_to_java("SELECT id FROM t WHERE dept_id IN (SELECT did FROM rel WHERE type = 3)", None);
        let en = sql_to_java_lang("SELECT id FROM t WHERE dept_id IN (SELECT did FROM rel WHERE type = 3)", None, crate::i18n::Lang::En);
        assert_eq!(zh.code, en.code, "生成代码与语言无关");
        assert!(en.notes.iter().all(|n| !n.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))), "{:?}", en.notes);
        assert!(en.notes.iter().any(|n| n.contains("auto-mapped") || n.contains("subquery")), "{:?}", en.notes);
        assert!(zh.notes.iter().any(|n| n.contains("自动映射") || n.contains("子查询")), "{:?}", zh.notes);
    }
}
