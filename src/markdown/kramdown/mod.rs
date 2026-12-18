use std::{collections::HashMap, mem::take};

use crate::markdown::header::idref_cleanup;
use ast::{Attrs, Block, BlockKind, DlItem, Ial, Item, get_attr, set_attr};
use scan::{is_space, is_word};
use span::SpanParser;

pub(crate) mod ast;
mod block;
mod entities;
mod scan;
pub(crate) mod span;

/// What kramdown collects across the whole document, for its two passes
///
/// This is a port of kramdown's Markdown parser (`Kramdown::Parser::Kramdown`), with the
/// extensions of kramdown-rfc's `RFC2629Kramdown` subclass. Like kramdown, parsing happens in two
/// passes. The block pass splits the text into a tree of blocks, keeping the text of paragraphs,
/// headers, table cells and definition terms unparsed; it also collects link, abbreviation and
/// footnote definitions and attribute list definitions, which apply to the whole document. The
/// span pass then parses that text into inline elements and applies attribute lists.
#[derive(Debug, Default)]
pub(crate) struct Context {
    /// Attribute list definitions (`{:name: ...}`)
    pub(crate) alds: HashMap<String, Ial>,
    /// Link definitions, by normalized ID
    pub(crate) link_defs: HashMap<String, LinkDef>,
    pub(crate) footnotes: HashMap<String, Vec<Block>>,
    /// Abbreviation definitions: text, title and line
    pub(crate) abbrevs: Vec<AbbrevDef>,
}

impl Context {
    /// The ALDs that kramdown-rfc's template defines, and link definitions for references
    pub(crate) fn new(reference_anchors: impl IntoIterator<Item = String>) -> Self {
        let mut ctx = Self::default();
        for (name, key, value) in [
            ("quote", "gi", "blockquote"),
            ("aside", "gi", "aside"),
            ("cref", "gi", "cref"),
            ("markers", "sourcecode-markers", "true"),
            ("unnumbered", "numbered", "false"),
            ("vspace", "vspace", "0"),
            ("removeinrfc", "removeinrfc", "true"),
            ("notoc", "toc", "exclude"),
            ("compact", "spacing", "compact"),
            ("noabbrev", "noabbrev", "true"),
        ] {
            ctx.alds.insert(
                name.to_owned(),
                Ial {
                    refs: Vec::new(),
                    attrs: vec![(key.to_owned(), value.to_owned())],
                },
            );
        }
        for anchor in reference_anchors {
            let href = format!("#{}", idref_cleanup(&anchor));
            ctx.link_defs.insert(
                normalize_link_id(&anchor),
                LinkDef {
                    url: href,
                    title: None,
                },
            );
        }
        ctx
    }

    /// A context for a separate Markdown fragment (kramdown-rfc's `process_markdown`)
    ///
    /// It only shares the link definitions.
    pub(crate) fn fragment(&self) -> Self {
        Self {
            link_defs: self.link_defs.clone(),
            ..Self::default()
        }
    }

    /// Parse a part of the document into blocks (the first pass)
    pub(crate) fn parse_blocks(&mut self, text: &str, line: usize) -> Vec<Block> {
        let text = adapt_source(text);
        block::BlockParser::new(self).parse(&text, line)
    }

    /// Parse the text in blocks into spans and apply attribute lists
    ///
    /// This is the second pass, kramdown's `update_tree`.
    pub(crate) fn update_tree(&mut self, blocks: &mut Vec<Block>) {
        let mut footnotes = take(&mut self.footnotes);
        for content in footnotes.values_mut() {
            self.update_blocks(content);
        }
        self.footnotes = footnotes;
        self.update_blocks(blocks);
    }

