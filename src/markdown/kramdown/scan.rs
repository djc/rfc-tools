use winnow::{
    Parser,
    combinator::{alt, not, opt, repeat},
    error::ContextError,
    token::{any, one_of, take_till, take_until, take_while},
};

/// Run `parser`, advancing `input` on success
///
/// The winnow parsers in this module match the patterns that kramdown's parsers share. kramdown
/// matches regular expressions against a string scanner; each pattern here is a function that
/// parses from the start of a `&mut &str` (which then points after the match), following the Ruby
/// semantics: `.` doesn't match a newline, `\s` is `[ \t\r\n\f\v]`, `\w` is ASCII.
pub(crate) fn run<'a, O>(
    input: &mut &'a str,
    mut parser: impl Parser<&'a str, O, ContextError>,
) -> Option<O> {
    parser.parse_next(input).ok()
}

/// `.*\S.*\n`: a line with a non-space character
pub(crate) fn nonblank_line<'a>(i: &mut &'a str) -> Result<&'a str> {
    line.verify(|l: &str| l.chars().any(|c| !is_space(c)))
        .parse_next(i)
}

pub(crate) type Result<T> = winnow::Result<T, ContextError>;

/// `^.*?\n`: the rest of the line, with its newline
pub(crate) fn line<'a>(i: &mut &'a str) -> Result<&'a str> {
    (take_till(0.., '\n'), '\n').take().parse_next(i)
}

/// Ruby's `\s`
pub(crate) fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// `ALD_ID_NAME`: `\w[\w-]*`
pub(crate) fn ald_id_name<'a>(i: &mut &'a str) -> Result<&'a str> {
    (
        one_of(is_word),
        take_while(0.., |c: char| is_word(c) || c == '-'),
    )
        .take()
        .parse_next(i)
}

/// Ruby's (ASCII) `\w`
pub(crate) fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `HTML_SPAN_ELEMENTS` after kramdown-rfc adds its own
///
/// The lazy-end patterns were built before that, from the list above.
pub(crate) fn is_span_element(name: &str) -> bool {
    HTML_SPAN_ELEMENTS.contains(&name)
        || ["list", "xref", "eref", "iref", "cref", "spanx", "vspace"].contains(&name)
}

pub(crate) const HTML_SPAN_ELEMENTS: [&str; 38] = [
    "a", "abbr", "acronym", "b", "big", "bdo", "br", "button", "cite", "code", "del", "dfn", "em",
    "i", "img", "input", "ins", "kbd", "label", "mark", "option", "q", "rb", "rbc", "rp", "rt",
    "rtc", "ruby", "samp", "select", "small", "span", "strong", "sub", "sup", "tt", "u", "var",
];

pub(crate) const HTML_BLOCK_ELEMENTS: [&str; 49] = [
    "address",
    "article",
    "aside",
    "applet",
    "body",
    "blockquote",
    "caption",
    "col",
    "colgroup",
    "dd",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "head",
    "iframe",
    "legend",
    "menu",
    "li",
    "main",
    "map",
    "nav",
    "ol",
    "optgroup",
    "p",
    "pre",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "th",
    "thead",
    "tfoot",
    "tr",
    "ul",
];

/// `LAZY_END`: what ends a paragraph (and a block quote)
pub(crate) fn lazy_end(rest: &str) -> bool {
    at_end(rest)
        || check(rest, blank_lines)
        || check(rest, ial_block_start)
        || check(rest, eob_marker)
        || lazy_end_html_stop(rest)
        || lazy_end_html_start(rest)
}

/// `\Z`: the end of the string, or before a final newline
pub(crate) fn at_end(rest: &str) -> bool {
    rest.is_empty() || rest == "\n"
}

/// Whether `parser` matches at the start of `input`, without consuming anything
pub(crate) fn check<'a, O>(
    input: &'a str,
    mut parser: impl Parser<&'a str, O, ContextError>,
) -> bool {
    let mut i = input;
    parser.parse_next(&mut i).is_ok()
}

/// `BLANK_LINE`: one or more lines of whitespace
pub(crate) fn blank_lines<'a>(i: &mut &'a str) -> Result<&'a str> {
    repeat::<_, _, (), _, _>(1.., (take_while(0.., is_hspace), '\n'))
        .take()
        .parse_next(i)
}

/// `\s` without the newline
pub(crate) fn is_hspace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\x0b' | '\x0c')
}

/// `IAL_BLOCK_START`
pub(crate) fn ial_block_start<'a>(i: &mut &'a str) -> Result<&'a str> {
    (opt_space, ial_block).map(|(_, inner)| inner).parse_next(i)
}

/// `OPT_SPACE`: up to three spaces
pub(crate) fn opt_space<'a>(i: &mut &'a str) -> Result<&'a str> {
    take_while(0..=3, ' ').parse_next(i)
}

