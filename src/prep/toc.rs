use super::{
    preptool::{IndexEntry, Prep, append, element, set_text, text_element},
    util::{clean_text, py_strip, slugify_name, title},
    xref::{Pn, is_appendix, level_of_section_num},
};
use crate::xml::{
    Node,
    mixed::{Comment, Pi},
    model::AnyElement,
    tree::{Child, Lx, push, text},
};

pub(super) struct TocBuilder<'p, 'a> {
    pub(super) prep: &'p mut Prep<'a>,
    pub(super) keep_lines: u32,
    pub(super) refs_numbered: bool,
}

impl TocBuilder<'_, '_> {
    /// `toc_entries()`; this sets `slugifiedName` on names that lack it
    pub(super) fn entries(&mut self, e: &mut dyn Node) -> Vec<AnyElement> {
        let tag = e.tag().to_owned();
        if e.attr("toc") != Some("include")
            && !matches!(
                tag.as_str(),
                "rfc" | "front" | "middle" | "back" | "references"
            )
        {
            return Vec::new();
        }

        let mut sub = Vec::new();
        for c in e.child_nodes_mut() {
            sub.extend(self.entries(c));
        }
        if let Some(first) = sub.first() {
            let m = first_xref_num(first).chars().count();
            for li in &mut sub {
                let num = first_xref_num(li);
                let starts_appendix = num.starts_with("Appendix");
                let l = num.chars().count();
                trim_first_xref_tail(li, |tail| {
                    let chars = tail.chars().rev().take(2).collect::<Vec<_>>();
                    l > m
                        && chars.len() == 2
                        && chars.iter().all(|c| *c == ' ' || *c == '\u{a0}')
                        && !starts_appendix
                });
            }
        }

        if matches!(tag.as_str(), "section" | "references") {
            let mut li = element("li", &[]);
            let t = self.entry_t(e);
            append(li.node_mut(), t);
            if !sub.is_empty() {
                let mut ul = element(
                    "ul",
                    &[
                        ("empty", "true"),
                        ("spacing", "compact"),
                        ("bare", "true"),
                        ("indent", "2"),
                    ],
                );
                Lx::edit(ul.node_mut(), |lx| {
                    lx.children.extend(sub.into_iter().map(Child::new))
                });
                append(li.node_mut(), ul);
            }
            vec![li]
        } else {
            sub
        }
    }

    /// `toc_entry_t()`
    fn entry_t(&mut self, s: &mut dyn Node) -> AnyElement {
        let numbered =
            s.attr("numbered") == Some("true") || (s.tag() == "references" && self.refs_numbered);
        let pn = s.attr("pn").unwrap_or_default().to_owned();
        let (num, num_format) = match numbered {
            false => (String::new(), "none"),
            true => {
                let num = Pn::split(&pn).num;
                let num = title(&num);
                match is_appendix(&pn) && level_of_section_num(&num) == 1 {
                    true => (format!("Appendix {num}"), "default"),
                    false => (num, "counter"),
                }
            }
        };

        let mut t = match self.keep_lines > 0 {
            true => {
                self.keep_lines -= 1;
                element("t", &[("keepWithNext", "true")])
            }
            false => element("t", &[]),
        };
        let xref = element(
            "xref",
            &[
                ("target", &pn),
                ("format", num_format),
                ("derivedContent", &num),
            ],
        );
        let tail = match (py_strip(&num).is_empty(), num.is_empty()) {
            (false, _) => format!(".{SPACER}"),
            (true, false) => SPACER.to_owned(),
            (true, true) => String::new(),
        };
        Lx::edit(t.node_mut(), |lx| {
            lx.children.push(Child {
                el: xref,
                tail: Some(tail),
            })
        });

        if let Some(name) = s.find_mut("name") {
            let text = clean_text(&name.itertext().concat());
            if !text.is_empty() {
                let slug = match name.attr("slugifiedName").filter(|s| !s.is_empty()) {
                    Some(slug) => slug.to_owned(),
                    None => {
                        let slug = slugify_name(&format!("name-{text}"), &mut self.prep.seen_slugs);
                        name.set_attr("slugifiedName", slug.clone());
                        slug
                    }
                };
                let mut xref = element(
                    "xref",
                    &[
                        ("target", &slug),
                        ("format", "title"),
                        ("derivedContent", ""),
                    ],
                );
                let mut copy = clone_node(name);
                let mut reduced = Lx::take(copy.node_mut());
                copy_reduce(&mut reduced);
                reduced.put(xref.node_mut()).ok();
                append(t.node_mut(), xref);
            }
        }
        t
    }
}

