//! Lines and positions. LSP counts columns in UTF-16 code units; the parser
//! counts characters and Rust indexes bytes, so every column crosses here.

use lsp_types::{Position, Range};

/// The byte where a line's code ends: at a `//` comment outside quotes, or
/// at its end.
pub fn code_end(line: &str) -> usize {
    let mut quoted = false;
    let mut escaped = false;
    let bytes = line.as_bytes();
    for (at, &byte) in bytes.iter().enumerate() {
        if quoted {
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => quoted = false,
                _ => {}
            }
        } else if byte == b'"' {
            quoted = true;
        } else if byte == b'/' && bytes.get(at + 1) == Some(&b'/') {
            return at;
        }
    }
    line.len()
}

/// A line's code without its comment or the space around it, and the byte
/// the code starts at.
pub fn code(line: &str) -> (usize, &str) {
    let code = &line[..code_end(line)];
    let start = code.len() - code.trim_start().len();
    (start, code.trim())
}

/// The UTF-16 column of a byte in `line`.
pub fn utf16(line: &str, byte: usize) -> u32 {
    line[..byte.min(line.len())].encode_utf16().count() as u32
}

/// The byte at a UTF-16 column of `line`, its end when past it.
pub fn byte_at(line: &str, column: u32) -> usize {
    let mut units = 0;
    for (at, c) in line.char_indices() {
        if units >= column {
            return at;
        }
        units += c.len_utf16() as u32;
    }
    line.len()
}

/// The UTF-16 column of a character column counted from 1, as the parser
/// gives them.
pub fn char_column(line: &str, column: usize) -> u32 {
    let byte = line.char_indices().nth(column.saturating_sub(1)).map_or(line.len(), |(at, _)| at);
    utf16(line, byte)
}

/// A range on one line (from 0), between two bytes of it.
pub fn range(lines: &[&str], line: usize, start: usize, end: usize) -> Range {
    let text = lines.get(line).copied().unwrap_or_default();
    Range::new(Position::new(line as u32, utf16(text, start)), Position::new(line as u32, utf16(text, end)))
}

/// Whether `c` goes in a name: a function, screen, field or alias, or a
/// screen's field written `inbox.compose`.
pub fn name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || c == '.'
}

/// The name around `byte` of `line`, as its bytes.
pub fn name_at(line: &str, byte: usize) -> Option<(usize, usize)> {
    let byte = byte.min(line.len());
    let start = line[..byte].char_indices().rev().take_while(|(_, c)| name_char(*c)).last().map_or(byte, |(at, _)| at);
    let end = line[byte..].char_indices().find(|(_, c)| !name_char(*c)).map_or(line.len(), |(at, _)| byte + at);
    // `#send` is an id, not a name.
    let before = line[..start].chars().next_back();
    (end > start
        && before != Some('#')
        && before != Some('"')
        && line[start..].starts_with(|c: char| !c.is_ascii_digit()))
    .then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_starts_outside_quotes() {
        assert_eq!(code_end(r#"click #a // b"#), 9);
        assert_eq!(code_end(r#"type "http://x" // y"#), 16);
        assert_eq!(code_end(r#"type "a\"//" x"#), 14);
        assert_eq!(code("   tap #x  // hi"), (3, "tap #x"));
    }

    #[test]
    fn columns_cross_utf16() {
        let line = "type \"é😀\" into #x";
        let at = line.find("into").unwrap();
        assert_eq!(utf16(line, at), 11);
        assert_eq!(byte_at(line, 11), at);
        assert_eq!(char_column(line, 11), 11);
        assert_eq!(byte_at(line, 99), line.len());
    }

    #[test]
    fn a_name_is_found_around_a_byte() {
        let line = "  type who into inbox.compose";
        let at = line.find("compose").unwrap();
        assert_eq!(name_at(line, at).map(|(s, e)| &line[s..e]), Some("inbox.compose"));
        assert_eq!(name_at("tap #send", 6), None);
        assert_eq!(name_at("wait 300ms", 7), None);
    }
}
