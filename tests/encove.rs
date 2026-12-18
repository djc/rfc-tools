use std::collections::BTreeSet;

use rfc_tools::{
    Date, HtmlOptions, LoadOptions, MarkdownOptions,
    model::{Node, References, ReferencesChild, Rfc, RfcChild, Section, SectionChild, Title},
    to_xml,
};

#[test]
fn structure() -> anyhow::Result<()> {
    let rfc = load()?;
    assert_eq!(
        rfc.doc_name.as_deref(),
        Some("draft-ochtman-encove-architecture-latest")
    );

    let mut titles = Vec::new();
    root(&rfc).walk(&mut |node| {
        if let Some(title) = node.downcast_ref::<Title>() {
            titles.push((title.abbrev.clone(), node.text_content()));
        }
    });
    assert_eq!(titles[0].0.as_deref(), Some("Encove Architecture"));
    assert!(
        titles[0]
            .1
            .starts_with("Encove: Architecture and Threat Model")
    );

    assert_eq!(count(&rfc, "keyword"), 5);
    assert_eq!(count(&rfc, "figure"), 5);
    assert_eq!(count(&rfc, "table"), 3);

    let middle = rfc.children().find_map(|c| match c {
        RfcChild::Middle(m) => Some(m),
        _ => None,
    });
    assert_eq!(middle.map(|m| m.children().count()), Some(11));

    let mut unnumbered = Vec::new();
    root(&rfc).walk(&mut |node| {
        let Some(section) = node.downcast_ref::<Section>() else {
            return;
        };
        if section.numbered.as_deref() != Some("false") {
            return;
        }
        for child in section.children() {
            if let SectionChild::Name(name) = child {
                unnumbered.push((name as &dyn Node).text_content());
            }
        }
    });
    assert_eq!(unnumbered, ["Acknowledgments"]);
    Ok(())
}

/// The Encove architecture draft (tests/specs/encove-architecture.md), converted to RFCXML
fn load() -> anyhow::Result<Rfc> {
    let source = include_str!("specs/encove-architecture.md");
    Ok(MarkdownOptions::default().parse(source)?)
}

fn root(rfc: &Rfc) -> &dyn Node {
    rfc
}

/// Count elements by tag
fn count(rfc: &Rfc, tag: &str) -> usize {
    let mut n = 0;
    root(rfc).walk(&mut |node| n += usize::from(node.tag() == tag));
    n
}

#[test]
fn references() -> anyhow::Result<()> {
    let rfc = load()?;
    let mut lists = Vec::new();
    root(&rfc).walk(&mut |node| {
        let Some(refs) = node.downcast_ref::<References>() else {
            return;
        };
        let anchors = refs
            .children()
            .filter_map(|c| match c {
                ReferencesChild::Reference(r) => r.anchor.clone(),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !anchors.is_empty() {
            lists.push(anchors);
        }
    });

    // RFC2119 and RFC8174 come from the BCP 14 boilerplate (order is irrelevant with sortrefs)
    lists[0].sort();
    assert_eq!(lists[0], ["RFC2119", "RFC8174", "RFC9420"]);
    assert_eq!(lists[1].len(), 25);
    Ok(())
}

#[test]
fn xrefs_resolve() -> anyhow::Result<()> {
    let rfc = load()?;
    let mut anchors = BTreeSet::new();
    let mut targets = BTreeSet::new();
    root(&rfc).walk(&mut |node| {
        if let Some(anchor) = node.attr("anchor") {
            anchors.insert(anchor.to_owned());
        }
        if node.tag() == "xref" {
            targets.insert(node.attr("target").unwrap_or_default().to_owned());
        }
    });

    let unresolved = targets.difference(&anchors).collect::<Vec<_>>();
    assert!(unresolved.is_empty(), "unresolved: {unresolved:?}");
    Ok(())
}

#[test]
fn xml_round_trip() -> anyhow::Result<()> {
    let rfc = load()?;
    let parsed = LoadOptions::default().parse(&to_xml(&rfc)?)?;
    assert!(parsed == rfc, "round-tripped document differs");
    Ok(())
}

/// The whole pipeline: Markdown to RFCXML to HTML
///
/// This goes through the v2→v3 converter, the preptool and the HTML writer. For this document,
/// the HTML equals what xml2rfc 3.35.0 makes of the RFCXML, apart from the generator version.
#[test]
fn html() -> anyhow::Result<()> {
    let options = HtmlOptions {
        today: Date::new(2026, 12, 13),
        source_name: Some("encove-architecture.xml".to_owned()),
        ..HtmlOptions::default()
    };
    let html = options.render(load()?)?;
    assert!(html.starts_with("<!DOCTYPE html>\n<html "));
    assert!(html.contains("<h1 id=\"title\">"));
    assert!(html.contains("id=\"authors-addresses\""));

    // Every internal link has a target
    let value = |s: &str| s.split('"').next().unwrap_or_default().to_owned();
    let ids = html
        .split(" id=\"")
        .skip(1)
        .map(value)
        .collect::<BTreeSet<_>>();
    for href in html.split(" href=\"#").skip(1).map(value) {
        assert!(
            href.is_empty() || ids.contains(&href),
            "dangling link #{href}"
        );
    }
    Ok(())
}
