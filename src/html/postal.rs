use std::fmt::Write;

use super::{
    postal_data::{COUNTRIES, FORMATS, LOOKUP},
    tree::{H, Kid, Tree},
    xtree::{X, XTree},
};
use crate::{names::Author, prep::util::is_latin};

/// The fields of a normalized address, in xml2rfc's (insertion) order
pub(crate) struct Address {
    pub(crate) fields: Vec<(&'static str, Option<String>)>,
}

impl Address {
    /// `get_normalized_address_info()`; `author` is the `<postal>`'s grandparent
    pub(crate) fn normalized(x: &XTree<'_>, postal: X, author: Author<'_>, latin: bool) -> Self {
        let name = match latin {
            true => author.full_ascii_name(),
            false => author.full_name(),
        };
        let company = match latin {
            true => author.full_org_ascii_name(),
            false => author.full_org_name(),
        };

        let mut country_element = x.find(postal, "country");
        let mut info = None;
        if let Some(c) = country_element
            && x.text(c).is_some_and(|t| !t.is_empty())
        {
            info = Country::of(x, c);
        }
        if info.is_none() {
            for c in x.children(postal) {
                if x.tag(c) == "postalLine"
                    && let Some(i) = Country::of(x, c)
                {
                    info = Some(i);
                    country_element = Some(c);
                    break;
                }
            }
        }

        let (code, country_name) = match &info {
            Some(info) => {
                let mut country_name = get_value(x, country_element.unwrap(), latin);
                if country_name == "US" || country_name == "USA" {
                    country_name = info.official_name.unwrap_or(info.name).to_owned();
                } else if starts_with_upper(&country_name) {
                    country_name = info.name.to_owned();
                }
                (info.alpha_2.to_owned(), country_name)
            }
            None => (String::new(), String::new()),
        };

        let mut extended = Vec::new();
        let mut street = Vec::new();
        let mut adr = Self {
            fields: vec![
                ("name", Some(name)),
                ("role", author.node.attr("role").map(str::to_owned)),
                ("company_name", Some(company)),
                ("extended_address", None),
                ("street_address", None),
                ("sorting_code", Some(String::new())),
                ("postal_code", Some(String::new())),
                ("city_area", Some(String::new())),
                ("city", Some(String::new())),
                ("country_area", Some(String::new())),
                ("country_code", Some(code)),
                ("country_name", Some(country_name)),
            ],
        };
        for c in x.children(postal) {
            if Some(c) == country_element || x.is_comment_or_pi(c) {
                continue;
            }
            let value = get_value(x, c, latin);
            if value.is_empty() {
                continue;
            }
            match x.tag(c) {
                "extaddr" => extended.push(value),
                "street" | "postalLine" | "pobox" => street.push(value),
                "cityarea" => adr.set("city_area", value),
                "city" => adr.set("city", value),
                "region" => adr.set("country_area", value),
                "code" => adr.set("postal_code", value),
                "sortingcode" => adr.set("sorting_code", value),
                _ => {}
            }
        }
        adr.set("extended_address", extended.join("\u{2028}"));
        adr.set("street_address", street.join("\u{2028}"));
        adr
    }

    /// Render an address as xml2rfc's `render_postal()` does: one `<div>` per line
    ///
    /// This is a port of xml2rfc's `util/postal.py` and the address helpers in `writers/html.py`;
    /// country data comes from pycountry and i18naddress (see `postal_data`).
    pub(crate) fn render(&self, t: &mut Tree, h: H, latin: bool, ascii_order: Option<&str>) {
        let all_latin = self
            .fields
            .iter()
            .filter_map(|(_, v)| v.as_deref())
            .filter(|v| !v.is_empty())
            .all(is_latin);
        let latin = latin || all_latin;
        let align = match latin {
            true => "left",
            false => self.bidi_alignment(),
        };
        let normalize = latin && ascii_order == Some("normalized");
        for item in self.format(t, latin, normalize) {
            t.set(item, "class", align);
            t.append(h, item);
        }
    }

    fn get(&self, name: &str) -> &str {
        self.fields
            .iter()
            .find(|(k, _)| *k == name)
            .and_then(|(_, v)| v.as_deref())
            .unwrap_or_default()
    }

    fn set(&mut self, name: &str, value: String) {
        if let Some((_, v)) = self.fields.iter_mut().find(|(k, _)| *k == name) {
            *v = Some(value);
        }
    }

