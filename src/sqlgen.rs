//! SQL 渲染器：语句模型 → SQL 文本。
//!
//! 渲染约定：
//!  - 关键字大写；多行模式各子句独占一行，WHERE 首条件无前缀，后续条件 4 空格缩进 + `AND` 开头
//!  - 无参 `or()` 在解析层已折算为 `Group(OR, [prev, next])`，列表层面恒 AND 连接
//!  - 字面量直接渲染（字符串加单引号并转义），运行期值渲染 `?` 并按顺序收集来源
//!  - `enabled_condition_ids`（None = 按各条件 toggle 默认）过滤动态条件
//!  - 未指定 SELECT 列且实体列已知 → 展开全列；实体不可知 → `*`

use crate::i18n::tr;
use crate::model::*;

/// 渲染产物：SQL + 参数来源（与 `?` 一一对应）+ 回填提示。
#[derive(Clone, Debug, Default)]
pub struct GeneratedSql {
    pub sql: String,
    /// 参数来源（变量名/表达式文本），与 SQL 中 `?` 顺序一致
    pub params: Vec<String>,
    /// 与 params 并行的回填提示
    pub hints: Vec<ParamHint>,
}

impl GeneratedSql {
    pub fn param_count(&self) -> usize {
        self.params.len()
    }
}

/// 用户回填的参数值（与渲染顺序对齐；None = 保留 `?`）。
pub type ParamFill<'a> = &'a [Option<String>];

/// 渲染上下文：动态条件开关 + 参数回填 + 紧凑模式 + 文案语言。
#[derive(Clone, Copy)]
pub struct RenderOptions<'a> {
    /// None = 按 toggle.defaultEnabled；Some = 仅渲染 id 在集合内（或无 toggle）的条件
    pub enabled_condition_ids: Option<&'a std::collections::HashSet<String>>,
    /// 参数回填值（按渲染顺序取值，直接渲染进 SQL）
    pub param_fill: Option<ParamFill<'a>>,
    /// 紧凑模式：子句单行连接
    pub compact: bool,
    /// SQL 内注释文案语言
    pub lang: crate::i18n::Lang,
}

impl<'a> Default for RenderOptions<'a> {
    fn default() -> Self {
        Self { enabled_condition_ids: None, param_fill: None, compact: false, lang: crate::i18n::Lang::default() }
    }
}

/// 条件是否渲染（无 toggle 恒渲染）。
pub fn condition_enabled(cond: &Condition, enabled: Option<&std::collections::HashSet<String>>) -> bool {
    match cond.toggle() {
        None => true,
        Some(t) => match enabled {
            None => t.default_enabled,
            Some(set) => set.contains(&t.id),
        },
    }
}

/// 收集条件树上的全部开关（含禁用项：面板要展示全部复选框）。
pub fn collect_toggles(cond: &Condition, out: &mut Vec<ConditionToggle>) {
    if let Some(t) = cond.toggle() {
        if !out.iter().any(|e| e.id == t.id) {
            out.push(t.clone());
        }
    }
    match cond {
        Condition::Group { children, .. } => children.iter().for_each(|c| collect_toggles(c, out)),
        Condition::Not { child, .. } => collect_toggles(child, out),
        _ => {}
    }
}

