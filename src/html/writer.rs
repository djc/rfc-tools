use std::{fmt::Write, mem::take};

use unicode_names2::name;

use super::{
    HtmlOptions,
    postal::Address,
    tree::{H, Kid, Tree, id_for_pn, push},
    xtree::{X, XTree},
};
use crate::{
    names::Author,
    prep::{
        util::{
            self, Date, PartialDate, capitalize, clean_text, expand_tabs, is_digits, is_latin,
            py_strip, title,
        },
        xref::{Pn, is_appendix, level_of_section_num},
    },
    xml::{
        Content,
        svg::{SVG_NS, Svg, XLINK_NS},
    },
};

/// Port of xml2rfc's v3 HTML writer (`writers/html.py`)
///
/// It renders a prepped document into an HTML [`Tree`].
pub(crate) struct Writer<'a, 'o> {
    pub(crate) t: Tree,
    pub(crate) x: XTree<'a>,
    opts: &'o HtmlOptions,
    today: Date,
    part: String,
    /// Whether the document is an RFC (`options.rfc`)
    rfc: bool,
    refnames: std::collections::HashMap<String, String>,
    xref_targets: std::collections::HashSet<String>,
}

impl<'a, 'o> Writer<'a, 'o> {
    pub(crate) fn new(x: XTree<'a>, opts: &'o HtmlOptions, today: Date) -> Self {
        let root = x.root();
        let rfc = x.get(root, "number").is_some_and(|n| !n.is_empty());

        // get_refname_mapping()
        let symrefs = x.get(root, "symRefs").unwrap_or("true") == "true";
        let mut refnames = std::collections::HashMap::new();
        let mut i = 0;
        let mut xref_targets = std::collections::HashSet::new();
        for r in x.descendants(root, "references") {
            for c in x.children(r) {
                if matches!(x.tag(c), "reference" | "referencegroup") {
                    i += 1;
                    let anchor = x.get(c, "anchor").unwrap_or_default().to_owned();
                    let name = match symrefs {
                        true => anchor.clone(),
                        false => i.to_string(),
                    };
                    refnames.insert(anchor, name);
                }
            }
        }
        for d in x.descendants(root, "displayreference") {
            let target = x.get(d, "target").unwrap_or_default().to_owned();
            refnames.insert(target, x.get(d, "to").unwrap_or_default().to_owned());
        }
        for xr in x.descendants(root, "xref") {
            if let Some(target) = x.get(xr, "target") {
                xref_targets.insert(target.to_owned());
            }
        }

        Self {
            t: Tree::new(),
            x,
            opts,
            today,
            part: String::new(),
            rfc,
            refnames,
            xref_targets,
        }
    }

    /// `post_process()`: sort classes and turn U+2028 into `<br>`
    pub(crate) fn post_process(&mut self, root: H) {
        for h in self.t.iter(root) {
            if self.t.is_comment(h) {
                continue;
            }
            if let Some(classes) = self.t.get(h, "class").map(str::to_owned)
                && !classes.is_empty()
            {
                let mut parts = classes.split(' ').collect::<Vec<_>>();
                if parts.len() > 1 {
                    parts.sort();
                }
                let joined = parts.join(" ");
                self.t.set(h, "class", joined);
            }
            if let Some(text) = self
                .t
                .text(h)
                .filter(|t| !t.trim().is_empty() && t.contains('\u{2028}'))
            {
                let parts = text
                    .split('\u{2028}')
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                self.t.set_text(h, Some(parts[0].clone()));
                for (i, part) in parts[1..].iter().enumerate() {
                    let br = self.build("br", vec![], &[], None);
                    self.t.set_tail(br, Some(part.clone()));
                    self.t.insert(h, i, br);
                }
            }
            if let Some(tail) = self
                .t
                .tail(h)
                .filter(|t| !t.trim().is_empty() && t.contains('\u{2028}'))
            {
                let Some(p) = self.t.parent(h) else {
                    continue;
                };
                let parts = tail
                    .split('\u{2028}')
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let start = self.t.index(p, h).unwrap() + 1;
                self.t.set_tail(h, Some(parts[0].clone()));
                for (i, part) in (start..).zip(&parts[1..]) {
                    let br = self.build("br", vec![], &[], None);
                    self.t.set_tail(br, Some(part.clone()));
                    self.t.insert(p, i, br);
                }
            }
        }
    }

