use std::{
    collections::{HashMap, HashSet},
    fs::read_to_string,
    path::{PathBuf, absolute},
};

use instant_xml::from_str;

use super::{
    boilerplate,
    number::{bump, collapse_spaces, join, ol_add_counter, paragraph_add_numbers},
    pretty::pretty_print,
    toc::{TocBuilder, letter_anchor, letter_li, mkxref, refs_numbered},
    util::{
        self, Date, PartialDate, capitalize, expand_tabs, is_digits, natural_cmp, normalize_month,
        py_strip, scripts, slugify_name, title,
    },
    v2v3::yes_no,
    xref::{Pn, Target, Targets, is_appendix, urljoin},
};
use crate::xml::{
    Node,
    load::load_str,
    mixed::Pi,
    model::{self, AnyElement, Rfc},
    svg::Svg,
    tree::{Child, Lx, blank, text},
};

macro_rules! die {
    ($($arg:tt)*) => {
        return Err(PrepError(format!($($arg)*)))
    };
}

/// Preptool options; the defaults match xml2rfc's
#[derive(Clone, Debug)]
pub struct PrepOptions {
    /// "Today", for missing parts of the document date
    pub today: Date,
    pub legacy_date_format: bool,
    pub rfc_base_url: String,
    pub id_base_url: String,
    pub doi_base_url: String,
    pub info_base_url: String,
    pub rfc_reference_base_url: Option<String>,
    pub id_reference_base_url: Option<String>,
    pub id_is_work_in_progress: bool,
    /// Directory against which relative `src` attributes resolve
    pub source_dir: Option<PathBuf>,
}

impl PrepOptions {
    /// Prep a document for rendering, like xml2rfc's HTML writer does
    ///
    /// This is a port of xml2rfc's preptool (`writers/preptool.py`), in liberal mode and keeping
    /// only `<?v3xml2rfc?>` processing instructions. It fills in everything the renderers derive
    /// from the document (defaults, boilerplate, numbering, link targets, tables of contents, ...),
    /// following RFC 7998.
    pub fn prep(&self, rfc: &mut Rfc) -> Result<(), PrepError> {
        Prep::new(self, rfc).run(rfc)
    }
}

