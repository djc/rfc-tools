use std::iter::once;

use crate::{
    diagnostic::{find_on_line, line_start, render},
    prep::v2v3::{normalize_attributes, rfc_element},
    xml::{Content, model},
};
use citations::Citations;
use convert::Converter;
use header::{Header, reference};
use kramdown::{Context, ast::Block};

mod abbrev;
mod citations;
mod convert;
mod header;
pub(crate) mod kramdown;
mod math;
mod source;
mod yaml;

/// Options for converting kramdown-rfc Markdown to RFCXML
#[derive(Clone, Debug)]
pub struct MarkdownOptions {
    /// Directory with bibxml references (`reference.RFC.2119.xml`, ...)
    ///
    /// Like kramdown-rfc's `KRAMDOWN_REFCACHEDIR`; nothing is fetched from the network.
    pub refcache: Option<std::path::PathBuf>,
    /// The document date if the header doesn't give one
    pub today: crate::prep::Date,
}

impl MarkdownOptions {
    /// Convert a kramdown-rfc document to RFCXML
    ///
    /// A kramdown-rfc document is a YAML header followed by Markdown sections, separated by marker
    /// lines (`--- abstract`, `--- note_Name`, `--- middle`, `--- back`). Like kramdown-rfc, this
    /// expands boilerplate, splits the sections, rewrites citations, parses the Markdown with a
    /// port of kramdown's parser and converts the result into the RFCXML model. The YAML header
    /// supplies the front matter and the references.
    pub fn parse(&self, source: &str) -> Result<model::Rfc, MarkdownError> {
        let source = source::Source::new(source);
        self.parse_document(&source.text).map_err(|mut e| {
            e.line = source.input_line(e.line);
            e
        })
    }

