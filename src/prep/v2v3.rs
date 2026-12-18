use std::mem::take;

use super::{
    XML2RFC_VERSION,
    preptool::remove_prolog_pis,
    pretty::pretty_print,
    tags::{BLOCK_TAGS, is},
};
use crate::xml::{
    self, Node,
    mixed::Comment,
    model::{self, AnyElement, Rfc},
    tree::{Child, Lx, blank, push, text},
};

/// Run xml2rfc's v2→v3 converter (`writers/v2v3.py`) on a document
///
/// xml2rfc does this for every document that doesn't say `version="3"`, before prepping it.
/// Handlers run in the order of v2v3's `selectors` list, each on the elements its selector
/// matched (in document order) before it started. Only the handlers that matter for documents in
/// the v3 vocabulary are ported: kramdown-rfc never sets `version="3"`, so xml2rfc runs the
/// converter on all of its output. Handling of v2-only elements (`<list>`, `<spanx>`,
/// `<texttable>`, `<vspace>`, ...) and attributes is not.
pub fn convert_v2v3(rfc: &mut Rfc) {
    if rfc.version.as_deref() == Some("3") {
        return;
    }

    walk(rfc, &mut back);
    walk(rfc, &mut codes);
    walk(rfc, &mut date);
    walk(rfc, &mut figures);
    walk(rfc, &mut relrefs);
    rfc_element(rfc);
    walk(rfc, &mut formats);
    walk(rfc, &mut titles);
    walk(rfc, &mut |node| {
        if let Some(slot) = node.attr_slot("anchor") {
            idref(slot)
        }
    });
    walk(rfc, &mut |node| {
        if node.tag() == "xref" {
            idref(node.attr_slot("target").unwrap())
        }
    });
    processing_instructions(rfc);
    promote_blocks(rfc);
    walk(rfc, &mut |node| yes_no(node));
    remove_prolog_pis(rfc);
    pretty_print(rfc);

    rfc.version = Some("3".to_owned());
    Lx::edit(rfc, |lx| {
        lx.children.insert(
            0,
            Child {
                el: Comment {
                    text: format!(" xml2rfc v2v3 conversion {XML2RFC_VERSION} "),
                }
                .into(),
                tail: Some("\n  ".to_owned()),
            },
        );
    });
}

/// Apply `f` to `node` and then to all its descendants, in document order
pub(crate) fn walk(node: &mut dyn Node, f: &mut dyn FnMut(&mut dyn Node)) {
    f(node);
    node.for_each_child_mut(&mut |child| walk(child, f));
}

/// Group multiple top-level `<references>` in `<back>` under one
fn back(node: &mut dyn Node) {
    if node.tag() != "back" {
        return;
    }

    Lx::edit(node, |lx| {
        let refs = lx
            .children
            .iter()
            .enumerate()
            .filter(|(_, c)| c.tag() == "references")
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if refs.len() < 2 {
            return;
        }

        let pos = refs[0];
        let mut outer = Lx {
            text: None,
            children: vec![Child::new(model::Name {
                content: vec![xml::Content::Text("References".to_owned())],
                ..Default::default()
            })],
        };
        for i in refs.into_iter().rev() {
            // lxml's append() moves the element with its tail
            outer.children.insert(1, lx.children.remove(i));
        }

        let mut references = model::References::default();
        outer.put(&mut references).unwrap();
        lx.children.insert(pos, Child::new(references));
    });
}

/// `element_code()`: drop country prefixes from postal codes
fn codes(node: &mut dyn Node) {
    if node.tag() != "code" {
        return;
    }
    let Some(text) = text_of(node) else {
        return;
    };
    let mut chars = text.chars();
    let prefix_ok = matches!(chars.next(), Some('A'..='Z'))
        && match chars.next() {
            Some('-') => true,
            Some('A'..='Z') => chars.next() == Some('-'),
            _ => false,
        };
    if !prefix_ok {
        return;
    }
    let (cc, num) = text.split_once('-').unwrap();
    if [
        "AX", "CH", "FI", "HR", "FL", "LT", "L", "MC", "MD", "SE", "SI",
    ]
    .contains(&cc)
    {
        let num = num.to_owned();
        Lx::edit(node, |lx| lx.text = Some(num));
    }
}

fn text_of(node: &dyn Node) -> Option<String> {
    text(node)
}

fn date(node: &mut dyn Node) {
    let Some(date) = node.downcast_mut::<model::Date>() else {
        return;
    };
    if let Some(year) = &date.year
        && !year.chars().all(|c| c.is_ascii_digit())
    {
        let year = date.year.take().unwrap();
        Lx::edit(date, |lx| lx.text = Some(year));
    }
}

