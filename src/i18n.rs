//! 插件 UI 双语（zh / en）。
//!
//! 语言判定链（依次回落）：
//!  1. 设置项 `locale` 显式指定（zh / en）
//!  2. IDE 界面语言（BCP 47）：`zh*` → 中文，其他非空 → 英文（OpenIDEA 现为英文界面，
//!     故英文 IDE 上会继续检查下一级）
//!  3. webview 启动时上报的浏览器/系统语言（`lang-report` 协议）：英文 IDE + 中文
//!     系统的中文用户在 2 失效时由此得到中文面板
//!  4. 兜底中文
//!
//! 词典为表驱动：`ZH`/`EN` 两侧 key 集合由单元测试强制对齐。

use std::cell::Cell;

use openidea_plugin::host;

/// UI 语言。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Zh,
    En,
}

impl Default for Lang {
    fn default() -> Self {
        Lang::Zh
    }
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }

    /// 显式设置优先；`auto`/无效值回落到 IDE 界面语言（BCP 47：`zh*` → 中文，其他 → 英文）。
pub fn resolve(explicit: Option<&str>, ide_locale: Option<&str>) -> Lang {
        Self::resolve_chain(explicit, ide_locale, None)
    }

    /// 完整判定链：显式设置 > IDE 界面语言 zh* > 浏览器语言 zh* >
    /// IDE 界面语言非空（英文等其他）> 浏览器语言非空 > 默认中文。
    /// 中文信号跨层优先：英文 IDE + 中文系统 → 中文面板（lang-report 场景）。
    pub fn resolve_chain(explicit: Option<&str>, ide_locale: Option<&str>, browser_lang: Option<&str>) -> Lang {
        match explicit.unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "zh" => Lang::Zh,
            "en" => Lang::En,
            _ => {
                let ide = ide_locale.unwrap_or("").trim().to_ascii_lowercase();
                let browser = browser_lang.unwrap_or("").trim().to_ascii_lowercase();
                if ide.starts_with("zh") || browser.starts_with("zh") {
                    Lang::Zh
                } else if !ide.is_empty() {
                    Lang::En
                } else if !browser.is_empty() {
                    Lang::En
                } else {
                    Lang::Zh
                }
            }
        }
    }
}

// -----------------------------------------------------------------------
// webview 上报的浏览器/系统语言（auto 兜底信号）
// thread_local：生产 wasm 单线程语义不变；并行测试线程间互不污染。
// -----------------------------------------------------------------------

thread_local! {
    /// 0 = 未上报，1 = zh*，2 = 其他非空。
    static BROWSER_LANG: Cell<u8> = const { Cell::new(0) };
}

/// webview 挂载时上报浏览器语言（`lang-report` 协议）；幂等。
pub fn set_browser_lang(code: &str) {
    let c = code.trim().to_ascii_lowercase();
    let v = if c.starts_with("zh") {
        1
    } else if !c.is_empty() {
        2
    } else {
        0
    };
    BROWSER_LANG.with(|cell| cell.set(v));
}

fn browser_lang_signal() -> Option<&'static str> {
    BROWSER_LANG.with(|cell| match cell.get() {
        1 => Some("zh"),
        2 => Some("en"),
        _ => None,
    })
}

// -----------------------------------------------------------------------
// 词典（key → 模板；{0}/{1} 为参数占位）
// -----------------------------------------------------------------------

