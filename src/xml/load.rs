use std::{
    collections::HashMap,
    fs::read_to_string,
    io,
    mem::take,
    ops::Range,
    path::{Path, PathBuf},
};

use super::LoadOptions;

/// Process XML text that needs no external resources (entities from its own DTD only)
pub(crate) fn load_str(source: &str) -> Result<String, LoadError> {
    Loaded::new(&LoadOptions::default(), source, None, false)
        .map(|loaded| loaded.text)
        .map_err(|failure| failure.error)
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum LoadError {
    #[error("{path}: {error}")]
    Io { path: String, error: io::Error },
    #[error("unable to resolve {0:?} (not found locally or in the cache)")]
    NotFound(String),
    #[error("{0}")]
    Syntax(String),
}

impl LoadError {
    fn io(path: &Path, error: io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            error,
        }
    }

    fn syntax(message: impl Into<String>) -> Self {
        Self::Syntax(message.into())
    }
}

/// Self-contained XML text, with a map back to the document's source
#[derive(Debug)]
pub(crate) struct Loaded {
    pub text: String,
    pub map: SourceMap,
}

impl Loaded {
    /// Load an RFCXML document (or, if not `document`, a fragment) into self-contained XML text
    ///
    /// Relative references resolve against `dir` (the current directory if `None`). For a
    /// document, PIs before the root element (such as `<?rfc toc="yes"?>`) are kept, as `prolog`
    /// PIs at the start of the root element.
    ///
    /// instant-xml handles elements, text, CDATA and comments, but not DTDs, entity references
    /// beyond the predefined ones, or processing instructions. This does what lxml does for
    /// xml2rfc at parse time: it expands entities declared in the DTD (internal and external
    /// subset, parameter entities, and external entities such as bibxml references); keeps
    /// comments and processing instructions as pseudo-elements, since xml2rfc's output depends on
    /// them; and performs XInclude, adding `xml:base` to the included root element.
    pub(crate) fn new(
        options: &LoadOptions,
        source: &str,
        dir: Option<&Path>,
        document: bool,
    ) -> Result<Self, LoadFailure> {
        let dir = dir.unwrap_or_else(|| Path::new(".")).to_owned();
        Loader::new(options, source).run(source, &Base::File(dir), document)
    }
}

/// Maps offsets in loaded text to offsets in the document's source
///
/// Content that came from entities or includes maps to the reference that brought it in.
#[derive(Clone, Debug, Default)]
pub(crate) struct SourceMap {
    segments: Vec<Segment>,
}

impl SourceMap {
    /// The range in the source of a range in the loaded text
    ///
    /// For text copied from the source, that's the same text; for text from an entity or include,
    /// the reference to it.
    pub(crate) fn source_range(&self, out: Range<usize>) -> Option<Range<usize>> {
        let i = self
            .segments
            .partition_point(|s| s.out <= out.start)
            .checked_sub(1)?;
        let segment = self.segments[i];
        if !segment.verbatim {
            return Some(segment.src..segment.src + segment.len.max(1));
        }
        let start = segment.src + (out.start - segment.out);
        let end = match self.source_offset(out.end) {
            Some(end) if end > start => end,
            _ => start + 1,
        };
        Some(start..end)
    }

    /// The offset in the source of offset `out` in the loaded text
    pub(crate) fn source_offset(&self, out: usize) -> Option<usize> {
        let i = self
            .segments
            .partition_point(|s| s.out <= out)
            .checked_sub(1)?;
        let segment = self.segments[i];
        Some(match segment.verbatim {
            true => segment.src + (out - segment.out),
            false => segment.src,
        })
    }

