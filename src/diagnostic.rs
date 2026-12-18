use std::{
    fmt::{self, Write},
    ops::Range,
};

/// A message about a file, optionally about a byte range of its source
///
/// This renders as a compiler-style error message that points into the file:
///
/// ```text
/// error: images are not supported
///   --> draft.md:10:16
///    |
/// 10 | Some text with ![an image](x.png) inline.
///    |                ^^^^^^^^^^^^^^^^^^
/// ```
pub(crate) struct Diagnostic<'a> {
    /// The file name as shown to the user
    pub file: &'a str,
    pub source: &'a str,
    pub message: &'a str,
    pub span: Option<Range<usize>>,
}

impl fmt::Display for Diagnostic<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(span) = self.span.clone().filter(|s| s.start <= self.source.len()) else {
            return write!(f, "error: {}: {}", self.file, self.message);
        };

        let start = floor_char_boundary(self.source, span.start);
        let line_start = self.source[..start].rfind('\n').map_or(0, |i| i + 1);
        let line_end = self.source[start..]
            .find('\n')
            .map_or(self.source.len(), |i| start + i);
        let line_no = self.source[..start].matches('\n').count() + 1;
        let text = self.source[line_start..line_end].trim_end_matches('\r');
        let col = self.source[line_start..start].chars().count() + 1;
        let end = floor_char_boundary(self.source, span.end.clamp(start, line_start + text.len()));
        let width = self.source[start..end].chars().count().max(1);

        let gutter = line_no.to_string().len();
        let pad = " ".repeat(gutter);
        writeln!(f, "error: {}", self.message)?;
        writeln!(f, "{pad}--> {}:{line_no}:{col}", self.file)?;
        writeln!(f, "{pad} |")?;
        // Tabs are shown as single spaces, so that the marker lines up
        writeln!(f, "{line_no} | {}", text.replace('\t', " "))?;
        let mut marker = String::new();
        for _ in 1..col {
            marker.push(' ');
        }
        for _ in 0..width {
            marker.push('^');
        }
        write!(f, "{pad} | {marker}")
    }
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The byte offset where (1-based) line `line` starts, if the source has that many lines
pub(crate) fn line_start(source: &str, line: usize) -> Option<usize> {
    if line == 0 {
        return None;
    }
    let mut offset = 0;
    for _ in 1..line {
        offset += source[offset..].find('\n')? + 1;
    }
    Some(offset)
}

/// Where `needle` first occurs, from the start of (1-based) line `line`
///
/// This looks no further than `max_lines` lines. Without a needle, it's the content of that line.
pub(crate) fn find_on_line(
    source: &str,
    line: usize,
    needle: Option<&str>,
    max_lines: usize,
) -> Option<Range<usize>> {
    let start = line_start(source, line)?;
    let Some(needle) = needle.filter(|n| !n.is_empty()) else {
        let rest = &source[start..];
        let end = rest.find('\n').unwrap_or(rest.len());
        let content = rest[..end].trim_end();
        let indent = content.len() - content.trim_start().len();
        return Some(start + indent..start + content.len().max(indent));
    };

    let limit = (0..max_lines)
        .try_fold(start, |at, _| source[at..].find('\n').map(|i| at + i + 1))
        .unwrap_or(source.len());
    let found = source[start..limit].find(needle)?;
    Some(start + found..start + found + needle.len())
}

/// Render a diagnostic to a string (for errors that are passed around as strings)
pub(crate) fn render(
    file: &str,
    source: &str,
    message: &str,
    span: Option<Range<usize>>,
) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{}",
        Diagnostic {
            file,
            source,
            message,
            span
        }
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_span() {
        let source = "one\ntwo ![x](y) three\n";
        let span = find_on_line(source, 2, Some("![x](y)"), 1);
        assert_eq!(
            render("a.md", source, "images are not supported", span),
            "error: images are not supported\n --> a.md:2:5\n  |\n2 | two ![x](y) three\n  |     ^^^^^^^"
        );
    }

    #[test]
    fn whole_line_without_needle() {
        let source = "one\n  two  \n";
        assert_eq!(find_on_line(source, 2, None, 1), Some(6..9));
    }

    #[test]
    fn needle_on_later_line() {
        let source = "a\nb\nc=1\n";
        assert_eq!(find_on_line(source, 1, Some("c="), 5), Some(4..6));
        assert_eq!(find_on_line(source, 1, Some("c="), 2), None);
    }

    #[test]
    fn no_span() {
        assert_eq!(render("a.xml", "", "oops", None), "error: a.xml: oops");
    }
}
