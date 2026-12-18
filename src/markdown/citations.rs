use std::collections::HashMap;

use super::kramdown::span::{normalize_space, sections_full, txt_closes};

/// kramdown-rfc's citation preprocessing
///
/// Before parsing, kramdown-rfc rewrites `{{!RFC2119}}` and `{{?RFC9000}}` in the text of every
/// section to `{{RFC2119}}`, recording the reference as normative or informative. A reference that
/// is cited both ways is normative. `{{-alias}}` is replaced by the anchor the alias stands for,
/// and `{{X=RFC1234}}` defines what `X` refers to.
#[derive(Debug, Default)]
pub(crate) struct Citations {
    /// Anchors cited with `!` or `?`, in order, and whether they are normative
    pub(crate) cited: Vec<(String, bool)>,
    /// `{{X=bibref}}`
    pub(crate) bibrefs: HashMap<String, String>,
    /// `{{-alias}}` replacements
    pub(crate) aliases: HashMap<String, String>,
}

impl Citations {
    /// Rewrite the citations in a section's text
    pub(crate) fn preprocess(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut pos = 0;
        while let Some(i) = text[pos..].find("{{") {
            let start = pos + i;
            out.push_str(&text[pos..start]);
            let body = &text[start + 2..];
            match body.find("}}").and_then(|close| {
                let inner = &body[..close];
                self.citation(inner).map(|replacement| (close, replacement))
            }) {
                Some((close, replacement)) => {
                    out.push_str("{{");
                    out.push_str(&replacement);
                    out.push_str("}}");
                    pos = start + 2 + close + 2;
                }
                None => {
                    out.push('{');
                    pos = start + 1;
                }
            }
        }
        out.push_str(&text[pos..]);
        out
    }

    fn note(&mut self, anchor: &str, normative: bool) {
        match self.cited.iter_mut().find(|(a, _)| a == anchor) {
            Some((_, n)) => *n |= normative,
            None => self.cited.push((anchor.to_owned(), normative)),
        }
    }

    /// The rewritten inside of `{{...}}` if it is a citation
    fn citation(&mut self, inner: &str) -> Option<String> {
        for (m, marker) in inner
            .char_indices()
            .filter(|(_, c)| matches!(c, '!' | '?' | '-'))
        {
            let before = &inner[..m];
            let (prefix, subref) = match before.strip_suffix('@') {
                Some(b) => {
                    let run = b
                        .chars()
                        .rev()
                        .take_while(|&c| is_ref_char(c) || c == '/')
                        .map(char::len_utf8)
                        .sum::<usize>();
                    if run == 0 {
                        continue;
                    }
                    (&b[..b.len() - run], &before[b.len() - run..])
                }
                None => (before, ""),
            };
            if !prefix.is_empty() {
                let norm = normalize_space(prefix);
                let Some(secs) = norm.strip_suffix(" of ") else {
                    continue;
                };
                if !prefix.ends_with(is_ws) || !sections_full(secs) {
                    continue;
                }
            }

            let mut rest = &inner[m + 1..];
            let (norminform, replacing) = match marker {
                '-' => (None, true),
                c => match rest.strip_prefix('-') {
                    Some(r) => {
                        rest = r;
                        (Some(c), true)
                    }
                    None => (Some(c), false),
                },
            };
            let word_len = rest
                .chars()
                .take_while(|&c| is_ref_char(c))
                .map(char::len_utf8)
                .sum::<usize>();
            if word_len == 0 {
                continue;
            }
            let word = &rest[..word_len];
            let mut rest = &rest[word_len..];
            let mut bibref = None;
            if let Some(r) = rest.strip_prefix('=') {
                let n = r
                    .chars()
                    .take_while(|&c| is_ref_char(c) || c == '/')
                    .map(char::len_utf8)
                    .sum::<usize>();
                if n > 0 {
                    bibref = Some(&r[..n]);
                    rest = &r[n..];
                }
            }
            let Some((txt, suffix)) = text_and_suffix(rest) else {
                continue;
            };

            let anchor = match replacing {
                true => match self.aliases.get(word) {
                    Some(a) => a.clone(),
                    None => format!("-{word}"),
                },
                false => word.to_owned(),
            };
            if let Some(bibref) = bibref {
                self.bibrefs
                    .entry(anchor.clone())
                    .or_insert_with(|| bibref.to_owned());
            }
            if let Some(c) = norminform {
                self.note(&anchor, c == '!');
            }
            return Some(format!("{prefix}{subref}{anchor}{txt}{suffix}"));
        }
        None
    }
}

/// `[\w._\-]`
fn is_ref_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')
}

/// `[ \s]`
fn is_ws(c: char) -> bool {
    c == '\u{a0}' || matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// What may follow the anchor, each optional
///
/// That is ` (text)` and a section suffix (`, Section 1` or ` (Section 1)`).
fn text_and_suffix(rest: &str) -> Option<(&str, &str)> {
    if suffix_ok(rest) {
        return Some(("", rest));
    }
    let after = rest.strip_prefix(" (")?;
    for close in txt_closes(after) {
        let end = 2 + close + 1;
        if suffix_ok(&rest[end..]) {
            return Some((&rest[..end], &rest[end..]));
        }
    }
    None
}

fn suffix_ok(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if let Some(r) = s.strip_prefix(',') {
        let t = r.trim_start_matches(is_ws);
        return t.len() < r.len() && sections_full(&normalize_space(t));
    }
    let t = s.trim_start_matches(is_ws);
    if t.len() == s.len() {
        return false;
    }
    match t.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) => sections_full(&normalize_space(inner)),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citations() {
        let mut c = Citations::default();
        let text = c.preprocess(
            "a {{!RFC2119}} b {{?RFC9000}} {{Section 3 of ?RFC9420}} {{?RFC9420, Section 2}} \
             {{RFC1}} {{?x=RFC7}} {{?RFC9000}} {{!RFC9000}} {{?I-D.foo (text)}}",
        );
        assert_eq!(
            text,
            "a {{RFC2119}} b {{RFC9000}} {{Section 3 of RFC9420}} {{RFC9420, Section 2}} \
             {{RFC1}} {{x}} {{RFC9000}} {{RFC9000}} {{I-D.foo (text)}}"
        );
        assert_eq!(
            c.cited,
            [
                ("RFC2119".to_owned(), true),
                ("RFC9000".to_owned(), true),
                ("RFC9420".to_owned(), false),
                ("x".to_owned(), false),
                ("I-D.foo".to_owned(), false),
            ]
        );
        assert_eq!(c.bibrefs["x"], "RFC7");
    }
}