impl Default for PrepOptions {
    fn default() -> Self {
        Self {
            today: Date::new(1970, 1, 1),
            legacy_date_format: false,
            rfc_base_url: "https://www.rfc-editor.org/rfc/".to_owned(),
            id_base_url: "https://datatracker.ietf.org/doc/html/".to_owned(),
            doi_base_url: "https://doi.org/".to_owned(),
            info_base_url: "https://www.rfc-editor.org/info/".to_owned(),
            rfc_reference_base_url: Some("https://rfc-editor.org/rfc/".to_owned()),
            id_reference_base_url: Some("https://datatracker.ietf.org/doc/html/".to_owned()),
            id_is_work_in_progress: true,
            source_dir: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct PrepError(pub(crate) String);

pub(crate) struct Prep<'a> {
    pub(crate) opts: &'a PrepOptions,
    /// xml2rfc's `options.rfc`: whether the document is an RFC (has a number)
    pub(crate) rfc: bool,
    pub(crate) rfcnumber: Option<String>,
    pub(crate) prepped: bool,
    /// The document date
    pub(crate) date: Date,
    pub(crate) seen_slugs: HashSet<String>,
    pub(crate) refname: HashMap<String, String>,
    ol_counts: HashMap<Option<String>, i64>,
    pub(crate) boilerplate_section_number: u32,
    pub(crate) toc_section_number: u32,
    pub(crate) note_number: u32,
    pub(crate) middle_section_number: Vec<u32>,
    pub(crate) table_number: u32,
    pub(crate) figure_number: u32,
    pub(crate) unicode_number: u32,
    pub(crate) references_number: Vec<u32>,
    pub(crate) back_section_number: Vec<u32>,
    pub(crate) iref_number: u32,
    pub(crate) prev_section_level: usize,
    pub(crate) prev_references_level: usize,
    pub(crate) index_entries: Vec<IndexEntry>,
}

impl<'a> Prep<'a> {
    fn new(opts: &'a PrepOptions, rfc: &Rfc) -> Self {
        let root: &dyn Node = rfc;
        Self {
            opts,
            rfc: root.attr("number").filter(|n| !n.is_empty()).is_some(),
            rfcnumber: root.attr("number").map(str::to_owned),
            prepped: root.has_attr("prepTime"),
            date: opts.today,
            seen_slugs: HashSet::new(),
            refname: refname_mapping(root),
            ol_counts: HashMap::new(),
            boilerplate_section_number: 0,
            toc_section_number: 0,
            note_number: 0,
            middle_section_number: vec![0],
            table_number: 0,
            figure_number: 0,
            unicode_number: 0,
            references_number: vec![0],
            back_section_number: vec![0],
            iref_number: 0,
            prev_section_level: 0,
            prev_references_level: 0,
            index_entries: Vec::new(),
        }
    }

    pub(crate) fn set_pn(node: &mut dyn Node, value: String) {
        if !node.has_attr("pn") {
            node.set_attr("pn", value);
        }
    }

    /// Run the preptool's passes
    ///
    /// They run in the order of the preptool's `selectors` list. Each pass works on the elements a
    /// selector matched *before* the pass started, so where a pass inserts elements it takes care
    /// not to visit them.
    fn run(&mut self, rfc: &mut Rfc) -> Result<(), PrepError> {
        let root: &mut dyn Node = rfc;
        // PIs before the root element stay outside the document for xml2rfc
        remove_prolog_pis(root);
        remove_pis(root, &["v3xml2rfc"]);
        self.check_attribute_values(root)?;
        normalize_text_items(root);
        root.set_attr("version", "3");
        self.front_insert_date(root)?;
        if !root.has_attr("prepTime") {
            let d = self.opts.today;
            let time = format!("{:04}-{:02}-{:02}T00:00:00", d.year, d.month, d.day);
            root.set_attr("prepTime", time);
        }
        self.ol_groups(root);
        insert_attribute_defaults(root, true);
        walk(root, &mut super::v2v3::relrefs);
        sections_toc(root);
        remove_in_rfc_warnings(root, self.rfc);
        walk(root, &mut yes_no);
        front_date(root);
        walk(root, &mut ascii);
        authors(root);
        walk(root, &mut |node| {
            if node.is_element() && node.tag() != "svg" && node.has_attr("title") {
                title_to_name(node);
            }
        });
        walk(root, &mut keep_with_previous);
        self.front_insert_boilerplate(root);
        check_series_and_submission_type(root);
        self.boilerplate_sections(root)?;
        self.reference_targets(root);
        walk(root, &mut |node| {
            if node.tag() == "reference" {
                sort_series_info(node);
            }
        });
        self.slugify_names(root);
        self.sort_references(root);
        self.derived_anchors(root);
        insert_attribute_defaults(root, false);
        self.numbering(root);
        self.artwork(root)?;
        self.insert_index(root);
        self.xrefs(root)?;
        self.insert_author_address(root);
        self.insert_toc(root);
        if self.rfc {
            self.rfc_removals(root);
        }
        let scripts = scripts(&root.itertext().join(" "));
        root.set_attr("scripts", scripts);
        pretty_print(root);
        Ok(())
    }

    /// The numbering passes: `pn` attributes and the counters of ordered lists
    ///
    /// `pn` attributes go on sections, paragraphs, figures, tables, index entries and `<u>`.
    pub(crate) fn numbering(&mut self, root: &mut dyn Node) {
        let mut anc = Vec::new();
        let has = |anc: &[Anc], tag: &str| anc.iter().any(|a| a.tag == tag);

        // `.//boilerplate//section`
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() == "section" && has(anc, "boilerplate") {
                self.boilerplate_section_number += 1;
                let pn = format!("section-boilerplate.{}", self.boilerplate_section_number);
                Prep::set_pn(node, pn);
            }
        });
        // `./front//abstract`
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() == "abstract" && anc.get(1).is_some_and(|a| a.tag == "front") {
                Prep::set_pn(node, "section-abstract".to_owned());
            }
        });
        // `.//front//note`
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() == "note" && has(anc, "front") {
                self.note_number += 1;
                Prep::set_pn(node, format!("section-note.{}", self.note_number));
            }
        });
        // `.//middle//section`
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() == "section" && has(anc, "middle") {
                let level = anc.iter().filter(|a| a.tag == "section").count();
                let numbers = bump(
                    &mut self.middle_section_number,
                    level,
                    self.prev_section_level,
                );
                Prep::set_pn(node, format!("section-{}", join(numbers)));
                self.prev_section_level = level;
                self.references_number[0] = self.middle_section_number[0];
            }
        });
        walk_ctx(root, &mut anc, &mut |node, _| {
            if node.tag() == "table" {
                self.table_number += 1;
                Prep::set_pn(node, format!("table-{}", self.table_number));
            }
        });
        walk_ctx(root, &mut anc, &mut |node, _| {
            if node.tag() == "figure" {
                self.figure_number += 1;
                Prep::set_pn(node, format!("figure-{}", self.figure_number));
            }
        });
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() == "references" {
                let level = anc.iter().filter(|a| a.tag == "references").count();
                let numbers = bump(
                    &mut self.references_number,
                    level,
                    self.prev_references_level,
                );
                Prep::set_pn(node, format!("section-{}", join(numbers)));
                self.prev_references_level = level;
            }
        });
        // `.//back//section`
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() == "section" && has(anc, "back") {
                let level = anc.iter().filter(|a| a.tag == "section").count();
                self.back_section_add_number(node, level);
            }
        });

        paragraph_add_numbers(root);
        self.irefs(root);

        walk_ctx(root, &mut anc, &mut |node, _| {
            if node.tag() == "u" {
                self.unicode_number += 1;
                Prep::set_pn(node, format!("u-{}", self.unicode_number));
            }
        });

        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() == "ol" {
                ol_add_counter(node, anc);
            }
        });
    }

    pub(crate) fn back_section_add_number(&mut self, node: &mut dyn Node, level: usize) {
        let numbers = bump(
            &mut self.back_section_number,
            level,
            self.prev_section_level,
        )
        .to_vec();
        let mut parts = numbers.iter().map(u32::to_string).collect::<Vec<_>>();
        parts[0] = char::from_u32(0x60 + numbers[0]).unwrap_or('?').to_string();
        Prep::set_pn(node, format!("section-appendix.{}", parts.join(".")));
        self.prev_section_level = level;
    }

    /// `back_insert_index()`
    pub(crate) fn insert_index(&mut self, root: &mut dyn Node) {
        let include = root.attr("indexInclude") == Some("true");
        let Some(back) = root.find_mut("back") else {
            return;
        };
        let exists = back.find_all("section").iter().any(|s| {
            s.find_all("t")
                .iter()
                .any(|t| t.attr("anchor") == Some("rfc.index.index"))
        });
        if exists || self.index_entries.is_empty() || !include {
            return;
        }

        let mut seen = HashSet::new();
        let mut entries = self
            .index_entries
            .iter()
            .filter(|e| seen.insert((e.item.clone(), e.anchor.clone())))
            .cloned()
            .collect::<Vec<_>>();
        self.index_entries = entries.clone();

        let mut index = element("section", &[("numbered", "false"), ("toc", "include")]);
        let mut name = text_element("name", &[], "Index");
        let slug = slugify_name("name-Index", &mut self.seen_slugs);
        name.node_mut().set_attr("slugifiedName", slug);
        append(index.node_mut(), name);

        let mut index_index = element("t", &[("anchor", "rfc.index.index")]);
        set_text(index_index.node_mut(), Some(format!("\n{}", " ".repeat(8))));

        entries.sort_by_key(|i| format!("{}~{}", i.item, i.sub.as_deref().unwrap_or_default()));
        let mut letters = Vec::<String>::new();
        for entry in &entries {
            let letter = entry.letter();
            if !letters.contains(&letter) {
                letters.push(letter);
            }
        }
        letters.sort_by(|a, b| {
            let alnum = |s: &str| s.chars().all(char::is_alphanumeric);
            (alnum(a), a).cmp(&(alnum(b), b))
        });

        for letter in &letters {
            let xref = mkxref(
                Some(letter),
                &[("target", &letter_anchor(letter)), ("format", "none")],
            );
            Lx::edit(index_index.node_mut(), |lx| {
                lx.children.push(Child {
                    el: xref,
                    tail: Some("\n".to_owned()),
                })
            });
        }
        append(index.node_mut(), index_index);

        let mut index_ul = element("ul", &[("empty", "true"), ("spacing", "normal")]);
        for letter in &letters {
            let letter_entries = entries
                .iter()
                .filter(|e| e.letter() == *letter)
                .cloned()
                .collect::<Vec<_>>();
            append(index_ul.node_mut(), letter_li(letter, &letter_entries));
        }
        append(index.node_mut(), index_ul);

        let node = index.node_mut();
        self.back_section_add_number(node, 0);
        paragraph_add_numbers(node);
        append(back, index);
    }

    /// Process `<xref>` elements: `derivedContent` and `derivedLink`
    pub(crate) fn xrefs(&mut self, root: &mut dyn Node) -> Result<(), PrepError> {
        let targets = Targets::build(root);
        let mut result = Ok(());
        let mut anc = Vec::new();
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() == "xref" && result.is_ok() {
                let parent_pn = anc.last().and_then(|a| a.pn.as_deref()).unwrap_or_default();
                result = self.element_xref(node, parent_pn.starts_with("section-toc"), &targets);
            }
        });
        result
    }

    /// `back_insert_author_address()`
    pub(crate) fn insert_author_address(&mut self, root: &mut dyn Node) {
        if self.prepped {
            return;
        }
        let exists = root.find("back").is_some_and(|b| {
            b.find_all("section")
                .iter()
                .any(|s| s.attr("anchor") == Some("authors-addresses"))
        });
        if exists || root.find("back").is_none() {
            return;
        }

        let mut copies = Vec::new();
        let mut authors = 0;
        if let Some(front) = root.find_mut("front") {
            Lx::edit(front, |lx| {
                for c in &mut lx.children {
                    let is_author = c.tag() == "author";
                    if !is_author && c.el.node().downcast_ref::<Pi>().is_none() {
                        continue;
                    }
                    if is_author && c.node().attr("role") != Some("contributor") {
                        authors += 1;
                    }
                    copies.push(c.clone());
                    c.node_mut().del_attr("anchor");
                }
            });
        }

        let mut s = element(
            "section",
            &[
                ("toc", "include"),
                ("numbered", "false"),
                ("anchor", "authors-addresses"),
            ],
        );
        let title = match authors > 1 {
            true => "Authors' Addresses",
            false => "Author's Address",
        };
        let mut name = text_element("name", &[], title);
        let slug = slugify_name(&format!("name-{title}"), &mut self.seen_slugs);
        name.node_mut().set_attr("slugifiedName", slug);
        Lx::edit(s.node_mut(), |lx| {
            lx.children.push(Child::new(name));
            lx.children.extend(copies);
        });

        let node = s.node_mut();
        self.back_section_add_number(node, 0);
        paragraph_add_numbers(node);
        append(root.find_mut("back").unwrap(), s);
    }

    /// `toc_insert_table_of_contents()`
    pub(crate) fn insert_toc(&mut self, root: &mut dyn Node) {
        if self.prepped && self.rfcnumber.is_some() {
            return;
        }
        if root.attr("tocInclude") != Some("true") {
            return;
        }
        let refs_numbered = refs_numbered(root);

        let mut toc = element(
            "section",
            &[("numbered", "false"), ("toc", "exclude"), ("anchor", "toc")],
        );
        let mut name = text_element("name", &[], "Table of Contents");
        let slug = slugify_name("name-Table of Contents", &mut self.seen_slugs);
        name.node_mut().set_attr("slugifiedName", slug);
        append(toc.node_mut(), name);

        let mut builder = TocBuilder {
            prep: self,
            keep_lines: 3,
            refs_numbered,
        };
        let entries = builder.entries(root);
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
            lx.children.extend(entries.into_iter().map(Child::new))
        });
        append(toc.node_mut(), ul);

        let node = toc.node_mut();
        self.toc_section_add_number(node);
        paragraph_add_numbers(node);
        if let Some(t) = root.find_mut("front").and_then(|f| f.find_mut("toc")) {
            append(t, toc);
        }
    }

    pub(crate) fn toc_section_add_number(&mut self, node: &mut dyn Node) {
        self.toc_section_number += 1;
        Prep::set_pn(node, format!("section-toc.{}", self.toc_section_number));
    }

    /// `check_attribute_values()`
    fn check_attribute_values(&mut self, root: &mut dyn Node) -> Result<(), PrepError> {
        walk(root, &mut |node| {
            if !node.is_element() {
                return;
            }
            if let Some(svg) = node.downcast_mut::<Svg>() {
                for attr in &mut svg.attrs {
                    let stripped = py_strip(&attr.value);
                    if stripped.len() != attr.value.len() {
                        attr.value = stripped.to_owned();
                    }
                }
                return;
            }
            let tag = node.tag().to_owned();
            for name in node.attr_names() {
                if matches!(
                    (tag.as_str(), *name),
                    ("u", "format") | ("iref", "item" | "subitem")
                ) {
                    continue;
                }
                if let Some(Some(value)) = node.attr_slot(name) {
                    let stripped = py_strip(value);
                    if stripped.len() != value.len() {
                        *value = stripped.to_owned();
                    }
                }
            }
        });
        yes_no(root);

        // Consensus
        let stream = root.attr("submissionType").map(str::to_owned);
        let category = root.attr("category").map(str::to_owned);
        let consensus = root.attr("consensus").map(str::to_owned);
        let has_workgroup = root
            .find("front")
            .is_some_and(|f| f.find("workgroup").is_some());
        let streams = boilerplate::RFC_STATUS_OF_MEMO;
        let stream = match stream {
            Some(s) if streams.iter().any(|st| st.stream == s) => s,
            _ => "IETF".to_owned(),
        };
        let category = category.unwrap_or_default();
        let values = streams
            .iter()
            .filter(|s| s.stream == stream && s.category == category)
            .map(|s| s.consensus)
            .collect::<Vec<_>>();
        if values.is_empty() {
            die!("Expected a valid category for submissionType='{stream}', but found '{category}'");
        }
        let mut consensus = if (stream == "IRTF" && !has_workgroup)
            || stream == "independent"
            || stream == "editorial"
        {
            "n/a".to_owned()
        } else if let Some(consensus) = consensus {
            consensus
        } else if values.len() > 1 {
            "false".to_owned()
        } else {
            values[0].to_owned()
        };
        if !values.contains(&consensus.as_str()) {
            if !values.contains(&"false") {
                die!("No valid consensus setting available.");
            }
            consensus = "false".to_owned();
        }
        if consensus == "true" || consensus == "false" {
            root.set_attr("consensus", consensus);
        }
        Ok(())
    }

    /// `front_insert_date()`: complete (or insert) the document date
    fn front_insert_date(&mut self, root: &mut dyn Node) -> Result<(), PrepError> {
        let today = self.opts.today;
        let Some(front) = root.find_mut("front") else {
            return Ok(());
        };
        let date = Lx::edit(front, |lx| -> Result<Date, PrepError> {
            match lx.position("date") {
                Some(i) => {
                    let d = lx.children[i].node();
                    let mut year = d.attr("year").filter(|y| !y.is_empty()).map(str::to_owned);
                    let mut month = d.attr("month").filter(|m| !m.is_empty()).map(str::to_owned);
                    let mut day = d.attr("day").filter(|d| !d.is_empty()).map(str::to_owned);
                    if let Some(m) = &month
                        && !is_digits(m)
                    {
                        month = Some(normalize_month(m));
                    }
                    let year = year.get_or_insert_with(|| today.year.to_string()).clone();
                    if month.is_none() {
                        month = Some(format!("{:02}", today.month));
                        day = Some(format!("{:02}", today.day));
                    }
                    let month = month.unwrap();
                    let parse = |s: &str| s.parse::<i64>().ok();
                    let date = match (
                        parse(&year),
                        parse(&month),
                        parse(day.as_deref().unwrap_or("1")),
                    ) {
                        (Some(y), Some(m), Some(d)) => Date::new(y as i32, m as u32, d as u32),
                        _ => die!(
                            "<date> {year}-{month}-{} is invalid",
                            day.as_deref().unwrap_or("01")
                        ),
                    };
                    if !date.valid() {
                        die!(
                            "<date> {year}-{month}-{} is invalid",
                            day.as_deref().unwrap_or("01")
                        );
                    }
                    let mut n = element("date", &[("year", &year), ("month", &month)]);
                    if let Some(day) = &day {
                        n.node_mut().set_attr("day", day.as_str());
                    }
                    // lxml's replace() drops the old element's tail
                    lx.children[i] = Child::new(n);
                    Ok(date)
                }
                None => {
                    let pos = lx
                        .children
                        .iter()
                        .rposition(|c| matches!(c.tag(), "title" | "seriesInfo" | "author"))
                        .map_or(0, |i| i + 1);
                    let (y, m, d) = (
                        today.year.to_string(),
                        format!("{:02}", today.month),
                        format!("{:02}", today.day),
                    );
                    let el = element("date", &[("year", &y), ("month", &m), ("day", &d)]);
                    lx.children.insert(pos, Child::new(el));
                    Ok(today)
                }
            }
        })?;
        self.date = date;
        Ok(())
    }

    /// `attribute_ol_group()`
    fn ol_groups(&mut self, root: &mut dyn Node) {
        walk(root, &mut |node| {
            if node.tag() != "ol" || !node.has_attr("group") {
                return;
            }
            let group = node.attr("group").map(str::to_owned);
            let mut start = node
                .attr("start")
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if start.as_deref().is_some_and(|s| !is_digits(s)) {
                start = Some("1".to_owned());
            }
            let count = self.ol_counts.entry(group.clone()).or_insert(1);
            match start {
                None => node.set_attr("start", count.to_string()),
                Some(s) => *count = s.parse().unwrap_or(1),
            }
            let items = node
                .child_nodes()
                .iter()
                .filter(|c| c.tag() == "li")
                .count() as i64;
            *self.ol_counts.get_mut(&group).unwrap() += items;
        });
    }

    /// `front_insert_boilerplate()` and `front_insert_toc()`
    fn front_insert_boilerplate(&mut self, root: &mut dyn Node) {
        let ipr_none = root.attr("ipr") == Some("none");
        let clear = self.rfcnumber.is_none();
        let Some(front) = root.find_mut("front") else {
            return;
        };
        for tag in ["boilerplate", "toc"] {
            if tag == "boilerplate" && ipr_none {
                continue;
            }
            Lx::edit(front, |lx| match lx.position(tag) {
                // Liberal mode
                Some(i) if clear => Lx::edit(lx.children[i].node_mut(), |old| {
                    old.children.retain(|c| !c.node().is_element())
                }),
                Some(_) => {}
                None => lx.children.push(Child::new(element(tag, &[]))),
            });
        }
    }

    /// The `<boilerplate>` content: "Status of This Memo" and "Copyright Notice"
    fn boilerplate_sections(&mut self, root: &mut dyn Node) -> Result<(), PrepError> {
        let mut status = None;
        let mut copyright = None;
        if !(self.prepped && self.rfcnumber.is_some()) && root.attr("ipr") != Some("none") {
            status = Some(self.status_of_memo(root)?);
            copyright = Some(self.copyright_notice(root)?);
        }

        let Some(bp) = root
            .find_mut("front")
            .and_then(|f| f.find_mut("boilerplate"))
        else {
            return Ok(());
        };
        for (name, section) in [
            ("Status of This Memo", status),
            ("Copyright Notice", copyright),
        ] {
            let Some(section) = section else { continue };
            let existing = bp.find_all("section").iter().any(|s| {
                s.find_all("name")
                    .iter()
                    .any(|n| text(*n).as_deref() == Some(name))
            });
            if !existing {
                append(bp, section);
            }
        }

        // `.//boilerplate//section`
        walk(bp, &mut |node| {
            if node.tag() == "section" {
                node.set_attr("toc", "exclude");
            }
        });
        Ok(())
    }

    fn scheme(&self) -> &'static str {
        match self.date < Date::new(2017, 8, 21) {
            true => "http",
            false => "https",
        }
    }

    fn status_of_memo(&mut self, root: &dyn Node) -> Result<AnyElement, PrepError> {
        let mut section = element(
            "section",
            &[
                ("numbered", "false"),
                ("toc", "exclude"),
                ("anchor", "status-of-memo"),
            ],
        );
        append(
            section.node_mut(),
            text_element("name", &[], "Status of This Memo"),
        );

        let mut fields = vec![("scheme", self.scheme().to_owned())];
        let paras: &[&str] = if self.rfc {
            let stream = root.attr("submissionType").unwrap_or_default();
            let category = root.attr("category").unwrap_or_default();
            let mut consensus = root.attr("consensus").unwrap_or_default();
            let workgroup = root.find("front").and_then(|f| f.find("workgroup"));
            fields.push(("rfc_number", self.rfcnumber.clone().unwrap_or_default()));
            if let Some(group) = workgroup.and_then(text).filter(|g| !g.is_empty()) {
                fields.push(("group_name", group));
            }
            if (stream == "IRTF" && workgroup.is_none())
                || stream == "independent"
                || stream == "editorial"
            {
                consensus = "n/a";
            }
            match boilerplate::RFC_STATUS_OF_MEMO
                .iter()
                .find(|s| s.stream == stream && s.category == category && s.consensus == consensus)
            {
                Some(status) => status.paragraphs,
                None => die!(
                    "Unexpected attribute combination: <rfc submissionType=\"{stream}\" category=\"{category}\" consensus=\"{consensus}\">"
                ),
            }
        } else {
            let front = root.find("front");
            let date = front.and_then(|f| f.find("date"));
            let attr = |name| date.and_then(|d| d.attr(name));
            let date = PartialDate::extract(attr("year"), attr("month"), attr("day"), self.date);
            let Some(exp) = date.expiry(self.date) else {
                die!("Could not compute the expiry date");
            };
            let text = PartialDate::from(exp).format(self.opts.legacy_date_format);
            fields.push(("expiration_date", text));
            boilerplate::DRAFT_STATUS_OF_MEMO
        };

        let fields = fields
            .iter()
            .map(|(k, v)| (*k, v.as_str()))
            .collect::<Vec<_>>();
        for para in paras {
            let para = match py_format(para, &fields) {
                Ok(para) => para,
                Err(key) => die!(
                    "Expected to have a value for '{key}' when expanding the \"Status of This Memo\" boilerplate, but found none."
                ),
            };
            append(section.node_mut(), parse_t(py_strip(&para))?);
        }
        Ok(section)
    }

    fn copyright_notice(&mut self, root: &dyn Node) -> Result<AnyElement, PrepError> {
        let ipr = root.attr("ipr").unwrap_or_default().to_lowercase();
        let subtype = root.attr("submissionType").unwrap_or_default();
        if ipr.is_empty() {
            die!("Missing ipr attribute on <rfc> element.");
        }
        if !ipr.ends_with("trust200902") {
            die!("Unknown ipr attribute: {ipr}");
        }
        let (tlp, stream) = if self.date < Date::new(2009, 2, 15) {
            die!("Cannot insert copyright statements earlier than TLP2.0, effective 2009-02-15");
        } else if self.date < Date::new(2009, 9, 12) {
            ("2.0", "n/a")
        } else if self.date < Date::new(2009, 12, 28) {
            ("3.0", "n/a")
        } else {
            ("5.0", if subtype == "IETF" { "IETF" } else { "alt" })
        };

        let mut section = element(
            "section",
            &[
                ("numbered", "false"),
                ("toc", "exclude"),
                ("anchor", "copyright"),
            ],
        );
        append(
            section.node_mut(),
            text_element("name", &[], "Copyright Notice"),
        );

        let lookup = |key: &str| {
            boilerplate::TLP
                .iter()
                .find(|t| t.version == tlp && t.key == key)
                .map_or(&[][..], |t| t.paragraphs)
        };
        let mut paras = lookup(stream).to_vec();
        if ipr.starts_with("nomodification") {
            paras.extend(lookup("noModification"));
        } else if ipr.starts_with("noderivatives") {
            paras.extend(lookup("noDerivatives"));
        } else if ipr.starts_with("pre5378") {
            paras.extend(lookup("pre5378"));
        }

        let year = self.date.year.to_string();
        let fields = [("year", year.as_str()), ("scheme", self.scheme())];
        for para in paras {
            let para = py_format(para, &fields).map_err(|k| PrepError(format!("missing {k}")))?;
            append(section.node_mut(), parse_t(py_strip(&para))?);
        }
        Ok(section)
    }

    /// Insert targets of references, and "work in progress" annotations
    ///
    /// These are xml2rfc's `reference_insert_target()`, `referencegroup_insert_target()` and
    /// `reference_insert_work_in_progress()`.
    fn reference_targets(&mut self, root: &mut dyn Node) {
        let join = |base: &str, rest: &str| match base.ends_with('/') || base.is_empty() {
            true => format!("{base}{rest}"),
            false => format!("{base}/{rest}"),
        };
        let datatracker = self.opts.id_base_url.split('/').nth(2) == Some("datatracker.ietf.org");
        let reference = [
            ("RFC", join(&self.opts.rfc_base_url, "rfc{value}")),
            (
                "Internet-Draft",
                join(
                    &self.opts.id_base_url,
                    if datatracker {
                        "{value}"
                    } else {
                        "{value}.txt"
                    },
                ),
            ),
            ("DOI", join(&self.opts.doi_base_url, "{value}")),
        ];
        let group = [
            ("BCP", join(&self.opts.info_base_url, "bcp{value}")),
            ("STD", join(&self.opts.info_base_url, "std{value}")),
            ("FYI", join(&self.opts.info_base_url, "fyi{value}")),
        ];

        let targets = |node: &mut dyn Node, patterns: &[(&str, String)]| {
            if node.attr("target").is_some_and(|t| !t.is_empty()) {
                return;
            }
            let mut found = None;
            node.walk(&mut |c| {
                if found.is_some() || c.tag() != "seriesInfo" {
                    return;
                }
                let name = c.attr("name").unwrap_or_default();
                if let Some((_, pattern)) = patterns.iter().find(|(n, _)| *n == name)
                    && let Some(value) = c.attr("value").filter(|v| !v.is_empty())
                {
                    found = Some(pattern.replace("{value}", value));
                }
            });
            if let Some(target) = found {
                node.set_attr("target", target);
            }
        };

        // All <reference> elements first, then all <referencegroup> elements
        walk(root, &mut |node| {
            if node.tag() == "reference" {
                targets(node, &reference);
            }
        });
        walk(root, &mut |node| {
            if node.tag() == "referencegroup" {
                targets(node, &group);
            }
        });

        if self.opts.id_is_work_in_progress {
            walk(root, &mut |node| {
                if node.tag() != "reference" {
                    return;
                }
                let mut drafts = 0;
                node.walk(&mut |c| {
                    if c.tag() == "seriesInfo" && c.attr("name") == Some("Internet-Draft") {
                        drafts += 1;
                    }
                });
                for _ in 0..drafts {
                    let mut wip = false;
                    node.walk(&mut |c| {
                        if c.tag() == "refcontent" && text(c).as_deref() == Some("Work in Progress")
                        {
                            wip = true;
                        }
                    });
                    if !wip {
                        append(node, text_element("refcontent", &[], "Work in Progress"));
                    }
                }
            });
        }
    }

    /// `name_insert_slugified_name()`
    fn slugify_names(&mut self, root: &mut dyn Node) {
        walk(root, &mut |node| {
            if node.tag() != "name" {
                return;
            }
            let text = node.itertext().join(" ");
            if !text.is_empty() {
                let slug = slugify_name(&format!("name-{text}"), &mut self.seen_slugs);
                node.set_attr("slugifiedName", slug);
            }
        });
    }

    /// `references_sort()`
    fn sort_references(&mut self, root: &mut dyn Node) {
        let sort = root.attr("sortRefs").unwrap_or("true") == "true"
            && root.attr("symRefs").unwrap_or("true") == "true";
        if !sort {
            return;
        }
        let refname = &self.refname;
        walk(root, &mut |node| {
            if node.tag() != "references" {
                return;
            }
            Lx::edit(node, |lx| {
                let mut refs = Vec::new();
                let mut groups = Vec::new();
                let mut rest = Vec::new();
                for child in lx.children.drain(..) {
                    match child.tag() {
                        "reference" => refs.push(child),
                        "referencegroup" => groups.push(child),
                        _ => rest.push(child),
                    }
                }
                refs.extend(groups);
                let key = |c: &Child| {
                    let anchor = c.node().attr("anchor").unwrap_or_default();
                    refname
                        .get(anchor)
                        .map_or_else(String::new, |r| r.to_uppercase())
                };
                refs.sort_by(|a, b| natural_cmp(&key(a), &key(b)));
                lx.children = rest;
                if let Some(last) = lx.children.last_mut() {
                    last.tail = Some(String::new());
                }
                lx.children.extend(refs);
            });
        });
    }

    /// `references_add_derived_anchor()`
    fn derived_anchors(&mut self, root: &mut dyn Node) {
        let refname = &self.refname;
        walk(root, &mut |node| {
            if node.tag() != "references" {
                return;
            }
            for c in node.child_nodes_mut() {
                if matches!(c.tag(), "reference" | "referencegroup") {
                    let anchor = c.attr("anchor").unwrap_or_default();
                    if let Some(name) = refname.get(anchor).cloned() {
                        c.set_attr("derivedAnchor", name);
                    }
                }
            }
        });
    }

    /// `element_artset()`, `element_artwork()` and `element_sourcecode()`
    fn artwork(&mut self, root: &mut dyn Node) -> Result<(), PrepError> {
        walk(root, &mut |node| {
            if node.tag() != "artset" {
                return;
            }
            let mut anchors = node
                .find_all("artwork")
                .iter()
                .filter_map(|a| a.attr("anchor").map(str::to_owned))
                .collect::<Vec<_>>();
            if anchors.is_empty() {
                return;
            }
            anchors.sort();
            if node.attr("anchor").is_none_or(str::is_empty) {
                node.set_attr("anchor", anchors[0].clone());
            }
            for c in node.child_nodes_mut() {
                if c.tag() == "artwork" {
                    c.del_attr("anchor");
                }
            }
        });

        let mut result = Ok(());
        walk(root, &mut |node| {
            if result.is_err() {
                return;
            }
            match node.tag() {
                "artwork" => result = self.element_artwork(node),
                "sourcecode" => result = self.element_sourcecode(node),
                _ => {}
            }
        });
        result
    }

    fn resolve_src(&self, src: &str) -> Result<(String, PathBuf), PrepError> {
        let (scheme, path) = match src.split_once(':') {
            Some((scheme, rest)) if scheme.len() > 1 && !scheme.contains('/') => (
                scheme.to_lowercase(),
                rest.trim_start_matches("//").to_owned(),
            ),
            _ => ("file".to_owned(), src.to_owned()),
        };
        if scheme != "file" {
            die!("Only file: sources are supported, found '{src}'");
        }
        let dir = self.opts.source_dir.clone().unwrap_or_default();
        let dir = absolute(&dir).unwrap_or(dir);
        let path = normalize_path(&dir.join(path));
        Ok((format!("file://{}", path.display()), path))
    }

    fn element_artwork(&mut self, node: &mut dyn Node) -> Result<(), PrepError> {
        let src = py_strip(node.attr("src").unwrap_or_default()).to_owned();
        if !src.is_empty() {
            let (resolved, path) = self.resolve_src(&src)?;
            if resolved != src {
                node.set_attr("originalSrc", src.clone());
            }
            node.set_attr("src", resolved);
            let data = read_to_string(&path)
                .map_err(|e| PrepError(format!("reading {}: {e}", path.display())))?;
            match node.attr("type") {
                None => {}
                Some("svg") => {
                    let mut svg = Svg::parse(&data)
                        .map_err(|e| PrepError(format!("parsing {}: {e}", path.display())))?;
                    node.del_attr("src");
                    // xml2rfc looks for existing descriptions with an XPath that can't match
                    // anything in the SVG namespace, so it always inserts one
                    if let Some(alt) = node
                        .attr("alt")
                        .filter(|a| !a.is_empty())
                        .map(str::to_owned)
                    {
                        svg.insert_desc(&alt);
                        node.del_attr("alt");
                    }
                    Lx::edit(node, |lx| {
                        if !blank(&lx.text) {
                            lx.text = None;
                        }
                        lx.children.push(Child::new(svg));
                    });
                }
                Some("binary-art") => {
                    die!(
                        "Won't guess media-type of file '{src}', please use the data: scheme instead."
                    )
                }
                Some(_) => {
                    set_text(node, Some(data));
                    node.del_attr("src");
                }
            }
        }
        if node.attr("type") == Some("ascii-art") {
            normalize_whitespace(node);
        }
        Ok(())
    }

    fn element_sourcecode(&mut self, node: &mut dyn Node) -> Result<(), PrepError> {
        let src = py_strip(node.attr("src").unwrap_or_default()).to_owned();
        if !src.is_empty() {
            let (resolved, path) = self.resolve_src(&src)?;
            if resolved != src {
                node.set_attr("originalSrc", src);
            }
            let data = read_to_string(&path)
                .map_err(|e| PrepError(format!("reading {}: {e}", path.display())))?;
            set_text(node, Some(data));
            node.del_attr("src");
        }
        normalize_whitespace(node);
        Ok(())
    }

    /// The removals that only happen for RFCs
    fn rfc_removals(&mut self, root: &mut dyn Node) {
        // `.//*[@removeInRFC="true"]`: lxml's remove(), dropping the tail
        walk(root, &mut |node| {
            if node
                .child_nodes()
                .iter()
                .any(|c| c.attr("removeInRFC") == Some("true"))
            {
                Lx::edit(node, |lx| {
                    lx.children
                        .retain(|c| c.node().attr("removeInRFC") != Some("true"))
                });
            }
        });
        // `.//cref`: removed, keeping the tail
        remove_keep_tail(root, &|c| c.tag() == "cref");
        // `.//link[@rel="alternate"]`
        walk(root, &mut |node| {
            if node
                .child_nodes()
                .iter()
                .any(|c| c.tag() == "link" && c.attr("rel") == Some("alternate"))
            {
                Lx::edit(node, |lx| {
                    lx.children.retain(|c| {
                        !(c.tag() == "link" && c.node().attr("rel") == Some("alternate"))
                    })
                });
            }
        });
        self.check_links_required(root);
        remove_keep_tail(root, &|c| c.tag() == "#comment");
        walk(root, &mut |node| {
            node.del_attr("xml:base");
            node.del_attr("originalSrc");
        });
    }

    fn check_links_required(&mut self, root: &mut dyn Node) {
        let number = self.rfcnumber.clone().unwrap_or_default();
        let doc_name = root.attr("docName").map(str::to_owned);
        let mut links = Vec::new();
        root.walk(&mut |n| {
            if n.tag() == "link" {
                links.push((
                    n.attr("rel").map(str::to_owned),
                    n.attr("href").map(str::to_owned),
                ));
            }
        });
        let item = "urn:issn:2070-1721";
        let doi = format!("https://dx.doi.org/10.17487/rfc{number}");
        let has = |rel: Option<&str>, href: Option<&str>| {
            links.iter().any(|(r, h)| {
                rel.is_none_or(|rel| r.as_deref() == Some(rel))
                    && href.is_none_or(|href| h.as_deref() == Some(href))
            })
        };
        let mut insert = Vec::new();
        if !has(Some("item"), Some(item)) {
            insert.push(element("link", &[("href", item), ("rel", "alternate")]));
        }
        if !has(None, Some(&doi)) {
            insert.push(element("link", &[("href", &doi), ("rel", "alternate")]));
        }
        if !has(Some("prev"), None)
            && let Some(name) = doc_name
        {
            let href = format!("https://datatracker.ietf.org/doc/{name}");
            insert.push(element("link", &[("rel", "prev"), ("href", &href)]));
        }
        Lx::edit(root, |lx| {
            for link in insert {
                lx.children.insert(0, Child::new(link));
            }
        });
    }

    /// `iref_add_number()`
    fn irefs(&mut self, root: &mut dyn Node) {
        let mut anc = Vec::new();
        walk_ctx(root, &mut anc, &mut |node, anc| {
            if node.tag() != "iref" {
                return;
            }
            let item = node.attr("item").unwrap_or_default().to_owned();
            let sub = node.attr("subitem").map(str::to_owned);
            self.iref_number += 1;
            if item.is_empty() {
                return;
            }
            let pn = match sub.as_deref().filter(|s| !s.is_empty()) {
                Some(sub) => format!("iref-{item}-{sub}-{}", self.iref_number),
                None => format!("iref-{item}-{}", self.iref_number),
            };
            let pn = slugify_name(&pn, &mut self.seen_slugs);
            Prep::set_pn(node, pn);

            // get_anchor()
            let mut found = None;
            let mut i = anc.len();
            while i > 0 {
                let mut p = i - 1;
                if anc[p].tag == "reference" && p > 0 && anc[p - 1].tag == "referencegroup" {
                    p -= 1;
                }
                let anchor = anc[p].anchor.as_deref().filter(|a| !a.is_empty());
                let anchor = anchor.or_else(|| anc[p].pn.as_deref().filter(|a| !a.is_empty()));
                if let Some(anchor) = anchor {
                    found = Some((anchor.to_owned(), anc[p].tag.clone()));
                    break;
                }
                i = p;
            }
            if let Some((anchor, anchor_tag)) = found {
                self.index_entries.push(IndexEntry {
                    item: collapse_spaces(&item),
                    sub,
                    anchor,
                    anchor_tag,
                    primary: node.attr("primary") == Some("true"),
                });
            }
        });
    }

    fn element_xref(
        &self,
        e: &mut dyn Node,
        is_toc: bool,
        targets: &Targets,
    ) -> Result<(), PrepError> {
        let section = e
            .attr("section")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut relative = e
            .attr("relative")
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let (t, content) = self.build_derived_content(e, targets)?;
        if section.is_none() && relative.is_none() {
            if !is_toc {
                e.set_attr("derivedContent", content);
            }
            return Ok(());
        }

        if relative.is_none()
            && let Some(section) = &section
            && t.series
                .iter()
                .any(|(n, _)| n == "RFC" || n == "Internet-Draft")
        {
            relative = Some(match section.starts_with(|c: char| c.is_ascii_digit()) {
                true => format!("#section-{}", title(section)),
                false => format!("#appendix-{}", title(section)),
            });
        }
        if let Some(relative) = relative {
            let mut url = t.target.clone();
            if let Some(base) = &self.opts.rfc_reference_base_url
                && let Some((_, num)) = t.series.iter().find(|(n, _)| n == "RFC")
            {
                url = Some(urljoin(base, &format!("rfc{num}")));
            }
            if let Some(base) = &self.opts.id_reference_base_url
                && let Some((_, name)) = t.series.iter().find(|(n, _)| n == "Internet-Draft")
            {
                url = Some(urljoin(base, name));
            }
            match url {
                Some(url) => e.set_attr("derivedLink", urljoin(&url, &relative)),
                None => {
                    return Err(PrepError(format!(
                        "Cannot build a href for <reference anchor='{}'> without having a target= attribute giving the URL.",
                        t.anchor.as_deref().unwrap_or_default()
                    )));
                }
            }
        }
        e.set_attr("derivedContent", content);
        Ok(())
    }

    fn build_derived_content<'t>(
        &self,
        e: &dyn Node,
        targets: &'t Targets,
    ) -> Result<(&'t Target, String), PrepError> {
        let Some(target) = e.attr("target").filter(|t| !t.is_empty()) else {
            return Err(PrepError(
                "Expected <xref> to have a target= attribute, but found none".into(),
            ));
        };
        let Some(t) = targets.find(target) else {
            return Err(PrepError(format!(
                "Found no element to match the <xref> target attribute '{target}'"
            )));
        };

        let split = || -> Result<Pn, PrepError> {
            let Some(pn) = &t.pn else {
                return Err(PrepError(format!(
                    "Expected to find a pn= attribute on <{} anchor='{}'> when processing <xref>, but found none",
                    t.tag,
                    t.anchor.as_deref().unwrap_or_default()
                )));
            };
            let Pn { kind, num, para } = Pn::split(pn);
            let kind = match is_appendix(pn) {
                true => "appendix",
                false => &kind,
            };
            Ok(Pn {
                kind: capitalize(kind),
                num: title(&num),
                para,
            })
        };

        let format = e.attr("format").unwrap_or("default");
        let tag = t.tag.as_str();
        let content = match format {
            "counter" => {
                if !matches!(
                    tag,
                    "section" | "table" | "figure" | "li" | "reference" | "references" | "t" | "dt"
                ) {
                    return Err(PrepError(format!(
                        "Using <xref> format='counter' with a <{tag}> target is not supported"
                    )));
                }
                let num = split()?.num;
                match tag {
                    "li" if t.parent_tag != "ol" => {
                        return Err(PrepError(format!(
                            "Using <xref> format='counter' with a <{}><li> target is not supported",
                            t.parent_tag
                        )));
                    }
                    "li" => t
                        .derived_counter
                        .as_deref()
                        .unwrap_or_default()
                        .trim_end_matches('.')
                        .to_owned(),
                    "reference" => e.attr("section").unwrap_or_default().to_owned(),
                    _ => num,
                }
            }
            "default" => match tag {
                "reference" | "referencegroup" => {
                    let anchor = t.anchor.clone().unwrap_or_default();
                    self.refname.get(&anchor).cloned().unwrap_or(anchor)
                }
                "t" | "ul" | "ol" | "dl" => {
                    let Pn {
                        kind: ty,
                        num,
                        para,
                    } = split()?;
                    format!(
                        "{ty} {num}, Paragraph {}",
                        para.unwrap_or_else(|| "None".into())
                    )
                }
                "li" => {
                    let Pn {
                        kind: ty,
                        num,
                        para,
                    } = split()?;
                    let para = para.unwrap_or_default();
                    let (para, item) = para.split_once('.').unwrap_or((&para, ""));
                    format!("{ty} {num}, Paragraph {para}, Item {item}")
                }
                "u" => return Err(PrepError("<xref> to <u> is not supported yet".into())),
                "author" | "contact" => t.author_name.clone().unwrap_or_default(),
                "abstract" => capitalize(tag),
                "cref" => format!("Comment {target}"),
                _ => {
                    let Pn { kind: ty, num, .. } = split()?;
                    let label = match t.numbered.as_deref() != Some("false") {
                        true => num,
                        false => format!(
                            "\"{}\"",
                            t.name
                                .clone()
                                .filter(|n| !n.is_empty())
                                .unwrap_or_else(|| target.to_owned())
                        ),
                    };
                    format!("{ty} {label}")
                }
            },
            "title" => match tag {
                "u" | "author" | "contact" => {
                    return Err(PrepError(format!(
                        "Using <xref> format='title' with a <{tag}> target is not supported"
                    )));
                }
                "reference" => t.title.clone().unwrap_or_default(),
                "abstract" => capitalize(tag),
                _ => t.name.clone().unwrap_or_else(|| target.to_owned()),
            },
            "none" => String::new(),
            _ => {
                return Err(PrepError(format!(
                    "Expected format to be one of 'default', 'title', 'counter' or 'none', but found '{format}'"
                )));
            }
        };
        Ok((t, content))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct IndexEntry {
    pub(crate) item: String,
    pub(crate) sub: Option<String>,
    pub(crate) anchor: String,
    pub(crate) anchor_tag: String,
    pub(crate) primary: bool,
}

impl IndexEntry {
    pub(super) fn letter(&self) -> String {
        self.item
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default()
    }
}

/// `get_refname_mapping()`: the label of each reference
fn refname_mapping(root: &dyn Node) -> HashMap<String, String> {
    let symrefs = root.attr("symRefs").unwrap_or("true") == "true";
    let mut anchors = Vec::new();
    let mut display = Vec::new();
    root.walk(&mut |node| {
        if node.tag() == "references" {
            for c in node.child_nodes() {
                if matches!(c.tag(), "reference" | "referencegroup") {
                    anchors.push(c.attr("anchor").unwrap_or_default().to_owned());
                }
            }
        } else if node.tag() == "displayreference" {
            let target = node.attr("target").unwrap_or_default().to_owned();
            display.push((target, node.attr("to").unwrap_or_default().to_owned()));
        }
    });

    let mut map = HashMap::new();
    for (i, anchor) in anchors.into_iter().enumerate() {
        let label = match symrefs {
            true => anchor.clone(),
            false => (i + 1).to_string(),
        };
        map.insert(anchor, label);
    }
    map.extend(display);
    map
}

/// Remove the PIs from before the root element (see [`crate::xml::mixed::Pi::prolog`])
pub(crate) fn remove_prolog_pis(root: &mut dyn Node) {
    if root
        .child_nodes()
        .iter()
        .any(|c| c.downcast_ref::<Pi>().is_some_and(|pi| pi.prolog))
    {
        Lx::edit(root, |lx| {
            let mut i = 0;
            while i < lx.children.len() {
                match lx.children[i]
                    .node()
                    .downcast_ref::<Pi>()
                    .is_some_and(|pi| pi.prolog)
                {
                    true => drop(lx.remove_keep_tail(i)),
                    false => i += 1,
                }
            }
        });
    }
}

/// `processing_instruction_removal()` for all PIs but the ones to keep
pub(crate) fn remove_pis(node: &mut dyn Node, keep: &[&str]) {
    remove_keep_tail(node, &|c| {
        c.downcast_ref::<Pi>()
            .is_some_and(|pi| !keep.contains(&pi.target.as_str()))
    });
}

/// Remove matching nodes everywhere with xml2rfc's `remove()`, which keeps their tails
pub(crate) fn remove_keep_tail(node: &mut dyn Node, pred: &dyn Fn(&dyn Node) -> bool) {
    if node.child_nodes().iter().any(|c| pred(*c)) {
        Lx::edit(node, |lx| {
            let mut i = 0;
            while i < lx.children.len() {
                match pred(lx.children[i].node()) {
                    true => drop(lx.remove_keep_tail(i)),
                    false => i += 1,
                }
            }
        });
    }
    for child in node.child_nodes_mut() {
        remove_keep_tail(child, pred);
    }
}

/// `normalize_text_items()`
fn normalize_text_items(root: &mut dyn Node) {
    const TAGS: &[&str] = &[
        "area",
        "bcp14",
        "cityarea",
        "code",
        "country",
        "date",
        "email",
        "extaddr",
        "keyword",
        "organization",
        "phone",
        "pobox",
        "postalLine",
        "sortingcode",
        "street",
        "uri",
        "workgroup",
        "region",
        "title",
    ];
    walk(root, &mut |node| {
        if !TAGS.contains(&node.tag()) || text(node).is_none_or(|t| t.is_empty()) {
            return;
        }
        Lx::edit(node, |lx| {
            let t = lx.text.as_deref().unwrap_or_default();
            lx.text = Some(normalize_spaces(t));
        });
    });
}

/// Visit all descendants (and `node`), in document order
pub(crate) fn walk(node: &mut dyn Node, f: &mut dyn FnMut(&mut dyn Node)) {
    node.walk_mut(f)
}

fn normalize_spaces(t: &str) -> String {
    let t = t.replace([' ', '\t', '\n', '\r', '\x0c', '\x0b'], " ");
    // re.sub(r'\.   +', '.  ', t)
    let mut a = String::with_capacity(t.len());
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        a.push(c);
        if c == '.' {
            let mut spaces = 0;
            while chars.peek() == Some(&' ') {
                chars.next();
                spaces += 1;
            }
            a.push_str(match spaces {
                0..=2 => &"  "[..spaces],
                _ => "  ",
            });
        }
    }
    // re.sub(r'([^.])  +', r'\1 ', t)
    let mut b = String::with_capacity(a.len());
    let chars = a.chars().collect::<Vec<_>>();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        b.push(c);
        i += 1;
        if c != '.'
            && i + 1 < chars.len() + 1
            && chars.get(i) == Some(&' ')
            && chars.get(i + 1) == Some(&' ')
        {
            while chars.get(i) == Some(&' ') {
                i += 1;
            }
            b.push(' ');
        }
    }
    py_strip(&b).to_owned()
}

