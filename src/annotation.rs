//! Mapper 接口注解 SQL 提取：`@Select` / `@Update` / `@Delete` / `@Insert` 注解
//! （含 `<script>` 动态标签形态），统一转为 XML 语句文档交由 xml 渲染管线。
//!
//! 形态（官方语法）：
//!  1. 纯串：`@Select("SELECT * FROM user WHERE id = #{id}")`
//!  2. 数组：`@Select({"<script>", "SELECT ...", "<if test='...'>", ..., "</script>"})`
//!     —— 数组元素按顺序拼成一个 XML 文档，`<script>` 根等价 XML 语句元素
//!  3. JDK 文本块：`@Select("""...""" )`（Java 15+，较少见于注解 SQL）

use crate::xml::parse::parse_document;
use crate::xml::XmlElement;

/// 注解 SQL 语句（提取产物）。
#[derive(Clone, Debug)]
pub struct AnnoStmt {
    /// 方法名（展示用）
    pub method: String,
    /// 语句类型：SELECT / UPDATE / DELETE / INSERT
    pub kind: &'static str,
    /// 注解内容（已拼合）
    pub body: String,
    /// 是否为 <script> 动态形态
    pub dynamic: bool,
    /// 注解在源文件中的起始行（0-based；面板定位用）
    pub line: usize,
}

/// 提取一个 Java 源文件中的全部注解 SQL 语句。
/// 文本级扫描：`@Select(` 后跟字符串字面量序列（`"..."` 或 `{` 数组包裹），直到收尾 `)`。
pub fn extract_anno_statements(src: &str) -> Vec<AnnoStmt> {
    let mut out = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    // char 索引 → 字节偏移映射：method_after 需要按字节切片 &str，
    // 非注解内容含多字节字符（如中文注释）时两种偏移不一致，必须换算。
    let mut byte_at: Vec<usize> = Vec::with_capacity(chars.len() + 1);
    byte_at.push(0);
    let mut acc = 0usize;
    for c in &chars {
        acc += c.len_utf8();
        byte_at.push(acc);
    }
    let mut i = 0usize;
    let n = chars.len();
    while i < n {
        // 找注解 @Select / @Update / @Delete / @Insert / @SelectProvider 等
        if chars[i] != '@' {
            i += 1;
            continue;
        }
        let rest: String = chars[i + 1..(i + 15).min(n)].iter().collect();
        let (kind, mlen): (&'static str, usize) = if rest.starts_with("Select") {
            ("SELECT", 7)
        } else if rest.starts_with("Update") {
            ("UPDATE", 7)
        } else if rest.starts_with("Delete") {
            ("DELETE", 7)
        } else if rest.starts_with("Insert") {
            ("INSERT", 7)
        } else {
            i += 1;
            continue;
        };
        let anno_line = chars[..i].iter().filter(|c| **c == '\n').count();
        // @Select 后必须紧跟 (
        let mut j = i + mlen;
        while j < n && chars[j].is_whitespace() {
            j += 1;
        }
        if j >= n || chars[j] != '(' {
            i += mlen;
            continue;
        }
        j += 1;
        // 收集字符串字面量序列（可跨 {"..", ".."} 数组；忽略空白/逗号/花括号）
        let mut parts: Vec<String> = Vec::new();
        let mut closed = false;
        while j < n {
            let c = chars[j];
            if c.is_whitespace() || c == ',' || c == '{' || c == '}' {
                j += 1;
                continue;
            }
            if c == ')' {
                closed = true;
                j += 1;
                break;
            }
            if c == '"' {
                // 供参：下一个字符也是 " → 文本块 """ 起始（JDK15+）
                if j + 1 < n && chars[j + 1] == '"' && j + 2 < n && chars[j + 2] == '"' {
                    // 文本块：扫描到 """结束
                    let mut k = j + 3;
                    let mut body = String::new();
                    while k + 2 < n {
                        if chars[k] == '"' && chars[k + 1] == '"' && chars[k + 2] == '"' {
                            break;
                        }
                        body.push(chars[k]);
                        k += 1;
                    }
                    parts.push(body);
                    j = (k + 3).min(n);
                    continue;
                }
                // 普通字符串：反斜杠转义处理
                let mut k = j + 1;
                let mut body = String::new();
                while k < n {
                    if chars[k] == '\\' && k + 1 < n {
                        // 注解 SQL 里常见 \" 转义；保留转义的引号语义
                        body.push(chars[k + 1]);
                        k += 2;
                        continue;
                    }
                    if chars[k] == '"' {
                        break;
                    }
                    body.push(chars[k]);
                    k += 1;
                }
                parts.push(body);
                j = (k + 1).min(n);
                continue;
            }
            // 其他内容（如 lambda / 常量引用）：不支持，放弃该注解
            parts.clear();
            break;
        }
        if closed && !parts.is_empty() {
            // 对齐 MyBatis：注解数组元素以空格连接
            // （MapperAnnotationBuilder#buildSqlFragmentFromStrings：逐元素 append 后补空格再 trim）
            let body = parts.join(" ");
            // 方法名：注解所在行之后的第一个方法签名行（文本级近似）
            let method = method_after(src, byte_at[i]);
            let dynamic = body.contains('<');
            out.push(AnnoStmt { method, kind, body, dynamic, line: anno_line });
        }
        i = j.max(i + 1);
    }
    out
}

