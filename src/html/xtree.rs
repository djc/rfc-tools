use crate::xml::{Node, mixed::TextOrChild, svg::Svg};

/// A read-only, lxml-style view of the typed document for the HTML writer
///
/// xml2rfc's HTML writer navigates its source tree freely (`getparent()`, `getprevious()`,
/// `iterdescendants()`, ...) and reads `text` and `tail`. The view indexes the typed model for
/// that; attributes are still read from the typed elements. The writer also adds an empty
/// `<address><postal/>` to some authors while rendering, which the view supports with synthetic
/// elements.
pub(super) struct XTree<'a> {
    nodes: Vec<XN<'a>>,
}

impl<'a> XTree<'a> {
    pub(super) fn new(root: &'a dyn Node) -> Self {
        let mut tree = Self { nodes: Vec::new() };
        tree.add(root, None);
        tree
    }

    pub(super) fn node(&self, x: X) -> Option<&'a dyn Node> {
        self.nodes[x].node
    }

    pub(super) fn svg(&self, x: X) -> Option<&'a Svg> {
        self.nodes[x].node.and_then(|n| n.downcast_ref::<Svg>())
    }

    pub(super) fn get(&self, x: X, name: &str) -> Option<&'a str> {
        let node = self.nodes[x].node?;
        if let Some(svg) = node.downcast_ref::<Svg>() {
            return svg.attr(name);
        }
        node.attr(name)
    }

    pub(super) fn has_attrs(&self, x: X) -> bool {
        match self.nodes[x].node {
            Some(n) => n.attr_names().iter().any(|a| n.attr(a).is_some()),
            None => false,
        }
    }

    pub(super) fn text(&self, x: X) -> Option<&str> {
        self.nodes[x].text.as_deref()
    }

    pub(super) fn tail(&self, x: X) -> Option<&str> {
        self.nodes[x].tail.as_deref()
    }

    pub(super) fn children(&self, x: X) -> Vec<X> {
        self.nodes[x].children.clone()
    }

    pub(super) fn len(&self, x: X) -> usize {
        self.nodes[x].children.len()
    }

    /// The first child with `tag`
    pub(super) fn find(&self, x: X, tag: &str) -> Option<X> {
        self.nodes[x]
            .children
            .iter()
            .copied()
            .find(|c| self.tag(*c) == tag)
    }

    pub(super) fn tag(&self, x: X) -> &str {
        match self.nodes[x].node {
            Some(n) => n.tag(),
            None => self.nodes[x].synthetic,
        }
    }

    pub(super) fn findall(&self, x: X, tag: &str) -> Vec<X> {
        self.nodes[x]
            .children
            .iter()
            .copied()
            .filter(|c| self.tag(*c) == tag)
            .collect()
    }

    /// Descendants with `tag`, in document order
    pub(super) fn descendants(&self, x: X, tag: &str) -> Vec<X> {
        let mut out = Vec::new();
        self.push_descendants(x, tag, &mut out);
        out
    }

    pub(super) fn previous(&self, x: X) -> Option<X> {
        let p = self.parent(x)?;
        let siblings = &self.nodes[p].children;
        let i = siblings.iter().position(|c| *c == x)?;
        i.checked_sub(1).map(|i| siblings[i])
    }

    pub(super) fn parent(&self, x: X) -> Option<X> {
        self.nodes[x].parent
    }

    pub(super) fn next(&self, x: X) -> Option<X> {
        let p = self.parent(x)?;
        let siblings = &self.nodes[p].children;
        let i = siblings.iter().position(|c| *c == x)?;
        siblings.get(i + 1).copied()
    }

    pub(super) fn has_ancestor(&self, x: X, tag: &str) -> bool {
        self.ancestors(x).iter().any(|a| self.tag(*a) == tag)
    }

    pub(super) fn ancestors(&self, x: X) -> Vec<X> {
        let mut out = Vec::new();
        let mut cur = self.parent(x);
        while let Some(p) = cur {
            out.push(p);
            cur = self.parent(p);
        }
        out
    }

    /// lxml's `itertext()`
    pub(super) fn itertext(&self, x: X) -> Vec<&str> {
        let mut out = Vec::new();
        self.push_itertext(x, &mut out);
        out
    }

    /// Add a synthetic empty element (xml2rfc's writer adding `<address>`/`<postal>`)
    pub(super) fn insert_synthetic(&mut self, parent: X, index: usize, tag: &'static str) -> X {
        let x = self.nodes.len();
        self.nodes.push(XN {
            node: None,
            synthetic: tag,
            text: None,
            tail: None,
            parent: Some(parent),
            children: Vec::new(),
        });
        let children = &mut self.nodes[parent].children;
        children.insert(index.min(children.len()), x);
        x
    }

    fn add(&mut self, node: &'a dyn Node, parent: Option<X>) -> X {
        let x = self.nodes.len();
        self.nodes.push(XN {
            node: Some(node),
            synthetic: "",
            text: None,
            tail: None,
            parent,
            children: Vec::new(),
        });

        for item in node.items() {
            match item {
                TextOrChild::Text(text) => match self.nodes[x].children.last().copied() {
                    Some(last) => push(&mut self.nodes[last].tail, text),
                    None => push(&mut self.nodes[x].text, text),
                },
                TextOrChild::Child(child) => {
                    let c = self.add(child, Some(x));
                    self.nodes[x].children.push(c);
                }
            }
        }
        x
    }

    fn push_descendants(&self, x: X, tag: &str, out: &mut Vec<X>) {
        for c in &self.nodes[x].children {
            if self.tag(*c) == tag {
                out.push(*c);
            }
            self.push_descendants(*c, tag, out);
        }
    }

    fn push_itertext<'s>(&'s self, x: X, out: &mut Vec<&'s str>) {
        if !self.is_comment_or_pi(x)
            && let Some(t) = &self.nodes[x].text
        {
            out.push(t);
        }
        for c in &self.nodes[x].children {
            self.push_itertext(*c, out);
            if let Some(t) = &self.nodes[*c].tail {
                out.push(t);
            }
        }
    }

    pub(super) fn is_comment_or_pi(&self, x: X) -> bool {
        self.nodes[x].node.is_some_and(|n| !n.is_element())
    }

    pub(super) fn root(&self) -> X {
        0
    }
}

struct XN<'a> {
    node: Option<&'a dyn Node>,
    /// The tag of a synthetic element
    synthetic: &'static str,
    text: Option<String>,
    tail: Option<String>,
    parent: Option<X>,
    children: Vec<X>,
}

pub(super) type X = usize;

fn push(slot: &mut Option<String>, text: &str) {
    match slot {
        Some(s) => s.push_str(text),
        None => *slot = Some(text.to_owned()),
    }
}
