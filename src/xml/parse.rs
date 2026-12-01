//! 轻量 XML 解析（Mapper XML 子集：标签/属性/文本/CDATA/注释/实体）。
//! 无外部依赖，WASM 目标下零负担。

#[derive(Clone, Debug)]
pub enum XmlNode {
    Element(XmlElement),
    Text(String),
}

#[derive(Clone, Debug, Default)]
pub struct XmlElement {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<XmlNode>,
}

impl XmlElement {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub fn child_elements(&self) -> impl Iterator<Item = &XmlElement> {
        self.children.iter().filter_map(|c| match c {
            XmlNode::Element(e) => Some(e),
            _ => None,
        })
    }

    pub fn find_all<'a>(&'a self, name: &str, out: &mut Vec<&'a XmlElement>) {
        for c in self.child_elements() {
            if c.name == name {
                out.push(c);
            }
            c.find_all(name, out);
        }
    }

    /// 全部后代文本（含 CDATA 中的换行）。
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        collect_text(self, &mut out);
        out
    }
}

fn collect_text(e: &XmlElement, out: &mut String) {
    for c in &e.children {
        match c {
            XmlNode::Text(t) => {
                out.push_str(t);
                out.push(' ');
            }
            XmlNode::Element(el) => collect_text(el, out),
        }
    }
}

/// 解析 XML 文档根（多个顶层元素时聚合为虚拟根）。
pub fn parse_document(src: &str) -> Result<XmlElement, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut pos = 0usize;
    let mut stack: Vec<XmlElement> = vec![XmlElement { name: "__root".into(), ..Default::default() }];

    while pos < chars.len() {
        let Some(lt) = find_char(&chars, pos, '<') else { break };
        // 前置文本
        let text: String = chars[pos..lt].iter().collect();
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            if let Some(top) = stack.last_mut() {
                top.children.push(XmlNode::Text(decoder(trimmed)));
            }
        }
        pos = lt;
        // 注释
        if starts_with(&chars, pos, "<!--") {
            match find_seq(&chars, pos, "-->") {
                Some(e) => {
                    pos = e + 3;
                    continue;
                }
                None => break,
            }
        }
        // CDATA
        if starts_with(&chars, pos, "<![CDATA[") {
            match find_seq(&chars, pos, "]]>") {
                Some(e) => {
                    let inner: String = chars[pos + 9..e].iter().collect();
                    if let Some(top) = stack.last_mut() {
                        top.children.push(XmlNode::Text(inner));
                    }
                    pos = e + 3;
                    continue;
                }
                None => break,
            }
        }
        // DOCTYPE / 处理指令
        if starts_with(&chars, pos, "<?") {
            match find_seq(&chars, pos, "?>") {
                Some(e) => {
                    pos = e + 2;
                    continue;
                }
                None => break,
            }
        }
        if starts_with(&chars, pos, "<!") {
            // DOCTYPE 等：跳到匹配 >
            match find_char(&chars, pos, '>') {
                Some(e) => {
                    pos = e + 1;
                    continue;
                }
                None => break,
            }
        }
        // 结束标签
        if starts_with(&chars, pos, "</") {
            let Some(gt) = find_char(&chars, pos, '>') else { break };
            let _name: String = chars[pos + 2..gt].iter().collect();
            if stack.len() > 1 {
                let done = stack.pop().unwrap();
                stack.last_mut().unwrap().children.push(XmlNode::Element(done));
            }
            pos = gt + 1;
            continue;
        }
        // 开始标签
        let (name, attrs, self_close, gt) = match parse_tag(&chars, pos) {
            Some(v) => v,
            None => break,
        };
        if self_close {
            let el = XmlElement { name, attrs, children: vec![] };
            if let Some(top) = stack.last_mut() {
                top.children.push(XmlNode::Element(el));
            }
        } else {
            stack.push(XmlElement { name, attrs, children: vec![] });
        }
        pos = gt + 1;
    }
    // 未闭合标签：逐层收拢
    while stack.len() > 1 {
        let done = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(XmlNode::Element(done));
    }
    Ok(stack.pop().unwrap())
}