/// 注解后首个 `xxx(` 方法名（简单近似：跳过修饰符/返回类型）。
fn method_after(src: &str, from: usize) -> String {
    let rest = &src[from..];
    let mut found = String::new();
    for line in rest.split('\n').take(12) {
        let t = line.trim();
        if t.is_empty() || t.starts_with('@') || t.starts_with("//") || t.starts_with('*') {
            continue;
        }
        // 形如 "List<User> listUser(@Param(..));"：取标识符序列中最后一个带 ( 的词
        let idents: Vec<&str> = t
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .filter(|s| !s.is_empty())
            .collect();
        // 找 ( 前最近标识符
        if let Some(p) = t.find('(') {
            let before = &t[..p];
            let name = before
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .filter(|s| !s.is_empty())
                .next_back()
                .unwrap_or("");
            // 过滤注解名与返回声明词；方法名要求首字母小写（驼峰方法惯例）
            let is_anno_or_type = matches!(name, "Select" | "Update" | "Delete" | "Insert" | "List" | "User" | "int" | "long" | "Long" | "String" | "void")
                || name.chars().next().is_some_and(|c| c.is_uppercase());
            if !name.is_empty() && !is_anno_or_type {
                found = name.to_string();
                break;
            }
        }
        let _ = idents;
    }
    found
}

