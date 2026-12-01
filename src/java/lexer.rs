//! Java 词法分析（文本级，无 PSI）。
//!
//! 支持识别注释跳过、字符串/字符字面量（含转义）、数字、方法引用 `::`、
//! lambda 箭头 `->`，为 Wrapper 链提取提供 token 流。

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    /// 标识符 / 关键字
    Ident(String),
    /// 字符串字面量（含引号原文）
    StrLit(String),
    /// 字符字面量（含引号原文）
    CharLit(String),
    /// 数字字面量
    NumLit(String),
    /// 符号/操作符（含 :: 与 -> 之外的所有 ASCII 符号序列，按最长匹配）
    Sym(String),
}

impl Tok {
    pub fn ident(&self) -> Option<&str> {
        match self {
            Tok::Ident(s) => Some(s),
            _ => None,
        }
    }
    pub fn is_sym(&self, s: &str) -> bool {
        matches!(self, Tok::Sym(x) if x == s)
    }
}

/// 词法扫描：错误不致命，逐字符尽力前进。
pub fn lex(src: &str) -> Vec<Tok> {
    lex_spanned(src).into_iter().map(|s| s.tok).collect()
}

/// 带字节偏移的 token（顶层语句区间定位用）。
#[derive(Clone, Debug)]
pub struct SpannedTok {
    pub tok: Tok,
    /// 该 token 在源文本中的起始字节偏移
    pub byte: usize,
}

/// 词法扫描（带字节偏移）。
pub fn lex_spanned(src: &str) -> Vec<SpannedTok> {
    let b: Vec<char> = src.chars().collect();
    // 每个字符的起始字节；末尾补总长便于区间右界
    let mut byte_of = Vec::with_capacity(b.len() + 1);
    let mut acc = 0usize;
    for c in &b {
        byte_of.push(acc);
        acc += c.len_utf8();
    }
    byte_of.push(acc);
    let mut out = Vec::new();
    let mut i = 0usize;
    let n = b.len();
    while i < n {
        let c = b[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // 注释
        if c == '/' && i + 1 < n {
            if b[i + 1] == '/' {
                while i < n && b[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            if b[i + 1] == '*' {
                i += 2;
                while i + 1 < n && !(b[i] == '*' && b[i + 1] == '/') {
                    i += 1;
                }
                i = (i + 2).min(n);
                continue;
            }
        }
        // 字符串
        if c == '"' {
            let (tok, next) = read_quoted(&b, i, '"');
            out.push(SpannedTok { tok: Tok::StrLit(tok), byte: byte_of[i] });
            i = next;
            continue;
        }
        if c == '\'' {
            let (tok, next) = read_quoted(&b, i, '\'');
            out.push(SpannedTok { tok: Tok::CharLit(tok), byte: byte_of[i] });
            i = next;
            continue;
        }
        // 数字（含 0x、后缀）
        if c.is_ascii_digit()
            || (c == '.' && i + 1 < n && b[i + 1].is_ascii_digit())
        {
            let start = i;
            if c == '0' && i + 1 < n && (b[i + 1] == 'x' || b[i + 1] == 'X') {
                i += 2;
                while i < n && (b[i].is_ascii_hexdigit()) {
                    i += 1;
                }
            } else {
                while i < n && (b[i].is_ascii_digit() || b[i] == '.') {
                    i += 1;
                }
            }
            while i < n && matches!(b[i], 'l' | 'L' | 'f' | 'F' | 'd' | 'D') {
                i += 1;
            }
            out.push(SpannedTok { tok: Tok::NumLit(b[start..i].iter().collect()), byte: byte_of[start] });
            continue;
        }
        // 标识符（含 $）
        if c.is_alphanumeric() || c == '_' || c == '$' {
            let start = i;
            while i < n && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '$') {
                i += 1;
            }
            out.push(SpannedTok { tok: Tok::Ident(b[start..i].iter().collect()), byte: byte_of[start] });
            continue;
        }
        // 符号：优先双字符
        let two: String = b[i..(i + 2).min(n)].iter().collect();
        let sym = match two.as_str() {
            "::" | "->" | "==" | "!=" | "<=" | ">=" | "&&" | "||" | "++" | "--" | "+=" | "-=" | "*=" | "/=" | "%=" | "<<" | ">>" | "?:" => Some(two),
            _ => None,
        };
        if let Some(s) = sym {
            out.push(SpannedTok { tok: Tok::Sym(s), byte: byte_of[i] });
            i += 2;
            continue;
        }
        out.push(SpannedTok { tok: Tok::Sym(c.to_string()), byte: byte_of[i] });
        i += 1;
    }
    out
}

fn read_quoted(b: &[char], start: usize, quote: char) -> (String, usize) {
    let mut i = start + 1;
    let mut out = String::new();
    out.push(quote);
    while i < b.len() {
        if b[i] == '\\' && i + 1 < b.len() {
            out.push(b[i]);
            out.push(b[i + 1]);
            i += 2;
            continue;
        }
        out.push(b[i]);
        if b[i] == quote {
            break;
        }
        i += 1;
    }
    (out, i + 1)
}

/// 去除字符串/字符字面量的引号（处理转义只保留直观文本：\n、\t、\\、\"、\'）。
pub fn unquote_literal(raw: &str) -> String {
    let inner = if (raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2)
        || (raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2)
    {
        &raw[1..raw.len() - 1]
    } else {
        raw
    };
    let chars: Vec<char> = inner.chars().collect();
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            let c = chars[i + 1];
            out.push(match c {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic() {
        let toks = lex(r#"wrapper.eq(User::getName, "Tom \'x\'").gt(User::getAge, 18)"#);
        assert!(matches!(&toks[0], Tok::Ident(s) if s == "wrapper"));
        assert!(toks.iter().any(|t| t.is_sym(".")));
        assert!(toks.iter().any(|t| t.is_sym("::")));
        match toks.iter().find(|t| matches!(t, Tok::StrLit(_))) {
            Some(Tok::StrLit(s)) => assert!(s.contains("Tom")),
            _ => panic!("string literal missing"),
        }
    }

    #[test]
    fn comment_and_lambda() {
        let toks = lex("a /* c1 */ -> b // line\n. c");
        let idents: Vec<&str> = toks.iter().filter_map(|t| t.ident()).collect();
        assert_eq!(idents, vec!["a", "b", "c"]);
        assert!(toks.iter().any(|t| t.is_sym("->")));
    }

    #[test]
    fn unquote() {
        assert_eq!(unquote_literal("\"Tom\""), "Tom");
        assert_eq!(unquote_literal("'a'"), "a");
        assert_eq!(unquote_literal("\"a\\\"b\""), "a\"b");
    }
}
