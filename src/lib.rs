//! MyBatis TransQL for OpenIDEA
//!
//! 写代码时就看见最终 SQL：MyBatis-Plus Wrapper 链静态还原 SELECT / UPDATE / DELETE，
//! 动态条件可勾选、参数可回填；MyBatis XML 动态标签渲染；SQL 日志一键还原；
//! SQL 反向生成 Wrapper Java 代码。
//!
//! 按 OpenIDEA 的 WASM 插件模型实现（文本级静态分析，无 PSI/agent）。

pub mod entity;
pub mod java;
pub mod model;
pub mod names;
pub mod panel;
pub mod reverse;
pub mod sqlgen;
pub mod xml;

use openidea_plugin::{Error, Invocation, NotificationLevel, Plugin, host, register_plugin};
use openidea_plugin::views::{View, ViewEvent, Views, Viewport};

use java::chain::ParseSettings;
use names::{TableDecor, TableNaming};
use panel::Panel;

pub struct Main {
    panel: Panel,
}

impl Default for Main {
    fn default() -> Self {
        Self { panel: Panel { tab: "wrapper".into(), ..Default::default() } }
    }
}

impl Main {
    /// 读取插件设置（表名策略 + 修饰链）。
    fn parse_settings() -> ParseSettings {
        let naming = match host::setting_string("tableNameInference").as_deref() {
            Some("camel") => TableNaming::Camel,
            _ => TableNaming::Snake,
        };
        let decor = TableDecor {
            strip_suffixes: host::setting_string("stripEntitySuffixes").unwrap_or_default(),
            add_prefix: host::setting_string("tablePrefix").unwrap_or_default(),
            add_suffix: host::setting_string("tableSuffix").unwrap_or_default(),
        };
        ParseSettings { naming, decor }
    }

    /// 编辑器文本：非空选区优先，否则全文。
    fn editor_text(editor: &openidea_plugin::host::TextEditor) -> Result<String, Error> {
        let doc = editor.document()?;
        if let Ok(sels) = editor.selections() {
            if let Some(text) = sels
                .iter()
                .filter(|r| r.start != r.end)
                .find_map(|r| doc.text_in(*r))
                .filter(|t| !t.trim().is_empty())
            {
                return Ok(text.to_string());
            }
        }
        Ok(doc.text.clone())
    }

    fn show(&mut self) -> Result<(), Error> {
        host::reveal_view(panel::VIEW_ID)?;
        host::post_view_message(panel::VIEW_ID, &self.panel.build_show_current())?;
        Ok(())
    }
}

impl Plugin for Main {
    fn activate(&mut self, _ctx: &openidea_plugin::Context) -> Result<(), Error> {
        Ok(())
    }