    fn parse_document(&self, text: &str) -> Result<model::Rfc, MarkdownError> {
        let doc = Document::split(text)?;
        let mut header = Header::parse(doc.yaml, 2)?;
        for key in ["venue", "contributor", "ref", "entity", "bibxml"] {
            if header.has(key) {
                return Err(MarkdownError::new(
                    1,
                    format!("the YAML header's {key:?} is not supported"),
                )
                .at(format!("{key}:")));
            }
        }
        let mut root = header.rfc(self.today)?;

        // Citations are rewritten in every section's text before parsing
        let mut citations = Citations::default();
        let parts = doc
            .parts
            .into_iter()
            .filter(|(label, _)| label != "fluff")
            .map(|(label, segments)| {
                let segments = segments
                    .into_iter()
                    .map(|(text, line)| (citations.preprocess(text), line))
                    .collect::<Vec<_>>();
                (label, segments)
            })
            .collect::<Vec<_>>();

        // kramdown-rfc adds cited references to the header's lists (replacing what's there)
        let mut normative = header.references("normative");
        let mut informative = header.references("informative");
        for (anchor, is_normative) in &citations.cited {
            let list = match is_normative {
                true => &mut normative,
                false => &mut informative,
            };
            match list.iter_mut().find(|(k, _)| k == anchor) {
                Some((_, v)) => *v = yaml::Value::Null,
                None => list.push((anchor.clone(), yaml::Value::Null)),
            }
        }

        // Parse all parts first: definitions apply to the whole document
        let anchors = normative.iter().chain(&informative).map(|(k, _)| k.clone());
        let mut ctx = Context::new(anchors);
        let mut parse = |label: &str| -> Vec<Block> {
            let mut blocks = Vec::new();
            for (l, segments) in &parts {
                if l != label {
                    continue;
                }
                for (text, line) in segments {
                    // Each section starts with a <?line?> processing instruction
                    let text = format!("<?line {line}?>\n{text}");
                    blocks.extend(ctx.parse_blocks(&text, line - 1));
                }
            }
            blocks
        };
        let mut r#abstract = parse("abstract");
        let note_labels = parts
            .iter()
            .map(|(l, _)| l.clone())
            .filter(|l| l.starts_with("note_") || l.starts_with("to_be_removed_note_"))
            .collect::<Vec<_>>();
        let mut notes = note_labels
            .iter()
            .map(|l| (l.clone(), parse(l)))
            .collect::<Vec<_>>();
        let mut middle = parse("middle");
        let mut back = parse("back");
        let mut contributors = parse("contributor");
        let has_contributors = parts.iter().any(|(l, _)| l == "contributor");

        for blocks in [&mut r#abstract, &mut middle, &mut back, &mut contributors]
            .into_iter()
            .chain(notes.iter_mut().map(|(_, b)| b))
        {
            ctx.update_tree(blocks);
        }

        // Abbreviations
        for def in &ctx.abbrevs {
            let (key, title) = (&def.key, &def.title);
            if title != "<bcp14>" {
                return Err(MarkdownError::new(
                    def.line,
                    format!("abbreviation {key:?} with title {title:?}: only <bcp14> is supported"),
                )
                .at(format!("*[{key}]")));
            }
        }
        let abbreviations = abbrev::Abbreviations::new(ctx.abbrevs.iter().map(|a| a.key.clone()));
        if !abbreviations.is_empty() {
            for blocks in [&mut r#abstract, &mut middle, &mut back, &mut contributors]
                .into_iter()
                .chain(notes.iter_mut().map(|(_, b)| b))
            {
                abbreviations.blocks(blocks);
            }
        }

        // Conversion, in the order of kramdown-rfc's template
        let mut conv = Converter::new(&ctx);
        let mut front_items = Vec::new();
        let abstract_content =
            conv.flat_blocks::<model::AbstractChild>(&r#abstract, "the abstract")?;
        if !abstract_content.is_empty() {
            front_items.push(model::FrontChild::Abstract(model::Abstract {
                content: abstract_content,
                ..Default::default()
            }));
        }
        for (label, blocks) in &notes {
            let (name, remove) = match label.strip_prefix("to_be_removed_note_") {
                Some(name) => (name, true),
                None => (label.strip_prefix("note_").unwrap_or(label), false),
            };
            let mut content = vec![Content::Element(model::NoteChild::Name(model::Name {
                content: vec![Content::Text(name.replace('_', " "))],
                ..Default::default()
            }))];
            content.extend(conv.flat_blocks::<model::NoteChild>(blocks, "a note")?);
            front_items.push(model::FrontChild::Note(model::Note {
                remove_in_rfc: remove.then(|| "true".to_owned()),
                content,
                ..Default::default()
            }));
        }
        let middle = conv.sections(&middle)?;
        let back_sections = conv.sections(&back)?;
        let mut back_content = Vec::new();
        for references in self.references(normative, informative, &citations)? {
            back_content.push(Content::Element(model::BackChild::References(references)));
        }
        for section in back_sections {
            back_content.push(Content::Element(model::BackChild::Section(section)));
        }
        if has_contributors {
            let mut section = model::Section {
                anchor: Some("contributors".to_owned()),
                numbered: Some("false".to_owned()),
                toc: Some("include".to_owned()),
                remove_in_rfc: Some("false".to_owned()),
                content: vec![Content::Element(model::SectionChild::Name(model::Name {
                    content: vec![Content::Text("Contributors".to_owned())],
                    ..Default::default()
                }))],
                ..Default::default()
            };
            for item in
                conv.flat_blocks::<model::SectionChild>(&contributors, "the contributors")?
            {
                section.content.push(item);
            }
            back_content.push(Content::Element(model::BackChild::Section(section)));
        }

        for item in root.content.iter_mut() {
            if let Content::Element(model::RfcChild::Front(front)) = item {
                front
                    .content
                    .extend(front_items.drain(..).map(Content::Element));
            }
        }
        root.content
            .push(Content::Element(model::RfcChild::Middle(model::Middle {
                content: middle
                    .into_iter()
                    .map(|s| Content::Element(model::MiddleChild::Section(s)))
                    .collect(),
                ..Default::default()
            })));
        root.content
            .push(Content::Element(model::RfcChild::Back(model::Back {
                content: back_content,
                ..Default::default()
            })));

        // What xml2rfc's v2→v3 conversion adds to kramdown-rfc's output
        root.version = Some("3".to_owned());
        rfc_element(&mut root);
        normalize_attributes(&mut root);
        Ok(root)
    }

    /// The references sections, in the structure of kramdown-rfc's template
    fn references(
        &self,
        normative: Vec<(String, yaml::Value)>,
        informative: Vec<(String, yaml::Value)>,
        citations: &Citations,
    ) -> Result<Vec<model::References>, MarkdownError> {
        let mut nested = Vec::new();
        for (title, anchor, list) in [
            (
                "Normative References",
                "sec-normative-references",
                normative,
            ),
            (
                "Informative References",
                "sec-informative-references",
                informative,
            ),
        ] {
            if list.is_empty() {
                continue;
            }
            let mut content = vec![Content::Element(model::ReferencesChild::Name(text_name(
                title,
            )))];
            for (k, v) in &list {
                let bibref = citations.bibrefs.get(k).map(String::as_str);
                if let Some(reference) = reference(k, Some(v), bibref, self)? {
                    content.push(Content::Element(model::ReferencesChild::Reference(
                        reference,
                    )));
                }
            }
            nested.push(model::References {
                anchor: Some(anchor.to_owned()),
                content,
                ..Default::default()
            });
        }

        Ok(match nested.len() {
            2 => vec![model::References {
                anchor: Some("sec-combined-references".to_owned()),
                content: once(Content::Element(model::ReferencesChild::Name(text_name(
                    "References",
                ))))
                .chain(
                    nested
                        .into_iter()
                        .map(|r| Content::Element(model::ReferencesChild::References(r))),
                )
                .collect(),
                ..Default::default()
            }],
            _ => nested,
        })
    }
}

impl Default for MarkdownOptions {
    fn default() -> Self {
        Self {
            refcache: None,
            today: crate::prep::Date::today(),
        }
    }
}

/// An error converting Markdown, with where it is in the input
#[derive(Debug, thiserror::Error)]
#[error("line {line}: {message}")]
pub struct MarkdownError {
    /// The (1-based) line of the input where the problem is (0 if unknown)
    ///
    /// For a problem with a construct, the line where the construct starts.
    pub line: usize,
    pub message: String,
    /// Text of the input that the problem is about, at or after `line`
    pub snippet: Option<String>,
    /// The (1-based) column on `line`, if known exactly
    pub column: Option<usize>,
}

impl MarkdownError {
    pub(crate) fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
            snippet: None,
            column: None,
        }
    }

    /// Point at a (1-based) line and column
    pub(crate) fn at_column(mut self, line: usize, column: usize) -> Self {
        self.line = line;
        self.column = Some(column);
        self
    }

    /// Point at `snippet`, the text of the input this is about
    pub(crate) fn at(mut self, snippet: impl Into<String>) -> Self {
        self.snippet = Some(snippet.into());
        self
    }

    /// Render for the user, with the input's source
    pub fn render(&self, file: &str, source: &str) -> String {
        render(file, source, &self.message, self.span(source))
    }

    /// The byte range of `source` (the input) that this is about
    ///
    /// That is the snippet if it can be found, otherwise the line.
    pub fn span(&self, source: &str) -> Option<std::ops::Range<usize>> {
        if let Some(column) = self.column {
            let start = line_start(source, self.line)?;
            let line = &source[start..];
            let line = &line[..line.find('\n').unwrap_or(line.len())];
            let offset = line
                .char_indices()
                .nth(column.saturating_sub(1))
                .map_or(line.len(), |(i, _)| i);
            let len = line[offset..].chars().next().map_or(0, char::len_utf8);
            return Some(start + offset..start + offset + len);
        }
        find_on_line(source, self.line, self.snippet.as_deref(), 40)
            .or_else(|| find_on_line(source, self.line, None, 1))
    }
}

/// The YAML header and the Markdown sections by label: their text and the line each starts at
struct Document<'a> {
    yaml: &'a str,
    parts: Vec<(String, Vec<(&'a str, usize)>)>,
}

impl Document<'_> {
    /// Split a document into sections, like kramdown-rfc's `RE_SECTION`
    ///
    /// `--- label` starts a section (`---` alone goes back to the previous one), and sections with the
    /// same label are concatenated.
    fn split(source: &str) -> Result<Document<'_>, MarkdownError> {
        let lines = source.split_inclusive('\n').collect::<Vec<_>>();
        let mut offsets = Vec::with_capacity(lines.len() + 1);
        let mut offset = 0;
        for line in &lines {
            offsets.push(offset);
            offset += line.len();
        }
        offsets.push(offset);

        if !source.starts_with("---") {
            return Err(MarkdownError::new(
                1,
                "expected a YAML header starting with ---",
            ));
        }

        let mut sections = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            let Some(label) = marker_label(lines[i]) else {
                break;
            };
            // The content is at least one line, up to the next marker
            let start = i + 1;
            if start >= lines.len() {
                break;
            }
            let mut end = start + 1;
            while end < lines.len() && !is_marker(lines[end]) {
                end += 1;
            }
            sections.push(Section { label, start, end });
            i = end;
        }

