use std::fmt::Write;

use super::{
    dom,
    xtree::{X, XTree},
};
use crate::prep::{
    util::title,
    xref::{Pn, is_appendix},
};

/// An lxml-style HTML element tree for the writer
///
/// Elements have `text` and `tail` and parent pointers, and move on append (like lxml), in an
/// arena. xml2rfc's HTML writer builds its output with lxml and edits it as it goes (wrapping
/// elements, moving tails around, looking at ancestors), so the port works on the same model and
/// converts the result to a [`dom::Element`] for serialization.
#[derive(Clone, Debug)]
pub(super) struct Tree {
    nodes: Vec<N>,
}

impl Tree {
    pub(super) fn new() -> Self {
        Self { nodes: Vec::new() }
    }

    /// A foreign (namespaced) element, like the SVG elements moved into the HTML tree
    pub(super) fn foreign(&mut self, tag: &str, ns: &str, prefix: Option<&str>) -> H {
        let h = self.element(tag);
        self.nodes[h].ns = Some(ns.to_owned());
        self.nodes[h].prefix = prefix.map(str::to_owned);
        h
    }

    pub(super) fn element(&mut self, tag: &str) -> H {
        self.nodes.push(N {
            tag: tag.to_owned(),
            element: true,
            ..N::default()
        });
        self.nodes.len() - 1
    }

    pub(super) fn declare_ns(&mut self, h: H, prefix: Option<&str>, uri: &str) {
        self.nodes[h]
            .ns_defs
            .push((prefix.map(str::to_owned), uri.to_owned()));
    }

    pub(super) fn comment(&mut self, text: &str) -> H {
        self.nodes.push(N {
            tag: "#comment".to_owned(),
            text: Some(text.to_owned()),
            ..N::default()
        });
        self.nodes.len() - 1
    }

    pub(super) fn tag(&self, h: H) -> &str {
        &self.nodes[h].tag
    }

    pub(super) fn is_comment(&self, h: H) -> bool {
        !self.nodes[h].element
    }

    pub(super) fn set_namespaced(&mut self, h: H, name: &str, value: impl Into<String>) {
        self.nodes[h].attrs.push(dom::Attr {
            name: name.to_owned(),
            namespaced: true,
            value: value.into(),
        });
    }

    /// lxml's `addprevious()`: insert `new` as the preceding sibling of `h`
    pub(super) fn add_previous(&mut self, h: H, new: H) {
        if let Some(p) = self.parent(h) {
            let i = self.index(p, h).unwrap();
            self.insert(p, i, new);
        }
    }

    pub(super) fn parent(&self, h: H) -> Option<H> {
        self.nodes[h].parent
    }

    pub(super) fn index(&self, parent: H, child: H) -> Option<usize> {
        self.nodes[parent].children.iter().position(|c| *c == child)
    }

    pub(super) fn insert(&mut self, parent: H, index: usize, child: H) {
        self.detach(child);
        self.nodes[child].parent = Some(parent);
        let children = &mut self.nodes[parent].children;
        let index = index.min(children.len());
        children.insert(index, child);
    }

    /// Descendants (not `h` itself), in document order
    pub(super) fn descendants(&self, h: H) -> Vec<H> {
        let mut out = Vec::new();
        self.push_descendants(h, &mut out);
        out
    }

    /// `h` and its descendants, in document order (lxml's `iter()`)
    pub(super) fn iter(&self, h: H) -> Vec<H> {
        let mut out = vec![h];
        self.push_descendants(h, &mut out);
        out
    }

    pub(super) fn ancestors(&self, h: H) -> Vec<H> {
        let mut out = Vec::new();
        let mut cur = self.parent(h);
        while let Some(p) = cur {
            out.push(p);
            cur = self.parent(p);
        }
        out
    }

    /// lxml's `itertext()` (comment text excluded, their tails included)
    pub(super) fn itertext(&self, h: H) -> Vec<&str> {
        let mut out = Vec::new();
        self.push_itertext(h, &mut out);
        out
    }

    /// Convert to the serializer's DOM
    pub(super) fn to_dom(&self, h: H) -> dom::Element {
        let n = &self.nodes[h];
        let mut el = dom::Element {
            name: n.tag.clone(),
            ns: n.ns.clone(),
            prefix: n.prefix.clone(),
            ns_defs: n.ns_defs.clone(),
            attrs: n.attrs.clone(),
            children: Vec::new(),
        };
        if let Some(text) = &n.text {
            el.push_text(text);
        }
        for c in &n.children {
            let cn = &self.nodes[*c];
            match cn.element {
                true => el.push(self.to_dom(*c)),
                false => el
                    .children
                    .push(dom::Node::Comment(cn.text.clone().unwrap_or_default())),
            }
            if let Some(tail) = &cn.tail {
                el.push_text(tail);
            }
        }
        el
    }

    /// The tree in the JSON format of tools/dump-xml2rfc.py, for comparing with xml2rfc
    pub(super) fn to_json(&self, h: H) -> String {
        let mut out = String::new();
        self.push_json(h, None, &mut out);
        out
    }