const ZH: &[(&str, &str)] = &[
    // lib.rs：命令与错误
    ("err_open_java", "请先打开一个 Java 文件"),
    ("err_open_xml", "请先打开一个 Mapper XML 文件"),
    ("err_editor_empty", "编辑器内容为空"),
    ("err_not_xml", "当前文件不是 XML：{0}"),
    ("warn_no_wrapper", "未识别到 Wrapper 链（支持 new/变量链、eq/in/like/between/and/or 等方法族）"),
    ("ok_parsed_chains", "解析到 {0} 条 Wrapper 链，已在面板展示"),
    ("warn_no_xml_stmt", "该 XML 中未找到 select/insert/update/delete 语句"),
    ("prompt_paste_log", "粘贴 SQL 日志（Preparing / Parameters）"),
    ("warn_no_log_pair", "未识别到 Preparing/Parameters 日志对"),
    ("prompt_paste_sql", "粘贴 SQL（SELECT / UPDATE / DELETE）"),
    ("view_message", "MyBatis TransQL 面板由插件页面渲染"),
    ("err_open_any", "请先打开一个文件（Java 或 Mapper XML）"),
    ("warn_no_anno", "未识别到 @Select/@Update/@Delete 注解 SQL"),
    ("ok_parsed_anno", "解析到 {0} 条注解 SQL，已在面板展示"),
    ("ok_checks", "检查完成：{0} 项高风险 · {1} 项低风险"),
    // panel.rs：面板协议与提示
    ("err_not_json", "消息不是 JSON：{0}"),
    ("empty_hint_wrapper", "尚未解析到 Wrapper 链：在 Java 文件中对 Wrapper 调用运行「预览 Wrapper 最终 SQL」"),
    ("warn_open_settings", "当前 IDE 不支持一键打开设置，请手动前往：设置 › 插件 › MyBatis TransQL"),
    ("warn_xml_parse", "XML 解析失败：{0}"),
    // chain.rs：判定依据（meta）与未识别留痕
    ("meta_consumed_list", "消费方方法 {0} → SELECT"),
    ("meta_consumed_one", "消费方方法 {0} → SELECT"),
    ("meta_consumed_count", "消费方方法 selectCount → SELECT COUNT(*)"),
    ("meta_consumed_objs", "消费方方法 {0} → SELECT"),
    ("meta_consumed_page", "消费方方法 {0} → SELECT"),
    ("meta_consumed_exists", "消费方方法 exists(wrapper) → 存在性 SELECT"),
    ("meta_consumed_update", "消费方方法 update(…, wrapper) → UPDATE"),
    ("meta_consumed_delete", "消费方方法 delete/remove(wrapper) → DELETE"),
    ("meta_root_factory", "链根 Wrappers.{0}() → SELECT"),
    ("meta_root_lambda_update", "链根 Wrappers.lambdaUpdate() → UPDATE"),
    ("meta_set_update", "链含 set/setSql → UPDATE"),
    ("meta_default_select", "无消费方/根信息 → 按查询链默认 SELECT"),
    ("meta_entity_resolved", "实体 {0} 已解析列"),
    ("meta_entity_unreadable", "实体 {0} 不可读，按类名推断表名"),
    ("meta_merge_default", "同一 Wrapper 变量 {0} 条语句合并（默认 SELECT）"),
    ("meta_merge", "{0} 条语句合并为单链"),
    ("meta_guard_untoggled", "{0}（if 守卫，无开关槽位，未并入渲染）"),
    ("meta_guards_to_toggles", "if/else 守卫 {0} 处已转为动态开关"),
    // sqltojava.rs：SQL → Java 生成说明
    ("note_no_from", "未找到 FROM 子句，按无表语句处理"),
    ("note_join_raw", "联表/多表 FROM 暂不映射为 MPJ 代码，FROM 原样透传（建议 apply 或 MPJ 手写）"),
    ("note_distinct", "DISTINCT 通过 select(\"DISTINCT\") 前缀近似，请运行前核对"),
    ("note_having", "HAVING 以原样片段透传（apply/having 语义）"),
    ("note_setsql_expr", "`{0}` 中的表达式值以 setSql 透传"),
    ("note_insert", "INSERT 语句不在 SQL → Java 的映射范围（MyBatis-Plus 走实体 insert）"),
    ("note_unknown_stmt", "无法识别语句类型（需 SELECT / UPDATE / DELETE 开头）"),
    ("note_op_apply", "操作符 {0} 以 apply 透传"),
    ("note_expr_value", "`{0}` 的值为子查询/表达式，请人工核对"),
    ("note_raw_cond", "`{0}` 结构暂不支持自动映射，以 apply 透传"),
    // xml/mod.rs：动态 SQL 渲染警告
    ("warn_foreach_items", "foreach collection 静态不可知，按 {0} 项展开（item={1}），项数可调"),
    ("warn_bind_dynamic", "bind {0} 的 value 含运行期引用，未静态求值"),
    ("warn_no_include", "未找到 include 片段：{0}"),
    ("warn_dollar_inject", "`${{0}}` 为直接替换，请确认来源可信（SQL 注入风险）"),
    // sqlgen.rs：SQL 内注释
    ("sqlc_update_limit", "/* 联表/带别名 UPDATE 不支持 LIMIT，未渲染 */"),
    // check.rs：静态检查器
    ("chk_dollar", "`${{0}}` 为文本直接替换，存在 SQL 注入风险（应改用 #{} 预编译占位）"),
    ("chk_dollar_fix", "建议改为 #{} 预编译占位；ORDER BY 动态列建议白名单校验"),
    ("chk_eqnull", "`{0}({1}, null)` 生成 `{1} = NULL`（恒为假），条件永远不命中"),
    ("chk_eqnull_fix", "建议改用 isNull(\"列\")；若确实想判空值请确认语义"),
    ("chk_bare", "{0} {1} 无 WHERE 条件：全表写入风险"),
    ("chk_bare_fix", "补齐 WHERE 条件，或确认全表写入是刻意行为（如批量刷库）"),
    ("chk_numempty", "test 属性 `{0}` 为数值类型（{1}），`!= ''` 比较在 OGNL 中会把 0 误判为空，`{0} = 0` 将被吞掉"),
    ("chk_numempty_fix", "建议去掉 `and {0} != ''`，仅保留 null 判断"),
    ("chk_tab", "检查"),
    ("chk_tab_desc", "对当前文件运行规则检查：${} 注入 / eq(null) / 裸 UPDATE·DELETE / 数字型 != ''"),
    ("chk_run", "运行检查"),
    ("chk_clean", "未发现问题"),
    ("chk_counts", "{0} 项高风险 · {1} 项低风险"),
    ("chk_fix_hint", "修复建议："),
    ("chk_none_xml", "请先打开 Mapper XML 或 Java 文件再运行检查"),
    ("chk_injected", "{0} 处注入点"),
    // index_advisor.rs：索引建议
    ("idx_title", "索引建议"),
    ("idx_pk_hit", "主键等值：{0}"),
    ("idx_pk_hit_detail", "@TableId 主键列的等值/IN 查询直接走聚簇索引（最优访问路径），无需任何二级索引；普通/唯一索引建议已抑制。主键信息来自实体 @TableId 注解（含 id 字段回退推断）。"),
    ("idx_dialect", "方言：{0}"),
    ("idx_dialect_tt", "在设置 › 插件 › MyBatis TransQL › 索引建议方言中修改"),
    ("idx_empty", "当前语句暂无索引建议（无 WHERE 条件或无法可靠解析）"),
    ("idx_composite", "组合索引：({0})"),
    ("idx_single", "单列索引：({0})"),
    ("idx_single_detail", "等值/IN 条件命中此列即可走索引范围扫描（此前若为全表扫描，收益直接）。回表后逐行过滤其余条件，SELECT 列较多时无法覆盖，属正常。"),
    ("idx_composite_detail", "等值/IN 列在前、范围列在后（最左前缀原则），首次遇到的等值列顺序即建列顺序。"),
    ("idx_composite_detail_range", "等值/IN 列在前、首个范围列殿后：范围列右侧的列无法继续用索引过滤，务必把它放在最后。"),
    ("idx_composite_detail_order", "全部为等值/IN 条件时 ORDER BY 列可直接追加：索引在等值过滤后仍有序，可免 filesort。"),
    ("idx_col_cap_note", "等值条件共 {1} 列，已截断为生产上限 {0} 列的组合索引：后续列选择性增益递减、写放大与索引长度代价急剧上升；前几列已把范围锁定得很窄。若确为全列匹配（数据同步/对账场景），应考虑业务唯一键而非普通组合索引。"),
    ("idx_exceeds_max", "该方言单索引列数上限为 {0} 列，原查询已超出，DDL 已截断至安全范围。"),
    ("idx_note_mysql", "注意：utf8mb4 下 varchar 列组合总长超过 3072 字节需改用前缀索引；InnoDB 二级索引会回表，建议先 EXPLAIN 验证。"),
    ("idx_note_tidb", "注意：TiDB 索引总长限 3072 字节；“等值全匹配 + 唯一索引”会命中前置规则选 PointGet/BatchPointGet（最优）；建议 ANALYZE TABLE 后用 EXPLAIN 验证。"),
    ("idx_note_ob", "注意：OceanBase（MySQL 模式）兼容该语法；分布式架构下建议结合分区键设计，避免跨分区扫描。"),
    ("idx_note_pg", "注意：PostgreSQL 可考虑部分索引（WHERE 常用过滤）或 INCLUDE 覆盖列降低回表；建议 EXPLAIN ANALYZE 验证选择性。"),
    ("idx_note_oracle", "注意：Oracle/达梦不支持 IF NOT EXISTS；组合索引最多 32 列；建议分析执行计划后确认收益。"),
    ("idx_like_wild", "左/双侧通配 LIKE：{0}"),
    ("idx_like_wild_detail", "B-tree 索引无法匹配 '%xx' / '%xx%' 形态。{0}"),
    ("idx_fts_mysql", "MySQL 可改前缀 LIKE 'xx%' 走索引，或用 FULLTEXT（中文需 ngram parser）:"),
    ("idx_fts_tidb", "TiDB 暂不支持 FULLTEXT，建议改前缀匹配、或把检索转到 Elasticsearch/外部检索服务。"),
    ("idx_fts_ob", "OceanBase 可用 MATCH ... AGAINST；面向业务检索建议外部搜索引擎方案。"),
    ("idx_fts_pg", "PostgreSQL 可用 pg_trgm GIN 索引支持任意位置通配，或 tsvector 全文检索。"),
    ("idx_fts_oracle", "Oracle/达梦可用 Oracle Text（CONTAINS）全文索引，或改前缀匹配。"),
    ("idx_neq", "否定条件：{0}"),
    ("idx_neq_only", "仅有否定条件：{0}"),
    ("idx_neq_detail", "!= / NOT IN 通常无法用 B-tree 做范围扫描（扫描范围≈全表）；与其他条件组合时可依赖其余条件的索引，或改写为 NOT EXISTS / 反连接。"),
    ("idx_func", "函数包裹列：{0}"),
    ("idx_func_detail", "对列使用函数会使普通索引失效（需逐行计算）。{0}"),
    ("idx_func_mysql", "MySQL 8.0+ 支持函数索引（表达式索引）；5.7 及以下只能改写为裸列等值/范围。"),
    ("idx_func_tidb", "TiDB v5.1+ 支持表达式索引；或改写为裸列条件。"),
    ("idx_func_pg", "PostgreSQL 支持表达式索引：CREATE INDEX ... ON t (FUNC(col));"),
    ("idx_func_oracle", "Oracle/达梦支持函数索引（需确定性函数）：CREATE INDEX idx ON t (FUNC(col));"),
    ("idx_or", "OR 条件涉列：{0}"),
    ("idx_or_mysql", "MySQL 可能走 index_merge(union)，但生产上更稳的做法是：每个分支列各自建索引，或改写为 UNION ALL（注意去重语义）。"),
    ("idx_or_tidb", "TiDB 通过 IndexMerge 支持 OR（v4.0+ 默认开启）；每个分支列需各有一个可用索引；也可改写 UNION ALL 或加 use_index_merge hint。"),
    ("idx_or_pg", "PostgreSQL 优化器可用 BitmapOr 合并多个索引；确认每个分支列都有索引，或改写 UNION ALL。"),
    ("idx_or_oracle", "Oracle 倾向 BITMAP CONVERSION 或 CONCATENATION：每个分支列各建索引，或改写 UNION ALL。"),
    ("idx_implicit_cast", "隐式类型转换：{0}（{1}）与数字比较"),
    ("idx_implicit_cast_detail", "字符串列与裸数字比较时，MySQL/TiDB 会把列值转成数字再比较（索引失效，全表扫描）；应把参数按列类型传字符串，PG 下则会直接报类型错误。"),
    ("idx_cover", "覆盖索引候选：({0})"),
    ("idx_cover_detail", "SELECT * 需要回表；若查询列固定且较少，可以把 SELECT 列追加进组合索引尾部形成覆盖索引，避免回表。"),
    ("select_star", "SELECT * 回表"),
    ("idx_deep_page", "深分页：OFFSET {0}"),
    ("idx_deep_page_detail", "大偏移 LIMIT 会扫描并丢弃前 N 行，代价随偏移线性增长：建议改游标方式（WHERE id > #{lastId} LIMIT n）或延迟关联（先查主键再回表）。"),
    ("idx_range_order", "范围列与 ORDER BY 并存：{0}"),
    ("idx_range_order_detail", "组合索引中范围列右侧的 ORDER BY 无法复用索引顺序，会出现 filesort/额外排序；可考虑把 ORDER BY 列提前或接受排序代价。"),
    ("idx_unique_check", "唯一索引核实：{0}"),
    ("idx_unique_check_detail", "单列等值且为 _id 语义：若业务上唯一应是唯一索引（减少等值查找代价并约束数据质量）；若不唯一请改普通索引。"),
];

