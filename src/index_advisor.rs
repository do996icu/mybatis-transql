//! 索引建议引擎：对渲染出的 SQL（Wrapper / XML / 注解产物）给出面向生产的索引与优化建议。
//!
//! 设计原则：
//!  - **只依据可证事实**：等值/IN/范围/LIKE 形态、ORDER BY、LIMIT、函数包裹、
//!    列类型（Wrapper 场景由实体源码回读，类型无证据时相关规则直接跳过）。
//!  - **规则全部有官方文档依据**：MySQL 8.3 章「Optimization and Indexes」、
//!    TiDB「索引的选择」（Skyline-Pruning 前置规则 / IndexMerge）、
//!    PostgreSQL 第 11 章、Oracle SQL Tuning Guide；逐方言差异在建议文案中显式说明。
//!  - **保守解析**：输入是自身渲染的干净 SQL（占位 `?` 或字面量），WHERE 按顶层
//!    AND 拆分；无法可靠解析时不产出建议（宁漏报不误导）。
//!  - 纯逻辑、无 IDE 依赖：方言由设置传入（用户手动指定，按需求不扫项目配置）。

use std::collections::HashMap;

use crate::i18n::{Lang, tr};

// ---------------------------------------------------------------------------
// 方言
// ---------------------------------------------------------------------------

/// 目标数据库方言（仅用户设置指定；默认 MySQL）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dialect {
    MySql,
    TiDb,
    PostgreSql,
    Oracle,
    /// 达梦（语法系与 Oracle 高度兼容；独有差异在建议中说明）
    DaMeng,
    /// OceanBase（MySQL 模式；Oracle 模式请在设置里选 Oracle）
    OceanBase,
}

impl Dialect {
    /// 设置值 → 方言（settings.indexDialect；未识别回落 MySQL）。
    pub fn from_setting(s: &str) -> Dialect {
        match s.trim().to_ascii_lowercase().as_str() {
            "tidb" => Dialect::TiDb,
            "postgresql" | "postgres" | "pg" => Dialect::PostgreSql,
            "oracle" => Dialect::Oracle,
            "dameng" | "dm" | "达梦" => Dialect::DaMeng,
            "oceanbase" | "ob" => Dialect::OceanBase,
            _ => Dialect::MySql,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Dialect::MySql => "MySQL",
            Dialect::TiDb => "TiDB",
            Dialect::PostgreSql => "PostgreSQL",
            Dialect::Oracle => "Oracle",
            Dialect::DaMeng => "达梦",
            Dialect::OceanBase => "OceanBase",
        }
    }

    /// DDL/JSON 序列化用的稳定 key。
    pub fn key(self) -> &'static str {
        match self {
            Dialect::MySql => "mysql",
            Dialect::TiDb => "tidb",
            Dialect::PostgreSql => "postgresql",
            Dialect::Oracle => "oracle",
            Dialect::DaMeng => "dameng",
            Dialect::OceanBase => "oceanbase",
        }
    }
}

// ---------------------------------------------------------------------------
// 建议结构
// ---------------------------------------------------------------------------

/// 建议级别（展示样式：蓝=推荐、黄=权衡、灰=知识提示）。
pub enum AdviceLevel {
    /// 推荐：生成 DDL 的组合索引建议
    Recommended,
    /// 谨慎：需结合业务权衡（覆盖索引、函数索引、OR 改写）
    Consider,
    /// 提示：形态提醒（左模糊、隐式转换、深分页）
    Notice,
}

impl AdviceLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            AdviceLevel::Recommended => "recommended",
            AdviceLevel::Consider => "consider",
            AdviceLevel::Notice => "notice",
        }
    }
}

/// 单条建议。
pub struct Advice {
    pub level: AdviceLevel,
    pub rule: &'static str,
    /// 标题与详情（已按语言渲染，含具体列名参数）
    pub title: String,
    pub detail: String,
    /// 可执行 DDL（CREATE INDEX / ALTER TABLE）
    pub ddl: Option<String>,
}

/// 建议报告：主表建议列表 + 顶部说明（当前方言、表名）。
pub struct AdviceReport {
    pub dialect: Dialect,
    pub table: Option<String>,
    pub advices: Vec<Advice>,
}

impl AdviceReport {
    pub fn is_empty(&self) -> bool {
        self.advices.is_empty()
    }
}

// ---------------------------------------------------------------------------
// SQL 解析（保守：输入为本插件渲染的干净 SQL）
// ---------------------------------------------------------------------------

/// 条件形态。
#[derive(Clone, Debug, PartialEq)]
enum CondKind {
    Eq,
    In,
    Range,
    LikePrefix,
    LikeBoth,
    Neq,
    IsNull,
    /// 函数包裹：FUNC(col) op …
    Func(String),
}

/// 单个顶层 AND 条件的解析产物。
struct ParsedCond {
    column: String,
    kind: CondKind,
}

struct ParsedSql {
    /// 主表名（FROM/UPDATE/DELETE 的第一个表；子查询/不可靠形态为 None）
    table: Option<String>,
    conds: Vec<ParsedCond>,
    /// OR（顶层 AND 段内）涉及的列
    or_columns: Vec<String>,
    /// ORDER BY 列（列名 + 升序）
    order_by: Vec<(String, bool)>,
    /// LIMIT 形态：(行数, 偏移)——值可静态判定时给数值
    limit: Option<(u64, Option<u64>)>,
    /// SELECT 是否为 *
    select_star: bool,
    /// SELECT 显式列（select_star = false 时）
    select_cols: Vec<String>,
}

/// 大小写不敏感定位关键字（返回字节偏移）。
fn find_kw_upper(hay_upper: &str, kw: &str, from: usize) -> Option<usize> {
    hay_upper[from..].find(kw).map(|i| i + from)
}

/// 提取标识符（[A-Za-z0-9_$] 序列；跳过引号包裹）。
fn take_ident(s: &str) -> String {
    s.chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
        .collect()
}