/// `insert_attribute_defaults()`
///
/// This is for all elements (but the root if `!root`) whose parent and grandparent aren't
/// `<reference>`.
fn insert_attribute_defaults(root: &mut dyn Node, include_root: bool) {
    let mut anc = Vec::new();
    walk_ctx(root, &mut anc, &mut |node, anc| {
        if anc.is_empty() && !include_root {
            return;
        }
        let parent = anc.last().map(|a| a.tag.as_str());
        let grandparent = anc.len().checked_sub(2).map(|i| anc[i].tag.as_str());
        if parent == Some("reference") || grandparent == Some("reference") {
            return;
        }
        let is_rfc = node.tag() == "rfc";
        for (name, value) in node.defaults() {
            if IGNORED_DEFAULTS.contains(name) || value.is_empty() || node.has_attr(name) {
                continue;
            }
            if is_rfc && *name == "consensus" {
                continue;
            }
            node.set_attr(name, *value);
        }
    });
}

/// Visit `node` and its descendants in document order, with their ancestors (root first)
pub(crate) fn walk_ctx(
    node: &mut dyn Node,
    anc: &mut Vec<Anc>,
    f: &mut dyn FnMut(&mut dyn Node, &[Anc]),
) {
    f(node, anc);
    anc.push(Anc::of(node));
    for child in node.child_nodes_mut() {
        walk_ctx(child, anc, f);
    }
    anc.pop();
}