        let Some(&Section {
            start: yaml_start,
            end: yaml_end,
            ..
        }) = sections.first()
        else {
            return Err(MarkdownError::new(
                1,
                "expected a YAML header starting with ---",
            ));
        };
        let yaml = &source[offsets[yaml_start]..offsets[yaml_end]];

        let mut parts = Vec::<(String, Vec<_>)>::new();
        let mut labels = Vec::new();
        for Section { label, start, end } in sections.into_iter().skip(1) {
            match label {
                Some((name, raw)) => {
                    if raw {
                        return Err(MarkdownError::new(
                            start,
                            format!("raw XML sections (--- {name}-) are not supported"),
                        )
                        .at("---"));
                    }
                    labels.push(name.to_owned());
                }
                None => {
                    labels.pop();
                }
            }
            let Some(current) = labels.last() else {
                continue;
            };
            let text = &source[offsets[start]..offsets[end]];
            match parts.iter_mut().find(|(l, _)| l == current) {
                Some((_, segments)) => segments.push((text, start + 1)),
                None => parts.push((current.clone(), vec![(text, start + 1)])),
            }
        }

        Ok(Document { yaml, parts })
    }
}

/// The label of a section marker line
///
/// `Some(None)` for `---`, `Some(Some((label, raw)))` for `--- label` (`raw` for `--- label-`).
fn marker_label(line: &str) -> Option<Option<(&str, bool)>> {
    let rest = line.strip_prefix("---")?;
    let content = rest.trim_end_matches(['\n', '\r']);
    let trimmed = content.trim_start_matches(' ');
    if trimmed.trim_end_matches(' ').is_empty() {
        return Some(None);
    }
    if trimmed.len() == content.len() {
        return None;
    }
    let word_len = trimmed
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .count();
    if word_len == 0 {
        return None;
    }
    let after = &trimmed[word_len..];
    let (raw, after) = match after.strip_prefix('-') {
        Some(a) => (true, a),
        None => (false, after),
    };
    after
        .trim_end_matches(' ')
        .is_empty()
        .then_some(Some((&trimmed[..word_len], raw)))
}