    /// Note that `len` bytes were inserted at `at` in the loaded text
    ///
    /// They stand for the source at `at`.
    fn inserted(&mut self, at: usize, len: usize) {
        let Some(src) = self.source_offset(at) else {
            return;
        };
        let i = self.segments.partition_point(|s| s.out < at);
        for segment in &mut self.segments[i..] {
            segment.out += len;
        }
        let point = Segment {
            out: at,
            src,
            verbatim: false,
            len: 1,
        };
        let after = Segment {
            out: at + len,
            src,
            verbatim: true,
            len: 0,
        };
        self.segments.splice(i..i, [point, after]);
    }
}

#[derive(Clone, Copy, Debug)]
struct Segment {
    /// Where this segment starts in the loaded text
    out: usize,
    /// Where it starts in the source
    src: usize,
    /// Whether the text is copied from the source
    ///
    /// If so, offsets inside it map one to one; otherwise it stands for the `len` bytes of the
    /// source at `src`, such as an entity reference.
    verbatim: bool,
    len: usize,
}

fn after<'s>(text: &'s str, end: &str) -> Result<&'s str, LoadError> {
    let pos = text
        .find(end)
        .ok_or_else(|| LoadError::syntax(format!("missing {end:?}")))?;
    Ok(&text[pos + end.len()..])
}

/// A [`LoadError`], with where in the document's source it happened (if known)
#[derive(Debug)]
pub(crate) struct LoadFailure {
    pub error: LoadError,
    pub span: Option<Range<usize>>,
}

struct Loader<'a> {
    options: &'a LoadOptions,
    entities: HashMap<String, Entity>,
    depth: usize,
    /// PIs before the root element (other than the XML declaration), as (target, data)
    prolog_pis: Vec<(String, String)>,
    /// The address range of the document's source, to tell where a `&str` comes from
    source: Range<usize>,
    map: SourceMap,
    /// Where in the source the (innermost) error happened
    error_at: Option<Range<usize>>,
}

impl<'a> Loader<'a> {
    fn new(options: &'a LoadOptions, source: &str) -> Self {
        let start = source.as_ptr() as usize;
        Self {
            options,
            entities: HashMap::new(),
            depth: 0,
            prolog_pis: Vec::new(),
            source: start..start + source.len(),
            map: SourceMap::default(),
            error_at: None,
        }
    }

    fn run(
        &mut self,
        source: &str,
        base: &Base,
        keep_prolog_pis: bool,
    ) -> Result<Loaded, LoadFailure> {
        let mut out = String::with_capacity(source.len());
        let result = self.prolog(source, base).and_then(|body| {
            self.expand(body, base, &mut out)?;
            if keep_prolog_pis {
                self.insert_prolog_pis(&mut out)?;
            }
            Ok(())
        });
        match result {
            Ok(()) => Ok(Loaded {
                text: out,
                map: take(&mut self.map),
            }),
            Err(error) => Err(LoadFailure {
                error,
                span: self.error_at.take(),
            }),
        }
    }

    /// Where `at` (a slice of the document's source) is in it
    fn offset_of(&self, at: &str) -> Option<usize> {
        let addr = at.as_ptr() as usize;
        (self.source.start..=self.source.end)
            .contains(&addr)
            .then(|| addr - self.source.start)
    }

    /// Note that an error is about `at`, unless a more precise place is known
    fn error_at(&mut self, at: &str) {
        if self.error_at.is_none() {
            self.error_at = self
                .offset_of(at)
                .map(|start| start..start + at.len().max(1));
        }
    }

    /// Note that what is appended to `out` next comes from `at` in the document's source
    ///
    /// This is verbatim text or not, and only for the document itself, not for entities or
    /// includes.
    fn mark(&mut self, out: &str, at: &str, verbatim: bool) {
        if self.depth != 1 {
            return;
        }
        if let Some(src) = self.offset_of(at) {
            self.map.segments.push(Segment {
                out: out.len(),
                src,
                verbatim,
                len: at.len(),
            });
        }
    }