/// What a pass may need to know about the ancestors of the node it's visiting
#[derive(Clone, Debug)]
pub(crate) struct Anc {
    pub(crate) tag: String,
    pub(crate) anchor: Option<String>,
    pub(crate) pn: Option<String>,
    pub(crate) derived_counter: Option<String>,
}

impl Anc {
    fn of(node: &dyn Node) -> Self {
        Self {
            tag: node.tag().to_owned(),
            anchor: node.attr("anchor").map(str::to_owned),
            pn: node.attr("pn").map(str::to_owned),
            derived_counter: node.attr("derivedCounter").map(str::to_owned),
        }
    }
}

const IGNORED_DEFAULTS: &[&str] = &["keepWithNext", "keepWithPrevious", "toc", "pageno"];

/// `element_section()`: the `toc` attribute of each section
fn sections_toc(root: &mut dyn Node) {
    let toc_depth = root.attr("tocDepth").unwrap_or("3").to_owned();
    fn recurse(node: &mut dyn Node, depth: usize, toc_depth: &str) {
        let ptoc = node.attr("toc").map(str::to_owned);
        for child in node.child_nodes_mut() {
            if child.tag() == "section" {
                let depth = depth + 1;
                let mut included = false;
                child.for_each_child(&mut |c| {
                    c.walk(&mut |d| {
                        included |= d.tag() == "section" && d.attr("toc") == Some("include")
                    })
                });
                match child.attr("toc") {
                    None | Some("default") => {
                        if included {
                            child.set_attr("toc", "include");
                        } else if ptoc.as_deref() == Some("exclude") {
                            child.set_attr("toc", "exclude");
                        } else if is_digits(toc_depth) {
                            let value = match depth <= toc_depth.parse().unwrap_or(0) {
                                true => "include",
                                false => "exclude",
                            };
                            child.set_attr("toc", value);
                        }
                    }
                    _ => {}
                }
                recurse(child, depth, toc_depth);
            } else {
                recurse(child, depth, toc_depth);
            }
        }
    }
    recurse(root, 0, &toc_depth);
}