/// Unwrap figures that have no anchor, title or name
fn figures(node: &mut dyn Node) {
    Lx::edit(node, |lx| {
        let mut i = 0;
        while i < lx.children.len() {
            if lx.children[i].tag() != "figure" {
                i += 1;
                continue;
            }

            let AnyElement::Figure(figure) = &mut lx.children[i].el else {
                unreachable!()
            };

            let mut figure_lx = Lx::take(figure);
            let embedded = embedded_artwork(&figure_lx);
            let unwrap = embedded.is_some()
                && ((figure.anchor.is_none() && figure.title.is_none())
                    || figure.suppress_title.as_deref() == Some("true"))
                && !figure_lx.children.iter().any(|c| c.tag() == "name");

            if unwrap {
                let mut tail = lx.children[i].tail.take();
                with_child_at(&mut figure_lx, embedded.as_ref().unwrap(), &mut |art| {
                    art.tail = tail.take()
                });
                lx.children.remove(i);
                let n = figure_lx.children.len();
                for (k, child) in figure_lx.children.into_iter().enumerate() {
                    lx.children.insert(i + k, child);
                }
                i += n;
            } else {
                figure.suppress_title = None;
                figure_lx.put(figure).unwrap();
                i += 1;
            }
        }
    });
}

/// Path (child indices) to the figure's `.//artwork`, or else its `./sourcecode`
fn embedded_artwork(lx: &Lx) -> Option<Vec<usize>> {
    fn find(lx: &Lx, path: &mut Vec<usize>) -> bool {
        for (i, child) in lx.children.iter().enumerate() {
            path.push(i);
            if child.tag() == "artwork" {
                return true;
            }
            let mut inner = child.el.clone();
            if find(&Lx::take(inner.node_mut()), path) {
                return true;
            }
            path.pop();
        }
        false
    }

    let mut path = Vec::new();
    if find(lx, &mut path) {
        return Some(path);
    }
    lx.children
        .iter()
        .position(|c| c.tag() == "sourcecode")
        .map(|i| vec![i])
}

/// Apply `f` to the child at `path` (indices into nested children)
fn with_child_at(lx: &mut Lx, path: &[usize], f: &mut dyn FnMut(&mut Child)) {
    match path {
        [i] => f(&mut lx.children[*i]),
        [i, rest @ ..] => Lx::edit(lx.children[*i].node_mut(), |inner| {
            with_child_at(inner, rest, f)
        }),
        [] => {}
    }
}

/// Replace the deprecated `<relref>` with `<xref>`
///
/// This is shared with the preptool.
pub(crate) fn relrefs(node: &mut dyn Node) {
    if node.find("relref").is_none() {
        return;
    }
    Lx::edit(node, |lx| {
        for child in &mut lx.children {
            let AnyElement::Relref(relref) = &mut child.el else {
                continue;
            };
            let content = Lx::take(relref);
            let mut xref = model::Xref {
                xml_base: relref.xml_base.take(),
                xml_lang: relref.xml_lang.take(),
                target: relref.target.take(),
                section: relref.section.take(),
                relative: relref.relative.take(),
                section_format: relref.display_format.take(),
                derived_content: relref.derived_content.take(),
                derived_link: relref.derived_link.take(),
                ..Default::default()
            };
            content.put(&mut xref).unwrap();
            child.el = xref.into();
        }
    });
}

/// Insert `<seriesInfo>` (and `<link>`) for the document from `<rfc>` attributes
pub(crate) fn rfc_element(rfc: &mut Rfc) {
    if rfc.ipr.as_deref() == Some("none") {
        return;
    }

    let mut new = Vec::new();
    if let (Some(category), Some(series_no)) = (&rfc.category, rfc.series_no.take()) {
        new.push(("seriesInfo", category.clone(), series_no));
    }
    if let Some(number) = &rfc.number {
        new.push(("seriesInfo", "RFC".to_owned(), number.clone()));
    } else if let Some(doc_name) = &rfc.doc_name {
        new.push(("draft", "Internet-Draft".to_owned(), doc_name.clone()));
    }

    let link = match (&rfc.number, &rfc.doc_name) {
        (Some(_), Some(doc_name)) => Some(model::Link {
            rel: Some("prev".to_owned()),
            href: Some(format!("https://datatracker.ietf.org/doc/{doc_name}")),
            ..Default::default()
        }),
        _ => None,
    };

    Lx::edit(rfc, |lx| {
        if let Some(link) = link {
            lx.children.insert(0, Child::new(link));
        }

        let front = lx.children.iter_mut().find(|c| c.tag() == "front").unwrap();
        Lx::edit(front.node_mut(), |front| {
            let i = front.position("title").map_or(0, |i| i + 1);
            let series = front
                .children
                .iter()
                .filter_map(|c| c.node().downcast_ref::<model::SeriesInfo>())
                .map(|s| (s.name.clone(), s.value.clone()))
                .collect::<Vec<_>>();

            for (kind, name, value) in new {
                let exists = match kind {
                    "draft" => series
                        .iter()
                        .any(|(n, _)| n.as_deref() == Some("Internet-Draft")),
                    _ => series.contains(&(Some(name.clone()), Some(value.clone()))),
                };
                if !exists {
                    front.children.insert(
                        i,
                        Child::new(model::SeriesInfo {
                            name: Some(name),
                            value: Some(value),
                            ..Default::default()
                        }),
                    );
                }
            }
        });
    });
}

