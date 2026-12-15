//! 语句模型：Wrapper / XML 解析的中间表示，与渲染层解耦。
//!
//! 「解析 → 模型 → 渲染（可带勾选/回填）」三段结构，便于动态条件开关与参数回填重渲染。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// 值：静态字面量（可直接渲染进 SQL 或占位）或运行期占位（`?` + 来源）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum SqlValue {
    Literal {
        /// 原始文本
        raw: String,
        /// 字符串字面量去引号后的文本；非字符串字面量为空
        unquoted: String,
        /// 字面量类型：String / Number / Boolean / Null / Other
        ty: String,
    },
    Placeholder {
        /// 来源文本（变量名 / 表达式），用于参数对照表
        source: String,
        /// 提示：该参数应按什么形态拼接（引号 / LIKE 百分号）
        hint: ParamHint,
    },
}

impl SqlValue {
    pub fn string_literal(s: &str) -> Self {
        SqlValue::Literal { raw: format!("\"{}\"", s), unquoted: s.to_string(), ty: "String".into() }
    }
    pub fn number_literal(raw: &str) -> Self {
        SqlValue::Literal { raw: raw.to_string(), unquoted: String::new(), ty: "Number".into() }
    }
    pub fn boolean_literal(b: bool) -> Self {
        SqlValue::Literal { raw: b.to_string(), unquoted: String::new(), ty: "Boolean".into() }
    }
    pub fn placeholder(source: &str) -> Self {
        SqlValue::Placeholder {
            source: source.to_string(),
            hint: ParamHint { quote: true, like: LikePosition::None, in_list: false },
        }
    }
    /// 纯运行期 SQL 片段参数来源（拼接中的 `?`）。
    pub fn fragment_placeholder() -> Self {
        SqlValue::Placeholder {
            source: UNKNOWN_PARAM.to_string(),
            hint: ParamHint { quote: false, like: LikePosition::None, in_list: false },
        }
    }
    pub fn is_unknown(&self) -> bool {
        matches!(self, SqlValue::Placeholder { source, .. } if source == UNKNOWN_PARAM)
    }
}

/// 未解析参数来源的占位名（片段内 `?` 无从确定来源）。
pub const UNKNOWN_PARAM: &str = "<?>";

/// 回填提示：参数默认应如何拼接进 SQL。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ParamHint {
    /// 回填值默认用单引号包裹
    pub quote: bool,
    /// LIKE 回填时自动加百分号
    pub like: LikePosition,
    /// IN 列表占位：回填按逗号分割多值展开
    pub in_list: bool,
}

impl SqlValue {
    /// 占位值得默认回填提示（无来源上下文的兜底）。
    pub fn default_hint(&self) -> Option<ParamHint> {
        match self {
            SqlValue::Placeholder { hint, .. } => Some(*hint),
            SqlValue::Literal { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LikePosition {
    #[default]
    None,
    /// LIKE '%v'（likeLeft：左侧 %）
    #[serde(rename = "left")]
    Left,
    /// LIKE 'v%'（likeRight）
    #[serde(rename = "right")]
    Right,
    /// LIKE '%v%'（like）
    #[serde(rename = "both")]
    Both,
}

/// SQL 片段（原文 + 与其中 `?` 一一对应的来源）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SqlFragment {
    pub text: String,
    pub params: Vec<String>,
}

/// 列引用：可带表别名、聚合函数与别名。
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ColumnRef {
    pub table_alias: Option<String>,
    pub column_name: String,
    pub function: Option<String>,
    pub alias: Option<String>,
}

impl ColumnRef {
    /// `MAX(t.col) AS m` 形式。
    pub fn qualified(&self) -> String {
        let base = match &self.table_alias {
            Some(a) if !a.is_empty() => format!("{}.{}", a, self.column_name),
            _ => self.column_name.clone(),
        };
        let body = match &self.function {
            Some(f) => format!("{}({})", f, base),
            None => base,
        };
        match &self.alias {
            Some(a) if !a.is_empty() => format!("{} AS {}", body, a),
            _ => body,
        }
    }
}

/// 逻辑连接词。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Connector {
    #[default]
    And,
    Or,
}

impl Connector {
    pub fn sql(&self) -> &'static str {
        match self {
            Connector::And => "AND",
            Connector::Or => "OR",
        }
    }
}

/// 动态条件开关（布尔重载 `eq(boolean, col, val)` 剥离出的元数据）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConditionToggle {
    /// 条件 id（c1、c2…，渲染时按它开关）
    pub id: String,
    /// 布尔来源文本（变量名或字面量）
    pub source: String,
    /// false 字面量 → 默认关；其余默认开
    pub default_enabled: bool,
}