    fn build(
        &mut self,
        tag: &str,
        kids: Vec<Kid>,
        attrs: super::tree::Attrs<'_>,
        classes: Option<&str>,
    ) -> H {
        self.t.build(tag, kids, attrs, classes)
    }

    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        tag: &str,
        parent: Option<H>,
        precursor: Option<X>,
        kids: Vec<Kid>,
        attrs: super::tree::Attrs<'_>,
        classes: Option<&str>,
    ) -> H {
        self.t
            .add(&self.x, tag, parent, precursor, kids, attrs, classes)
    }

    fn rget(&self, name: &str) -> Option<&'a str> {
        self.x.get(self.root(), name)
    }

    fn author(&self, a: X) -> Author<'a> {
        let mut author = Author::new(self.x.node(a).unwrap());
        // get_initials(): one initial for authors of RFC 1272 and earlier
        if let Some(reference) = self.x.parent(a).and_then(|p| self.x.parent(p))
            && self.x.tag(reference) == "reference"
        {
            let rfc = self
                .x
                .findall(reference, "seriesInfo")
                .into_iter()
                .find(|s| self.x.get(*s, "name") == Some("RFC"));
            author.old_rfc = rfc
                .and_then(|s| self.x.get(s, "value"))
                .is_some_and(|v| is_digits(v) && v.parse::<u64>().is_ok_and(|n| n <= 1272));
        }
        author
    }

    fn default_renderer(&mut self, h: H, x: X) -> H {
        let tag = self.x.tag(x).to_owned();
        let hh = self.add(&tag, Some(h), Some(x), vec![], &[], None);
        for c in self.x.children(x) {
            self.render(Some(hh), c);
        }
        hh
    }

    /// `render()`
    pub(crate) fn render(&mut self, h: Option<H>, x: X) -> Option<H> {
        if self.x.is_comment_or_pi(x) {
            let tail = self
                .x
                .tail(x)
                .filter(|t| !t.trim().is_empty())
                .unwrap_or("")
                .to_owned();
            let h = h?;
            match self.t.last(h) {
                Some(last) => {
                    let mut new = self.t.tail(last).unwrap_or_default().to_owned();
                    new.push_str(&tail);
                    self.t.set_tail(last, Some(new));
                }
                None => {
                    let mut new = self.t.text(h).unwrap_or_default().to_owned();
                    new.push_str(&tail);
                    self.t.set_text(h, Some(new));
                }
            }
            return None;
        }

        let tag = self.x.tag(x).to_lowercase();
        match tag.as_str() {
            "rfc" => Some(self.render_rfc(x)),
            "abstract" => self.render_abstract(h?, x),
            "address" | "back" | "boilerplate" | "middle" | "toc" => {
                self.skip_renderer(h?, x);
                None
            }
            "annotation" => Some(self.render_container(h?, x, "span", Some("annotation"))),
            "refcontent" => Some(self.render_container(h?, x, "span", Some("refContent"))),
            "artset" => self.render_artset(h?, x),
            "artwork" => self.render_artwork(h?, x),
            "author" | "contact" => self.render_author(h?, x),
            "bcp14" => Some(self.add("span", h, Some(x), vec![], &[], Some("bcp14"))),
            "blockquote" => Some(self.render_blockquote(h?, x)),
            "br" => Some(self.add("br", h, Some(x), vec![], &[], None)),
            "city" | "cityarea" => self.address_line(h?, x, "locality"),
            "code" | "sortingcode" => self.address_line(h?, x, "postal-code"),
            "country" => self.address_line(h?, x, "country-name"),
            "region" => self.address_line(h?, x, "region"),
            "postalline" | "extaddr" => self.address_line(h?, x, "extended-address"),
            "street" => self.address_line(h?, x, "street-address"),
            "pobox" => self.address_line(h?, x, "post-office-box"),
            "cref" => self.render_cref(h?, x),
            "date" => {
                let src = self.date_src(x);
                self.render_date(h, src)
            }
            "dd" => Some(self.render_dd(h?, x)),
            "displayreference" | "organization" | "workgroup" => None,
            "dl" => Some(self.render_dl(h?, x)),
            "email" => self.render_email(h?, x),
            "eref" => Some(self.render_eref(h?, x)),
            "figure" => Some(self.render_figure(h?, x)),
            "front" => {
                self.render_front(h?, x);
                None
            }
            "iref" => Some(self.render_iref(h?, x)),
            "li" => self.render_li(h?, x),
            "link" => Some(self.render_link(h?, x)),
            "name" => self.render_name(h?, x),
            "note" => Some(self.render_note(h?, x)),
            "ol" => Some(self.render_ol(h?, x)),
            "phone" => self.render_phone(h?, x),
            "postal" => {
                self.render_postal(h?, x);
                None
            }
            "reference" => Some(self.render_reference(h?, x)),
            "referencegroup" => Some(self.render_referencegroup(h?, x)),
            "references" => Some(self.render_references(h?, x)),
            "section" => Some(self.render_section(h?, x)),
            "seriesinfo" => self.render_seriesinfo(h?, x),
            "sourcecode" => Some(self.render_sourcecode(h?, x)),
            "stream" => Some(self.add("span", h, Some(x), vec![], &[], Some("stream"))),
            "t" => Some(self.render_t(h?, x)),
            "table" => Some(self.render_table(h?, x)),
            "td" | "th" => {
                self.render_cell(h?, x);
                None
            }
            "title" => self.render_title(h?, x),
            "tt" => {
                let hh = self.add("code", h, Some(x), vec![], &[], None);
                for c in self.x.children(x) {
                    self.render(Some(hh), c);
                }
                None
            }
            "ul" => Some(self.render_ul(h?, x)),
            "u" => Some(self.render_u(h?, x)),
            "uri" => self.render_uri(h?, x),
            "xref" => self.render_xref(h?, x),
            _ => Some(self.default_renderer(h?, x)),
        }
    }

    fn skip_renderer(&mut self, h: H, x: X) {
        let part = self.part.clone();
        for c in self.x.children(x) {
            self.part = part.clone();
            self.render(Some(h), c);
        }
    }

    fn render_container(&mut self, h: H, x: X, tag: &str, classes: Option<&str>) -> H {
        let hh = self.add(tag, Some(h), Some(x), vec![], &[], classes);
        for c in self.x.children(x) {
            self.render(Some(hh), c);
        }
        hh
    }

    fn address_line(&mut self, h: H, x: X, classes: &str) -> Option<H> {
        let text = self.x.text(x).filter(|t| !t.is_empty())?.to_owned();
        let span = self.build("span", vec![py_strip(&text).into()], &[], Some(classes));
        let div = self.build("div", vec![Kid::E(span)], &[], None);
        self.t.append(h, div);
        Some(div)
    }

    /// `inline_text_renderer()`
    fn inline_text_renderer(&mut self, h: H, x: X) {
        let text = self
            .x
            .text(x)
            .map(|t| t.trim_start().to_owned())
            .unwrap_or_default();
        self.t.set_text(h, Some(text));
        let children = self.x.children(x);
        if !children.is_empty() {
            for c in children {
                self.render(Some(h), c);
            }
            if let Some(last) = self.t.last(h) {
                let tail = self
                    .t
                    .tail(last)
                    .map(|t| t.trim_end().to_owned())
                    .unwrap_or_default();
                self.t.set_tail(last, Some(tail));
            }
        } else {
            let text = self.t.text(h).unwrap_or_default().trim_end().to_owned();
            self.t.set_text(h, Some(text));
        }
        self.t.set_tail(h, self.x.tail(x).map(str::to_owned));
    }

    fn maybe_add_pilcrow(&mut self, e: H, first: bool) {
        let has_pilcrow = self
            .t
            .descendants(e)
            .iter()
            .any(|d| self.t.get(*d, "class") == Some("pilcrow"));
        let in_toc = self
            .t
            .ancestors(e)
            .iter()
            .any(|a| self.t.get(*a, "class").is_some_and(|c| c.contains("toc")));
        if has_pilcrow || in_toc {
            return;
        }
        let Some(id) = self.t.get(e, "id").map(str::to_owned) else {
            return;
        };
        match self.t.last(e) {
            Some(last) => {
                if let Some(tail) = self.t.tail(last).filter(|t| !t.is_empty()) {
                    let tail = tail.trim_end().to_owned();
                    self.t.set_tail(last, Some(tail));
                }
            }
            None => {
                if let Some(text) = self.t.text(e).filter(|t| !t.is_empty()) {
                    let text = text.trim_end().to_owned();
                    self.t.set_text(e, Some(text));
                }
            }
        }
        if !self.t.itertext(e).concat().is_empty() {
            let href = format!("#{id}");
            let p = self.build(
                "a",
                vec![PILCROW.into()],
                &[("href", Some(&href))],
                Some("pilcrow"),
            );
            match first {
                true => self.t.insert(e, 0, p),
                false => self.t.append(e, p),
            }
        }
    }

    fn render_rfc(&mut self, x: X) -> H {
        self.part = "rfc".to_owned();
        let front = self.front();
        let classes = front
            .map(|f| {
                self.x
                    .findall(f, "seriesInfo")
                    .iter()
                    .map(|s| self.x.get(*s, "name").unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        let html = self.build("html", vec![], &[("lang", Some("en"))], Some(&classes));
        let head = self.add("head", Some(html), None, vec![], &[], None);
        self.add(
            "meta",
            Some(head),
            None,
            vec![],
            &[("charset", Some("utf-8"))],
            None,
        );
        let scripts = self.x.get(x, "scripts");
        self.add(
            "meta",
            Some(head),
            None,
            vec![],
            &[("name", Some("scripts")), ("content", scripts)],
            None,
        );
        self.add(
            "meta",
            Some(head),
            None,
            vec![],
            &[
                ("name", Some("viewport")),
                ("content", Some("initial-scale=1.0")),
            ],
            None,
        );

        let title = front.and_then(|f| self.x.find(f, "title"));
        let mut text = title
            .map(|t| clean_text(&self.x.itertext(t).join(" ")))
            .unwrap_or_default();
        if self.rfc {
            text = format!("RFC {}: {text}", self.rget("number").unwrap_or_default());
        }
        self.add("title", Some(head), None, vec![text.into()], &[], None);

        for a in front
            .map(|f| self.x.findall(f, "author"))
            .unwrap_or_default()
        {
            let author = self.author(a);
            let mut name = author.full_name_expansion();
            if name.is_empty() {
                name = author.full_org_name();
            }
            self.add(
                "meta",
                Some(head),
                None,
                vec![],
                &[("name", Some("author")), ("content", Some(&name))],
                None,
            );
        }
        if let Some(abstract_) = front.and_then(|f| self.x.find(f, "abstract")) {
            let text = self.x.itertext(abstract_).join(" ");
            self.add(
                "meta",
                Some(head),
                None,
                vec![],
                &[("name", Some("description")), ("content", Some(&text))],
                None,
            );
        }
        let generator = format!("rfc-tools {}", env!("CARGO_PKG_VERSION"));
        self.add(
            "meta",
            Some(head),
            None,
            vec![],
            &[("name", Some("generator")), ("content", Some(&generator))],
            None,
        );
        for k in front
            .map(|f| self.x.findall(f, "keyword"))
            .unwrap_or_default()
        {
            let text = self.x.text(k).map(str::to_owned);
            self.add(
                "meta",
                Some(head),
                None,
                vec![],
                &[("name", Some("keyword")), ("content", text.as_deref())],
                None,
            );
        }
        if self.rfc {
            let number = self.rget("number");
            self.add(
                "meta",
                Some(head),
                None,
                vec![],
                &[("name", Some("rfc.number")), ("content", number)],
                None,
            );
        } else {
            let name = self.rget("docName");
            self.add(
                "meta",
                Some(head),
                None,
                vec![],
                &[("name", Some("ietf.draft")), ("content", name)],
                None,
            );
        }
        if self.opts.inline_version {
            let c = self.t.comment(&format!(
                " Generator version information:\n  rfc-tools {}\n",
                env!("CARGO_PKG_VERSION")
            ));
            self.t.set_tail(c, Some("\n".to_owned()));
            self.t.append(head, c);
        }

        let source = self.opts.source_name.clone().unwrap_or_default();
        self.add(
            "link",
            Some(head),
            None,
            vec![],
            &[
                ("href", Some(&source)),
                ("rel", Some("alternate")),
                ("type", Some("application/rfc+xml")),
            ],
            None,
        );
        self.add(
            "link",
            Some(head),
            None,
            vec![],
            &[("href", Some("#copyright")), ("rel", Some("license"))],
            None,
        );
        if self.opts.external_css {
            self.add(
                "link",
                Some(head),
                None,
                vec![],
                &[("href", Some("xml2rfc.css")), ("rel", Some("stylesheet"))],
                None,
            );
        } else {
            let css = include_str!("../../data/xml2rfc.css");
            self.add(
                "style",
                Some(head),
                None,
                vec![css.into()],
                &[("type", Some("text/css"))],
                None,
            );
        }
        self.add(
            "link",
            Some(head),
            None,
            vec![],
            &[
                ("href", Some("rfc-local.css")),
                ("rel", Some("stylesheet")),
                ("type", Some("text/css")),
            ],
            None,
        );
        // The document's <link> elements move into the head
        for link in self.x.findall(x, "link") {
            let h = self.t.element("link");
            let node = self.x.node(link).unwrap();
            for name in node.attr_names() {
                if let Some(v) = node.attr(name) {
                    self.t.set(h, name, v);
                }
            }
            self.t.set_tail(h, self.x.tail(link).map(str::to_owned));
            self.t.append(head, h);
        }

        let body = self.add("body", Some(html), None, vec![], &[], Some("xml2rfc"));
        let js = include_str!("../../data/metadata.min.js");
        if !self.opts.external_js {
            self.add(
                "script",
                Some(head),
                None,
                vec![js.into()],
                &[("type", Some("application/javascript"))],
                None,
            );
        } else {
            let s = self.add(
                "script",
                Some(body),
                None,
                vec![],
                &[("src", Some("metadata.min.js"))],
                None,
            );
            self.t.set_tail(s, Some("\n".to_owned()));
        }

        let top = [
            (self.page_top_left(), "left"),
            (self.page_top_center(), "center"),
            (self.page_top_right(), "right"),
        ];
        let bottom = [
            (self.page_bottom_left(), "left"),
            (self.page_bottom_center(), "center"),
            ("[Page]".to_owned(), "right"),
        ];
        let mut rows = Vec::new();
        for cells in [top, bottom] {
            let tds = cells
                .into_iter()
                .map(|(text, class)| Kid::E(self.build("td", vec![text.into()], &[], Some(class))))
                .collect();
            rows.push(self.build("tr", tds, &[], None));
        }
        let thead = self.build("thead", vec![Kid::E(rows[0])], &[], None);
        let tfoot = self.build("tfoot", vec![Kid::E(rows[1])], &[], None);
        let table = self.build(
            "table",
            vec![Kid::E(thead), Kid::E(tfoot)],
            &[],
            Some("ears"),
        );
        self.t.append(body, table);

        for tag in ["front", "middle", "back"] {
            if let Some(c) = self.x.find(x, tag) {
                self.part = tag.to_owned();
                self.render(Some(body), c);
            }
        }

        let js = include_str!("../../data/xml2rfc.js");
        self.add("script", Some(body), None, vec![js.into()], &[], None);
        html
    }

    fn page_top_left(&self) -> String {
        if self.rget("ipr") == Some("none") {
            return String::new();
        }
        if let Some(number) = self.rget("number") {
            return format!("RFC {number}");
        }
        let info = self.front().and_then(|f| {
            self.x
                .findall(f, "seriesInfo")
                .into_iter()
                .find(|s| self.x.get(*s, "name") == Some("RFC"))
        });
        match info {
            Some(info) => format!("RFC {}", self.x.get(info, "value").unwrap_or_default()),
            None => "Internet-Draft".to_owned(),
        }
    }

    fn page_top_center(&self) -> String {
        let Some(title) = self.front().and_then(|f| self.x.find(f, "title")) else {
            return String::new();
        };
        let text = match self.x.get(title, "abbrev").filter(|a| !a.is_empty()) {
            Some(abbrev) => abbrev.to_owned(),
            None => self.x.itertext(title).join(" "),
        };
        text.chars().take(40).collect()
    }

    /// The `<date>` of the front matter, extracted
    fn front_date(&self) -> PartialDate {
        let date = self.front().and_then(|f| self.x.find(f, "date"));
        self.extract_date(date)
    }

    fn extract_date(&self, date: Option<X>) -> PartialDate {
        let get = |n| date.and_then(|d| self.x.get(d, n));
        PartialDate::extract(get("year"), get("month"), get("day"), self.today)
    }

    fn page_top_right(&self) -> String {
        let date = PartialDate {
            day: None,
            ..self.front_date()
        };
        date.format(true)
    }

    fn page_bottom_left(&self) -> String {
        let authors = self
            .front()
            .map(|f| self.x.findall(f, "author"))
            .unwrap_or_default()
            .into_iter()
            .filter(|a| self.x.get(*a, "role") != Some("contributor"))
            .collect::<Vec<_>>();
        let surnames = authors
            .iter()
            .filter_map(|a| self.author(*a).short_ascii_name_parts().1)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        match surnames.len() {
            0 => String::new(),
            1 => surnames[0].clone(),
            2 => format!("{} & {}", surnames[0], surnames[1]),
            _ => format!("{}, et al.", surnames[0]),
        }
    }

    fn page_bottom_center(&self) -> String {
        if self.rfc || self.rget("ipr") == Some("none") {
            return category_name(self.rget("category").unwrap_or_default()).to_owned();
        }
        match self.front_date().expiry(self.today) {
            Some(exp) => format!(
                "Expires {}",
                PartialDate::from(exp).format(self.opts.legacy_date_format)
            ),
            None => String::new(),
        }
    }

    fn render_abstract(&mut self, h: H, x: X) -> Option<H> {
        if self.part != "front" {
            return None;
        }
        let section = self.add("section", Some(h), Some(x), vec![], &[], None);
        let a = self.build(
            "a",
            vec!["Abstract".into()],
            &[("href", Some("#abstract"))],
            Some("selfRef"),
        );
        let h2 = self.build("h2", vec![Kid::E(a)], &[("id", Some("abstract"))], None);
        self.t.append(section, h2);
        for c in self.x.children(x) {
            self.render(Some(section), c);
        }
        Some(section)
    }

    fn render_front(&mut self, h: H, x: X) {
        if self.part == "references" {
            self.default_renderer(h, x);
            return;
        }
        if self.part != "front" {
            return;
        }

        let external = self.build(
            "div",
            vec![],
            &[("id", Some("external-metadata"))],
            Some("document-information"),
        );
        self.t.append(h, external);
        let dl = self.build("dl", vec![], &[("id", Some("identifiers"))], None);
        let internal = self.build(
            "div",
            vec![Kid::E(dl)],
            &[("id", Some("internal-metadata"))],
            Some("document-information"),
        );
        self.t.append(h, internal);

        let ipr = self.rget("ipr").unwrap_or_default();
        let date = self.x.find(x, "date");
        if ipr.is_empty() || ipr == "none" {
            for wg in self.x.findall(x, "workgroup") {
                if let Some(text) = self.x.text(wg).map(str::trim).filter(|t| !t.is_empty()) {
                    let text = text.to_owned();
                    self.entry(dl, "Workgroup", vec![text.into()]);
                }
            }
            let published = self.published(date);
            self.entry(dl, "Published", published);
        } else if self.rfc {
            let stream = self.rget("submissionType").unwrap_or_default();
            self.entry(dl, "Stream", vec![stream_name(stream).into()]);
            for series in self.x.findall(x, "seriesInfo") {
                self.render_seriesinfo(dl, series);
            }
            for section in ["obsoletes", "updates"] {
                let items = self.rget(section).unwrap_or_default();
                if items.is_empty() {
                    continue;
                }
                let mut alist = Vec::new();
                for num in items.split(',').filter(|n| !n.is_empty()) {
                    let num = num.trim();
                    if let Some(last) = alist.last() {
                        self.t.set_tail(*last, Some(", ".to_owned()));
                    }
                    let href = join_url(&self.opts.rfc_base_url, &format!("rfc{num}"));
                    let a = self.build(
                        "a",
                        vec![num.into()],
                        &[("href", Some(&href))],
                        Some("eref"),
                    );
                    self.t.set_tail(a, Some(" ".to_owned()));
                    alist.push(a);
                }
                let title = title(section);
                self.entry(dl, &title, alist.into_iter().map(Kid::E).collect());
            }
            let category = self.rget("category").unwrap_or_default();
            if !category.is_empty() {
                self.entry(dl, "Category", vec![category_name(category).into()]);
            }
            let published = self.published(date);
            self.entry(dl, "Published", published);
            self.entry(dl, "ISSN", vec!["2070-1721".into()]);
        } else {
            let mut found = false;
            for wg in self.x.findall(x, "workgroup") {
                if let Some(text) = self.x.text(wg).map(str::trim).filter(|t| !t.is_empty()) {
                    let text = text.to_owned();
                    self.entry(dl, "Workgroup", vec![text.into()]);
                    found = true;
                }
            }
            if !found {
                self.entry(dl, "Workgroup", vec!["Network Working Group".into()]);
            }
            for series in self.x.findall(x, "seriesInfo") {
                let name = self.x.get(series, "name").unwrap_or_default().to_owned();
                let value = self.x.get(series, "value").unwrap_or_default().to_owned();
                self.entry(dl, &name, vec![value.into()]);
            }
            for section in ["obsoletes", "updates"] {
                let items = self.rget(section).unwrap_or_default();
                if items.is_empty() {
                    continue;
                }
                let mut alist = Vec::new();
                for num in items.split(',').filter(|n| !n.is_empty()) {
                    let num = num.trim();
                    if let Some(last) = alist.last() {
                        self.t.set_tail(*last, Some(", ".to_owned()));
                    }
                    let href = join_url(&self.opts.rfc_base_url, &format!("rfc{num}"));
                    let a = self.build(
                        "a",
                        vec![num.into()],
                        &[("href", Some(&href))],
                        Some("eref"),
                    );
                    alist.push(a);
                }
                let last = alist.last().copied();
                let title = title(section);
                self.entry(dl, &title, alist.into_iter().map(Kid::E).collect());
                if let Some(last) = last {
                    self.t.set_tail(last, Some(" (if approved)".to_owned()));
                }
            }
            let published = self.published(date);
            self.entry(dl, "Published", published);
            let category = self.rget("category").unwrap_or_default();
            if !category.is_empty() {
                self.entry(dl, "Intended Status", vec![category_name(category).into()]);
            }
            if ipr != "none"
                && let Some(exp) = self.extract_date(date).expiry(self.today)
            {
                let src = DateSrc {
                    x: None,
                    year: Some(exp.year.to_string()),
                    month: Some(exp.month.to_string()),
                    day: Some(exp.day.to_string()),
                };
                let kid = match self.render_date(None, src) {
                    Some(h) => vec![Kid::E(h)],
                    None => vec!["".into()],
                };
                self.entry(dl, "Expires", kid);
            }
        }

        let authors = self.x.findall(x, "author");
        let label = if authors.len() > 1 {
            "Authors:"
        } else {
            "Author:"
        };
        let dt = self.build("dt", vec![label.into()], &[], Some("label-authors"));
        self.t.append(dl, dt);
        let dd = self.add("dd", Some(dl), None, vec![], &[], Some("authors"));
        for a in authors {
            self.render(Some(dd), a);
        }

        for c in self.x.children(x) {
            if matches!(
                self.x.tag(c),
                "title" | "abstract" | "note" | "boilerplate" | "toc"
            ) {
                self.render(Some(h), c);
            }
        }
    }

    fn published(&mut self, date: Option<X>) -> Vec<Kid> {
        let src = match date {
            Some(d) => self.date_src(d),
            None => DateSrc {
                x: None,
                year: None,
                month: None,
                day: None,
            },
        };
        match self.render_date(None, src) {
            Some(h) => vec![Kid::E(h)],
            None => vec!["".into()],
        }
    }

    /// render_front()'s `entry()`
    fn entry(&mut self, dl: H, name: &str, values: Vec<Kid>) {
        let cls = slugify(name);
        let label = format!("{name}:");
        let class = format!("label-{cls}");
        let dt = self.build("dt", vec![label.into()], &[], Some(&class));
        self.t.append(dl, dt);
        let dd = self.build("dd", values, &[], Some(&cls));
        self.t.append(dl, dd);
    }

    fn date_src(&self, x: X) -> DateSrc {
        let get = |n| self.x.get(x, n).map(str::to_owned);
        DateSrc {
            x: Some(x),
            year: get("year"),
            month: get("month"),
            day: get("day"),
        }
    }

    /// `render_date()`; `None` where xml2rfc returns ''
    fn render_date(&mut self, h: Option<H>, d: DateSrc) -> Option<H> {
        let nonempty = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.is_empty());
        let have_date = nonempty(&d.day) || nonempty(&d.month) || nonempty(&d.year);
        let mut date = PartialDate::extract_only(
            d.year.as_deref(),
            d.month.as_deref(),
            d.day.as_deref(),
            self.today,
        );
        let in_reference = d.x.is_some_and(|x| {
            self.x
                .parent(x)
                .and_then(|p| self.x.parent(p))
                .is_some_and(|gp| self.x.tag(gp) == "reference")
        });
        if !in_reference {
            date = date.augment(self.today);
        }
        let mut text = date.format(self.opts.legacy_date_format);
        let datetime = match have_date {
            true => date.format_iso(),
            false => None,
        };
        let xtext =
            d.x.and_then(|x| self.x.text(x))
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
        if let Some(xt) = &xtext {
            text = match have_date {
                true => format!("{xt} ({text})"),
                false => xt.clone(),
            };
        }
        if let Some(datetime) = datetime {
            let time = self.add(
                "time",
                h,
                d.x,
                vec![text.into()],
                &[("datetime", Some(&datetime))],
                None,
            );
            if let Some(x) = d.x {
                if self.x.parent(x) == self.front() {
                    self.t.set(time, "class", "published");
                } else if self.x.has_ancestor(x, "reference") {
                    self.t.set(time, "class", "refDate");
                }
            }
            Some(time)
        } else if !text.is_empty() {
            Some(self.add("span", h, d.x, vec![text.into()], &[], None))
        } else {
            None
        }
    }

    fn render_title(&mut self, h: H, x: X) -> Option<H> {
        let pp = self.x.parent(x).and_then(|p| self.x.parent(p));
        let quote = pp.is_some_and(|pp| self.x.get(pp, "quoteTitle") == Some("true"));
        let mut title = self.x.itertext(x).join("\u{2028}");
        if quote {
            title = format!("\"{title}\"");
        }
        let mut ascii = self
            .x
            .get(x, "ascii")
            .filter(|a| !a.is_empty())
            .map(str::to_owned);
        if let Some(a) = &mut ascii
            && !is_latin(&title)
            && quote
        {
            *a = format!("\"{a}\"");
        }
        if self.part == "references" {
            if title.is_empty() {
                return None;
            }
            let span = self.wrap_ascii(
                "span",
                &clean_text(&title),
                ascii.as_deref(),
                None,
                Some("refTitle"),
            );
            self.t.append(h, span);
            Some(span)
        } else {
            if self.rfc {
                let number = format!("RFC {}", self.rget("number").unwrap_or_default());
                let h1 = self.build("h1", vec![number.into()], &[("id", Some("rfcnum"))], None);
                self.t.append(h, h1);
            }
            let h1 = self.build("h1", vec![title.into()], &[("id", Some("title"))], None);
            self.t.append(h, h1);
            Some(h1)
        }
    }

    /// `wrap_ascii()`
    fn wrap_ascii(
        &mut self,
        tag: &str,
        name: &str,
        ascii: Option<&str>,
        role: Option<Kid>,
        classes: Option<&str>,
    ) -> H {
        let mut kids = Vec::new();
        match ascii.filter(|a| !a.is_empty()) {
            Some(ascii) => {
                let n = self.build("span", vec![name.into()], &[], Some("non-ascii"));
                let a = self.build("span", vec![ascii.into()], &[], Some("ascii"));
                kids.extend([Kid::E(n), " (".into(), Kid::E(a), ")".into()]);
            }
            None => kids.push(name.into()),
        }
        if let Some(role) = role {
            kids.push(", ".into());
            kids.push(role);
        }
        self.build(tag, kids, &[], classes)
    }

    fn render_section(&mut self, h: H, x: X) -> H {
        let section = self.add("section", Some(h), Some(x), vec![], &[], None);
        if self.x.get(x, "anchor") == Some("toc") {
            self.add(
                "a",
                Some(section),
                None,
                vec!["\u{25b2}".into()],
                &[("href", Some("#")), ("onclick", Some("scroll(0,0)"))],
                Some("toplink"),
            );
        }
        for c in self.x.children(x) {
            self.render(Some(section), c);
        }
        section
    }

    fn render_note(&mut self, h: H, x: X) -> H {
        let classes = match self.x.get(x, "removeInRFC") == Some("true") {
            true => "note rfcEditorRemove",
            false => "note",
        };
        self.render_container(h, x, "section", Some(classes))
    }

    /// Whether the last `<middle>` section is numbered
    fn refs_numbered(&self) -> bool {
        self.x
            .find(self.root(), "middle")
            .and_then(|m| self.x.findall(m, "section").last().copied())
            .is_none_or(|s| self.x.get(s, "numbered").unwrap_or("true") == "true")
    }

    fn render_name(&mut self, s: H, x: X) -> Option<H> {
        let p = self.x.parent(x)?;
        let ptag = self.x.tag(p).to_owned();
        match ptag.as_str() {
            "note" | "section" | "references" => {
                let name_slug = self.x.get(x, "slugifiedName").filter(|s| !s.is_empty());
                let pn = self.x.get(p, "pn").unwrap_or_default().to_owned();
                let num = Pn::split(&pn).num;
                let mut num = format!("{num}.");
                let level = (level_of_section_num(&num) + 1).min(6);
                let tag = format!("h{level}");
                let hh = self.build(&tag, vec![], &[("id", name_slug)], None);
                self.t.append(s, hh);
                let numbered = self.x.get(p, "numbered") == Some("true")
                    || (ptag == "references" && self.refs_numbered());
                if numbered {
                    if is_appendix(&pn) && level_of_section_num(&num) == 1 {
                        num = format!("Appendix {num}");
                    }
                    let href = format!("#{}", id_for_pn(&pn));
                    let a = self.build(
                        "a",
                        vec![title(&num).into(), " ".into()],
                        &[("href", Some(&href))],
                        Some("section-number selfRef"),
                    );
                    self.t.append(hh, a);
                }
                let a_title = match name_slug {
                    Some(slug) => {
                        let href = format!("#{slug}");
                        self.build(
                            "a",
                            vec![],
                            &[("href", Some(&href))],
                            Some("section-name selfRef"),
                        )
                    }
                    None => self.build("span", vec![], &[], None),
                };
                self.inline_text_renderer(a_title, x);
                self.t.append(hh, a_title);
                Some(hh)
            }
            "table" | "figure" => None,
            _ => {
                self.default_renderer(s, x);
                None
            }
        }
    }

    fn indent_style(indent: Option<&str>, factor: f64) -> Option<String> {
        let indent = indent.filter(|i| !i.is_empty() && *i != "0")?;
        let n = indent.parse::<i64>().ok()?;
        Some(format!("margin-left: {:.1}em", n as f64 * factor))
    }

    fn render_t(&mut self, h: H, x: X) -> H {
        let indent = self
            .x
            .get(x, "indent")
            .filter(|i| !i.is_empty())
            .unwrap_or("0");
        let style = Self::indent_style(Some(indent), 0.5);
        let p = self.add(
            "p",
            Some(h),
            Some(x),
            vec![],
            &[("style", style.as_deref())],
            None,
        );
        for c in self.x.children(x) {
            self.render(Some(p), c);
        }
        self.maybe_add_pilcrow(p, false);
        p
    }

    fn render_blockquote(&mut self, h: H, x: X) -> H {
        let frm = self.x.get(x, "quotedFrom").filter(|f| !f.is_empty());
        let cite = self.x.get(x, "cite").filter(|c| !c.is_empty());
        let quote = self.add("blockquote", Some(h), Some(x), vec![], &[], None);
        if let Some(cite) = cite {
            self.t.set(quote, "cite", cite);
        }
        for c in self.x.children(x) {
            self.render(Some(quote), c);
        }
        self.maybe_add_pilcrow(quote, false);
        if let Some(frm) = frm {
            let frm = match cite {
                Some(cite) => {
                    Kid::E(self.build("a", vec![frm.into()], &[("href", Some(cite))], None))
                }
                None => frm.into(),
            };
            self.add(
                "cite",
                Some(quote),
                None,
                vec![MDASH.into(), " ".into(), frm],
                &[],
                None,
            );
        }
        quote
    }

    fn render_cref(&mut self, h: H, x: X) -> Option<H> {
        if self.x.get(x, "display") != Some("true") {
            return None;
        }
        let span = self.add("span", Some(h), Some(x), vec![], &[], Some("cref"));
        for c in self.x.children(x) {
            self.render(Some(span), c);
        }
        if let Some(source) = self.x.get(x, "source").filter(|s| !s.is_empty()) {
            self.add(
                "span",
                Some(span),
                None,
                vec![source.into()],
                &[],
                Some("crefSource"),
            );
        }
        Some(span)
    }

    fn render_dl(&mut self, h: H, x: X) -> H {
        let mut classes = Vec::new();
        match self.x.get(x, "newline") {
            Some("true") => classes.push("dlNewline"),
            Some("false") => classes.push("dlParallel"),
            _ => {}
        }
        if self.x.get(x, "spacing") == Some("compact") {
            classes.push("dlCompact");
        }
        let classes = classes.join(" ");
        self.add("span", Some(h), None, vec![], &[], Some("break"));
        let dl = self.add("dl", Some(h), Some(x), vec![], &[], Some(&classes));
        for c in self.x.children(x) {
            self.render(Some(dl), c);
        }
        dl
    }

    fn render_dd(&mut self, h: H, x: X) -> H {
        let indent = self
            .x
            .parent(x)
            .and_then(|p| self.x.get(p, "indent"))
            .filter(|i| !i.is_empty())
            .unwrap_or("3");
        let style = Self::indent_style(Some(indent), 0.5);
        let dd = self.add(
            "dd",
            Some(h),
            Some(x),
            vec![],
            &[("style", style.as_deref())],
            None,
        );
        for c in self.x.children(x) {
            self.render(Some(dd), c);
        }
        self.maybe_add_pilcrow(dd, false);
        self.add("dd", Some(h), None, vec![], &[], Some("break"));
        dd
    }

    fn render_ol(&mut self, h: H, x: X) -> H {
        let ty = self.x.get(x, "type").unwrap_or_default();
        let ol = if ty.chars().count() > 1 && ty.contains('%') {
            self.add("span", Some(h), None, vec![], &[], Some("break"));
            self.add("dl", Some(h), Some(x), vec![], &[], Some("olPercent"))
        } else {
            let start = self.x.get(x, "start");
            let typ = self.x.get(x, "type");
            let classes = [
                self.x
                    .get(x, "spacing")
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                Some(format!("type-{}", typ.unwrap_or("1"))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
            self.add(
                "ol",
                Some(h),
                Some(x),
                vec![],
                &[("start", start), ("type", typ)],
                Some(&classes),
            )
        };
        for c in self.x.children(x) {
            self.render(Some(ol), c);
        }
        ol
    }

    fn render_ul(&mut self, h: H, x: X) -> H {
        let ul = self.build("ul", vec![], &[], None);
        let panchor = self.x.parent(x).and_then(|p| self.x.get(p, "anchor"));
        let hclass = self.t.get(h, "class").unwrap_or_default().to_owned();
        let mut classes = remove_ul_empty(&hclass);
        let hh = if panchor == Some("toc") {
            let nav = self.t.wrap(ul, "nav", &[("class", Some("toc"))], None);
            classes = match classes.is_empty() {
                true => "toc".to_owned(),
                false => format!("{classes} toc"),
            };
            nav
        } else {
            ul
        };
        self.t.append(h, hh);

        let mut set = classes
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let empty = self.x.get(x, "empty") == Some("true");
        let extra = [
            empty.then(|| "ulEmpty".to_owned()),
            (self.x.get(x, "bare") == Some("true") && empty).then(|| "ulBare".to_owned()),
            self.x
                .get(x, "spacing")
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        ];
        for e in extra.into_iter().flatten() {
            if !set.contains(&e) {
                set.push(e);
            }
        }
        // Python builds this from a set; post_process() sorts the classes anyway
        set.sort();
        set.dedup();
        if !set.is_empty() {
            self.t.set(ul, "class", set.join(" "));
        }
        for c in self.x.children(x) {
            self.render(Some(ul), c);
        }
        ul
    }

    fn render_li(&mut self, h: H, x: X) -> Option<H> {
        match self.t.tag(h) {
            "ul" => Some(self.render_li_ul(h, x)),
            "dl" => Some(self.render_li_dl(h, x)),
            "ol" => Some(self.render_li_ol(h, x)),
            _ => None,
        }
    }

    fn parent_indent(&self, x: X) -> &'a str {
        self.x
            .parent(x)
            .and_then(|p| self.x.get(p, "indent"))
            .filter(|i| !i.is_empty())
            .unwrap_or("3")
    }

    fn render_li_ul(&mut self, h: H, x: X) -> H {
        let indent = self.parent_indent(x);
        let style = indent
            .parse::<i64>()
            .ok()
            .filter(|i| *i > 4)
            .map(|i| format!("margin-left: {:.1}em;", (i - 4) as f64 * 0.5));
        let classes = self.t.get(h, "class").map(str::to_owned);
        let li = self.add(
            "li",
            Some(h),
            Some(x),
            vec![],
            &[("style", style.as_deref())],
            classes.as_deref(),
        );
        for c in self.x.children(x) {
            self.render(Some(li), c);
        }
        self.maybe_add_pilcrow(li, false);
        li
    }

    fn render_li_dl(&mut self, h: H, x: X) -> H {
        let label = self.x.get(x, "derivedCounter").unwrap_or_default();
        self.add("dt", Some(h), None, vec![label.into()], &[], None);
        let indent = self.parent_indent(x);
        let style = match is_digits(indent) {
            true => Self::indent_style(Some(indent), 0.5),
            false => None,
        };
        let dd = self.add(
            "dd",
            Some(h),
            Some(x),
            vec![],
            &[("style", style.as_deref())],
            None,
        );
        self.add("dd", Some(h), None, vec![], &[], Some("break"));
        for c in self.x.children(x) {
            self.render(Some(dd), c);
        }
        self.maybe_add_pilcrow(dd, false);
        dd
    }

    fn render_li_ol(&mut self, h: H, x: X) -> H {
        let indent = self.parent_indent(x);
        let style = match is_digits(indent) {
            true => indent
                .parse::<i64>()
                .ok()
                .filter(|i| *i > 4)
                .map(|i| format!("padding-left: {:.1}em;", (i - 4) as f64 * 0.5)),
            false => None,
        };
        let li = self.add(
            "li",
            Some(h),
            Some(x),
            vec![],
            &[("style", style.as_deref())],
            None,
        );
        for c in self.x.children(x) {
            self.render(Some(li), c);
        }
        self.maybe_add_pilcrow(li, false);
        li
    }

    fn render_sourcecode(&mut self, h: H, x: X) -> H {
        let file = self.x.get(x, "name").filter(|f| !f.is_empty());
        let ty = self.x.get(x, "type").filter(|t| !t.is_empty());
        let mark = self.x.get(x, "markers") == Some("true");
        let text = self.x.text(x).unwrap_or_default().to_owned();
        let mut classes = "sourcecode".to_owned();
        if let Some(ty) = ty {
            write!(classes, " lang-{ty}").unwrap();
        }
        if text.split('\n').count() > 50 {
            classes.push_str(" breakable");
        }
        let div = self.add("div", Some(h), Some(x), vec![], &[], Some(&classes));
        self.t.set_text(div, None);
        let pre = self.add("pre", Some(div), None, vec![text.into()], &[], None);
        if mark {
            let mut text = self.t.text(pre).unwrap_or_default().to_owned();
            if let Some(file) = file {
                text = match text.is_empty() {
                    false => format!(" file \"{file}\"\n{text}"),
                    true => format!("\n{text}"),
                };
            }
            self.t
                .set_text(pre, Some(format!("<CODE BEGINS>{text}\n<CODE ENDS>")));
        }
        if self.x.parent(x).is_none_or(|p| self.x.tag(p) != "figure") {
            self.maybe_add_pilcrow(div, false);
        }
        div
    }

    fn render_artset(&mut self, h: H, x: X) -> Option<H> {
        let div = self.add("div", Some(h), Some(x), vec![], &[], None);
        for ty in ["svg", "binary-art", "ascii-art"] {
            for a in self.x.findall(x, "artwork") {
                if self.x.get(a, "type") == Some(ty) {
                    return self.render(Some(div), a);
                }
            }
        }
        if let Some(first) = self.x.children(x).first() {
            self.render(Some(div), *first);
        }
        Some(div)
    }

    fn render_artwork(&mut self, h: H, x: X) -> Option<H> {
        let ty = self.x.get(x, "type");
        let align = self.x.get(x, "align").unwrap_or("left");
        let in_figure = self.x.parent(x).is_some_and(|p| self.x.tag(p) == "figure");
        match ty {
            Some("svg") => {
                let classes = format!("artwork art-svg align{}", capitalize(align));
                let div = self.add("div", Some(h), Some(x), vec![], &[], Some(&classes));
                self.t.set_text(div, None);
                let svg = self
                    .x
                    .children(x)
                    .into_iter()
                    .find(|c| self.x.svg(*c).is_some_and(|s| s.name == "svg"))?;
                let node = self.x.svg(svg).unwrap();
                let tail = self.x.tail(svg).map(str::to_owned);
                let s = self.svg_to_html(node, true);
                self.t.set_tail(s, tail);
                self.fix_viewbox(s);
                self.t.append(div, s);
                if !in_figure {
                    self.maybe_add_pilcrow(div, false);
                } else if self.x.get(x, "align") == Some("right") {
                    self.add("span", Some(div), None, vec![], &[], None);
                }
                Some(div)
            }
            Some("binary-art") => {
                let div = self.add(
                    "div",
                    Some(h),
                    Some(x),
                    vec![],
                    &[],
                    Some("artwork art-binary"),
                );
                if let Some(src) = self.x.get(x, "src").filter(|s| !s.is_empty()) {
                    self.add("img", Some(div), None, vec![], &[("src", Some(src))], None);
                }
                if !in_figure {
                    self.maybe_add_pilcrow(div, false);
                }
                Some(div)
            }
            _ => {
                let text = self.x.text(x).filter(|t| !t.trim().is_empty())?;
                let mut text = text.to_owned();
                for c in self.x.children(x) {
                    text.push_str(self.x.tail(c).unwrap_or_default());
                }
                let text = expand_tabs(&text);
                let text = text
                    .split('\n')
                    .map(|l| l.trim_end_matches(util::py_space))
                    .collect::<Vec<_>>()
                    .join("\n");
                let pre = self.build("pre", vec![text.into()], &[], None);
                let mut classes = format!("artwork art-text align{}", capitalize(align));
                if let Some(ty) = ty.filter(|t| !t.is_empty() && *t != "text") {
                    write!(classes, " art-{ty}").unwrap();
                }
                let div = self.add(
                    "div",
                    Some(h),
                    Some(x),
                    vec![Kid::E(pre)],
                    &[],
                    Some(&classes),
                );
                self.t.set_text(div, None);
                if !in_figure {
                    self.maybe_add_pilcrow(div, false);
                }
                Some(div)
            }
        }
    }

    /// Copy an SVG element into the HTML tree (xml2rfc moves it)
    fn svg_to_html(&mut self, svg: &Svg, root: bool) -> H {
        let h = self.t.foreign(&svg.name, SVG_NS, None);
        if root {
            self.t.declare_ns(h, None, SVG_NS);
        }
        for attr in &svg.attrs {
            match attr.ns.as_str() {
                "" => self.t.set(h, &attr.name, attr.value.clone()),
                _ => self.t.set_namespaced(h, &attr.qname(), attr.value.clone()),
            }
        }
        let mut last = None;
        for item in &svg.content {
            match item {
                Content::Text(text) => match last {
                    Some(l) => {
                        let mut tail = self.t.tail(l).map(str::to_owned);
                        push(&mut tail, text);
                        self.t.set_tail(l, tail);
                    }
                    None => {
                        let mut t = self.t.text(h).map(str::to_owned);
                        push(&mut t, text);
                        self.t.set_text(h, t);
                    }
                },
                Content::Element(child) => {
                    let c = self.svg_to_html(child, false);
                    self.t.append(h, c);
                    last = Some(c);
                }
            }
        }
        if root && svg.attrs.iter().any(|a| a.ns == XLINK_NS) {
            self.t.declare_ns(h, Some("xlink"), XLINK_NS);
        }
        h
    }

    fn fix_viewbox(&mut self, svg: H) {
        let vbox = self.t.get(svg, "viewBox").map(str::to_owned);
        let w = self.t.get(svg, "width").and_then(|w| w.parse::<f64>().ok());
        let hh = self
            .t
            .get(svg, "height")
            .and_then(|h| h.parse::<f64>().ok());
        if let Some(vbox) = vbox.filter(|v| !v.is_empty()) {
            let parts = split_viewbox(vbox.trim_matches(['(', ')']));
            if let [xo, yo, w, h] = parts.as_slice() {
                self.t.set(svg, "viewBox", format!("{xo} {yo} {w} {h}"));
            }
        } else if let (Some(w), Some(h)) = (w.filter(|w| *w != 0.0), hh.filter(|h| *h != 0.0)) {
            self.t.set(
                svg,
                "viewBox",
                format!("0 0 {} {}", py_float(w), py_float(h)),
            );
        }
    }

    fn render_figure(&mut self, h: H, x: X) -> H {
        let name = self.x.find(x, "name");
        let name_slug = name
            .and_then(|n| self.x.get(n, "slugifiedName"))
            .filter(|s| !s.is_empty());
        if let Some(slug) = name_slug {
            self.add("span", Some(h), None, vec![], &[("id", Some(slug))], None);
        }
        let figure = self.add("figure", Some(h), Some(x), vec![], &[], None);
        for c in self.x.children(x) {
            if matches!(self.x.tag(c), "artset" | "artwork" | "sourcecode") {
                self.render(Some(figure), c);
            }
        }
        let pn = self.x.get(x, "pn").unwrap_or_default();
        let caption = self.add("figcaption", Some(figure), None, vec![], &[], None);
        self.caption_links(caption, pn, name, name_slug);
        figure
    }

    fn caption_links(&mut self, caption: H, pn: &str, name: Option<X>, name_slug: Option<&str>) {
        let label = title(&pn.replacen('-', " ", 1));
        let href = format!("#{pn}");
        let a = self.add(
            "a",
            Some(caption),
            None,
            vec![label.into()],
            &[("href", Some(&href))],
            Some("selfRef"),
        );
        if let (Some(name), Some(slug)) = (name, name_slug) {
            self.t.set_tail(a, Some(":\n".to_owned()));
            let href = format!("#{slug}");
            let a = self.add(
                "a",
                Some(caption),
                None,
                vec![],
                &[("href", Some(&href))],
                Some("selfRef"),
            );
            self.inline_text_renderer(a, name);
        }
    }

    fn render_table(&mut self, h: H, x: X) -> H {
        let name = self.x.find(x, "name");
        let name_slug = name
            .and_then(|n| self.x.get(n, "slugifiedName"))
            .filter(|s| !s.is_empty());
        if let Some(slug) = name_slug {
            self.add("span", Some(h), None, vec![], &[("id", Some(slug))], None);
        }
        let align = self.x.get(x, "align");
        let table = self.add("table", Some(h), Some(x), vec![], &[], align);
        let caption = self.add("caption", Some(table), None, vec![], &[], None);
        let pn = self.x.get(x, "pn").unwrap_or_default();
        self.caption_links(caption, pn, name, name_slug);
        for c in self.x.children(x) {
            self.render(Some(table), c);
        }
        table
    }

    fn render_cell(&mut self, h: H, x: X) {
        let classes = format!("text-{}", self.x.get(x, "align").unwrap_or("None"));
        let tag = self.x.tag(x).to_owned();
        let hh = self.add(&tag, Some(h), Some(x), vec![], &[], Some(&classes));
        self.t
            .set(hh, "rowspan", self.x.get(x, "rowspan").unwrap_or("1"));
        self.t
            .set(hh, "colspan", self.x.get(x, "colspan").unwrap_or("1"));
        for c in self.x.children(x) {
            self.render(Some(hh), c);
        }
    }

    fn render_eref(&mut self, h: H, x: X) -> H {
        let target = self.x.get(x, "target").unwrap_or_default();
        let brackets = self.x.get(x, "brackets").unwrap_or("none");
        if self.x.text(x).is_some_and(|t| !t.is_empty()) {
            return self.add(
                "a",
                Some(h),
                Some(x),
                vec![],
                &[("href", Some(target))],
                None,
            );
        }
        let a = self.build("a", vec![target.into()], &[("href", Some(target))], None);
        match brackets {
            "angle" => self.add(
                "span",
                Some(h),
                Some(x),
                vec!["<".into(), Kid::E(a), ">".into()],
                &[],
                None,
            ),
            _ => self.add("span", Some(h), Some(x), vec![Kid::E(a)], &[], None),
        }
    }

    fn render_iref(&mut self, h: H, x: X) -> H {
        let pn = self.x.get(x, "pn");
        let span = self.add("span", None, Some(x), vec![], &[("id", pn)], Some("iref"));
        match self.t.tag(h) {
            "table" => self.t.add_previous(h, span),
            _ => self.t.append(h, span),
        }
        span
    }

    fn render_link(&mut self, h: H, x: X) -> H {
        let href = self.x.get(x, "href");
        let rel = self.x.get(x, "rel");
        self.add(
            "link",
            Some(h),
            Some(x),
            vec![],
            &[("href", href), ("rel", rel)],
            None,
        )
    }

    fn render_u(&mut self, h: H, x: X) -> H {
        let mut text = expand_unicode(&self.x, x).unwrap_or_default();
        let anchor = self.x.get(x, "anchor").filter(|a| !a.is_empty());
        if anchor.is_some_and(|a| self.xref_targets.contains(a)) {
            text = self.x.text(x).unwrap_or_default().to_owned();
        }
        let span = self.add(
            "span",
            Some(h),
            None,
            vec![text.into()],
            &[("id", anchor)],
            Some("unicode"),
        );
        self.t.set_tail(span, self.x.tail(x).map(str::to_owned));
        span
    }

    fn render_author(&mut self, h: H, x: X) -> Option<H> {
        if self.x.len(x) == 0 && !self.x.has_attrs(x) {
            return None;
        }
        let p = self.x.parent(x)?;
        let ptag = self.x.tag(p).to_owned();
        let author = self.author(x);
        if self.part == "front" {
            let (name, ascii) = author.short_name_set();
            let role = short_author_role(self.x.get(x, "role"));
            let div = self.add("div", Some(h), Some(x), vec![], &[], Some("author"));
            let role = role.map(|r| {
                let class = self.x.get(x, "role").unwrap_or_default().to_owned();
                Kid::E(self.build("span", vec![r.into()], &[], Some(&class)))
            });
            if !name.is_empty() {
                let n = self.wrap_ascii("div", &name, ascii.as_deref(), role, Some("author-name"));
                self.t.append(div, n);
            }
            let org = self.x.find(x, "organization");
            if org.is_some_and(|o| self.x.get(o, "showOnFrontPage") == Some("true")) {
                let (org, ascii) = author.short_org_name_set();
                if !org.is_empty() {
                    let o = self.wrap_ascii("div", &org, ascii.as_deref(), None, Some("org"));
                    self.t.append(div, o);
                }
            }
            Some(div)
        } else if ptag == "t" {
            let (name, ascii) = author.full_name_set();
            let span = self.wrap_ascii("span", &name, ascii.as_deref(), None, Some("contact-name"));
            self.t.set_tail(span, self.x.tail(x).map(str::to_owned));
            self.t.append(h, span);
            Some(span)
        } else if self.part == "back" || ptag == "section" {
            let (_, ascii) = author.full_name_set();
            let addr = self.add("address", Some(h), Some(x), vec![], &[], Some("vcard"));
            let address = match self.x.find(x, "address") {
                Some(a) => a,
                None => {
                    let n = self.x.len(x);
                    self.x.insert_synthetic(x, n, "address")
                }
            };
            if self.x.find(address, "postal").is_none() {
                self.x.insert_synthetic(address, 0, "postal");
            }
            if ascii.is_some() {
                let ascii_div = self.add("div", Some(addr), None, vec![], &[], Some("ascii"));
                for c in self.x.children(x) {
                    self.render(Some(ascii_div), c);
                }
                self.add(
                    "div",
                    Some(addr),
                    None,
                    vec!["Additional contact information:".into()],
                    &[],
                    Some("alternative-contact"),
                );
                let non_ascii = self.add("div", Some(addr), None, vec![], &[], Some("non-ascii"));
                for c in self.x.children(x) {
                    self.render(Some(non_ascii), c);
                }
            } else {
                for c in self.x.children(x) {
                    self.render(Some(addr), c);
                }
            }
            Some(addr)
        } else if self.part == "references" {
            self.render_ref_author(h, x)
        } else {
            None
        }
    }

    fn render_ref_author(&mut self, h: H, x: X) -> Option<H> {
        let prev = self.x.previous(x).filter(|p| self.x.tag(*p) == "author");
        let prev_name = prev
            .map(|p| self.author(p).ref_name_first().0)
            .unwrap_or_default();
        let next = self.x.next(x).filter(|n| self.x.tag(*n) == "author");
        let after_next = next
            .and_then(|n| self.x.next(n))
            .filter(|a| self.x.tag(*a) == "author");
        let role = short_author_role(self.x.get(x, "role"));
        let is_first = prev.is_none() || prev_name.is_empty();
        let is_last = next.is_none();
        let is_second_to_last = !is_last && after_next.is_none();
        let author = self.author(x);
        let (name, ascii) = match is_last && !is_first {
            true => author.ref_name_last(),
            false => author.ref_name_first(),
        };
        let span = self.wrap_ascii(
            "span",
            &name,
            ascii.as_deref(),
            role.map(Kid::T),
            Some("refAuthor"),
        );
        let mut tail = self.t.tail(span).unwrap_or_default().to_owned();
        if !is_last {
            tail.push_str(match (is_second_to_last, is_first) {
                (false, _) => ", ",
                (true, true) => " and ",
                (true, false) => ", and ",
            });
        }
        self.t.set_tail(span, Some(tail));
        if !self.t.itertext(span).concat().trim().is_empty() {
            self.t.append(h, span);
        }
        Some(span)
    }

    fn render_postal(&mut self, h: H, x: X) {
        let latin = self.t.get(h, "class") == Some("ascii");
        let Some(author) = self.x.parent(x).and_then(|a| self.x.parent(a)) else {
            return;
        };
        let author = self.author(author);
        let adr = Address::normalized(&self.x, x, author, latin);
        let ascii_order = self.x.get(x, "asciiOrder");
        adr.render(&mut self.t, h, latin, ascii_order);
    }

    fn render_email(&mut self, h: H, x: X) -> Option<H> {
        if self.t.get(h, "class") == Some("non-ascii") {
            return None;
        }
        let value = self.x.text(x).map(str::trim).unwrap_or_default().to_owned();
        if value.is_empty() {
            return None;
        }
        let href = format!("mailto:{value}");
        let prev = self.x.previous(x);
        if prev.is_some_and(|p| self.x.tag(p) == "email") {
            let div = self.t.last(h)?;
            let sib = self.t.last(div)?;
            let tail = match self.t.tail(sib).filter(|t| !t.is_empty()) {
                Some(t) => format!("{t}, "),
                None => ", ".to_owned(),
            };
            self.t.set_tail(sib, Some(tail));
            let a = self.build(
                "a",
                vec![value.into()],
                &[("href", Some(&href))],
                Some("email"),
            );
            self.t.append(div, a);
            Some(div)
        } else {
            let label = self.build("span", vec!["Email:".into()], &[], None);
            let a = self.build(
                "a",
                vec![value.into()],
                &[("href", Some(&href))],
                Some("email"),
            );
            Some(self.add(
                "div",
                Some(h),
                None,
                vec![Kid::E(label), "\n".into(), Kid::E(a)],
                &[],
                Some("email"),
            ))
        }
    }

    fn contact_line(&mut self, h: H, x: X, label: &str, scheme: &str, cls: &str) -> Option<H> {
        let value = self.x.text(x).filter(|t| !t.is_empty())?.trim().to_owned();
        if value.is_empty() {
            return None;
        }
        let href = format!("{scheme}{value}");
        let label = self.build("span", vec![label.into()], &[], None);
        let a = self.build("a", vec![value.into()], &[("href", Some(&href))], Some(cls));
        Some(self.add(
            "div",
            Some(h),
            None,
            vec![Kid::E(label), "\n".into(), Kid::E(a)],
            &[],
            Some(cls),
        ))
    }

    fn render_phone(&mut self, h: H, x: X) -> Option<H> {
        self.contact_line(h, x, "Phone:", "tel:", "tel")
    }

    fn render_uri(&mut self, h: H, x: X) -> Option<H> {
        self.contact_line(h, x, "URI:", "", "url")
    }

    fn render_references(&mut self, h: H, x: X) -> H {
        self.part = "references".to_owned();
        let section = self.add("section", Some(h), Some(x), vec![], &[], None);
        let mut hh = section;
        for c in self.x.children(x) {
            if matches!(self.x.tag(c), "reference" | "referencegroup") && self.t.tag(hh) != "dl" {
                hh = self.add("dl", Some(hh), None, vec![], &[], Some("references"));
            }
            self.render(Some(hh), c);
        }
        section
    }

    fn render_reference(&mut self, h: H, x: X) -> H {
        let in_group = self
            .x
            .parent(x)
            .is_some_and(|p| self.x.tag(p) == "referencegroup");
        let (outer, inner) = if in_group {
            let div = self.add("div", Some(h), Some(x), vec![], &[], Some("refInstance"));
            (div, div)
        } else {
            let label = format!("[{}]", self.x.get(x, "derivedAnchor").unwrap_or("None"));
            let dt = self.add("dt", Some(h), Some(x), vec![label.into()], &[], None);
            let dd = self.add("dd", Some(h), None, vec![], &[], None);
            self.add("dd", Some(h), None, vec![], &[], Some("break"));
            (dt, dd)
        };
        for c in self.x.descendants(x, "author") {
            self.render(Some(inner), c);
        }
        for ctag in ["title", "refcontent", "stream", "seriesInfo", "date"] {
            for c in self.x.descendants(x, ctag) {
                if let Some(last) = self.t.last(inner) {
                    self.t.set_tail(last, Some(", ".to_owned()));
                }
                self.render(Some(inner), c);
            }
        }
        let target = self.x.get(x, "target").filter(|t| !t.is_empty());
        if let Some(last) = self.t.last(inner) {
            self.t.set_tail(last, Some(", ".to_owned()));
        }
        if let Some(target) = target {
            let a = self.build("a", vec![target.into()], &[("href", Some(target))], None);
            let span = self.build("span", vec!["<".into(), Kid::E(a), ">".into()], &[], None);
            self.t.append(inner, span);
        }
        if let Some(last) = self.t.last(inner) {
            self.t.set_tail(last, Some(". ".to_owned()));
        }
        for c in self.x.descendants(x, "annotation") {
            self.render(Some(inner), c);
        }
        outer
    }

    fn render_referencegroup(&mut self, h: H, x: X) -> H {
        let label = format!("[{}]", self.x.get(x, "derivedAnchor").unwrap_or("None"));
        let dt = self.add("dt", Some(h), Some(x), vec![label.into()], &[], None);
        let dd = self.add("dd", Some(h), None, vec![], &[], None);
        let target = self.x.get(x, "target").filter(|t| !t.is_empty());
        let mut subseries_found = false;
        self.add("dd", Some(h), None, vec![], &[], Some("break"));
        for series in self.x.descendants(x, "seriesInfo") {
            let name = self.x.get(series, "name").unwrap_or_default();
            let Some(long) = subseries(name) else {
                continue;
            };
            let text = format!("{long} {}", self.x.get(series, "value").unwrap_or("None"));
            let subdiv = self.build("div", vec![text.into()], &[], Some("refInstance"));
            match target {
                Some(target) => {
                    let mut t = self.t.text(subdiv).unwrap_or_default().to_owned();
                    t.push_str(", ");
                    self.t.set_text(subdiv, Some(t));
                    let a = self.build("a", vec![target.into()], &[("href", Some(target))], None);
                    let span =
                        self.build("span", vec!["<".into(), Kid::E(a), ">".into()], &[], None);
                    self.t.append(subdiv, span);
                    self.t.set_tail(span, Some(".".to_owned()));
                }
                None => {
                    let mut t = self.t.text(subdiv).unwrap_or_default().to_owned();
                    t.push('.');
                    self.t.set_text(subdiv, Some(t));
                }
            }
            let br = self.build("br", vec![], &[], None);
            self.t.append(subdiv, br);
            let note = format!("At the time of writing, this {name} comprises the following:");
            let span = self.build("span", vec![note.into()], &[], None);
            self.t.append(subdiv, span);
            self.t.append(dd, subdiv);
            subseries_found = true;
            break;
        }
        for c in self.x.children(x) {
            self.render(Some(dd), c);
        }
        if let (Some(target), false) = (target, subseries_found) {
            let a = self.build("a", vec![target.into()], &[("href", Some(target))], None);
            let span = self.build("span", vec!["<".into(), Kid::E(a), ">".into()], &[], None);
            self.t.append(dd, span);
        }
        dt
    }

    fn render_seriesinfo(&mut self, h: H, x: X) -> Option<H> {
        let name = self.x.get(x, "name").unwrap_or_default().to_owned();
        let value = self.x.get(x, "value").unwrap_or_default().to_owned();
        if self.part == "front" {
            let value = match name.as_str() {
                "RFC" | "DOI" | "Internet-Draft" => {
                    let href = match name.as_str() {
                        "RFC" => join_url(&self.opts.rfc_base_url, &format!("rfc{value}")),
                        "DOI" => join_url(&self.opts.doi_base_url, &value),
                        _ => join_url(&self.opts.id_base_url, &value),
                    };
                    Kid::E(self.build(
                        "a",
                        vec![value.into()],
                        &[("href", Some(&href))],
                        Some("eref"),
                    ))
                }
                _ => value.into(),
            };
            let cls = slugify(&name);
            let label = format!("{name}:");
            let class = format!("label-{cls}");
            let dt = self.build("dt", vec![label.into()], &[], Some(&class));
            self.t.append(h, dt);
            let dd = self.build("dd", vec![value], &[], Some(&cls));
            self.t.append(h, dd);
            Some(h)
        } else if self.part == "references" {
            let sep = if name == "Internet-Draft" { ", " } else { " " };
            Some(self.add(
                "span",
                Some(h),
                Some(x),
                vec![name.into(), sep.into(), value.into()],
                &[],
                Some("seriesInfo"),
            ))
        } else {
            None
        }
    }

    fn render_xref(&mut self, h: H, x: X) -> Option<H> {
        let mut target = self.x.get(x, "target").unwrap_or_default().to_owned();
        let format = self.x.get(x, "format");
        let section = self.x.get(x, "section").filter(|s| !s.is_empty());
        let relative = self.x.get(x, "relative").filter(|s| !s.is_empty());
        let mut reftext = self
            .x
            .get(x, "derivedContent")
            .unwrap_or_default()
            .to_owned();
        let in_name = self.x.has_ancestor(x, "name");
        let content = self.x.itertext(x).concat().trim().to_owned();

        if section.is_none() && relative.is_none() {
            if is_appendix(&target) {
                target = id_for_pn(&target);
            }
            let href = format!("#{target}");
            let is_ref = self.refnames.contains_key(&target);
            let hh = if in_name {
                if format == Some("none") {
                    reftext = content;
                    self.build("span", vec![reftext.into()], &[], Some("xref cite"))
                } else if is_ref && format != Some("title") {
                    match content.is_empty() {
                        false => self.build(
                            "span",
                            vec![
                                content.into(),
                                " ".into(),
                                "[".into(),
                                reftext.into(),
                                "]".into(),
                            ],
                            &[],
                            Some("xref cite"),
                        ),
                        true => self.build(
                            "span",
                            vec!["[".into(), reftext.into(), "]".into()],
                            &[],
                            Some("xref cite"),
                        ),
                    }
                } else {
                    match content.is_empty() {
                        false => self.build(
                            "span",
                            vec![
                                content.into(),
                                " ".into(),
                                "(".into(),
                                reftext.into(),
                                ")".into(),
                            ],
                            &[],
                            Some("xref cite"),
                        ),
                        true => self.build("span", vec![reftext.into()], &[], Some("xref cite")),
                    }
                }
            } else {
                let mut srefclass = "xref internal".to_owned();
                if content.is_empty() && format != Some("title") {
                    srefclass.push_str(" auto");
                }
                if !reftext.is_empty() {
                    if format == Some("none") {
                        let aa =
                            self.build("a", vec![], &[("href", Some(&href))], Some("xref plain"));
                        self.inline_text_renderer(aa, x);
                        self.t.set_tail(aa, None);
                        aa
                    } else if is_ref && format != Some("title") {
                        let a = self.build(
                            "a",
                            vec![reftext.into()],
                            &[("href", Some(&href))],
                            Some("xref cite"),
                        );
                        if !content.is_empty() {
                            let aa =
                                self.build("a", vec![], &[("href", Some(&href))], Some(&srefclass));
                            self.inline_text_renderer(aa, x);
                            self.t.set_tail(aa, None);
                            self.build(
                                "span",
                                vec![Kid::E(aa), " [".into(), Kid::E(a), "]".into()],
                                &[],
                                None,
                            )
                        } else {
                            self.build("span", vec!["[".into(), Kid::E(a), "]".into()], &[], None)
                        }
                    } else if !content.is_empty() {
                        let aa =
                            self.build("a", vec![], &[("href", Some(&href))], Some(&srefclass));
                        self.inline_text_renderer(aa, x);
                        self.t.set_tail(aa, None);
                        if format != Some("title") {
                            srefclass.push_str(" auto");
                        }
                        let a = self.build(
                            "a",
                            vec![reftext.into()],
                            &[("href", Some(&href))],
                            Some(&srefclass),
                        );
                        self.build(
                            "span",
                            vec![Kid::E(aa), " (".into(), Kid::E(a), ")".into()],
                            &[],
                            None,
                        )
                    } else {
                        self.build(
                            "a",
                            vec![reftext.into()],
                            &[("href", Some(&href))],
                            Some(&srefclass),
                        )
                    }
                } else {
                    let a = self.build("a", vec![], &[("href", Some(&href))], Some(&srefclass));
                    self.inline_text_renderer(a, x);
                    a
                }
            };
            self.t.set_tail(hh, self.x.tail(x).map(str::to_owned));
            self.t.append(h, hh);
            return Some(hh);
        }

        let section = section.unwrap_or_default();
        let label = if section.starts_with(|c: char| c.is_ascii_digit()) {
            "Section"
        } else if section_is_appendix(section) {
            "Appendix"
        } else {
            "Part"
        };
        let link = self.x.get(x, "derivedLink");
        let sformat = self.x.get(x, "sectionFormat");
        let exptext = self
            .x
            .text(x)
            .filter(|t| !t.is_empty())
            .map(|t| t.trim_start().to_owned())
            .unwrap_or_default();
        let expchildren = self.x.children(x);
        let separator = if !exptext.is_empty() || !expchildren.is_empty() {
            " "
        } else {
            ""
        };
        let relref_text = format!("{label} {section}");
        let href = format!("#{target}");
        let kids_children =
            |w: &mut Self| -> Vec<Kid> { expchildren.iter().map(|c| w.copy_xml(*c)).collect() };
        let span = match sformat {
            Some("of") => {
                let relref = self.build(
                    "a",
                    vec![relref_text.into()],
                    &[("href", link)],
                    Some("relref"),
                );
                let cite = self.build(
                    "a",
                    vec![reftext.into()],
                    &[("href", Some(&href))],
                    Some("xref cite"),
                );
                let mut kids = vec![Kid::E(relref), " of ".into(), exptext.into()];
                kids.extend(kids_children(self));
                kids.extend([separator.into(), "[".into(), Kid::E(cite), "]".into()]);
                self.add("span", Some(h), None, kids, &[], None)
            }
            Some("comma") => {
                let cite = self.build(
                    "a",
                    vec![reftext.into()],
                    &[("href", Some(&href))],
                    Some("xref cite"),
                );
                let relref = self.build(
                    "a",
                    vec![relref_text.into()],
                    &[("href", link)],
                    Some("relref"),
                );
                let mut kids = vec![exptext.into()];
                kids.extend(kids_children(self));
                kids.extend([
                    separator.into(),
                    "[".into(),
                    Kid::E(cite),
                    "], ".into(),
                    Kid::E(relref),
                ]);
                self.add("span", Some(h), None, kids, &[], None)
            }
            Some("parens") => {
                let cite = self.build(
                    "a",
                    vec![reftext.into()],
                    &[("href", Some(&href))],
                    Some("xref cite"),
                );
                let relref = self.build(
                    "a",
                    vec![relref_text.into()],
                    &[("href", link)],
                    Some("relref"),
                );
                let mut kids = vec![exptext.into()];
                kids.extend(kids_children(self));
                kids.extend([
                    separator.into(),
                    "[".into(),
                    Kid::E(cite),
                    "] (".into(),
                    Kid::E(relref),
                    ")".into(),
                ]);
                self.add("span", Some(h), None, kids, &[], None)
            }
            Some("bare") => {
                let a = self.build("a", vec![section.into()], &[("href", link)], Some("relref"));
                let hh = if !content.is_empty() {
                    let mut kids = vec![exptext.into()];
                    kids.extend(kids_children(self));
                    let inner = self.build("a", kids, &[("href", link)], Some("relref"));
                    self.build(
                        "span",
                        vec![Kid::E(a), " (".into(), Kid::E(inner), ")".into()],
                        &[],
                        None,
                    )
                } else {
                    a
                };
                self.t.set_tail(hh, self.x.tail(x).map(str::to_owned));
                self.t.append(h, hh);
                return Some(hh);
            }
            _ => return None,
        };
        self.t.set_tail(span, self.x.tail(x).map(str::to_owned));
        Some(span)
    }

    /// Move an element of the source into the HTML tree
    ///
    /// xml2rfc does this when it passes source children to the builder: the element keeps its tag,
    /// attributes, text and tail.
    fn copy_xml(&mut self, x: X) -> Kid {
        let tag = self.x.tag(x).to_owned();
        let h = self.t.element(&tag);
        if let Some(node) = self.x.node(x) {
            for name in node.attr_names() {
                if let Some(v) = node.attr(name) {
                    self.t.set(h, name, v);
                }
            }
        }
        self.t.set_text(h, self.x.text(x).map(str::to_owned));
        for c in self.x.children(x) {
            if let Kid::E(ch) = self.copy_xml(c) {
                self.t.append(h, ch);
            }
        }
        self.t.set_tail(h, self.x.tail(x).map(str::to_owned));
        Kid::E(h)
    }

    fn root(&self) -> X {
        self.x.root()
    }

    fn front(&self) -> Option<X> {
        self.x.find(self.root(), "front")
    }
}

const PILCROW: &str = "\u{b6}";

pub(crate) fn category_name(cat: &str) -> &'static str {
    match cat {
        "rfc" => "Request for Comments",
        "std" => "Standards Track",
        "bcp" => "Best Current Practice",
        "exp" => "Experimental",
        "info" => "Informational",
        "historic" => "Historic",
        _ => "",
    }
}

fn stream_name(stream: &str) -> &'static str {
    match stream {
        "IETF" => "Internet Engineering Task Force (IETF)",
        "IAB" => "Internet Architecture Board (IAB)",
        "IRTF" => "Internet Research Task Force (IRTF)",
        "independent" => "Independent Submission",
        "editorial" => "Editorial Stream",
        _ => "",
    }
}

