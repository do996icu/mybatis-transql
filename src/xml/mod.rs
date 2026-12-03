//! MyBatis XML 动态 SQL 渲染（if / choose / where / set / foreach / bind / trim / include）。
//!
//! 文本级 OGNL：`test` 无法静态定值时**默认渲染**（静态预览
//! 不等于运行结果，动态条件由面板勾选），引用的属性名收集为开关项。

pub mod parse;

use std::collections::HashMap;

use crate::i18n::{Lang, tr};

pub use parse::{parse_document, XmlElement, XmlNode};

/// 渲染开关与参数回填选项。
pub struct RenderCtx<'a> {
    /// 动态条件启用集合（if/when 的渲染顺序号 f1、f2…；None=全部默认渲染）
    pub enabled: Option<&'a std::collections::HashSet<String>>,
    /// foreach 每个集合默认展开的项数
    pub foreach_items: usize,
    /// 递归深度护栏（include）
    pub depth: usize,
    /// 警告/说明文案语言
    pub lang: Lang,
}

impl<'a> Default for RenderCtx<'a> {
    fn default() -> Self {
        Self { enabled: None, foreach_items: 2, depth: 0, lang: Lang::default() }
    }
}

/// 渲染产物（单条语句）。
#[derive(Clone, Debug, Default)]
pub struct RenderedSql {
    pub sql: String,
    /// `#{}` 与 foreach 占位的参数名（与 `?` 顺序一致）
    pub params: Vec<String>,
    /// 动态条件开关项（引用属性 + test 原文）
    pub flags: Vec<DynamicFlag>,
    /// 警告：`${}` 注入位、未找到的 include 等
    pub warns: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct DynamicFlag {
    pub id: String,
    /// test 表达式原文
    pub test: String,
    /// 引用的属性名
    pub refs: Vec<String>,
    pub default_enabled: bool,
}

/// 语句节点（select/insert/update/delete）。
pub struct SqlStmt {
    pub id: String,
    pub kind: &'static str,
}

const STMT_TAGS: &[(&str, &str)] = &[
    ("select", "SELECT"),
    ("insert", "INSERT"),
    ("update", "UPDATE"),
    ("delete", "DELETE"),
];

/// 扫描 Mapper XML：返回 (namespace.id, 语句)。root 为 parse_document 的虚拟根时
/// namespace 取首个子元素（mapper 标签）。
pub fn list_statements(root: &XmlElement) -> Vec<(String, SqlStmt)> {
    let namespace = namespace_of(root);
    let mut out = Vec::new();
    for (tag, kind) in STMT_TAGS {
        for el in all_descendants(root, tag) {
            let id = el.attr("id").unwrap_or("").to_string();
            if id.is_empty() {
                continue;
            }
            let full = if namespace.is_empty() { id.clone() } else { format!("{}.{}", namespace, id) };
            out.push((full, SqlStmt { id, kind }));
        }
    }
    out
}

/// 语句 id（namespace 或裸 id）→ 元素。
pub fn find_stmt<'a>(root: &'a XmlElement, id: &str) -> Option<&'a XmlElement> {
    let namespace = namespace_of(root);
    for (tag, _) in STMT_TAGS {
        for el in all_descendants(root, tag) {
            if let Some(eid) = el.attr("id") {
                let full = format!("{}.{}", namespace, eid);
                if eid == id || full == id {
                    return Some(el);
                }
            }
        }
    }
    None
}

fn all_descendants<'a>(e: &'a XmlElement, name: &str) -> Vec<&'a XmlElement> {
    let mut out = Vec::new();
    for c in e.child_elements() {
        if c.name == name {
            out.push(c);
        }
        out.extend(all_descendants(c, name));
    }
    out
}

/// namespace 定位：root 自身为 mapper 元素时直接取属性；虚拟根（`__root`）场景
/// 取首个 mapper 后代（完整文档时即首个子元素）；片段场景无 mapper → 空。
fn namespace_of(root: &XmlElement) -> String {
    if root.name == "mapper" {
        return root.attr("namespace").unwrap_or("").to_string();
    }
    if let Some(m) = all_descendants(root, "mapper").first() {
        return m.attr("namespace").unwrap_or("").to_string();
    }
    String::new()
}

