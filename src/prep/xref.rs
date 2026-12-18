use std::collections::HashMap;

use super::{
    preptool::{Anc, walk_ctx},
    util::clean_text,
};
use crate::{
    names::Author,
    xml::{Node, tree::text},
};

/// Elements by `anchor`, `pn` and `slugifiedName`; the first in document order wins
#[derive(Default)]
pub(super) struct Targets {
    all: Vec<Target>,
    anchor: HashMap<String, usize>,
    pn: HashMap<String, usize>,
    slug: HashMap<String, usize>,
}

impl Targets {
    pub(super) fn build(root: &mut dyn Node) -> Self {
        let mut targets = Self::default();
        let mut anc = Vec::new();
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if anc.is_empty() || !node.is_element() {
                return;
            }
            let ids = [
                node.attr("anchor").map(str::to_owned),
                node.attr("pn").map(str::to_owned),
                node.attr("slugifiedName").map(str::to_owned),
            ];
            if ids.iter().all(Option::is_none) {
                return;
            }

            let target = Target::of(node, anc);
            let i = targets.all.len();
            targets.all.push(target);
            let maps = [&mut targets.anchor, &mut targets.pn, &mut targets.slug];
            for (id, map) in ids.into_iter().zip(maps) {
                if let Some(id) = id {
                    map.entry(id).or_insert(i);
                }
            }
        });
        targets
    }

    pub(super) fn find(&self, id: &str) -> Option<&Target> {
        let i = self
            .anchor
            .get(id)
            .or_else(|| self.pn.get(id))
            .or_else(|| self.slug.get(id))?;
        Some(&self.all[*i])
    }
}

/// What `build_derived_content()` needs to know about an `<xref>` target
#[derive(Clone, Debug, Default)]
pub(super) struct Target {
    pub(super) tag: String,
    pub(super) anchor: Option<String>,
    /// The element's own `pn`, or its nearest ancestor's
    pub(super) pn: Option<String>,
    pub(super) numbered: Option<String>,
    pub(super) name: Option<String>,
    /// For `<reference>`: the text of `./front/title`
    pub(super) title: Option<String>,
    pub(super) derived_counter: Option<String>,
    pub(super) parent_tag: String,
    pub(super) series: Vec<(String, String)>,
    pub(super) target: Option<String>,
    pub(super) author_name: Option<String>,
}

impl Target {
    fn of(node: &dyn Node, anc: &[Anc]) -> Self {
        let pn = node
            .attr("pn")
            .map(str::to_owned)
            .or_else(|| anc.iter().rev().find_map(|a| a.pn.clone()));
        let name = match node.tag() {
            "name" => Some(node),
            _ => node.find("name"),
        };
        let mut series = Vec::new();
        node.walk(&mut |c| {
            if c.tag() == "seriesInfo" {
                let attr = |n| c.attr(n).unwrap_or_default().to_owned();
                series.push((attr("name"), attr("value")));
            }
        });
        let title = match node.tag() {
            "reference" => node
                .find("front")
                .and_then(|f| f.find("title"))
                .map(|t| clean_text(&text(t).unwrap_or_default())),
            _ => None,
        };
        let author_name = match node.tag() {
            "author" | "contact" => Some(Author::new(node).full_name_expansion()),
            _ => None,
        };

        Self {
            tag: node.tag().to_owned(),
            anchor: node.attr("anchor").map(str::to_owned),
            pn,
            numbered: node.attr("numbered").map(str::to_owned),
            name: name.map(|n| clean_text(&n.itertext().concat())),
            title,
            derived_counter: node.attr("derivedCounter").map(str::to_owned),
            parent_tag: anc.last().map(|a| a.tag.clone()).unwrap_or_default(),
            series,
            target: node.attr("target").map(str::to_owned),
            author_name,
        }
    }
}

/// `BaseV3Writer.level_of_section_num()`
pub(crate) fn level_of_section_num(num: &str) -> usize {
    num.trim_end_matches('.').split('.').count()
}

