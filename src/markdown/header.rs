use std::{fmt::Write, fs::read_to_string};

use instant_xml::from_str;
use serde_saphyr::from_str_with_options;

use super::{
    MarkdownError,
    yaml::{Params, Value, escape_attr, escape_text},
};
use crate::xml::{self, load::load_str, model};

/// The kramdown-rfc YAML header
///
/// kramdown-rfc turns the header into XML with an ERB template and a few helpers in refxml.rb
/// (`person_element_from_aups`, `ref_to_xml`, `dateattrs`), reading values from a "parameter set"
/// that forgets keys as they are used. This is a port of that: it generates the same XML text and
/// parses it into the RFCXML model.
pub(crate) struct Header {
    ps: Params,
}

impl Header {
    pub(crate) fn parse(yaml: &str, first_line: usize) -> Result<Self, MarkdownError> {
        let options = serde_saphyr::options! {
            duplicate_keys: serde_saphyr::DuplicateKeyPolicy::LastWins,
        };
        let value = from_str_with_options::<Value>(yaml, options).map_err(|err| {
            // The message without saphyr's own location and snippet (relative to the header)
            let message = err.without_snippet().to_string();
            let message = message.strip_prefix("error: ").unwrap_or(&message);
            let message = match message.split_once(": ") {
                Some((location, rest)) if location.starts_with("line ") => rest,
                _ => message,
            };
            let message = match message.rsplit_once(" at line ") {
                Some((rest, location))
                    if location
                        .bytes()
                        .all(|b| b.is_ascii_digit() || b",column ".contains(&b)) =>
                {
                    rest
                }
                _ => message,
            };
            let error = MarkdownError::new(first_line, format!("invalid YAML header: {message}"));
            match err.location() {
                Some(l) => error.at_column(
                    first_line + l.line().saturating_sub(1) as usize,
                    l.column() as usize,
                ),
                None => error,
            }
        })?;
        let Value::Map(map) = value else {
            return Err(MarkdownError::new(
                first_line,
                "the YAML header must be a mapping of parameters",
            ));
        };

        let mut ps = Params::new(&map);
        // `v: 3`: stand-alone mode, with defaults for `ipr` and the `toc`/`sortrefs`/`symrefs` PIs
        // Any `v` switches to v3 (kramdown-rfc only warns about other versions)
        let v3 = !matches!(
            ps.take("v"),
            None | Some(Value::Null) | Some(Value::Bool(false))
        );
        if v3 {
            ps.set_default("stand_alone", Value::Bool(true));
            ps.set_default("ipr", Value::Str("trust200902".to_owned()));
            ps.set_default(
                "pi",
                Value::Map(vec![
                    ("toc".to_owned(), Value::Bool(true)),
                    ("sortrefs".to_owned(), Value::Bool(true)),
                    ("symrefs".to_owned(), Value::Bool(true)),
                ]),
            );
        }

        Ok(Self { ps })
    }

    /// Whether the header has a parameter
    pub(crate) fn has(&self, key: &str) -> bool {
        self.ps.has(key)
    }

    /// The references in the `normative` or `informative` section, in order
    pub(crate) fn references(&self, kind: &str) -> Vec<(String, Value)> {
        match self.ps.get(kind) {
            Some(Value::Map(map)) => map.clone(),
            _ => Vec::new(),
        }
    }