/// 片段库（跨文件并入后统一引用）。
pub struct Mapper {
    pub fragments: HashMap<String, XmlElement>,
}

pub fn build_fragments(root: &XmlElement) -> HashMap<String, XmlElement> {
    let namespace = namespace_of(root);
    let mut map = HashMap::new();
    for el in all_descendants(root, "sql") {
        if let Some(id) = el.attr("id") {
            map.insert(id.to_string(), el.clone());
            if !namespace.is_empty() {
                map.insert(format!("{}.{}", namespace, id), el.clone());
            }
        }
    }
    map
}

/// 渲染一条语句元素。
pub fn render_stmt(stmt: &XmlElement, mapper: &Mapper, ctx: &RenderCtx) -> RenderedSql {
    render_nodes(&stmt.children, mapper, ctx)
}

/// 收集文档树中全部 `<include refid="...">` 的 refid（去重，含嵌套 include 片段内的）。
pub fn collect_includes(root: &XmlElement) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    collect_includes_el(root, &mut out);
    out
}

fn collect_includes_el(e: &XmlElement, out: &mut Vec<String>) {
    for c in e.child_elements() {
        if c.name == "include" {
            if let Some(r) = c.attr("refid") {
                let r = r.trim();
                if !r.is_empty() && !out.iter().any(|x| x == r) {
                    out.push(r.to_string());
                }
            }
        }
        collect_includes_el(c, out);
    }
}

/// refid 是否可解析为外部 namespace 引用：
/// 带 `.` 前缀且本文件 fragments 未收录。返回 (namespace 部分, id 部分)。
/// `xxx.yyy` → Some(("xxx", "yyy"))；裸 id → None。
pub fn split_ns_refid(refid: &str, fragments: &HashMap<String, XmlElement>) -> Option<(String, String)> {
    if fragments.contains_key(refid) {
        return None;
    }
    let dot = refid.rfind('.')?;
    let ns = &refid[..dot];
    let id = &refid[dot + 1..];
    if ns.is_empty() || id.is_empty() {
        return None;
    }
    Some((ns.to_string(), id.to_string()))
}

/// 从外部 Mapper 文档注册 fragments（键只登记限定形态：`com.xx.C.cols` 与 `C.cols`）。
/// 不登记裸 id，避免覆盖当前/先加载文档的同名片段；外部片段内部的嵌套裸
/// include 按 MyBatis 语义属于声明 namespace（MapperBuilderAssistant#applyCurrentNamespace），
/// 合并时统一重写为限定 refid，使其解析回声明文档自身的片段。
pub fn merge_fragments_from_doc(fragments: &mut HashMap<String, XmlElement>, doc: &XmlElement) {
    let namespace = namespace_of(doc);
    for el in all_descendants(doc, "sql") {
        let Some(id) = el.attr("id") else { continue };
        if id.is_empty() {
            continue;
        }
        let mut frag = el.clone();
        if !namespace.is_empty() {
            rewrite_bare_includes(&mut frag, &namespace);
            // 不覆盖已注册键：当前文档与先加载文档优先
            fragments.entry(format!("{}.{}", namespace, id)).or_insert(frag.clone());
            // namespace 尾段短名（refid 用短前缀引用场景）
            if let Some(tail) = namespace.rsplit('.').next() {
                fragments.entry(format!("{}.{}", tail, id)).or_insert(frag);
            }
        } else {
            // 无 namespace 的外部文档无法限定，保持裸 id 但同样不覆盖已有键
            fragments.entry(id.to_string()).or_insert(frag);
        }
    }
}

/// 将片段树内 `<include refid="x">` 的裸 refid 重写为 `{declaring_ns}.x`。
/// 仅改写非空、不含 `.`（已限定）与不含 `${`（动态 refid）的引用。
fn rewrite_bare_includes(e: &mut XmlElement, declaring_ns: &str) {
    for c in e.children.iter_mut() {
        match c {
            XmlNode::Element(el) => {
                if el.name == "include" {
                    for (k, v) in el.attrs.iter_mut() {
                        if k == "refid" {
                            let r = v.trim();
                            if !r.is_empty() && !r.contains('.') && !r.contains("${") {
                                *v = format!("{}.{}", declaring_ns, r);
                            }
                        }
                    }
                }
                rewrite_bare_includes(el, declaring_ns);
            }
            XmlNode::Text(_) => {}
        }
    }
}

