//! 实体索引构建：从 Wrapper 链上出现的类名精准回读实体源码（project.read）。

use std::collections::HashMap;

use crate::model::TableInfo;
use crate::names;
use openidea_plugin::host::Project;

/// 解析实体 Java 源码文本 → TableInfo（文本级：@TableName / 字段 / @TableField）。
pub fn parse_entity(src: &str, class_name: &str, settings: &names::TableNaming, decor: &names::TableDecor) -> TableInfo {
    let mut table_name: Option<String> = None;
    let mut columns: Vec<String> = Vec::new();

    // 换行扫描；注释行跳过
    let lines: Vec<&str> = src.lines().collect();
    let mut pending_field_annot = String::new();
    for line in lines {
        let t = line.trim();
        if t.starts_with("//") || t.starts_with("*") || t.starts_with("/*") {
            continue;
        }
        // @TableName("sys_user") / @TableName(value = "sys_user")
        if t.starts_with("@TableName") {
            if let Some(n) = extract_quoted(t) {
                table_name = Some(n);
            }
            continue;
        }
        // @TableField(exist = false) / @TableField("col") / @TableField(value = "col")
        if t.starts_with("@TableField") {
            if t.replace(' ', "").contains("exist=false") {
                pending_field_annot = "SKIP".into();
            } else if let Some(c) = extract_quoted(t) {
                pending_field_annot = c;
            } else {
                pending_field_annot = String::new();
            }
            continue;
        }
        if t.starts_with("@TableId") {
            // 下一行的主键字段按普通解析（不带显式列名时）
            continue;
        }
        // 字段：private String userName; / private Long id
        if let Some(field) = parse_field_line(t) {
            match pending_field_annot.as_str() {
                "SKIP" => {}
                col if !col.is_empty() => columns.push(col.to_string()),
                _ => columns.push(names::property_to_column(&field)),
            }
            pending_field_annot.clear();
            continue;
        }
        if t.starts_with('@') {
            // 其他注解（@Data/@Getter…）：清 pending（注解不跨行跨字段，多注解简单容忍）
            if !matches!(t, "@TableField" | "@TableName" | "@TableId") {
                // 连续注解保留最后一个 TableField；其它注解不影响
                if !t.starts_with("@TableField") && !t.contains("TableField") {
                    // 保持 pending
                }
            }
            continue;
        }
    }

    let table_name = table_name.unwrap_or_else(|| names::infer_table_name(class_name, *settings, decor));
    TableInfo { entity_class_name: class_name.to_string(), table_name, columns }
}