fn join_url(base: &str, rest: &str) -> String {
    match base.ends_with('/') || base.is_empty() {
        true => format!("{base}{rest}"),
        false => format!("{base}/{rest}"),
    }
}

/// Where a `<date>` comes from: the document, or the writer (for the expiry date)
struct DateSrc {
    x: Option<X>,
    year: Option<String>,
    month: Option<String>,
    day: Option<String>,
}

/// html.py's `slugify()`
fn slugify(s: &str) -> String {
    let s = py_strip(s).to_lowercase();
    let s = s
        .chars()
        .filter(|c| {
            c.is_alphanumeric() || *c == '_' || c.is_whitespace() || matches!(c, '/' | '|' | '-')
        })
        .collect::<String>();
    let mut out = String::new();
    let mut run = false;
    for c in s.chars() {
        if matches!(c, '-' | '_' | '/' | '|') || c.is_whitespace() {
            if !run {
                out.push('-');
            }
            run = true;
        } else {
            out.push(c);
            run = false;
        }
    }
    out.trim_matches('-').to_owned()
}

const MDASH: &str = "\u{2014}";

/// `re.sub(r'\bulEmpty\b ?', '', classes).rstrip()`
fn remove_ul_empty(classes: &str) -> String {
    let words = classes.split(' ').collect::<Vec<_>>();
    let mut out = Vec::new();
    for w in words {
        if w != "ulEmpty" {
            out.push(w);
        }
    }
    out.join(" ").trim_end().to_owned()
}