const EN: &[(&str, &str)] = &[
    // lib.rs
    ("err_open_java", "Open a Java file first"),
    ("err_open_xml", "Open a Mapper XML file first"),
    ("err_editor_empty", "Editor content is empty"),
    ("err_not_xml", "Current file is not XML: {0}"),
    ("warn_no_wrapper", "No Wrapper chain detected (supports new/var chains and eq/in/like/between/and/or method families)"),
    ("ok_parsed_chains", "Parsed {0} Wrapper chain(s), shown in the panel"),
    ("warn_no_xml_stmt", "No select/insert/update/delete statement found in this XML"),
    ("prompt_paste_log", "Paste SQL log (Preparing / Parameters)"),
    ("warn_no_log_pair", "No Preparing/Parameters log pair detected"),
    ("prompt_paste_sql", "Paste SQL (SELECT / UPDATE / DELETE)"),
    ("view_message", "The MyBatis TransQL panel is rendered by the plugin web view"),
    ("err_open_any", "Open a file first (Java or Mapper XML)"),
    ("warn_no_anno", "No @Select/@Update/@Delete annotation SQL detected"),
    ("ok_parsed_anno", "Parsed {0} annotation SQL statement(s), shown in the panel"),
    ("ok_checks", "Checks finished: {0} high risk · {1} low risk"),
    // panel.rs
    ("err_not_json", "Message is not valid JSON: {0}"),
    ("empty_hint_wrapper", "No Wrapper chain parsed yet: run \"Preview Wrapper SQL\" on a Wrapper call in a Java file"),
    ("warn_open_settings", "This IDE cannot open settings directly; go to Settings › Plugins › MyBatis TransQL manually"),
    ("warn_xml_parse", "XML parse failed: {0}"),
    // chain.rs
    ("meta_consumed_list", "consumer {0} → SELECT"),
    ("meta_consumed_one", "consumer {0} → SELECT"),
    ("meta_consumed_count", "consumer selectCount → SELECT COUNT(*)"),
    ("meta_consumed_objs", "consumer {0} → SELECT"),
    ("meta_consumed_page", "consumer {0} → SELECT"),
    ("meta_consumed_exists", "consumer exists(wrapper) → existence SELECT"),
    ("meta_consumed_update", "consumer update(…, wrapper) → UPDATE"),
    ("meta_consumed_delete", "consumer delete/remove(wrapper) → DELETE"),
    ("meta_root_factory", "chain root Wrappers.{0}() → SELECT"),
    ("meta_root_lambda_update", "chain root Wrappers.lambdaUpdate() → UPDATE"),
    ("meta_set_update", "chain has set/setSql → UPDATE"),
    ("meta_default_select", "no consumer/root info → defaults to SELECT as a query chain"),
    ("meta_entity_resolved", "entity {0}: columns resolved"),
    ("meta_entity_unreadable", "entity {0} unreadable, table inferred from the class name"),
    ("meta_merge_default", "merged {0} statements of the same Wrapper variable (defaults to SELECT)"),
    ("meta_merge", "merged {0} statements into one chain"),
    ("meta_guard_untoggled", "{0} (if-guard, no toggle slot, not rendered)"),
    ("meta_guards_to_toggles", "{0} if/else guard(s) converted to dynamic toggles"),
    // sqltojava.rs
    ("note_no_from", "No FROM clause found; treated as a table-less statement"),
    ("note_join_raw", "JOIN / multi-table FROM is not mapped to MP code yet; FROM passed through as-is (use apply or hand-written MPJ)"),
    ("note_distinct", "DISTINCT approximated via the select(\"DISTINCT\") prefix; verify before running"),
    ("note_having", "HAVING passed through as-is (apply/having semantics)"),
    ("note_setsql_expr", "expression value in `{0}` passed via setSql"),
    ("note_insert", "INSERT is out of scope for SQL → Java (MyBatis-Plus inserts via the entity)"),
    ("note_unknown_stmt", "Unrecognized statement type (must start with SELECT / UPDATE / DELETE)"),
    ("note_op_apply", "operator {0} passed via apply"),
    ("note_expr_value", "value of `{0}` is a subquery/expression; verify manually"),
    ("note_raw_cond", "`{0}` is not auto-mapped yet; passed via apply"),
    // xml/mod.rs
    ("warn_foreach_items", "foreach collection is not statically known; expanded to {0} items (item={1}), item count adjustable"),
    ("warn_bind_dynamic", "bind {0} value contains runtime references; not statically evaluated"),
    ("warn_no_include", "include fragment not found: {0}"),
    ("warn_dollar_inject", "`${{0}}` is direct substitution; make sure the source is trusted (SQL injection risk)"),
    // sqlgen.rs
    ("sqlc_update_limit", "/* LIMIT not rendered: JOIN / aliased UPDATE */"),
    // check.rs
    ("chk_dollar", "`${{0}}` is direct text substitution (SQL injection risk); prefer #{} placeholders"),
    ("chk_dollar_fix", "Prefer #{} placeholders; for dynamic ORDER BY columns validate against a whitelist"),
    ("chk_eqnull", "`{0}({1}, null)` renders `{1} = NULL` (always false); the condition never matches"),
    ("chk_eqnull_fix", "Use isNull(\"column\") instead; confirm the intent if you really mean a null comparison"),
    ("chk_bare", "{0} {1} has no WHERE clause: full-table write risk"),
    ("chk_bare_fix", "Add a WHERE clause, or confirm the full-table write is intended (e.g. a maintenance batch)"),
    ("chk_numempty", "test property `{0}` is numeric ({1}); `!= ''` in OGNL treats 0 as empty, so `{0} = 0` is silently dropped"),
    ("chk_numempty_fix", "Drop `and {0} != ''` and keep only the null check"),
    ("chk_tab", "Checks"),
    ("chk_tab_desc", "Run rule checks on the current file: ${} injection / eq(null) / bare UPDATE·DELETE / numeric != ''"),
    ("chk_run", "Run checks"),
    ("chk_clean", "No issues found"),
    ("chk_counts", "{0} high risk · {1} low risk"),
    ("chk_fix_hint", "Fix: "),
    ("chk_none_xml", "Open a Mapper XML or Java file first"),
    ("chk_injected", "{0} injection point(s)"),
    // index_advisor.rs
    ("idx_title", "Index advice"),
    ("idx_pk_hit", "Primary-key equality: {0}"),
    ("idx_pk_hit_detail", "Equality/IN on the @TableId primary key already drives the clustered index (the optimal access path) — no secondary index needed, and the normal/unique index suggestions are suppressed. The key column comes from the entity's @TableId annotation (with an \"id\" field fallback)."),
    ("idx_dialect", "Dialect: {0}"),
    ("idx_dialect_tt", "Change it in Settings › Plugins › MyBatis TransQL › Index advice dialect"),
    ("idx_empty", "No index advice for this statement (no WHERE clause, or not reliably parsable)"),
    ("idx_composite", "Composite index: ({0})"),
    ("idx_single", "Single-column index: ({0})"),
    ("idx_single_detail", "An equality/IN condition on this column can drive an index range scan (a direct win if it currently full-scans). Other conditions filter row-by-row after the lookup; with many selected columns covering is not expected."),
    ("idx_composite_detail", "Equality/IN columns first, range column last (leftmost prefix); use the order the equality conditions appear in. Static analysis has no cardinality/row counts: re-order by business cardinality (high-cardinality keys first, low-cardinality dictionary columns later) and verify with EXPLAIN."),
    ("idx_composite_detail_range", "Equality/IN columns first, the first range column last: columns right of a range column cannot filter via the index, so the range column must go last."),
    ("idx_composite_detail_order", "With only equality/IN conditions the ORDER BY columns can be appended: the index stays sorted after equality filtering, avoiding filesort."),
    ("idx_col_cap_note", "{1} equality columns exceed the production cap of {0} for a composite index; the DDL keeps the first {0} only — later columns add vanishing selectivity while write amplification and index length costs explode, and the leading columns already narrow the range tightly. For a genuine all-column match (data sync/reconciliation) consider a business unique key instead."),
    ("idx_exceeds_max", "This dialect caps a single index at {0} columns; the original query exceeds it, and the DDL has been truncated to a safe size."),
    ("idx_note_mysql", "Note: with utf8mb4, varchar columns totalling over 3072 bytes need a prefix index; InnoDB secondary indexes cause lookups — verify with EXPLAIN."),
    ("idx_note_tidb", "Note: TiDB limits index entries to 3072 bytes; \"unique index fully matched by equality\" hits the prefix rule and picks PointGet/BatchPointGet (optimal); run ANALYZE TABLE and verify with EXPLAIN."),
    ("idx_note_ob", "Note: OceanBase (MySQL mode) accepts this syntax; align it with the partitioning key to avoid cross-partition scans."),
    ("idx_note_pg", "Note: PostgreSQL allows partial indexes (for frequent filters) or INCLUDE columns to reduce heap fetches; verify selectivity with EXPLAIN ANALYZE."),
    ("idx_note_oracle", "Note: Oracle/DaMeng has no IF NOT EXISTS; composite indexes allow up to 32 columns; confirm the gain from the execution plan."),
    ("idx_like_wild", "Leading-wildcard LIKE: {0}"),
    ("idx_like_wild_detail", "A B-tree index cannot serve '%xx' / '%xx%' patterns. {0}"),
    ("idx_fts_mysql", "MySQL: switch to a prefix LIKE 'xx%' (index-friendly) or FULLTEXT with the ngram parser for Chinese."),
    ("idx_fts_tidb", "TiDB has no FULLTEXT yet; prefer a prefix match or move search to Elasticsearch/external search."),
    ("idx_fts_ob", "OceanBase: MATCH ... AGAINST, or an external search stack for business search."),
    ("idx_fts_pg", "PostgreSQL: a pg_trgm GIN index serves arbitrary wildcards, or use tsvector full-text search."),
    ("idx_fts_oracle", "Oracle/DaMeng: Oracle Text (CONTAINS) indexes, or a prefix match."),
    ("idx_neq", "Negation condition: {0}"),
    ("idx_neq_only", "Only negation conditions: {0}"),
    ("idx_neq_detail", "!= / NOT IN cannot drive a B-tree range scan (scan ≈ full table); combined with other conditions, rely on their indexes, or rewrite to NOT EXISTS / anti-join."),
    ("idx_func", "Function-wrapped column: {0}"),
    ("idx_func_detail", "Applying a function to a column defeats a plain index (computed per row). {0}"),
    ("idx_func_mysql", "MySQL 8.0+ supports functional (expression) indexes; on 5.7 and below, rewrite against the bare column."),
    ("idx_func_tidb", "TiDB v5.1+ supports expression indexes; or rewrite against the bare column."),
    ("idx_func_pg", "PostgreSQL: CREATE INDEX ... ON t (FUNC(col));"),
    ("idx_func_oracle", "Oracle/DaMeng: functional indexes (deterministic functions): CREATE INDEX idx ON t (FUNC(col));"),
    ("idx_or", "OR condition columns: {0}"),
    ("idx_or_mysql", "MySQL may pick index_merge(union); for predictability, index each branch column, or rewrite to UNION ALL (mind dedup semantics)."),
    ("idx_or_tidb", "TiDB serves OR via IndexMerge (on by default since v4.0); each branch column needs its own index; or rewrite to UNION ALL / add the use_index_merge hint."),
    ("idx_or_pg", "PostgreSQL can BitmapOr multiple indexes; make sure every branch column is indexed, or rewrite to UNION ALL."),
    ("idx_or_oracle", "Oracle tends to BITMAP CONVERSION / CONCATENATION: index each branch column, or rewrite to UNION ALL."),
    ("idx_implicit_cast", "Implicit cast: {0} ({1}) compared to a number"),
    ("idx_implicit_cast_detail", "Comparing a string column to a bare number makes MySQL/TiDB cast each row (index defeated, full scan); pass the parameter as a string — PostgreSQL would raise a type error instead."),
    ("idx_cover", "Covering index candidate: ({0})"),
    ("idx_cover_detail", "SELECT * forces row lookups; if the selected columns are fixed and few, append them to the composite index to cover the query."),
    ("select_star", "SELECT * lookups"),
    ("idx_deep_page", "Deep paging: OFFSET {0}"),
    ("idx_deep_page_detail", "A large OFFSET scans and discards N rows with cost growing linearly; prefer keyset pagination (WHERE id > #{lastId} LIMIT n) or late row lookup."),
    ("idx_range_order", "Range column together with ORDER BY: {0}"),
    ("idx_range_order_detail", "ORDER BY columns right of a range column in the index cannot reuse index order (filesort); move the ORDER BY column earlier, or accept the sort."),
    ("idx_unique_check", "Unique index check: {0}"),
    ("idx_unique_check_detail", "A single equality on an _id-like column: if it is business-unique, prefer a unique index (cheaper lookups plus a data-quality guard); otherwise make it a plain index."),
];