/// `element_format()`: replace `<format>` with a `target` on its parent
///
/// `<format>` is still found in bibxml references. The parent only gets the `target` if it has
/// none.
fn formats(node: &mut dyn Node) {
    if node.find("format").is_none() {
        return;
    }
    let mut target = node
        .attr("target")
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    let mut new_target = None;
    Lx::edit(node, |lx| {
        let mut i = 0;
        while i < lx.children.len() {
            if lx.children[i].tag() != "format" {
                i += 1;
                continue;
            }
            let ftarget = lx.children[i].node().attr("target").map(str::to_owned);
            match &target {
                // A different target than the parent's: the format element stays
                Some(t) if ftarget.as_deref() != Some(t) => {
                    i += 1;
                    continue;
                }
                Some(_) => {}
                None => {
                    target = ftarget.clone();
                    new_target = ftarget;
                }
            }
            // v2v3's replace(e, None): the tail goes to the end of the parent's text
            let child = lx.children.remove(i);
            if let Some(tail) = child.tail.as_deref().filter(|t| !t.is_empty()) {
                push(&mut lx.text, tail);
            }
        }
    });
    if let Some(t) = new_target {
        node.set_attr("target", t);
    }
}

/// Move `title` attributes into `<name>` elements
fn titles(node: &mut dyn Node) {
    let Some(slot) = node.attr_slot("title") else {
        return;
    };
    let Some(title) = slot.take() else {
        return;
    };

    let title = title.trim().to_owned();
    if title.is_empty() {
        return;
    }

    Lx::edit(node, |lx| {
        lx.children.insert(
            0,
            Child::new(model::Name {
                content: vec![xml::Content::Text(title)],
                ..Default::default()
            }),
        );
    });
}

fn idref(slot: &mut Option<String>) {
    let Some(value) = slot else {
        return;
    };

    let mut id = String::new();
    for (i, c) in value.trim().chars().enumerate() {
        let ok = match i {
            0 => c.is_ascii_alphabetic() || c == '_',
            _ => c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'),
        };
        id.push(if ok { c } else { '_' });
    }

    if id != *value {
        *value = id;
    }
}

/// `<?rfc ...?>` processing instructions: move some settings to `<rfc>`, remove all
fn processing_instructions(rfc: &mut Rfc) {
    let mut settings = Vec::new();
    remove_rfc_pis(rfc, &mut settings);
    for (name, value) in settings {
        let value = match value.as_str() {
            "yes" => "true".to_owned(),
            "no" => "false".to_owned(),
            _ => value,
        };
        *(rfc as &mut dyn Node).attr_slot(name).unwrap() = Some(value);
    }
}