/// `re.split(',? +', s)`
fn split_viewbox(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let chars = s.chars().collect::<Vec<_>>();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if (c == ',' && chars.get(i + 1) == Some(&' ')) || c == ' ' {
            parts.push(take(&mut cur));
            if c == ',' {
                i += 1;
            }
            while chars.get(i + 1) == Some(&' ') {
                i += 1;
            }
        } else {
            cur.push(c);
        }
        i += 1;
    }
    parts.push(cur);
    parts
}

/// Python's `str(float)`
fn py_float(f: f64) -> String {
    match f.fract() == 0.0 && f.abs() < 1e16 {
        true => format!("{f:.1}"),
        false => format!("{f}"),
    }
}

/// `expand_unicode_element()`
fn expand_unicode(x: &XTree<'_>, e: X) -> Option<String> {
    let text = x.text(e).filter(|t| !t.is_empty())?;
    let format = x
        .get(e, "format")
        .filter(|f| !f.is_empty())
        .unwrap_or("lit-name-num");
    let value = |part: &str| -> Option<String> {
        Some(match part {
            "num" => text
                .chars()
                .map(|c| format!("U+{:04X}", c as u32))
                .collect::<Vec<_>>()
                .join(" "),
            "lit" => format!("\"{text}\""),
            "char" => text.to_owned(),
            "name" => text
                .chars()
                .map(|c| {
                    name(c)
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| format!("U+{:04x}", c as u32))
                })
                .collect::<Vec<_>>()
                .join(", "),
            "ascii" => format!("\"{}\"", x.get(e, "ascii").filter(|a| !a.is_empty())?),
            _ => return None,
        })
    };
    let permitted = ["name", "num", "char", "lit", "ascii"];
    let simple = format.split('-').all(|p| permitted.contains(&p));
    if simple {
        let parts = format.split('-').collect::<Vec<_>>();
        if !parts.contains(&"num") || parts.len() > 3 {
            return None;
        }
        let values = parts.iter().map(|p| value(p)).collect::<Option<Vec<_>>>()?;
        Some(match values.len() {
            1 => values[0].clone(),
            2 => format!("{} ({})", values[0], values[1]),
            _ => format!("{} ({}, {})", values[0], values[1], values[2]),
        })
    } else {
        let mut out = String::new();
        let mut rest = format;
        while let Some(i) = rest.find('{') {
            out.push_str(&rest[..i]);
            let end = rest[i..].find('}').map(|e| i + e)?;
            out.push_str(&value(&rest[i + 1..end])?);
            rest = &rest[end + 1..];
        }
        out.push_str(rest);
        Some(out)
    }
}

fn short_author_role(role: Option<&str>) -> Option<String> {
    match role.filter(|r| !r.is_empty())? {
        "editor" => Some("Ed.".to_owned()),
        role => Some(title(role)),
    }
}

fn subseries(name: &str) -> Option<&'static str> {
    match name {
        "STD" => Some("Internet Standard"),
        "BCP" => Some("Best Current Practice"),
        "FYI" => Some("For Your Information"),
        _ => None,
    }
}

/// `re.search(r'^[A-Z](\.|$)', section)`
fn section_is_appendix(section: &str) -> bool {
    let mut chars = section.chars();
    matches!(chars.next(), Some('A'..='Z')) && matches!(chars.next(), None | Some('.'))
}
