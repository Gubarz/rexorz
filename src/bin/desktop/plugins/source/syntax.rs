use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Token {
    Keyword,
    String,
    Comment,
    Type,
    Number,
    Attribute,
}

fn keyword(name: &str) -> bool {
    matches!(
        name,
        "as" | "async"
            | "await"
            | "break"
            | "case"
            | "class"
            | "const"
            | "continue"
            | "def"
            | "else"
            | "enum"
            | "export"
            | "fn"
            | "for"
            | "from"
            | "func"
            | "function"
            | "if"
            | "impl"
            | "import"
            | "in"
            | "interface"
            | "let"
            | "match"
            | "mod"
            | "mut"
            | "new"
            | "package"
            | "pub"
            | "return"
            | "self"
            | "struct"
            | "switch"
            | "trait"
            | "type"
            | "use"
            | "var"
            | "where"
            | "while"
            | "with"
            | "yield"
    )
}

fn comment_marker(language: &str) -> Option<&'static str> {
    match language {
        "rs" | "rust" | "js" | "ts" | "javascript" | "typescript" | "jsx" | "tsx" | "go"
        | "java" | "kt" | "swift" | "c" | "h" | "cpp" | "hpp" | "cs" => Some("//"),
        "py" | "python" | "rb" | "ruby" | "sh" | "bash" | "yaml" | "yml" | "toml" => Some("#"),
        "sql" | "lua" => Some("--"),
        _ => None,
    }
}

fn identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn number_end(bytes: &[u8], mut end: usize) -> usize {
    while let Some(&byte) = bytes.get(end) {
        if !(identifier_byte(byte)
            || (byte == b'.' && bytes.get(end + 1).is_some_and(u8::is_ascii_digit))
            || (matches!(byte, b'+' | b'-') && matches!(bytes[end - 1], b'e' | b'E')))
        {
            break;
        }
        end += 1;
    }
    end
}

pub(super) fn tokens(
    line: &str,
    language: &str,
    block_comment: &mut bool,
) -> Vec<(Range<usize>, Token)> {
    let Some(comment) = comment_marker(language) else {
        return Vec::new();
    };
    let bytes = line.as_bytes();
    let mut pos = 0;
    let mut spans = Vec::new();
    while pos < bytes.len() {
        let start = pos;
        let byte = bytes[start];
        if *block_comment || (comment == "//" && bytes[start..].starts_with(b"/*")) {
            let body = if *block_comment { start } else { start + 2 };
            let close = line[body..].find("*/");
            *block_comment = close.is_none();
            pos = close.map_or(bytes.len(), |end| body + end + 2);
            spans.push((start..pos, Token::Comment));
            continue;
        }
        if bytes[start..].starts_with(comment.as_bytes()) {
            spans.push((start..bytes.len(), Token::Comment));
            break;
        }
        pos += 1;
        let token = if matches!(byte, b'"' | b'\'') {
            if matches!(language, "rust" | "rs")
                && byte == b'\''
                && bytes
                    .get(pos)
                    .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                && bytes.get(pos + 1) != Some(&b'\'')
            {
                continue;
            }
            while pos < bytes.len() {
                let b = bytes[pos];
                pos += 1;
                if b == byte {
                    break;
                }
                if b == b'\\' {
                    pos = (pos + 1).min(bytes.len());
                }
            }
            Token::String
        } else if byte == b'@'
            || (byte == b'#'
                && (bytes[start..].starts_with(b"#[") || bytes[start..].starts_with(b"#![")))
        {
            if byte == b'#' {
                pos += if bytes[pos] == b'!' { 2 } else { 1 };
            }
            while bytes
                .get(pos)
                .is_some_and(|&b| identifier_byte(b) || b == b'.')
            {
                pos += 1;
            }
            Token::Attribute
        } else if byte.is_ascii_digit() {
            pos = number_end(bytes, pos);
            Token::Number
        } else if byte.is_ascii_alphabetic() || byte == b'_' {
            while bytes.get(pos).is_some_and(|&b| identifier_byte(b)) {
                pos += 1;
            }
            if keyword(&line[start..pos]) {
                Token::Keyword
            } else if bytes.get(pos) == Some(&b'!')
                && matches!(bytes.get(pos + 1), Some(b'(' | b'{' | b'['))
            {
                pos += 1;
                Token::Attribute
            } else if byte.is_ascii_uppercase() {
                Token::Type
            } else {
                continue;
            }
        } else {
            continue;
        };
        spans.push((start..pos, token));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_distinguishes_attributes_types_numbers_lifetimes_and_block_comments() {
        let mut block = false;
        let mut scan = |line: &str, language| {
            tokens(line, language, &mut block)
                .into_iter()
                .map(|(span, token)| (line[span].to_owned(), token))
                .collect::<Vec<_>>()
        };
        let rust = scan(
            "#[derive(Clone)] fn f<'a>(x: Size) { log!(0..42, 1.0e-9) /* λ",
            "rs",
        );
        assert_eq!(
            rust.iter()
                .map(|(s, t)| (s.as_str(), *t))
                .collect::<Vec<_>>(),
            [
                ("#[derive", Token::Attribute),
                ("Clone", Token::Type),
                ("fn", Token::Keyword),
                ("Size", Token::Type),
                ("log!", Token::Attribute),
                ("0", Token::Number),
                ("42", Token::Number),
                ("1.0e-9", Token::Number),
                ("/* λ", Token::Comment)
            ]
        );
        assert_eq!(scan("λ */ }", "rs")[0], ("λ */".to_owned(), Token::Comment));
        assert_eq!(scan("@dataclasses.dataclass", "py")[0].1, Token::Attribute);
        assert_eq!(scan("'single quoted'", "js")[0].1, Token::String);
    }
}