/// `check_refs_numbered()`: whether the last `<middle>` section is numbered
pub(super) fn refs_numbered(root: &dyn Node) -> bool {
    root.find("middle")
        .and_then(|m| {
            m.find_all("section")
                .last()
                .map(|s| s.attr("numbered").unwrap_or("true") == "true")
        })
        .unwrap_or(true)
}

/// The `derivedContent` of the first `<xref>` of the `<t>` of a ToC `<li>`
fn first_xref_num(li: &AnyElement) -> String {
    li.node()
        .find("t")
        .and_then(|t| t.find("xref"))
        .and_then(|x| x.attr("derivedContent"))
        .unwrap_or_default()
        .to_owned()
}

/// Remove the last character of the first `<xref>`'s tail, if `cond(tail)`
///
/// That is the `<xref>` in the `<t>` of a ToC `<li>`.
fn trim_first_xref_tail(li: &mut AnyElement, cond: impl Fn(&str) -> bool) {
    let Some(t) = li.node_mut().find_mut("t") else {
        return;
    };
    Lx::edit(t, |lx| {
        if let Some(i) = lx.position("xref")
            && let Some(tail) = &mut lx.children[i].tail
            && cond(tail)
        {
            tail.pop();
        }
    });
}

const SPACER: &str = "\u{a0}\u{a0}";

fn clone_node(node: &dyn Node) -> AnyElement {
    let mut el = AnyElement::new(node.tag()).unwrap();
    for name in node.attr_names() {
        if let Some(v) = node.attr(name) {
            el.node_mut().set_attr(name, v);
        }
    }
    // Content: round trip through items of a clone
    let mut items = Vec::new();
    node.for_each_item(&mut |item| match item {
        crate::xml::mixed::TextOrChild::Text(t) => {
            items.push(crate::xml::mixed::Item::Text(t.to_owned()))
        }
        crate::xml::mixed::TextOrChild::Child(c) => {
            items.push(crate::xml::mixed::Item::Element(any_clone(c)))
        }
    });
    el.node_mut().put_items(items).ok();
    el
}

/// Clone a node of any kind as an `AnyElement`
pub(crate) fn any_clone(node: &dyn Node) -> AnyElement {
    if let Some(c) = node.downcast_ref::<Comment>() {
        return c.clone().into();
    }
    if let Some(p) = node.downcast_ref::<Pi>() {
        return p.clone().into();
    }
    if let Some(s) = node.downcast_ref::<crate::xml::svg::Svg>() {
        return s.clone().into();
    }
    clone_node(node)
}

/// `copy_reduce()`: turn elements that `<xref>` can't hold into text
///
/// Like xml2rfc (iterating lxml descendants while removing them), this stops after removing an
/// element that has children.
fn copy_reduce(lx: &mut Lx) -> bool {
    let mut i = 0;
    while i < lx.children.len() {
        let tag = lx.children[i].tag().to_owned();
        if XREF_TAGS.contains(&tag.as_str()) {
            let stop = Lx::edit(lx.children[i].node_mut(), copy_reduce);
            if stop {
                return true;
            }
            i += 1;
            continue;
        }

        let c = lx.children.remove(i);
        let node = c.node();
        let own = match &c.el {
            AnyElement::Comment(comment) => Some(comment.text.clone()),
            AnyElement::Pi(pi) => Some(pi.data.clone()),
            _ => text(node),
        };
        let own_empty = own.as_deref().is_none_or(str::is_empty);
        let mut add = if tag == "xref" && own_empty {
            node.attr("derivedContent").unwrap_or_default().to_owned()
        } else if tag == "eref" && own_empty {
            node.attr("target").unwrap_or_default().to_owned()
        } else {
            own.unwrap_or_default()
        };
        add.push_str(c.tail.as_deref().unwrap_or_default());
        match i {
            0 => push(&mut lx.text, &add),
            _ => push(&mut lx.children[i - 1].tail, &add),
        }
        if !node.child_nodes().is_empty() {
            return true;
        }
    }
    false
}

const XREF_TAGS: &[&str] = &["em", "strong", "sub", "sup", "tt"];

