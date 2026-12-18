use std::{
    fs::read_to_string,
    ops::Range,
    path::{Path, PathBuf},
};

use instant_xml::{from_str, to_writer};

use crate::diagnostic::{line_start, render};
use mixed::{error_location, reset_error_location};
use model::Rfc;

pub(crate) mod load;
pub(crate) mod mixed;
pub mod model;
pub(crate) mod svg;
pub(crate) mod tree;
pub(crate) use mixed::{Content, Node};

/// Serialize a document as RFCXML
pub fn to_xml(rfc: &Rfc) -> Result<String, XmlError> {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    to_writer(rfc, &mut out).map_err(|e| XmlError {
        message: format!("failed to serialize: {e}"),
        span: None,
    })?;
    out.push('\n');
    Ok(out)
}

/// A document that couldn't be loaded, parsed or serialized
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct XmlError {
    pub message: String,
    /// Where the problem is in the document's source, if known
    pub span: Option<Range<usize>>,
}

impl XmlError {
    fn load(failure: load::LoadFailure) -> Self {
        Self {
            message: failure.error.to_string(),
            span: failure.span,
        }
    }

    /// Render for the user, with the document's source
    pub fn render(&self, file: &str, source: &str) -> String {
        render(file, source, &self.message, self.span.clone())
    }
}

/// Where to find the external resources an RFCXML document refers to
///
/// Loading does what lxml does for xml2rfc at parse time: it expands entities declared in the
/// DTD, performs XInclude, and reads external resources from local files or from cache
/// directories (like xml2rfc's `--cache`/`--no-network`); nothing is fetched from the network.
#[derive(Clone, Debug, Default)]
pub struct LoadOptions {
    /// Directories holding cached external resources, looked up by file name
    pub cache_dirs: Vec<PathBuf>,
}

impl LoadOptions {
    /// Load and parse the document at `path`
    pub fn read(&self, path: &Path) -> Result<Rfc, XmlError> {
        let source = read_to_string(path).map_err(|e| XmlError {
            message: format!("failed to read: {e}"),
            span: None,
        })?;
        self.read_source(&source, path)
    }

    /// Like [`LoadOptions::read`], for the document's `source` (read from `path`)
    ///
    /// Errors point into `source`.
    pub fn read_source(&self, source: &str, path: &Path) -> Result<Rfc, XmlError> {
        let loaded =
            load::Loaded::new(self, source, path.parent(), true).map_err(XmlError::load)?;
        parse(&loaded)
    }

    /// Load and parse a document from a string
    ///
    /// Relative references resolve against the current directory.
    pub fn parse(&self, source: &str) -> Result<Rfc, XmlError> {
        let loaded = load::Loaded::new(self, source, None, true).map_err(XmlError::load)?;
        parse(&loaded)
    }
}

fn parse(loaded: &load::Loaded) -> Result<Rfc, XmlError> {
    let text = &loaded.text;
    // instant-xml doesn't check that end tags match (or are there at all)
    let (message, span) = match well_formedness(text) {
        Some((message, span)) => (message, Some(span)),
        None => {
            reset_error_location();
            match from_str(text) {
                Ok(rfc) => return Ok(rfc),
                Err(error) => (
                    describe(&error),
                    error_location(text).or_else(|| root_name(text)),
                ),
            }
        }
    };
    let span = span.and_then(|span| loaded.map.source_range(span));
    Err(XmlError { message, span })
}

/// The first problem with the structure of `text`
///
/// That is a syntax error, or an end tag that doesn't match its start tag.
fn well_formedness(text: &str) -> Option<(String, Range<usize>)> {
    use xmlparser::{ElementEnd, Token};
    let mut open = Vec::new();
    for token in xmlparser::Tokenizer::from(text) {
        match token {
            Err(error) => {
                let pos = error.pos();
                let offset = offset_at(text, pos.row as usize, pos.col as usize);
                // xmlparser points at the whitespace before an attribute
                let offset = offset
                    + text[offset..]
                        .find(|c: char| !c.is_whitespace())
                        .unwrap_or(0);
                return Some((describe_syntax(&error), offset..offset + 1));
            }
            Ok(Token::ElementStart { span, .. }) => {
                let name = &span.as_str()[1..];
                let start = span.start() + 1;
                open.push((name, start..start + name.len()));
            }
            Ok(Token::ElementEnd {
                end: ElementEnd::Close(..),
                span,
            }) => {
                let tag = span.as_str();
                let name = tag[2..tag.len() - 1].trim_end();
                let start = span.start() + 2;
                let range = start..start + name.len();
                match open.pop() {
                    Some((start_name, _)) if start_name == name => {}
                    Some((start_name, _)) => {
                        return Some((
                            format!("end tag </{name}> does not match start tag <{start_name}>"),
                            range,
                        ));
                    }
                    None => {
                        return Some((format!("end tag </{name}> without a start tag"), range));
                    }
                }
            }
            Ok(Token::ElementEnd {
                end: ElementEnd::Empty,
                ..
            }) => {
                open.pop();
            }
            Ok(_) => {}
        }
    }
    open.pop()
        .map(|(name, range)| (format!("<{name}> is never closed"), range))
}

