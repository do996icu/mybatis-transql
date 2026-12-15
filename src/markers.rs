//! 编辑器行号槽（gutter）图标与转到定义：XML 语句行 ↔ Mapper.java 接口方法互相跳转。
//!
//! 与官方 MyBatis Navigator 同款交互（自定义槽图标 + Location 点击直达）。
//!
//! 纯文本级解析：
//!  - XML 侧：namespace + 语句 id → Java 接口方法行（文件名 glob 定位 Mapper.java）
//!  - Java 侧：接口名（剥 extends/泛型/同行注解）+ 方法名 → XML 语句行。
//!    XML 查找三级：`<Interface>.xml` 文件名 glob → `search_text` 全库搜
//!    `namespace="…"`（XML 文件名与接口名不一致的真实工程），均校验 namespace。
//!    （官方 MyBatis Navigator 0.4.1/0.4.2 的同款加固路径）
//!
//! 定位失败时该行不显示图标（保守，不留死链接）。

use openidea_plugin::host::{self, Project};
use openidea_plugin::providers::{Document, LineMarker};
use openidea_plugin::{Location, Position, Range, TextQuery};

use crate::panel::{java_glob_for_namespace, locate_method_line};
use crate::xml;

/// 槽图标：引用 plugin.toml `[[contributes.markerIcons]]` 声明的 MyBatis 鸟标
/// （id=mybatis；icon 字段填声明路径即由宿主替换内置 implementing/implemented 图标）。
const MARKER_ICON: &str = "icons/marker-mybatis.svg";

/// XML 文档 → (namespace, 语句 id 列表)。
fn xml_statements(text: &str) -> Option<(String, Vec<String>)> {
    let doc = xml::parse_document(text).ok()?;
    let stmts = xml::list_statements(&doc);
    if stmts.is_empty() {
        return None;
    }
    let namespace = doc
        .child_elements()
        .into_iter()
        .find(|e| e.name == "mapper")
        .and_then(|m| m.attr("namespace"))
        .unwrap_or("")
        .to_string();
    Some((namespace, stmts.into_iter().map(|(full, _)| full).collect()))
}

/// XML 语句 id（全限定）→ 语句 id 尾段所在行（0-based；文本级扫描 id="xxx"）。
fn line_of_stmt_id(text: &str, short_id: &str) -> Option<u32> {
    let needle = format!("id=\"{short_id}\"");
    let idx = text.find(&needle)?;
    Some(text[..idx].matches('\n').count() as u32)
}

/// namespace 尾段类名 → Mapper.java (路径, 源码)。
fn mapper_java_for(ns: &str, project: &Project) -> Option<(String, String)> {
    let tail = ns.rsplit('.').next().unwrap_or(ns);
    let glob = java_glob_for_namespace(ns);
    for f in project.find_files(&glob, 3).unwrap_or_default().iter().take(1) {
        if let Ok(text) = project.read_file(f) {
            // 类声明核对（接口优先，容忍 impl 前缀同名类误命中后由调用方行级匹配兜底）
            if text.contains(&format!("interface {tail}")) || text.contains(&format!("class {tail}")) {
                return Some((f.clone(), text));
            }
        }
    }
    None
}

