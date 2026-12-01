//! SQL 日志还原：`Preparing:` + `Parameters:` → 可执行 SQL。
//!
//! 解析规则（MyBatis 标准日志）：
//! - `Preparing: SELECT ... ? ... ?`（可连续多行）
//! - `Parameters: a(String), 1(Integer), null, 1.5(Double), 2026-01-01 00:00:00.0(Timestamp)`
//! - 类型标注决定回填形态：字符串/日期时间加单引号并转义，数字/布尔原样，null → NULL

#[derive(Clone, Debug, Default)]
pub struct RestoredSql {
    pub sql: String,
    /// 未匹配到的 `?` 数（参数行缺失/不足）
    pub unfilled: usize,
    /// 时间戳等类型原样
    pub source_lines: usize,
}

/// 解析一段日志文本，返回所有能还原的语句。
/// 也支持「原生 SQL（含 ?）+ 每行一个值」的粘贴形态。
pub fn restore_log(text: &str) -> Vec<RestoredSql> {
    let mut out = Vec::new();
    // 1) MyBatis 日志对
    for block in split_preparing_blocks(text) {
        if let Some(r) = restore_block(&block) {
            out.push(r);
        }
    }
    if !out.is_empty() {
        return out;
    }
    // 2) 兜底：`?` 与逗号/换行分隔值清单（用户手贴）
    let lines: Vec<&str> = text.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    if lines.len() >= 2 {
        let sql = lines[0];
        let n = sql.matches('?').count();
        if n > 0 && n + 1 == lines.len() {
            let values: Vec<String> = lines[1..].iter().map(|l| normalize_value(l.trim())).collect();
            if let Some(filled) = fill_params(sql, &values) {
                out.push(RestoredSql { sql: filled, unfilled: 0, source_lines: lines.len() });
            }
        }
    }
    out
}

struct PreparingBlock {
    sql: String,
    params_line: Option<String>,
}

/// 按 `Preparing:` 分块（行内匹配，容忍 `==>  ` 等日志前缀；参数行及续行聚合）。
fn split_preparing_blocks(text: &str) -> Vec<PreparingBlock> {
    let mut blocks = Vec::new();
    let mut current: Option<PreparingBlock> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(sql) = find_marker(t, "preparing:") {
            if let Some(b) = current.take() {
                blocks.push(b);
            }
            current = Some(PreparingBlock { sql: sql.trim().to_string(), params_line: None });
        } else if let Some(p) = find_marker(t, "parameters:") {
            if let Some(b) = current.as_mut() {
                if b.params_line.is_none() {
                    b.params_line = Some(p.trim().to_string());
                } else {
                    let prev = b.params_line.take().unwrap();
                    b.params_line = Some(format!("{} {}", prev, p.trim()));
                }
            }
        } else if t.starts_with("<==") || t.eq_ignore_ascii_case("closed") {
            // 结果行（Total/Row）忽略
        } else if let Some(b) = current.as_mut() {
            if b.params_line.is_some() {
                // 参数续行
                let prev = b.params_line.take().unwrap();
                b.params_line = Some(format!("{} {}", prev, t));
            } else if !b.sql.contains('?') || looks_like_sql_continuation(t) {
                b.sql.push(' ');
                b.sql.push_str(t);
            } else {
                b.sql.push(' ');
                b.sql.push_str(t);
            }
        }
    }
    if let Some(b) = current.take() {
        blocks.push(b);
    }
    blocks
}

/// 行内查找 `marker:`（大小写不敏感），返回其后文本；要求前缀是日志噪音或行首。
fn find_marker(line: &str, marker: &str) -> Option<String> {
    let lower = line.to_lowercase();
    let idx = lower.find(marker)?;
    let after = &line[idx + marker.len()..];
    // 跳过紧随的 `==>` / `-` 输出符号
    let after = after.trim_start();
    let after = after.strip_prefix("==>").unwrap_or(after).trim();
    let after = after.strip_prefix('-').unwrap_or(after).trim();
    Some(after.to_string())
}

/// 续行启发：后半行以 SQL 词开头且无 `=`/参数括号（弱启发，主要接住折行）。
fn looks_like_sql_continuation(t: &str) -> bool {
    !t.contains(':') && !t.contains('(')
}

fn restore_block(b: &PreparingBlock) -> Option<RestoredSql> {
    if b.sql.is_empty() {
        return None;
    }
    let n = b.sql.matches('?').count();
    match &b.params_line {
        Some(p) => {
            let values = parse_parameters(p);
            let mut unfilled = 0;
            let values: Vec<String> = values
                .into_iter()
                .chain(std::iter::repeat_with(|| "?".to_string()))
                .take(n)
                .map(|v| if v == "?" { unfilled += 1; v } else { v })
                .collect();
            let sql = replace_question_marks(&b.sql, &values)?;
            Some(RestoredSql { sql, unfilled, source_lines: 2 })
        }
        None => {
            if n == 0 {
                Some(RestoredSql { sql: b.sql.clone(), unfilled: 0, source_lines: 1 })
            } else {
                // 只有 Preparing 无 Parameters（TRACE 未开）
                Some(RestoredSql { sql: b.sql.clone(), unfilled: n, source_lines: 1 })
            }
        }
    }
}

