use crate::{
    prep::util::is_latin,
    xml::{Node, tree::text},
};

/// An `<author>` or `<contact>` element, for names as xml2rfc's `util/name.py` derives them
///
/// Some functions there look at an author's grandparent: for authors of references to RFC 1272
/// and earlier, only the first initial is used. Without parent pointers, callers say so with
/// `Author::old_rfc`.
#[derive(Clone, Copy)]
pub(crate) struct Author<'a> {
    pub node: &'a dyn Node,
    /// Whether this is an author of a reference to RFC 1272 or earlier
    pub old_rfc: bool,
}

impl<'a> Author<'a> {
    pub(crate) fn new(node: &'a dyn Node) -> Self {
        Self {
            node,
            old_rfc: false,
        }
    }

    pub(crate) fn short_name_set(&self) -> (String, Option<String>) {
        let name = self.short_name();
        let mut ascii = None;
        if !name.is_empty() && !is_latin(&name) {
            ascii = Some(self.short_ascii_name());
        }
        if ascii.as_deref() == Some(name.as_str()) {
            ascii = None;
        }
        (name, ascii)
    }

    pub(crate) fn ref_name_first(&self) -> (String, Option<String>) {
        let (i, s) = self.short_name_parts();
        let name = join_parts((s, i), ", ");
        let (name, ascii) = if !name.is_empty() {
            let ascii = match is_latin(&name) {
                true => None,
                false => {
                    let (i, s) = self.short_ascii_name_parts();
                    Some(join_parts((s, i), ", "))
                }
            };
            (name, ascii)
        } else {
            let name = self.short_org_name();
            let ascii = (!is_latin(&name)).then(|| self.short_org_ascii_name());
            (name, ascii)
        };
        dedup(name, ascii)
    }

    pub(crate) fn short_name_parts(&self) -> (Option<String>, Option<String>) {
        let initials = self.initials();
        let surname = self.get("surname");
        if let (Some(mut initials), Some(surname)) = (initials, surname) {
            if !initials.is_empty() && !initials.ends_with('.') && is_latin(&initials) {
                initials.push('.');
            }
            return (Some(initials), Some(surname.to_owned()));
        }
        let fullname = self.get("fullname").unwrap_or_default();
        if fullname.is_empty() {
            return (None, None);
        }
        if !is_latin(fullname) {
            return (None, Some(fullname.to_owned()));
        }
        split_fullname(fullname)
    }

    pub(crate) fn short_ascii_name_parts(&self) -> (Option<String>, Option<String>) {
        let initials = self.get("asciiInitials");
        let surname = self.get("asciiSurname");
        let parts = if let (Some(initials), Some(surname)) = (initials, surname) {
            let mut initials = initials.to_owned();
            if !initials.is_empty() && !initials.ends_with('.') {
                initials.push('.');
            }
            (Some(initials), Some(surname.to_owned()))
        } else {
            match self.get("asciiFullname").filter(|f| !f.is_empty()) {
                Some(fullname) => split_fullname(fullname),
                None => (None, None),
            }
        };
        match parts {
            (None, None) => self.short_name_parts(),
            parts => parts,
        }
    }

    pub(crate) fn short_org_name(&self) -> String {
        match self.organization() {
            Some(org) => org
                .attr("abbrev")
                .filter(|a| !a.is_empty())
                .map(str::to_owned)
                .or_else(|| text(org).filter(|t| !t.is_empty()))
                .unwrap_or_default(),
            None => String::new(),
        }
    }

    pub(crate) fn short_org_ascii_name(&self) -> String {
        let Some(org) = self.organization() else {
            return String::new();
        };
        [
            self.get("asciiAbbrev"),
            org.attr("ascii"),
            org.attr("abbrev"),
        ]
        .into_iter()
        .flatten()
        .find(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| text(org).filter(|t| !t.is_empty()))
        .unwrap_or_default()
    }

    pub(crate) fn ref_name_last(&self) -> (String, Option<String>) {
        let name = self.short_name();
        let (name, ascii) = if !name.is_empty() {
            let ascii = (!is_latin(&name)).then(|| self.short_ascii_name());
            (name, ascii)
        } else {
            let name = self.short_org_name();
            let ascii = (!is_latin(&name)).then(|| self.short_org_ascii_name());
            (name, ascii)
        };
        dedup(name, ascii)
    }