    /// Skip what comes before the root element, processing the DOCTYPE
    ///
    /// That is the XML declaration, comments, PIs and the DOCTYPE; this returns the text starting
    /// at the root element.
    fn prolog<'s>(&mut self, source: &'s str, base: &Base) -> Result<&'s str, LoadError> {
        let mut rest = source.trim_start_matches('\u{feff}');
        loop {
            rest = rest.trim_start();
            let at = rest;
            match self.prolog_item(&mut rest, base) {
                Ok(true) => {}
                Ok(false) => return Ok(rest),
                Err(e) => {
                    self.error_at(at.get(..1).unwrap_or(at));
                    return Err(e);
                }
            }
        }
    }

    /// Skip or process one item of the prolog; false at the root element
    fn prolog_item(&mut self, rest: &mut &str, base: &Base) -> Result<bool, LoadError> {
        {
            if let Some(pi) = rest.strip_prefix("<?") {
                let end = pi
                    .find("?>")
                    .ok_or_else(|| LoadError::syntax("unterminated PI"))?;
                let content = &pi[..end];
                let (target, data) = match content.find(char::is_whitespace) {
                    Some(i) => (&content[..i], content[i..].trim_start()),
                    None => (content, ""),
                };
                if !target.eq_ignore_ascii_case("xml") {
                    self.prolog_pis.push((target.to_owned(), data.to_owned()));
                }
                *rest = after(rest, "?>")?;
            } else if rest.starts_with("<!--") {
                *rest = after(rest, "-->")?;
            } else if let Some(doctype) = rest.strip_prefix("<!DOCTYPE") {
                *rest = self.doctype(doctype, base)?;
            } else {
                return Ok(false);
            }
            Ok(true)
        }
    }

    /// Parse a DOCTYPE (after `<!DOCTYPE`); returns the text after it
    fn doctype<'s>(&mut self, text: &'s str, base: &Base) -> Result<&'s str, LoadError> {
        let mut rest = text.trim_start();
        // Root element name
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '[' || c == '>')
            .ok_or_else(|| LoadError::syntax("unterminated DOCTYPE"))?;
        rest = rest[end..].trim_start();

        let external = match ExternalId::parse(rest)? {
            Some((id, after)) => {
                rest = after.trim_start();
                Some(id)
            }
            None => None,
        };

        if let Some(subset) = rest.strip_prefix('[') {
            let end = subset
                .find("]")
                .ok_or_else(|| LoadError::syntax("unterminated DOCTYPE internal subset"))?;
            // Internal subset declarations take precedence over the external subset
            self.declarations(&subset[..end], base)?;
            rest = subset[end + 1..].trim_start();
        }

        rest = rest
            .strip_prefix('>')
            .ok_or_else(|| LoadError::syntax("expected > after DOCTYPE"))?;

        if let Some(external) = external {
            let (text, base) = self.resolve(&external.system, base)?;
            self.declarations(&text, &base)?;
        }

        Ok(rest)
    }

    /// Process markup declarations: collect entities, expand parameter entity references
    fn declarations(&mut self, text: &str, base: &Base) -> Result<(), LoadError> {
        let mut params = HashMap::<String, Entity>::new();
        let mut rest = text;
        loop {
            rest = rest.trim_start();
            if rest.is_empty() {
                return Ok(());
            } else if rest.starts_with("<!--") {
                rest = after(rest, "-->")?;
            } else if rest.starts_with("<?") {
                rest = after(rest, "?>")?;
            } else if let Some(text) = rest.strip_prefix("<!ENTITY") {
                let (end, decl) = EntityDecl::parse(text, base)?;
                rest = &text[end..];
                let entities = match decl.parameter {
                    true => &mut params,
                    false => &mut self.entities,
                };
                entities.entry(decl.name).or_insert(decl.entity);
            } else if rest.starts_with("<!") {
                // ELEMENT, ATTLIST, NOTATION: not needed
                rest = skip_decl(rest)?;
            } else if let Some(reference) = rest.strip_prefix('%') {
                let end = reference
                    .find(';')
                    .ok_or_else(|| LoadError::syntax("unterminated parameter entity reference"))?;
                let name = &reference[..end];
                rest = &reference[end + 1..];
                match params.get(name).cloned() {
                    Some(Entity::External { uri, base }) => {
                        let (text, base) = self.resolve(&uri, &base)?;
                        self.declarations(&text, &base)?;
                    }
                    Some(Entity::Internal(text)) => self.declarations(&text, base)?,
                    None => {
                        return Err(LoadError::syntax(format!(
                            "undeclared parameter entity %{name};"
                        )));
                    }
                }
            } else {
                return Err(LoadError::syntax(format!(
                    "unexpected text in DTD: {:?}",
                    &rest[..rest.len().min(40)]
                )));
            }
        }
    }

    /// Copy `text` to `out`, expanding entities, includes and XIncludes, and removing PIs
    fn expand(&mut self, text: &str, base: &Base, out: &mut String) -> Result<(), LoadError> {
        self.depth += 1;
        if self.depth > 32 {
            return Err(LoadError::syntax("entity or include nesting too deep"));
        }

        let mut rest = text;
        while let Some(pos) = rest.find(['<', '&']) {
            self.mark(out, rest, true);
            out.push_str(&rest[..pos]);
            rest = &rest[pos..];
            let at = rest;
            if let Err(e) = self.markup(&mut rest, base, out) {
                self.error_at(&at[..1]);
                return Err(e);
            }
        }

        self.mark(out, rest, true);
        out.push_str(rest);
        self.depth -= 1;
        Ok(())
    }

    /// Copy the markup at the start of `rest` (`<...` or `&...;`) to `out`, and skip it
    fn markup(&mut self, rest: &mut &str, base: &Base, out: &mut String) -> Result<(), LoadError> {
        if rest.starts_with("<!--") {
            let end = rest
                .find("-->")
                .ok_or_else(|| LoadError::syntax("unterminated comment"))?;
            // Kept as a pseudo-element: instant-xml would drop it, and the whitespace
            // around comments affects xml2rfc's output
            self.mark(out, &rest[..end + 3], false);
            out.push_str("<comment xmlns=\"urn:rfc-tools:pseudo\">");
            out.push_str(&escape_text(&rest[4..end]));
            out.push_str("</comment>");
            *rest = &rest[end + 3..];
        } else if rest.starts_with("<![CDATA[") {
            let end = rest
                .find("]]>")
                .ok_or_else(|| LoadError::syntax("unterminated CDATA section"))?;
            self.mark(out, rest, true);
            out.push_str(&rest[..end + 3]);
            *rest = &rest[end + 3..];
        } else if rest.starts_with("<?") {
            let end = rest
                .find("?>")
                .ok_or_else(|| LoadError::syntax("unterminated processing instruction"))?;
            self.mark(out, &rest[..end + 2], false);
            let pi = &rest[2..end];
            *rest = &rest[end + 2..];
            let (target, data) = match pi.find(char::is_whitespace) {
                Some(i) => (&pi[..i], pi[i..].trim_start()),
                None => (pi, ""),
            };
            out.push_str("<pi xmlns=\"urn:rfc-tools:pseudo\" target=\"");
            out.push_str(&escape_text(target).replace('"', "&quot;"));
            out.push_str("\">");
            out.push_str(&escape_text(data));
            out.push_str("</pi>");
        } else if rest.starts_with('<') {
            let end = tag_end(rest)?;
            let tag = &rest[..end];
            *rest = &rest[end..];
            match xinclude_href(tag) {
                Some(href) => {
                    self.mark(out, tag, false);
                    let href = decode_attr(&href);
                    let (text, inc_base) = self
                        .resolve(&href, base)
                        .inspect_err(|_| self.error_at(tag))?;
                    let body = Loader::strip_prolog(&text)?;
                    let mut included = String::new();
                    self.expand(body.trim_end(), &inc_base, &mut included)?;
                    out.push_str(&with_xml_base(&included, &href));
                }
                None => self.expand_entities_in_tag(tag, base, out)?,
            }
        } else {
            // Entity or character reference
            let end = rest
                .find(';')
                .ok_or_else(|| LoadError::syntax("unterminated entity reference"))?;
            let name = &rest[1..end];
            let reference = &rest[..end + 1];
            *rest = &rest[end + 1..];
            self.mark(out, reference, false);
            if let Err(e) = self.entity(name, reference, base, out) {
                self.error_at(reference);
                return Err(e);
            }
        }
        Ok(())
    }

    fn expand_entities_in_tag(
        &mut self,
        tag: &str,
        base: &Base,
        out: &mut String,
    ) -> Result<(), LoadError> {
        let mut rest = tag;
        while let Some(pos) = rest.find('&') {
            self.mark(out, rest, true);
            out.push_str(&rest[..pos]);
            rest = &rest[pos..];
            let end = rest
                .find(';')
                .ok_or_else(|| LoadError::syntax("unterminated entity reference"))?;
            let name = &rest[1..end];
            let reference = &rest[..end + 1];
            rest = &rest[end + 1..];
            self.mark(out, reference, false);
            if let Err(e) = self.entity(name, reference, base, out) {
                self.error_at(reference);
                return Err(e);
            }
        }
        self.mark(out, rest, true);
        out.push_str(rest);
        Ok(())
    }

    fn entity(
        &mut self,
        name: &str,
        reference: &str,
        base: &Base,
        out: &mut String,
    ) -> Result<(), LoadError> {
        if name.starts_with('#') || matches!(name, "amp" | "lt" | "gt" | "quot" | "apos") {
            out.push_str(reference);
            return Ok(());
        }

        match self.entities.get(name).cloned() {
            Some(Entity::Internal(value)) => self.expand(&value, base, out),
            Some(Entity::External {
                uri,
                base: decl_base,
            }) => {
                let (text, base) = self.resolve(&uri, &decl_base)?;
                // An external parsed entity is everything after its text declaration
                self.expand(strip_text_decl(&text), &base, out)
            }
            None => Err(LoadError::syntax(format!("undeclared entity &{name};"))),
        }
    }

    /// Strip an XML declaration (text declaration) and other prolog items
    fn strip_prolog(text: &str) -> Result<&str, LoadError> {
        let mut rest = text.trim_start_matches('\u{feff}');
        loop {
            let trimmed = rest.trim_start();
            // Only the root element is included: like libxml2, drop PIs and comments around it
            if trimmed.starts_with("<?") {
                rest = after(trimmed, "?>")?;
            } else if trimmed.starts_with("<!--") {
                rest = after(trimmed, "-->")?;
            } else {
                return Ok(match trimmed.starts_with('<') {
                    true => trimmed,
                    false => rest,
                });
            }
        }
    }

    /// Read an external resource
    ///
    /// That is a local file relative to `base`, a file shipped with xml2rfc, or a cached copy of a
    /// remote resource.
    fn resolve(&self, uri: &str, base: &Base) -> Result<(String, Base), LoadError> {
        let remote = uri.contains("://");
        if !remote {
            let local = match base {
                Base::File(dir) => Some(dir.join(uri)),
                Base::Url => None,
            };

            if let Some(path) = local.filter(|path| path.exists()) {
                let text = read_to_string(&path).map_err(|e| LoadError::io(&path, e))?;
                let dir = path.parent().unwrap_or_else(|| Path::new(".")).to_owned();
                return Ok((text, Base::File(dir)));
            }
        }

        let name = file_name(uri);
        if let Some((_, text)) = BUILTIN_FILES.iter().find(|(file, _)| *file == name) {
            return Ok(((*text).to_owned(), base.clone()));
        }

        for dir in &self.options.cache_dirs {
            let path = dir.join(name);
            if path.exists() {
                let text = read_to_string(&path).map_err(|e| LoadError::io(&path, e))?;
                let base = match remote {
                    true => Base::Url,
                    false => Base::File(dir.clone()),
                };
                return Ok((text, base));
            }
        }

        Err(LoadError::NotFound(uri.to_owned()))
    }

    /// Put PIs from before the root element at the start of its content, marked as such
    fn insert_prolog_pis(&mut self, out: &mut String) -> Result<(), LoadError> {
        if self.prolog_pis.is_empty() {
            return Ok(());
        }
        let start = out.find('<').unwrap_or(0);
        let end = start + tag_end(&out[start..])?;
        if out[..end].ends_with("/>") {
            return Ok(());
        }
        let mut inserted = String::new();
        for (target, data) in &self.prolog_pis {
            inserted.push_str("<pi xmlns=\"urn:rfc-tools:pseudo\" prolog=\"true\" target=\"");
            inserted.push_str(&escape_text(target).replace('"', "&quot;"));
            inserted.push_str("\">");
            inserted.push_str(&escape_text(data));
            inserted.push_str("</pi>");
        }
        out.insert_str(end, &inserted);
        self.map.inserted(end, inserted.len());
        Ok(())
    }
}