fn parse_sql(sql: &str) -> Option<ParsedSql> {
    // 空白归一化：渲染 SQL 可能为多行（\nWHERE / \nFROM 形态），统一折叠为单空格，
    // 使 " WHERE " / " AND " 等关键字模式可靠匹配（引号内容不含场景不受影响）。
    let sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    let upper = sql.to_ascii_uppercase();
    let trimmed = sql.trim();
    if trimmed.is_empty() {
        return None;
    }
    // 语句类型与主表
    let stmt_kind = if upper.starts_with("SELECT") {
        "SELECT"
    } else if upper.starts_with("UPDATE") {
        "UPDATE"
    } else if upper.starts_with("DELETE") {
        "DELETE"
    } else {
        return None;
    };
    let table = if stmt_kind == "UPDATE" {
        // UPDATE <table> SET …
        let rest = &trimmed[6..];
        Some(take_ident(rest.trim_start()))
    } else {
        // FROM <table>（DELETE FROM <t> / SELECT … FROM <t>）
        let from = find_kw_upper(&upper, " FROM ", 0)?;
        Some(take_ident(trimmed[from + 6..].trim_start()))
    };
    let table = table.filter(|t| !t.is_empty() && !t.starts_with('('));
    let table = match table {
        Some(t) => Some(t),
        None => return None,
    };

    // WHERE 子句范围
    let where_start = find_kw_upper(&upper, " WHERE ", 0).map(|i| i + 7)?;
    let clause_end = [
        find_kw_upper(&upper, " GROUP BY ", where_start),
        find_kw_upper(&upper, " HAVING ", where_start),
        find_kw_upper(&upper, " ORDER BY ", where_start),
        find_kw_upper(&upper, " LIMIT ", where_start),
        find_kw_upper(&upper, " FOR UPDATE", where_start),
    ]
    .into_iter()
    .flatten()
    .min()
    .unwrap_or(upper.len());
    let where_clause = &sql[where_start..clause_end];

    // 顶层 AND 拆分（括号深度 0）
    let segs = split_top_and(where_clause);
    let mut conds = Vec::new();
    let mut or_columns = Vec::new();
    for seg in &segs {
        if seg.trim().is_empty() {
            continue;
        }
        if has_top_or(seg) {
            // OR 条件段：收集段内等值条件列（用于「OR 两侧分别建索引」建议）
            for c in collect_eq_columns(seg) {
                if !or_columns.contains(&c) {
                    or_columns.push(c);
                }
            }
            continue;
        }
        if let Some(c) = parse_cond(seg) {
            conds.push(c);
        }
    }

    // ORDER BY
    let mut order_by = Vec::new();
    if let Some(ob) = find_kw_upper(&upper, " ORDER BY ", where_start) {
        let end = find_kw_upper(&upper, " LIMIT ", ob).unwrap_or(upper.len());
        for part in sql[ob + 10..end].split(',') {
            let t = part.trim();
            if t.is_empty() {
                continue;
            }
            let ident = take_ident(t);
            if ident.is_empty() {
                continue;
            }
            let desc = t.to_ascii_uppercase().contains("DESC");
            order_by.push((ident, !desc));
        }
    }

    // LIMIT：`LIMIT n` / `LIMIT n, m` / `LIMIT m OFFSET n`
    let mut limit = None;
    if let Some(l) = find_kw_upper(&upper, " LIMIT ", where_start) {
        let tail = &sql[(l + 7).min(sql.len())..];
        // LIMIT 子句到语句尾（渲染产物无 FOR UPDATE 场景的兜底）
        let tail_end = tail.find(';').unwrap_or(tail.len());
        let t = tail[..tail_end].trim();
        let nums: Vec<&str> = t.split(',').map(|s| s.trim()).collect();
        if nums.len() == 2 {
            if let (Some(a), Some(b)) = (num_of(nums[0]), num_of(nums[1])) {
                limit = Some((b, Some(a))); // MySQL: LIMIT offset, count
            }
        } else if let Some(count) = num_of(t) {
            limit = Some((count, None));
        }
        if let Some(off) = t.to_ascii_uppercase().find(" OFFSET ") {
            let count_part = &t[..off];
            let off_part = t[off + 8..].trim();
            if let (Some(c), Some(o)) = (num_of(count_part), num_of(off_part)) {
                limit = Some((c, Some(o)));
            }
        }
    }

    // SELECT 列（LIMIT 子句里的数字与函数体列不参与）
    let (select_star, select_cols) = if stmt_kind == "SELECT" {
        let from = find_kw_upper(&upper, " FROM ", 0)?;
        let head = &sql[6..from];
        let h = head.trim();
        if h == "*" {
            (true, vec![])
        } else {
            let mut cols = Vec::new();
            // COUNT(*) 等：整段按逗号粗拆（函数内逗号按括号深度过滤）
            for part in split_top_comma(h) {
                let p = part.trim();
                if p.is_empty() {
                    continue;
                }
                let ident = ident_of_select_item(p);
                if !ident.is_empty() && !cols.contains(&ident) {
                    cols.push(ident);
                }
            }
            (false, cols)
        }
    } else {
        (false, vec![])
    };

    Some(ParsedSql { table, conds, or_columns, order_by, limit, select_star, select_cols })
}