/// Java 源码行 → 接口简单名。
/// 兼容：`public interface X extends BaseMapper<T> {`（取 X，剥 extends/泛型）、
/// 同行注解 `@Mapper public interface X`、非 public 形态。返回 None = 非接口文件。
fn interface_name_of(java_src: &str) -> Option<String> {
    for line in java_src.lines() {
        let t = line.trim();
        // 同行注解先剥掉
        let t = match t.find("interface ") {
            Some(i) if i > 0 => &t[i..],
            _ => t,
        };
        if let Some(rest) = t.strip_prefix("interface ") {
            let name = rest.split_whitespace().next().unwrap_or("").trim();
            // 剥泛型 <T>（接口名本身不会含 <）
            let name = name.split('<').next().unwrap_or(name);
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// 接口体内的方法名清单（0-based 行号）。
fn interface_methods(java_src: &str, interface: &str) -> Vec<(String, u32)> {
    let mut out = Vec::new();
    let mut in_body = false;
    for (i, line) in java_src.lines().enumerate() {
        let t = line.trim();
        if !in_body {
            // 到接口声明行开启扫描（含注释剥除后的匹配）
            if t.contains(&format!("interface {interface}")) {
                in_body = true;
            }
            continue;
        }
        if t.is_empty() || t.starts_with("//") || t.starts_with('*') || t.starts_with("/*") || t.starts_with('@') {
            continue;
        }
        if let Some(paren) = t.find('(') {
            let head = &t[..paren];
            let name = head.rsplit(' ').next().unwrap_or("").trim();
            // 方法名：纯标识符、非关键字、首字母小写（约定俗成；过滤 default/static 等残留）
            if !name.is_empty()
                && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && name.chars().next().is_some_and(|c| c.is_lowercase())
                && !matches!(name, "new" | "return" | "throw")
            {
                out.push((name.to_string(), i as u32));
            }
        }
    }
    out
}

/// namespace → 对应 Mapper XML（路径, 源码）。
/// 三级：`<Interface>.xml` 文件名 glob（校验 namespace）→ search_text 全库
/// 搜 `namespace="…"`（include *.xml）→ 命中文件逐个校验。
fn mapper_xml_for(ns: &str, project: &Project) -> Option<(String, String)> {
    let tail = ns.rsplit('.').next().unwrap_or(ns);
    let ns_decl = format!("namespace=\"{ns}\"");
    // ① 文件名优先（快速路径，绝大多数工程 XML 与接口同名）
    if !tail.is_empty() && tail.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
        let glob = format!("**/{tail}.xml");
        for f in project.find_files(&glob, 5).unwrap_or_default().iter() {
            if let Ok(text) = project.read_file(f) {
                if text.contains(&ns_decl) || text.contains(&format!("namespace='{ns}'")) {
                    return Some((f.clone(), text));
                }
            }
        }
    }
    // ② 全库搜索 namespace 声明（XML 与接口不同名的真实工程）
    let query = TextQuery {
        pattern: ns_decl.clone(),
        regex: false,
        case_sensitive: true,
        whole_word: false,
        include: vec!["**/*.xml".into()],
        exclude: vec![],
    };
    let found = project.search_text(&query, 20).ok()?;
    let mut last_path = String::new();
    for m in &found.matches {
        if m.location.path == last_path {
            continue; // 同文件多命中去重
        }
        last_path = m.location.path.clone();
        if let Ok(text) = project.read_file(&m.location.path) {
            if text.contains(&ns_decl) || text.contains(&format!("namespace='{ns}'")) {
                return Some((m.location.path.clone(), text));
            }
        }
    }
    None
}

/// provider 内可用的当前项目（多项目取包含该文档的一个）。
fn project_of(doc_path: &str) -> Option<Project> {
    let mut projects = host::projects().ok()?;
    let mut best_idx: Option<usize> = None;
    let mut best_len = 0usize;
    for (i, p) in projects.iter().enumerate() {
        if let Ok(root) = p.root() {
            let under = doc_path.starts_with(&root)
                && (doc_path.len() == root.len() || root.ends_with(['/', '\\']) || doc_path[root.len()..].starts_with(['/', '\\']));
            if under && root.len() >= best_len {
                best_len = root.len();
                best_idx = Some(i);
            }
        }
    }
    match best_idx {
        // 所在项目从 Vec 中取出（Project 非 Clone，移动语义）
        Some(i) => Some(projects.remove(i)),
        None => (!projects.is_empty()).then(|| projects.remove(0)),
    }
}

/// 行号槽图标。
pub fn line_markers(doc: &Document) -> Vec<LineMarker> {
    let is_xml = doc.language == "xml" || doc.path.to_lowercase().ends_with(".xml");
    let is_java = !is_xml && (doc.language == "java" || doc.path.to_lowercase().ends_with(".java"));
    if !is_xml && !is_java {
        return Vec::new();
    }
    let Some(project) = project_of(&doc.path) else { return Vec::new() };

    if is_xml {
        // XML 语句行 → Java 接口方法
        let Some((ns, stmt_ids)) = xml_statements(&doc.text) else { return Vec::new() };
        if ns.is_empty() {
            return Vec::new();
        }
        let Some((java_path, java_src)) = mapper_java_for(&ns, &project) else { return Vec::new() };
        let mut out = Vec::new();
        for full in stmt_ids {
            let short = full.rsplit('.').next().unwrap_or(&full).to_string();
            let Some(stmt_line) = line_of_stmt_id(&doc.text, &short) else { continue };
            let Some(method_line) = locate_method_line(&java_src, &short) else { continue };
            out.push(LineMarker {
                line: stmt_line,
                icon: Some(MARKER_ICON.into()),
                tooltip: format!("MyBatis TransQL: {short} → {java_path}"),
                target: Some(Location { path: java_path.clone(), range: Range { start: Position { line: method_line, character: 0 }, end: Position { line: method_line, character: 0 } } }),
            });
        }
        out
    } else {
        // Java 接口方法行 → XML 语句行
        let Some(interface) = interface_name_of(&doc.text) else { return Vec::new() };
        let package = doc
            .text
            .lines()
            .find_map(|l| l.trim().strip_prefix("package ").map(|r| r.trim_end_matches(';').to_string()))
            .unwrap_or_default();
        let ns = if package.is_empty() { interface.clone() } else { format!("{package}.{interface}") };
        let methods = interface_methods(&doc.text, &interface);
        if methods.is_empty() {
            return Vec::new();
        }
        let Some((xml_path, xml_text)) = mapper_xml_for(&ns, &project) else { return Vec::new() };
        let mut out = Vec::new();
        for (method, line) in methods {
            if let Some(stmt_line) = line_of_stmt_id(&xml_text, &method) {
                out.push(LineMarker {
                    line,
                    icon: Some(MARKER_ICON.into()),
                    tooltip: format!("MyBatis TransQL: {method} → {xml_path}"),
                    target: Some(Location { path: xml_path.clone(), range: Range { start: Position { line: stmt_line, character: 0 }, end: Position { line: stmt_line, character: 0 } } }),
                });
            }
        }
        out
    }
}

/// 转到定义（Ctrl/Cmd+点击）：光标在语句 id / 方法名上时返回同行槽图标同目标。
pub fn definition(doc: &Document, at: Position) -> Vec<Location> {
    line_markers(doc)
        .into_iter()
        .filter(|m| m.line == at.line)
        .filter_map(|m| m.target)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_stmt_lines_located() {
        let xml = "<mapper namespace=\"com.x.A\">\n  <select id=\"find\">SELECT 1</select>\n  <update id=\"upd\">UPDATE t SET a = 1</update>\n</mapper>";
        assert_eq!(line_of_stmt_id(xml, "find"), Some(1));
        assert_eq!(line_of_stmt_id(xml, "upd"), Some(2));
        assert_eq!(line_of_stmt_id(xml, "nope"), None);
    }

    #[test]
    fn xml_namespace_extracted() {
        let xml = "<mapper namespace=\"com.x.OrderMapper\">\n  <select id=\"a\">SELECT 1</select>\n</mapper>";
        let (ns, ids) = xml_statements(xml).unwrap();
        assert_eq!(ns, "com.x.OrderMapper");
        assert_eq!(ids, vec!["com.x.OrderMapper.a"]);
    }

    #[test]
    fn interface_name_with_extends_and_generics() {
        // MyBatis-Plus 真实形态：extends BaseMapper<T>（此前会把整段当接口名导致跳转失效）
        let java = "package com.x.mapper;\n\n@Mapper\npublic interface RefundApplyMapper extends BaseMapper<RefundApply> {\n    int selectRefundApply(Long id);\n}\n";
        assert_eq!(interface_name_of(java), Some("RefundApplyMapper".to_string()));
        // 同行注解
        let java2 = "@Mapper public interface UserMapper {\n    List<User> find();\n}\n";
        assert_eq!(interface_name_of(java2), Some("UserMapper".to_string()));
        // 非接口文件
        assert_eq!(interface_name_of("public class Impl implements X {\n}\n"), None);
    }

    #[test]
    fn interface_methods_scan_skips_annotations() {
        let java = concat!(
            "package com.x;\n",
            "public interface A extends BaseMapper<B> {\n",
            "    @Select(\"SELECT 1\")\n",
            "    int find(@Param(\"id\") Long id);\n",
            "    // comment\n",
            "    List<B> upd();\n",
            "}\n",
        );
        let methods = interface_methods(java, "A");
        assert_eq!(methods, vec![("find".to_string(), 3), ("upd".to_string(), 5)]);
    }

    #[test]
    fn method_line_located() {
        let java = "package com.x;\npublic interface A {\n    int find(Long id);\n    int upd(List<Bo> bs);\n}\n";
        assert_eq!(locate_method_line(java, "find"), Some(2));
        assert_eq!(locate_method_line(java, "upd"), Some(3));
        assert_eq!(locate_method_line(java, "nope"), None);
    }
}
