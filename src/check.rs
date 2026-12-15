//! 静态检查器：对 Wrapper 链 / XML 语句 / 注解 SQL / 日志还原结果发规则检查。
//!
//! 四条规则（详情见 `Rule` 文档；误报边界宁可漏报）：
//!  1. `${}` 注入点（XML `${}` / Java `apply` / `inSql` / `last`）
//!  2. `eq("col", null)` 空值陷阱（仅字面量 null；建议 isNull）
//!  3. 裸 UPDATE / DELETE（无 WHERE；带 last LIMIT 降级）
//!  4. 数字型 `!= ''`（类型可证才报；引属性类型定义查找）
//!
//! 全部纯逻辑：项目信息（实体/DTO 字段类型）经 `TypeIndex` 传入，无 IDE 依赖。

use std::collections::{HashMap, HashSet};

use crate::i18n::{Lang, tr};
use crate::model::SqlStatement;

// ---------------------------------------------------------------------------
// 结果结构
// ---------------------------------------------------------------------------

/// 风险级别（展示层决定样式：红/黄）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Severity {
    /// 高风险：注入点、恒假条件、裸写
    Danger,
    /// 低风险：合法但值得注意的形态
    Warn,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Danger => "danger",
            Severity::Warn => "warn",
        }
    }
}

/// 单条检查结果。
#[derive(Clone, Debug)]
pub struct Finding {
    pub rule: Rule,
    pub severity: Severity,
    /// 源码位置（0-based [line, col, len]；无来源为 None）
    pub pos: Option<(u32, u32, u32)>,
    /// 主信息（已按语言渲染，含具体标识符）
    pub message: String,
    /// 修复建议（已按语言渲染）
    pub suggestion: String,
}

/// 检查结果集（语句级 + 汇总行数）。
#[derive(Clone, Debug, Default)]
pub struct CheckReport {
    pub findings: Vec<Finding>,
}

impl CheckReport {
    pub fn is_empty(&self) -> bool {
        self.findings.is_empty()
    }
    pub fn danger_count(&self) -> usize {
        self.findings.iter().filter(|f| f.severity == Severity::Danger).count()
    }
    pub fn warn_count(&self) -> usize {
        self.findings.iter().filter(|f| f.severity == Severity::Warn).count()
    }
    fn push(&mut self, rule: Rule, severity: Severity, pos: Option<(u32, u32, u32)>, message: String, suggestion: String) {
        self.findings.push(Finding { rule, severity, pos, message, suggestion });
    }
}

// ---------------------------------------------------------------------------
// 类型索引（规则 4）：类简单名 → 字段名 → 字段类型文本
// ---------------------------------------------------------------------------

/// 字段类型查找表（外部由 project.read 构建后传入）。
#[derive(Default)]
pub struct TypeIndex {
    classes: HashMap<String, HashMap<String, String>>,
}

impl TypeIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_class(&mut self, class: &str, fields: HashMap<String, String>) {
        self.classes.insert(class.to_string(), fields);
    }

    /// 类简单名 + 属性名 → 字段类型（找不到返回 None；不猜）。
    pub fn field_type(&self, class: &str, field: &str) -> Option<&str> {
        self.classes.get(class)?.get(field).map(|s| s.as_str())
    }

    pub fn contains_class(&self, class: &str) -> bool {
        self.classes.contains_key(class)
    }

    /// 数值包装类：Integer/Long/Double/Float/Short/Byte/BigDecimal/BigInteger/int/long/…
    pub fn is_numeric_type(ty: &str) -> bool {
        let t = ty.rsplit('.').next().unwrap_or(ty);
        matches!(
            t,
            "int" | "long" | "short" | "byte" | "double" | "float" | "Integer" | "Long" | "Short"
                | "Byte" | "Double" | "Float" | "BigDecimal" | "BigInteger"
        )
    }
}

/// 检查上下文（含类型索引、规则开关与可选的语句级位置基线）。
pub struct CheckCtx {
    pub types: TypeIndex,
    pub lang: Lang,
    /// XML test 属性 → 所属类简单名（`<if test="status != null">` 归属判定的锚点）
    pub test_owner: Option<String>,
    /// 被设置关闭的规则集（面板层从插件设置读入）
    pub rules_off: HashSet<Rule>,
}

impl Default for CheckCtx {
    fn default() -> Self {
        Self { types: TypeIndex::new(), lang: Lang::default(), test_owner: None, rules_off: HashSet::new() }
    }
}

impl CheckCtx {
    pub fn rule_on(&self, r: Rule) -> bool {
        !self.rules_off.contains(&r)
    }
}

// ---------------------------------------------------------------------------
// 规则入口
// ---------------------------------------------------------------------------

/// 规则标识（设置开关 key 对应）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Rule {
    DollarInject,
    EqNull,
    BareWrite,
    NumericNotEmpty,
}

