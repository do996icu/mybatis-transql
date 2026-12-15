//! 面板状态与 web 消息协议（webview ⇄ WASM 插件）。
//!
//! 协议（JSON，页面 `openidea.postMessage` → `ViewEvent::Message`；
//! 回复经 `host::post_view_message`）：
//!  - show（插件→页面）：tab + 数据快照
//!  - op:wrapper-render / xml-render / sql-to-java / restore-log-input / copy / switch-tab（页面→插件）

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use crate::annotation;
use crate::check::{self, CheckCtx, Rule, TypeIndex};
use crate::i18n::{self, Lang, tr};
use crate::index_advisor::{self, Dialect};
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
    /// namespace.id → (Mapper.java 路径, 方法 0-based 行号)：平铺按钮跳转 Java 接口
    pub xml_mapper_pos: HashMap<String, (String, u32)>,
    // 日志
    pub log_items: Vec<RestoredSql>,
    // SQL → Java
    pub java_last: Option<GeneratedJava>,
    pub java_entity: String,
    pub java_sql: String,
    // 注解语句的行号定位（方法名 → 0-based 位置）
    pub xml_stmt_pos: HashMap<String, (u32, u32, u32)>,
    // 检查页签
    pub check_items: Vec<Value>,
    pub check_src_path: String,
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
                let stmt_pos = stmt_pos_of(&self.xml_src_text, &short).or_else(|| self.xml_stmt_pos.get(&short).copied());
                json!({
                    "srcPath": self.xml_src_path,
                    "stmts": self.xml_stmts.iter().map(|(id, kind)| json!({"id": id, "kind": kind})).collect::<Vec<_>>(),
                    "selectedId": self.xml_selected_id,
                    "mapperPos": self.xml_mapper_pos.iter().map(|(id, (path, line))| json!({"id": id, "path": path, "line": line})).collect::<Vec<_>>(),
                    "current": {
                        "id": self.xml_selected_id,
                        "pos": pos_json(stmt_pos),
                        "sql": r.sql,
                        "params": r.params,
                        "flags": flags,
                        "warns": warns,
                        "index": index_advice_json(&r.sql, &index_advisor::AdviseCtx::default(), self.lang),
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

    pub fn build_show_checks(&self) -> String {
        json!({
            "type": "show",
            "tab": "checks",
            "lang": self.lang.code(),
            "data": {
                "items": self.check_items,
                "srcPath": self.check_src_path,
                "emptyHint": tr(self.lang, "chk_tab_desc", &[]),
            }
        })
        .to_string()
    }

    pub fn build_show_current(&self) -> String {
        match self.tab.as_str() {
            "xml" => self.build_show_xml(),
            "log" => self.build_show_log(),
            "java" => self.build_show_java(),
            "checks" => self.build_show_checks(),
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
            "lang-report" => {
                // webview 挂载时上报浏览器/系统语言（auto 兜底信号）：
                // 英文 IDE + 中文系统的用户由此首次显示即中文，无需手动切换。
                // 上报后刷新面板语言并全量重建下发（命令先于 webview 挂载的场景也立即矫正）。
                let code = v.get("lang").and_then(Value::as_str).unwrap_or_default().to_string();
                crate::i18n::set_browser_lang(&code);
                self.lang = i18n::current();
                Ok(Some(self.build_show_current()))
            }
            "set-lang" => {
                // 会话内语言切换（前端「中/EN」按钮）：面板全量文案（含索引建议）
                // 由本语言重建下发；持久化仍走设置项 locale。
                let code = v.get("lang").and_then(Value::as_str).unwrap_or("zh");
                self.lang = if code.eq_ignore_ascii_case("en") { Lang::En } else { Lang::Zh };
                Ok(Some(self.build_show_current()))
            }
            "switch-tab" => {
                if let Some(t) = v.get("tab").and_then(Value::as_str) {
                    self.tab = t.to_string();
                }
                Ok(Some(self.build_show_current()))
            }
            "view-visible" => {
                // 面板可见（webview 挂载 / 从后台切回）：焦点编辑器是 Mapper XML 时
                // 自动解析填充 XML 页签（IDE 都知道面包屑了，面板不应是空的）。
                // 语义：同文件同内容跳过（不反复解析）；全文解析（自动感测无视选区）；
                // 空/非 XML/解析失败静默保持现状；wrapper 页签仍空时随焦点切到 xml，
                // 用户停在 log/java/checks 页签则只更新数据不抢焦点。
                if let Some(editor) = ctx.editor() {
                    let path = editor.path();
                    if path.to_lowercase().ends_with(".xml") {
                        if let Ok(doc) = editor.document() {
                            let text = doc.text;
                            let unchanged =
                                path == self.xml_src_path && text == self.xml_src_text;
                            if !text.trim().is_empty() && !unchanged {
                                self.xml_src_path = path;
                                self.xml_src_text = text.clone();
                                load_xml_quiet(self, &text, ctx.project().as_ref());
                                if !self.xml_stmts.is_empty()
                                    && self.wrappers.is_empty()
                                    && self.tab == "wrapper"
                                {
                                    self.tab = "xml".into();
                                }
                            }
                        }
                    }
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
                    let pos = stmt_pos_of(&self.xml_src_text, &short).or_else(|| self.xml_stmt_pos.get(&short).copied());
                    let payload = json!({
                        "type": "updated", "tab": "xml", "lang": self.lang.code(), "stmtId": self.xml_selected_id,
                        "mapperPos": self.xml_mapper_pos.iter().map(|(id, (path, line))| json!({"id": id, "path": path, "line": line})).collect::<Vec<_>>(),
                        "item": { "pos": pos_json(pos), "sql": r.sql, "params": r.params, "flags": flags, "warns": r.warns, "index": index_advice_json(&r.sql, &index_advisor::AdviseCtx::default(), self.lang) }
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
            "run-checks" => {
                // 基于当前检查源重跑（源文本已存命令时）；无源则返回引导提示
                if self.check_src_path.is_empty() {
                    return Ok(Some(json!({ "type": "updated", "tab": "checks", "lang": self.lang.code(), "data": { "items": [], "srcPath": "", "emptyHint": tr(self.lang, "chk_none_xml", &[]) } }).to_string()));
                }
                Ok(Some(self.build_show_checks()))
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

/// 索引建议方言（设置 indexDialect，用户手动指定；缺省 MySQL）。
fn dialect_from_settings() -> Dialect {
    Dialect::from_setting(&host::setting_string("indexDialect").unwrap_or_default())
}

/// 渲染 SQL → 索引建议 payload（index 字段）。
/// ctx 含主键（实体 @TableId 回读）：主键等值会触发 R0 提示并抑制二级索引建议。
fn index_advice_json(sql: &str, ctx: &index_advisor::AdviseCtx, lang: Lang) -> Value {
    index_advisor::report_json(&index_advisor::advise_with(sql, dialect_from_settings(), ctx, lang))
}

/// 单条 Wrapper 预览的 payload（含当前渲染 SQL / 参数 / 开关 / 源码位置）。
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
        "index": index_advice_json(&g.sql, &p.advise, opts.lang),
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

/// 解析 Mapper XML 文本并填充 XML 状态时所需的辅助定位。
/// 跨文件 include：refid 带命名空间前缀（`Common.cols` / `com.xx.Common.cols`）时
/// namespace（全限定或尾段）→ Mapper.java glob（尾段名 + .java）。
pub fn java_glob_for_namespace(ns: &str) -> String {
    let tail = ns.rsplit('.').next().unwrap_or(ns);
    format!("**/{}.java", tail)
}

/// 在 Mapper.java 源码中定位接口方法（0-based 行号）。
/// 匹配：方法名(  出现在行首去空格后的任意位置且该行以 ); 或 { 结尾的上一段——
/// 简化实现：找 ` 方法名(` token（前有空白），返回该行。
pub fn locate_method_line(java_src: &str, method: &str) -> Option<u32> {
    let needle = format!(" {method}(");
    let needle_tab = format!("\t{method}(");
    for (i, line) in java_src.lines().enumerate() {
        if line.contains(&needle) || line.contains(&needle_tab) || line.trim_start().starts_with(&format!("{method}(")) {
            return Some(i as u32);
        }
    }
    None
}

/// 解析 Mapper.java：接口全限定名核对 + 各语句方法行号。
/// namespace 尾段类名（如 RefundApplyMapper）匹配文件名；核对文件内含该类声明。
fn load_mapper_positions(
    project: Option<&openidea_plugin::host::Project>,
    stmts: &[(String, String)],
) -> HashMap<String, (String, u32)> {
    let mut out = HashMap::new();
    let Some(project) = project else { return out };
    // namespace → 候选 Java 文件（每个 namespace 只找一次）
    let mut ns_cache: HashMap<String, Option<(String, String)>> = HashMap::new();
    for (full_id, _) in stmts {
        let Some((ns, method)) = full_id.rsplit_once('.') else { continue };
        if !ns_cache.contains_key(ns) {
            let glob = java_glob_for_namespace(ns);
            let tail = ns.rsplit('.').next().unwrap_or(ns).to_string();
            let mut hit: Option<(String, String)> = None;
            for f in project.find_files(&glob, 3).unwrap_or_default().iter().take(1) {
                if let Ok(text) = project.read_file(f) {
                    // 类声明核对（区分接口与实现：接口文件名尾段即类名）
                    if text.contains(&format!("interface {tail}")) || text.contains(&format!("class {tail}")) {
                        hit = Some((f.clone(), text));
                        break;
                    }
                }
            }
            ns_cache.insert(ns.to_string(), hit);
        }
        let Some((path, text)) = ns_cache.get(ns).cloned().flatten() else { continue };
        if let Some(line) = locate_method_line(&text, method) {
            out.insert(full_id.clone(), (path, line));
        }
    }
    out
}

/// 解析 Mapper XML 文本并填充 XML 状态（静默版）。
/// 面板自动感测使用：解析失败不弹通知（免打扰），静默保持现状。
/// 跨文件 include：refid 带命名空间前缀时按 namespace 尾段名 find_files
/// 定位外部 Mapper XML，解析其片段并入（限深 4 / 每文件一次）。
pub fn load_xml_quiet(panel: &mut Panel, xml_text: &str, project: Option<&openidea_plugin::host::Project>) {
    if load_xml_inner(panel, xml_text, project).is_err() {
        // 自动感测失败静默：面板保持空态/旧数据，无打扰
    }
}

/// 解析并填充；解析失败返回 Err（调用方决定是否提示）。是否填充由内部完成
/// （成功路径已写入面板状态；失败路径不改动已有状态）。
fn load_xml_inner(
    panel: &mut Panel,
    xml_text: &str,
    project: Option<&openidea_plugin::host::Project>,
) -> Result<(), String> {
    let doc = match xml::parse_document(xml_text) {
        Ok(d) => d,
        Err(e) => return Err(e.to_string()),
    };
    let mut fragments = xml::build_fragments(&doc);
    // 可用才做跨文件解析（预览片段粘贴时无 project）
    if let Some(p) = project {
        resolve_external_includes(p, &doc, &mut fragments);
        // 外部文件自身的嵌套 include：已并入的片段若含未解析 refid，也吞一次
        for (k, el) in fragments.clone() {
            if k.rsplit('.').next() != Some(k.as_str()) {
                // 带 ns 的 key：对应原始片段；其内部 include 在合并时已递归处理，跳过
                continue;
            }
            let includes = xml::collect_includes(&el);
            for r in includes {
                if xml::split_ns_refid(&r, &fragments).is_some() {
                    resolve_external_includes(p, &el, &mut fragments);
                    break;
                }
            }
        }
    }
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
    panel.xml_stmts = stmts.clone();
    panel.xml_stmt_elements = elements;
    panel.xml_selected_id = first_id;
    panel.xml_selected_stmt = selected_el;
    // Mapper.java 接口方法定位（平铺按钮的「跳转 Java」图标）
    panel.xml_mapper_pos = load_mapper_positions(project, &stmts);
    Ok(())
}

/// 命令入口用的带提示版本：解析失败弹警告（用户主动触发，需要知道原因）。
pub fn load_xml(panel: &mut Panel, xml_text: &str, project: Option<&openidea_plugin::host::Project>) {
    if let Err(e) = load_xml_inner(panel, xml_text, project) {
        host::notify(NotificationLevel::Warning, "MyBatis TransQL", &tr(panel.lang, "warn_xml_parse", &[e.as_str()]));
    }
}

/// 递归解析带命名空间前缀的外部 include（限深 4，同名 namespace 只加载一次）。
fn resolve_external_includes(
    project: &openidea_plugin::host::Project,
    doc: &xml::XmlElement,
    fragments: &mut HashMap<String, xml::XmlElement>,
) {
    resolve_external_includes_d(project, doc, fragments, 0, &mut Default::default());
}

fn resolve_external_includes_d(
    project: &openidea_plugin::host::Project,
    doc: &xml::XmlElement,
    fragments: &mut HashMap<String, xml::XmlElement>,
    depth: usize,
    loaded_ns: &mut HashSet<String>,
) {
    if depth >= 4 {
        return;
    }
    for refid in xml::collect_includes(doc) {
        let Some((ns, _id)) = xml::split_ns_refid(&refid, fragments) else { continue };
        if loaded_ns.contains(&ns) {
            continue;
        }
        loaded_ns.insert(ns.clone());
        let glob = xml::xml_glob_for_namespace(&ns);
        let files = project.find_files(&glob, 3).unwrap_or_default();
        for f in files.iter().take(1) {
            if let Ok(text) = project.read_file(f) {
                if let Ok(ext) = xml::parse_document(&text) {
                    // 先递归解析外部文件自己的跨文件 include
                    resolve_external_includes_d(project, &ext, fragments, depth + 1, loaded_ns);
                    xml::merge_fragments_from_doc(fragments, &ext);
                }
            }
        }
    }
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

// -----------------------------------------------------------------------
// 注解 SQL（Java Mapper 接口 @Select/...）→ XML 页签复用
// -----------------------------------------------------------------------

/// 提取 Mapper 接口注解 SQL，填充到 XML 页签状态（语句选择/动态开关/参数全部复用）。
/// 返回提取到的语句数。
pub fn load_annotation(panel: &mut Panel, src: &str, path: &str) -> usize {
    let annos = annotation::extract_anno_statements(src);
    let n = annos.len();
    let mut stmts = Vec::new();
    let mut elements = HashMap::new();
    let mut positions = HashMap::new();
    for a in &annos {
        if let Ok(el) = annotation::anno_to_element(a) {
            stmts.push((a.method.clone(), a.kind.to_string()));
            elements.insert(a.method.clone(), el);
            positions.insert(a.method.clone(), (a.line as u32, 0, 4));
        }
    }
    let first = stmts.first().map(|(id, _)| id.clone()).unwrap_or_default();
    panel.xml_fragments = HashMap::new();
    panel.xml_stmts = stmts;
    panel.xml_stmt_elements = elements;
    panel.xml_stmt_pos = positions;
    panel.xml_selected_id = first.clone();
    panel.xml_selected_stmt = panel.xml_stmt_elements.get(&first).cloned();
    panel.xml_src_path = path.to_string();
    panel.xml_src_text = src.to_string();
    n
}

// -----------------------------------------------------------------------
// 检查页签：对当前文件跑四条规则
// -----------------------------------------------------------------------

/// 从插件设置读规则开关（checkXxx = off 关闭；缺省开启）。
fn rules_off_from_settings(lang: Lang) -> HashSet<Rule> {
    let _ = lang;
    let mut off = HashSet::new();
    for (rule, key) in [
        (Rule::DollarInject, "checkDollarInject"),
        (Rule::EqNull, "checkEqNull"),
        (Rule::BareWrite, "checkBareWrite"),
        (Rule::NumericNotEmpty, "checkNumericNotEmpty"),
    ] {
        let v = host::setting_string(key).unwrap_or_default().to_ascii_lowercase();
        if v == "off" || v == "false" {
            off.insert(rule);
        }
    }
    off
}

fn finding_json(f: &check::Finding, src_path: &str) -> Value {
    json!({
        "severity": f.severity.as_str(),
        "message": f.message,
        "suggestion": f.suggestion,
        "pos": pos_json(f.pos),
        "srcPath": src_path,
    })
}

fn line_of_byte(src: &str, byte: usize) -> Option<u32> {
    if byte > src.len() {
        return None;
    }
    Some(src[..byte].matches('\n').count() as u32)
}

/// 对源文件（XML 或 Java）跑全部检查，结果填充检查页签。
/// 返回 (danger, warn) 计数。
pub fn run_checks(
    panel: &mut Panel,
    src: &str,
    path: &str,
    project: Option<&openidea_plugin::host::Project>,
    settings: &ParseSettings,
) -> (usize, usize) {
    let lang = panel.lang;
    let mut ctx = CheckCtx { types: TypeIndex::new(), lang, test_owner: None, rules_off: rules_off_from_settings(lang) };
    let mut items: Vec<Value> = Vec::new();
    let is_xml = path.to_lowercase().ends_with(".xml");

    if is_xml {
        if let Ok(doc) = xml::parse_document(src) {
            let mut fragments = xml::build_fragments(&doc);
            if let Some(p) = project {
                resolve_external_includes(p, &doc, &mut fragments);
            }
            let mapper = xml::Mapper { fragments };
            let stmt_list = xml::list_statements(&doc);
            // 规则 4：parameterType 短名 → 类型索引
            let mut type_names: Vec<String> = Vec::new();
            for (id, _) in &stmt_list {
                if let Some(el) = xml::find_stmt(&doc, id) {
                    if let Some(pt) = el.attr("parameterType") {
                        let short = pt.rsplit('.').next().unwrap_or(pt).to_string();
                        if !short.is_empty() && !type_names.contains(&short) {
                            type_names.push(short);
                        }
                    }
                }
            }
            for (class, fields) in crate::entity::build_type_index_for(project, &type_names) {
                ctx.types.add_class(&class, fields);
            }
            for (full_id, s) in &stmt_list {
                let Some(el) = xml::find_stmt(&doc, full_id) else { continue };
                let short = full_id.rsplit('.').next().unwrap_or("").to_string();
                let pos = stmt_pos_of(src, &short);
                let r = xml::render_stmt(el, &mapper, &xml::RenderCtx { lang, ..Default::default() });
                // 规则 1：渲染后仍保留的 ${}
                for f in check::check_dollar_in_sql(&r.sql, pos, &ctx) {
                    items.push(finding_json(&f, path));
                }
                // 规则 3：UPDATE/DELETE 无 WHERE（渲染文本判定；带 LIMIT 降级 warn）
                if matches!(s.kind, "UPDATE" | "DELETE") && !has_where(&r.sql) {
                    let table = extract_from_sql(&r.sql, s.kind);
                    let limit = r.sql.to_ascii_uppercase().contains("LIMIT").then(|| {
                        crate::model::LimitClause { offset: None, count: crate::model::SqlValue::number_literal("1") }
                    });
                    let stmt = if s.kind == "UPDATE" {
                        crate::model::SqlStatement::Update(crate::model::UpdateStatement {
                            limit,
                            table: crate::model::TableInfo { entity_class_name: String::new(), table_name: table, columns: vec![], column_types: HashMap::new(), primary_key: None },
                            ..Default::default()
                        })
                    } else {
                        crate::model::SqlStatement::Delete(crate::model::DeleteStatement {
                            limit,
                            table: crate::model::TableInfo { entity_class_name: String::new(), table_name: table, columns: vec![], column_types: HashMap::new(), primary_key: None },
                            ..Default::default()
                        })
                    };
                    let mut report = check::CheckReport::default();
                    check::check_bare_write_into(&stmt, pos, &ctx, &mut report);
                    for f in report.findings {
                        items.push(finding_json(&f, path));
                    }
                }
                // 规则 4：flags 的 test 表达式（owner = parameterType 短名）
                ctx.test_owner = el.attr("parameterType").map(|p| p.rsplit('.').next().unwrap_or(p).to_string());
                for flag in &r.flags {
                    for f in check::test_expr_findings(&flag.test, &flag.refs, pos, &ctx) {
                        items.push(finding_json(&f, path));
                    }
                }
            }
        }
    } else {
        // Java：注解 SQL + Wrapper 链
        let annos = annotation::extract_anno_statements(src);
        for a in &annos {
            let pos = Some((a.line as u32, 0, 4));
            if let Ok(el) = annotation::anno_to_element(a) {
                let mapper = xml::Mapper { fragments: HashMap::new() };
                let r = xml::render_stmt(&el, &mapper, &xml::RenderCtx { lang, ..Default::default() });
                for f in check::check_dollar_in_sql(&r.sql, pos, &ctx) {
                    items.push(finding_json(&f, path));
                }
                if a.kind != "SELECT" && !has_where(&r.sql) {
                    let table = extract_from_sql(&r.sql, a.kind);
                    let mut report = check::CheckReport::default();
                    let stmt = if a.kind == "UPDATE" {
                        crate::model::SqlStatement::Update(crate::model::UpdateStatement {
                            table: crate::model::TableInfo { entity_class_name: String::new(), table_name: table, columns: vec![], column_types: HashMap::new(), primary_key: None },
                            limit: r.sql.to_ascii_uppercase().contains("LIMIT").then(|| crate::model::LimitClause { offset: None, count: crate::model::SqlValue::number_literal("1") }),
                            ..Default::default()
                        })
                    } else {
                        crate::model::SqlStatement::Delete(crate::model::DeleteStatement {
                            table: crate::model::TableInfo { entity_class_name: String::new(), table_name: table, columns: vec![], column_types: HashMap::new(), primary_key: None },
                            limit: r.sql.to_ascii_uppercase().contains("LIMIT").then(|| crate::model::LimitClause { offset: None, count: crate::model::SqlValue::number_literal("1") }),
                            ..Default::default()
                        })
                    };
                    check::check_bare_write_into(&stmt, pos, &ctx, &mut report);
                    for f in report.findings {
                        items.push(finding_json(&f, path));
                    }
                }
                // 规则 4（注解场景 owner 未知，不驱动类型索引；test_flags 仍查 <if>）
                for flag in &r.flags {
                    for f in check::test_expr_findings(&flag.test, &flag.refs, pos, &ctx) {
                        items.push(finding_json(&f, path));
                    }
                }
            } else {
                // 纯 SQL（无动态标签）：${} 检查直接扫注解体
                for f in check::check_dollar_in_sql(&a.body.replace('"', "'"), Some((a.line as u32, 0, 4)), &ctx) {
                    items.push(finding_json(&f, path));
                }
            }
        }
        // Wrapper 链：规则 1/2/3 全在模型上
        let previews = load_wrappers(src, project, settings, lang);
        for p in &previews {
            let pos = p.src_region.and_then(|(s, _)| line_of_byte(src, s)).map(|l| (l, 0, 4));
            for f in check::check_statement_model(&p.statement, pos, &ctx) {
                items.push(finding_json(&f, path));
            }
        }
    }

    let danger = items.iter().filter(|i| i["severity"] == "danger").count();
    let warn = items.len() - danger;
    panel.check_items = items;
    panel.check_src_path = path.to_string();
    (danger, warn)
}

/// 渲染产物是否含 WHERE 子句（文本级）。
fn has_where(sql: &str) -> bool {
    let up = sql.to_ascii_uppercase();
    up.contains(" WHERE ")
        || up.starts_with("WHERE ")
        || up.contains("\nWHERE")
        || up.contains(" WHERE\n")
        || up.contains("(WHERE")
        || up.contains("WHERE(")
}

/// UPDATE/DELETE 渲染文本中提取表名（近似：UPDATE|DELETE FROM? 后首个词）。
fn extract_from_sql(sql: &str, kind: &str) -> String {
    let up = sql.to_ascii_uppercase();
    let key = if kind == "DELETE" { "DELETE FROM" } else { "UPDATE" };
    let Some(p) = up.find(key) else { return "?".into() };
    let rest = &sql[p + key.len()..];
    let mut word = String::new();
    for c in rest.trim_start().chars() {
        if c.is_alphanumeric() || c == '_' || c == '.' || c == '`' {
            word.push(c);
        } else {
            break;
        }
    }
    if word.is_empty() { "?".into() } else { word.trim_matches('`').to_string() }
}