fn remove_rfc_pis(node: &mut dyn Node, settings: &mut Vec<(&'static str, String)>) {
    Lx::edit(node, |lx| {
        let mut i = 0;
        while i < lx.children.len() {
            let Some(pi) = lx.children[i].node().downcast_ref::<xml::mixed::Pi>() else {
                remove_rfc_pis(lx.children[i].node_mut(), settings);
                i += 1;
                continue;
            };
            if pi.target != "rfc" {
                i += 1;
                continue;
            }

            for (key, attr) in [
                ("sortrefs", "sortRefs"),
                ("symrefs", "symRefs"),
                ("tocdepth", "tocDepth"),
                ("toc", "tocInclude"),
            ] {
                if let Some(value) = pseudo_attr(&pi.data, key) {
                    settings.push((attr, value));
                    break;
                }
            }

            // PIs from before the root element aren't removed here (xml2rfc can't: they have
            // no parent); see remove_prolog_pis()
            if pi.prolog {
                i += 1;
                continue;
            }

            // v2v3's replace(e, None) moves the PI's tail to the start of the parent's text
            let child = lx.children.remove(i);
            if let Some(tail) = child.tail.filter(|t| !t.is_empty()) {
                push(&mut lx.text, &tail);
            }
        }
    });
}

fn pseudo_attr(data: &str, name: &str) -> Option<String> {
    let mut rest = data;
    while let Some(pos) = rest.find(name) {
        let boundary = pos == 0 || rest[..pos].ends_with(char::is_whitespace);
        let after = rest[pos + name.len()..].trim_start();
        if let (true, Some(value)) = (boundary, after.strip_prefix('=')) {
            let value = value.trim_start();
            let quote = value.chars().next()?;
            if quote == '"' || quote == '\'' {
                let end = value[1..].find(quote)?;
                return Some(value[1..1 + end].to_owned());
            }
        }
        rest = &rest[pos + name.len()..];
    }
    None
}

/// Make `<t>` hold only inline content
///
/// This wraps mixed content in `<t>`, and promotes block elements out of `<t>` (splitting it).
fn promote_blocks(node: &mut dyn Node) {
    let tag = node.tag().to_owned();
    Lx::edit(node, |lx| {
        if NIXMIX.contains(&tag.as_str())
            && has_text(lx)
            && lx.children.iter().any(|c| BLOCKISH.contains(&c.tag()))
        {
            // wrap_content(), and then promotion of the blocks out of the new <t>
            let inner = Lx {
                text: lx.text.take(),
                children: take(&mut lx.children),
            };
            lx.children = split(inner, None);
        }

        let mut i = 0;
        while i < lx.children.len() {
            if lx.children[i].tag() == "t" {
                let t_lx = Lx::take(lx.children[i].node_mut());
                if t_lx.children.iter().any(|c| BLOCKISH.contains(&c.tag())) {
                    let tail = lx.children.remove(i).tail;
                    for (k, child) in split(t_lx, tail).into_iter().enumerate() {
                        lx.children.insert(i + k, child);
                    }
                } else {
                    t_lx.put(lx.children[i].node_mut()).unwrap();
                }
            }
            promote_blocks(lx.children[i].node_mut());
            i += 1;
        }
    });
}

const NIXMIX: &[&str] = &["blockquote", "li", "dd", "td", "th"];

/// v2v3's `hastext()`: non-blank text, inline children, or non-blank tails
fn has_text(lx: &Lx) -> bool {
    !blank(&lx.text)
        || lx.children.iter().any(|c| {
            let block_or_comment = is(BLOCK_TAGS, c.tag()) || !c.node().is_element();
            !(block_or_comment || c.tag() == "t") || !blank(&c.tail)
        })
}

const BLOCKISH: &[&str] = &["artwork", "dl", "figure", "ol", "sourcecode", "t", "ul"];

/// Split the content of a `<t>` around its block children
///
/// This is what repeated calls of v2v3's `promote()` do.
fn split(mut t: Lx, mut tail: Option<String>) -> Vec<Child> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = t.children.iter().position(|c| BLOCKISH.contains(&c.tag())) else {
            out.push(Child {
                el: make_t(t).into(),
                tail,
            });
            return out;
        };

        let mut rest = t.children.split_off(pos);
        let mut block = rest.remove(0);
        let t2 = Lx {
            text: block.tail.take(),
            children: rest,
        };

        // An emptied <t> is removed, and lxml's remove() drops its tail
        if !(t.children.is_empty() && blank(&t.text) && blank(&tail)) {
            out.push(Child {
                el: make_t(t).into(),
                tail: tail.take(),
            });
        }
        out.push(block);

        if t2.children.is_empty() && blank(&t2.text) {
            return out;
        }
        t = t2;
        tail = None;
    }
}

fn make_t(lx: Lx) -> model::T {
    let mut t = model::T::default();
    lx.put(&mut t).unwrap();
    t
}

pub(crate) fn yes_no(node: &mut dyn Node) {
    for name in node.attr_names() {
        let slot = node.attr_slot(name).unwrap();
        match slot.as_deref() {
            Some("yes") => *slot = Some("true".to_owned()),
            Some("no") => *slot = Some("false".to_owned()),
            _ => {}
        }
    }
}

/// What the conversion does to the attributes of every element of a v3 document
///
/// Anchors and `<xref>` targets become valid XML IDs, and `yes`/`no` become `true`/`false`.
pub(crate) fn normalize_attributes(node: &mut dyn Node) {
    walk(node, &mut |node| {
        if let Some(slot) = node.attr_slot("anchor") {
            idref(slot);
        }
        if node.tag() == "xref"
            && let Some(slot) = node.attr_slot("target")
        {
            idref(slot);
        }
        yes_no(node);
    });
}
