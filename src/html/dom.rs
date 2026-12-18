use std::fmt::Write;

/// A node of the HTML tree that the writer's result becomes for serialization
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Node {
    Element(Element),
    Text(String),
    Comment(String),
}

impl Node {
    fn is_text(&self) -> bool {
        matches!(self, Self::Text(_))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Element {
    /// Local name
    pub name: String,
    /// Namespace URI, for foreign content such as SVG; HTML elements have none
    pub ns: Option<String>,
    /// Namespace prefix the element is written with
    pub prefix: Option<String>,
    /// Namespace declarations on this element, as `(prefix, uri)`
    pub ns_defs: Vec<(Option<String>, String)>,
    pub attrs: Vec<Attr>,
    pub children: Vec<Node>,
}

impl Element {
    /// Append a child element
    pub(super) fn push(&mut self, child: Self) {
        self.children.push(Node::Element(child));
    }

    /// Append text, merging with preceding text
    ///
    /// Like setting `.text`/`.tail` in lxml, this creates a text node even for an empty string,
    /// which matters for serialization: libxml2 never adds formatting newlines next to text.
    pub(super) fn push_text(&mut self, text: &str) {
        match self.children.last_mut() {
            Some(Node::Text(prev)) => prev.push_str(text),
            _ => self.children.push(Node::Text(text.to_owned())),
        }
    }

    /// Serialize a complete document, as xml2rfc writes it
    ///
    /// That is lxml's `tostring(method="html", pretty_print=True)`. xml2rfc's HTML output gets all
    /// its formatting whitespace from libxml2's HTML serializer (`htmlNodeDumpFormatOutput` in libxml2
    /// 2.14), so this follows that code closely: newlines are added around block-level elements that
    /// libxml2 knows about, but never next to text, and never inside elements whose names start with
    /// "p" (`p`, `pre`, `param`).
    pub(super) fn to_html(&self) -> String {
        let mut out = String::from("<!DOCTYPE html>\n");
        self.write_html(None, None, &mut out);
        out.push('\n');
        // xml2rfc replaces control characters (other than newline) with spaces
        control_chars_to_space(&out)
    }

    /// Serialize an element; `parent` is the parent's name and `next` its following sibling
    fn write_html(&self, parent: Option<&str>, next: Option<&Node>, out: &mut String) {
        let info = match self.ns {
            None => Info::lookup(&self.name),
            Some(_) => None,
        };

        out.push('<');
        self.push_qname(out);
        for (prefix, uri) in &self.ns_defs {
            out.push_str(" xmlns");
            if let Some(prefix) = prefix {
                out.push(':');
                out.push_str(prefix);
            }
            out.push('=');
            quoted(uri, out);
        }

        for attr in &self.attrs {
            out.push(' ');
            out.push_str(&attr.name);
            if BOOLEAN_ATTRS
                .iter()
                .any(|b| b.eq_ignore_ascii_case(&attr.name))
            {
                continue;
            }

            out.push('=');
            let escaped = escape(&attr.value, true);
            let uri_attr = !attr.namespaced
                && self.ns.is_none()
                && (attr.name.eq_ignore_ascii_case("href")
                    || attr.name.eq_ignore_ascii_case("action")
                    || attr.name.eq_ignore_ascii_case("src")
                    || (attr.name.eq_ignore_ascii_case("name")
                        && self.name.eq_ignore_ascii_case("a")));
            match uri_attr {
                true => {
                    let trimmed = escaped.trim_start_matches([' ', '\t', '\n', '\r']);
                    quoted(&uri_escape(trimmed), out);
                }
                false => quoted(&escaped, out),
            }
        }

        let block = info.is_some_and(|info| !info.inline);
        let p_like = self.name.starts_with('p');
        if info.is_some_and(|info| info.empty) {
            out.push('>');
        } else if self.children.is_empty() {
            match info {
                Some(info) if info.save_end_tag && self.name != "html" && self.name != "body" => {
                    out.push('>')
                }
                _ => {
                    out.push_str("></");
                    self.push_qname(out);
                    out.push('>');
                }
            }
        } else {
            out.push('>');
            let several = self.children.len() > 1;
            if block && !self.children[0].is_text() && several && !p_like {
                out.push('\n');
            }

            for (i, child) in self.children.iter().enumerate() {
                let next = self.children.get(i + 1);
                match child {
                    Node::Element(child) => child.write_html(Some(&self.name), next, out),
                    Node::Text(text) => {
                        match self.name.eq_ignore_ascii_case("script")
                            || self.name.eq_ignore_ascii_case("style")
                        {
                            true => out.push_str(text),
                            false => out.push_str(&escape(text, false)),
                        }
                    }
                    Node::Comment(text) => {
                        out.push_str("<!--");
                        out.push_str(text);
                        out.push_str("-->");
                    }
                }
            }

            if block && !self.children.last().unwrap().is_text() && several && !p_like {
                out.push('\n');
            }

            out.push_str("</");
            self.push_qname(out);
            out.push('>');
        }

        if block
            && let Some(next) = next
            && let Some(parent) = parent
            && !next.is_text()
            && !parent.starts_with('p')
        {
            out.push('\n');
        }
    }

    fn push_qname(&self, out: &mut String) {
        if let Some(prefix) = &self.prefix {
            out.push_str(prefix);
            out.push(':');
        }
        out.push_str(&self.name);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Attr {
    /// Qualified name as written (`href`, `xlink:href`)
    pub name: String,
    /// Whether the attribute is in a namespace
    pub namespaced: bool,
    pub value: String,
}

fn control_chars_to_space(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_run = false;
    for c in text.chars() {
        if (c as u32) < 0x20 && c != '\n' {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out
}

#[derive(Clone, Copy)]
struct Info {
    name: &'static str,
    save_end_tag: bool,
    empty: bool,
    inline: bool,
}

impl Info {
    const fn new(name: &'static str, save_end_tag: bool, empty: bool, inline: bool) -> Self {
        Self {
            name,
            save_end_tag,
            empty,
            inline,
        }
    }

    /// The entry for an element in libxml2's table
    fn lookup(name: &str) -> Option<&'static Self> {
        ELEMENTS
            .binary_search_by(|info| info.name.cmp(name))
            .ok()
            .map(|i| &ELEMENTS[i])
    }
}

/// libxml2's `html40ElementTable`: name, `saveEndTag`, `empty`, `isinline`
const ELEMENTS: &[Info] = &[
    Info::new("a", false, false, true),
    Info::new("abbr", false, false, true),
    Info::new("acronym", false, false, true),
    Info::new("address", false, false, false),
    Info::new("applet", false, false, true),
    Info::new("area", true, true, false),
    Info::new("b", false, false, true),
    Info::new("base", true, true, false),
    Info::new("basefont", true, true, true),
    Info::new("bdo", false, false, true),
    Info::new("big", false, false, true),
    Info::new("blockquote", false, false, false),
    Info::new("body", false, false, false),
    Info::new("br", true, true, true),
    Info::new("button", false, false, true),
    Info::new("caption", false, false, false),
    Info::new("center", false, false, false),
    Info::new("cite", false, false, true),
    Info::new("code", false, false, true),
    Info::new("col", true, true, false),
    Info::new("colgroup", false, false, false),
    Info::new("dd", false, false, false),
    Info::new("del", false, false, true),
    Info::new("dfn", false, false, true),
    Info::new("dir", false, false, false),
    Info::new("div", false, false, false),
    Info::new("dl", false, false, false),
    Info::new("dt", false, false, false),
    Info::new("em", false, false, true),
    Info::new("embed", false, false, true),
    Info::new("fieldset", false, false, false),
    Info::new("font", false, false, true),
    Info::new("form", false, false, false),
    Info::new("frame", true, true, false),
    Info::new("frameset", false, false, false),
    Info::new("h1", false, false, false),
    Info::new("h2", false, false, false),
    Info::new("h3", false, false, false),
    Info::new("h4", false, false, false),
    Info::new("h5", false, false, false),
    Info::new("h6", false, false, false),
    Info::new("head", false, false, false),
    Info::new("hr", true, true, false),
    Info::new("html", false, false, false),
    Info::new("i", false, false, true),
    Info::new("iframe", false, false, true),
    Info::new("img", true, true, true),
    Info::new("input", true, true, true),
    Info::new("ins", false, false, true),
    Info::new("isindex", true, true, false),
    Info::new("kbd", false, false, true),
    Info::new("label", false, false, true),
    Info::new("legend", false, false, false),
    Info::new("li", true, false, false),
    Info::new("link", true, true, false),
    Info::new("map", false, false, true),
    Info::new("menu", false, false, false),
    Info::new("meta", true, true, false),
    Info::new("noembed", false, false, false),
    Info::new("noframes", false, false, false),
    Info::new("noscript", false, false, false),
    Info::new("object", false, false, true),
    Info::new("ol", false, false, false),
    Info::new("optgroup", false, false, false),
    Info::new("option", false, false, false),
    Info::new("p", false, false, false),
    Info::new("param", true, true, false),
    Info::new("plaintext", false, false, false),
    Info::new("pre", false, false, false),
    Info::new("q", false, false, true),
    Info::new("s", false, false, true),
    Info::new("samp", false, false, true),
    Info::new("script", false, false, true),
    Info::new("select", false, false, true),
    Info::new("small", false, false, true),
    Info::new("span", false, false, true),
    Info::new("strike", false, false, true),
    Info::new("strong", false, false, true),
    Info::new("style", false, false, false),
    Info::new("sub", false, false, true),
    Info::new("sup", false, false, true),
    Info::new("table", false, false, false),
    Info::new("tbody", false, false, false),
    Info::new("td", false, false, false),
    Info::new("textarea", false, false, true),
    Info::new("tfoot", false, false, false),
    Info::new("th", false, false, false),
    Info::new("thead", false, false, false),
    Info::new("title", false, false, false),
    Info::new("tr", false, false, false),
    Info::new("tt", false, false, true),
    Info::new("u", false, false, true),
    Info::new("ul", false, false, false),
    Info::new("var", false, false, true),
    Info::new("xmp", false, false, true),
];

/// libxml2's `xmlOutputBufferWriteQuotedString`
fn quoted(value: &str, out: &mut String) {
    match (value.contains('"'), value.contains('\'')) {
        (true, true) => {
            out.push('"');
            out.push_str(&value.replace('"', "&quot;"));
            out.push('"');
        }
        (true, false) => {
            out.push('\'');
            out.push_str(value);
            out.push('\'');
        }
        (false, _) => {
            out.push('"');
            out.push_str(value);
            out.push('"');
        }
    }
}

const BOOLEAN_ATTRS: &[&str] = &[
    "checked", "compact", "declare", "defer", "disabled", "ismap", "multiple", "nohref",
    "noresize", "noshade", "nowrap", "readonly", "selected",
];

/// libxml2's `xmlEscapeText` with `XML_ESCAPE_HTML` (and `XML_ESCAPE_ATTR` for attributes)
fn escape(text: &str, attr: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(['<', '>', '&']) {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        if attr && rest.starts_with("<!--") {
            // Server side include in an attribute: kept as is
            if let Some(end) = rest.find("-->") {
                out.push_str(&rest[..end + 3]);
                rest = &rest[end + 3..];
                continue;
            }
        }

        if attr && rest.starts_with("&{") {
            // HTML 4 &{...} construct: kept as is
            if let Some(end) = rest.find('}') {
                out.push_str(&rest[..end + 1]);
                rest = &rest[end + 1..];
                continue;
            }
        }

        out.push_str(match rest.as_bytes()[0] {
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => "&amp;",
        });
        rest = &rest[1..];
    }

    out.push_str(rest);
    out
}

/// libxml2's `xmlURIEscapeStr` with the allow list used for HTML URI attributes
fn uri_escape(value: &str) -> String {
    const ALLOWED: &[u8] = b"\"#$%&+,/:;<=>?@[\\]^`{|}";
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b);
        if b == b'@' || unreserved || ALLOWED.contains(&b) {
            out.push(b as char);
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::{fs::read_to_string, path::Path};

    use serde::Deserialize;
    use serde_json::from_str;

    use super::*;

    /// The serializer reproduces xml2rfc's output from xml2rfc's own HTML element trees
    /// An element as dumped from lxml by `tools/dump-xml2rfc.py`
    #[derive(Deserialize)]
    struct Dumped {
        tag: String,
        prefix: Option<String>,
        nsdef: Vec<(Option<String>, String)>,
        attrs: Vec<(String, String)>,
        text: Option<String>,
        children: Vec<DumpedChild>,
    }

    impl Dumped {
        fn into_element(self) -> Element {
            let (ns, name) = split(&self.tag);
            let mut element = Element {
                name,
                ns,
                prefix: self.prefix,
                ns_defs: self.nsdef,
                ..Element::default()
            };

            for (name, value) in self.attrs {
                let (ns, name) = split(&name);
                let name = match ns.as_deref() {
                    Some("http://www.w3.org/1999/xlink") => format!("xlink:{name}"),
                    Some("http://www.w3.org/XML/1998/namespace") => format!("xml:{name}"),
                    Some(other) => panic!("unexpected attribute namespace {other}"),
                    None => name,
                };
                element.attrs.push(Attr {
                    name,
                    namespaced: ns.is_some(),
                    value,
                });
            }

            if let Some(text) = &self.text {
                element.push_text(text);
            }
            for child in self.children {
                let tail = match child {
                    DumpedChild::Element {
                        element: child,
                        tail,
                    } => {
                        element.push(child.into_element());
                        tail
                    }
                    DumpedChild::Comment { comment, tail } => {
                        element
                            .children
                            .push(Node::Comment(comment.unwrap_or_default()));
                        tail
                    }
                };
                if let Some(tail) = tail {
                    element.push_text(&tail);
                }
            }
            element
        }
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum DumpedChild {
        Element {
            #[serde(flatten)]
            element: Dumped,
            tail: Option<String>,
        },
        Comment {
            comment: Option<String>,
            tail: Option<String>,
        },
    }

    #[test]
    fn xml2rfc_trees() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/xml2rfc");
        for golden in ["no-toc.v3.html", "sourcecode.v3.html", "rfc99999.html"] {
            let json = read_to_string(dir.join("trees").join(format!("{golden}.json"))).unwrap();
            let tree = from_str::<Dumped>(&json).unwrap().into_element();
            let expected = read_to_string(dir.join("valid").join(golden)).unwrap();
            let actual = tree.to_html();
            let (actual, expected) = (normalize(&actual), normalize(&expected));
            let line = actual.iter().zip(&expected).position(|(a, e)| a != e);
            assert!(actual == expected, "{golden} differs at line {line:?}");
        }
    }

    /// Lines without the generator version (meta tag and comment block)
    fn normalize(html: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut in_version_block = false;
        for line in html.split('\n') {
            if line.starts_with("<!-- Generator version information:") {
                in_version_block = true;
            }
            if in_version_block {
                in_version_block = line != "-->";
                continue;
            }
            if !line.contains("name=\"generator\"") {
                out.push(line);
            }
        }
        out
    }

    /// Split lxml's `{namespace}name`
    fn split(tag: &str) -> (Option<String>, String) {
        match tag.strip_prefix('{').and_then(|t| t.split_once('}')) {
            Some((ns, name)) => (Some(ns.to_owned()), name.to_owned()),
            None => (None, tag.to_owned()),
        }
    }
}