    fn update_blocks(&self, blocks: &mut Vec<Block>) {
        let mut out = Vec::<Block>::with_capacity(blocks.len());
        let mut last_blank = None::<usize>;
        for mut block in take(blocks) {
            match &mut block.kind {
                BlockKind::Eob(_) => continue,
                BlockKind::Blank(text) => {
                    if let Some(i) = last_blank {
                        if let BlockKind::Blank(prev) = &mut out[i].kind {
                            prev.push_str(text);
                        }
                        continue;
                    }
                    last_blank = Some(out.len());
                    out.push(block);
                    continue;
                }
                _ => last_blank = None,
            }

            let line = block.line;
            match &mut block.kind {
                BlockKind::P(p) => p.spans = SpanParser::parse(self, &p.raw, line),
                BlockKind::Header(h) => h.spans = SpanParser::parse(self, &h.raw, line),
                BlockKind::Blockquote(children) => self.update_blocks(children),
                BlockKind::List(list) => {
                    for item in &mut list.items {
                        self.update_item(item);
                    }
                }
                BlockKind::Dl(items) => {
                    for item in items {
                        match item {
                            DlItem::Dt(term) => {
                                term.spans = SpanParser::parse(self, &term.raw, term.line);
                                if let Some(ial) = &term.ial {
                                    self.apply_ial(&mut term.attrs, ial);
                                }
                            }
                            DlItem::Dd(item) => self.update_item(item),
                        }
                    }
                }
                BlockKind::Table(table) => {
                    for section in &mut table.sections {
                        for row in &mut section.rows {
                            for cell in row {
                                cell.spans = SpanParser::parse(self, &cell.raw, line);
                            }
                        }
                    }
                }
                _ => {}
            }
            if let Some(ial) = block.ial.clone() {
                self.apply_ial(&mut block.attrs, &ial);
            }
            out.push(block);
        }
        *blocks = out;
    }

    /// kramdown's `update_attr_with_ial`: ALD references first, then the attributes
    pub(crate) fn apply_ial(&self, attrs: &mut Attrs, ial: &Ial) {
        self.apply_ial_depth(attrs, ial, 0);
    }

    fn update_item(&self, item: &mut Item) {
        self.update_blocks(&mut item.children);
        if let Some(ial) = item.ial.clone() {
            self.apply_ial(&mut item.attrs, &ial);
        }
    }

    fn apply_ial_depth(&self, attrs: &mut Attrs, ial: &Ial, depth: usize) {
        if depth > 32 {
            return;
        }
        for r in &ial.refs {
            if let Some(ald) = self.alds.get(r) {
                self.apply_ial_depth(attrs, ald, depth + 1);
            }
        }
        for (k, v) in &ial.attrs {
            match k.as_str() {
                "class" => {
                    let old = get_attr(attrs, "class").unwrap_or_default();
                    set_attr(attrs, "class", format!("{old} {v}").trim_start().to_owned());
                }
                _ => set_attr(attrs, k, v.clone()),
            }
        }
    }
}

/// A link definition: URL and title
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LinkDef {
    pub(crate) url: String,
    pub(crate) title: Option<String>,
}

/// An abbreviation definition, `*[key]: title`
#[derive(Clone, Debug)]
pub(crate) struct AbbrevDef {
    pub(crate) key: String,
    pub(crate) title: String,
    /// Where it is defined
    pub(crate) line: usize,
}

/// kramdown's `normalize_link_id`
pub(crate) fn normalize_link_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    let mut space = false;
    for c in id.chars() {
        if is_space(c) {
            space = true;
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.extend(c.to_lowercase());
    }
    if space {
        out.push(' ');
    }
    out
}

/// kramdown's `adapt_source`: normalized line endings and a final newline
fn adapt_source(text: &str) -> String {
    let mut out = text.replace("\r\n", "\n").replace('\r', "\n");
    while out.ends_with('\n') {
        out.pop();
    }
    out.push('\n');
    out
}

/// kramdown's `parse_attribute_list`
///
/// The list holds `#id`, `.class`, `key="value"` and ALD references, separated by whitespace.
pub(crate) fn parse_attribute_list(s: &str, opts: &mut Ial) {
    if s.trim().is_empty() || s.trim() == ":" {
        return;
    }

    let chars = s.char_indices().collect::<Vec<_>>();
    let len = s.len();
    // `(?=\s|\Z)`
    let boundary = |end: usize| {
        end == len || s[end..].starts_with(is_space) || (end + 1 == len && s.ends_with('\n'))
    };

    let mut k = 0;
    while k < chars.len() {
        let (start, _) = chars[k];
        if k > 0 && !is_space(chars[k - 1].1) {
            k += 1;
            continue;
        }
        let rest = &s[start..];
        if let Some(kv) = KeyValue::parse(rest).filter(|kv| boundary(start + kv.len)) {
            set_attr(&mut opts.attrs, &kv.key, kv.value);
            k = chars.partition_point(|(i, _)| *i < start + kv.len);
            continue;
        }
        let name_len = rest
            .char_indices()
            .take_while(|(i, c)| match i {
                0 => is_word(*c),
                _ => is_word(*c) || *c == '-',
            })
            .map(|(i, c)| i + c.len_utf8())
            .last();
        if let Some(n) = name_len.filter(|n| boundary(start + n)) {
            opts.refs.push(rest[..n].to_owned());
            k = chars.partition_point(|(i, _)| *i < start + n);
            continue;
        }
        if let Some(n) = id_or_class(rest).filter(|n| boundary(start + n)) {
            for item in id_or_class_items(&rest[..n]) {
                match item {
                    (true, id) => set_attr(&mut opts.attrs, "id", id.to_owned()),
                    (false, class) => {
                        let old = get_attr(&opts.attrs, "class")
                            .unwrap_or_default()
                            .to_owned();
                        set_attr(
                            &mut opts.attrs,
                            "class",
                            format!("{old} {class}").trim_start().to_owned(),
                        );
                    }
                }
            }
            k = chars.partition_point(|(i, _)| *i < start + n);
            continue;
        }
        k += 1;
    }
}