/// namespace（全限定或尾段）→ 猜测 Mapper XML 文件名（尾段 + .xml）。
pub fn xml_glob_for_namespace(ns: &str) -> String {
    let tail = ns.rsplit('.').next().unwrap_or(ns);
    format!("**/{}.xml", tail)
}

/// 渲染任意节点序列（语句 / 粘贴片段 / sql 片段）。
pub fn render_nodes(nodes: &[XmlNode], mapper: &Mapper, ctx: &RenderCtx) -> RenderedSql {
    let mut r = Renderer { mapper, ctx, out: RenderedSql::default(), cond_counter: 0 };
    let mut buf = Vec::new();
    r.render_children(nodes, &mut buf);
    r.out.sql = join_parts(&buf);
    r.out
}

struct Renderer<'a, 'b> {
    mapper: &'a Mapper,
    ctx: &'b RenderCtx<'b>,
    out: RenderedSql,
    cond_counter: usize,
}

impl<'a, 'b> Renderer<'a, 'b> {
    /// 登记 if/when 条件并返回是否渲染：
    /// 静态不可定值 → default_enabled=true（保守渲染）；勾选集合过滤。
    fn cond_enabled(&mut self, test: &str) -> bool {
        let refs = ognl_refs(test);
        self.cond_counter += 1;
        let id = format!("f{}", self.cond_counter);
        let default_enabled = true;
        self.out.flags.push(DynamicFlag { id: id.clone(), test: test.to_string(), refs, default_enabled });
        match self.ctx.enabled {
            Some(set) => set.contains(&id),
            None => true,
        }
    }

    fn render_children(&mut self, nodes: &[XmlNode], buf: &mut Vec<String>) {
        for n in nodes {
            match n {
                XmlNode::Text(t) => {
                    // `#{}` → `?`；`${}` 原样保留 + 提示
                    let rendered = replace_tokens(t, self.ctx.lang, &mut self.out);
                    if !rendered.trim().is_empty() {
                        buf.push(rendered.trim().to_string());
                    }
                }
                XmlNode::Element(e) => self.render_element(e, buf),
            }
        }
    }

