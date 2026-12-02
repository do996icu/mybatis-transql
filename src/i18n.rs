//! 插件 UI 双语（zh / en）。
//!
//! 语言判定链：设置项 `locale`（zh/en 显式指定）优先；
//! `auto`（默认）时回落到 webview 启动时上报的浏览器语言
//! （`lang.reported`，见 panel.rs 的 `set-lang` 协议）。
//! 词典为表驱动：`ZH`/`EN` 两侧 key 集合由单元测试强制对齐。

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
        match explicit.unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "zh" => Lang::Zh,
            "en" => Lang::En,
            _ => match ide_locale.unwrap_or("").trim().to_ascii_lowercase().as_str() {
                r if r.starts_with("zh") => Lang::Zh,
                "" => Lang::Zh,
                _ => Lang::En,
            },
        }
    }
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
    ("meta_consumed_list", "消费方方法 selectList → SELECT"),
    ("meta_consumed_one", "消费方方法 selectOne → SELECT"),
    ("meta_consumed_count", "消费方方法 selectCount → SELECT COUNT(*)"),
    ("meta_consumed_objs", "消费方方法 selectObjs → SELECT"),
    ("meta_consumed_page", "消费方方法 selectPage → SELECT"),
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
    ("meta_consumed_list", "consumer selectList → SELECT"),
    ("meta_consumed_one", "consumer selectOne → SELECT"),
    ("meta_consumed_count", "consumer selectCount → SELECT COUNT(*)"),
    ("meta_consumed_objs", "consumer selectObjs → SELECT"),
    ("meta_consumed_page", "consumer selectPage → SELECT"),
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

/// 当前生效语言：设置 `locale`（zh/en）优先，`auto` 跟随 IDE 界面语言（`host::locale`）。
/// 宿主函数不可用时（纯逻辑测试）按中文。
pub fn current() -> Lang {
    let explicit = host::setting_string("locale");
    let ide = host::locale();
    Lang::resolve(explicit.as_deref(), Some(ide.as_str()))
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
    fn en_messages_contain_no_cjk() {
        for (_, v) in EN {
            assert!(
                !v.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "EN 词条含中文：{v}"
            );
        }
    }
}