/// A key-value pair of an attribute list, `key="value"`
struct KeyValue {
    /// The length of the match
    len: usize,
    key: String,
    /// The value, unescaped
    value: String,
}

impl KeyValue {
    /// `ALD_TYPE_KEY_VALUE_PAIR` at the start of `s`
    fn parse(s: &str) -> Option<Self> {
        let name = s
            .char_indices()
            .take_while(|(i, c)| match i {
                0 => is_word(*c),
                _ => is_word(*c) || *c == '-',
            })
            .map(|(i, c)| i + c.len_utf8())
            .last()?;
        let after = s[name..].strip_prefix('=')?;
        let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let body_start = name + 2;
        let body = &s[body_start..];
        let mut j = 0;
        let bytes = body.as_bytes();
        while j < body.len() {
            let c = body[j..].chars().next()?;
            if c == quote {
                let end = body_start + j + 1;
                let ok = end == s.len()
                    || s[end..].starts_with(is_space)
                    || (end + 1 == s.len() && s.ends_with('\n'));
                if ok {
                    let raw = &body[..j];
                    let value = raw
                        .replace("\\}", "}")
                        .replace(&format!("\\{quote}"), &quote.to_string());
                    return Some(Self {
                        len: end,
                        key: s[..name].to_owned(),
                        value,
                    });
                }
            }
            if bytes[j] == b'\\'
                && (body[j + 1..].starts_with('}') || body[j + 1..].starts_with(quote))
            {
                j += 2;
                continue;
            }
            if c == '}' || c == '\x02' {
                return None;
            }
            j += c.len_utf8();
        }
        None
    }
}

/// `ALD_TYPE_ID_OR_CLASS_MULTI`: the length of a run of `#id` and `.class`
fn id_or_class(s: &str) -> Option<usize> {
    let mut j = 0;
    loop {
        let rest = &s[j..];
        if let Some(id) = rest.strip_prefix('#') {
            let mut chars = id.chars();
            if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
                break;
            }
            let n = 1 + id[1..]
                .chars()
                .take_while(|c| is_word(*c) || *c == ':' || *c == '-')
                .map(char::len_utf8)
                .sum::<usize>();
            j += 1 + n;
        } else if let Some(class) = rest.strip_prefix('.') {
            let n = class
                .chars()
                .take_while(|c| !is_space(*c) && *c != '.' && *c != '#')
                .map(char::len_utf8)
                .sum::<usize>();
            if n == 0 {
                break;
            }
            j += 1 + n;
        } else {
            break;
        }
    }
    (j > 0).then_some(j)
}

/// The `#id` (true) and `.class` (false) items of a run
fn id_or_class_items(s: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut j = 0;
    while j < s.len() {
        let is_id = s[j..].starts_with('#');
        let body = &s[j + 1..];
        let n = body
            .char_indices()
            .find(|(_, c)| {
                *c == '#' || *c == '.' || (is_id && !(is_word(*c) || *c == ':' || *c == '-'))
            })
            .map_or(body.len(), |(i, _)| i);
        out.push((is_id, &body[..n]));
        j += 1 + n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribute_lists() {
        let mut ial = Ial::default();
        parse_attribute_list(
            r#" #fig-a title="A \"quoted\" title" .x.y spacing='compact' quote"#,
            &mut ial,
        );
        assert_eq!(
            ial.attrs,
            [
                ("id".to_owned(), "fig-a".to_owned()),
                ("title".to_owned(), "A \"quoted\" title".to_owned()),
                ("class".to_owned(), "x y".to_owned()),
                ("spacing".to_owned(), "compact".to_owned()),
            ]
        );
        assert_eq!(ial.refs, ["quote"]);

        let mut ial = Ial::default();
        parse_attribute_list("title=\"a b\" x=unquoted", &mut ial);
        assert_eq!(ial.attrs, [("title".to_owned(), "a b".to_owned())]);
    }

    #[test]
    fn link_ids() {
        assert_eq!(normalize_link_id("Foo  \n Bar"), "foo bar");
    }
}