/// 顶层（括号深度 0）AND 拆分。
fn split_top_and(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'\'' => {
                // 跳过字符串字面量
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'\'' {
                        break;
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        if depth == 0 && s[i..].len() >= 5 {
            let seg = &s[i..i + 5];
            if seg.eq_ignore_ascii_case(" AND ") {
                out.push(s[start..i].to_string());
                start = i + 5;
                i += 5;
                continue;
            }
        }
        i += 1;
    }
    out.push(s[start..].to_string());
    out
}

/// 顶层（深度 0）是否含 OR；外层包裹括号逐层剥离（GROUP 渲染形态 `(a OR b)`）。
fn has_top_or(s: &str) -> bool {
    let mut t = s.trim();
    while t.len() >= 2 && t.starts_with('(') && t.ends_with(')') {
        t = &t[1..t.len() - 1];
    }
    top_or_at_depth0(t)
}

fn top_or_at_depth0(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'\'' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if bytes[i] == b'\'' {
                        break;
                    }
                    i += 1;
                }
            }
            _ => {}
        }
        if depth == 0 && s[i..].len() >= 4 {
            let seg = &s[i..i + 4];
            if seg.eq_ignore_ascii_case(" OR ") {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// SELECT 项 → 标识符：`t.col` → col；`FUNC(t.col)` → 函数（无效为索引列，另行处理）。
fn ident_of_select_item(p: &str) -> String {
    if p.contains('(') {
        return String::new(); // 函数/聚合项：不算覆盖索引候选列
    }
    let base = p.rsplit('.').next().unwrap_or(p).trim();
    let id = take_ident(base);
    let alias_stripped = base;
    if alias_stripped.len() > id.len() && !alias_stripped[id.len()..].trim().is_empty() {
        // `col AS x` / `col x`：取第一个标识符
        return id;
    }
    id
}

/// 顶层（深度 0）逗号拆分（SELECT 列表）。
fn split_top_comma(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 && b == b',' {
            out.push(s[start..i].to_string());
            start = i + 1;
        }
    }
    out.push(s[start..].to_string());
    out
}

/// `123` / `?`（? → None，非静态）
fn num_of(s: &str) -> Option<u64> {
    let t = s.trim().trim_end_matches(';');
    if t.chars().all(|c| c.is_ascii_digit()) && !t.is_empty() {
        t.parse().ok()
    } else {
        None
    }
}

/// OR 段内等值条件列（`col = ?` / `col IN (…)`）；外层括号剥离。
fn collect_eq_columns(seg: &str) -> Vec<String> {
    let mut t = seg.trim();
    while t.len() >= 2 && t.starts_with('(') && t.ends_with(')') {
        t = &t[1..t.len() - 1];
    }
    let mut out = Vec::new();
    for part in t.split(" OR ").chain(t.split(" or ")) {
        let mut p = part.trim();
        while p.len() >= 2 && p.starts_with('(') && p.ends_with(')') {
            p = &p[1..p.len() - 1];
        }
        if let Some(c) = parse_cond(p) {
            if matches!(c.kind, CondKind::Eq | CondKind::In | CondKind::LikePrefix) && !out.contains(&c.column) {
                out.push(c.column);
            }
        }
    }
    out
}

/// 单条件解析：`col op value` / `col IN (…)` / `FUNC(col) …`。
fn parse_cond(seg: &str) -> Option<ParsedCond> {
    let t = seg.trim();
    if t.is_empty() {
        return None;
    }
    // 函数包裹：IDENT( IDENT ) … / IDENT(?)…
    if let Some(open) = t.find('(') {
        let head = &t[..open];
        let head_id = take_ident(head.trim_start().trim_start_matches(|c| c == '(' || c == '!'));
        if !head_id.is_empty()
            && head_id.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && head.trim_matches(|c: char| c == '(' || c == ')' || c == ' ').len() == head_id.len()
        {
            // 函数调用形态（排除 col IN ( / BETWEEN 的误命中：op 关键字之后才算）
            let before = head.trim().to_ascii_uppercase();
            let is_op_call = before.ends_with('=') || before.ends_with('<') || before.ends_with('>')
                || before.ends_with("LIKE") || before.ends_with("IN") || before.ends_with("BETWEEN");
            if !is_op_call {
                // 列名是函数第一参数
                let inner = &t[open + 1..];
                let col = take_ident(inner.trim_start());
                if !col.is_empty() {
                    // NOT LIKE / NOT IN 排除前先给形态：函数列
                    return Some(ParsedCond { column: col, kind: CondKind::Func(head_id) });
                }
            }
        }
    }
    // 操作符形态：col OP value
    let col = take_ident(t);
    if col.is_empty() {
        return None;
    }
    let rest = t[col.len()..].trim_start();
    if rest.is_empty() {
        return None;
    }
    let ru = rest.to_ascii_uppercase();
    if ru.starts_with("NOT IN") {
        return Some(ParsedCond { column: col, kind: CondKind::Neq });
    }
    if ru.starts_with("IN (") || ru.starts_with("IN(") {
        return Some(ParsedCond { column: col, kind: CondKind::In });
    }
    if ru.starts_with("IS NULL") || ru.starts_with("IS NOT NULL") {
        return Some(ParsedCond { column: col, kind: CondKind::IsNull });
    }
    if ru.starts_with("LIKE") {
        // 引号内首字符 % → 左/双侧通配
        if let Some(q1) = rest.find('\'') {
            let inner = &rest[q1 + 1..];
            let lead_like = inner.trim_start();
            let lead = lead_like.chars().next();
            let trail_pct = lead_like.contains("%'");
            let kind = match lead {
                Some('%') => CondKind::LikeBoth,
                _ => {
                    if trail_pct {
                        CondKind::LikePrefix
                    } else {
                        CondKind::LikeBoth
                    }
                }
            };
            return Some(ParsedCond { column: col, kind });
        }
        return Some(ParsedCond { column: col, kind: CondKind::LikeBoth });
    }
    if ru.starts_with("!=") || ru.starts_with("<>") {
        return Some(ParsedCond { column: col, kind: CondKind::Neq });
    }
    if ru.starts_with("BETWEEN") {
        return Some(ParsedCond { column: col, kind: CondKind::Range });
    }
    if ru.starts_with('>') || ru.starts_with('<') {
        return Some(ParsedCond { column: col, kind: CondKind::Range });
    }
    if ru.starts_with('=') {
        return Some(ParsedCond { column: col, kind: CondKind::Eq });
    }
    None
}

// ---------------------------------------------------------------------------
// 建议
// ---------------------------------------------------------------------------

/// 索引建议上下文：列类型 + 主键列（实体回读证据；主键等值已走聚簇索引）。
#[derive(Default, Clone, Debug)]
pub struct AdviseCtx {
    pub types: HashMap<String, String>,
    /// 主键列（None = 实体不可读/无法判定）
    pub primary_key: Option<String>,
}

impl AdviseCtx {
    pub fn from_parts(types: HashMap<String, String>, primary_key: Option<String>) -> Self {
        Self { types, primary_key }
    }

    /// 兼容旧入口：仅类型表。
    pub fn types_only(types: HashMap<String, String>) -> Self {
        Self { types, primary_key: None }
    }

    fn is_primary(&self, col: &str) -> bool {
        self.primary_key.as_deref() == Some(col)
    }
}

/// 入口：渲染 SQL + 方言 + 上下文（列类型 / 主键）→ 建议。
pub fn advise(sql: &str, dialect: Dialect, types: &HashMap<String, String>, lang: Lang) -> AdviceReport {
    advise_with(sql, dialect, &AdviseCtx::types_only(types.clone()), lang)
}

/// 完整入口：主键等值 → 主键说明（不再给普通/唯一索引 DDL，那是多余索引）。
pub fn advise_with(sql: &str, dialect: Dialect, ctx: &AdviseCtx, lang: Lang) -> AdviceReport {
    let mut report = AdviceReport { dialect, table: None, advices: Vec::new() };
    let Some(p) = parse_sql(sql) else { return report };
    report.table = p.table.clone();
    let table = p.table.as_deref().unwrap_or("t");

    // ---- R0 主键等值：已走聚簇索引，无需任何二级索引 ----
    let eqs = eq_in_cols(&p);
    if ctx.primary_key.is_some() && eqs.len() == 1 && ctx.is_primary(&eqs[0]) {
        report.advices.push(Advice {
            level: AdviceLevel::Notice,
            rule: "primary_key_hit",
            title: tr(lang, "idx_pk_hit", &[&eqs[0]]),
            detail: tr(lang, "idx_pk_hit_detail", &[]),
            ddl: None,
        });
        return report;
    }

    // ---- R1 组合索引（核心 DDL；主键列不进索引——已在聚簇末尾隐含） ----
    advise_composite(&p, table, dialect, lang, &mut report, ctx);

    // ---- R2 LIKE 左/双侧通配 ----
    let like_both: Vec<&str> = p.conds.iter().filter(|c| c.kind == CondKind::LikeBoth).map(|c| c.column.as_str()).collect();
    if !like_both.is_empty() {
        let fts = dialect_fts_hint(dialect, lang);
        report.advices.push(Advice {
            level: AdviceLevel::Notice,
            rule: "like_wildcard",
            title: tr(lang, "idx_like_wild", &[&like_both.join(", ")]),
            detail: tr(lang, "idx_like_wild_detail", &[fts.as_str()]),
            ddl: None,
        });
    }

    // ---- R3 != / NOT IN ----
    let neq: Vec<&str> = p.conds.iter().filter(|c| c.kind == CondKind::Neq).map(|c| c.column.as_str()).collect();
    if !neq.is_empty() {
        let has_other = p.conds.iter().any(|c| matches!(c.kind, CondKind::Eq | CondKind::In | CondKind::Range | CondKind::LikePrefix));
        let key = if has_other { "idx_neq" } else { "idx_neq_only" };
        report.advices.push(Advice {
            level: AdviceLevel::Notice,
            rule: "negation",
            title: tr(lang, key, &[&neq.join(", ")]),
            detail: tr(lang, "idx_neq_detail", &[]),
            ddl: None,
        });
    }

    // ---- R4 函数包裹列 ----
    let funcs: Vec<String> = p
        .conds
        .iter()
        .filter_map(|c| match &c.kind {
            CondKind::Func(f) => Some(format!("{}({})", f, c.column)),
            _ => None,
        })
        .collect();
    if !funcs.is_empty() {
        let note = func_index_note(dialect, lang);
        report.advices.push(Advice {
            level: AdviceLevel::Consider,
            rule: "func_column",
            title: tr(lang, "idx_func", &[&funcs.join(", ")]),
            detail: tr(lang, "idx_func_detail", &[note.as_str()]),
            ddl: None,
        });
    }

    // ---- R5 OR 条件 ----
    if !p.or_columns.is_empty() {
        let cols = p.or_columns.join(", ");
        report.advices.push(Advice {
            level: AdviceLevel::Consider,
            rule: "or_condition",
            title: tr(lang, "idx_or", &[&cols]),
            detail: or_note(dialect, lang),
            ddl: None,
        });
    }

    // ---- R6 隐式类型转换（需类型证据） ----
    for c in &p.conds {
        if c.kind != CondKind::Eq {
            continue;
        }
        if let Some(ty) = ctx.types.get(&c.column) {
            if is_java_text_type(ty) && cond_value_is_numeric(sql, &c.column) {
                report.advices.push(Advice {
                    level: AdviceLevel::Notice,
                    rule: "implicit_cast",
                    title: tr(lang, "idx_implicit_cast", &[&c.column, ty]),
                    detail: tr(lang, "idx_implicit_cast_detail", &[]),
                    ddl: None,
                });
                break;
            }
        }
    }

    // ---- R7 SELECT * → 覆盖索引 ----
    if p.select_star && !eq_in_cols(&p).is_empty() {
        // 覆盖候选：WHERE 等值/IN 列 + LIKE 前缀/范围列 + SELECT 列（渲染产物已有显式列时）
        let mut cover: Vec<String> = eq_in_cols(&p);
        for c in p.conds.iter().filter(|c| matches!(c.kind, CondKind::LikePrefix | CondKind::Range)) {
            if !cover.contains(&c.column) {
                cover.push(c.column.clone());
            }
        }
        for c in &p.select_cols {
            if !cover.contains(c) && c != "*" {
                cover.push(c.clone());
            }
        }
        if cover.len() <= 6 {
            let ddl = ddl_create_index(dialect, table, &cover);
            report.advices.push(Advice {
                level: AdviceLevel::Consider,
                rule: "cover_index",
                title: tr(lang, "idx_cover", &[&cover.join(", ")]),
                detail: tr(lang, "idx_cover_detail", &[]),
                ddl: Some(ddl),
            });
        } else {
            report.advices.push(Advice {
                level: AdviceLevel::Notice,
                rule: "select_star",
                title: tr(lang, "select_star", &[]),
                detail: tr(lang, "idx_cover_detail", &[]),
                ddl: None,
            });
        }
    }

    // ---- R8 深分页 ----
    if let Some((_count, offset)) = p.limit {
        if let Some(off) = offset {
            if off >= 10_000 {
                report.advices.push(Advice {
                    level: AdviceLevel::Notice,
                    rule: "deep_paging",
                    title: tr(lang, "idx_deep_page", &[&off.to_string()]),
                    detail: tr(lang, "idx_deep_page_detail", &[]),
                    ddl: None,
                });
            }
        }
    }

    // ---- R9 ORDER BY 与范围列 ----
    let has_range = p.conds.iter().any(|c| matches!(c.kind, CondKind::Range | CondKind::LikePrefix));
    if has_range && !p.order_by.is_empty() {
        let ob: Vec<String> = p.order_by.iter().map(|(c, _)| c.clone()).collect();
        report.advices.push(Advice {
            level: AdviceLevel::Notice,
            rule: "range_order",
            title: tr(lang, "idx_range_order", &[&ob.join(", ")]),
            detail: tr(lang, "idx_range_order_detail", &[]),
            ddl: None,
        });
    }

    // ---- R10 单列等值 + id 语义 → 唯一索引核实（主键已排除在外） ----
    let eqs = eq_in_cols(&p);
    let pk_is_only_eq = ctx.primary_key.as_deref().is_some_and(|pk| eqs.len() == 1 && pk == eqs[0]);
    if !pk_is_only_eq && eqs.len() == 1 && eqs[0].ends_with("_id") && !ctx.is_primary(&eqs[0]) {
        let ddl = format!("CREATE UNIQUE INDEX {} ON {} ({});", index_name(table, &[eqs[0].clone()], true), wrap_ident(dialect, table), wrap_ident(dialect, &eqs[0]));
        report.advices.push(Advice {
            level: AdviceLevel::Notice,
            rule: "unique_check",
            title: tr(lang, "idx_unique_check", &[&eqs[0]]),
            detail: tr(lang, "idx_unique_check_detail", &[]),
            ddl: Some(ddl),
        });
    }

    report
}

fn eq_in_cols(p: &ParsedSql) -> Vec<String> {
    p.conds
        .iter()
        .filter(|c| matches!(c.kind, CondKind::Eq | CondKind::In))
        .map(|c| c.column.clone())
        .collect()
}

/// 组合索引列数生产上限（等值列增益递减、写放大与方言长度限制）。
const INDEX_COL_CAP: usize = 5;

/// 方言单索引列数硬上限（MySQL 系 = InnoDB/TiDB key parts 16；Oracle 系/PG = 32）。
fn dialect_max_index_cols(dialect: Dialect) -> usize {
    match dialect {
        Dialect::MySql | Dialect::TiDb | Dialect::OceanBase => 16,
        Dialect::PostgreSql | Dialect::Oracle | Dialect::DaMeng => 32,
    }
}

/// R1：组合索引（等值/IN 列 + 首个范围列 + ORDER BY 追加）。
/// 生产护栏：DDL 列数 ≤ INDEX_COL_CAP，范围列保底占位（等值前缀让出一列）；
/// 超出部分在说明中报告，并对方言硬上限给出截断提示；主键列不进索引。
fn advise_composite(p: &ParsedSql, table: &str, dialect: Dialect, lang: Lang, report: &mut AdviceReport, ctx: &AdviseCtx) {
    let mut eq_cols: Vec<String> = p
        .conds
        .iter()
        .filter(|c| matches!(c.kind, CondKind::Eq | CondKind::In))
        .map(|c| c.column.clone())
        .filter(|c| !ctx.is_primary(c))
        .collect();
    let range_col = p
        .conds
        .iter()
        .find(|c| c.kind == CondKind::Range && !ctx.is_primary(&c.column))
        .map(|c| c.column.clone());
    if eq_cols.is_empty() && range_col.is_none() {
        return;
    }
    // 列数上限：等值前缀为范围列预留一列
    let eq_cap = INDEX_COL_CAP - usize::from(range_col.is_some());
    let eq_total = eq_cols.len();
    let capped = eq_total > eq_cap;
    if capped {
        eq_cols.truncate(eq_cap);
    }
    let mut cols = eq_cols;
    if let Some(r) = &range_col {
        if !cols.contains(r) && cols.len() < INDEX_COL_CAP {
            cols.push(r.clone());
        }
    }
    // ORDER BY 追加：无范围列且仍有余量时（等值过滤后索引仍有序）
    let mut order_appended = false;
    if range_col.is_none() {
        for (c, _asc) in &p.order_by {
            if cols.len() >= INDEX_COL_CAP {
                break;
            }
            if !cols.contains(c) {
                cols.push(c.clone());
                order_appended = true;
            }
        }
    }
    if cols.is_empty() {
        return;
    }
    let ddl = ddl_create_index(dialect, table, &cols);
    // 单列形态：标题与正文用单列措辞（非"组合索引"；列序说明无意义）
    let (title_key, base) = if cols.len() == 1 {
        ("idx_single", tr(lang, "idx_single_detail", &[]))
    } else {
        (
            "idx_composite",
            match (range_col.is_some(), order_appended) {
                (true, _) => tr(lang, "idx_composite_detail_range", &[]),
                (false, true) => tr(lang, "idx_composite_detail_order", &[]),
                (false, false) => tr(lang, "idx_composite_detail", &[]),
            },
        )
    };
    let mut detail = format!("{} {}", base, dialect_note(dialect, lang, &cols));
    if capped {
        let cap_s = INDEX_COL_CAP.to_string();
        detail = format!("{} {}", detail, tr(lang, "idx_col_cap_note", &[&cap_s, &eq_total.to_string()]));
        let max = dialect_max_index_cols(dialect);
        if eq_total + usize::from(range_col.is_some()) > max {
            detail = format!("{} {}", detail, tr(lang, "idx_exceeds_max", &[&max.to_string()]));
        }
    }
    report.advices.push(Advice {
        level: AdviceLevel::Recommended,
        rule: "composite_index",
        title: tr(lang, title_key, &[&cols.join(", ")]),
        detail,
        ddl: Some(ddl),
    });
}

/// 方言注意事项（附在组合索引建议后）。
fn dialect_note(dialect: Dialect, lang: Lang, cols: &[String]) -> String {
    let n_cols = cols.len().to_string();
    match dialect {
        Dialect::MySql => tr(lang, "idx_note_mysql", &[&n_cols]),
        Dialect::TiDb => tr(lang, "idx_note_tidb", &[&n_cols]),
        Dialect::OceanBase => tr(lang, "idx_note_ob", &[&n_cols]),
        Dialect::PostgreSql => tr(lang, "idx_note_pg", &[&n_cols]),
        Dialect::Oracle | Dialect::DaMeng => tr(lang, "idx_note_oracle", &[&n_cols]),
    }
}

/// 全文检索方言化提示。
fn dialect_fts_hint(dialect: Dialect, lang: Lang) -> String {
    match dialect {
        Dialect::MySql => tr(lang, "idx_fts_mysql", &[]),
        Dialect::TiDb => tr(lang, "idx_fts_tidb", &[]),
        Dialect::OceanBase => tr(lang, "idx_fts_ob", &[]),
        Dialect::PostgreSql => tr(lang, "idx_fts_pg", &[]),
        Dialect::Oracle | Dialect::DaMeng => tr(lang, "idx_fts_oracle", &[]),
    }
}

/// 函数索引方言支持。
fn func_index_note(dialect: Dialect, lang: Lang) -> String {
    match dialect {
        Dialect::MySql => tr(lang, "idx_func_mysql", &[]),
        Dialect::TiDb => tr(lang, "idx_func_tidb", &[]),
        Dialect::OceanBase => tr(lang, "idx_func_mysql", &[]),
        Dialect::PostgreSql => tr(lang, "idx_func_pg", &[]),
        Dialect::Oracle | Dialect::DaMeng => tr(lang, "idx_func_oracle", &[]),
    }
}

/// OR 条件方言化说明。
fn or_note(dialect: Dialect, lang: Lang) -> String {
    match dialect {
        Dialect::MySql => tr(lang, "idx_or_mysql", &[]),
        Dialect::TiDb => tr(lang, "idx_or_tidb", &[]),
        Dialect::OceanBase => tr(lang, "idx_or_mysql", &[]),
        Dialect::PostgreSql => tr(lang, "idx_or_pg", &[]),
        Dialect::Oracle | Dialect::DaMeng => tr(lang, "idx_or_oracle", &[]),
    }
}

// ---------------------------------------------------------------------------
// DDL 生成
// ---------------------------------------------------------------------------

/// 标识符包裹：PG 小写即可（渲染产物本为小写蛇形）；其他不加引号（保守：避免方言保留字冲突时用户自行调整）。
fn wrap_ident(_dialect: Dialect, ident: &str) -> String {
    ident.to_string()
}

/// 索引名：idx_表尾段_列1_列2（截断 64；TiDB/MySQL/OB/达梦限制 64）。
fn index_name(table: &str, cols: &[String], unique: bool) -> String {
    let t = table.rsplit('.').next().unwrap_or(table);
    let mut name = if unique { String::from("uniq_") } else { String::from("idx_") };
    name.push_str(t);
    for c in cols {
        name.push('_');
        name.push_str(c);
    }
    name.truncate(64);
    name
}

fn ddl_create_index(dialect: Dialect, table: &str, cols: &[String]) -> String {
    let quoted: Vec<String> = cols.iter().map(|c| wrap_ident(dialect, c)).collect();
    format!(
        "CREATE INDEX {} ON {} ({});",
        index_name(table, cols, false),
        wrap_ident(dialect, table),
        quoted.join(", ")
    )
}

/// Java 文本类型（字符串列）。
fn is_java_text_type(ty: &str) -> bool {
    matches!(ty, "String" | "java.lang.String" | "char" | "Character" | "CharSequence" | "Text" | "Clob")
}

/// WHERE 中 `col = <裸数字>`（无引号字面量）→ 隐式转换证据。
fn cond_value_is_numeric(sql: &str, col: &str) -> bool {
    let upper = sql.to_ascii_uppercase();
    let pat = format!(" {} = ", col.to_ascii_uppercase());
    upper.find(pat.as_str()).is_some_and(|i| {
        let rest = &sql[i + pat.len()..];
        let v = rest.trim_start();
        v.chars().next().is_some_and(|c| c.is_ascii_digit())
    })
}

// ---------------------------------------------------------------------------
// UI 序列化
// ---------------------------------------------------------------------------

/// Advice → JSON（payload 下发用）。
pub fn advice_json(r: &Advice) -> serde_json::Value {
    serde_json::json!({
        "level": r.level.as_str(),
        "rule": r.rule,
        "title": r.title,
        "detail": r.detail,
        "ddl": r.ddl,
    })
}

/// 完整报告 → JSON（{ dialect, table, advices: [...] }）。
pub fn report_json(r: &AdviceReport) -> serde_json::Value {
    serde_json::json!({
        "dialect": r.dialect.code(),
        "dialectKey": r.dialect.key(),
        "table": r.table,
        "advices": r.advices.iter().map(advice_json).collect::<Vec<_>>(),
    })
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn zh() -> Lang {
        Lang::Zh
    }

    #[test]
    fn composite_index_from_eq_and_like() {
        // 现场场景：多列等值 + like（右侧通配）
        let sql = "SELECT id, name FROM upms_pat_vs_insurance WHERE pat_id = ? AND pat_in_hos_id = ? AND insurance_type_name LIKE '?%'";
        let r = advise(sql, Dialect::TiDb, &HashMap::new(), zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").expect("组合索引建议");
        assert_eq!(comp.ddl.as_deref(), Some("CREATE INDEX idx_upms_pat_vs_insurance_pat_id_pat_in_hos_id ON upms_pat_vs_insurance (pat_id, pat_in_hos_id);"), "ddl: {:?}", comp.ddl);
        assert!(r.table.as_deref() == Some("upms_pat_vs_insurance"));
    }

    #[test]
    fn composite_with_range_after_eq() {
        // 等值列在前、范围列在后
        let sql = "SELECT * FROM user_order WHERE corp_id = ? AND status = 1 AND create_time > ? AND create_time < ?";
        let r = advise(sql, Dialect::MySql, &HashMap::new(), zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").unwrap();
        assert_eq!(comp.ddl.as_deref(), Some("CREATE INDEX idx_user_order_corp_id_status_create_time ON user_order (corp_id, status, create_time);"), "ddl: {:?}", comp.ddl);
    }

    #[test]
    fn too_many_equality_columns_truncated_to_cap() {
        // 现场反馈：33 列全等值（area_lis_sample 形态）→ 35 列索引不可用
        // （超 MySQL 16 列上限 / utf8mb4 3072 字节 / 写放大）。
        // 期望：DDL 只保留前 5 列；说明文案含截断原因与 16 列上限提示。
        let conds: Vec<String> = (1..=33).map(|i| format!("c{} = ?", i)).collect();
        let sql = format!("SELECT * FROM big_table WHERE {}", conds.join(" AND "));
        let r = advise(&sql, Dialect::MySql, &HashMap::new(), zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").expect("组合索引建议");
        let ddl = comp.ddl.clone().unwrap();
        assert!(ddl.contains("(c1, c2, c3, c4, c5)"), "只保留前 5 列：{ddl}");
        assert!(!ddl.contains("c6"), "第 6 列不得进入 DDL：{ddl}");
        assert!(comp.detail.contains("33"), "说明含原始列数：{}", comp.detail);
        assert!(comp.detail.contains("16"), "说明含方言 16 列上限：{}", comp.detail);
    }

    #[test]
    fn too_many_eq_with_range_keeps_range_last() {
        // 33 列等值 + 1 个范围列：截断为 4 等值 + 范围殿后（范围列保底占位）
        let mut conds: Vec<String> = (1..=33).map(|i| format!("c{} = ?", i)).collect();
        conds.push("create_time > ?".to_string());
        let sql = format!("SELECT * FROM big_table WHERE {}", conds.join(" AND "));
        let r = advise(&sql, Dialect::MySql, &HashMap::new(), zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").unwrap();
        let ddl = comp.ddl.clone().unwrap();
        assert!(ddl.contains("(c1, c2, c3, c4, create_time)"), "等值 4 列 + 范围殿后：{ddl}");
        assert!(!ddl.contains("c5,") && !ddl.contains("c6"), "{ddl}");
    }

    #[test]
    fn under_cap_not_affected() {
        // 列数在上限内：不出现截断说明（回归保障）
        let sql = "SELECT * FROM t WHERE a = ? AND b = ? AND c = ? AND d = ? AND e = ?";
        let r = advise(sql, Dialect::MySql, &HashMap::new(), zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").unwrap();
        assert!(comp.detail.contains("(a, b, c, d, e)") || comp.title.contains("a, b, c, d, e"), "{}", comp.title);
        assert!(!comp.detail.contains("已截断"), "未截断不应出现截断说明：{}", comp.detail);
    }

    #[test]
    fn primary_key_equality_suppresses_index_advice() {
        // 现场场景：execPlanId 是 @TableId 主键 → 已走聚簇索引，
        // 不应再给普通索引 DDL 与唯一索引核实（那是多余索引）。
        let sql = "SELECT a, b, c FROM nurse_continue_charge_log WHERE exec_plan_id = ?";
        let ctx = AdviseCtx::from_parts(HashMap::new(), Some("exec_plan_id".to_string()));
        let r = advise_with(sql, Dialect::MySql, &ctx, zh());
        let pk = r.advices.iter().find(|a| a.rule == "primary_key_hit").expect("应有主键命中提示");
        assert!(pk.title.contains("exec_plan_id"), "{}", pk.title);
        assert!(r.advices.iter().all(|a| a.rule != "composite_index"), "不应再给二级索引建议");
        assert!(r.advices.iter().all(|a| a.rule != "unique_check"), "主键不应建议唯一索引核实");
        assert!(pk.ddl.is_none());
    }

    #[test]
    fn primary_key_in_composite_query_excluded_from_index() {
        // 主键 + 非主键等值混合：主键列不进组合索引（隐含在二级索引叶节点回表路径中）
        let sql = "SELECT a, b FROM t WHERE id = ? AND corp_code = ?";
        let ctx = AdviseCtx::from_parts(HashMap::new(), Some("id".to_string()));
        let r = advise_with(sql, Dialect::MySql, &ctx, zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").expect("非主键列仍应建议索引");
        assert!(!comp.ddl.as_deref().unwrap().contains("(id, "), "主键不进组合索引：{}", comp.ddl.clone().unwrap());
        assert!(comp.ddl.as_deref().unwrap().contains("corp_code"));
    }

    #[test]
    fn single_column_advice_uses_single_wording() {
        // 现场场景：单列 IN（bar_code）→ 标题应为"单列索引"而非"组合索引"，
        // 正文用单列措辞（不含列序说明）
        let sql = "SELECT id FROM area_lis_sample WHERE bar_code IN (?)";
        let r = advise(sql, Dialect::MySql, &HashMap::new(), zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").unwrap();
        assert!(comp.title.contains("单列索引：(bar_code)"), "title: {}", comp.title);
        assert!(!comp.title.contains("组合"), "单列不叫组合索引：{}", comp.title);
        assert_eq!(comp.ddl.as_deref(), Some("CREATE INDEX idx_area_lis_sample_bar_code ON area_lis_sample (bar_code);"));
        assert!(!comp.detail.contains("最左前缀"), "单列无需列序说明：{}", comp.detail);
        // 英文侧
        let r_en = advise(sql, Dialect::MySql, &HashMap::new(), Lang::En);
        let c_en = r_en.advices.iter().find(|a| a.rule == "composite_index").unwrap();
        assert!(c_en.title.contains("Single-column index"), "{}", c_en.title);
    }

    #[test]
    fn order_by_appended_when_no_range() {
        let sql = "SELECT * FROM biz_log WHERE corp_id = ? ORDER BY create_time DESC LIMIT 20";
        let r = advise(sql, Dialect::PostgreSql, &HashMap::new(), zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").unwrap();
        assert_eq!(comp.ddl.as_deref(), Some("CREATE INDEX idx_biz_log_corp_id_create_time ON biz_log (corp_id, create_time);"), "ddl: {:?}", comp.ddl);
    }

    #[test]
    fn like_both_wildcard_notice() {
        let sql = "SELECT * FROM user WHERE name LIKE '%?%'";
        let r = advise(sql, Dialect::MySql, &HashMap::new(), zh());
        assert!(r.advices.iter().any(|a| a.rule == "like_wildcard"));
    }

    #[test]
    fn neq_and_or_and_deep_page() {
        let sql = "SELECT * FROM t_order a WHERE status = 1 AND (channel = 'APP' OR type = 'A' OR type = 'B') AND del_flag != 9 LIMIT 200000, 20";
        let r = advise(sql, Dialect::TiDb, &HashMap::new(), zh());
        assert!(r.advices.iter().any(|a| a.rule == "or_condition"), "应识别 OR 条件");
        assert!(r.advices.iter().any(|a| a.rule == "deep_paging"), "应识别深分页");
        // OR 里的列应在建议标题中列出
        let or_adv = r.advices.iter().find(|a| a.rule == "or_condition").unwrap();
        assert!(or_adv.title.contains("channel") && or_adv.title.contains("type"), "title: {}", or_adv.title);
    }

    #[test]
    fn implicit_cast_with_type_evidence() {
        // 列类型 String、比较裸数字 → 隐式转换提示（MySQL/TiDB 索引失效）
        let sql = "SELECT * FROM sys_dept WHERE dept_level = 2";
        let mut types = HashMap::new();
        types.insert("dept_level".to_string(), "String".to_string());
        let r = advise(sql, Dialect::MySql, &types, zh());
        assert!(r.advices.iter().any(|a| a.rule == "implicit_cast"), "应识别字符串列比数字");
        // 同 SQL 无类型证据时不报（宁漏报）
        let r2 = advise(sql, Dialect::MySql, &HashMap::new(), zh());
        assert!(r2.advices.iter().all(|a| a.rule != "implicit_cast"));
    }

    #[test]
    fn implicit_cast_not_fired_on_quoted() {
        let sql = "SELECT * FROM sys_dept WHERE dept_level = '2'";
        let mut types = HashMap::new();
        types.insert("dept_level".to_string(), "String".to_string());
        let r = advise(sql, Dialect::MySql, &types, zh());
        assert!(r.advices.iter().all(|a| a.rule != "implicit_cast"));
    }

    #[test]
    fn cover_index_for_select_star() {
        let sql = "SELECT * FROM biz_msg WHERE corp_id = ? AND msg_type = ?";
        let r = advise(sql, Dialect::MySql, &HashMap::new(), zh());
        assert!(r.advices.iter().any(|a| a.rule == "composite_index"));
        // SELECT * 且列数 ≤4 → 覆盖索引权衡提示
        assert!(r.advices.iter().any(|a| a.rule == "select_star" || a.rule == "cover_index"), "SELECT * 应有提示");
    }

    #[test]
    fn unique_check_for_single_id_eq() {
        let sql = "SELECT * FROM pat_vs_ins WHERE register_id = ?";
        let r = advise(sql, Dialect::Oracle, &HashMap::new(), zh());
        let u = r.advices.iter().find(|a| a.rule == "unique_check").expect("单列 _id 等值应提示唯一索引核实");
        assert!(u.ddl.as_deref().unwrap().starts_with("CREATE UNIQUE INDEX uniq_"), "{}", u.ddl.clone().unwrap());
    }

    #[test]
    fn func_column_detected() {
        // 未知标签透传的 DATE_FORMAT(x) 形态
        let sql = "SELECT * FROM app_log WHERE DATE_FORMAT(create_time) = ? AND corp_id = ?";
        let r = advise(sql, Dialect::PostgreSql, &HashMap::new(), zh());
        assert!(r.advices.iter().any(|a| a.rule == "func_column"), "应识别函数包裹列");
    }

    #[test]
    fn dialect_from_setting() {
        assert_eq!(Dialect::from_setting("tidb"), Dialect::TiDb);
        assert_eq!(Dialect::from_setting("PostgreSQL"), Dialect::PostgreSql);
        assert_eq!(Dialect::from_setting("dameng"), Dialect::DaMeng);
        assert_eq!(Dialect::from_setting("OceanBase"), Dialect::OceanBase);
        assert_eq!(Dialect::from_setting("whatever"), Dialect::MySql);
    }

    #[test]
    fn no_advice_for_unparsable() {
        let r = advise("DROP TABLE x", Dialect::MySql, &HashMap::new(), zh());
        assert!(r.is_empty());
    }

    #[test]
    fn oracle_like_dialect_uses_plain_create_index() {
        let sql = "SELECT * FROM b_patient WHERE pat_in_hos_id = ? AND org_code = ?";
        let r = advise(sql, Dialect::DaMeng, &HashMap::new(), zh());
        let comp = r.advices.iter().find(|a| a.rule == "composite_index").unwrap();
        assert!(comp.ddl.as_deref().unwrap().starts_with("CREATE INDEX idx_"), "{}", comp.ddl.clone().unwrap());
    }
}