/// `attribute_note_removeinrfc_true()` and the section variant
fn remove_in_rfc_warnings(root: &mut dyn Node, rfc: bool) {
    if rfc {
        return;
    }
    walk(root, &mut |node| {
        let tag = node.tag().to_owned();
        if !matches!(tag.as_str(), "note" | "section") || node.attr("removeInRFC") != Some("true") {
            return;
        }
        let warning = format!("This {tag} is to be removed before publishing as an RFC.");
        Lx::edit(node, |lx| {
            let pos = usize::from(lx.children.first().is_some_and(|c| c.tag() == "name"));
            let top = lx.children.get(pos).filter(|c| c.tag() == "t");
            if top.is_none_or(|t| text(t.node()).as_deref() != Some(warning.as_str())) {
                lx.children
                    .insert(pos, Child::new(text_element("t", &[], &warning)));
            }
        });
    });
}

/// A new element with text content
pub(crate) fn text_element(tag: &str, attrs: &[(&str, &str)], text: &str) -> AnyElement {
    let mut el = element(tag, attrs);
    set_text(el.node_mut(), Some(text.to_owned()));
    el
}

/// The preptool's `element()`: a new element with the schema's default attributes
pub(crate) fn element(tag: &str, attrs: &[(&str, &str)]) -> AnyElement {
    let mut el = AnyElement::new(tag).unwrap_or_else(|| panic!("unknown element <{tag}>"));
    let node = el.node_mut();
    set_defaults(node);
    for (name, value) in attrs {
        node.set_attr(name, *value);
    }
    el
}