/// Whether a line ends the previous section: `---`, optionally followed by a label
fn is_marker(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("---") else {
        return false;
    };
    let ws = |c: char| matches!(c, ' ' | '\t' | '\r' | '\x0b' | '\x0c');
    let content = rest.strip_suffix('\n').unwrap_or(rest);
    let t = content.trim_start_matches(ws);
    if t.is_empty() {
        return true;
    }
    if t.len() == content.len() {
        return false;
    }
    let word_len = t
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .count();
    if word_len == 0 {
        return false;
    }
    let after = t[word_len..]
        .strip_prefix('-')
        .unwrap_or_else(|| &t[word_len..]);
    after.trim_start_matches(ws).is_empty()
}

/// A section of a document, between marker lines
struct Section<'a> {
    /// See [`marker_label()`]
    label: Option<(&'a str, bool)>,
    /// The index of its first line (after the marker)
    start: usize,
    /// The index of the line after it
    end: usize,
}

fn text_name(text: &str) -> model::Name {
    model::Name {
        content: vec![Content::Text(text.to_owned())],
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The message and the text of the input that a conversion error points at
    fn error(source: &str) -> (String, String) {
        let error = MarkdownOptions::default().parse(source).unwrap_err();
        let span = error.span(source).expect("a location");
        (error.message, source[span].to_owned())
    }

    const HEAD: &str = "---\ntitle: T\nv: 3\n---\n\n--- middle\n\n# Sec\n\n";

    #[test]
    fn error_locations() {
        assert_eq!(
            error(&format!("{HEAD}Some ![image](x.png) here\n")),
            ("images are not supported".to_owned(), "![".to_owned())
        );
        assert_eq!(
            error(&format!("{HEAD}x\n{{: bogus=\"1\"}}\n")),
            (
                "attribute \"bogus\" is not allowed on <t> in RFCXML".to_owned(),
                "bogus=".to_owned()
            )
        );
        assert_eq!(
            error(&format!("{HEAD}Use <frob>x</frob>\n")),
            (
                "inline HTML/XML element <frob> is not supported".to_owned(),
                "<frob".to_owned()
            )
        );
        assert_eq!(
            error("---\ntitle: T\nv: 3\nvenue:\n  group: X\n---\n\n--- middle\n\n# Sec\n"),
            (
                "the YAML header's \"venue\" is not supported".to_owned(),
                "venue:".to_owned()
            )
        );
        assert_eq!(
            error("---\ntitle: T\nauthor:\n  - name: [x\n---\n\n--- middle\n\n# Sec\n"),
            (
                "invalid YAML header: unclosed bracket '['".to_owned(),
                "[".to_owned()
            )
        );
    }

    #[test]
    fn sections() {
        let doc = Document::split(
            "---\ntitle: x\n--- abstract\n\nA\n--- middle\n# I\n--- back\nB\n---\nM\n",
        )
        .unwrap();
        assert_eq!(doc.yaml, "title: x\n");
        let labels = doc
            .parts
            .iter()
            .map(|(l, s)| (l.as_str(), s.len()))
            .collect::<Vec<_>>();
        assert_eq!(labels, [("abstract", 1), ("middle", 2), ("back", 1)]);
        assert_eq!(doc.parts[1].1[0], ("# I\n", 7));
        assert_eq!(doc.parts[1].1[1], ("M\n", 11));
    }
}
