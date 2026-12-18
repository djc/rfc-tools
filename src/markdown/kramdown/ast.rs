/// Set an attribute, replacing an earlier value in place (like a Ruby hash)
pub(crate) fn set_attr(attrs: &mut Attrs, key: &str, value: String) {
    match attrs.iter_mut().find(|(k, _)| k == key) {
        Some((_, v)) => *v = value,
        None => attrs.push((key.to_owned(), value)),
    }
}

/// kramdown's attribute hash, in insertion order
pub(crate) type Attrs = Vec<(String, String)>;

pub(crate) fn get_attr<'a>(attrs: &'a Attrs, key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

pub(crate) fn take_attr(attrs: &mut Attrs, key: &str) -> Option<String> {
    let i = attrs.iter().position(|(k, _)| k == key)?;
    Some(attrs.remove(i).1)
}

/// An inline attribute list (IAL) or attribute list definition (ALD): `{: #id .class key="v" ref}`
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Ial {
    /// References to ALDs
    pub(crate) refs: Vec<String>,
    /// `id`, `class` and key-value pairs
    pub(crate) attrs: Attrs,
}

/// A block of the kramdown element tree
///
/// kramdown has one generic `Element` type with a symbol for its kind, a hash of attributes and a
/// hash of options. Here every kind of element is a variant with the fields that kramdown keeps
/// for it; attributes (`attrs`) stay a list of string pairs, since kramdown-rfc passes most of
/// them through to RFCXML.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Block {
    pub(crate) kind: BlockKind,
    pub(crate) attrs: Attrs,
    pub(crate) ial: Option<Ial>,
    /// 1-based line in the input
    pub(crate) line: usize,
}

impl Block {
    pub(crate) fn new(kind: BlockKind, line: usize) -> Self {
        Self {
            kind,
            attrs: Attrs::new(),
            ial: None,
            line,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum BlockKind {
    Blank(String),
    P(Paragraph),
    Header(Header),
    CodeBlock(CodeBlock),
    Blockquote(Vec<Block>),
    Hr,
    List(List),
    Dl(Vec<DlItem>),
    Table(Table),
    Math(String),
    /// The end of a block: `^`, or what something else leaves behind
    ///
    /// That is a definition (link, abbreviation, footnote, ALD), an IAL or an extension.
    Eob(Eob),
    /// `{::comment}`
    Comment(String),
    /// `{::nomarkdown}`
    Raw(String),
    XmlComment(String),
    XmlPi(String),
    /// Block-level HTML: a `SpanKind::Html` with raw content
    Html(Span),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Paragraph {
    /// The text before span parsing
    pub(crate) raw: String,
    pub(crate) spans: Vec<Span>,
    /// The first paragraph of a tight list item or definition
    pub(crate) transparent: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Span {
    pub(crate) kind: SpanKind,
    pub(crate) attrs: Attrs,
    pub(crate) line: usize,
}

impl Span {
    pub(crate) fn new(kind: SpanKind, line: usize) -> Self {
        Self {
            kind,
            attrs: Attrs::new(),
            line,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SpanKind {
    Text(String),
    Em(Vec<Span>),
    Strong(Vec<Span>),
    Codespan(String),
    /// `href` and `title` are attributes
    Link(Vec<Span>),
    /// `src`, `alt` and `title` are attributes
    Img,
    Br,
    Math(String),
    /// A footnote reference, with the definition's content
    Footnote {
        name: String,
        content: Vec<Block>,
    },
    XmlComment(String),
    XmlPi(String),
    Html {
        name: String,
        children: Vec<Span>,
        /// Whether the content was left unparsed
        raw: bool,
    },
    /// kramdown-rfc's `{{target}}`; `target`, `section`, `format`, `text`... are attributes
    Xref,
    /// kramdown-rfc's `{{{Name}}}`
    Contact,
    /// kramdown-rfc's `(((item, subitem)))`
    Iref(String),
    /// `{::nomarkdown}...{:/}`
    Raw(String),
    /// An abbreviation (only `<bcp14>` ones are supported)
    Abbreviation(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Header {
    pub(crate) level: usize,
    /// The heading text as written, which kramdown generates IDs from
    pub(crate) raw: String,
    pub(crate) spans: Vec<Span>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CodeBlock {
    pub(crate) text: String,
    /// The info string of a fenced code block
    pub(crate) lang: Option<String>,
    pub(crate) fenced: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct List {
    pub(crate) ordered: bool,
    /// The first item's marker (`*`, `1.`)
    pub(crate) first_marker: String,
    pub(crate) items: Vec<Item>,
}

/// A list item or definition: blocks with attributes
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    pub(crate) children: Vec<Block>,
    pub(crate) attrs: Attrs,
    pub(crate) ial: Option<Ial>,
    pub(crate) line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DlItem {
    Dt(Term),
    Dd(Item),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Term {
    pub(crate) raw: String,
    pub(crate) spans: Vec<Span>,
    pub(crate) attrs: Attrs,
    pub(crate) ial: Option<Ial>,
    pub(crate) line: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Table {
    pub(crate) alignment: Vec<Align>,
    pub(crate) sections: Vec<TableSection>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Align {
    Default,
    Left,
    Right,
    Center,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TableSection {
    pub(crate) kind: TableSectionKind,
    pub(crate) rows: Vec<Vec<Cell>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TableSectionKind {
    Head,
    Body,
    Foot,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Cell {
    pub(crate) raw: String,
    pub(crate) spans: Vec<Span>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Eob {
    /// `^`
    Marker,
    LinkDef,
    AbbrevDef,
    FootnoteDef,
    Ald,
    Ial,
    Extension,
}