#[derive(Clone, Debug)]
enum Entity {
    Internal(String),
    External { uri: String, base: Base },
}

#[derive(Clone, Debug)]
enum Base {
    File(PathBuf),
    Url,
}

struct ExternalId {
    system: String,
}

impl ExternalId {
    /// Parse `SYSTEM "uri"` or `PUBLIC "id" "uri"`
    fn parse(text: &str) -> Result<Option<(Self, &str)>, LoadError> {
        let (rest, public) = if let Some(rest) = text.strip_prefix("SYSTEM") {
            (rest, false)
        } else if let Some(rest) = text.strip_prefix("PUBLIC") {
            (rest, true)
        } else {
            return Ok(None);
        };

        let mut rest = rest.trim_start();
        if public {
            let (_, after) = quoted(rest)?;
            rest = after.trim_start();
        }

        let (system, rest) = quoted(rest)?;
        Ok(Some((
            Self {
                system: system.to_owned(),
            },
            rest,
        )))
    }
}

fn quoted(text: &str) -> Result<(&str, &str), LoadError> {
    let quote = text
        .chars()
        .next()
        .filter(|c| *c == '"' || *c == '\'')
        .ok_or_else(|| LoadError::syntax("expected a quoted string"))?;
    let body = &text[1..];
    let end = body
        .find(quote)
        .ok_or_else(|| LoadError::syntax("unterminated quoted string"))?;
    Ok((&body[..end], &body[end + 1..]))
}