    /// The `<rfc>` element with its attributes, and `<front>` up to the keywords
    pub(crate) fn rfc(&mut self, today: crate::prep::Date) -> Result<model::Rfc, MarkdownError> {
        let ps = &mut self.ps;

        // consensus not given -- default intelligently
        if !ps.has("consensus") {
            let cat = ps
                .get("category")
                .filter(|v| v.truthy())
                .or_else(|| ps.get("cat"))
                .and_then(Value::scalar);
            if matches!(cat.as_deref(), Some("std" | "bcp")) {
                ps.set("consensus", Value::Bool(true));
            }
        }

        let mut rfcattrs = ps.attrs(&[
            "ipr",
            "docName=docname",
            "category=cat",
            "consensus",
            "submissionType=submissiontype=stream",
            "xml:lang=lang",
            "number",
            "obsoletes",
            "updates",
            "seriesNo=seriesno",
        ]);

        let mut pis = Params::default();
        if let Some(pi) = ps.take("pi") {
            let pairs = match pi {
                Value::Map(map) => map,
                other => other
                    .items()
                    .into_iter()
                    .map(|v| (v.scalar().unwrap_or_default(), Value::Null))
                    .collect(),
            };
            for (name, value) in pairs {
                let value = match &value {
                    Value::Null | Value::Bool(true) => "true".to_owned(),
                    Value::Bool(false) => "false".to_owned(),
                    Value::Str(s) if s == "yes" => "true".to_owned(),
                    Value::Str(s) if s == "no" => "false".to_owned(),
                    v => v.scalar().unwrap_or_default(),
                };
                pis.set(&name, Value::Str(value));
            }
        }
        let piattrs = pis.attrs(&[
            "tocDepth=tocdepth",
            "tocInclude=toc",
            "sortRefs=sortrefs",
            "symRefs=symrefs",
            "indexInclude=index",
        ]);
        if !piattrs.is_empty() {
            rfcattrs.push(' ');
            rfcattrs.push_str(&piattrs);
        }

        let mut front = String::from("<front>\n");
        let abbrev = ps.attr("abbrev=titleabbrev").unwrap_or_default();
        front.push_str(&ps.ele("title", &abbrev, None));
        front.push('\n');

        let authors = match ps.take("author") {
            Some(Value::Map(map)) => vec![Value::Map(map)],
            Some(v) => v.items().into_iter().cloned().collect(),
            None => Vec::new(),
        };
        for au in &authors {
            let mut aups = author_params(au).map_err(|e| MarkdownError::new(1, e))?;
            front.push_str(&person_element("author", &mut aups));
        }

        let date = match ps.take("date") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => {
                format!(
                    "year=\"{}\" month=\"{}\" day=\"{:02}\"",
                    today.year,
                    MONTHS[today.month as usize - 1],
                    today.day
                )
            }
            Some(date) => dateattrs(&date),
        };
        writeln!(front, "<date {date}/>").unwrap();
        front.push_str(&ps.ele("area", "", None));
        front.push_str(&ps.ele("workgroup=wg", "", None));
        front.push_str(&ps.ele("keyword=kw", "", None));
        front.push_str("\n</front>");

        let text = format!("<rfc {rfcattrs}>{front}</rfc>");
        parse_xml::<model::Rfc>(&text)
            .map_err(|e| MarkdownError::new(1, format!("in the YAML header: {e}")))
    }
}

/// `authorps_from_hash`
fn author_params(au: &Value) -> Result<Params, String> {
    let map = match au {
        Value::Map(map) => map.as_slice(),
        Value::Null => &[],
        other => {
            return Err(format!(
                "an author must be a mapping of parameters, not {:?}",
                other.scalar().unwrap_or_default()
            ));
        }
    };
    let mut aups = Params::new(map);
    let mut usename = false;
    if let Some(name) = aups.take("name").filter(Value::truthy) {
        aups.set("fullname", name);
        usename = true;
    }

    handle_ins(&mut aups, "ins", "initials", "surname")?;
    handle_ins(&mut aups, "asciiIns", "asciiInitials", "asciiSurname")?;
    if usename {
        handle_name(&mut aups, "fullname", "initials", "surname");
        handle_name(&mut aups, "asciiFullname", "asciiInitials", "asciiSurname");
    }
    Ok(aups)
}

