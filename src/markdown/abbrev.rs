use std::mem::take;

use super::kramdown::ast::{Block, BlockKind, DlItem, Span, SpanKind};

/// kramdown abbreviations (`*[MUST]: <bcp14>`), longest first
///
/// kramdown collects abbreviation definitions from the whole document and then replaces every
/// occurrence in text (kramdown's `replace_abbreviations`, with kramdown-rfc's change that a space
/// in an abbreviation matches any run of whitespace). kramdown-rfc turns abbreviations titled
/// `<bcp14>` into `<bcp14>`; others aren't supported.
pub(crate) struct Abbreviations {
    keys: Vec<Vec<char>>,
}

impl Abbreviations {
    pub(crate) fn new(keys: impl IntoIterator<Item = String>) -> Self {
        let mut keys = keys
            .into_iter()
            .map(|k| k.chars().collect::<Vec<_>>())
            .collect::<Vec<_>>();
        keys.sort_by_key(|k| std::cmp::Reverse(k.len()));
        keys.dedup();
        Self { keys }
    }

    fn spans(&self, spans: &mut Vec<Span>) {
        let mut out = Vec::with_capacity(spans.len());
        for mut span in take(spans) {
            match &mut span.kind {
                SpanKind::Text(text) => {
                    let line = span.line;
                    out.extend(
                        self.split(text)
                            .into_iter()
                            .map(|kind| Span::new(kind, line)),
                    );
                    continue;
                }
                SpanKind::Em(c) | SpanKind::Strong(c) | SpanKind::Link(c) => self.spans(c),
                SpanKind::Html {
                    children,
                    raw: false,
                    ..
                } => self.spans(children),
                SpanKind::Footnote { content, .. } => self.blocks(content),
                _ => {}
            }
            out.push(span);
        }
        *spans = out;
    }

    pub(crate) fn blocks(&self, blocks: &mut [Block]) {
        for block in blocks {
            match &mut block.kind {
                BlockKind::P(p) => self.spans(&mut p.spans),
                BlockKind::Header(h) => self.spans(&mut h.spans),
                BlockKind::Blockquote(children) => self.blocks(children),
                BlockKind::List(list) => {
                    for item in &mut list.items {
                        self.blocks(&mut item.children);
                    }
                }
                BlockKind::Dl(items) => {
                    for item in items {
                        match item {
                            DlItem::Dt(term) => self.spans(&mut term.spans),
                            DlItem::Dd(item) => self.blocks(&mut item.children),
                        }
                    }
                }
                BlockKind::Table(table) => {
                    for section in &mut table.sections {
                        for row in &mut section.rows {
                            for cell in row {
                                self.spans(&mut cell.spans);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Split text into text and abbreviations, like kramdown's `replace_abbreviations`
    fn split(&self, text: &str) -> Vec<SpanKind> {
        let chars = text.chars().collect::<Vec<_>>();
        let mut out = Vec::new();
        let mut start = 0;
        let mut q = 0;
        while q < chars.len() {
            // `(?=(?:\W|^)abbreviation(?!\w))`
            if q > 0 && is_word(chars[q - 1]) {
                q += 1;
                continue;
            }
            // The lookahead needs some key followed by a word boundary, but the match then
            // takes the first key that matches at all
            let bounded = self.keys.iter().any(|key| {
                matches(key, &chars[q..])
                    .is_some_and(|n| !chars.get(q + n).is_some_and(|&c| is_word(c)))
            });
            if !bounded {
                q += 1;
                continue;
            }

            let n = self
                .keys
                .iter()
                .find_map(|key| matches(key, &chars[q..]))
                .unwrap();
            if q > start {
                out.push(SpanKind::Text(chars[start..q].iter().collect()));
            }
            out.push(SpanKind::Abbreviation(chars[q..q + n].iter().collect()));
            q += n;
            start = q;
        }

        if start < chars.len() {
            out.push(SpanKind::Text(chars[start..].iter().collect()));
        }
        out
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

/// Ruby's (ASCII) `\w`
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The length of the match of `key` at the start of `text`
///
/// Spaces in `key` match any run of whitespace (kramdown-rfc's `[\s\p{Z}]+`).
fn matches(key: &[char], text: &[char]) -> Option<usize> {
    let mut i = 0;
    for &k in key {
        match k {
            ' ' => {
                let n = text[i..].iter().take_while(|&&c| is_space(c)).count();
                if n == 0 {
                    return None;
                }
                i += n;
            }
            k if text.get(i) == Some(&k) => i += 1,
            _ => return None,
        }
    }
    Some(i)
}

/// `[\s\p{Z}]`
fn is_space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(text: &str) -> String {
        let abbrevs = Abbreviations::new(
            super::super::source::BCP14_KEYWORDS
                .iter()
                .map(|k| k.to_string()),
        );
        abbrevs
            .split(text)
            .into_iter()
            .map(|c| match c {
                SpanKind::Text(t) => t,
                SpanKind::Abbreviation(b) => format!("<{b}>"),
                _ => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn split() {
        assert_eq!(render("a MUST b"), "a <MUST> b");
        assert_eq!(render("MUSTY MUST"), "MUSTY <MUST>");
        assert_eq!(render("\"SHALL\nNOT\""), "\"<SHALL\nNOT>\"");
        // The boundary check accepts "MUST", but the longest key wins
        assert_eq!(render("MUST NOTE"), "<MUST NOT>E");
        assert_eq!(render("xMUST _MAY MAY_ MAY"), "xMUST _MAY MAY_ <MAY>");
        assert_eq!(render("éMUST"), "é<MUST>");
    }
}