/// An entity declaration
struct EntityDecl {
    /// Whether it declares a parameter entity (`%name;`)
    parameter: bool,
    name: String,
    entity: Entity,
}

impl EntityDecl {
    /// Parse an entity declaration after `<!ENTITY`, returning the length consumed
    fn parse(text: &str, base: &Base) -> Result<(usize, Self), LoadError> {
        let mut rest = text.trim_start();
        let parameter = match rest.strip_prefix('%') {
            Some(after) => {
                rest = after.trim_start();
                true
            }
            None => false,
        };

        let end = rest
            .find(char::is_whitespace)
            .ok_or_else(|| LoadError::syntax("bad entity declaration"))?;
        let name = rest[..end].to_owned();
        rest = rest[end..].trim_start();

        let entity = match ExternalId::parse(rest)? {
            Some((id, after)) => {
                rest = after;
                Entity::External {
                    uri: id.system,
                    base: base.clone(),
                }
            }
            None => {
                let (value, after) = quoted(rest)?;
                rest = after;
                Entity::Internal(value.to_owned())
            }
        };

        let end = rest
            .find('>')
            .ok_or_else(|| LoadError::syntax("unterminated entity declaration"))?;
        rest = &rest[end + 1..];
        Ok((
            text.len() - rest.len(),
            Self {
                parameter,
                name,
                entity,
            },
        ))
    }
}

