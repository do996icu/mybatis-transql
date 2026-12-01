//! 通用命名转换：camel ⇄ snake、表名修饰链。
//!
//! 命名语义与 MyBatis-Plus 官方 `StringUtils.camelToUnderline` 一致：
//! 表名推断与修饰链：
//!  - 实体类名 → 表名：默认 snake_case（`BikeDeviceInfoEntity → bike_device_info_entity`）；
//!    可配置保留驼峰（首字母小写）；可配置去 Entity/DO/PO 等后缀与加前/后缀修饰
//!  - 属性名 → 列名：`userName → user_name`（连续大写按整体处理：`httpURL → http_url`）
//!  - lambda 列引用：`User::getUserName → user_name`（先剥 get 前缀，同上再 snake 化）

/// 驼峰转下划线：大写字母前插入 `_` 再转小写（首位不移）。连续大写视为一个段。
pub fn camel_to_snake(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let prev = i.checked_sub(1).map(|p| chars[p]);
            let next = chars.get(i + 1).copied();
            let prev_lower_or_digit =
                prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit());
            let prev_upper = prev.is_some_and(|p| p.is_ascii_uppercase());
            let next_lower = next.is_some_and(|n| n.is_ascii_lowercase());
            // `userName` → user_name；`HTTPUrl` → http_url（大写段中最后一个大写、后随小写，段尾先断开）
            if (prev_lower_or_digit || (prev_upper && next_lower)) && i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// 下划线转小驼峰（snake_case → camelCase）：`user_name → userName`。
pub fn snake_to_camel(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut upper_next = false;
    for c in input.chars() {
        if c == '_' {
            upper_next = true;
        } else if upper_next {
            out.extend(c.to_uppercase());
            upper_next = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// 表名推断策略。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TableNaming {
    /// 驼峰转下划线（默认，对齐 MP `map-underscore-to-camel-case` 习惯）。
    Snake,
    /// 保留驼峰，仅首字母小写。
    Camel,
}

/// 表名修饰配置（对应参考插件 Settings 的四个表名配置）。
#[derive(Clone, Debug, Default)]
pub struct TableDecor {
    /// 移除的实体类名后缀（;分隔）：Entity、DO、PO、VO…推断表名前先剥掉，默认空。
    pub strip_suffixes: String,
    /// 添加表前缀（单值）。
    pub add_prefix: String,
    /// 添加表后缀（单值）。
    pub add_suffix: String,
}

impl TableDecor {
    fn strip_list(&self) -> Vec<&str> {
        self.strip_suffixes
            .split(';')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect()
    }
}

/// 实体类名（简单名）→ 推断表名。
///
/// 修饰链：`最终表名 = 前缀 + 去后缀(类名) 按策略命名化 + 后缀`
/// （去后缀作用于命名前：先剥类名后缀再命名）。
pub fn infer_table_name(class_name: &str, naming: TableNaming, decor: &TableDecor) -> String {
    let mut name = class_name;
    for suffix in decor.strip_list() {
        if let Some(stripped) = name.strip_suffix(suffix) {
            if !stripped.is_empty() {
                name = stripped;
                break;
            }
        }
    }
    let base = match naming {
        TableNaming::Snake => camel_to_snake(name),
        TableNaming::Camel => {
            let mut cs = name.chars();
            match cs.next() {
                Some(f) => f.to_lowercase().collect::<String>() + cs.as_str(),
                None => String::new(),
            }
        }
    };
    if base.is_empty() {
        return class_name.to_string();
    }
    format!("{}{}{}", decor.add_prefix, base, decor.add_suffix)
}

/// lambda getter（`getUserName` / `isDeleted`）→ 属性名（`userName` / `deleted`）。
/// 非 getter 形态原样返回。
pub fn getter_to_property(getter: &str) -> &str {
    let p = getter.trim();
    let start_upper = |s: &str| s.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    if let Some(rest) = p.strip_prefix("get") {
        if !rest.is_empty() && start_upper(rest) {
            return rest;
        }
    }
    if let Some(rest) = p.strip_prefix("is") {
        if !rest.is_empty() && start_upper(rest) {
            return rest;
        }
    }
    p
}

/// 属性行（`GetUserName` / `userName`）→ SQL 列名（snake_case）；已是 snake 原样保留。
pub fn property_to_column(property: &str) -> String {
    let first_lower = match property.chars().next() {
        Some(f) => f.to_lowercase().collect::<String>(),
        None => return String::new(),
    };
    camel_to_snake(&(first_lower + &property[1..]))
}

/// 类名 → 实体显示名（去包名）。
pub fn simple_class_name(fqcn: &str) -> &str {
    fqcn.rsplit('.').next().unwrap_or(fqcn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snake() {
        assert_eq!(camel_to_snake("BikeDeviceInfoEntity"), "bike_device_info_entity");
        assert_eq!(camel_to_snake("userName"), "user_name");
        assert_eq!(camel_to_snake("HTTPUrl"), "http_url");
        assert_eq!(camel_to_snake("orderNo1"), "order_no1");
        assert_eq!(camel_to_snake("already_snake"), "already_snake");
    }

    #[test]
    fn camel() {
        assert_eq!(snake_to_camel("user_name"), "userName");
        assert_eq!(snake_to_camel("del_flag"), "delFlag");
    }

    #[test]
    fn table_infer() {
        let plain = TableDecor::default();
        assert_eq!(infer_table_name("UserEntity", TableNaming::Snake, &plain), "user_entity");
        let mut decor = TableDecor::default();
        decor.strip_suffixes = "Entity;DO;PO".into();
        decor.add_prefix = "t_".into();
        assert_eq!(infer_table_name("UserEntity", TableNaming::Snake, &decor), "t_user");
        assert_eq!(infer_table_name("User", TableNaming::Camel, &TableDecor::default()), "user");
    }

    #[test]
    fn getter() {
        assert_eq!(getter_to_property("getUserName"), "UserName");
        assert_eq!(getter_to_property("isAdmin"), "Admin");
        assert_eq!(getter_to_property("custom_expr"), "custom_expr");
        assert_eq!(property_to_column("UserName"), "user_name");
        assert_eq!(property_to_column("delFlag"), "del_flag");
    }
}