fn parse_tag(chars: &[char], start: usize) -> Option<(String, Vec<(String, String)>, bool, usize)> {
    // start 指向 '<'
    let gt = find_char(chars, start, '>')?;
    let inner: String = chars[start + 1..gt].iter().collect();
    let (inner, self_close) = inner.strip_suffix('/').map(|s| (s.to_string(), true)).unwrap_or((inner.to_string(), false));
    let mut parts = inner.split_whitespace();
    let name = parts.next()?.to_string();
    let mut attrs = Vec::new();
    // 属性：key="value" / key='value'
    let rest = inner[name.len()..].to_string();
    let rc: Vec<char> = rest.chars().collect();
    let mut i = 0usize;
    while i < rc.len() {
        // 跳过空白
        while i < rc.len() && rc[i].is_whitespace() {
            i += 1;
        }
        let ks = i;
        while i < rc.len() && rc[i] != '=' && !rc[i].is_whitespace() {
            i += 1;
        }
        if ks == i {
            break;
        }
        let key: String = rc[ks..i].iter().collect();
        if i >= rc.len() || rc[i] != '=' {
            attrs.push((key, String::new()));
            continue;
        }
        i += 1;
        while i < rc.len() && rc[i].is_whitespace() {
            i += 1;
        }
        if i >= rc.len() {
            break;
        }
        let quote = rc[i];
        if quote != '"' && quote != '\'' {
            continue;
        }
        i += 1;
        let vs = i;
        while i < rc.len() && rc[i] != quote {
            i += 1;
        }
        let val = decoder(&rc[vs..i].iter().collect::<String>());
        attrs.push((key, val));
        i += 1;
    }
    Some((name, attrs, self_close, gt))
}

fn find_char(chars: &[char], from: usize, c: char) -> Option<usize> {
    (from..chars.len()).find(|&i| chars[i] == c)
}

fn find_seq(chars: &[char], from: usize, seq: &str) -> Option<usize> {
    let sc: Vec<char> = seq.chars().collect();
    if sc.is_empty() {
        return None;
    }
    (from..chars.len().saturating_sub(sc.len() - 1)).find(|&i| (0..sc.len()).all(|k| chars[i + k] == sc[k]))
}

fn starts_with(chars: &[char], at: usize, prefix: &str) -> bool {
    let pc: Vec<char> = prefix.chars().collect();
    at + pc.len() <= chars.len() && (0..pc.len()).all(|k| chars[at + k] == pc[k])
}

/// XML 实体解码（常规 + 数字）。
fn decoder(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            if let Some(semi) = (i..chars.len()).find(|&k| chars[k] == ';') {
                if semi - i <= 10 {
                    let ent: String = chars[i + 1..semi].iter().collect();
                    let decoded = match ent.as_str() {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" => Some('\''),
                        _ => {
                            if let Some(num) = ent.strip_prefix('#') {
                                let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
                                    u32::from_str_radix(hex, 16).ok()
                                } else {
                                    num.parse::<u32>().ok()
                                };
                                code.and_then(char::from_u32)
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(c) = decoded {
                        out.push(c);
                        i = semi + 1;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mapper() {
        let xml = r#"<?xml version="1.0"?>
            <mapper namespace="com.xx.UserMapper">
                <!-- 注释 -->
                <sql id="cols">id, name, age</sql>
                <select id="selectUser" resultType="User">
                    SELECT <include refid="cols"/> FROM user
                    <where>
                        <if test="name != null">AND name = #{name}</if>
                        <if test="age &gt; 0">AND age &gt; #{age}</if>
                    </where>
                </select>
            </mapper>"#;
        let doc = parse_document(xml).unwrap();
        let children: Vec<&XmlElement> = doc.child_elements().collect();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].name, "mapper");
        assert_eq!(children[0].attr("namespace"), Some("com.xx.UserMapper"), "namespace attr");
        let mut selects = Vec::new();
        children[0].find_all("select", &mut selects);
        assert_eq!(selects.len(), 1);
        assert_eq!(selects[0].attr("id"), Some("selectUser"));
        // CDATA
        let xml2 = "<a><![CDATA[a < b AND c > d]]></a>";
        let doc2 = parse_document(xml2).unwrap();
        assert!(doc2.text_content().contains("a < b"));
    }
}