/// Skip a markup declaration such as `<!ATTLIST ...>`, honoring quotes
fn skip_decl(text: &str) -> Result<&str, LoadError> {
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Ok(&text[i + 1..]),
            _ => {}
        }
    }
    Err(LoadError::syntax("unterminated markup declaration"))
}

fn escape_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Length of a start or end tag, honoring quoted attribute values
fn tag_end(text: &str) -> Result<usize, LoadError> {
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Ok(i + 1),
            _ => {}
        }
    }
    Err(LoadError::syntax("unterminated tag"))
}

/// If `tag` is an `<xi:include .../>` (or `<include xmlns="...XInclude"/>`), its `href`
fn xinclude_href(tag: &str) -> Option<String> {
    let name_end = tag[1..]
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .map(|i| i + 1)?;
    let name = &tag[1..name_end];
    let is_include = name == "xi:include" || (name == "include" && tag.contains(XINCLUDE_NS));
    if !is_include {
        return None;
    }
    pseudo_attr(&tag[name_end..], "href")
}

const XINCLUDE_NS: &str = "http://www.w3.org/2001/XInclude";

fn pseudo_attr(text: &str, name: &str) -> Option<String> {
    let mut rest = text;
    while let Some(pos) = rest.find(name) {
        let after = rest[pos + name.len()..].trim_start();
        let boundary = pos == 0 || rest[..pos].ends_with(char::is_whitespace);
        if let (true, Some(value)) = (boundary, after.strip_prefix('='))
            && let Ok((value, _)) = quoted(value.trim_start())
        {
            return Some(value.to_owned());
        }
        rest = &rest[pos + name.len()..];
    }
    None
}