/// The parts of a `pn` attribute, such as `section-appendix.a.1-2`
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Pn {
    /// The element type
    pub(crate) kind: String,
    /// The section number
    pub(crate) num: String,
    /// The paragraph number
    pub(crate) para: Option<String>,
}

impl Pn {
    /// `BaseV3Writer.split_pn()`
    pub(crate) fn split(pn: &str) -> Self {
        let mut parts = pn.splitn(3, '-');
        let kind = parts.next().unwrap_or_default().to_owned();
        let mut num = parts.next().unwrap_or_default().to_owned();
        let para = parts.next().map(str::to_owned);
        if let Some((first, rest)) = num.split_once('.')
            && matches!(first, "appendix" | "boilerplate" | "note" | "toc")
        {
            num = rest.to_owned();
        }
        Self { kind, num, para }
    }
}

/// `BaseV3Writer.is_appendix()`
pub(crate) fn is_appendix(pn: &str) -> bool {
    let Some(rest) = pn.strip_prefix("section-") else {
        return false;
    };
    let mut chars = rest.chars();
    matches!((chars.next(), chars.next()), (Some('a'..='z'), Some('.')))
        || rest.starts_with("appendix.")
}

/// `urllib.parse.urljoin()`, for the cases the preptool and HTML writer need
pub(super) fn urljoin(base: &str, url: &str) -> String {
    if url.is_empty() {
        return base.to_owned();
    }
    if url.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && !scheme.contains('/')
    }) {
        return url.to_owned();
    }
    let (scheme, rest) = base.split_once("://").unwrap_or(("", base));
    let (netloc, path_etc) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let path_end = path_etc.find(['?', '#']).unwrap_or(path_etc.len());
    let path = &path_etc[..path_end];
    let prefix = match scheme.is_empty() {
        true => netloc.to_owned(),
        false => format!("{scheme}://{netloc}"),
    };
    if let Some(fragment) = url.strip_prefix('#') {
        let query_end = path_etc.find('#').unwrap_or(path_etc.len());
        return format!("{prefix}{}#{fragment}", &path_etc[..query_end]);
    }
    if url.starts_with('?') {
        return format!("{prefix}{path}{url}");
    }
    if let Some(rest) = url.strip_prefix("//") {
        return format!("{scheme}://{rest}");
    }
    let joined = match url.starts_with('/') {
        true => url.to_owned(),
        false => match path.rfind('/') {
            Some(i) => format!("{}{url}", &path[..=i]),
            None => format!("/{url}"),
        },
    };
    // remove_dot_segments
    let (joined, tail) = match joined.find(['?', '#']) {
        Some(i) => (&joined[..i], &joined[i..]),
        None => (joined.as_str(), ""),
    };
    let mut segments = Vec::new();
    let parts = joined.split('/').collect::<Vec<_>>();
    for (i, seg) in parts.iter().enumerate() {
        let last = i == parts.len() - 1;
        match *seg {
            "." => {
                if last {
                    segments.push("");
                }
            }
            ".." => {
                if segments.len() > 1 {
                    segments.pop();
                }
                if last {
                    segments.push("");
                }
            }
            s => segments.push(s),
        }
    }
    format!("{prefix}{}{tail}", segments.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins() {
        assert_eq!(
            urljoin("https://rfc-editor.org/rfc/", "rfc2119"),
            "https://rfc-editor.org/rfc/rfc2119"
        );
        assert_eq!(
            urljoin("https://rfc-editor.org/rfc/rfc2119", "#section-3"),
            "https://rfc-editor.org/rfc/rfc2119#section-3"
        );
        assert_eq!(urljoin("https://a.b/c/d", "../e"), "https://a.b/e");
        assert_eq!(urljoin("https://a.b/c/d", "https://x.y/"), "https://x.y/");
    }

    #[test]
    fn pns() {
        assert_eq!(
            Pn::split("section-appendix.a.1-2"),
            Pn {
                kind: "section".into(),
                num: "a.1".into(),
                para: Some("2".into())
            }
        );
        assert!(is_appendix("section-appendix.b"));
        assert!(is_appendix("section-a.1"));
        assert!(!is_appendix("section-1.2"));
    }
}