/// 语句层面收集全部开关（含 GROUP BY / ORDER BY 与原生尾缀上的守卫开关）。
pub fn all_toggles(st: &SqlStatement) -> Vec<ConditionToggle> {
    let mut out = Vec::new();
    let push = |t: Option<&ConditionToggle>, out: &mut Vec<ConditionToggle>| {
        if let Some(t) = t {
            if !out.iter().any(|e| e.id == t.id) {
                out.push(t.clone());
            }
        }
    };
    match st {
        SqlStatement::Select(s) => {
            s.conditions.iter().for_each(|c| collect_toggles(c, &mut out));
            if let Some(h) = &s.having {
                collect_toggles(h, &mut out);
            }
            s.group_by.iter().for_each(|g| push(g.toggle.as_ref(), &mut out));
            s.order_by.iter().for_each(|o| push(o.toggle.as_ref(), &mut out));
            if let Some(t) = &s.raw_tail {
                push(t.toggle.as_ref(), &mut out);
            }
        }
        SqlStatement::Update(s) => {
            s.conditions.iter().for_each(|c| collect_toggles(c, &mut out));
            if let Some(t) = &s.raw_tail {
                push(t.toggle.as_ref(), &mut out);
            }
        }
        SqlStatement::Delete(s) => {
            s.conditions.iter().for_each(|c| collect_toggles(c, &mut out));
            if let Some(t) = &s.raw_tail {
                push(t.toggle.as_ref(), &mut out);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 主入口
// ---------------------------------------------------------------------------

/// 生成 SQL。
pub fn generate(statement: &SqlStatement, opts: &RenderOptions) -> GeneratedSql {
    let mut g = GeneratedSql::default();
    g.sql = generate_to(statement, opts, &mut g.params, &mut g.hints);
    g
}

/// 单条件文本（面板标签用；占位渲染 `?`）。
pub fn render_condition_text(cond: &Condition) -> String {
    let mut params = Vec::new();
    let mut hints = Vec::new();
    render_condition(cond, &RenderOptions::default(), &mut params, &mut hints)
}

fn generate_to(
    statement: &SqlStatement,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> String {
    match statement {
        SqlStatement::Select(s) => generate_select(s, opts, params, hints),
        SqlStatement::Update(s) => generate_update(s, opts, params, hints),
        SqlStatement::Delete(s) => generate_delete(s, opts, params, hints),
    }
}

fn push_fragment_params(fragment: &SqlFragment, params: &mut Vec<String>, hints: &mut Vec<ParamHint>) {
    params.extend(fragment.params.iter().cloned());
    for _ in 0..fragment.params.len() {
        hints.push(ParamHint { quote: false, like: LikePosition::None, in_list: false });
    }
}

// ---------------------------------------------------------------------------
// SELECT
// ---------------------------------------------------------------------------

fn select_columns_of(s: &SelectStatement) -> Vec<ColumnRef> {
    if s.select_columns.is_empty() {
        if s.table.columns.is_empty() {
            vec![ColumnRef { column_name: "*".into(), ..Default::default() }]
        } else {
            s.table
                .columns
                .iter()
                .map(|c| ColumnRef {
                    table_alias: s.table_alias.clone(),
                    column_name: c.clone(),
                    ..Default::default()
                })
                .collect()
        }
    } else {
        s.select_columns.clone()
    }
}

fn generate_select(
    s: &SelectStatement,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> String {
    let nl = if opts.compact { " " } else { "\n" };
    let mut sb = String::new();

    if let Some(first) = &s.raw_first {
        push_fragment_params(first, params, hints);
        sb.push_str(&first.text);
        sb.push(' ');
    }

    sb.push_str("SELECT ");
    if s.distinct {
        sb.push_str("DISTINCT ");
    }
    let cols: Vec<String> = select_columns_of(s).iter().map(|c| c.qualified()).collect();
    sb.push_str(&cols.join(", "));

    sb.push_str(nl);
    sb.push_str("FROM ");
    sb.push_str(&s.table.table_name);
    if let Some(a) = &s.table_alias {
        sb.push(' ');
        sb.push_str(a);
    }

    for join in &s.joins {
        sb.push_str(nl);
        sb.push_str(&render_join(join, opts, params, hints));
    }

    let where_sql = render_condition_list(&s.conditions, Connector::And, !opts.compact, opts, params, hints);
    if !where_sql.is_empty() {
        sb.push_str(nl);
        sb.push_str("WHERE ");
        sb.push_str(&where_sql);
    }

    let group_items: Vec<String> = s
        .group_by
        .iter()
        .filter(|g| match &g.toggle {
            None => true,
            Some(t) => match opts.enabled_condition_ids {
                None => t.default_enabled,
                Some(set) => set.contains(&t.id),
            },
        })
        .map(|g| g.column.qualified())
        .collect();
    if !group_items.is_empty() {
        sb.push_str(nl);
        sb.push_str("GROUP BY ");
        sb.push_str(&group_items.join(", "));
    }

    if let Some(h) = &s.having {
        if condition_enabled(h, opts.enabled_condition_ids) {
            let text = render_condition(h, opts, params, hints);
            if !text.is_empty() {
                sb.push_str(nl);
                sb.push_str("HAVING ");
                sb.push_str(&text);
            }
        }
    }

    let order_items: Vec<String> = s
        .order_by
        .iter()
        .filter(|o| match &o.toggle {
            None => true,
            Some(t) => match opts.enabled_condition_ids {
                None => t.default_enabled,
                Some(set) => set.contains(&t.id),
            },
        })
        .map(|o| format!("{} {}", o.column.qualified(), if o.asc { "ASC" } else { "DESC" }))
        .collect();
    if !order_items.is_empty() {
        sb.push_str(nl);
        sb.push_str("ORDER BY ");
        sb.push_str(&order_items.join(", "));
    }

    if let Some(tail) = &s.raw_tail {
        let on = match &tail.toggle {
            None => true,
            Some(t) => match opts.enabled_condition_ids {
                None => t.default_enabled,
                Some(set) => set.contains(&t.id),
            },
        };
        if on {
            push_fragment_params(&tail.fragment, params, hints);
            sb.push_str(nl);
            sb.push_str(&tail.fragment.text);
        }
    }

    if let Some(limit) = &s.limit {
        let offset = render_opt_value(&limit.offset, opts, params, hints);
        let count = render_value(&limit.count, opts, params, hints);
        sb.push_str(nl);
        match offset {
            Some(o) => sb.push_str(&format!("LIMIT {}, {}", o, count)),
            None => sb.push_str(&format!("LIMIT {}", count)),
        }
    }

    if let Some(c) = &s.comment {
        sb.push_str(nl);
        sb.push_str(&format!("/* {} */", c));
    }

    sb
}

fn render_join(join: &JoinClause, opts: &RenderOptions, params: &mut Vec<String>, hints: &mut Vec<ParamHint>) -> String {
    let mut sb = String::new();
    sb.push_str(join.join_type.sql());
    sb.push(' ');
    sb.push_str(&join.table);
    if let Some(a) = &join.alias {
        sb.push(' ');
        sb.push_str(a);
    }
    let on = render_condition_list(&join.on, Connector::And, false, opts, params, hints);
    if !on.is_empty() {
        sb.push_str(" ON ");
        sb.push_str(&on);
    }
    sb
}

// ---------------------------------------------------------------------------
// UPDATE / DELETE
// ---------------------------------------------------------------------------

/// 原生尾缀是否渲染（无开关恒渲染）。
fn raw_tail_enabled(tail: &crate::model::RawTailClause, opts: &RenderOptions) -> bool {
    match &tail.toggle {
        None => true,
        Some(t) => match opts.enabled_condition_ids {
            None => t.default_enabled,
            Some(set) => set.contains(&t.id),
        },
    }
}

fn generate_update(
    s: &UpdateStatement,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> String {
    let nl = if opts.compact { " " } else { "\n" };
    let mut sb = String::from("UPDATE ");
    sb.push_str(&s.table.table_name);
    if let Some(a) = &s.table_alias {
        sb.push(' ');
        sb.push_str(a);
    }

    for join in &s.joins {
        sb.push_str(nl);
        sb.push_str(&render_join(join, opts, params, hints));
    }

    let mut sets: Vec<String> = s
        .sets
        .iter()
        .map(|set| format!("{} = {}", set.column.qualified(), render_value(&set.value, opts, params, hints)))
        .collect();
    if let Some(raw) = &s.raw_set {
        push_fragment_params(raw, params, hints);
        sets.push(raw.text.clone());
    }
    if !sets.is_empty() {
        sb.push_str(nl);
        sb.push_str("SET ");
        sb.push_str(&sets.join(", "));
    }

    let where_sql = render_condition_list(&s.conditions, Connector::And, !opts.compact, opts, params, hints);
    if !where_sql.is_empty() {
        sb.push_str(nl);
        sb.push_str("WHERE ");
        sb.push_str(&where_sql);
    }

    if let Some(tail) = &s.raw_tail {
        let on = raw_tail_enabled(tail, opts);
        if on {
            push_fragment_params(&tail.fragment, params, hints);
            sb.push_str(nl);
            sb.push_str(&tail.fragment.text);
        }
    }

    if let Some(limit) = &s.limit {
        // MySQL 单表 UPDATE LIMIT；联表/别名/OFFSET 形态不渲染
        let single = s.joins.is_empty() && s.table_alias.is_none() && limit.offset.is_none();
        if single {
            sb.push_str(nl);
            sb.push_str(&format!("LIMIT {}", render_value(&limit.count, opts, params, hints)));
        } else {
            sb.push_str(nl);
            sb.push_str(&tr(opts.lang, "sqlc_update_limit", &[]));
        }
    }
    sb
}

fn generate_delete(
    s: &DeleteStatement,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> String {
    let nl = if opts.compact { " " } else { "\n" };
    let mut sb = String::from("DELETE FROM ");
    sb.push_str(&s.table.table_name);

    let where_sql = render_condition_list(&s.conditions, Connector::And, !opts.compact, opts, params, hints);
    if !where_sql.is_empty() {
        sb.push_str(nl);
        sb.push_str("WHERE ");
        sb.push_str(&where_sql);
    }

    if let Some(tail) = &s.raw_tail {
        let on = raw_tail_enabled(tail, opts);
        if on {
            push_fragment_params(&tail.fragment, params, hints);
            sb.push_str(nl);
            sb.push_str(&tail.fragment.text);
        }
    }
    sb
}

// ---------------------------------------------------------------------------
// 条件渲染
// ---------------------------------------------------------------------------

/// 条件列表渲染：`connector` 连接；indent=true 时首条件无前缀、后续 `\n    AND xxx`。
pub fn render_condition_list(
    list: &[Condition],
    connector: Connector,
    indent: bool,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> String {
    let rendered: Vec<String> = list
        .iter()
        .filter(|c| condition_enabled(c, opts.enabled_condition_ids))
        .map(|c| render_condition(c, opts, params, hints))
        .filter(|t| !t.is_empty())
        .collect();
    if rendered.is_empty() {
        return String::new();
    }
    if indent {
        rendered
            .iter()
            .enumerate()
            .map(|(i, r)| if i == 0 { r.clone() } else { format!("    {} {}", connector.sql(), r) })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        rendered.join(&format!(" {} ", connector.sql()))
    }
}

/// 渲染单个条件（不可见 → 空串）。
pub fn render_condition(
    cond: &Condition,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> String {
    if !condition_enabled(cond, opts.enabled_condition_ids) {
        return String::new();
    }
    match cond {
        Condition::Simple { column, op, value, .. } => {
            let mut hint_override = None;
            if matches!(value, SqlValue::Placeholder { .. }) {
                hint_override = value.default_hint();
            }
            format!("{} {} {}", column.qualified(), op, render_value_with(value, hint_override, opts, params, hints))
        }
        Condition::Like { column, negated, position, value, .. } => {
            let op = if *negated { "NOT LIKE" } else { "LIKE" };
            let pattern = match value {
                SqlValue::Literal { unquoted, ty, .. } if ty == "String" => {
                    let v = match position {
                        LikePosition::Left => format!("%{unquoted}"),
                        LikePosition::Right => format!("{unquoted}%"),
                        LikePosition::Both => format!("%{unquoted}%"),
                        LikePosition::None => unquoted.clone(),
                    };
                    format!("'{}'", v)
                }
                _ => {
                    let mut hint_override = value.default_hint().map(|mut h| {
                        h.like = *position;
                        h
                    });
                    if hint_override.is_none() {
                        let mut h = ParamHint { quote: true, like: *position, in_list: false };
                        if let SqlValue::Placeholder { hint, .. } = value {
                            h = *hint;
                            h.like = *position;
                        }
                        hint_override = Some(h);
                    }
                    let inner = render_value_with(value, hint_override, opts, params, hints);
                    // 回填值已按 hint.like 带百分号形态；未回填的 `?` 在此包装
                    if inner == "?" {
                        match position {
                            LikePosition::Both => "'%?%'".to_string(),
                            LikePosition::Left => "'%?'".to_string(),
                            LikePosition::Right => "'?%'".to_string(),
                            LikePosition::None => inner,
                        }
                    } else {
                        inner
                    }
                }
            };
            format!("{} {} {}", column.qualified(), op, pattern)
        }
        Condition::InList { column, negated, values, .. } => {
            if values.is_empty() {
                return String::new();
            }
            let rendered: Vec<String> = values
                .iter()
                .map(|v| {
                    let hint_override = v.default_hint().map(|mut h| {
                        h.in_list = true;
                        h
                    });
                    render_value_with(v, hint_override, opts, params, hints)
                })
                .collect();
            let op = if *negated { "NOT IN" } else { "IN" };
            format!("{} {} ({})", column.qualified(), op, rendered.join(", "))
        }
        Condition::Between { column, negated, from, to, .. } => {
            let op = if *negated { "NOT BETWEEN" } else { "BETWEEN" };
            let f = render_value(from, opts, params, hints);
            let t = render_value(to, opts, params, hints);
            format!("{} {} {} AND {}", column.qualified(), op, f, t)
        }
        Condition::Subquery { column, op, fragment, negated, .. } => {
            push_fragment_params(fragment, params, hints);
            let frag_text = if fragment.text.trim().is_empty() { "?".to_string() } else { fragment.text.clone() };
            let op_text = if *negated { format!("NOT {}", op) } else { op.clone() };
            match column {
                Some(c) if !c.column_name.is_empty() => format!("{} {} ({})", c.qualified(), op_text, frag_text),
                _ => format!("{} ({})", op_text, frag_text),
            }
        }
        Condition::Unary { column, op, .. } => format!("{} {}", column.qualified(), op),
        Condition::Raw { text, params: raw_params, .. } => {
            for p in raw_params {
                if let SqlValue::Placeholder { source, hint } = p {
                    params.push(source.clone());
                    hints.push(*hint);
                }
            }
            text.clone()
        }
        Condition::Group { connector, children, toggle, .. } => {
            // 组带开关：子条件按各自默认渲染（enabledIds 不透传）；无开关组透传
            let child_opts = RenderOptions {
                enabled_condition_ids: if toggle.is_some() { None } else { opts.enabled_condition_ids },
                param_fill: opts.param_fill,
                compact: true,
                lang: opts.lang,
            };
            let inner = render_condition_list(children, *connector, false, &child_opts, params, hints);
            if inner.is_empty() {
                String::new()
            } else {
                format!("({})", inner)
            }
        }
        Condition::Not { child, .. } => {
            let inner = render_condition(child, opts, params, hints);
            if inner.is_empty() {
                String::new()
            } else {
                format!("NOT ({})", inner)
            }
        }
    }
}

/// 渲染值：字面量直接落 SQL；占位 `?` + 收集来源；回填值优先。
pub fn render_value(
    value: &SqlValue,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> String {
    render_value_with(value, None, opts, params, hints)
}

pub fn render_value_with(
    value: &SqlValue,
    hint_override: Option<ParamHint>,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> String {
    match value {
        SqlValue::Literal { raw, unquoted, ty } => match ty.as_str() {
            "String" => format!("'{}'", unquoted.replace('\'', "''")),
            _ => raw.clone(),
        },
        SqlValue::Placeholder { source, hint } => {
            params.push(source.clone());
            hints.push(hint_override.unwrap_or(*hint));
            let idx = params.len() - 1;
            if let Some(fill) = opts.param_fill {
                if let Some(Some(v)) = fill.get(idx) {
                    return fill_value(v, hint_override.unwrap_or(*hint));
                }
            }
            "?".to_string()
        }
    }
}

fn render_opt_value(
    value: &Option<SqlValue>,
    opts: &RenderOptions,
    params: &mut Vec<String>,
    hints: &mut Vec<ParamHint>,
) -> Option<String> {
    value.as_ref().map(|v| render_value(v, opts, params, hints))
}

/// 回填值拼接（按提示加引号 / LIKE 百分号 / in 多值展开）。
pub fn fill_value(raw: &str, hint: ParamHint) -> String {
    if hint.in_list {
        // 逗号分割多值：`1,2,3` 独立引号包裹（字符串型）或原样（数值型）
        let parts: Vec<String> = raw.split(',').map(|p| p.trim()).filter(|p| !p.is_empty()).map(scalar).collect();
        if parts.is_empty() {
            return "NULL".into();
        }
        return parts.join(", ");
    }
    scalar(raw).and_then_like(hint.like)
}

fn scalar(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("null") {
        return "NULL".into();
    }
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") {
        return t.to_ascii_lowercase();
    }
    let already_quoted = t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2;
    if already_quoted {
        return t.to_string();
    }
    let is_number = t.parse::<f64>().is_ok();
    if is_number {
        return t.to_string();
    }
    format!("'{}'", t.replace('\'', "''"))
}

trait LikeExt {
    fn and_then_like(self, pos: LikePosition) -> String;
}

impl LikeExt for String {
    fn and_then_like(self, pos: LikePosition) -> String {
        let inner = strip_quotes(&self);
        match pos {
            LikePosition::Both => format!("'%{}%'", inner),
            LikePosition::Left => format!("'%{}'", inner),
            LikePosition::Right => format!("{}%'", inner),
            LikePosition::None => self,
        }
    }
}

fn strip_quotes(s: &str) -> String {
    let t = s.trim();
    if t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2 {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pl(source: &str) -> SqlValue {
        SqlValue::placeholder(source)
    }
    fn col(name: &str) -> ColumnRef {
        ColumnRef { column_name: name.into(), ..Default::default() }
    }

    #[test]
    fn select_render_multi_line() {
        let stmt = SqlStatement::Select(SelectStatement {
            table: TableInfo {
                entity_class_name: "User".into(),
                table_name: "user".into(),
                columns: vec!["id".into(), "name".into(), "age".into()],
                ..Default::default()
            },
            conditions: vec![
                Condition::Simple { column: col("name"), op: "=".into(), value: pl("name"), toggle: None },
                Condition::Simple { column: col("age"), op: ">".into(), value: SqlValue::number_literal("18"), toggle: None },
            ],
            order_by: vec![OrderByItem { column: col("id"), asc: false, toggle: None }],
            limit: Some(LimitClause { offset: None, count: SqlValue::number_literal("10") }),
            ..Default::default()
        });
        let g = generate(&stmt, &RenderOptions::default());
        assert_eq!(
            g.sql,
            "SELECT id, name, age\nFROM user\nWHERE name = ?\n    AND age > 18\nORDER BY id DESC\nLIMIT 10"
        );
        assert_eq!(g.params, vec!["name"]);
    }

    #[test]
    fn or_group_and_toggle() {
        // orPending 折算的 OR 分组
        let group = Condition::Group {
            connector: Connector::Or,
            children: vec![
                Condition::Simple { column: col("name"), op: "=".into(), value: pl("name"), toggle: None },
                Condition::Simple { column: col("age"), op: "=".into(), value: pl("age"), toggle: None },
            ],
            toggle: None,
        };
        let stmt = SqlStatement::Select(SelectStatement {
            table: table_name_default("user"),
            conditions: vec![
                Condition::Simple { column: col("id"), op: ">".into(), value: SqlValue::number_literal("0"), toggle: None },
                group,
            ],
            select_columns: vec![col("id")],
            ..Default::default()
        });
        let g = generate(&stmt, &RenderOptions::default());
        assert_eq!(g.sql, "SELECT id\nFROM user\nWHERE id > 0\n    AND (name = ? OR age = ?)");
    }

    fn table_name_default(n: &str) -> TableInfo {
        TableInfo { entity_class_name: n.into(), table_name: n.into(), columns: vec![], ..Default::default() }
    }

    #[test]
    fn toggle_filtering() {
        let toggle = ConditionToggle { id: "c1".into(), source: "flag".into(), default_enabled: false };
        let stmt = SqlStatement::Delete(DeleteStatement {
            table: table_name_default("user"),
            conditions: vec![Condition::Simple {
                column: col("del_flag"),
                op: "=".into(),
                value: SqlValue::number_literal("1"),
                toggle: Some(toggle),
            }],
            ..Default::default()
        });
        // 默认（false）→ 无 WHERE（全表删）
        let g1 = generate(&stmt, &RenderOptions::default());
        assert_eq!(g1.sql, "DELETE FROM user");
        // 用户勾选 c1 → 过滤恢复
        let mut set = std::collections::HashSet::new();
        set.insert("c1".to_string());
        let g2 = generate(&stmt, &RenderOptions { enabled_condition_ids: Some(&set), ..Default::default() });
        assert_eq!(g2.sql, "DELETE FROM user\nWHERE del_flag = 1");
    }

    #[test]
    fn update_with_set_and_last_tail() {
        let stmt = SqlStatement::Update(UpdateStatement {
            table: table_name_default("user"),
            sets: vec![SetClause { column: col("status"), value: SqlValue::number_literal("2") }],
            conditions: vec![Condition::Simple { column: col("id"), op: "=".into(), value: pl("id"), toggle: None }],
            raw_tail: Some(RawTailClause::plain(SqlFragment { text: "AND (total - 1 >= 0)".into(), params: vec![] })),
            ..Default::default()
        });
        let g = generate(&stmt, &RenderOptions::default());
        assert_eq!(g.sql, "UPDATE user\nSET status = 2\nWHERE id = ?\nAND (total - 1 >= 0)");
    }

    #[test]
    fn like_and_fill() {
        let cond = Condition::Like {
            column: col("name"),
            negated: false,
            position: LikePosition::Both,
            value: pl("kw"),
            toggle: None,
        };
        let mut params = vec![];
        let mut hints = vec![];
        let out = render_condition(&cond, &RenderOptions::default(), &mut params, &mut hints);
        assert_eq!(params, vec!["kw"]);
        assert_eq!(out, "name LIKE '%?%'");

        // 回填（全新收集器：占位索引与渲染顺序一致）
        let fill = [Some("Tom".to_string())];
        let mut params2 = vec![];
        let mut hints2 = vec![];
        let out2 = render_condition(
            &cond,
            &RenderOptions { param_fill: Some(&fill), ..Default::default() },
            &mut params2,
            &mut hints2,
        );
        assert_eq!(out2, "name LIKE '%Tom%'", "{}", out2);
        assert_eq!(params2, vec!["kw"]);
    }

    #[test]
    fn in_list_fill() {
        let hint = ParamHint { quote: true, like: LikePosition::None, in_list: true };
        // 数字字面量不加引号（MySQL 数值列语义），非数字独立引号
        assert_eq!(fill_value("1, 2, 3", hint), "1, 2, 3");
        assert_eq!(fill_value("a, b", hint), "'a', 'b'");
        let hint_num = ParamHint { quote: false, like: LikePosition::None, in_list: true };
        assert_eq!(fill_value("1,2,3", hint_num), "1, 2, 3");
        assert_eq!(fill_value("x,y", hint_num), "'x', 'y'");
    }
}