    fn run_command(&mut self, id: &str, ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        match id {
            "open" => {
                self.show()?;
                Ok(None)
            }
            "preview-wrapper" => {
                let editor = ctx.editor().ok_or_else(|| Error::Invalid("请先打开一个 Java 文件".into()))?;
                let text = Self::editor_text(&editor)?;
                if text.trim().is_empty() {
                    return Err(Error::Invalid("编辑器内容为空".into()));
                }
                let settings = Self::parse_settings();
                // 定位用文档全文（选区解析时 needle 仍是全文子串，位置才准）
                self.panel.src_path = editor.path();
                self.panel.src_text = editor.document().map(|d| d.text).unwrap_or_default();
                let previews = panel::load_wrappers(&text, ctx.project().as_ref(), &settings);
                if previews.is_empty() {
                    host::notify(
                        NotificationLevel::Warning,
                        "MyBatis TransQL",
                        "未识别到 Wrapper 链（支持 new/变量链、eq/in/like/between/and/or 等方法族）",
                    );
                    return Ok(None);
                }
                let n = previews.len();
                self.panel.wrappers = previews;
                self.panel.selected_wrapper = 0;
                self.panel.tab = "wrapper".into();
                self.show()?;
                Ok(Some(format!("解析到 {n} 条 Wrapper 链，已在面板展示")))
            }
            "preview-xml" => {
                let editor = ctx.editor().ok_or_else(|| Error::Invalid("请先打开一个 Mapper XML 文件".into()))?;
                let path = editor.path();
                if !path.to_lowercase().ends_with(".xml") {
                    return Err(Error::Invalid(format!("当前文件不是 XML：{path}")));
                }
                let text = Self::editor_text(&editor)?;
                if text.trim().is_empty() {
                    return Err(Error::Invalid("编辑器内容为空".into()));
                }
                let mut panel = std::mem::take(&mut self.panel);
                panel.xml_src_path = path;
                panel.xml_src_text = editor.document().map(|d| d.text).unwrap_or_default();
                panel::load_xml(&mut panel, &text);
                if panel.xml_stmts.is_empty() {
                    self.panel = panel;
                    host::notify(
                        NotificationLevel::Warning,
                        "MyBatis TransQL",
                        "该 XML 中未找到 select/insert/update/delete 语句",
                    );
                    return Ok(None);
                }
                panel.tab = "xml".into();
                self.panel = panel;
                self.show()?;
                Ok(None)
            }
            "restore-log" => {
                let text = match ctx.editor() {
                    Some(editor) => {
                        let t = Self::editor_text(&editor)?;
                        if t.contains("Preparing:") || t.contains("preparing:") {
                            t
                        } else {
                            String::new()
                        }
                    }
                    None => String::new(),
                };
                let text = if text.trim().is_empty() {
                    match host::input_multiline("粘贴 SQL 日志（Preparing / Parameters）", None)? {
                        Some(t) => t,
                        None => return Ok(None),
                    }
                } else {
                    text
                };
                let mut panel = std::mem::take(&mut self.panel);
                panel::load_log(&mut panel, &text);
                if panel.log_items.is_empty() {
                    self.panel = panel;
                    host::notify(NotificationLevel::Warning, "MyBatis TransQL", "未识别到 Preparing/Parameters 日志对");
                    return Ok(None);
                }
                panel.tab = "log".into();
                self.panel = panel;
                self.show()?;
                Ok(None)
            }
            "sql-to-java" => {
                let mut sql = String::new();
                if let Some(editor) = ctx.editor() {
                    let doc = editor.document()?;
                    if let Ok(sels) = editor.selections() {
                        if let Some(t) = sels.iter().filter(|r| r.start != r.end).find_map(|r| doc.text_in(*r)) {
                            sql = t.to_string();
                        }
                    }
                }
                if sql.trim().is_empty() {
                    sql = match host::input_multiline("粘贴 SQL（SELECT / UPDATE / DELETE）", None)? {
                        Some(t) => t,
                        None => return Ok(None),
                    };
                }
                if sql.trim().is_empty() {
                    return Ok(None);
                }
                let entity = host::setting_string("defaultEntityClass").unwrap_or_else(|| "Entity".into());
                let mut panel = std::mem::take(&mut self.panel);
                panel::load_java(&mut panel, &sql, &entity);
                panel.tab = "java".into();
                self.panel = panel;
                self.show()?;
                Ok(None)
            }
            other => Err(Error::NotFound(format!("unknown command {other}"))),
        }
    }
}

impl Views for Main {
    fn render(&mut self, view: &str, _viewport: Option<Viewport>, _ctx: &Invocation) -> Result<View, Error> {
        if view != panel::VIEW_ID {
            return Err(Error::NotFound(view.into()));
        }
        // 面板的 UI 由 web/index.html 渲染
        Ok(View::message("MyBatis TransQL 面板由插件页面渲染"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        if view != panel::VIEW_ID {
            return Err(Error::NotFound(view.into()));
        }
        if let ViewEvent::Message(message) = event {
            if let Some(reply) = self.panel.handle_message(&message, ctx)? {
                host::post_view_message(panel::VIEW_ID, &reply)?;
            }
        }
        Ok(())
    }
}

register_plugin!(Main, views);
