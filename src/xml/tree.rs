use super::{
    mixed::{Item, Node, TextOrChild},
    model::AnyElement,
};

/// An lxml-style view of element content: `text`, then children each followed by a `tail`
///
/// xml2rfc manipulates its tree through lxml, where text belongs either to an element (`.text`,
/// before its first child) or to a child (`.tail`, after it). Porting that code is far less
/// error-prone with the same model, so content is taken out of a typed element into an `Lx`,
/// edited, and put back.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Lx {
    pub text: Option<String>,
    pub children: Vec<Child>,
}

impl Lx {
    /// Take the content out of `node`, leaving it empty
    pub(crate) fn take(node: &mut dyn Node) -> Self {
        let mut lx = Self::default();
        for item in node.take_items() {
            match item {
                Item::Text(text) => match lx.children.last_mut() {
                    Some(child) => push(&mut child.tail, &text),
                    None => push(&mut lx.text, &text),
                },
                Item::Element(el) => lx.children.push(Child { el, tail: None }),
            }
        }
        lx
    }

    /// Put content back into `node`
    #[allow(clippy::result_large_err)] // see AnyElement
    pub(crate) fn put(self, node: &mut dyn Node) -> Result<(), AnyElement> {
        let mut items = Vec::with_capacity(self.children.len() * 2 + 1);
        if let Some(text) = self.text {
            items.push(Item::Text(text));
        }
        for child in self.children {
            items.push(Item::Element(child.el));
            if let Some(tail) = child.tail {
                items.push(Item::Text(tail));
            }
        }
        node.put_items(items)
    }

    /// Edit the content of `node` in place
    pub(crate) fn edit<R>(node: &mut dyn Node, f: impl FnOnce(&mut Self) -> R) -> R {
        let mut lx = Self::take(node);
        let result = f(&mut lx);
        if let Err(el) = lx.put(node) {
            panic!("<{}> is not allowed in <{}>", el.node().tag(), node.tag());
        }
        result
    }

    pub(crate) fn position(&self, tag: &str) -> Option<usize> {
        self.children.iter().position(|c| c.tag() == tag)
    }

    /// xml2rfc's `remove()`, which keeps the tail
    ///
    /// The tail goes to the previous sibling's tail, or to the parent's text.
    pub(crate) fn remove_keep_tail(&mut self, i: usize) -> Child {
        let mut child = self.children.remove(i);
        if let Some(tail) = child.tail.take().filter(|t| !t.is_empty()) {
            match i {
                0 => push(&mut self.text, &tail),
                _ => push(&mut self.children[i - 1].tail, &tail),
            }
        }
        child
    }
}

/// Text before the first child (lxml's `.text`), read-only
pub(crate) fn text(node: &dyn Node) -> Option<String> {
    let mut out = None;
    let mut first = true;
    node.for_each_item(&mut |item| {
        if first && let TextOrChild::Text(t) = item {
            out = Some(t.to_owned());
        }
        first = false;
    });
    out
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Child {
    pub el: AnyElement,
    pub tail: Option<String>,
}

impl Child {
    pub(crate) fn new(el: impl Into<AnyElement>) -> Self {
        Self {
            el: el.into(),
            tail: None,
        }
    }

    pub(crate) fn node(&self) -> &dyn Node {
        self.el.node()
    }

    pub(crate) fn node_mut(&mut self) -> &mut dyn Node {
        self.el.node_mut()
    }

    pub(crate) fn tag(&self) -> &str {
        self.el.node().tag()
    }
}

pub(crate) fn push(slot: &mut Option<String>, text: &str) {
    match slot {
        Some(s) => s.push_str(text),
        None => *slot = Some(text.to_owned()),
    }
}

/// Whether a string is None or whitespace only, like `not (s and s.strip())`
pub(crate) fn blank(s: &Option<String>) -> bool {
    s.as_deref().is_none_or(|s| s.trim().is_empty())
}