/// `letter_li()`
pub(super) fn letter_li(letter: &str, entries: &[IndexEntry]) -> AnyElement {
    let anchor = letter_anchor(letter);
    let mut li = element("li", &[]);
    let mut t = element("t", &[("anchor", &anchor), ("keepWithNext", "true")]);
    let xref = mkxref(Some(letter), &[("target", &anchor), ("format", "none")]);
    Lx::edit(t.node_mut(), |lx| {
        lx.text = Some(format!("\n{}", " ".repeat(12)));
        lx.children.push(Child {
            el: xref,
            tail: Some("\n".to_owned()),
        });
    });
    append(li.node_mut(), t);

    let mut dl = element("dl", &[("spacing", "compact")]);
    let mut items = Vec::<(String, Vec<&IndexEntry>)>::new();
    for entry in entries {
        match items.iter_mut().find(|(item, _)| *item == entry.item) {
            Some((_, list)) => list.push(entry),
            None => items.push((entry.item.clone(), vec![entry])),
        }
    }
    items.sort_by_key(|(item, _)| casefold(item));
    for (item, list) in items {
        let regular = list
            .iter()
            .filter(|e| e.sub.is_none())
            .copied()
            .collect::<Vec<_>>();
        let subs = list
            .iter()
            .filter(|e| e.sub.is_some())
            .copied()
            .collect::<Vec<_>>();
        let (dt, dd) = entry_dt_dd(&item, &regular, 18);
        append(dl.node_mut(), dt);
        append(dl.node_mut(), dd);
        if !subs.is_empty() {
            append(dl.node_mut(), element("dt", &[]));
            let mut sub_dd = element("dd", &[]);
            append(sub_dd.node_mut(), sub_dl(&subs));
            append(dl.node_mut(), sub_dd);
        }
    }

    let mut li2 = element("li", &[]);
    append(li2.node_mut(), dl);
    let mut ul = element("ul", &[("empty", "true"), ("spacing", "compact")]);
    append(ul.node_mut(), li2);
    append(li.node_mut(), ul);
    li
}

pub(super) fn letter_anchor(letter: &str) -> String {
    let n = letter.bytes().fold(0u128, |n, b| (n << 8) | u128::from(b));
    format!("rfc.index.u{n}")
}

pub(super) fn mkxref(text: Option<&str>, attrs: &[(&str, &str)]) -> AnyElement {
    let mut xref = element("xref", attrs);
    if let Some(text) = text.filter(|t| !t.is_empty()) {
        set_text(xref.node_mut(), Some(text.to_owned()));
    }
    xref
}

fn casefold(s: &str) -> String {
    s.to_lowercase().replace('ß', "ss")
}

/// `entry_dt_dd()`
fn entry_dt_dd(label: &str, entries: &[&IndexEntry], indent: usize) -> (AnyElement, AnyElement) {
    let dt = text_element("dt", &[], label);
    let mut dd = element("dd", &[]);
    if !entries.is_empty() {
        let mut t = element("t", &[]);
        let anchored = entries
            .iter()
            .filter(|e| !e.anchor.is_empty())
            .collect::<Vec<_>>();
        let mut lx = Lx {
            text: Some(format!("\n{}", " ".repeat(indent + 2))),
            children: Vec::new(),
        };
        for (i, entry) in anchored.iter().enumerate() {
            let text = match matches!(entry.anchor_tag.as_str(), "reference" | "referencegroup") {
                true => Some("Reference"),
                false => None,
            };
            let mut xr = mkxref(text, &[("target", &entry.anchor)]);
            if entry.primary {
                let mut em = element("em", &[]);
                append(em.node_mut(), xr);
                xr = element("strong", &[]);
                append(xr.node_mut(), em);
            }
            let mut tail = String::new();
            if i < anchored.len() - 1 {
                tail.push_str("; ");
            }
            tail.push('\n');
            lx.children.push(Child {
                el: xr,
                tail: Some(tail),
            });
        }
        lx.put(t.node_mut()).ok();
        append(dd.node_mut(), t);
    }
    (dt, dd)
}

/// `sub_dl()`
fn sub_dl(entries: &[&IndexEntry]) -> AnyElement {
    let mut subs = Vec::<(String, Vec<&IndexEntry>)>::new();
    for entry in entries {
        let sub = entry.sub.clone().unwrap_or_default();
        match subs.iter_mut().find(|(s, _)| *s == sub) {
            Some((_, list)) => list.push(entry),
            None => subs.push((sub, vec![entry])),
        }
    }
    subs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut dl = element("dl", &[("spacing", "compact")]);
    for (sub, list) in subs {
        let (dt, dd) = entry_dt_dd(&sub, &list, 22);
        append(dl.node_mut(), dt);
        append(dl.node_mut(), dd);
    }
    dl
}