fn handle_ins(
    aups: &mut Params,
    ins_k: &str,
    initials_k: &str,
    surname_k: &str,
) -> Result<(), String> {
    let Some(ins) = aups.take(ins_k).filter(Value::truthy) else {
        return Ok(());
    };
    let Some(ins) = ins.scalar() else {
        return Err(format!("{ins_k} must be a string"));
    };

    // Ruby's split drops trailing empty strings
    let mut parts = ins.split('.').map(str::to_owned).collect::<Vec<_>>();
    while parts.last().is_some_and(String::is_empty) {
        parts.pop();
    }
    let mut parts = parts
        .into_iter()
        .map(|p| p.trim().to_owned())
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return Ok(());
    }

    // Coalesce H.-P.
    let mut i = 1;
    while i < parts.len() {
        if parts[i].starts_with('-') {
            let merged = format!("{}.{}", parts[i - 1], parts[i]);
            parts.splice(i - 1..=i, [merged]);
        } else {
            i += 1;
        }
    }

    // Multiple surnames in ins?
    let last = parts.pop().unwrap();
    parts.extend(last.split_whitespace().map(str::to_owned));

    let s = match aups.get(surname_k).and_then(Value::scalar) {
        Some(surname) => surname
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        None => {
            let mut s = parts
                .iter()
                .rev()
                .take_while(|x| !looks_like_initial(x))
                .cloned()
                .collect::<Vec<_>>();
            s.reverse();
            s
        }
    };
    let initials = initials_from_parts_and_surname(&parts, &s)?;
    aups.set(initials_k, Value::Str(initials));
    aups.set(surname_k, Value::Str(s.join(" ")));
    Ok(())
}

/// `looks_like_initial`: /\A[\p{Lu}\p{Lo}]([-.][\p{Lu}\p{Lo}]?)*\z/
fn looks_like_initial(s: &str) -> bool {
    let mut chars = s.chars().peekable();
    if !chars.next().is_some_and(is_lu_lo) {
        return false;
    }
    while let Some(c) = chars.next() {
        if c != '-' && c != '.' {
            return false;
        }
        if chars.peek().is_some_and(|&c| is_lu_lo(c)) {
            chars.next();
        }
    }
    true
}

fn is_lu_lo(c: char) -> bool {
    c.is_uppercase() || (c.is_alphabetic() && !c.is_lowercase())
}

fn initials_from_parts_and_surname(parts: &[String], s: &[String]) -> Result<String, String> {
    if s.len() > parts.len() {
        return Err(format!(
            "surname {:?} is longer than the name {:?}",
            s.join(" "),
            parts.join(" ")
        ));
    }
    Ok(parts[..parts.len() - s.len()]
        .iter()
        .map(|x| initializify(x))
        .collect::<Vec<_>>()
        .join(" "))
}

/// `initializify`: "Jean-Pierre" becomes "J.-P."
fn initializify(s: &str) -> String {
    // /\A[-.\p{Lu}\p{Lo}]+[.]/: the longest such run that ends in a dot
    let run = s
        .char_indices()
        .take_while(|&(_, c)| c == '-' || c == '.' || is_lu_lo(c))
        .last()
        .map_or(0, |(i, c)| i + c.len_utf8());
    if let Some(dot) = s[..run].rfind('.').filter(|&d| d > 0) {
        return s[..=dot].to_owned();
    }

    let mut chars = s.chars();
    match chars.next() {
        Some(first) if is_lu_lo(first) => {
            let mut ret = format!("{first}.");
            let mut rest = chars.as_str();
            rest = &rest[rest.find('-').unwrap_or(rest.len())..];
            loop {
                let mut it = rest.chars();
                match (it.next(), it.next()) {
                    (Some('-'), Some(c)) if c.is_alphabetic() => {
                        ret.push('-');
                        ret.push(c);
                        ret.push('.');
                        let after = it.as_str();
                        rest = &after[after.find('-').unwrap_or(after.len())..];
                    }
                    _ => break,
                }
            }
            ret
        }
        _ => s.to_owned(),
    }
}