/// `a(String), 1(Integer), null, x(Timestamp)` → 参数值列表（按 `?` 序）。
fn parse_parameters(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    // 以 `), ` 分割（值内可能含逗号，但类型标注后的逗号是安全边界）
    let chars: Vec<char> = line.chars().collect();
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '(' => {
                cur.push(c);
            }
            ')' => {
                cur.push(c);
                // `(T)` 后跟 `,` 或结尾 → 分项
                if i + 1 >= chars.len() || chars[i + 1] == ',' {
                    items.push(cur.trim().to_string());
                    cur.clear();
                    i += 2; // 跳过 ", "
                    continue;
                }
            }
            _ => cur.push(c),
        }
        i += 1;
    }
    if !cur.trim().is_empty() {
        items.push(cur.trim().to_string());
    }
    for item in items {
        out.push(normalize_value(&item));
    }
    out
}

/// 单个参数项 → SQL 字面量。
/// 形态：`xxx(String)` / `xxx(Integer)` / `null` / `xxx(Timestamp)` / 裸值。
pub fn normalize_value(item: &str) -> String {
    let t = item.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("null") {
        return "NULL".to_string();
    }
    if let Some(close) = t.rfind(')') {
        if let Some(open) = t[..close].rfind('(') {
            let ty = t[open + 1..close].trim().to_ascii_lowercase();
            let mut val = t[..open].trim().to_string();
            if ty.contains("string") {
                if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                    val = val[1..val.len() - 1].to_string();
                }
                return format!("'{}'", val.replace('\'', "''"));
            }
            if ty.contains("timestamp") || ty.contains("date") || ty.contains("time") {
                if !(val.starts_with('\'') && val.ends_with('\'')) {
                    return format!("'{}'", val);
                }
                return val.clone();
            }
            // Integer/Long/Double/Float/Boolean/BigDecimal → 原样
            if val.parse::<f64>().is_ok() || val.eq_ignore_ascii_case("true") || val.eq_ignore_ascii_case("false") {
                return val.clone();
            }
            // 非数值（枚举名等）→ 引号（保守）
            return format!("'{}'", val.replace('\'', "''"));
        }
    }
    // 无类型标注
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") {
        return t.to_ascii_lowercase();
    }
    if t.parse::<f64>().is_ok() {
        return t.to_string();
    }
    format!("'{}'", t.replace('\'', "''"))
}

/// `?` 顺序替换（值数量不足时保留 `?`）。
fn replace_question_marks(sql: &str, values: &[String]) -> Option<String> {
    if sql.matches('?').count() < values.len() {
        return None; // 参数比占位多 → 视为脏数据
    }
    let mut out = String::with_capacity(sql.len() + values.iter().map(|v| v.len()).sum::<usize>());
    let mut vi = 0usize;
    for c in sql.chars() {
        if c == '?' && vi < values.len() {
            out.push_str(&values[vi]);
            vi += 1;
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn fill_params(sql: &str, values: &[String]) -> Option<String> {
    replace_question_marks(sql, values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_pair() {
        let log = r#"
            org.apache.ibatis.logging ... - ==>  Preparing: SELECT * FROM user WHERE name = ? AND age > ? AND dept_id IS NULL
            org.apache.ibatis.logging ... - ==> Parameters: Tom(String), 18(Integer), null
        "#;
        let out = restore_log(log);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].sql,
            "SELECT * FROM user WHERE name = 'Tom' AND age > 18 AND dept_id IS NULL"
        );
        assert_eq!(out[0].unfilled, 0);
    }

    #[test]
    fn timestamp_and_escape() {
        let log = "Preparing: INSERT INTO t (name, ts) VALUES (?, ?)\nParameters: O'Brien(String), 2026-01-01 10:00:00.0(Timestamp)";
        let out = restore_log(log);
        assert_eq!(out[0].sql, "INSERT INTO t (name, ts) VALUES ('O''Brien', '2026-01-01 10:00:00.0')");
    }

    #[test]
    fn multiple_statements() {
        let log = "Preparing: SELECT 1 FROM a WHERE x = ?\nParameters: 1(Integer)\nPreparing: SELECT 2 FROM b\n";
        let out = restore_log(log);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].sql, "SELECT 1 FROM a WHERE x = 1");
        assert_eq!(out[1].sql, "SELECT 2 FROM b");
    }

    #[test]
    fn preparing_without_parameters() {
        let out = restore_log("Preparing: SELECT * FROM t WHERE a = ? AND b = ?");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].unfilled, 2);
        assert!(out[0].sql.contains('?'));
    }

    #[test]
    fn raw_sql_with_values_fallback() {
        let out = restore_log("SELECT * FROM t WHERE a = ? AND b = ?\nTom\n18");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].sql, "SELECT * FROM t WHERE a = 'Tom' AND b = 18");
    }

    #[test]
    fn param_line_wrapping() {
        let log = "Preparing: SELECT * FROM t WHERE id IN (?, ?, ?)\nParameters: 1(Integer), 2(Integer),\n 3(Integer)";
        let out = restore_log(log);
        assert_eq!(out[0].sql, "SELECT * FROM t WHERE id IN (1, 2, 3)");
    }
}