/// 条件树。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Condition {
    /// `col op value`
    Simple {
        #[serde(flatten)]
        column: ColumnRef,
        op: String,
        value: SqlValue,
        toggle: Option<ConditionToggle>,
    },
    /// `col LIKE '…?…'` / `NOT LIKE …`
    Like {
        #[serde(flatten)]
        column: ColumnRef,
        negated: bool,
        position: LikePosition,
        value: SqlValue,
        toggle: Option<ConditionToggle>,
    },
    /// `col IN (?, ?, ?)` / `col BETWEEN ? AND ?`
    InList {
        #[serde(flatten)]
        column: ColumnRef,
        negated: bool,
        values: Vec<SqlValue>,
        toggle: Option<ConditionToggle>,
    },
    Between {
        #[serde(flatten)]
        column: ColumnRef,
        negated: bool,
        from: SqlValue,
        to: SqlValue,
        toggle: Option<ConditionToggle>,
    },
    /// `col IN (sql)` / `col op (sql)` / `EXISTS (sql)`
    Subquery {
        #[serde(flatten)]
        column: Option<ColumnRef>,
        op: String,
        fragment: SqlFragment,
        negated: bool,
        toggle: Option<ConditionToggle>,
    },
    /// `col IS NULL` / `IS NOT NULL`
    Unary {
        #[serde(flatten)]
        column: ColumnRef,
        op: String,
        toggle: Option<ConditionToggle>,
    },
    /// 原样片段（apply/自定义 SQL 文本）
    Raw {
        text: String,
        params: Vec<SqlValue>,
        toggle: Option<ConditionToggle>,
    },
    /// 括号组：(child AND/OR child…)
    Group {
        connector: Connector,
        children: Vec<Condition>,
        /// 组级布尔开关（and(boolean, w -> …)）
        toggle: Option<ConditionToggle>,
    },
    /// NOT (child)
    Not {
        child: Box<Condition>,
        toggle: Option<ConditionToggle>,
    },
}

impl Condition {
    pub fn toggle(&self) -> &Option<ConditionToggle> {
        match self {
            Condition::Simple { toggle, .. }
            | Condition::Like { toggle, .. }
            | Condition::InList { toggle, .. }
            | Condition::Between { toggle, .. }
            | Condition::Subquery { toggle, .. }
            | Condition::Unary { toggle, .. }
            | Condition::Raw { toggle, .. }
            | Condition::Group { toggle, .. }
            | Condition::Not { toggle, .. } => toggle,
        }
    }

    /// 面板展示用的条件文本（占位 `?` 渲染）。
    pub fn text_preview(&self) -> String {
        super::sqlgen::render_condition_text(self)
    }
}

/// JOIN 类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinType {
    Inner,
    Left,
    Right,
}

impl JoinType {
    pub fn sql(&self) -> &'static str {
        match self {
            JoinType::Inner => "INNER JOIN",
            JoinType::Left => "LEFT JOIN",
            JoinType::Right => "RIGHT JOIN",
        }
    }
}

/// JOIN 子句。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinClause {
    pub join_type: JoinType,
    pub table: String,
    pub alias: Option<String>,
    /// ON 条件（AND 连接的条件列表）
    pub on: Vec<Condition>,
}

/// ORDER BY 项。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderByItem {
    pub column: ColumnRef,
    pub asc: bool,
    /// if/布尔守卫开关（无则恒渲染）
    #[serde(default)]
    pub toggle: Option<ConditionToggle>,
}

/// GROUP BY 项。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupByItem {
    pub column: ColumnRef,
    /// if/布尔守卫开关（无则恒渲染；关闭 = 不渲染 GROUP BY 子句，SQL 仍合法）
    #[serde(default)]
    pub toggle: Option<ConditionToggle>,
}

/// 原生尾缀（last(...) 非 LIMIT 形态）：可带 if/布尔守卫开关。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RawTailClause {
    pub fragment: SqlFragment,
    #[serde(default)]
    pub toggle: Option<ConditionToggle>,
}

