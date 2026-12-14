//! Problems in a file, as `slate check` finds them: the parser's, each
//! underlined from its column to the end of its line's code.

use lsp_types::{Diagnostic, DiagnosticSeverity, Position, Range};

use crate::text;

pub fn diagnose(source: &str) -> Vec<Diagnostic> {
    let Err(errors) = slate::test_lang::parse(source) else {
        return Vec::new();
    };
    let lines: Vec<&str> = source.lines().collect();
    errors
        .into_iter()
        .map(|error| {
            let line = error.line.saturating_sub(1);
            let text = lines.get(line).copied().unwrap_or_default();
            let start = text::char_column(text, error.column);
            let end = text::utf16(text, text[..text::code_end(text)].trim_end().len()).max(start + 1);
            Diagnostic {
                range: Range::new(Position::new(line as u32, start), Position::new(line as u32, end)),
                severity: Some(DiagnosticSeverity::ERROR),
                source: Some("slate".into()),
                message: error.message,
                ..Default::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_reads_has_no_problems() {
        assert!(diagnose("test \"t\" {\n  tap #send\n}\n").is_empty());
    }

    #[test]
    fn every_problem_is_underlined_where_it_is() {
        let found = diagnose("test \"t\" {\n  tap #send\n  flap #send // a comment\n  wait 3\n}\n");
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].range, Range::new(Position::new(2, 2), Position::new(2, 12)), "{found:?}");
        assert_eq!(found[1].range.start.line, 3);
        assert!(found.iter().all(|found| !found.message.is_empty()));
    }
}