impl Rule {
    pub fn key(self) -> &'static str {
        match self {
            Rule::DollarInject => "dollarInject",
            Rule::EqNull => "eqNull",
            Rule::BareWrite => "bareWrite",
            Rule::NumericNotEmpty => "numericNotEmpty",
        }
    }

    /// 规则启用判定：设置缺省（None）视为启用；显式 "off"/"false" 关闭。
    pub fn enabled(setting: Option<&str>) -> bool {
        !matches!(setting.map(|s| s.trim().to_ascii_lowercase()).as_deref(), Some("off") | Some("false"))
    }
}

// ---------------------------------------------------------------------------
// 规则 1：${} 注入点
// ---------------------------------------------------------------------------

/// 框架自用 token（MyBatis 特殊变量）：不报。
fn is_framework_dollar_token(inner: &str) -> bool {
    let t = inner.trim();
    matches!(t, "_databaseId" | "_parameter" | "_parameter._databaseId") || t.starts_with("ew.")
}

/// ORDER BY ${col} 等动态排序：合法常见用法，降为 warn。
fn dollar_in_order_by(sql: &str) -> bool {
    // SQL 文本里 ${...} 出现在 ORDER BY 之后（文本级近似，够用）
    let upper = sql.to_ascii_uppercase();
    let ob = match upper.find("ORDER BY") {
        Some(i) => i,
        None => return false,
    };
    sql[ob..].contains("${")
}