    fn render_element(&mut self, e: &XmlElement, buf: &mut Vec<String>) {
        match e.name.as_str() {
            "if" => {
                let test = e.attr("test").unwrap_or("");
                if self.cond_enabled(test) {
                    let mut inner = Vec::new();
                    self.render_children(&e.children, &mut inner);
                    let s = join_parts(&inner).trim().to_string();
                    if !s.is_empty() {
                        buf.push(s);
                    }
                }
            }
            "choose" => {
                let mut matched = false;
                let mut otherwise_parts: Vec<String> = Vec::new();
                for child in e.child_elements() {
                    match child.name.as_str() {
                        "when" => {
                            let test = child.attr("test").unwrap_or("");
                            if !matched && self.cond_enabled(test) {
                                let mut inner = Vec::new();
                                self.render_children(&child.children, &mut inner);
                                let s = join_parts(&inner).trim().to_string();
                                if !s.is_empty() {
                                    buf.push(s);
                                    matched = true;
                                }
                            }
                        }
                        "otherwise" => {
                            let mut inner = Vec::new();
                            self.render_children(&child.children, &mut inner);
                            otherwise_parts.push(join_parts(&inner).trim().to_string());
                        }
                        _ => {}
                    }
                }
                if !matched {
                    if let Some(first) = otherwise_parts.iter().find(|s| !s.is_empty()) {
                        buf.push(first.clone());
                    }
                }
            }
            "where" => {
                let mut inner = Vec::new();
                self.render_children(&e.children, &mut inner);
                let body = strip_leading_and_or(&join_parts(&inner));
                if !body.is_empty() {
                    buf.push(format!("WHERE {}", body));
                }
            }
            "set" => {
                let mut inner = Vec::new();
                self.render_children(&e.children, &mut inner);
                let body = join_parts(&inner).trim().trim_end_matches(',').trim().to_string();
                if !body.is_empty() {
                    buf.push(format!("SET {}", body));
                }
            }
            "trim" => {
                let prefix = e.attr("prefix").unwrap_or("").to_string();
                let suffix = e.attr("suffix").unwrap_or("").to_string();
                let prefix_over = e.attr("prefixOverrides").unwrap_or("");
                let suffix_over = e.attr("suffixOverrides").unwrap_or("");
                let mut inner = Vec::new();
                self.render_children(&e.children, &mut inner);
                let mut body = join_parts(&inner);
                for p in prefix_over.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    if let Some(rest) = strip_prefix_ws(body.trim(), p) {
                        body = rest.trim().to_string();
                        break;
                    }
                }
                for s in suffix_over.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    if let Some(rest) = strip_suffix_ws(body.trim(), s) {
                        body = rest.trim().to_string();
                    }
                }
                if !body.is_empty() {
                    let mut out = String::new();
                    if !prefix.is_empty() {
                        out.push_str(&prefix);
                        out.push(' ');
                    }
                    out.push_str(&body);
                    if !suffix.is_empty() {
                        out.push(' ');
                        out.push_str(&suffix);
                    }
                    buf.push(out);
                }
            }
            "foreach" => {
                let item = e.attr("item").unwrap_or("item").to_string();
                let open = e.attr("open").unwrap_or("").to_string();
                let close = e.attr("close").unwrap_or("").to_string();
                let sep = e.attr("separator").unwrap_or(",").to_string();
                let n = self.ctx.foreach_items.max(1);
                let mut parts = Vec::new();
                for i in 0..n {
                    let mut inner = Vec::new();
                    self.render_children(&e.children, &mut inner);
                    let s = join_parts(&inner).trim().to_string();
                    if i > 0 {
                        parts.push(sep.clone());
                    }
                    parts.push(if s.is_empty() { "?".to_string() } else { s });
                }
                buf.push(format!("{}{}{}", open, parts.join(" "), close));
                self.out.warns.push(tr(
                    self.ctx.lang,
                    "warn_foreach_items",
                    &[n.to_string().as_str(), item.as_str()],
                ));
            }
            "bind" => {
                // <bind name="p" value="'%' + name + '%'"/>：文本级求值提示性支持
                if let (Some(name), Some(value)) = (e.attr("name"), e.attr("value")) {
                    if let Some(v) = eval_concat(value) {
                        buf.push(format!("/* bind {} = {} */", name, v));
                    } else {
                        self.out.warns.push(tr(self.ctx.lang, "warn_bind_dynamic", &[name]));
                    }
                }
            }
            "include" => {
                let refid = e.attr("refid").unwrap_or("").to_string();
                if let Some(frag) = self.mapper.fragments.get(&refid) {
                    if self.ctx.depth < 8 {
                        let inner_ctx = RenderCtx {
                            enabled: self.ctx.enabled,
                            foreach_items: self.ctx.foreach_items,
                            depth: self.ctx.depth + 1,
                            lang: self.ctx.lang,
                        };
                        let sub = render_nodes(&frag.children, self.mapper, &inner_ctx);
                        self.out.params.extend(sub.params);
                        self.out.flags.extend(sub.flags);
                        self.out.warns.extend(sub.warns);
                        let s = sub.sql.trim().to_string();
                        if !s.is_empty() {
                            buf.push(s);
                        }
                    }
                } else {
                    self.out.warns.push(tr(self.ctx.lang, "warn_no_include", &[refid.as_str()]));
                }
            }
            _ => {
                // 未知标签：透传文本（自研框架自定义标签容错）
                let s = replace_tokens(&e.text_content(), self.ctx.lang, &mut self.out);
                if !s.trim().is_empty() {
                    buf.push(s.trim().to_string());
                }
            }
        }
    }
}

