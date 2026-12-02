//! 面板状态与 web 消息协议（webview ⇄ WASM 插件）。
//!
//! 协议（JSON，页面 `openidea.postMessage` → `ViewEvent::Message`；
//! 回复经 `host::post_view_message`）：
//!  - show（插件→页面）：tab + 数据快照
//!  - op:wrapper-render / xml-render / sql-to-java / restore-log-input / copy / switch-tab（页面→插件）

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::i18n::{self, Lang, tr};
use crate::java::chain::{self, EntityIndex, ParseSettings, WrapperPreview};
use crate::model::SqlStatement;
use openidea_plugin::{Error, Invocation, NotificationLevel, Position, Range, host};
use crate::reverse::log::{self, RestoredSql};
use crate::reverse::sqltojava::{self, GeneratedJava};
use crate::sqlgen::{self, RenderOptions};
use crate::xml;

pub const VIEW_ID: &str = "mybatis-transql";

/// 面板总状态（插件实例内，跨命令存活至卸载）。
#[derive(Default)]
pub struct Panel {
    pub tab: String,
    /// 面板文案语言（每条命令/消息入口刷新）
    pub lang: Lang,
    // Wrapper
    pub wrappers: Vec<WrapperPreview>,
    pub selected_wrapper: usize,
    /// 解析来源（编辑器全文与路径）：供「跳转到源码」反查位置
    pub src_path: String,
    pub src_text: String,
    // XML
    pub xml_fragments: HashMap<String, xml::XmlElement>,
    pub xml_stmt_elements: HashMap<String, xml::XmlElement>,
    pub xml_selected_stmt: Option<xml::XmlElement>,
    pub xml_selected_id: String,
    pub xml_stmts: Vec<(String, String)>, // (id, kind) 展示名
    /// XML 解析来源（编辑器全文与路径）：供「跳转到源码」
    pub xml_src_path: String,
    pub xml_src_text: String,
    // 日志
    pub log_items: Vec<RestoredSql>,
    // SQL → Java
    pub java_last: Option<GeneratedJava>,
    pub java_entity: String,
    pub java_sql: String,
}

impl Panel {
    // ------------------------------------------------------------------
    // 数据快照 → show 消息
    // ------------------------------------------------------------------

    pub fn build_show_wrapper(&self) -> String {
        let previews: Vec<Value> = self
            .wrappers
            .iter()
            .enumerate()
            .map(|(i, p)| wrapper_payload(p, i == self.selected_wrapper, &RenderOptions { lang: self.lang, ..RenderOptions::default() }, &self.src_text))
            .collect();
        json!({
            "type": "show",
            "tab": "wrapper",
            "lang": self.lang.code(),
            "data": {
                "previews": previews,
                "selected": self.selected_wrapper,
                "srcPath": self.src_path,
                "emptyHint": if self.wrappers.is_empty() { tr(self.lang, "empty_hint_wrapper", &[]) } else { String::new() },
            }
        })
        .to_string()
    }

    pub fn build_show_xml(&self) -> String {
        let data = match &self.xml_selected_stmt {
            Some(stmt_el) => {
                let ctx = xml::RenderCtx { lang: self.lang, ..Default::default() };
                let r = xml::render_stmt(stmt_el, &xml::Mapper { fragments: self.xml_fragments.clone() }, &ctx);
                let flags: Vec<Value> = r
                    .flags
                    .iter()
                    .map(|f| json!({ "id": f.id, "test": f.test, "refs": f.refs, "enabled": true }))
                    .collect();
                let warns: Vec<String> = r.warns.clone();
                let short = self.xml_selected_id.rsplit('.').next().unwrap_or("").to_string();
                let stmt_pos = stmt_pos_of(&self.xml_src_text, &short);
                json!({
                    "srcPath": self.xml_src_path,
                    "stmts": self.xml_stmts.iter().map(|(id, kind)| json!({"id": id, "kind": kind})).collect::<Vec<_>>(),
                    "selectedId": self.xml_selected_id,
                    "current": {
                        "id": self.xml_selected_id,
                        "pos": pos_json(stmt_pos),
                        "sql": r.sql,
                        "params": r.params,
                        "flags": flags,
                        "warns": warns,
                    }
                })
            }
            None => json!({ "srcPath": "", "stmts": [], "selectedId": "", "current": null }),
        };
        json!({ "type": "show", "tab": "xml", "lang": self.lang.code(), "data": data }).to_string()
    }