/// 按 key 查模板并用 `args` 替换 `{0}`/`{1}`… 占位符。
/// 未知 key 返回 key 本身（便于发现遗漏，绝不 panic）。
pub fn tr(lang: Lang, key: &str, args: &[&str]) -> String {
    let table = match lang {
        Lang::Zh => ZH,
        Lang::En => EN,
    };
    let tmpl = table
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
        .unwrap_or(key);
    let mut out = tmpl.to_string();
    for (i, a) in args.iter().enumerate() {
        out = out.replace(&format!("{{{}}}", i), a);
    }
    out
}

/// 当前生效语言：判定链见模块注释（显式 > IDE 界面语言 > webview 上报的浏览器语言 > 默认中文）。
/// 宿主函数不可用时（纯逻辑测试）按中文。
pub fn current() -> Lang {
    let explicit = host::setting_string("locale");
    let ide = host::locale();
    Lang::resolve_chain(explicit.as_deref(), Some(ide.as_str()), browser_lang_signal())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn dict_keys_aligned() {
        let zh: BTreeSet<&str> = ZH.iter().map(|(k, _)| *k).collect();
        let en: BTreeSet<&str> = EN.iter().map(|(k, _)| *k).collect();
        assert_eq!(zh, en, "ZH/EN 词典 key 集合必须一致");
        assert!(!zh.is_empty());
    }

    #[test]
    fn tr_substitutes_args() {
        assert_eq!(tr(Lang::Zh, "ok_parsed_chains", &["3"]), "解析到 3 条 Wrapper 链，已在面板展示");
        assert_eq!(tr(Lang::En, "ok_parsed_chains", &["3"]), "Parsed 3 Wrapper chain(s), shown in the panel");
        assert_eq!(tr(Lang::En, "err_not_xml", &["a.txt"]), "Current file is not XML: a.txt");
        assert_eq!(tr(Lang::Zh, "warn_no_include", &["x"]), "未找到 include 片段：x");
    }

    #[test]
    fn tr_unknown_key_falls_back() {
        assert_eq!(tr(Lang::En, "no_such_key", &[]), "no_such_key");
    }

    #[test]
    fn resolve_priority() {
        // 显式 > IDE 语言
        assert_eq!(Lang::resolve(Some("en"), Some("zh-CN")), Lang::En);
        assert_eq!(Lang::resolve(Some("zh"), Some("en")), Lang::Zh);
        // auto → IDE 语言（zh* → Zh；其他非空 → En）
        assert_eq!(Lang::resolve(Some("auto"), Some("zh-CN")), Lang::Zh);
        assert_eq!(Lang::resolve(Some("auto"), Some("en-US")), Lang::En);
        assert_eq!(Lang::resolve(Some("auto"), Some("fr")), Lang::En);
        assert_eq!(Lang::resolve(None, Some("en")), Lang::En);
        assert_eq!(Lang::resolve(None, Some("zh")), Lang::Zh);
        // IDE 语言不可知 → 默认中文
        assert_eq!(Lang::resolve(None, None), Lang::Zh);
        assert_eq!(Lang::resolve(Some(""), None), Lang::Zh);
        // 大小写与空白容错
        assert_eq!(Lang::resolve(Some(" EN "), Some("zh-CN")), Lang::En);
    }

    #[test]
    fn resolve_chain_browser_fallback() {
        // 英文 IDE + 中文系统（浏览器 zh）→ 中文面板（lang-report 场景）
        assert_eq!(Lang::resolve_chain(Some("auto"), Some("en"), Some("zh-CN")), Lang::Zh);
        assert_eq!(Lang::resolve_chain(None, Some("en-US"), Some("zh")), Lang::Zh);
        // 中文 IDE 优先于任何浏览器语言
        assert_eq!(Lang::resolve_chain(None, Some("zh-CN"), Some("en-US")), Lang::Zh);
        // 英文 IDE + 英文浏览器 → 英文
        assert_eq!(Lang::resolve_chain(Some("auto"), Some("en"), Some("en-US")), Lang::En);
        // 双双不可知 → 默认中文
        assert_eq!(Lang::resolve_chain(None, None, None), Lang::Zh);
        // 显式设置压过一切
        assert_eq!(Lang::resolve_chain(Some("en"), Some("zh-CN"), Some("zh-CN")), Lang::En);
        assert_eq!(Lang::resolve_chain(Some("zh"), Some("en"), Some("en")), Lang::Zh);
        // IDE 不可知但浏览器上报：zh → Zh；其他非空 → En
        assert_eq!(Lang::resolve_chain(None, None, Some("zh")), Lang::Zh);
        assert_eq!(Lang::resolve_chain(None, None, Some("fr")), Lang::En);
    }

    #[test]
    fn en_messages_contain_no_cjk() {
        for (_, v) in EN {
            assert!(
                !v.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "EN 词条含中文：{v}"
            );
        }
    }
}