    fn format(&self, t: &mut Tree, latin: bool, normalize: bool) -> Vec<H> {
        let format = self.address_format(latin, normalize);
        let mut lines = Vec::new();
        for line in format.split("%n") {
            let kids = self.format_line(t, line);
            let div = t.build("div", kids, &[("dir", Some("auto"))], None);
            let text = t.itertext(div).concat();
            if text.chars().any(|c| c.is_alphanumeric() || c == '_') {
                lines.push(div);
            }
        }
        lines
    }

    /// `_format_address_line()`
    fn format_line(&self, t: &mut Tree, line: &str) -> Vec<Kid> {
        // re.split('(%.)', line)
        let mut parts = Vec::new();
        let mut rest = line;
        while let Some(i) = rest.find('%') {
            parts.push(rest[..i].to_owned());
            let code = rest[i..].chars().take(2).collect::<String>();
            rest = &rest[i + code.len()..];
            parts.push(code);
        }
        parts.push(rest.to_owned());

        let field = |code: &str| -> Option<&'static str> {
            let mut chars = code.chars();
            (chars.next() == Some('%'))
                .then(|| chars.next())
                .flatten()
                .and_then(|c| FIELDS.iter().find(|(k, _)| *k == c).map(|(_, f)| *f))
        };
        let has_content = parts
            .iter()
            .filter(|p| p.starts_with('%') && *p != "%%")
            .any(|p| field(p).is_some_and(|f| !self.get(f).is_empty()));
        if !has_content {
            return Vec::new();
        }

        let mut values = Vec::new();
        for part in &parts {
            match field(part) {
                Some(name) => {
                    let value = self.get(name);
                    if value.is_empty() {
                        continue;
                    }
                    let role = self.get("role");
                    let span = if name == "name" && !role.is_empty() {
                        let role = t.build("span", vec![role.into()], &[], Some("role"));
                        t.build(
                            "span",
                            vec![value.into(), " (".into(), Kid::E(role), ")".into()],
                            &[],
                            Some(hcard(name)),
                        )
                    } else {
                        t.build("span", vec![value.into()], &[], Some(hcard(name)))
                    };
                    values.push(Kid::E(span));
                }
                None => values.extend(part.chars().map(|c| Kid::T(c.to_string()))),
            }
        }
        let start = values
            .iter()
            .position(|v| !matches!(v, Kid::T(s) if s == " " || s == ","))
            .unwrap_or_else(|| values.len().saturating_sub(1));
        values.split_off(start)
    }

    /// `get_address_format_rules()`
    fn address_format(&self, latin: bool, mut normalize: bool) -> String {
        let code = self.get("country_code");
        let code = if code.is_empty() { "ZZ" } else { code };
        let formats = FORMATS
            .iter()
            .find(|f| f.code == code)
            .or_else(|| FORMATS.iter().find(|f| f.code == "ZZ"))
            .unwrap();
        let (fmt, lfmt) = (formats.format, formats.latin);
        let format = if latin { lfmt } else { fmt };
        if lfmt != fmt {
            normalize = false;
        }
        let format = self.enhance(format);
        match normalize {
            true => normalize_format(&format),
            false => format,
        }
    }

    /// `enhance_address_format()`
    fn enhance(&self, format: &str) -> String {
        let mut f = format
            .replace("%N%n%O%n%A", "%N%n%O%n%E%n%A")
            .replace("%A%n%O%n%N", "%A%n%E%n%O%n%N")
            .replace("%O%n%N%n%A", "%O%n%N%n%E%n%A");
        if f.contains("%E%n%O%n%N") || f.contains("%A%n%O%n%N") {
            f = format!("%Y%n{f}");
        } else {
            f = format!("{f}%n%Y");
        }
        // '%N%n' + re.sub(r'%N(%n)?', '', f)
        let mut without = String::new();
        let mut rest = f.as_str();
        while let Some(i) = rest.find("%N") {
            without.push_str(&rest[..i]);
            rest = &rest[i + 2..];
            if let Some(r) = rest.strip_prefix("%n") {
                rest = r;
            }
        }
        without.push_str(rest);
        let mut f = format!("%N%n{without}");
        if let Some(stripped) = f.strip_suffix("%n") {
            f = stripped.to_owned();
        }
        for _ in 0..2 {
            f = space_adjacent_codes(&f);
        }
        if self.get("country_code") == "SE" && self.get("postal_code").is_empty() {
            f = remove_se_prefix(&f);
        }
        f
    }

    /// `get_bidi_alignment()`, with an approximation of Unicode's right-to-left bidi classes
    fn bidi_alignment(&self) -> &'static str {
        let rtl = |c: char| {
            matches!(c as u32,
                0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
        };
        let any = self
            .fields
            .iter()
            .filter_map(|(_, v)| v.as_deref())
            .any(|v| v.chars().any(rtl));
        match any {
            true => "right",
            false => "left",
        }
    }
}

