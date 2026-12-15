//! VDF（Valve Data Format）文本级块解析与转义工具（原分散在 playtime.js / steamlaunch.js 中）。
//!
//! 只做「括号配对 + 键查找 + 字符串转义」，刻意不把整份文件解析成结构树：
//! localconfig.vdf 的写回要求「只改 LaunchOptions 这一行，其余字节原样保留」，
//! 文本级定位（返回原文里的字节区间）才能做到逐字节保真。
//!
//! 位置均为 UTF-8 字节下标；VDF 的结构字符（引号、花括号、反斜杠）都是 ASCII，
//! 多字节字符不会与它们冲突，因此按字节扫描是安全的。

/// 找到的一对 `{ ... }` 块：`start` / `end` 是「内部文本」在原字符串里的字节区间
/// （`start` 指向 `{` 后一字节，`end` 指向配对的 `}` 所在字节）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// 从 `text[open_idx]` 的 `{` 开始做配对匹配，返回内部文本。
/// 引号字符串内的花括号不参与配对，`\"` 这类反斜杠转义不会提前结束字符串。
pub fn block_at(text: &str, open_idx: usize) -> Option<Block> {
    let bytes = text.as_bytes();
    if open_idx >= bytes.len() || bytes[open_idx] != b'{' {
        return None;
    }
    let mut depth: i32 = 0;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    if bytes[i] == b'\\' {
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                i += 1;
                continue;
            }
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(Block {
                        start: open_idx + 1,
                        end: i,
                        text: text[open_idx + 1..i].to_string(),
                    });
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 查找 `"key" { ... }` 块；key 按字面匹配（正则特殊字符会被转义），忽略大小写。
/// 从 `from`（字节下标）开始向后找第一个匹配。
pub fn find_block(text: &str, key: &str, from: usize) -> Option<Block> {
    if from > text.len() || !text.is_char_boundary(from) {
        return None;
    }
    let pattern = format!("\"{}\"\\s*\\{{", regex::escape(key));
    let re = regex::RegexBuilder::new(&pattern).case_insensitive(true).build().ok()?;
    let m = re.find_at(text, from)?;
    // 正则以 `\{` 结尾，最后一个字节就是配对起点 `{`
    block_at(text, m.end() - 1)
}

/// VDF 字符串值转义：`\` → `\\`，`"` → `\"`
pub fn escape_vdf(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

/// VDF 字符串值反转义：`\x` → `x`（与原版 `/\\(.)/g → '$1'` 语义一致，末尾孤立的反斜杠原样保留）
pub fn unescape_vdf(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some(next) => out.push(next),
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_parser_handles_quotes_braces_and_escapes() {
        let text = r#"
"UserLocalConfigStore"
{
    "Software"
    {
        "Valve"
        {
            "Steam"
            {
                "apps"
                {
                    "730" { "Playtime" "10" "LaunchOptions" "a \"{quoted}\" brace" }
                }
            }
        }
    }
}
"#;
        let apps = find_block(text, "Software", 0).unwrap();
        let valve = find_block(&apps.text, "valve", 0).unwrap(); // 忽略大小写
        let steam = find_block(&valve.text, "STEAM", 0).unwrap();
        let blk = find_block(&steam.text, "apps", 0).unwrap();
        assert!(blk.text.contains(r#""730""#));
        // 引号字符串里的花括号 / 转义引号不影响配对
        let app = block_at(&blk.text, blk.text.find('{').unwrap()).unwrap();
        assert!(app.text.contains("LaunchOptions"));
        assert!(block_at("no braces", 0).is_none());
        assert!(block_at("\"{\"", 0).is_none());
        assert_eq!(block_at("{}", 0).unwrap().text, "");
        assert!(find_block(text, "NoSuchKey", 0).is_none());
        // 键名含正则特殊字符也能精确查找
        let special = "\"a.b+c\" { \"x\" \"1\" }";
        assert!(find_block(special, "a.b+c", 0).is_some());
        assert!(find_block(special, "axbxc", 0).is_none());
    }

    #[test]
    fn block_offsets_are_absolute_in_original_text() {
        let text = "\"apps\"\n{\n\t\"570\"\n\t{\n\t\t\"A\"\t\t\"1\"\n\t}\n}";
        let apps = find_block(text, "apps", 0).unwrap();
        let inner = "\"570\"\n\t{\n\t\t\"A\"\t\t\"1\"\n\t}";
        assert!(apps.text.contains(inner));
        // start/end 精确框住内部文本
        assert_eq!(&text[apps.start..apps.end], apps.text.as_str());
        // 从更靠后的位置开始找（跳过开头那处）不会命中同一个块
        assert!(find_block(text, "apps", 1).is_none());
        // from 越界不 panic
        assert!(find_block(text, "apps", text.len() + 1).is_none());
    }

    #[test]
    fn escape_and_unescape_roundtrip() {
        let raw = r#"-a "b" c:\games\d -dx11"#;
        let esc = escape_vdf(raw);
        assert_eq!(esc, r#"-a \"b\" c:\\games\\d -dx11"#);
        assert_eq!(unescape_vdf(&esc), raw);
        assert_eq!(unescape_vdf(r#"a\\b\"c"#), r#"a\b"c"#);
        assert_eq!(unescape_vdf("tail\\"), "tail\\");
        assert_eq!(escape_vdf(""), "");
        assert_eq!(unescape_vdf(""), "");
    }
}