    /// xml2rfc's `add(tag, parent, precursor, *children, **attrib)`
    ///
    /// Like `build()`, but this also takes ids, keep-with classes, text and tail from the source
    /// element.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add(
        &mut self,
        x: &XTree<'_>,
        tag: &str,
        parent: Option<H>,
        precursor: Option<X>,
        kids: Vec<Kid>,
        attrs: Attrs<'_>,
        classes: Option<&str>,
    ) -> H {
        let elem = self.build(tag, kids, attrs, classes);
        let block = is_block(tag);
        let mut child = elem;
        if let Some(p) = precursor {
            let pn = x.get(p, "pn");
            let sn = x.get(p, "slugifiedName");
            let an = x.get(p, "anchor");
            if let Some(pn) = pn {
                let id = id_for_pn(pn);
                self.set(elem, "id", id.clone());
                if let Some(an) = an {
                    if block {
                        child = self.wrap(elem, "div", &[("id", Some(an))], None);
                    } else {
                        let mut wattrs = attrs.to_vec();
                        wattrs.push(("id", Some(&id)));
                        child = self.wrap(elem, "div", &wattrs, classes);
                        self.set_tag(elem, "div");
                        self.set_tag(child, tag);
                        for (k, _) in attrs {
                            self.del(elem, k);
                        }
                        self.set(elem, "id", an);
                    }
                }
            } else if let Some(sn) = sn {
                self.set(elem, "id", sn);
            } else if let Some(an) = an {
                self.set(elem, "id", an);
            }
            for (attr, class) in [
                ("keepWithPrevious", "keepWithPrevious"),
                ("keepWithNext", "keepWithNext"),
            ] {
                if x.get(p, attr).is_some_and(|v| !v.is_empty()) {
                    let classes = [self.get(elem, "class").unwrap_or_default(), class]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    self.set(elem, "class", classes);
                }
            }
            if self.text(elem).is_none_or(|text| text.trim().is_empty()) {
                self.set_text(elem, x.text(p).map(str::to_owned));
            }
            self.set_tail(elem, x.tail(p).map(str::to_owned));
        }
        if let Some(parent) = parent {
            self.append(parent, child);
        }
        if block && self.tail(elem).is_none_or(|tail| tail.trim().is_empty()) {
            self.set_tail(elem, Some("\n".to_owned()));
        }
        if block && child != elem && self.tail(child).is_none_or(|tail| tail.trim().is_empty()) {
            self.set_tail(child, Some("\n".to_owned()));
        }
        elem
    }

    /// xml2rfc's `build(tag, *children, classes=..., **attrib)`: lxml's ElementMaker, with classes
    pub(super) fn build(
        &mut self,
        tag: &str,
        kids: Vec<Kid>,
        attrs: Attrs<'_>,
        classes: Option<&str>,
    ) -> H {
        let h = self.element(tag);
        let mut sorted = attrs
            .iter()
            .filter_map(|(k, v)| v.map(|v| (*k, v)))
            .collect::<Vec<_>>();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (k, v) in sorted {
            self.set(h, k, v);
        }
        for kid in kids {
            match kid {
                Kid::T(text) => self.add_text(h, &text),
                Kid::E(child) => self.append(h, child),
            }
        }
        if let Some(classes) = classes.filter(|c| !c.is_empty()) {
            self.set(h, "class", classes);
        }
        if is_block(tag) && self.tail(h).is_none_or(|tail| tail.trim().is_empty()) {
            self.set_tail(h, Some("\n".to_owned()));
        }
        h
    }

    /// lxml's `set()`: keeps the position of an existing attribute
    pub(super) fn set(&mut self, h: H, name: &str, value: impl Into<String>) {
        let value = value.into();
        let attrs = &mut self.nodes[h].attrs;
        match attrs.iter_mut().find(|a| a.name == name) {
            Some(attr) => attr.value = value,
            None => attrs.push(dom::Attr {
                name: name.to_owned(),
                namespaced: false,
                value,
            }),
        }
    }

    /// Append text the way lxml's ElementMaker adds string children
    pub(super) fn add_text(&mut self, h: H, text: &str) {
        match self.last(h) {
            Some(last) => push(&mut self.nodes[last].tail, text),
            None => push(&mut self.nodes[h].text, text),
        }
    }

    pub(super) fn last(&self, h: H) -> Option<H> {
        self.nodes[h].children.last().copied()
    }

    /// Append `child` (moving it, with its tail, if it has a parent already)
    pub(super) fn append(&mut self, parent: H, child: H) {
        self.detach(child);
        self.nodes[child].parent = Some(parent);
        self.nodes[parent].children.push(child);
    }

    pub(super) fn tail(&self, h: H) -> Option<&str> {
        self.nodes[h].tail.as_deref()
    }

    pub(super) fn set_tail(&mut self, h: H, tail: Option<String>) {
        self.nodes[h].tail = tail;
    }

    /// `wrap(h, tag, **kwargs)`
    pub(super) fn wrap(&mut self, h: H, tag: &str, attrs: Attrs<'_>, classes: Option<&str>) -> H {
        let w = self.build(tag, Vec::new(), attrs, classes);
        self.append(w, h);
        w
    }

    pub(super) fn set_tag(&mut self, h: H, tag: &str) {
        self.nodes[h].tag = tag.to_owned();
    }

    pub(super) fn del(&mut self, h: H, name: &str) {
        self.nodes[h].attrs.retain(|a| a.name != name);
    }

    pub(super) fn get(&self, h: H, name: &str) -> Option<&str> {
        self.nodes[h]
            .attrs
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_str())
    }

    pub(super) fn text(&self, h: H) -> Option<&str> {
        self.nodes[h].text.as_deref()
    }

    pub(super) fn set_text(&mut self, h: H, text: Option<String>) {
        self.nodes[h].text = text;
    }

    fn detach(&mut self, child: H) {
        if let Some(p) = self.nodes[child].parent.take() {
            self.nodes[p].children.retain(|c| *c != child);
        }
    }

    fn push_descendants(&self, h: H, out: &mut Vec<H>) {
        for c in &self.nodes[h].children {
            out.push(*c);
            self.push_descendants(*c, out);
        }
    }

    fn push_itertext<'s>(&'s self, h: H, out: &mut Vec<&'s str>) {
        let n = &self.nodes[h];
        if n.element
            && let Some(t) = &n.text
        {
            out.push(t);
        }
        for c in &n.children {
            self.push_itertext(*c, out);
            if let Some(t) = &self.nodes[*c].tail {
                out.push(t);
            }
        }
    }

    fn push_json(&self, h: H, parent_tag: Option<&str>, out: &mut String) {
        let n = &self.nodes[h];
        let _ = parent_tag;
        if !n.element {
            write!(
                out,
                "{{\"comment\": {}, \"tail\": {}}}",
                json_str(n.text.as_deref()),
                json_str(n.tail.as_deref())
            )
            .unwrap();
            return;
        }
        let tag = match &n.ns {
            Some(ns) => format!("{{{ns}}}{}", n.tag),
            None => n.tag.clone(),
        };
        write!(out, "{{\"tag\": {}, \"attrs\": [", json_str(Some(&tag))).unwrap();
        for (i, dom::Attr { name, value, .. }) in n.attrs.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            write!(out, "[{}, {}]", json_str(Some(name)), json_str(Some(value))).unwrap();
        }
        write!(
            out,
            "], \"text\": {}, \"tail\": {}, \"children\": [",
            json_str(n.text.as_deref()),
            json_str(n.tail.as_deref())
        )
        .unwrap();
        for (i, c) in n.children.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            self.push_json(*c, Some(&n.tag), out);
        }
        out.push_str("]}");
    }
}