/// The byte offset of (1-based) `row` and `col` (in characters)
fn offset_at(text: &str, row: usize, col: usize) -> usize {
    let line_start = line_start(text, row).unwrap_or(text.len());
    let line = &text[line_start..];
    line_start
        + line
            .char_indices()
            .nth(col.saturating_sub(1))
            .map_or(line.len(), |(i, _)| i)
}

fn describe_syntax(error: &xmlparser::Error) -> String {
    use xmlparser::Error;
    let (what, cause) = match error {
        Error::InvalidDeclaration(cause, _) => ("XML declaration", cause),
        Error::InvalidComment(cause, _) => ("comment", cause),
        Error::InvalidPI(cause, _) => ("processing instruction", cause),
        Error::InvalidDoctype(cause, _) => ("DTD", cause),
        Error::InvalidEntity(cause, _) => ("entity declaration", cause),
        Error::InvalidElement(cause, _) => ("element", cause),
        Error::InvalidAttribute(cause, _) => ("attribute", cause),
        Error::InvalidCdata(cause, _) => ("CDATA section", cause),
        Error::InvalidCharData(cause, _) => ("text", cause),
        Error::UnknownToken(_) => return "invalid XML".to_owned(),
    };
    let cause = cause.to_string();
    // The position is shown separately
    let cause = match cause.rsplit_once(" at ") {
        Some((cause, pos)) if pos.bytes().all(|b| b.is_ascii_digit() || b == b':') => cause,
        _ => &cause,
    };
    format!("invalid {what}: {cause}")
}

/// A message for an instant-xml error
fn describe(error: &instant_xml::Error) -> String {
    use instant_xml::Error;
    match error {
        Error::UnexpectedTag(s) | Error::UnexpectedValue(s) | Error::Other(s) => s.clone(),
        Error::UnexpectedNode(s) => format!("unexpected {s}"),
        Error::MissingValue(field) => format!("missing {field}"),
        Error::DuplicateValue(field) => format!("{field} given more than once"),
        other => other.to_string(),
    }
}

/// The root element's name, for errors that can't be pinned down further
fn root_name(text: &str) -> Option<Range<usize>> {
    let start = text.find('<')? + 1;
    let len = text[start..].find(|c: char| c.is_whitespace() || c == '>' || c == '/')?;
    Some(start..start + len)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The message and the text of the source that a read error points at
    fn error(source: &str) -> (String, String) {
        let error = LoadOptions::default().parse(source).unwrap_err();
        let span = error.span.expect("a location");
        (error.message, source[span].to_owned())
    }

    const HEAD: &str = "<rfc version=\"3\"><front><title>T</title></front><middle>";

    #[test]
    fn unexpected_element() {
        let source =
            format!("{HEAD}<section><name>A</name><t>x <frob/></t></section></middle></rfc>");
        assert_eq!(
            error(&source),
            ("<frob> is not allowed in <t>".to_owned(), "frob".to_owned())
        );
    }

    #[test]
    fn unexpected_attribute() {
        let source = format!(
            "<?rfc toc=\"yes\"?>\n<!-- c -->\n{HEAD}<!-- c --><section bogus=\"1\"><name>A</name></section></middle></rfc>"
        );
        assert_eq!(
            error(&source),
            (
                "attribute \"bogus\" is not allowed on <section>".to_owned(),
                "bogus".to_owned()
            )
        );
    }

    #[test]
    fn mismatched_end_tag() {
        let source = format!("{HEAD}<section><t>x</section></middle></rfc>");
        assert_eq!(
            error(&source),
            (
                "end tag </section> does not match start tag <t>".to_owned(),
                "section".to_owned()
            )
        );
    }

    #[test]
    fn unclosed_root() {
        let source = format!("{HEAD}</middle>");
        assert_eq!(
            error(&source),
            ("<rfc> is never closed".to_owned(), "rfc".to_owned())
        );
    }

    #[test]
    fn error_in_entity() {
        let source = format!(
            "<!DOCTYPE rfc [<!ENTITY bad \"<frob/>\">]>\n{HEAD}<section><t>&bad;</t></section></middle></rfc>"
        );
        assert_eq!(
            error(&source),
            (
                "<frob> is not allowed in <t>".to_owned(),
                "&bad;".to_owned()
            )
        );
    }

    #[test]
    fn undeclared_entity() {
        let source = format!("{HEAD}<section><t>&nope;</t></section></middle></rfc>");
        assert_eq!(
            error(&source),
            ("undeclared entity &nope;".to_owned(), "&nope;".to_owned())
        );
    }

    #[test]
    fn syntax_error() {
        let source = format!("{HEAD}<section anchor=x></section></middle></rfc>");
        let (message, at) = error(&source);
        assert!(message.starts_with("invalid attribute"), "{message}");
        assert_eq!(at, "a");
    }
}