    pub fn build_show_log(&self) -> String {
        let items: Vec<Value> = self
            .log_items
            .iter()
            .map(|r| json!({ "sql": r.sql, "unfilled": r.unfilled }))
            .collect();
        json!({ "type": "show", "tab": "log", "lang": self.lang.code(), "data": { "items": items } }).to_string()
    }

    pub fn build_show_java(&self) -> String {
        let data = match &self.java_last {
            Some(g) => json!({ "code": g.code, "notes": g.notes, "entity": self.java_entity }),
            None => json!({ "code": "", "notes": [], "entity": self.java_entity }),
        };
        json!({ "type": "show", "tab": "java", "lang": self.lang.code(), "data": data }).to_string()
    }

    pub fn build_show_current(&self) -> String {
        match self.tab.as_str() {
            "xml" => self.build_show_xml(),
            "log" => self.build_show_log(),
            "java" => self.build_show_java(),
            _ => self.build_show_wrapper(),
        }
    }

    // ------------------------------------------------------------------
    // 页面消息处理
    // ------------------------------------------------------------------

    pub fn handle_message(&mut self, message: &str, ctx: &Invocation) -> Result<Option<String>, Error> {
        let v: Value = serde_json::from_str(message).map_err(|e| Error::Invalid(format!("{}", tr(i18n::current(), "err_not_json", &[e.to_string().as_str()]))))?;
        let op = v.get("op").and_then(Value::as_str).unwrap_or_default();
        // 语言状态随每条消息刷新（设置项变化后下一条消息即生效）
        self.lang = i18n::current();
        match op {
            "switch-tab" => {
                if let Some(t) = v.get("tab").and_then(Value::as_str) {
                    self.tab = t.to_string();
                }
                Ok(Some(self.build_show_current()))
            }
            "wrapper-render" => {
                let selected = v.get("selected").and_then(Value::as_u64).unwrap_or(0) as usize;
                self.selected_wrapper = selected.min(self.wrappers.len().saturating_sub(1));
                let enabled_raw = v.get("enabled").and_then(Value::as_array);
                let enabled: HashSet<String> = enabled_raw
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                let fills: Vec<Option<String>> = v
                    .get("fills")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .map(|x| match x {
                                Value::Null => None,
                                Value::String(s) => Some(s.clone()),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let Some(p) = self.wrappers.get(self.selected_wrapper) else {
                    return Ok(Some(self.build_show_wrapper()));
                };
                let opts = RenderOptions {
                    // enabled 字段在场即全量勾选集（空数组 = 全关，与 xml-render 同语义）；
                    // 缺省才回落各开关默认值。UI 每次重渲染均携带 enabled。
                    enabled_condition_ids: if enabled_raw.is_some() { Some(&enabled) } else { None },
                    param_fill: Some(&fills),
                    compact: false,
                    lang: self.lang,
                };
                let payload = json!({ "type": "updated", "tab": "wrapper", "lang": self.lang.code(), "index": self.selected_wrapper, "item": wrapper_payload(p, true, &opts, &self.src_text) });
                Ok(Some(payload.to_string()))
            }
            "goto" => {
                // 跳转编辑器：优先当前活动编辑器（set_selections + reveal），
                // 焦点不在该文件时用 open_editor 打开源文件并选中范围。
                // 两者均为命令/事件内调用，能力模型标注 no capability，无需额外授权。
                let path = v.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
                let line = v.get("line").and_then(Value::as_u64).unwrap_or(0) as u32;
                let col = v.get("col").and_then(Value::as_u64).unwrap_or(0) as u32;
                let len = v.get("len").and_then(Value::as_u64).unwrap_or(0) as u32;
                let range =
                    Range { start: Position::new(line, col), end: Position::new(line, col + len) };
                let mut done = false;
                if let Some(ed) = ctx.editor() {
                    if path.is_empty() || ed.path() == path {
                        if ed.set_selections(&[range]).is_ok() {
                            let _ = ed.reveal(range);
                            done = true;
                        }
                    }
                }
                if !done && !path.is_empty() {
                    host::open_editor(&path, Some(range))?;
                }
                Ok(None)
            }
            "xml-render" => {
                let stmt_id = v.get("stmtId").and_then(Value::as_str).unwrap_or("").to_string();
                if !stmt_id.is_empty() && stmt_id != self.xml_selected_id {
                    select_xml_stmt(self, &stmt_id);
                }
                let enabled: HashSet<String> = v
                    .get("enabled")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                if let Some(el) = &self.xml_selected_stmt {
                    let ctx = xml::RenderCtx { enabled: Some(&enabled), foreach_items: 2, depth: 0, lang: self.lang };
                    let r = xml::render_stmt(el, &xml::Mapper { fragments: self.xml_fragments.clone() }, &ctx);
                    let flags: Vec<Value> = r
                        .flags
                        .iter()
                        .map(|f| json!({ "id": f.id, "test": f.test, "refs": f.refs, "enabled": enabled.contains(&f.id) }))
                        .collect();
                    let short = self.xml_selected_id.rsplit('.').next().unwrap_or("").to_string();
                    let payload = json!({
                        "type": "updated", "tab": "xml", "lang": self.lang.code(), "stmtId": self.xml_selected_id,
                        "item": { "pos": pos_json(stmt_pos_of(&self.xml_src_text, &short)), "sql": r.sql, "params": r.params, "flags": flags, "warns": r.warns }
                    });
                    return Ok(Some(payload.to_string()));
                }
                Ok(Some(self.build_show_xml()))
            }
            "sql-to-java" => {
                let sql = v.get("sql").and_then(Value::as_str).unwrap_or_default().to_string();
                let entity = v.get("entity").and_then(Value::as_str).unwrap_or("Entity").to_string();
                self.java_entity = entity.clone();
                let g = sqltojava::sql_to_java_lang(&sql, Some(&entity), self.lang);
                self.java_last = Some(g);
                if sql.trim().is_empty() {
                    self.java_last = None;
                }
                Ok(Some(self.build_show_java()))
            }
            "restore-log-input" => {
                let text = v.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
                self.log_items = log::restore_log(&text);
                if self.log_items.is_empty() && !text.trim().is_empty() {
                    host::notify(NotificationLevel::Warning, "MyBatis TransQL", &tr(self.lang, "warn_no_log_pair", &[]));
                }
                Ok(Some(self.build_show_log()))
            }
            "copy" => {
                let text = v.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
                host::copy_to_clipboard(&text)?;
                Ok(None)
            }
            "open-settings" => {
                // API 1.19：打开设置弹窗并定位到本插件的设置节点（None = 插件节点本身）。
                // IDE 0.1.56（API 1.19.0）已实现；旧 IDE 上失败则提示手动路径。
                if host::open_settings(None).is_err() {
                    host::notify(
                        NotificationLevel::Warning,
                        "MyBatis TransQL",
                        &tr(self.lang, "warn_open_settings", &[]),
                    );
                }
                Ok(None)
            }
            "open-location" => {
                let path = v.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
                let line = v.get("line").and_then(Value::as_u64).unwrap_or(0) as u32;
                if !path.is_empty() {
                    host::open_location(&path, line.saturating_sub(1), 0)?;
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }
}

/// 单条 Wrapper 预览的 payload（含当前渲染 SQL / 参数 / 开关 / 源码位置）。
/// 位置（0-based [line, col, len]）：在 src_text 中反查来源文本，找不到为 null。
fn wrapper_payload(p: &WrapperPreview, _selected: bool, opts: &RenderOptions, src_text: &str) -> Value {
    let g = sqlgen::generate(&p.statement, opts);
    let compact = sqlgen::generate(&p.statement, &RenderOptions { compact: true, ..*opts }).sql;
    let toggles = sqlgen::all_toggles(&p.statement);
    let toggle_ids: Vec<String> = toggles.iter().map(|t| t.id.clone()).collect();
    let toggle_pos: Vec<Value> =
        toggles.iter().map(|t| pos_json(locate_in(src_text, &t.source, p.src_region))).collect();
    let param_pos: Vec<Value> = g.params.iter().map(|s| pos_json(locate_in(src_text, s, p.src_region))).collect();
    let root_pos = pos_json(locate_in(src_text, &p.root_text, p.src_region));
    let toggle_val: Vec<Value> = toggles
        .iter()
        .map(|t| {
            json!({
                "id": t.id,
                "source": t.source,
                "enabled": match opts.enabled_condition_ids {
                    Some(set) => set.contains(&t.id),
                    None => t.default_enabled,
                },
            })
        })
        .collect();
    let unknown = match &p.statement {
        SqlStatement::Select(s) => s.unknown_methods.clone(),
        SqlStatement::Update(s) => s.unknown_methods.clone(),
        SqlStatement::Delete(s) => s.unknown_methods.clone(),
    };
    json!({
        "stmtKind": p.stmt_kind,
        "meta": p.meta,
        "rootText": p.root_text,
        "table": match &p.statement {
            SqlStatement::Select(s) => s.table.table_name.clone(),
            SqlStatement::Update(s) => s.table.table_name.clone(),
            SqlStatement::Delete(s) => s.table.table_name.clone(),
        },
        "entityClass": match &p.statement {
            SqlStatement::Select(s) => s.table.entity_class_name.clone(),
            SqlStatement::Update(s) => s.table.entity_class_name.clone(),
            SqlStatement::Delete(s) => s.table.entity_class_name.clone(),
        },
        "columnCount": match &p.statement {
            SqlStatement::Select(s) => s.table.columns.len(),
            SqlStatement::Update(s) => s.table.columns.len(),
            SqlStatement::Delete(s) => s.table.columns.len(),
        },
        "sql": g.sql,
        "compactSql": compact,
        "params": g.params,
        "toggles": toggle_val,
        "toggleIds": toggle_ids,
        "rootPos": root_pos,
        "togglePos": toggle_pos,
        "paramPos": param_pos,
        "unknown": unknown,
    })
}

// -----------------------------------------------------------------------
// 源码定位：来源文本 → (0-based line, 0-based col, 字符数)
// -----------------------------------------------------------------------

/// 位置 JSON：null 或 [line, col, len]。
fn pos_json(p: Option<(u32, u32, u32)>) -> Value {
    match p {
        Some((l, c, n)) => json!([l, c, n]),
        None => Value::Null,
    }
}

/// 在源文本中定位 needle：先精确匹配，失败后退化为 needle 的首 token。
/// 返回 (0-based 行, 0-based 列, 命中文本字符数)。
pub fn locate(text: &str, needle: &str) -> Option<(u32, u32, u32)> {
    locate_in(text, needle, None)
}

/// 限定在字节区间内定位（同文件多条链同名变量时避免串位）。
/// region 缺省 = 全文；区间内精确匹配失败后退化为首 token。
pub fn locate_in(text: &str, needle: &str, region: Option<(usize, usize)>) -> Option<(u32, u32, u32)> {
    let Some((start, end)) = region else {
        if needle.is_empty() {
            return None;
        }
        if let Some(p) = locate_exact(text, needle, needle.chars().count() as u32) {
            return Some(p);
        }
        return first_token(needle).and_then(|t| locate_exact(text, t, t.chars().count() as u32));
    };
    let end = end.min(text.len());
    let start = start.min(end);
    if needle.is_empty() || start >= end {
        return None;
    }
    let region_text = &text[start..end];
    if let Some(p) = locate_region_at(text, start, region_text, needle, needle.chars().count() as u32) {
        return Some(p);
    }
    first_token(needle)
        .and_then(|t| locate_region_at(text, start, region_text, t, t.chars().count() as u32))
}

/// 区间内子串查找：局部偏移 + 区间基准 → 全局 (line, col)。
fn locate_region_at(
    text: &str,
    base: usize,
    region: &str,
    needle: &str,
    len_chars: u32,
) -> Option<(u32, u32, u32)> {
    let idx = region.find(needle)?;
    let before = &text[..base + idx];
    let line = before.matches('\n').count() as u32;
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let col = before[line_start..].chars().count() as u32;
    Some((line, col, len_chars))
}

/// 精确子串查找：字节偏移 → (line, col)。
fn locate_exact(text: &str, needle: &str, len_chars: u32) -> Option<(u32, u32, u32)> {
    let idx = text.find(needle)?;
    let before = &text[..idx];
    let line = before.matches('\n').count() as u32;
    let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let col = before[line_start..].chars().count() as u32;
    Some((line, col, len_chars))
}

/// 首个标识符 token（字母/数字/下划线/$/非 ASCII），供长表达式退化定位。
fn first_token(s: &str) -> Option<&str> {
    let t = s.trim_start();
    let mut end = 0usize;
    for (i, c) in t.char_indices() {
        if c.is_alphanumeric() || c == '_' || c == '$' {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 { None } else { Some(&t[..end]) }
}

/// XML 语句定位：`id="xxx"` 优先，退化到带引号的裸 id。
fn stmt_pos_of(xml_text: &str, short_id: &str) -> Option<(u32, u32, u32)> {
    if short_id.is_empty() {
        return None;
    }
    locate_exact(xml_text, &format!("id=\"{short_id}\""), short_id.chars().count() as u32 + 5)
        .or_else(|| locate_exact(xml_text, &format!("\"{short_id}\""), short_id.chars().count() as u32 + 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_multiline_and_column() {
        let src = "class A {\n  String name = x;\n  w.eq(User::getName, name)\n}";
        // line 序 0-based：第 3 行（idx 2），列按字符计
        let p = locate(src, "User::getName").unwrap();
        assert_eq!(p, (2, 7, 13));
        let p2 = locate(src, "name").unwrap();
        assert_eq!(p2.0, 1); // 第 2 行的声明处
    }

    #[test]
    fn locate_fallback_to_first_token() {
        let src = "bool flag = true;\n";
        // 重建文本带空格与源码不一致，但有 token 可退化：`flag ? a : b` → flag
        let p = locate(src, "flag ? a : b").unwrap();
        assert_eq!(p.0, 0);
        assert_eq!(p.1, 5); // 「 bool flag」中 flag 的列（5 字符后）
    }

    #[test]
    fn locate_missing_returns_none() {
        assert_eq!(locate("abc", "<?>"), None);
        assert_eq!(locate("abc", "zzz"), None);
        assert_eq!(locate("", "a"), None);
    }

    #[test]
    fn locate_in_region_prefers_region_match() {
        let src = "lqw.eq(A, 1);\nfoo();\nlqw.eq(B, 2);";
        let second = src.find("lqw.eq(B").unwrap();
        let p = locate_in(src, "lqw", Some((second, src.len()))).unwrap();
        assert_eq!(p.0, 2, "应命中第三条语句而非第一条");
        assert_eq!(locate_in("aaaa", "lqw", Some((0, 4))), None);
        // region 越界保护
        assert_eq!(locate_in("abc", "abc", Some((10, 20))), None);
    }

    #[test]
    fn locate_cjk_line_keeps_column() {
        let src = "// 中文注释\nint a = 1; // x";
        let p = locate(src, "a = 1").unwrap();
        assert_eq!(p, (1, 4, 5));
    }

    #[test]
    fn stmt_pos_prefers_id_attr() {
        let xml = "<mapper>\n  <select id=\"listUser\">SELECT 1</select>\n</mapper>";
        let p = stmt_pos_of(xml, "listUser").unwrap();
        assert_eq!(p, (1, 10, 13)); // 第 2 行，指向 id="listUser" 属性处
        // 退化：无 id= 前缀时找带引号裸值
        let p2 = stmt_pos_of("<mapper name=\"listUser\"/>", "listUser").unwrap();
        assert_eq!(p2.0, 0);
    }
}

// -----------------------------------------------------------------------
// 输入命令 → 填充面板状态
// -----------------------------------------------------------------------

/// 解析 Java 源（编辑器选区优先）并填充 wrapper 状态。
/// meta/unknown 文案按 `lang` 生成（解析时固化，需重新运行命令切换语言）。
pub fn load_wrappers(
    src: &str,
    project: Option<&openidea_plugin::host::Project>,
    settings: &ParseSettings,
    lang: Lang,
) -> Vec<WrapperPreview> {
    // 双阶段：先空实体索引解析（拿类名集合），再回读源码构建索引，最后正式解析
    let first = chain::analyze_source_lang(src, &EntityIndex::new(), settings, lang);
    let classes = crate::entity::referenced_entities(&first);
    let entities = crate::entity::build_entity_index(project, &classes, &settings.naming, &settings.decor);
    chain::analyze_source_lang(src, &entities, settings, lang)
}

/// 解析 Mapper XML 文本文并填充 XML 状态。
pub fn load_xml(panel: &mut Panel, xml_text: &str) {
    let doc = match xml::parse_document(xml_text) {
        Ok(d) => d,
        Err(e) => {
            host::notify(NotificationLevel::Warning, "MyBatis TransQL", &tr(panel.lang, "warn_xml_parse", &[e.to_string().as_str()]));
            return;
        }
    };
    let fragments = xml::build_fragments(&doc);
    let mut stmts = Vec::new();
    for (full, s) in xml::list_statements(&doc) {
        stmts.push((full.clone(), s.kind.to_string()));
    }
    let mut elements = HashMap::new();
    for (id, _) in &stmts {
        if let Some(el) = xml::find_stmt(&doc, id) {
            elements.insert(id.clone(), el.clone());
        }
    }
    let first_id = stmts.first().map(|(id, _)| id.clone()).unwrap_or_default();
    let selected_el = elements.get(&first_id).cloned();
    panel.xml_fragments = fragments;
    panel.xml_stmts = stmts;
    panel.xml_stmt_elements = elements;
    panel.xml_selected_id = first_id;
    panel.xml_selected_stmt = selected_el;
}

/// 日志文本 → 状态。
pub fn load_log(panel: &mut Panel, text: &str) {
    panel.log_items = log::restore_log(text);
}

/// SQL → Java（面板页签）。
pub fn load_java(panel: &mut Panel, sql: &str, entity: &str) {
    panel.java_entity = entity.to_string();
    panel.java_last = Some(sqltojava::sql_to_java_lang(sql, Some(entity), panel.lang));
    panel.java_sql = sql.to_string();
}

/// 语句切换。
pub fn select_xml_stmt(panel: &mut Panel, stmt_id: &str) {
    if let Some(el) = panel.xml_stmt_elements.get(stmt_id).cloned() {
        panel.xml_selected_stmt = Some(el);
        panel.xml_selected_id = stmt_id.to_string();
    }
}