/// `#{name}` → `?`（收集参数名）；`${expr}` 原样保留 + 注入提示。
pub fn replace_tokens(text: &str, lang: Lang, out: &mut RenderedSql) -> String {
    let mut result = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '#' && i + 1 < chars.len() && chars[i + 1] == '{' {
            if let Some(close) = find_close(&chars, i + 1) {
                let inner: String = chars[i + 2..close].iter().collect();
                // 含 javaType/jdbcType 修饰时取首段
                let name = inner.split(',').next().unwrap_or("").trim().to_string();
                out.params.push(name);
                result.push('?');
                i = close + 1;
                continue;
            }
        }
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
            if let Some(close) = find_close(&chars, i + 1) {
                let inner: String = chars[i + 2..close].iter().collect();
                result.push_str(&format!("${{{}}}", inner));
                out.warns.push(tr(lang, "warn_dollar_inject", &[inner.as_str()]));
                i = close + 1;
                continue;
            }
        }
        result.push(chars[i]);
        i += 1;
    }
    result
}

fn find_close(chars: &[char], open_brace: usize) -> Option<usize> {
    let mut depth = 0usize;
    for i in open_brace..chars.len() {
        match chars[i] {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn join_parts(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|p| !p.trim().is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

/// where 前缀剥离：循环剥掉开头的 AND/OR（大小写不敏感）。
fn strip_leading_and_or(body: &str) -> String {
    let mut t = body.trim();
    loop {
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("and ") {
            t = t[4..].trim_start();
        } else if lower.starts_with("or ") {
            t = t[3..].trim_start();
        } else {
            break;
        }
    }
    t.trim().to_string()
}

/// trim prefixOverrides：按候选（含尾随空白语义）剥离，空白自适应。
fn strip_prefix_ws<'s>(s: &'s str, p: &str) -> Option<&'s str> {
    // p 形如 "AND " —— 比较时容忍 s 中多余空白
    let p_trim = p.trim_end();
    let n = p_trim.len();
    if s.len() >= n && s[..n].eq_ignore_ascii_case(p_trim) {
        Some(s[n..].trim_start())
    } else {
        None
    }
}

fn strip_suffix_ws<'s>(s: &'s str, p: &str) -> Option<&'s str> {
    let p_trim = p.trim();
    let n = p_trim.len();
    if s.len() >= n && s[s.len() - n..].eq_ignore_ascii_case(p_trim) {
        Some(s[..s.len() - n].trim_end())
    } else {
        None
    }
}

/// OGNL 关键字/常量与方法名，引用收集时排除。
const OGNL_STOP: &[&str] = &[
    "null", "and", "or", "not", "eq", "neq", "lt", "lte", "gt", "gte",
    "true", "false", "size", "length", "toString", "empty", "indexOf",
];

/// 提取 test 表达式引用的属性名（小写开头标识符，排除关键字/方法调用）。
pub fn ognl_refs(test: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut Vec<String>| {
        let mut t = token.trim();
        if !t.is_empty() && !t.contains('(') {
            // `ids.size() > 0` / `item.prop` → 取根属性（方法调用场景 token 流已被 '(' 截断，
            // 此处兜底首段）
            if t.contains('.') {
                t = t.split('.').next().unwrap_or("").trim();
            }
        }
        if !t.is_empty()
            && !OGNL_STOP.iter().any(|x| *x == t)
            && t.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && !t.contains('(')
            && !out.iter().any(|x| x == t)
        {
            out.push(t.to_string());
        }
        token.clear();
    };
    for c in test.chars() {
        if c.is_alphanumeric() || c == '_' || c == '$' || c == '.' {
            token.push(c);
        } else {
            flush(&mut token, &mut out);
        }
    }
    flush(&mut token, &mut out);
    out
}