fn set_defaults(node: &mut dyn Node) {
    for (name, value) in node.defaults() {
        if !IGNORED_DEFAULTS.contains(name) && !value.is_empty() && !node.has_attr(name) {
            node.set_attr(name, *value);
        }
    }
}

/// Set lxml's `.text` of an element
pub(crate) fn set_text(node: &mut dyn Node, value: Option<String>) {
    Lx::edit(node, |lx| lx.text = value);
}

/// `element_front_date()`
fn front_date(root: &mut dyn Node) {
    if let Some(date) = root.find_mut("front").and_then(|f| f.find_mut("date"))
        && let Some(month) = date.attr("month").filter(|m| !is_digits(m))
    {
        let month = normalize_month(month);
        date.set_attr("month", month);
    }
}

/// `attribute_ascii()`
fn ascii(node: &mut dyn Node) {
    let Some(ascii) = node.attr("ascii") else {
        return;
    };
    if py_strip(&text(node).unwrap_or_default()) == py_strip(ascii) {
        node.del_attr("ascii");
    }
}

/// `element_front_author()` (for the document's authors) and `element_contact()`
fn authors(root: &mut dyn Node) {
    fn fix(node: &mut dyn Node) {
        let fullname = node.attr("fullname").filter(|n| !n.is_empty());
        let initials = node.attr("initials").filter(|n| !n.is_empty());
        let surname = node.attr("surname").filter(|n| !n.is_empty());
        if (initials.is_some() || surname.is_some()) && fullname.is_none() {
            let name = [initials, surname]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" ");
            node.set_attr("fullname", name);
        }
        for (a, aa) in [
            ("fullname", "asciiFullname"),
            ("initials", "asciiInitials"),
            ("surname", "asciiSurname"),
        ] {
            if let (Some(v), Some(av)) = (node.attr(a), node.attr(aa))
                && py_strip(v) == py_strip(av)
            {
                node.del_attr(aa);
            }
        }
    }

    if let Some(front) = root.find_mut("front") {
        for author in front.child_nodes_mut() {
            if author.tag() == "author" {
                fix(author);
            }
        }
    }
    walk(root, &mut |node| {
        if node.tag() == "contact" {
            fix(node);
        }
    });
}