impl RawTailClause {
    /// 无守卫形态。
    pub fn plain(fragment: SqlFragment) -> Self {
        Self { fragment, toggle: None }
    }
}

/// LIMIT：offset 可空。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitClause {
    pub offset: Option<SqlValue>,
    pub count: SqlValue,
}

/// SET 子句（UPDATE）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetClause {
    pub column: ColumnRef,
    pub value: SqlValue,
}

/// 表信息（静态推断）。
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TableInfo {
    /// 实体类简单名（如 User）
    pub entity_class_name: String,
    /// 推断的表名
    pub table_name: String,
    /// 全部列（实体不可读时为空 → SELECT 渲染用 * 或仅显式列）
    pub columns: Vec<String>,
    /// 列名 → Java 字段类型简单名（索引建议的隐式转换证据；实体不可读时为空）
    #[serde(default)]
    pub column_types: HashMap<String, String>,
    /// 主键列（@TableId/_id 回退推断；含基类声明不可见/未注解场景的启发）。
    /// 索引建议用：主键等值已走聚簇索引，普通/唯一索引建议应跳过。
    #[serde(default)]
    pub primary_key: Option<String>,
}

impl TableInfo {
    pub fn all_column_names(&self) -> &[String] {
        &self.columns
    }
}

/// 语句模型（SELECT / UPDATE / DELETE）。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "stmt")]
pub enum SqlStatement {
    Select(SelectStatement),
    Update(UpdateStatement),
    Delete(DeleteStatement),
}

impl SqlStatement {
    /// 三类语句统一的表信息。
    pub fn table(&self) -> &TableInfo {
        match self {
            SqlStatement::Select(s) => &s.table,
            SqlStatement::Update(s) => &s.table,
            SqlStatement::Delete(s) => &s.table,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectStatement {
    pub table: TableInfo,
    pub table_alias: Option<String>,
    pub select_columns: Vec<ColumnRef>,
    pub distinct: bool,
    pub conditions: Vec<Condition>,
    pub joins: Vec<JoinClause>,
    pub group_by: Vec<GroupByItem>,
    pub having: Option<Condition>,
    pub order_by: Vec<OrderByItem>,
    pub limit: Option<LimitClause>,
    /// SQL 最前片段（first(...)）
    pub raw_first: Option<SqlFragment>,
    /// 原生尾缀（last(...) 非 limit 形态）
    pub raw_tail: Option<RawTailClause>,
    /// 尾注释（comment(...)）
    pub comment: Option<String>,
    /// 未识别方法留痕（`statusEq(1)` 形式，带实参摘要，不静默丢）
    pub unknown_methods: Vec<String>,
}

impl Default for SelectStatement {
    fn default() -> Self {
        Self {
            table: TableInfo::default(),
            table_alias: None,
            select_columns: vec![],
            distinct: false,
            conditions: vec![],
            joins: vec![],
            group_by: vec![],
            having: None,
            order_by: vec![],
            limit: None,
            raw_first: None,
            raw_tail: None,
            comment: None,
            unknown_methods: vec![],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatement {
    pub table: TableInfo,
    pub table_alias: Option<String>,
    pub sets: Vec<SetClause>,
    /// 原样 SET 片段（setSql）
    pub raw_set: Option<SqlFragment>,
    pub conditions: Vec<Condition>,
    pub joins: Vec<JoinClause>,
    pub limit: Option<LimitClause>,
    pub raw_tail: Option<RawTailClause>,
    pub unknown_methods: Vec<String>,
}

impl Default for UpdateStatement {
    fn default() -> Self {
        Self {
            table: TableInfo::default(),
            table_alias: None,
            sets: vec![],
            raw_set: None,
            conditions: vec![],
            joins: vec![],
            limit: None,
            raw_tail: None,
            unknown_methods: vec![],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteStatement {
    pub table: TableInfo,
    pub conditions: Vec<Condition>,
    pub limit: Option<LimitClause>,
    /// 原生尾缀（last(...) 非 limit 形态）
    pub raw_tail: Option<RawTailClause>,
    pub unknown_methods: Vec<String>,
}

impl Default for DeleteStatement {
    fn default() -> Self {
        Self { table: TableInfo::default(), conditions: vec![], limit: None, raw_tail: None, unknown_methods: vec![] }
    }
}