/// bind value 字面拼接：`'%' + name + '%'`；含不可静态求值片段 → None。
fn eval_concat(value: &str) -> Option<String> {
    let mut out = String::new();
    for part in value.split('+') {
        let p = part.trim();
        if let Some(s) = p.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
            out.push_str(s);
        } else if let Some(s) = p.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
            out.push_str(s);
        } else if !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.') {
            out.push_str(p);
        } else {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_first(xml: &str) -> RenderedSql {
        let doc = parse_document(xml).unwrap();
        let mapper = Mapper { fragments: build_fragments(&doc) };
        let el = all_descendants(&doc, "select").pop().expect("no select");
        render_stmt(el, &mapper, &RenderCtx::default())
    }

    fn render_update(xml: &str) -> RenderedSql {
        let doc = parse_document(xml).unwrap();
        let mapper = Mapper { fragments: build_fragments(&doc) };
        let el = all_descendants(&doc, "update").pop().expect("no update");
        render_stmt(el, &mapper, &RenderCtx::default())
    }

    #[test]
    fn where_if_dynamic() {
        let r = render_first(
            r#"<mapper namespace="m.UserMapper">
                <select id="listUser">
                    SELECT * FROM user
                    <where>
                        <if test="name != null">AND name = #{name}</if>
                        <if test="age &gt; 0">AND age &gt; #{age}</if>
                    </where>
                </select>
            </mapper>"#,
        );
        assert_eq!(r.sql, "SELECT * FROM user WHERE name = ? AND age > ?", "sql: {}", r.sql);
        assert_eq!(r.params, vec!["name", "age"]);
        assert_eq!(r.flags.len(), 2);
        assert_eq!(r.flags[0].refs, vec!["name"]);
        assert_eq!(r.flags[1].refs, vec!["age"]);
    }

    #[test]
    fn flag_off_excludes() {
        let xml = r#"<mapper>
            <select id="q">SELECT 1 FROM t
                <where>
                    <if test="name != null">AND name = #{name}</if>
                    <if test="age != null">AND age = #{age}</if>
                </where>
            </select>
        </mapper>"#;
        let doc = parse_document(xml).unwrap();
        let mapper = Mapper { fragments: HashMap::new() };
        let el = all_descendants(&doc, "select").pop().unwrap();
        let mut set = std::collections::HashSet::new();
        set.insert("f1".to_string()); // 仅保留 name 条件
        let r = render_stmt(el, &mapper, &RenderCtx { enabled: Some(&set), foreach_items: 2, depth: 0, lang: Lang::Zh });
        assert_eq!(r.sql, "SELECT 1 FROM t WHERE name = ?", "{}", r.sql);
        assert_eq!(r.params, vec!["name"]);
    }

    #[test]
    fn choose_when_otherwise_default_first() {
        let r = render_first(
            r#"<mapper><select id="q">SELECT * FROM t WHERE
                <choose>
                    <when test="id != null">id = #{id}</when>
                    <otherwise>1 = 1</otherwise>
                </choose>
            </select></mapper>"#,
        );
        assert!(r.sql.contains("id = ?"), "{}", r.sql);
    }

    #[test]
    fn set_trim_comma() {
        let r = render_update(
            r#"<mapper><update id="u">UPDATE user
                <set>
                    <if test="n != null">name = #{n},</if>
                    <if test="a != null">age = #{a},</if>
                </set>
                WHERE id = #{id}
            </update></mapper>"#,
        );
        assert!(
            r.sql.starts_with("UPDATE user SET name = ?, age = ? WHERE id = ?"),
            "sql: {}",
            r.sql
        );
    }

    #[test]
    fn foreach_expand() {
        let r = render_first(
            r#"<mapper><select id="q">SELECT * FROM user WHERE id IN
                <foreach collection="ids" item="id" open="(" close=")" separator=",">
                    #{id}
                </foreach>
            </select></mapper>"#,
        );
        assert!(r.sql.contains("id IN (? , ?)"), "sql: {}", r.sql);
        assert_eq!(r.params, vec!["id", "id"]);
        assert!(r.warns.iter().any(|w| w.contains("foreach")));
    }

    #[test]
    fn include_fragment() {
        let r = render_first(
            r#"<mapper>
                <sql id="cols">id, name</sql>
                <select id="q">SELECT <include refid="cols"/> FROM user WHERE id = #{id}</select>
            </mapper>"#,
        );
        assert!(r.sql.contains("SELECT id, name FROM user"), "{}", r.sql);
    }

    #[test]
    fn dollar_sign_injection_warn() {
        let r = render_first(r#"<mapper><select id="q">SELECT * FROM user ORDER BY ${col}</select></mapper>"#);
        assert!(r.sql.contains("ORDER BY ${col}"), "{}", r.sql);
        assert!(r.warns.iter().any(|w| w.contains("注入")));
    }

    #[test]
    fn trim_custom_prefix_overrides() {
        let r = render_first(
            r#"<mapper><select id="q">SELECT * FROM user
                <trim prefix="WHERE" prefixOverrides="AND |OR ">
                    <if test="x != null">AND x = #{x}</if>
                </trim>
            </select></mapper>"#,
        );
        assert!(r.sql.contains("WHERE x = ?"), "{}", r.sql);
    }

    #[test]
    fn token_with_modifiers() {
        let mut out = RenderedSql::default();
        let s = replace_tokens("age = #{age,javaType=int,jdbcType=INTEGER}", Lang::Zh, &mut out);
        assert_eq!(s, "age = ?");
        assert_eq!(out.params, vec!["age"]);
    }

    #[test]
    fn ognl_refs_collection() {
        assert_eq!(ognl_refs("name != null && name != ''"), vec!["name"]);
        assert_eq!(ognl_refs("ids != null and ids.size() > 0"), vec!["ids"]);
        assert_eq!(ognl_refs("type == 'A' || status == 1"), vec!["type", "status"]);
    }

    #[test]
    fn external_merge_keeps_local_bare_id() {
        // 维护者复现（PR #447 评审）：外部文档同 id 片段不得覆盖本地裸 id。
        // MyBatis 语义：非限定 refid 属于声明 namespace（MapperBuilderAssistant）。
        let local = parse_document(
            r#"<mapper namespace="demo.UserMapper">
                <sql id="columns">local_id</sql>
                <select id="find">SELECT <include refid="columns"/>, <include refid="demo.Common.extra"/> FROM users</select>
            </mapper>"#,
        )
        .unwrap();
        let ext = parse_document(
            r#"<mapper namespace="demo.Common">
                <sql id="columns">external_id</sql>
                <sql id="extra">external_extra</sql>
            </mapper>"#,
        )
        .unwrap();
        let mut fragments = build_fragments(&local);
        merge_fragments_from_doc(&mut fragments, &ext);
        // 外部片段只登记限定键：裸 `columns` 仍指向本地，`extra` 不再以裸 id 挤占共享键
        assert!(fragments["columns"].text_content().contains("local_id"));
        assert!(fragments.contains_key("demo.Common.extra"));
        assert!(!fragments.contains_key("extra"));
        let mapper = Mapper { fragments };
        let el = all_descendants(&local, "select").pop().unwrap();
        let r = render_stmt(el, &mapper, &RenderCtx::default());
        assert!(r.sql.contains("local_id"), "sql: {}", r.sql);
        assert!(r.sql.contains("external_extra"), "sql: {}", r.sql);
        assert!(!r.sql.contains("external_id"), "sql: {}", r.sql);
        assert!(r.warns.is_empty(), "warns: {:?}", r.warns);
    }

    #[test]
    fn external_nested_bare_include_resolves_in_declaring_ns() {
        // 外部片段内部的嵌套裸 include 在声明 namespace 内解析，
        // 不得借用当前文档同名片段（Common.extra 内的裸 columns → Common.columns）。
        let local = parse_document(
            r#"<mapper namespace="demo.UserMapper">
                <sql id="columns">local_id</sql>
                <select id="find">SELECT <include refid="demo.Common.extra"/> FROM users</select>
            </mapper>"#,
        )
        .unwrap();
        let ext = parse_document(
            r#"<mapper namespace="demo.Common">
                <sql id="columns">external_id</sql>
                <sql id="extra">external_extra, <include refid="columns"/></sql>
            </mapper>"#,
        )
        .unwrap();
        let mut fragments = build_fragments(&local);
        merge_fragments_from_doc(&mut fragments, &ext);
        let mapper = Mapper { fragments };
        let el = all_descendants(&local, "select").pop().unwrap();
        let r = render_stmt(el, &mapper, &RenderCtx::default());
        assert!(r.sql.contains("external_extra"), "sql: {}", r.sql);
        assert!(r.sql.contains("external_id"), "sql: {}", r.sql);
        assert!(!r.sql.contains("local_id"), "sql: {}", r.sql);
    }
}