/// `attribute_title()`
fn title_to_name(node: &mut dyn Node) {
    let title = node.del_attr("title");
    if node.find("name").is_some() {
        return;
    }
    if let Some(title) = title.filter(|t| !t.is_empty()) {
        Lx::edit(node, |lx| {
            lx.children
                .insert(0, Child::new(text_element("name", &[], &title)))
        });
    }
}

/// `attribute_keepwithprevious_true()`
fn keep_with_previous(node: &mut dyn Node) {
    let mut kids = node.child_nodes_mut();
    for i in 1..kids.len() {
        if kids[i].attr("keepWithPrevious") != Some("true") {
            continue;
        }
        let (before, after) = kids.split_at_mut(i);
        let prev = &mut before[i - 1];
        if prev.attr_names().contains(&"keepWithNext") {
            prev.set_attr("keepWithNext", "true");
            after[0].del_attr("keepWithPrevious");
        }
    }
}

/// `check_series_and_submission_type()`
fn check_series_and_submission_type(root: &mut dyn Node) {
    let submission = root.attr("submissionType").map(str::to_owned);
    let Some(front) = root.find_mut("front") else {
        return;
    };
    let mut streams = front
        .find_all("seriesInfo")
        .iter()
        .filter_map(|s| {
            s.attr("stream")
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .collect::<Vec<_>>();
    streams.push(submission.unwrap_or_default());
    let unique = streams.iter().collect::<HashSet<_>>();
    if unique.len() > 1 {
        return;
    }
    let stream = streams[0].clone();
    if stream.is_empty() {
        return;
    }
    for s in front.child_nodes_mut() {
        if s.tag() == "seriesInfo" {
            s.set_attr("stream", stream.clone());
        }
    }
    root.set_attr("submissionType", stream);
}

/// `reference_sort_series_info()`
fn sort_series_info(reference: &mut dyn Node) {
    let Some(front) = reference.find_mut("front") else {
        return;
    };
    Lx::edit(front, |lx| {
        let Some(pos) = lx.position("seriesInfo") else {
            return;
        };
        let order = |c: &Child| match c.node().attr("name").unwrap_or_default() {
            "STD" => 1,
            "BCP" => 2,
            "FYI" => 3,
            "RFC" => 4,
            "DOI" => 5,
            _ => usize::MAX,
        };
        let mut series = Vec::new();
        let mut i = 0;
        while i < lx.children.len() {
            match lx.children[i].tag() == "seriesInfo" {
                true => series.push(lx.children.remove(i)),
                false => i += 1,
            }
        }
        series.sort_by_key(order);
        for (k, s) in series.into_iter().enumerate() {
            lx.children.insert(pos + k, s);
        }
    });
}

/// Append a child element
pub(crate) fn append(node: &mut dyn Node, el: impl Into<AnyElement>) {
    Lx::edit(node, |lx| lx.children.push(Child::new(el)));
}

/// Python's `str.format()` with named fields; fails with the first missing field name
pub(crate) fn py_format(template: &str, fields: &[(&str, &str)]) -> Result<String, String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(pos) = rest.find(['{', '}']) {
        out.push_str(&rest[..pos]);
        let c = rest.as_bytes()[pos];
        rest = &rest[pos + 1..];
        if rest.as_bytes().first() == Some(&c) {
            out.push(c as char);
            rest = &rest[1..];
            continue;
        }
        if c == b'}' {
            out.push('}');
            continue;
        }
        let end = rest.find('}').unwrap_or(rest.len());
        let name = &rest[..end];
        match fields.iter().find(|(k, _)| *k == name) {
            Some((_, v)) => out.push_str(v),
            None => return Err(name.to_owned()),
        }
        rest = &rest[(end + 1).min(rest.len())..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Parse a boilerplate paragraph
fn parse_t(para: &str) -> Result<AnyElement, PrepError> {
    let text = load_str(para).map_err(|e| PrepError(format!("boilerplate: {e}")))?;
    let t = from_str::<model::T>(&text).map_err(|e| PrepError(format!("boilerplate: {e}")))?;
    Ok(t.into())
}

/// `normalize_whitespace()`: strip trailing whitespace and expand tabs, in `.text`
fn normalize_whitespace(node: &mut dyn Node) {
    if text(node).is_none_or(|t| t.is_empty()) {
        return;
    }
    Lx::edit(node, |lx| {
        let t = lx.text.as_deref().unwrap_or_default();
        let lines = t
            .split('\n')
            .map(|line| {
                let line = line.trim_end_matches(util::py_space);
                match line.contains('\t') {
                    true => expand_tabs(line),
                    false => line.to_owned(),
                }
            })
            .collect::<Vec<_>>();
        lx.text = Some(lines.join("\n"));
    });
}

fn normalize_path(path: &std::path::Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format() {
        assert_eq!(
            py_format("a {x} {{b}} {y}", &[("x", "1"), ("y", "2")]).unwrap(),
            "a 1 {b} 2"
        );
        assert_eq!(py_format("{z}", &[]).unwrap_err(), "z");
    }

    #[test]
    fn spaces() {
        assert_eq!(normalize_spaces("  a\n   b.    c  "), "a b.  c");
        assert_eq!(normalize_spaces("x.  y"), "x.  y");
    }
}