/// 检查一段 SQL 文本中的 `${}` 使用点。
/// `sql` 为渲染产物（或原始片段）；`pos` 为该文本的源码位置（可选）。
pub fn check_dollar_in_sql(sql: &str, pos: Option<(u32, u32, u32)>, ctx: &CheckCtx) -> Vec<Finding> {
    let mut out = Vec::new();
    if !ctx.rule_on(Rule::DollarInject) {
        return out;
    }
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0usize;
    while i + 1 < chars.len() {
        if chars[i] == '$' && chars[i + 1] == '{' {
            if let Some(close) = find_brace_close(&chars, i + 1) {
                let inner: String = chars[i + 2..close].iter().collect();
                if !is_framework_dollar_token(&inner) {
                    let in_ob = dollar_in_order_by(sql);
                    let sev = if in_ob { Severity::Warn } else { Severity::Danger };
                    out.push(Finding {
                        rule: Rule::DollarInject,
                        severity: sev,
                        pos,
                        message: tr(ctx.lang, "chk_dollar", &[&inner]),
                        suggestion: tr(ctx.lang, "chk_dollar_fix", &[]),
                    });
                }
                i = close;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn find_brace_close(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0;
    for i in open..chars.len() {
        match chars[i] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 规则 2：eq("col", null) —— 需要链调用信息（chain 层调用）；
// 规则 3 的 Wrapper 侧在 chain 层实现（见 chain.rs）：
// 这里提供基于渲染产物 SQL 的通用裸写检查（日志还原 / XML / 注解入口共用）。
// ---------------------------------------------------------------------------

/// 检查一条语句（渲染产物模型）：裸 UPDATE/DELETE 无 WHERE。
pub fn check_bare_write(stmt: &SqlStatement, pos: Option<(u32, u32, u32)>, ctx: &CheckCtx) -> Vec<Finding> {
    let mut report = CheckReport::default();
    check_bare_write_into(stmt, pos, ctx, &mut report);
    report.findings
}

pub fn check_bare_write_into(stmt: &SqlStatement, pos: Option<(u32, u32, u32)>, ctx: &CheckCtx, out: &mut CheckReport) {
    if !ctx.rule_on(Rule::BareWrite) {
        return;
    }
    let (is_write, has_where, has_limit, table) = match stmt {
        SqlStatement::Update(s) => (true, !s.conditions.is_empty(), s.limit.is_some(), s.table.table_name.clone()),
        SqlStatement::Delete(s) => (true, !s.conditions.is_empty(), s.limit.is_some(), s.table.table_name.clone()),
        SqlStatement::Select(_) => (false, true, false, String::new()),
    };
    if is_write && !has_where {
        let sev = if has_limit { Severity::Warn } else { Severity::Danger };
        let kind = match stmt {
            SqlStatement::Update(_) => "UPDATE",
            SqlStatement::Delete(_) => "DELETE",
            _ => "",
        };
        out.push(
            Rule::BareWrite,
            sev,
            pos,
            tr(ctx.lang, "chk_bare", &[kind, &table]),
            tr(ctx.lang, "chk_bare_fix", &[]),
        );
    }
}

// ---------------------------------------------------------------------------
// 规则 4：数字型 != '' —— XML/注解 test 表达式侧
// ---------------------------------------------------------------------------

/// test 表达式引用的属性 + 从 test 里抽取的显式比较形态。
pub fn test_expr_findings(test: &str, refs: &[String], pos: Option<(u32, u32, u32)>, ctx: &CheckCtx) -> Vec<Finding> {
    let mut out = Vec::new();
    if !ctx.rule_on(Rule::NumericNotEmpty) {
        return out;
    }
    // 只处理明确的 `x != ''` / `x != ""` 形态，且 x 的类型已知为数值
    let lower = test.replace(' ', "");
    for r in refs {
        let pat_q = format!("{}!=''", r);
        let pat_dq = format!("{}!=\"\"", r);
        if lower.contains(&pat_q) || lower.contains(&pat_dq) {
            let owner = ctx.test_owner.as_deref().unwrap_or("");
            let ty = if !owner.is_empty() { ctx.types.field_type(owner, r) } else { None };
            match ty {
                Some(t) if TypeIndex::is_numeric_type(t) => {
                    out.push(Finding {
                        rule: Rule::NumericNotEmpty,
                        severity: Severity::Warn,
                        pos,
                        message: tr(ctx.lang, "chk_numempty", &[r, t]),
                        suggestion: tr(ctx.lang, "chk_numempty_fix", &[]),
                    });
                }
                _ => {} // 类型不可知：不报（宁可漏报）
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 模型条件遍历：Wrapper 语句模型的规则 2（= NULL）与 Raw 片段内 ${}（规则 1）
// ---------------------------------------------------------------------------

fn literal_is_null(v: &crate::model::SqlValue) -> bool {
    matches!(v, crate::model::SqlValue::Literal { ty, .. } if ty == "Null")
}

fn walk_conditions(conds: &[crate::model::Condition], out: &mut Vec<(String, String)>) {
    use crate::model::Condition;
    for c in conds {
        match c {
            Condition::Simple { column, value, .. } => {
                if literal_is_null(value) {
                    out.push(("null".into(), column.qualified()));
                }
                if let crate::model::SqlValue::Literal { raw, .. } = value {
                    if raw.contains("${") {
                        out.push(("dollar".into(), raw.clone()));
                    }
                }
            }
            Condition::Raw { text, .. } => {
                if text.contains("${") {
                    out.push(("dollar".into(), text.clone()));
                }
            }
            Condition::Subquery { fragment, .. } => {
                if fragment.text.contains("${") {
                    out.push(("dollar".into(), fragment.text.clone()));
                }
            }
            Condition::Group { children, .. } => walk_conditions(children, out),
            Condition::Not { child, .. } => walk_conditions(std::slice::from_ref(child.as_ref()), out),
            _ => {}
        }
    }
}

/// 对 Wrapper 语句模型跑规则 1（Raw/字面量 ${}）与规则 2（= NULL）。
pub fn check_statement_model(stmt: &SqlStatement, pos: Option<(u32, u32, u32)>, ctx: &CheckCtx) -> Vec<Finding> {
    let mut out = Vec::new();
    let conds: Vec<crate::model::Condition> = match stmt {
        SqlStatement::Select(s) => {
            let mut all = s.conditions.clone();
            if let Some(h) = &s.having {
                all.push(h.clone());
            }
            all.extend(s.joins.iter().flat_map(|j| j.on.iter().cloned()).collect::<Vec<_>>());
            all
        }
        SqlStatement::Update(s) => {
            let mut all = s.conditions.clone();
            all.extend(s.joins.iter().flat_map(|j| j.on.iter().cloned()).collect::<Vec<_>>());
            all
        }
        SqlStatement::Delete(s) => s.conditions.clone(),
    };
    let mut hits: Vec<(String, String)> = Vec::new();
    walk_conditions(&conds, &mut hits);
    for (kind, target) in hits {
        if kind == "null" {
            if !ctx.rule_on(Rule::EqNull) {
                continue;
            }
            out.push(Finding {
                rule: Rule::EqNull,
                severity: Severity::Danger,
                pos,
                message: tr(ctx.lang, "chk_eqnull", &["eq", &target]),
                suggestion: tr(ctx.lang, "chk_eqnull_fix", &[]),
            });
        } else {
            out.extend(check_dollar_in_sql(&target.replace('"', "'"), pos, ctx));
        }
    }
    let mut report = CheckReport::default();
    check_bare_write_into(stmt, pos, ctx, &mut report);
    out.extend(report.findings);
    out
}

// ---------------------------------------------------------------------------
// Java 链侧检查（规则 1/2/3）：由 chain 层分析时填充（见 chain.rs 的 CollectInto）
// ---------------------------------------------------------------------------

/// `eq("col", literal_null)` 检测：返回是否命中（供链分析调用点使用）。
pub fn is_eq_null_call(name: &str, args_raw: &[String]) -> bool {
    if !matches!(name, "eq" | "ne" | "gt" | "ge" | "lt" | "le") {
        return false;
    }
    // 最后一个实参为字面量 null
    matches!(args_raw.last(), Some(a) if a.trim() == "null")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

    fn ctx() -> CheckCtx {
        CheckCtx::default()
    }

    fn mk_update(where_conds: Vec<Condition>, limit: Option<u64>) -> SqlStatement {
        SqlStatement::Update(UpdateStatement {
            table: TableInfo { entity_class_name: "User".into(), table_name: "user".into(), columns: vec![], ..Default::default() },
            table_alias: None,
            sets: vec![],
            raw_set: None,
            conditions: where_conds,
            joins: vec![],
            limit: limit.map(|n| LimitClause { offset: None, count: SqlValue::num_ret(n) }),
            raw_tail: None,
            unknown_methods: vec![],
        })
    }

    impl SqlValue {
        fn num_ret(n: u64) -> Self {
            SqlValue::Literal { raw: n.to_string(), unquoted: String::new(), ty: "Number".into() }
        }
    }

    #[test]
    fn dollar_inject_basic() {
        let f = check_dollar_in_sql("SELECT * FROM user WHERE name = '${name}'", None, &ctx());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Danger);
        assert_eq!(f[0].rule, Rule::DollarInject);
    }

    #[test]
    fn dollar_in_order_by_warn() {
        let f = check_dollar_in_sql("SELECT * FROM user ORDER BY ${col}", None, &ctx());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Warn);
    }

    #[test]
    fn dollar_framework_token_skipped() {
        let f = check_dollar_in_sql("SELECT * FROM ${_databaseId}_user", None, &ctx());
        assert!(f.is_empty());
    }

    #[test]
    fn ew_token_skipped() {
        let f = check_dollar_in_sql("SELECT * FROM user ${ew.sqlSegment}", None, &ctx());
        assert!(f.is_empty());
    }

    #[test]
    fn bare_update_danger() {
        let s = mk_update(vec![], None);
        let f = check_bare_write(&s, None, &ctx());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Danger);
        assert!(f[0].message.contains("UPDATE"));
        assert!(f[0].message.contains("user"));
    }

    #[test]
    fn bare_update_with_limit_warn() {
        let s = mk_update(vec![], Some(10));
        let f = check_bare_write(&s, None, &ctx());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].severity, Severity::Warn);
    }

    #[test]
    fn update_with_where_ok() {
        let c = condition_eq();
        let s = mk_update(vec![c], None);
        let f = check_bare_write(&s, None, &ctx());
        assert!(f.is_empty());
    }

    fn condition_eq() -> Condition {
        Condition::Simple {
            column: ColumnRef { table_alias: None, column_name: "id".into(), function: None, alias: None },
            op: "=".into(),
            value: SqlValue::number_literal("1"),
            toggle: None,
        }
    }

    #[test]
    fn numeric_not_empty_typed() {
        let mut types = TypeIndex::new();
        let mut fields = HashMap::new();
        fields.insert("status".to_string(), "Integer".to_string());
        types.add_class("UserQuery", fields);
        let c = CheckCtx { types, lang: Lang::Zh, test_owner: Some("UserQuery".into()), rules_off: Default::default() };
        let f = test_expr_findings("status != null and status != ''", &["status".to_string()], None, &c);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].rule, Rule::NumericNotEmpty);
        assert!(f[0].message.contains("status"));
        assert!(f[0].message.contains("Integer"));
    }

    #[test]
    fn string_not_empty_not_reported() {
        let mut types = TypeIndex::new();
        let mut fields = HashMap::new();
        fields.insert("name".to_string(), "String".to_string());
        types.add_class("UserQuery", fields);
        let c = CheckCtx { types, lang: Lang::Zh, test_owner: Some("UserQuery".into()), rules_off: Default::default() };
        let f = test_expr_findings("name != null and name != ''", &["name".to_string()], None, &c);
        assert!(f.is_empty(), "String 类型不报: {f:?}");
    }

    #[test]
    fn unknown_type_not_reported() {
        let c = CheckCtx { types: TypeIndex::new(), lang: Lang::Zh, test_owner: Some("Nope".into()), rules_off: Default::default() };
        let f = test_expr_findings("status != null and status != ''", &["status".to_string()], None, &c);
        assert!(f.is_empty(), "类型不可知不报");
    }

    #[test]
    fn eq_null_call_detection() {
        assert!(is_eq_null_call("eq", &["\"status\"".into(), "null".into()]));
        assert!(is_eq_null_call("eq", &["\"status\"".into(), " someVar ".into()]).eq(&false));
        assert!(is_eq_null_call("isNull", &["\"status\"".into(), "null".into()]).eq(&false));
    }
}