/// 注解语句 → XML 元素（供渲染管线复用）。
/// `<script>` 形态：解析后解包 script 根（子节点直接是动态标签/文本序列）；
/// 无包裹形态：返回虚拟根（顶层子序列）。
/// 纯 SQL：包装为虚拟根 + 文本节点（#{} 占位走 replace_tokens）。
pub fn anno_to_element(anno: &AnnoStmt) -> Result<XmlElement, String> {
    let body = anno.body.trim().to_string();
    if anno.dynamic {
        let doc = parse_document(&body)?;
        // 单一顶层元素且名为 script → 解包（渲染器直接吃它的 children）
        let elmts: Vec<&XmlElement> = doc.child_elements().collect();
        if elmts.len() == 1 && elmts[0].name == "script" {
            return Ok(elmts[0].clone());
        }
        Ok(doc)
    } else {
        let mut el = XmlElement { name: "__anno_root".into(), attrs: vec![], children: vec![] };
        el.children.push(crate::xml::XmlNode::Text(format!(" {} ", body)));
        Ok(el)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_string_select() {
        let src = r#"
public interface UserMapper {
    @Select("SELECT * FROM user WHERE id = #{id}")
    User selectById(Long id);
}
"#;
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 1);
        assert_eq!(annos[0].kind, "SELECT");
        assert!(!annos[0].dynamic);
        assert_eq!(annos[0].method, "selectById");
        assert_eq!(annos[0].line, 2); // 0-based：前有 2 个换行
    }

    #[test]
    fn script_array_dynamic() {
        let src = r#"
public interface UserMapper {
    @Select({
        "<script>",
        "SELECT * FROM user",
        "<where>",
        "<if test='name != null'>",
        "AND name = #{name}",
        "</if>",
        "</where>",
        "</script>"
    })
    List<User> listUser(@Param("name") String name);
}
"#;
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 1);
        assert!(annos[0].dynamic);
        assert_eq!(annos[0].method, "listUser");
        // 拼合后可解析：动态形态根为 script（含 where/if）
        let el = anno_to_element(&annos[0]).unwrap();
        assert_eq!(el.name, "script");
        let mut wheres = Vec::new();
        el.find_all("where", &mut wheres);
        assert_eq!(wheres.len(), 1);
    }

    #[test]
    fn update_and_delete() {
        let src = r#"
@Update("UPDATE user SET name = #{name} WHERE id = #{id}")
int updateUser(User u);

@Delete("DELETE FROM user WHERE id = #{id}")
int deleteUser(Long id);
"#;
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 2);
        assert_eq!(annos[0].kind, "UPDATE");
        assert_eq!(annos[1].kind, "DELETE");
    }

    #[test]
    fn params_placeholder_extraction() {
        // 动态形态渲染走 xml::render 前的 #{name} 处理（本测试固定拼合后的占位）
        let src = "@Select(\"SELECT * FROM user WHERE name = #{name} AND age = #{age}\")\nUser find(@Param(\"name\") String name, @Param(\"age\") Integer age);";
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 1);
        assert!(annos[0].body.contains("#{name}"));
        assert!(annos[0].body.contains("#{age}"));
    }

    #[test]
    fn text_block_java15() {
        let src = "@Select(\"\"\"\nSELECT * FROM user WHERE id = #{id}\n\"\"\")\nUser byId(Long id);";
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 1);
        assert!(annos[0].body.contains("SELECT * FROM user"), "{}", annos[0].body);
    }

    #[test]
    fn ignores_non_sql_annotations() {
        let src = "public class A {\n    @Override\n    public String toString() { return \"a\"; }\n}";
        let annos = extract_anno_statements(src);
        assert!(annos.is_empty());
    }

    #[test]
    fn script_foreach_render() {
        // <script> 内 foreach：走 xml::render 全链路
        let src = concat!(
            "@Select({\"<script>\", \"SELECT * FROM user WHERE id IN\", ",
            "\"<foreach collection='ids' item='i' open='(' separator=',' close=')'>\", ",
            "\"#{i}\", \"</foreach>\", \"</script>\"})\n",
            "List<User> byIds(@Param(\"ids\") List<Long> ids);"
        );
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 1);
        let el = anno_to_element(&annos[0]).unwrap();
        // 解包后根即 script（或虚拟根含 foreach）
        assert_eq!(el.name, "script");
        let mut found = Vec::new();
        el.find_all("foreach", &mut found);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn chinese_comment_before_annotation_no_panic() {
        // 维护者复现（PR #447 评审）：注解上方中文注释 + 纯串注解 + 方法签名。
        // 曾因 char 索引被当字节偏移切片 &str 而 panic
        // （`byte index .. is not a char boundary`），Preview / Check 两个入口同源。
        let src = concat!(
            "package demo;\n",
            "public interface UserMapper {\n",
            " // 中文\n",
            "    @Select(\"SELECT id FROM users\")\n",
            "    java.util.List<User> find();\n",
            "}\n",
        );
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 1);
        assert_eq!(annos[0].kind, "SELECT");
        assert_eq!(annos[0].method, "find");
        assert!(annos[0].body.contains("SELECT id FROM users"));
    }

    #[test]
    fn unicode_in_annotation_sql_preserved() {
        // SQL 字符串本身含中文（多字节）时提取保真，方法名仍正确
        let src = "@Select(\"SELECT 名 FROM 用户表 WHERE id = #{id}\")\nUser byId(Long id);";
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 1);
        assert_eq!(annos[0].method, "byId");
        assert!(annos[0].body.contains("SELECT 名 FROM 用户表"));
        assert!(annos[0].body.contains("#{id}"));
    }

    #[test]
    fn array_elements_joined_with_space() {
        // 对齐 MyBatis：数组元素以空格连接，不得拼成 `SELECT idFROM users`
        let src = "@Select({\"SELECT id\", \"FROM users\"})\nList<User> find();";
        let annos = extract_anno_statements(src);
        assert_eq!(annos.len(), 1);
        assert_eq!(annos[0].body, "SELECT id FROM users");
        assert_eq!(annos[0].method, "find");
        // 纯 SQL 数组形态渲染链路（anno_to_element → render_nodes）
        let el = anno_to_element(&annos[0]).unwrap();
        let mapper = crate::xml::Mapper { fragments: std::collections::HashMap::new() };
        let r = crate::xml::render_nodes(&el.children, &mapper, &crate::xml::RenderCtx::default());
        assert!(r.sql.contains("SELECT id FROM users"), "sql: {}", r.sql);
    }
}