impl Default for Tree {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, Default)]
struct N {
    tag: String,
    /// `None` for comments
    element: bool,
    ns: Option<String>,
    prefix: Option<String>,
    ns_defs: Vec<(Option<String>, String)>,
    /// (qualified name, namespaced, value)
    attrs: Vec<dom::Attr>,
    text: Option<String>,
    tail: Option<String>,
    parent: Option<H>,
    children: Vec<H>,
}

pub(super) type H = usize;

/// A child for [`build()`]: text, or an element
pub(super) enum Kid {
    T(String),
    E(H),
}

impl From<&str> for Kid {
    fn from(s: &str) -> Self {
        Self::T(s.to_owned())
    }
}

impl From<String> for Kid {
    fn from(s: String) -> Self {
        Self::T(s)
    }
}

/// Attributes for [`build()`]; `None` values are left out
pub(super) type Attrs<'s> = &'s [(&'s str, Option<&'s str>)];

/// `utils.is_htmlblock()`
pub(super) fn is_block(tag: &str) -> bool {
    HTML_BLOCKS.contains(&tag)
}

const HTML_BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "div",
    "dl",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "nav",
    "ol",
    "p",
    "pre",
    "script",
    "section",
    "table",
    "ul",
];

/// `id_for_pn()`: the HTML id for a `pn`
pub(super) fn id_for_pn(pn: &str) -> String {
    if is_appendix(pn) {
        let Pn { num, para, .. } = Pn::split(pn);
        let frag = format!("appendix-{}", title(&num));
        return match para.filter(|p| !p.is_empty()) {
            Some(para) => format!("{frag}-{para}"),
            None => frag,
        };
    }
    pn.to_owned()
}

pub(crate) fn push(slot: &mut Option<String>, text: &str) {
    match slot {
        Some(s) => s.push_str(text),
        None => *slot = Some(text.to_owned()),
    }
}

fn json_str(s: Option<&str>) -> String {
    let Some(s) = s else {
        return "null".to_owned();
    };
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => write!(out, "\\u{:04x}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