/// 取注解内首个引号字符串。
fn extract_quoted(s: &str) -> Option<String> {
    let start = s.find('"')?;
    let rest = &s[start + 1..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// `private String userName;` → `userName`。
fn parse_field_line(line: &str) -> Option<String> {
    let mut segs = line.split_whitespace();
    let vis = segs.next()?;
    if vis != "private" {
        return None;
    }
    let mut rest = segs;
    let mut ty = rest.next()?;
    // 泛型：List<String> xxx —— 词法会拆出 List<String>；粗滤 < > 即可
    if ty.chars().next().is_some_and(|c| c == '<') {
        return None;
    }
    if ty == "static" || ty == "final" || ty == "transient" || ty == "volatile" {
        ty = rest.next()?;
        if ty == "final" {
            ty = rest.next()?;
        }
    }
    if !ty.chars().all(|c| c.is_alphanumeric() || c == '<' || c == '>' || c == '_' || c == '$' || c == '.') {
        return None;
    }
    let field = rest.next()?;
    let field = field.trim_end_matches(';').trim();
    if field.is_empty() || !field.chars().next().is_some_and(|c| c.is_lowercase() || c == '_') {
        return None;
    }
    if field.chars().any(|c| c == '(' || c == ')' || c == '=') {
        return None;
    }
    Some(field.to_string())
}

/// 为一组类名构建实体索引：每类 find_files 精准定位源码（≤ 上限）。
pub fn build_entity_index(
    project: Option<&Project>,
    class_names: &[String],
    settings: &names::TableNaming,
    decor: &names::TableDecor,
) -> HashMap<String, TableInfo> {
    let mut map = HashMap::new();
    let Some(project) = project else { return map };
    for name in class_names.iter().take(8) {
        if map.contains_key(name) {
            continue;
        }
        let glob = format!("**/{}.java", name);
        let files = match project.find_files(&glob, 3) {
            Ok(f) => f,
            Err(_) => vec![],
        };
        for f in files.iter().take(1) {
            if let Ok(text) = project.read_file(f) {
                let info = parse_entity(&text, name, settings, decor);
                // 类名声明核对（同名内部类/无关文件误命中时保持空列，错误概率低且无害）
                if !text.contains(&format!("class {}", name)) {
                    map.insert(name.clone(), TableInfo { entity_class_name: name.clone(), table_name: names::infer_table_name(name, *settings, decor), columns: vec![] });
                    continue;
                }
                map.insert(name.clone(), info);
                break;
            }
        }
        if !map.contains_key(name) {
            map.insert(
                name.clone(),
                TableInfo {
                    entity_class_name: name.clone(),
                    table_name: names::infer_table_name(name, *settings, decor),
                    columns: vec![],
                },
            );
        }
    }
    map
}

/// 收集 Wrapper 链上引用的全部实体类名（lambda 引用与链根泛型）。
pub fn referenced_entities(previews: &[crate::java::chain::WrapperPreview]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in previews {
        let stmt_meta = match &p.statement {
            crate::model::SqlStatement::Select(s) => s.table.entity_class_name.clone(),
            crate::model::SqlStatement::Update(s) => s.table.entity_class_name.clone(),
            crate::model::SqlStatement::Delete(s) => s.table.entity_class_name.clone(),
        };
        if !stmt_meta.is_empty() && stmt_meta != "?" && !out.contains(&stmt_meta) {
            out.push(stmt_meta);
        }
    }
    out
}

/// 解析类源码 → 字段名 → 字段类型文本（文本级；供检查规则 4 的类型索引）。
/// `private Integer status;` → {"status": "Integer"}。
pub fn parse_class_field_types(src: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in src.lines() {
        let t = line.trim();
        if t.starts_with("//") || t.starts_with("*") || t.starts_with("/*") || !t.starts_with("private") {
            continue;
        }
        let mut segs = t.split_whitespace();
        let _vis = segs.next();
        let mut ty = segs.next().unwrap_or("").to_string();
        if matches!(ty.as_str(), "static" | "final" | "transient" | "volatile") {
            ty = segs.next().unwrap_or_default().to_string();
            if ty == "final" {
                ty = segs.next().unwrap_or_default().to_string();
            }
        }
        if ty.is_empty() || !ty.chars().all(|c| c.is_alphanumeric() || c == '<' || c == '>' || c == '_' || c == '$' || c == '.') {
            continue;
        }
        // 取类型后的标识符为字段名
        if let Some(field) = segs.next() {
            let field = field.trim_end_matches(';').trim();
            if !field.is_empty() && field.chars().next().is_some_and(|c| c.is_lowercase() || c == '_')
                && !field.chars().any(|c| c == '(' || c == ')' || c == '=')
            {
                out.insert(field.to_string(), ty.rsplit('.').next().unwrap_or(&ty).to_string());
            }
        }
    }
    out
}

/// 按类简单名回读源码并构建字段类型表（find_files 上限与 entity 索引同纪律）。
pub fn build_type_index_for(project: Option<&Project>, class_names: &[String]) -> HashMap<String, HashMap<String, String>> {
    let mut out: HashMap<String, HashMap<String, String>> = HashMap::new();
    let Some(project) = project else { return out };
    for name in class_names.iter().take(8) {
        if out.contains_key(name) {
            continue;
        }
        let glob = format!("**/{}.java", name);
        let files = project.find_files(&glob, 3).unwrap_or_default();
        for f in files.iter().take(1) {
            if let Ok(text) = project.read_file(f) {
                if text.contains(&format!("class {}", name)) {
                    out.insert(name.clone(), parse_class_field_types(&text));
                    break;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_entity_annotations() {
        let src = r#"
package com.xx;
@TableName("sys_user")
public class User {
    @TableId
    private Long id;
    private String userName;
    @TableField("dept")
    private Long deptId;
    @TableField(exist = false)
    private String temp;
}
"#;
        let info = parse_entity(src, "User", &names::TableNaming::Snake, &names::TableDecor::default());
        assert_eq!(info.table_name, "sys_user");
        assert_eq!(info.columns, vec!["id", "user_name", "dept"]);
    }

    #[test]
    fn parse_entity_no_annotation() {
        let src = "public class BikeDeviceInfoEntity {\n    private String bikeCode;\n}";
        let info = parse_entity(src, "BikeDeviceInfoEntity", &names::TableNaming::Snake, &names::TableDecor::default());
        assert_eq!(info.table_name, "bike_device_info_entity");
        assert_eq!(info.columns, vec!["bike_code"]);
    }
}