/// A country, from pycountry
pub(super) struct Country {
    alpha_2: &'static str,
    name: &'static str,
    official_name: Option<&'static str>,
}

impl Country {
    pub(super) const fn new(
        alpha_2: &'static str,
        name: &'static str,
        official_name: Option<&'static str>,
    ) -> Self {
        Self {
            alpha_2,
            name,
            official_name,
        }
    }

    /// `get_iso_Country::of()`
    fn of(x: &XTree<'_>, e: X) -> Option<&'static Self> {
        let name = match x.get(e, "ascii").filter(|a| !a.is_empty()) {
            Some(ascii) => ascii.trim().to_owned(),
            None => x.text(e).filter(|t| !t.is_empty())?.trim().to_owned(),
        };
        let name = match name.as_str() {
            "UK" => "United Kingdom",
            "Republic of Korea" | "South Korea" => "Korea, Republic of",
            "North Korea" => "Democratic People's Republic of Korea",
            "P.R. China" => "China",
            "Åland" => "Åland Islands",
            "The Democratic Republic of the Congo" => "Congo, The Democratic Republic of the",
            "State of Palestine" => "Palestine, State of",
            "U.S. Virgin Islands" => "Virgin Islands, U.S.",
            other => other,
        };
        Self::lookup(name)
    }

    /// `pycountry.countries.lookup()`
    fn lookup(name: &str) -> Option<&'static Self> {
        let key = name.to_lowercase();
        let i = LOOKUP
            .binary_search_by(|(k, _)| (*k).cmp(key.as_str()))
            .ok()?;
        Some(&COUNTRIES[LOOKUP[i].1])
    }
}

fn get_value(x: &XTree<'_>, e: X, latin: bool) -> String {
    let ascii = match latin {
        true => x.get(e, "ascii").filter(|a| !a.is_empty()),
        false => None,
    };
    ascii
        .or_else(|| x.text(e).filter(|t| !t.is_empty()))
        .unwrap_or_default()
        .to_owned()
}

/// `re.match('[A-Z]{2,3}', s)`
fn starts_with_upper(s: &str) -> bool {
    s.chars().take(2).filter(char::is_ascii_uppercase).count() == 2
}

const FIELDS: &[(char, &str)] = &[
    ('A', "street_address"),
    ('C', "city"),
    ('D', "city_area"),
    ('N', "name"),
    ('O', "company_name"),
    ('S', "country_area"),
    ('X', "sorting_code"),
    ('Z', "postal_code"),
    ('E', "extended_address"),
    ('Y', "country_name"),
];

fn hcard(name: &str) -> &'static str {
    match name {
        "name" => "fn nameRole",
        "company_name" => "org",
        "extended_address" => "extended-address",
        "street_address" => "street-address",
        "sorting_code" | "postal_code" => "postal-code",
        "city_area" | "city" => "locality",
        "country_area" => "region",
        _ => "country-name",
    }
}

/// `normalize_address_format()`
fn normalize_format(format: &str) -> String {
    let mut lines = format.split("%n").map(str::to_owned).collect::<Vec<_>>();
    let mut norm = Vec::new();
    for code in "NOEAXDCZSY".chars() {
        let code = format!("%{code}");
        if let Some(i) = lines.iter().position(|l| l.contains(&code)) {
            norm.push(lines[i].clone());
            // xml2rfc only deletes the line when its index is truthy
            if i != 0 {
                lines.remove(i);
            }
        }
    }
    norm.join("%n")
}

/// One pass of `re.sub(r'%([A-Z])%([A-Z])', r'%\1 %\2', f)`
fn space_adjacent_codes(f: &str) -> String {
    let chars = f.chars().collect::<Vec<_>>();
    let mut out = String::with_capacity(f.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 3 < chars.len()
            && chars[i] == '%'
            && chars[i + 1].is_ascii_uppercase()
            && chars[i + 2] == '%'
            && chars[i + 3].is_ascii_uppercase()
        {
            write!(out, "%{} %{}", chars[i + 1], chars[i + 3]).unwrap();
            i += 4;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// `re.sub(r'SE-%Z ', r'', f)`
fn remove_se_prefix(f: &str) -> String {
    f.replace("SE-%Z ", "")
}

/// The address formats of a country, from i18naddress
pub(super) struct AddressFormat {
    code: &'static str,
    format: &'static str,
    latin: &'static str,
}

impl AddressFormat {
    pub(super) const fn new(code: &'static str, format: &'static str, latin: &'static str) -> Self {
        Self {
            code,
            format,
            latin,
        }
    }
}