fn handle_name(aups: &mut Params, fn_k: &str, initials_k: &str, surname_k: &str) {
    let Some(mut name) = aups.get(fn_k).and_then(Value::scalar) else {
        return;
    };

    // `name.split(/ *\| */, 2)`: a boundary between given and last names
    if let Some(bar) = name.find('|') {
        let given = name[..bar].trim_end_matches(' ').to_owned();
        let last = name[bar + 1..].trim_start_matches(' ').to_owned();
        name = format!("{given} {last}");
        aups.set(fn_k, Value::Str(name.clone()));
        aups.set(surname_k, Value::Str(last));
    }

    let parts = name
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return;
    }
    let surname = aups
        .get(surname_k)
        .and_then(Value::scalar)
        .unwrap_or_else(|| parts.last().unwrap().clone());
    let s = surname
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if !aups.get(initials_k).is_some_and(Value::truthy)
        && let Ok(initials) = initials_from_parts_and_surname(&parts, &s)
    {
        aups.set(initials_k, Value::Str(initials));
    }
    aups.set(surname_k, Value::Str(s.join(" ")));
}

/// `person_element_from_aups`
fn person_element(element: &str, aups: &mut Params) -> String {
    let mut out = format!("<{element} {}>\n", aups.attrs(&AUTHOR_ATTRIBUTES));
    let org_attrs = aups.attrs(&["abbrev=orgabbrev", "ascii=orgascii"]);
    out.push_str(&aups.ele("organization=org", &org_attrs, Some("")));
    out.push_str("\n<address>\n");

    let postal = [
        "extaddr",
        "pobox",
        "street",
        "cityarea",
        "city",
        "region",
        "code",
        "sortingcode",
        "country",
        "postal",
    ]
    .into_iter()
    .filter(|gi| aups.get(gi).is_some_and(Value::truthy))
    .collect::<Vec<_>>();
    if !postal.is_empty() {
        out.push_str("<postal>\n");
        if postal.contains(&"postal") {
            out.push_str(&aups.ele("postalLine=postal", "", None));
            for gi in postal.iter().filter(|gi| **gi != "postal") {
                out.push_str(&aups.ele(&format!("postalLine={gi}"), "", None));
            }
        } else {
            for gi in &postal {
                out.push_str(&aups.ele(gi, "", None));
            }
        }
        out.push_str("\n</postal>\n");
    }

    // <facsimile> is gone in v3 (xml2rfc drops it)
    aups.take("facsimile");
    for gi in ["phone", "email", "uri"] {
        if aups.get(gi).is_some_and(Value::truthy) {
            out.push_str(&aups.ele(gi, "", None));
            out.push('\n');
        }
    }
    write!(out, "</address>\n</{element}>\n").unwrap();
    out
}