    pub(crate) fn full_name_expansion(&self) -> String {
        match self.full_name_set() {
            (name, Some(ascii)) if !ascii.is_empty() => format!("{name} ({ascii})"),
            (name, _) => name,
        }
    }

    pub(crate) fn full_name_set(&self) -> (String, Option<String>) {
        let name = self.full_name();
        let (name, ascii) = match name.is_empty() {
            false => {
                let ascii = (!is_latin(&name)).then(|| self.full_ascii_name());
                (name, ascii)
            }
            true => (self.full_org_name(), Some(self.full_org_ascii_name())),
        };
        dedup(name, ascii)
    }

    pub(crate) fn full_name(&self) -> String {
        if let Some(fullname) = self.get("fullname").filter(|f| !f.is_empty()) {
            return fullname.to_owned();
        }
        let mut initials = self.initials();
        if let Some(i) = &mut initials
            && !i.is_empty()
            && !i.ends_with('.')
            && is_latin(i)
        {
            i.push('.');
        }
        join_parts((initials, self.get("surname").map(str::to_owned)), " ")
    }

    pub(crate) fn full_ascii_name(&self) -> String {
        let full = match self.get("asciiFullname").filter(|f| !f.is_empty()) {
            Some(fullname) => fullname.to_owned(),
            None => {
                let mut initials = self
                    .get("asciiInitials")
                    .filter(|i| !i.is_empty())
                    .map(str::to_owned)
                    .or_else(|| self.initials());
                let surname = self
                    .get("asciiSurname")
                    .filter(|s| !s.is_empty())
                    .or_else(|| self.get("surname"));
                if let Some(i) = &mut initials
                    && !i.is_empty()
                    && !i.ends_with('.')
                {
                    i.push('.');
                }
                join_parts((initials, surname.map(str::to_owned)), " ")
            }
        };
        match full.is_empty() {
            true => self.full_name(),
            false => full,
        }
    }

    pub(crate) fn full_org_ascii_name(&self) -> String {
        let Some(org) = self.organization() else {
            return String::new();
        };
        let text = text(org).unwrap_or_default();
        match is_latin(&text) {
            true => text,
            false => org.attr("ascii").unwrap_or_default().to_owned(),
        }
    }

    pub(crate) fn short_org_name_set(&self) -> (String, Option<String>) {
        let name = self.short_org_name();
        let ascii = match !name.is_empty() && !is_latin(&name) {
            true => Some(self.short_org_ascii_name()),
            false => None,
        };
        dedup(name, ascii)
    }

    fn get(&self, name: &str) -> Option<&'a str> {
        self.node.attr(name)
    }

    fn initials(&self) -> Option<String> {
        let initials = self.get("initials")?;
        Some(match self.old_rfc && !initials.is_empty() {
            true => initials.split('.').next().unwrap_or_default().to_owned(),
            false => initials.to_owned(),
        })
    }

    pub(crate) fn short_name(&self) -> String {
        join_parts(self.short_name_parts(), " ")
    }

    pub(crate) fn short_ascii_name(&self) -> String {
        join_parts(self.short_ascii_name_parts(), " ")
    }

    fn organization(&self) -> Option<&'a dyn Node> {
        self.node.find("organization")
    }

    pub(crate) fn full_org_name(&self) -> String {
        self.organization().and_then(text).unwrap_or_default()
    }
}

fn join_parts(parts: (Option<String>, Option<String>), sep: &str) -> String {
    [parts.0, parts.1]
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(sep)
}

fn dedup(name: String, ascii: Option<String>) -> (String, Option<String>) {
    match ascii {
        Some(a) if a == name => (name, None),
        ascii => (name, ascii),
    }
}

/// "A. B. Surname" from a Latin full name
fn split_fullname(fullname: &str) -> (Option<String>, Option<String>) {
    let parts = fullname.split_whitespace().collect::<Vec<_>>();
    if parts.len() <= 1 {
        return (None, Some(fullname.to_owned()));
    }
    let initials = parts[..parts.len() - 1]
        .iter()
        .map(|n| {
            let mut chars = n.chars();
            let first = chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>())
                .unwrap_or_default();
            match chars.next().is_some() {
                true => format!("{first}."),
                false => n.to_uppercase(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (Some(initials), Some(parts[parts.len() - 1].to_owned()))
}