/// `IAL_BLOCK`: `{: attributes}` at the end of a line; returns the attributes
pub(crate) fn ial_block<'a>(i: &mut &'a str) -> Result<&'a str> {
    (
        "{:",
        not(one_of([':', '/'])),
        ald_any,
        '}',
        take_while(0.., is_hspace),
        '\n',
    )
        .map(|(_, _, inner, ..)| inner)
        .parse_next(i)
}

/// `ALD_ANY_CHARS+`: up to an unescaped `}`
pub(crate) fn ald_any<'a>(i: &mut &'a str) -> Result<&'a str> {
    repeat::<_, _, (), _, _>(1.., alt(("\\}".void(), none_of_brace)))
        .take()
        .parse_next(i)
}

fn none_of_brace(i: &mut &str) -> Result<()> {
    any.verify(|c: &char| *c != '}').void().parse_next(i)
}

/// `EOB_MARKER`: `^` on a line of its own
pub(crate) fn eob_marker<'a>(i: &mut &'a str) -> Result<&'a str> {
    ('^', take_while(0.., is_hspace), '\n').take().parse_next(i)
}

/// `LAZY_END_HTML_STOP` (with its `OPT_SPACE`)
///
/// An end tag of an element that isn't a span element.
pub(crate) fn lazy_end_html_stop(rest: &str) -> bool {
    let mut i = rest;
    if opt_space(&mut i).is_err() {
        return false;
    }
    let Some(after) = i.strip_prefix("</") else {
        return false;
    };
    if starts_with_span_element(after) {
        return false;
    }
    check(after, (html_name, take_while(0.., is_space), '>'))
}

/// `(?:LAZY_END_HTML_SPAN_ELEMENTS)\b`
///
/// Whether a name starts with a span element name (or `script`) and a word boundary.
fn starts_with_span_element(s: &str) -> bool {
    HTML_SPAN_ELEMENTS.iter().chain(&["script"]).any(|e| {
        s.strip_prefix(e)
            .is_some_and(|rest| !rest.starts_with(is_word))
    })
}

/// REXML's `UNAME_STR`: an optionally prefixed XML name
pub(crate) fn html_name<'a>(i: &mut &'a str) -> Result<&'a str> {
    (opt((ncname, ':')), ncname).take().parse_next(i)
}

fn ncname<'a>(i: &mut &'a str) -> Result<&'a str> {
    (one_of(is_name_start), take_while(0.., is_name_char))
        .take()
        .parse_next(i)
}

/// An XML name start character (REXML's `NCNAME_STR` start: a letter or `_`)
fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

/// An XML name character (letters, digits, `-`, `.`, `_`, and combining characters)
pub(crate) fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '.' | '_' | '\u{b7}') || is_combining(c)
}

fn is_combining(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36f | 0x203f..=0x2040)
}

/// `LAZY_END_HTML_START` (with its `OPT_SPACE`)
///
/// The start tag of an element that isn't a span element (or `script`).
pub(crate) fn lazy_end_html_start(rest: &str) -> bool {
    let mut i = rest;
    if opt_space(&mut i).is_err() {
        return false;
    }
    let Some(after) = i.strip_prefix('<') else {
        return false;
    };
    !starts_with_span_element(after) && check(after, html_name)
}

/// `HTML_INSTRUCTION_RE`: `<?...?>`, across lines
pub(crate) fn instruction<'a>(i: &mut &'a str) -> Result<&'a str> {
    ("<?", take_until(0.., "?>"), "?>").take().parse_next(i)
}

/// `HTML_COMMENT_RE`: `<!--...-->`, across lines
pub(crate) fn comment<'a>(i: &mut &'a str) -> Result<&'a str> {
    ("<!--", take_until(0.., "-->"), "-->").take().parse_next(i)
}

/// `TRAILING_WHITESPACE`: `[ \t]*\n`
pub(crate) fn trailing_whitespace<'a>(i: &mut &'a str) -> Result<&'a str> {
    (take_while(0.., [' ', '\t']), '\n').take().parse_next(i)
}

/// `HTML_TAG_CLOSE_RE`: `</name\s*>`
pub(crate) fn html_tag_close<'a>(i: &mut &'a str) -> Result<&'a str> {
    ("</", html_name, take_while(0.., is_space), '>')
        .map(|(_, name, ..)| name)
        .parse_next(i)
}

/// Run `parser` on a copy of `input`, returning what it matched and its output
pub(crate) fn peek_match<'a, O>(
    input: &'a str,
    mut parser: impl Parser<&'a str, O, ContextError>,
) -> Option<(&'a str, O)> {
    let mut i = input;
    let out = parser.parse_next(&mut i).ok()?;
    Some((&input[..input.len() - i.len()], out))
}

/// `PATTERN_TAIL`: `[\t| ].*?\n`, what follows a list marker
pub(crate) fn pattern_tail<'a>(i: &mut &'a str) -> Result<&'a str> {
    (one_of(['\t', '|', ' ']), take_till(0.., '\n'), '\n')
        .take()
        .parse_next(i)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MarkerKind {
    Bullet,
    Number,
    Definition,
}