fn decode_attr(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Add `xml:base` to the first start tag in `xml`
fn with_xml_base(xml: &str, href: &str) -> String {
    // libxml2 sets the relative URI of the included document, but leaves it out if that has
    // no slash (a file in the same directory)
    let relative = href.trim_start_matches("./");
    if !href.contains("://") && !relative.contains('/') {
        return xml.to_owned();
    }
    let Some(start) = xml.find('<') else {
        return xml.to_owned();
    };
    let Ok(len) = tag_end(&xml[start..]) else {
        return xml.to_owned();
    };
    let tag = &xml[start..start + len];
    let insert_at = start + len - if tag.ends_with("/>") { 2 } else { 1 };
    let href = href.replace('&', "&amp;").replace('"', "&quot;");
    format!(
        "{} xml:base=\"{href}\"{}",
        &xml[..insert_at],
        &xml[insert_at..]
    )
}

/// Strip a text declaration (`<?xml ...?>`) and nothing else
fn strip_text_decl(text: &str) -> &str {
    let text = text.trim_start_matches('\u{feff}');
    match text.strip_prefix("<?xml") {
        Some(rest) if rest.starts_with(char::is_whitespace) => match rest.find("?>") {
            Some(end) => &rest[end + 2..],
            None => text,
        },
        _ => text,
    }
}

/// Entity files shipped with xml2rfc, used when a document refers to them by name
const BUILTIN_FILES: &[(&str, &str)] = &[
    (
        "rfc2629-xhtml.ent",
        include_str!("../../data/rfc2629-xhtml.ent"),
    ),
    (
        "rfc2629-other.ent",
        include_str!("../../data/rfc2629-other.ent"),
    ),
];

/// Last path segment of a URI or path, ignoring any query or fragment
fn file_name(uri: &str) -> &str {
    let uri = uri.split(['?', '#']).next().unwrap_or(uri);
    uri.rsplit(['/', '\\']).next().unwrap_or(uri)
}