const AUTHOR_ATTRIBUTES: [&str; 7] = [
    "initials",
    "surname",
    "fullname",
    "asciiInitials",
    "asciiSurname",
    "asciiFullname",
    "role",
];

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// kramdown-rfc's `dateattrs`
fn dateattrs(date: &Value) -> String {
    let parse_num = |s: &str| s.parse::<u32>().ok();
    match date {
        Value::Str(s) if s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()) => {
            format!("year=\"{s}\"")
        }
        Value::Int(i) => format!("year=\"{i:04}\""),
        // Unquoted YYYY-MM-DD is a Date to Ruby's YAML; anything else goes through
        // `Date.parse("#{date}-01")`, which leaves out the day
        Value::Str(s) => {
            let parts = s.trim().split('-').collect::<Vec<_>>();
            let year = parts
                .first()
                .filter(|y| y.len() == 4)
                .and_then(|y| parse_num(y));
            let month = parts
                .get(1)
                .and_then(|m| parse_num(m))
                .filter(|m| (1..=12).contains(m));
            match (year, month, parts.len()) {
                (Some(y), Some(m), 2) => {
                    format!("year=\"{y}\" month=\"{}\"", MONTHS[m as usize - 1])
                }
                (Some(y), Some(m), 3) => match parts[2].parse::<u32>() {
                    Ok(d) if crate::prep::Date::new(y as i32, m, d).valid() => format!(
                        "year=\"{y}\" month=\"{}\" day=\"{d:02}\"",
                        MONTHS[m as usize - 1]
                    ),
                    _ => String::new(),
                },
                _ => String::new(),
            }
        }
        Value::Seq(items) => format!(
            "year=\"{}\"",
            escape_attr(
                &items
                    .iter()
                    .map(|v| v.scalar().unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        ),
        Value::Null => "year=\"n.d.\"".to_owned(),
        _ => String::new(),
    }
}

fn parse_xml<T: for<'a> instant_xml::FromXml<'a>>(text: &str) -> Result<T, String> {
    let text = load_str(text).map_err(|e| e.to_string())?;
    from_str(&text).map_err(|e| e.to_string())
}

/// kramdown-rfc's `idref_cleanup`: anchors can't start with a digit or a reserved prefix
pub(crate) fn idref_cleanup(href: &str) -> String {
    let reserved = href.starts_with(|c: char| c.is_ascii_digit())
        || ["section-", "u-", "figure-", "table-", "iref-"]
            .iter()
            .any(|p| href.starts_with(p));
    match reserved {
        true => format!("_{href}"),
        false => href.to_owned(),
    }
}

/// Build the `<reference>` for `anchor` from its header entry, like kramdown-rfc
///
/// That is a library reference from the cache, or `ref_to_xml` for inline data. `None` means
/// kramdown-rfc would skip it.
pub(crate) fn reference(
    anchor: &str,
    entry: Option<&Value>,
    bibref: Option<&str>,
    options: &super::MarkdownOptions,
) -> Result<Option<model::Reference>, MarkdownError> {
    let mut entry = entry.cloned().unwrap_or(Value::Null);
    let mut ann = None;
    if let Value::Map(map) = &mut entry {
        let mut ps = Params::new(map);
        ann = ps.take("annotation").or_else(|| ps.take("ann"));
        *map = ps.rest().to_vec();
    }

    let bibref = match (&entry, bibref) {
        (Value::Str(s), _) if bibtag(s).is_some() => s.clone(),
        (_, Some(b)) => b.to_owned(),
        _ => anchor.to_owned(),
    };
    let library = bibtag(&bibref);
    let plain = match &entry {
        Value::Null | Value::Str(_) => true,
        Value::Map(map) => map.is_empty(),
        _ => false,
    };

    if let (Some((kind, name)), true) = (&library, plain) {
        let anchor = idref_cleanup(anchor).replace('/', "_");
        let mut reference = match cached_reference(kind, name, options)? {
            Some(reference) => reference,
            None => stub_reference(kind, name).ok_or_else(|| {
                MarkdownError::new(1, format!("reference {bibref:?} can't be fetched"))
            })?,
        };
        reference.anchor = Some(anchor);
        if matches!(kind.as_str(), "RFC" | "I-D") {
            reference.target = None;
            reference
                .content
                .retain(|c| !matches!(c, xml::Content::Element(model::ReferenceChild::Format(_))));
        }
        if let Some(ann) = ann.and_then(|a| a.scalar()) {
            let annotation = parse_xml::<model::Annotation>(&format!(
                "<annotation>{}</annotation>",
                escape_text(&ann)
            ))
            .map_err(|e| MarkdownError::new(1, e))?;
            reference
                .content
                .push(xml::Content::Element(model::ReferenceChild::Annotation(
                    annotation,
                )));
        }
        return Ok(Some(reference));
    }

    let Value::Map(map) = entry else {
        return Ok(None);
    };
    let mut vps = Params::new(&map);
    vps.take("override");
    if let Some(ann) = ann {
        vps.set("ann", ann);
    }
    let text = ref_to_xml(&idref_cleanup(anchor), &mut vps)?;
    parse_xml::<model::Reference>(&text)
        .map(Some)
        .map_err(|e| MarkdownError::new(1, format!("reference {anchor:?}: {e}")))
}

/// kramdown-rfc's `bibtagsys`: the bibxml name of a library reference
///
/// That is for references that it can include from a library (RFC1234, BCP14, I-D.name, ...).
fn bibtag(bib: &str) -> Option<(String, String)> {
    let upper = bib.to_ascii_uppercase();
    for kind in ["RFC", "BCP", "STD"] {
        if let Some(rest) = upper.strip_prefix(kind) {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 && (kind == "RFC" || digits == rest.len()) {
                let n = rest[..digits].parse::<u64>().unwrap_or(0);
                return Some((kind.to_owned(), format!("{n:04}")));
            }
        }
    }
    let (prefix, name) = bib.split_once('.')?;
    let known = matches!(
        prefix,
        "I-D"
            | "W3C"
            | "3GPP"
            | "SDO-3GPP"
            | "ANSI"
            | "CCITT"
            | "FIPS"
            | "IEEE"
            | "ISO"
            | "ITU"
            | "NIST"
            | "OASIS"
            | "PKCS"
            | "IANA"
    );
    known.then(|| (prefix.to_owned(), name.to_owned()))
}

/// A reference from the bibxml cache directory
fn cached_reference(
    kind: &str,
    name: &str,
    options: &super::MarkdownOptions,
) -> Result<Option<model::Reference>, MarkdownError> {
    let Some(dir) = &options.refcache else {
        return Ok(None);
    };
    let path = dir.join(format!("reference.{kind}.{name}.xml").replace('/', "_"));
    let Ok(text) = read_to_string(&path) else {
        return Ok(None);
    };
    parse_xml::<model::Reference>(&text)
        .map(Some)
        .map_err(|e| MarkdownError::new(1, format!("{}: {e}", path.display())))
}

/// Without a cache, a minimal reference for RFCs and Internet-Drafts
fn stub_reference(kind: &str, name: &str) -> Option<model::Reference> {
    let (title, series, value) = match kind {
        "RFC" => {
            let n = name.trim_start_matches('0');
            (format!("RFC {n}"), "RFC", n.to_owned())
        }
        "I-D" => {
            let draft = format!("draft-{name}");
            (draft.clone(), "Internet-Draft", draft)
        }
        _ => return None,
    };
    parse_xml(&format!(
        "<reference anchor=\"x\"><front><title>{}</title><author/><date/></front>\
         <seriesInfo name=\"{series}\" value=\"{}\"/></reference>",
        escape_text(&title),
        escape_attr(&value)
    ))
    .ok()
}

/// kramdown-rfc's `ref_to_xml`
fn ref_to_xml(anchor: &str, vps: &mut Params) -> Result<String, MarkdownError> {
    let target = vps.attrtf("target").unwrap_or_default();
    let quote = vps
        .attrtf("quoteTitle=quote-title=quotetitle=qt")
        .unwrap_or_default();
    let mut out = format!(
        "<reference anchor=\"{}\" {target} {quote}>\n<front>\n",
        escape_attr(anchor)
    );
    out.push_str(&vps.ele("title", "", None));
    out.push('\n');

    let authors = match vps.take("author") {
        Some(Value::Map(map)) => vec![Value::Map(map)],
        Some(v) => v.items().into_iter().cloned().collect(),
        None => Vec::new(),
    };
    let authors = match authors.is_empty() {
        true => vec![Value::Map(Vec::new())],
        false => authors,
    };
    for au in &authors {
        let mut aups = author_params(au).map_err(|e| MarkdownError::new(1, e))?;
        let attrs = aups.attrs(&AUTHOR_ATTRIBUTES);
        let org_attr = aups.attr("abbrev=orgabbrev").unwrap_or_default();
        let org = aups.ele("organization=org", &org_attr, Some(""));
        write!(out, "<author {attrs}>\n{org}\n</author>\n").unwrap();
    }

    let date = vps.take("date").unwrap_or(Value::Null);
    write!(out, "<date {}/>\n</front>\n", dateattrs(&date)).unwrap();

    if let Some(series) = vps.take("seriesinfo") {
        for (k, v) in series.as_map().unwrap_or_default() {
            writeln!(
                out,
                "<seriesInfo name=\"{}\" value=\"{}\"/>",
                escape_attr(k),
                escape_attr(&v.scalar().unwrap_or_default())
            )
            .unwrap();
        }
    }
    if let Some(format) = vps.take("format") {
        for (k, v) in format.as_map().unwrap_or_default() {
            writeln!(
                out,
                "<format type=\"{}\" target=\"{}\"/>",
                escape_attr(k),
                escape_attr(&v.scalar().unwrap_or_default())
            )
            .unwrap();
        }
    }
    out.push_str(&vps.ele("annotation=ann", "", None));
    out.push_str(&vps.ele("refcontent=rc", "", None));
    out.push_str("\n</reference>\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(yaml: &str) -> Params {
        let value = serde_saphyr::from_str::<Value>(yaml).unwrap();
        Params::new(value.as_map().unwrap())
    }

    #[test]
    fn dates() {
        assert_eq!(
            dateattrs(&Value::Str("2025-10".into())),
            "year=\"2025\" month=\"October\""
        );
        assert_eq!(
            dateattrs(&Value::Str("2026-12-03".into())),
            "year=\"2026\" month=\"December\" day=\"03\""
        );
        assert_eq!(dateattrs(&Value::Int(2014)), "year=\"2014\"");
        assert_eq!(dateattrs(&Value::Null), "year=\"n.d.\"");
        assert_eq!(dateattrs(&Value::Str("2026-13".into())), "");
    }

    #[test]
    fn names() {
        assert_eq!(initializify("Dirkjan"), "D.");
        assert_eq!(initializify("Jean-Pierre"), "J.-P.");
        assert_eq!(initializify("J.-P."), "J.-P.");
        assert_eq!(initializify("van"), "van");
        assert!(looks_like_initial("J.-P."));
        assert!(!looks_like_initial("Ochtman"));

        let mut aups =
            author_params(&Value::Map(params("name: Dirkjan Ochtman").rest().to_vec())).unwrap();
        assert_eq!(
            aups.take("initials").and_then(|v| v.scalar()).as_deref(),
            Some("D.")
        );
        assert_eq!(
            aups.take("surname").and_then(|v| v.scalar()).as_deref(),
            Some("Ochtman")
        );

        let mut aups =
            author_params(&Value::Map(params("ins: H.-P. van Dam").rest().to_vec())).unwrap();
        assert_eq!(
            aups.take("initials").and_then(|v| v.scalar()).as_deref(),
            Some("H.")
        );
        assert_eq!(
            aups.take("surname").and_then(|v| v.scalar()).as_deref(),
            Some("van Dam")
        );
    }

    #[test]
    fn header() {
        let mut header = Header::parse(
            "title: X\nv: 3\nauthor:\n - ins: D. Ochtman\n   org: XavaMedia\n\
             normative:\n  RFC9420:\ninformative:\n  GIT:\n    title: Git\n    date: 2014\n",
            2,
        )
        .unwrap();
        let rfc = header.rfc(crate::prep::Date::new(2026, 12, 3)).unwrap();
        assert_eq!(rfc.ipr.as_deref(), Some("trust200902"));
        assert_eq!(rfc.sort_refs.as_deref(), Some("true"));
        assert_eq!(header.references("normative")[0].0, "RFC9420");

        let opts = super::super::MarkdownOptions::default();
        let informative = header.references("informative");
        let git = reference("GIT", Some(&informative[0].1), None, &opts)
            .unwrap()
            .unwrap();
        assert_eq!(git.anchor.as_deref(), Some("GIT"));
        let rfc = reference("RFC9420", None, None, &opts).unwrap().unwrap();
        assert_eq!(rfc.anchor.as_deref(), Some("RFC9420"));
    }
}