impl MarkerKind {
    /// A list marker with up to `max_space` spaces before it
    ///
    /// That is `^( {0,n}[+*-])` (bullet), `^( {0,n}\d+\.)` (number) or `^( {0,n}:)` (definition),
    /// followed by `PATTERN_TAIL`.
    pub(crate) fn marker<'a>(
        self,
        max_space: usize,
    ) -> impl Parser<&'a str, (&'a str, &'a str), ContextError> {
        move |i: &mut &'a str| {
            let marker = (
                take_while(0..=max_space, ' '),
                move |i: &mut &'a str| match self {
                    Self::Bullet => one_of(['+', '*', '-']).void().parse_next(i),
                    Self::Number => (take_while(1.., |c: char| c.is_ascii_digit()), '.')
                        .void()
                        .parse_next(i),
                    Self::Definition => ':'.void().parse_next(i),
                },
            )
                .take();
            (marker, pattern_tail).parse_next(i)
        }
    }
}

/// `LIST_START`: either kind of list item, with up to three spaces of indentation
pub(crate) fn list_start(rest: &str) -> bool {
    check(rest, (MarkerKind::Bullet).marker(3)) || check(rest, (MarkerKind::Number).marker(3))
}

/// `HR_START`: `^ {0,3}(\*|-|_)[ \t]*\1[ \t]*\1(\1|[ \t])*\n`
pub(crate) fn horizontal_rule<'a>(i: &mut &'a str) -> Result<&'a str> {
    let start = *i;
    opt_space(i)?;
    let c = one_of(['*', '-', '_']).parse_next(i)?;
    let blanks = |i: &mut &'a str| take_while(0.., [' ', '\t']).parse_next(i);
    (blanks, c, blanks, c, take_while(0.., [c, ' ', '\t']), '\n').parse_next(i)?;
    Ok(&start[..start.len() - i.len()])
}

/// An HTML start tag
#[derive(Debug, PartialEq)]
pub(crate) struct HtmlTag {
    pub(crate) name: String,
    pub(crate) attrs: Vec<(String, String)>,
    /// Whether it ends in `/>`
    pub(crate) closed: bool,
}

impl HtmlTag {
    /// An HTML start tag (`HTML_TAG_RE`)
    pub(crate) fn parse(i: &mut &str) -> Result<Self> {
        '<'.parse_next(i)?;
        let name = html_name.parse_next(i)?.to_owned();
        let mut attrs = Vec::new();
        loop {
            let mut j = *i;
            let attr = (
                take_while(1.., is_space),
                html_name,
                opt((
                    take_while(0.., is_space),
                    '=',
                    take_while(0.., is_space),
                    attr_value,
                )),
            )
                .parse_next(&mut j);
            match attr {
                Ok((_, key, value)) => {
                    attrs.push((key.to_owned(), value.map(|(.., v)| v).unwrap_or_default()));
                    *i = j;
                }
                Err(_) => break,
            }
        }
        take_while(0.., is_space).parse_next(i)?;
        let closed = opt('/').parse_next(i)?.is_some();
        '>'.parse_next(i)?;
        Ok(Self {
            name,
            attrs,
            closed,
        })
    }
}

/// `\p{Word}+` or a quoted value, across lines
fn attr_value(i: &mut &str) -> Result<String> {
    alt((
        take_while(1.., |c: char| c.is_alphanumeric() || c == '_').map(str::to_owned),
        |i: &mut &str| {
            let mut quote = one_of(['"', '\'']).parse_next(i)?;
            let value = take_till(0.., quote).parse_next(i)?;
            quote.parse_next(i)?;
            Ok(value.to_owned())
        },
    ))
    .parse_next(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(check("  \n\t\nx", blank_lines));
        assert_eq!(peek_match("  \n \nx", blank_lines).unwrap().0, "  \n \n");
        assert_eq!(peek_match("{: #a .b}  \nx", ial_block).unwrap().1, " #a .b");
        assert!(!check("{:: x}\n", ial_block));
        assert!(check("* * *\n", horizontal_rule));
        assert!(!check("* * x\n", horizontal_rule));
        assert!(lazy_end_html_start("<div>"));
        assert!(!lazy_end_html_start("<span>"));
        assert!(lazy_end_html_start("<spanner>"));
        assert!(lazy_end_html_stop("</div >"));
        assert!(list_start("* x\n"));
        assert!(list_start("12. x\n"));
        assert!(!list_start("*x\n"));
        let mut i = "<a href=\"x y\" b>rest";
        assert_eq!(
            HtmlTag::parse(&mut i).unwrap(),
            HtmlTag {
                name: "a".to_owned(),
                attrs: vec![
                    ("href".to_owned(), "x y".to_owned()),
                    ("b".to_owned(), String::new())
                ],
                closed: false
            }
        );
        assert_eq!(i, "rest");
    }
}
