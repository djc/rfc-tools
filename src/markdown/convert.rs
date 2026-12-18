use std::{
    collections::{HashMap, HashSet},
    mem::replace,
};

use super::{
    MarkdownError,
    header::idref_cleanup,
    kramdown::{
        Context,
        ast::{
            Align, Attrs, Block, BlockKind, CodeBlock, DlItem, Item, List, Span, SpanKind, Table,
            get_attr, set_attr, take_attr,
        },
    },
};
use crate::xml::{self, Content, Node, model};

macro_rules! accept {
    ($($parent:literal $ty:ty: [$($variant:ident),*];)*) => {
        $(
            impl Accept for $ty {
                const PARENT: &'static str = $parent;

                #[allow(unreachable_patterns)]
                fn accept(element: Any) -> Result<Self, Any> {
                    match element {
                        $( Any::$variant(e) => Ok(e.into()), )*
                        Any::Comment(c) => Ok(Self::Comment(c)),
                        other => Err(other),
                    }
                }
            }
        )*
    };
}

accept! {
    "t" model::TChild: [Bcp14, Br, Contact, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "name" model::NameChild: [Bcp14, Br, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "dt" model::DtChild: [Bcp14, Br, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "em" model::EmChild: [Bcp14, Br, Cref, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "strong" model::StrongChild: [Bcp14, Br, Cref, Em, Eref, Iref, Sub, Sup, Tt, Xref];
    "tt" model::TtChild: [Bcp14, Br, Cref, Em, Eref, Iref, Strong, Sub, Sup, Xref];
    "sub" model::SubChild: [Bcp14, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "sup" model::SupChild: [Bcp14, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "xref" model::XrefChild: [Em, Strong, Sub, Sup, Tt];
    "cref" model::CrefChild: [Br, Em, Eref, Strong, Sub, Sup, Tt, Xref];
    "li" model::LiChild: [Artwork, Blockquote, Dl, Figure, Ol, Sourcecode, T, Table, Ul,
        Bcp14, Br, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "dd" model::DdChild: [Artwork, Aside, Blockquote, Dl, Figure, Ol, Sourcecode, T, Table, Ul,
        Bcp14, Br, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "td" model::TdChild: [Bcp14, Br, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "th" model::ThChild: [Bcp14, Br, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "blockquote" model::BlockquoteChild: [Artwork, Dl, Figure, Ol, Sourcecode, T, Ul,
        Bcp14, Br, Cref, Em, Eref, Iref, Strong, Sub, Sup, Tt, Xref];
    "aside" model::AsideChild: [Artwork, Dl, Figure, Ol, T, Table, Ul];
    "section" model::SectionChild: [Artwork, Aside, Blockquote, Dl, Figure, Ol, Sourcecode, T,
        Table, Ul];
    "abstract" model::AbstractChild: [Dl, Ol, T, Ul];
    "note" model::NoteChild: [Dl, Ol, T, Ul];
}

/// A child enum of the model that accepts some of the elements in `Any`
#[allow(clippy::result_large_err)] // the rejected element is only used for its tag
pub(crate) trait Accept: Sized {
    const PARENT: &'static str;
    fn accept(element: Any) -> Result<Self, Any>;
}

/// Every element the converter produces in content positions
pub(crate) enum Any {
    T(model::T),
    Ul(model::Ul),
    Ol(model::Ol),
    Dl(model::Dl),
    Figure(model::Figure),
    Artwork(model::Artwork),
    Sourcecode(model::Sourcecode),
    Table(model::Table),
    Blockquote(model::Blockquote),
    Aside(model::Aside),
    Em(model::Em),
    Strong(model::Strong),
    Tt(model::Tt),
    Sub(model::Sub),
    Sup(model::Sup),
    Bcp14(model::Bcp14),
    Xref(model::Xref),
    Eref(model::Eref),
    Br(model::Br),
    Iref(model::Iref),
    Cref(model::Cref),
    Contact(model::Contact),
    Comment(xml::mixed::Comment),
}

impl Any {
    fn tag(&self) -> &'static str {
        match self {
            Self::T(_) => "t",
            Self::Ul(_) => "ul",
            Self::Ol(_) => "ol",
            Self::Dl(_) => "dl",
            Self::Figure(_) => "figure",
            Self::Artwork(_) => "artwork",
            Self::Sourcecode(_) => "sourcecode",
            Self::Table(_) => "table",
            Self::Blockquote(_) => "blockquote",
            Self::Aside(_) => "aside",
            Self::Em(_) => "em",
            Self::Strong(_) => "strong",
            Self::Tt(_) => "tt",
            Self::Sub(_) => "sub",
            Self::Sup(_) => "sup",
            Self::Bcp14(_) => "bcp14",
            Self::Xref(_) => "xref",
            Self::Eref(_) => "eref",
            Self::Br(_) => "br",
            Self::Iref(_) => "iref",
            Self::Cref(_) => "cref",
            Self::Contact(_) => "contact",
            Self::Comment(_) => "#comment",
        }
    }

    fn node(&mut self) -> &mut dyn Node {
        match self {
            Self::T(e) => e,
            Self::Ul(e) => e,
            Self::Ol(e) => e,
            Self::Dl(e) => e,
            Self::Figure(e) => e,
            Self::Artwork(e) => e,
            Self::Sourcecode(e) => e,
            Self::Table(e) => e,
            Self::Blockquote(e) => e,
            Self::Aside(e) => e,
            Self::Em(e) => e,
            Self::Strong(e) => e,
            Self::Tt(e) => e,
            Self::Sub(e) => e,
            Self::Sup(e) => e,
            Self::Bcp14(e) => e,
            Self::Xref(e) => e,
            Self::Eref(e) => e,
            Self::Br(e) => e,
            Self::Iref(e) => e,
            Self::Cref(e) => e,
            Self::Contact(e) => e,
            Self::Comment(e) => e,
        }
    }

    fn is_inline(&self) -> bool {
        matches!(
            self,
            Self::Em(_)
                | Self::Strong(_)
                | Self::Tt(_)
                | Self::Sub(_)
                | Self::Sup(_)
                | Self::Bcp14(_)
                | Self::Xref(_)
                | Self::Eref(_)
                | Self::Br(_)
                | Self::Iref(_)
                | Self::Cref(_)
                | Self::Contact(_)
        )
    }

    /// Accept a block, wrapping inline elements in a `<t>` as the conversion to v3 does
    ///
    /// Inline elements at block level come from block-level HTML.
    fn accept_wrapped<C: Accept>(self, line: usize) -> Result<Content<C>, MarkdownError> {
        if !self.is_inline() {
            return self.accept(line);
        }
        let mut t = model::T::default();
        t.content.push(self.accept(line)?);
        Self::T(t).accept(line)
    }

    fn accept<C: Accept>(self, line: usize) -> Result<Content<C>, MarkdownError> {
        C::accept(self).map(Content::Element).map_err(|element| {
            MarkdownError::new(
                line,
                format!("<{}> is not allowed in <{}>", element.tag(), C::PARENT),
            )
            .at(format!("<{}", element.tag()))
        })
    }

    /// An inline element back from a `<t>` child
    fn from_t_child(child: model::TChild) -> Result<Self, MarkdownError> {
        Ok(match child {
            model::TChild::Bcp14(e) => Self::Bcp14(e),
            model::TChild::Br(e) => Self::Br(e),
            model::TChild::Contact(e) => Self::Contact(e),
            model::TChild::Cref(e) => Self::Cref(e),
            model::TChild::Em(e) => Self::Em(e),
            model::TChild::Eref(e) => Self::Eref(e),
            model::TChild::Iref(e) => Self::Iref(e),
            model::TChild::Strong(e) => Self::Strong(e),
            model::TChild::Sub(e) => Self::Sub(e),
            model::TChild::Sup(e) => Self::Sup(e),
            model::TChild::Tt(e) => Self::Tt(e),
            model::TChild::Xref(e) => Self::Xref(e),
            model::TChild::Comment(e) => Self::Comment(e),
            other => return Err(MarkdownError::new(0, format!("unexpected {other:?}"))),
        })
    }
}

/// Converts the kramdown element tree into the RFCXML model
///
/// This follows kramdown-rfc's converter (`Kramdown::Converter::Rfc2629`), which writes RFCXML
/// with some v2 vocabulary (`<list>`, `<texttable>`, `<spanx>`, `<vspace>`), and xml2rfc's
/// conversion of that into v3, so that the result is the v3 document xml2rfc would render.
/// Attributes from attribute lists pass through to the RFCXML element, as with kramdown-rfc, but
/// only those the v3 schema allows.
pub(crate) struct Converter<'a> {
    ctx: &'a Context,
    /// kramdown's `@used_ids`, for generated section anchors
    used_ids: HashMap<String, usize>,
    footnote_names: HashSet<String>,
    /// kramdown-rfc's indentation for the children of the current block
    ///
    /// It ends up as text where the conversion to v3 wraps inline elements in a `<t>`.
    indent: usize,
}

impl<'a> Converter<'a> {
    pub(crate) fn new(ctx: &'a Context) -> Self {
        Self {
            ctx,
            used_ids: HashMap::new(),
            footnote_names: HashSet::new(),
            indent: 0,
        }
    }

    /// Blocks of a part without headers (abstract, notes)
    pub(crate) fn flat_blocks<C: Accept>(
        &mut self,
        blocks: &[Block],
        what: &str,
    ) -> Result<Vec<Content<C>>, MarkdownError> {
        let mut out = Vec::new();
        for block in blocks {
            if let BlockKind::Header(_) = block.kind {
                return Err(MarkdownError::new(
                    block.line,
                    format!("headings are not allowed in {what}"),
                ));
            }
            for element in self.block(block)? {
                out.push(element.accept_wrapped(block.line)?);
            }
        }
        Ok(out)
    }

    /// The sections of the middle or back part
    pub(crate) fn sections(
        &mut self,
        blocks: &[Block],
    ) -> Result<Vec<model::Section>, MarkdownError> {
        let mut done = Vec::new();
        let mut stack = Vec::new();
        for block in blocks {
            if let BlockKind::Header(header) = &block.kind {
                // kramdown-rfc's `end_sections`: close down to the header's level, but a header
                // that skips levels is nested in the current section
                if header.level - 1 <= stack.len() {
                    while stack.len() > header.level - 1 {
                        close(&mut stack, &mut done);
                    }
                }
                stack.push(self.section(block, header)?);
                continue;
            }
            let elements = self.block(block)?;
            if elements.is_empty() {
                continue;
            }
            let Some(section) = stack.last_mut() else {
                return Err(MarkdownError::new(
                    block.line,
                    "content before the first heading is not supported",
                ));
            };
            for element in elements {
                section.content.push(element.accept_wrapped(block.line)?);
            }
        }
        while !stack.is_empty() {
            close(&mut stack, &mut done);
        }
        Ok(done)
    }

    fn section(
        &mut self,
        block: &Block,
        header: &super::kramdown::ast::Header,
    ) -> Result<model::Section, MarkdownError> {
        let (mut attrs, _) = rfc2629_fix(&block.attrs);
        if get_attr(&attrs, "anchor").is_none() {
            let id = generate_id(&header.raw, &mut self.used_ids);
            attrs.push(("anchor".to_owned(), id));
        }
        take_attr(&mut attrs, "slugifiedName");
        let name = model::Name {
            content: self.spans(&header.spans, true)?,
            ..Default::default()
        };
        let mut section = model::Section {
            content: vec![Content::Element(model::SectionChild::Name(name))],
            ..Default::default()
        };
        apply_attrs(&mut section, &attrs, block.line)?;
        Ok(section)
    }

    /// A block as zero or more elements
    fn block(&mut self, block: &Block) -> Result<Vec<Any>, MarkdownError> {
        let line = block.line;
        Ok(match &block.kind {
            BlockKind::Blank(_)
            | BlockKind::Eob(_)
            | BlockKind::Comment(_)
            | BlockKind::XmlPi(_) => Vec::new(),
            // XML comments: kramdown-rfc copies them, and xml2rfc keeps them
            BlockKind::XmlComment(c) => vec![Any::Comment(comment(c))],
            BlockKind::P(p) => {
                if let [
                    Span {
                        kind: SpanKind::Img,
                        line,
                        ..
                    },
                ] = p.spans.as_slice()
                {
                    return Err(MarkdownError::new(*line, "images are not supported").at("!["));
                }
                let (attrs, noabbrev) = rfc2629_fix(&block.attrs);
                let mut t = model::T {
                    content: self.spans(&p.spans, noabbrev.unwrap_or(false))?,
                    ..Default::default()
                };
                apply_attrs(&mut t, &attrs, line)?;
                vec![Any::T(t)]
            }
            BlockKind::Header(_) => {
                return Err(MarkdownError::new(line, "headings are not allowed here"));
            }
            BlockKind::CodeBlock(code) => vec![self.codeblock(block, code)?],
            BlockKind::Blockquote(children) => vec![self.blockquote(block, children)?],
            // An empty <t>, as kramdown-rfc's <t><vspace blankLines="999"/></t> becomes
            BlockKind::Hr => vec![Any::T(model::T::default())],
            BlockKind::List(list) => vec![self.list(block, list)?],
            BlockKind::Dl(items) => vec![self.dl(block, items)?],
            BlockKind::Table(table) => vec![self.table(block, table)?],
            BlockKind::Math(_) => {
                return Err(MarkdownError::new(line, "math is not supported").at("$$"));
            }
            BlockKind::Raw(_) => {
                return Err(
                    MarkdownError::new(line, "{::nomarkdown} is not supported").at("{::nomarkdown")
                );
            }
            // Inline RFCXML elements at the start of a block (wrapped in <t> where needed)
            BlockKind::Html(span) => {
                let mut content = Vec::<Content<model::TChild>>::new();
                self.span(span, false, &mut content)?;
                content
                    .into_iter()
                    .filter_map(|c| match c {
                        Content::Element(e) => Some(Any::from_t_child(e)),
                        Content::Text(_) => None,
                    })
                    .collect::<Result<Vec<_>, _>>()?
            }
        })
    }

    fn codeblock(&mut self, block: &Block, code: &CodeBlock) -> Result<Any, MarkdownError> {
        let line = block.line;
        let (mut attrs, _) = rfc2629_fix(&block.attrs);
        let gi = take_attr(&mut attrs, "gi");
        let class = take_attr(&mut attrs, "class");
        let mut kind = None;
        if let Some(class) = &class {
            for cl in class.split_whitespace() {
                if let Some(t) = cl.strip_prefix("language-") {
                    kind = Some(t.to_owned());
                }
            }
        }
        if kind.as_deref() == Some("tbreak") {
            return Err(
                MarkdownError::new(line, "language-tbreak code blocks are not supported")
                    .at("tbreak"),
            );
        }

        let mut result = code.text.clone();
        if take_attr(&mut attrs, "tight").is_none() && !result.starts_with('\n') {
            result.insert(0, '\n');
        }

        let mut artwork_attrs = Attrs::new();
        attrs.retain(|(k, v)| {
            match k
                .strip_prefix("artwork-")
                .or_else(|| k.strip_prefix("sourcecode-"))
            {
                Some(name) => {
                    artwork_attrs.push((name.to_owned(), v.clone()));
                    false
                }
                None => true,
            }
        });

        if let Some(t) = kind.as_deref() {
            const TOOLS: [&str; 15] = [
                "aasvg",
                "ditaa",
                "goat",
                "math",
                "math-asciitex",
                "mermaid",
                "mscgen",
                "plantuml",
                "plantuml-utxt",
                "plantuml-ascii-art",
                "protocol",
                "protocol-aasvg",
                "protocol-goat",
                "railroad",
                "railroad-utf8",
            ];
            if TOOLS.contains(&t) {
                return Err(
                    MarkdownError::new(line, format!("{t} diagrams are not supported")).at(t),
                );
            }
            if t.ends_with("-from-yaml") {
                return Err(
                    MarkdownError::new(line, "-from-yaml code blocks are not supported")
                        .at("-from-yaml"),
                );
            }
        }
        for k in ["pre", "post"] {
            if take_attr(&mut attrs, k).is_some() {
                return Err(MarkdownError::new(
                    line,
                    format!("{k}= processing of code blocks is not supported"),
                )
                .at(format!("{k}=")));
            }
        }
        take_attr(&mut attrs, "check");
        if let Some(t) = &kind {
            artwork_attrs.insert(0, ("type".to_owned(), t.clone()));
        }

        const ARTWORK_TYPES: [&str; 5] =
            ["ascii-art", "binary-art", "call-flow", "hex-dump", "svg"];
        let gi = gi.unwrap_or_else(|| {
            let artwork = match &kind {
                None => true,
                Some(t) => {
                    ARTWORK_TYPES.contains(&t.as_str())
                        || get_attr(&artwork_attrs, "align").is_some()
                }
            };
            match artwork {
                true => "artwork".to_owned(),
                false => "sourcecode".to_owned(),
            }
        });
        if !result.ends_with('\n') {
            result.push('\n');
        }

        let mut inner = match gi.as_str() {
            "artwork" => {
                let mut a = model::Artwork {
                    content: text(result),
                    ..Default::default()
                };
                apply_attrs(&mut a, &artwork_attrs, line)?;
                Any::Artwork(a)
            }
            "sourcecode" => {
                let mut s = model::Sourcecode {
                    content: text(result),
                    ..Default::default()
                };
                apply_attrs(&mut s, &artwork_attrs, line)?;
                Any::Sourcecode(s)
            }
            other => {
                return Err(MarkdownError::new(
                    line,
                    format!("gi={other:?} is not supported on code blocks"),
                )
                .at("gi="));
            }
        };

        // The conversion to v3 moves some attributes from the figure to the artwork, and unwraps
        // a figure without an anchor or title (xml2rfc's `element_figure`)
        for name in ["align", "alt", "src"] {
            if let Some(value) = take_attr(&mut attrs, name) {
                let is_artwork = matches!(inner, Any::Artwork(_));
                let node = inner.node();
                if node.attr(name).is_none() && (is_artwork || name == "src") {
                    apply_attrs(node, &[(name.to_owned(), value)], line)?;
                }
            }
        }
        let title = take_attr(&mut attrs, "title");
        let unwrap = (get_attr(&attrs, "anchor").is_none() && title.is_none())
            || get_attr(&attrs, "suppress-title") == Some("true");
        if unwrap {
            return Ok(inner);
        }
        for name in ["height", "suppress-title", "width"] {
            take_attr(&mut attrs, name);
        }
        let mut figure = model::Figure::default();
        if let Some(title) = title {
            figure
                .content
                .push(Content::Element(model::FigureChild::Name(model::Name {
                    content: text(title),
                    ..Default::default()
                })));
        }
        apply_attrs(&mut figure, &attrs, line)?;
        figure.content.push(Content::Element(
            match replace(&mut inner, Any::Br(model::Br::default())) {
                Any::Artwork(a) => model::FigureChild::Artwork(a),
                Any::Sourcecode(s) => model::FigureChild::Sourcecode(s),
                _ => unreachable!(),
            },
        ));
        Ok(Any::Figure(figure))
    }

    fn blockquote(&mut self, block: &Block, children: &[Block]) -> Result<Any, MarkdownError> {
        let line = block.line;
        let (mut attrs, _) = rfc2629_fix(&block.attrs);
        let gi = take_attr(&mut attrs, "gi");
        match gi.as_deref() {
            // A plain block quote becomes an unbulleted list
            None | Some("ul") => {
                let mut li = model::Li::default();
                for (element, line) in self.nested(2, |this| this.nixmix(children))? {
                    li.content.push(element.accept(line)?);
                }
                // xml2rfc renders a whitespace-only `<li>` with its end tag, but `<li/>` without
                if li.content.is_empty() {
                    li.content.push(Content::Text("\n".to_owned()));
                }
                let mut ul = model::Ul {
                    empty: Some("true".to_owned()),
                    content: vec![Content::Element(model::UlChild::Li(li))],
                    ..Default::default()
                };
                apply_attrs(&mut ul, &attrs, line)?;
                Ok(Any::Ul(ul))
            }
            Some("blockquote") => {
                let mut quote = model::Blockquote::default();
                for (element, line) in self.nested(2, |this| this.nixmix(children))? {
                    quote.content.push(element.accept(line)?);
                }
                apply_attrs(&mut quote, &attrs, line)?;
                Ok(Any::Blockquote(quote))
            }
            Some("aside") => {
                let mut aside = model::Aside::default();
                let blocks = self.nested(2, |this| {
                    let mut out = Vec::new();
                    for child in children {
                        for element in this.block(child)? {
                            out.push((element, child.line));
                        }
                    }
                    Ok(out)
                })?;
                for (element, line) in blocks {
                    aside.content.push(element.accept_wrapped(line)?);
                }
                apply_attrs(&mut aside, &attrs, line)?;
                Ok(Any::Aside(aside))
            }
            Some(other) => Err(MarkdownError::new(
                line,
                format!("gi={other:?} is not supported on block quotes"),
            )
            .at("gi=")),
        }
    }

    /// Run `f` for the children of a block that kramdown-rfc indents by `by` more
    fn nested<T>(
        &mut self,
        by: usize,
        f: impl FnOnce(&mut Self) -> Result<T, MarkdownError>,
    ) -> Result<T, MarkdownError> {
        self.indent += by;
        let result = f(self);
        self.indent -= by;
        result
    }

    /// The content of a `<dd>`, `<li>` or `<blockquote>`
    ///
    /// These can't mix inline and block elements: the conversion to v3 wraps runs of inline
    /// elements in a `<t>`, which keeps the whitespace kramdown-rfc put before each of them.
    fn nixmix(&mut self, children: &[Block]) -> Result<Vec<(Any, usize)>, MarkdownError> {
        let mut items = Vec::new();
        let mut blanks = 0;
        for child in children {
            if let BlockKind::Blank(_) = child.kind {
                blanks += 1;
                continue;
            }
            for element in self.block(child)? {
                items.push(RunItem {
                    element,
                    line: child.line,
                    blanks,
                });
                blanks = 0;
            }
        }

        let is_run = |e: &Any| e.is_inline() || matches!(e, Any::Comment(_));
        let has_inline = items.iter().any(|item| item.element.is_inline());
        let has_block = items.iter().any(|item| !is_run(&item.element));
        if !(has_inline && has_block) {
            return Ok(items
                .into_iter()
                .map(|item| (item.element, item.line))
                .collect());
        }

        let mut out = Vec::new();
        let mut run = None;
        for RunItem {
            element,
            line,
            blanks,
        } in items
        {
            if !is_run(&element) {
                if let Some((t, line)) = run.take() {
                    out.push((Any::T(t), line));
                }
                out.push((element, line));
                continue;
            }
            let (t, _) = run.get_or_insert_with(|| (model::T::default(), line));
            let ws = format!("\n{}{}", "\n".repeat(blanks), " ".repeat(self.indent));
            t.content.push(Content::Text(ws));
            t.content.push(element.accept(line)?);
        }
        if let Some((t, line)) = run {
            out.push((Any::T(t), line));
        }
        Ok(out)
    }

    fn list(&mut self, block: &Block, list: &List) -> Result<Any, MarkdownError> {
        let line = block.line;
        let (mut attrs, _) = rfc2629_fix(&block.attrs);
        take_attr(&mut attrs, "vspace");
        if take_attr(&mut attrs, "nestedOlTypes").is_some() {
            return Err(
                MarkdownError::new(line, "nestedOlTypes is not supported").at("nestedOlTypes")
            );
        }
        let mut lis = Vec::new();
        for item in &list.items {
            lis.push(self.nested(4, |this| this.list_item(item))?);
        }
        if get_attr(&attrs, "spacing").is_none() {
            attrs.push(("spacing".to_owned(), "normal".to_owned()));
        }
        match list.ordered {
            false => {
                let mut ul = model::Ul {
                    content: lis
                        .into_iter()
                        .map(|li| Content::Element(model::UlChild::Li(li)))
                        .collect(),
                    ..Default::default()
                };
                apply_attrs(&mut ul, &attrs, line)?;
                Ok(Any::Ul(ul))
            }
            true => {
                if get_attr(&attrs, "type").is_none() {
                    attrs.push(("type".to_owned(), "1".to_owned()));
                }
                let mut ol = model::Ol {
                    content: lis
                        .into_iter()
                        .map(|li| Content::Element(model::OlChild::Li(li)))
                        .collect(),
                    ..Default::default()
                };
                apply_attrs(&mut ol, &attrs, line)?;
                Ok(Any::Ol(ol))
            }
        }
    }

    /// A list item, with paragraphs as the conversion to v3 leaves them
    ///
    /// kramdown-rfc merges an item's paragraphs into one `<t>` with `<vspace>` between them, which
    /// the conversion to v3 splits up again; the paragraphs after the first keep the newline that
    /// followed the `<vspace>`.
    fn list_item(&mut self, item: &Item) -> Result<model::Li, MarkdownError> {
        let (attrs, _) = rfc2629_fix(&item.attrs);
        let mut li = model::Li::default();
        let mut first = true;
        for child in &item.children {
            let elements = self.block(child)?;
            if elements.is_empty() {
                continue;
            }
            for mut element in elements {
                // An inline element first in the item keeps the indentation before it
                if first && element.is_inline() {
                    let mut t = model::T::default();
                    t.content.push(Content::Text(" ".repeat(self.indent)));
                    t.content.push(element.accept(child.line)?);
                    element = Any::T(t);
                }
                if let (Any::T(t), false) = (&mut element, first) {
                    // The text after the <vspace> (`e.tail`), unless it's only whitespace
                    if child.attrs.is_empty()
                        && let Some(Content::Text(s)) = t.content.first_mut()
                    {
                        s.insert(0, '\n');
                        if s.trim().is_empty() {
                            t.content.remove(0);
                        }
                    }
                }
                li.content.push(element.accept_wrapped(child.line)?);
            }
            first = false;
        }
        if li.content.is_empty() {
            li.content
                .push(Content::Element(model::LiChild::T(model::T::default())));
        }
        apply_attrs(&mut li, &attrs, item.line)?;
        Ok(li)
    }

    fn dl(&mut self, block: &Block, items: &[DlItem]) -> Result<Any, MarkdownError> {
        let line = block.line;
        let (mut attrs, _) = rfc2629_fix(&block.attrs);
        if let Some(indent) = take_attr(&mut attrs, "hangIndent")
            && get_attr(&attrs, "indent").is_none()
        {
            attrs.push(("indent".to_owned(), indent));
        }
        if take_attr(&mut attrs, "vspace").is_some() && get_attr(&attrs, "newline").is_none() {
            attrs.push(("newline".to_owned(), "true".to_owned()));
        }
        let mut dl = model::Dl::default();
        let mut haddt = false;
        for item in items {
            match item {
                DlItem::Dt(term) => {
                    if haddt {
                        dl.content
                            .push(Content::Element(model::DlChild::Dd(model::Dd {
                                content: vec![Content::Element(model::DdChild::T(
                                    model::T::default(),
                                ))],
                                ..Default::default()
                            })));
                    }
                    haddt = true;
                    let (attrs, _) = rfc2629_fix(&term.attrs);
                    let mut dt = model::Dt {
                        content: self.spans(&term.spans, false)?,
                        ..Default::default()
                    };
                    apply_attrs(&mut dt, &attrs, term.line)?;
                    dl.content.push(Content::Element(model::DlChild::Dt(dt)));
                }
                DlItem::Dd(item) => {
                    if !haddt {
                        dl.content
                            .push(Content::Element(model::DlChild::Dt(model::Dt::default())));
                    }
                    haddt = false;
                    let (attrs, _) = rfc2629_fix(&item.attrs);
                    let mut dd = model::Dd::default();
                    for (element, line) in self.nested(4, |this| this.nixmix(&item.children))? {
                        dd.content.push(element.accept(line)?);
                    }
                    apply_attrs(&mut dd, &attrs, item.line)?;
                    dl.content.push(Content::Element(model::DlChild::Dd(dd)));
                }
            }
        }
        apply_attrs(&mut dl, &attrs, line)?;
        Ok(Any::Dl(dl))
    }

    /// A table, as the conversion to v3 makes it of kramdown-rfc's `<texttable>`
    ///
    /// kramdown-rfc makes the first row's cells the column headings (as plain text), and every
    /// other cell a `<c>`; the conversion to v3 makes that a `<table>` with one header row and one
    /// body.
    fn table(&mut self, block: &Block, table: &Table) -> Result<Any, MarkdownError> {
        let line = block.line;
        let (mut attrs, _) = rfc2629_fix(&block.attrs);
        let title = take_attr(&mut attrs, "title");
        let cols = take_attr(&mut attrs, "cols").unwrap_or_default();
        let mut cols = cols.split_whitespace();
        let mut aligns = Vec::new();
        for align in &table.alignment {
            let mut align = match align {
                Align::Default | Align::Left => "left",
                Align::Right => "right",
                Align::Center => "center",
            };
            if let Some(col) = cols.next() {
                align = match col.chars().last() {
                    Some('r') => "right",
                    Some('c') => "center",
                    _ => "left",
                };
                let width = col.trim_end_matches(['l', 'r', 'c']);
                if width
                    .trim_end_matches(['%', '*'])
                    .trim_end_matches("em")
                    .parse::<u64>()
                    .is_ok_and(|w| w != 0)
                {
                    return Err(
                        MarkdownError::new(line, "column widths are not supported").at("cols=")
                    );
                }
            }
            aligns.push(align);
        }

        let mut rows = table.sections.iter().flat_map(|s| &s.rows);
        let mut out = model::Table::default();
        if let Some(title) = title {
            out.content
                .push(Content::Element(model::TableChild::Name(model::Name {
                    content: text(title),
                    ..Default::default()
                })));
        }
        if let Some(head) = rows.next() {
            let mut tr = model::Tr::default();
            for (cell, align) in head.iter().zip(&aligns) {
                let mut s = plain_text(&cell.spans);
                if s.is_empty() {
                    s.push('\u{a0}');
                }
                tr.content
                    .push(Content::Element(model::TrChild::Th(model::Th {
                        align: Some((*align).to_owned()),
                        content: text(s),
                        ..Default::default()
                    })));
            }
            out.content
                .push(Content::Element(model::TableChild::Thead(model::Thead {
                    content: vec![Content::Element(model::TheadChild::Tr(tr))],
                    ..Default::default()
                })));
        }
        let mut body = model::Tbody::default();
        for row in rows {
            let mut tr = model::Tr::default();
            for (cell, align) in row.iter().zip(&aligns) {
                let mut content = self.spans(&cell.spans, false)?;
                if content.is_empty() {
                    content.push(Content::Text("\u{a0}".to_owned()));
                }
                tr.content
                    .push(Content::Element(model::TrChild::Td(model::Td {
                        align: Some((*align).to_owned()),
                        content,
                        ..Default::default()
                    })));
            }
            body.content
                .push(Content::Element(model::TbodyChild::Tr(tr)));
        }
        if !body.content.is_empty() {
            out.content
                .push(Content::Element(model::TableChild::Tbody(body)));
        }
        apply_attrs(&mut out, &attrs, line)?;
        Ok(Any::Table(out))
    }

    /// Inline content
    fn spans<C: Accept>(
        &mut self,
        spans: &[Span],
        noabbrev: bool,
    ) -> Result<Vec<Content<C>>, MarkdownError> {
        let mut out = Vec::new();
        for span in spans {
            self.span(span, noabbrev, &mut out)?;
        }
        Ok(out)
    }

    /// A footnote, as kramdown-rfc converts it: a `<cref>`
    ///
    /// If its name ends in `-`, the footnote is inlined instead. The content is that of its
    /// paragraph, without abbreviations.
    fn footnote<C: Accept>(
        &mut self,
        name: &str,
        content: &[Block],
        line: usize,
        out: &mut Vec<Content<C>>,
    ) -> Result<(), MarkdownError> {
        let mut blocks = content
            .iter()
            .filter(|b| !matches!(b.kind, BlockKind::Blank(_)));
        let spans = match (blocks.next(), blocks.next()) {
            (None, _) => &[][..],
            (
                Some(Block {
                    kind: BlockKind::P(p),
                    ..
                }),
                None,
            ) => &p.spans[..],
            _ => {
                return Err(MarkdownError::new(
                    line,
                    "footnotes with anything other than a single paragraph are not supported",
                )
                .at(format!("[^{name}]:")));
            }
        };

        let original = idref_cleanup(name);
        let mut anchor = original.clone();
        while self.footnote_names.contains(&anchor) {
            let numbered = anchor
                .rsplit_once('_')
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            match numbered {
                true => anchor = ruby_succ(&anchor),
                false => anchor.push_str("_1"),
            }
        }
        self.footnote_names.insert(anchor.clone());

        if original.ends_with('-') {
            for span in spans {
                self.span(span, true, out)?;
            }
            return Ok(());
        }
        let cref = model::Cref {
            anchor: Some(anchor),
            content: self.spans(spans, true)?,
            ..Default::default()
        };
        out.push((Any::Cref(cref)).accept(line)?);
        Ok(())
    }

    fn span<C: Accept>(
        &mut self,
        span: &Span,
        noabbrev: bool,
        out: &mut Vec<Content<C>>,
    ) -> Result<(), MarkdownError> {
        let line = span.line;
        let (attrs, nested_noabbrev) = rfc2629_fix(&span.attrs);
        let noabbrev = nested_noabbrev.unwrap_or(noabbrev);
        let element = match &span.kind {
            SpanKind::Text(t) => {
                push_text(out, t);
                return Ok(());
            }
            SpanKind::Abbreviation(value) => {
                if noabbrev {
                    push_text(out, value);
                    return Ok(());
                }
                Any::Bcp14(model::Bcp14 {
                    content: text(value.clone()),
                    ..Default::default()
                })
            }
            SpanKind::Em(children) => Any::Em(model::Em {
                content: self.spans(children, noabbrev)?,
                ..Default::default()
            }),
            SpanKind::Strong(children) => Any::Strong(model::Strong {
                content: self.spans(children, noabbrev)?,
                ..Default::default()
            }),
            SpanKind::Codespan(code) => Any::Tt(model::Tt {
                content: text(code.clone()),
                ..Default::default()
            }),
            SpanKind::Br => Any::Br(model::Br::default()),
            SpanKind::Link(children) => return self.link(span, children, attrs, noabbrev, out),
            SpanKind::Img => {
                return Err(MarkdownError::new(line, "images are not supported").at("!["));
            }
            // Inline math becomes text, with LaTeX commands replaced
            SpanKind::Math(value) if attrs.is_empty() => {
                let munged = munge_latex(value);
                push_text(out, munged.strip_suffix('\n').unwrap_or(&munged));
                return Ok(());
            }
            SpanKind::Math(_) => {
                return Err(
                    MarkdownError::new(line, "attributes on math are not supported").at("$$"),
                );
            }
            SpanKind::Footnote { name, content } => return self.footnote(name, content, line, out),
            SpanKind::XmlComment(c) => Any::Comment(comment(c)),
            SpanKind::XmlPi(_) => return Ok(()),
            SpanKind::Raw(_) => {
                return Err(
                    MarkdownError::new(line, "{::nomarkdown} is not supported").at("{::nomarkdown")
                );
            }
            SpanKind::Html { name, children, .. } => {
                return self.html(span, name, children, attrs, noabbrev, out);
            }
            SpanKind::Xref => return self.xref(span, attrs, out),
            SpanKind::Contact => {
                let mut c = model::Contact::default();
                apply_attrs(&mut c, &attrs, line)?;
                out.push((Any::Contact(c)).accept(line)?);
                return Ok(());
            }
            SpanKind::Iref(target) => Any::Iref(iref(target)),
        };
        let mut element = element;
        if !matches!(
            span.kind,
            SpanKind::Link(_) | SpanKind::Iref(_) | SpanKind::XmlComment(_)
        ) {
            apply_attrs(element.node(), &attrs, line)?;
        }
        out.push(element.accept(line)?);
        Ok(())
    }

    /// kramdown-rfc's `convert_a`: `#anchor` links become `<xref>`, others `<eref>`
    fn link<C: Accept>(
        &mut self,
        span: &Span,
        children: &[Span],
        mut attrs: Attrs,
        noabbrev: bool,
        out: &mut Vec<Content<C>>,
    ) -> Result<(), MarkdownError> {
        let line = span.line;
        let gi = take_attr(&mut attrs, "gi");
        let target = get_attr(&attrs, "target").unwrap_or_default().to_owned();
        if target.starts_with("{{") {
            return Err(MarkdownError::new(line, "links to {{...}} are not supported").at("{{"));
        }
        let mut children = children;
        let element = match target.strip_prefix('#') {
            Some(anchor) => {
                let anchor = anchor.to_owned();
                if plain_text(children).to_lowercase() == anchor.to_lowercase() {
                    children = &[];
                }
                for (k, v) in attrs.iter_mut() {
                    if k == "target" {
                        *v = anchor.clone();
                    }
                }
                match gi.as_deref() {
                    None | Some("xref") => Any::Xref(model::Xref {
                        content: self.spans(children, noabbrev)?,
                        ..Default::default()
                    }),
                    Some(other) => {
                        return Err(MarkdownError::new(
                            line,
                            format!("gi={other:?} is not supported on links"),
                        )
                        .at("gi="));
                    }
                }
            }
            None => match gi.as_deref() {
                None | Some("eref") => Any::Eref(model::Eref {
                    content: self.eref_content(children, line)?,
                    ..Default::default()
                }),
                Some("xref") => Any::Xref(model::Xref {
                    content: self.spans(children, noabbrev)?,
                    ..Default::default()
                }),
                Some(other) => {
                    return Err(MarkdownError::new(
                        line,
                        format!("gi={other:?} is not supported on links"),
                    )
                    .at("gi="));
                }
            },
        };
        let mut element = element;
        apply_attrs(element.node(), &attrs, line)?;
        out.push(element.accept(line)?);
        Ok(())
    }

    /// `<eref>` only holds text
    fn eref_content(
        &mut self,
        children: &[Span],
        line: usize,
    ) -> Result<Vec<Content<model::ErefChild>>, MarkdownError> {
        let mut s = String::new();
        for child in children {
            match &child.kind {
                SpanKind::Text(t) => s.push_str(t),
                SpanKind::XmlComment(_) | SpanKind::XmlPi(_) => {}
                _ => {
                    return Err(MarkdownError::new(
                        line,
                        "links to URLs can only contain text in RFCXML",
                    ));
                }
            }
        }
        Ok(match s.is_empty() {
            true => Vec::new(),
            false => text(s),
        })
    }

    /// kramdown-rfc's `convert_xref`
    fn xref<C: Accept>(
        &mut self,
        span: &Span,
        mut attrs: Attrs,
        out: &mut Vec<Content<C>>,
    ) -> Result<(), MarkdownError> {
        let line = span.line;
        let gi = take_attr(&mut attrs, "gi");
        let content = take_attr(&mut attrs, "text");
        let target = get_attr(&attrs, "target").unwrap_or_default().to_owned();
        if target.starts_with('&') {
            return Err(
                MarkdownError::new(line, "entity references in {{...}} are not supported")
                    .at("{{&"),
            );
        }
        let is_uri = {
            let scheme = target
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .count();
            scheme > 0
                && target[scheme..].starts_with(':')
                && (target[scheme + 1..].starts_with("//") || target[scheme + 1..].contains('@'))
        };
        let gi = gi.unwrap_or_else(|| {
            if is_uri {
                "eref".to_owned()
            } else {
                "xref".to_owned()
            }
        });
        let spans = match &content {
            Some(t) => self.inline_markdown(t, line)?,
            None => Vec::new(),
        };
        let mut element = match gi.as_str() {
            "xref" => Any::Xref(model::Xref {
                content: self.spans(&spans, false)?,
                ..Default::default()
            }),
            "eref" => Any::Eref(model::Eref {
                content: self.eref_content(&spans, line)?,
                ..Default::default()
            }),
            other => {
                return Err(MarkdownError::new(
                    line,
                    format!("gi={other:?} is not supported on references"),
                )
                .at("gi="));
            }
        };
        apply_attrs(element.node(), &attrs, line)?;
        out.push(element.accept(line)?);
        Ok(())
    }

    /// kramdown-rfc's `process_markdown`: a fragment of Markdown as inline content
    fn inline_markdown(&mut self, text: &str, line: usize) -> Result<Vec<Span>, MarkdownError> {
        let mut ctx = self.ctx.fragment();
        let mut blocks = ctx.parse_blocks(text, line);
        ctx.update_tree(&mut blocks);
        let mut blocks = blocks
            .into_iter()
            .filter(|b| !matches!(b.kind, BlockKind::Blank(_)));
        match (blocks.next(), blocks.next()) {
            (None, _) => Ok(Vec::new()),
            (
                Some(Block {
                    kind: BlockKind::P(p),
                    ..
                }),
                None,
            ) => Ok(p.spans),
            _ => Err(MarkdownError::new(line, format!("{text:?} is not inline Markdown")).at(text)),
        }
    }

    /// Inline HTML/XML, which kramdown-rfc copies; only RFCXML's inline elements make sense
    fn html<C: Accept>(
        &mut self,
        span: &Span,
        name: &str,
        children: &[Span],
        attrs: Attrs,
        noabbrev: bool,
        out: &mut Vec<Content<C>>,
    ) -> Result<(), MarkdownError> {
        let line = span.line;
        let mut element = match name {
            "bcp14" => Any::Bcp14(model::Bcp14 {
                content: text(plain_text(children)),
                ..Default::default()
            }),
            "em" => Any::Em(model::Em {
                content: self.spans(children, noabbrev)?,
                ..Default::default()
            }),
            "strong" => Any::Strong(model::Strong {
                content: self.spans(children, noabbrev)?,
                ..Default::default()
            }),
            "tt" => Any::Tt(model::Tt {
                content: self.spans(children, noabbrev)?,
                ..Default::default()
            }),
            "sub" => Any::Sub(model::Sub {
                content: self.spans(children, noabbrev)?,
                ..Default::default()
            }),
            "sup" => Any::Sup(model::Sup {
                content: self.spans(children, noabbrev)?,
                ..Default::default()
            }),
            "br" => Any::Br(model::Br::default()),
            "xref" => Any::Xref(model::Xref {
                content: self.spans(children, noabbrev)?,
                ..Default::default()
            }),
            "eref" => Any::Eref(model::Eref {
                content: self.eref_content(children, line)?,
                ..Default::default()
            }),
            other => {
                return Err(MarkdownError::new(
                    line,
                    format!("inline HTML/XML element <{other}> is not supported"),
                )
                .at(format!("<{other}")));
            }
        };
        apply_attrs(element.node(), &attrs, line)?;
        out.push(element.accept(line)?);
        Ok(())
    }
}

fn close(stack: &mut Vec<model::Section>, done: &mut Vec<model::Section>) {
    let section = stack.pop().unwrap();
    match stack.last_mut() {
        Some(parent) => parent
            .content
            .push(Content::Element(model::SectionChild::Section(section))),
        None => done.push(section),
    }
}

/// kramdown-rfc's `rfc2629_fix`: attributes as they go into RFCXML, and `noabbrev`
fn rfc2629_fix(attrs: &Attrs) -> (Attrs, Option<bool>) {
    let mut out = attrs.clone();
    if let Some(id) = take_attr(&mut out, "id") {
        set_attr(&mut out, "anchor", idref_cleanup(&id));
    }
    if let Some(href) = take_attr(&mut out, "href") {
        set_attr(&mut out, "target", idref_cleanup(&href));
    }
    if let Some(lang) = take_attr(&mut out, "lang-") {
        set_attr(&mut out, "xml:lang", lang);
    }
    let noabbrev = take_attr(&mut out, "noabbrev").map(|v| !matches!(v.as_str(), "false" | "no"));
    let keys = out.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>();
    for k in keys {
        let d = attrmangle(&k);
        if d != k {
            let v = take_attr(&mut out, &k).unwrap();
            set_attr(&mut out, &d, v);
        }
    }
    (out, noabbrev)
}

fn attrmangle(k: &str) -> String {
    if k.contains('_') {
        let mut out = String::with_capacity(k.len());
        let mut upper = false;
        for c in k.chars() {
            match (c, upper) {
                ('_', false) => upper = true,
                (c, true) => {
                    out.extend(c.to_uppercase());
                    upper = false;
                }
                (c, false) => out.push(c),
            }
        }
        return out;
    }
    STUDLY_ATTR
        .iter()
        .find(|s| s.to_lowercase() == k)
        .map_or_else(|| k.to_owned(), |s| (*s).to_owned())
}

/// kramdown-rfc's attribute name mapping (`Element.attrmangle`)
const STUDLY_ATTR: [&str; 34] = [
    "asciiAbbrev",
    "asciiFullname",
    "asciiInitials",
    "asciiName",
    "asciiSurname",
    "asciiValue",
    "blankLines",
    "derivedAnchor",
    "derivedContent",
    "derivedCounter",
    "derivedLink",
    "displayFormat",
    "docName",
    "expiresDate",
    "hangIndent",
    "hangText",
    "indexInclude",
    "iprExtract",
    "keepWithNext",
    "keepWithPrevious",
    "originalSrc",
    "prepTime",
    "quoteTitle",
    "quotedFrom",
    "removeInRFC",
    "sectionFormat",
    "seriesNo",
    "showOnFrontPage",
    "slugifiedName",
    "sortRefs",
    "submissionType",
    "symRefs",
    "tocDepth",
    "tocInclude",
];

/// kramdown's `generate_id`, as cleaned up by kramdown-rfc (`saner_generate_id`)
pub(crate) fn generate_id(raw: &str, used: &mut HashMap<String, usize>) -> String {
    let start = raw
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(raw.len());
    let mut id = raw[start..]
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-')
        .map(|c| match c {
            ' ' => '-',
            c => c.to_ascii_lowercase(),
        })
        .collect::<String>();
    if id.is_empty() {
        id = "section".to_owned();
    }

    match used.get_mut(&id) {
        Some(n) => {
            *n += 1;
            id = format!("{id}-{n}");
        }
        None => {
            used.insert(id.clone(), 0);
        }
    }

    let mut out = String::with_capacity(id.len());
    for c in id.chars() {
        if c != '-' || !out.ends_with('-') {
            out.push(c);
        }
    }
    out
}

/// Set attributes on an element, refusing those that RFCXML doesn't allow there
fn apply_attrs(
    node: &mut dyn Node,
    attrs: &[(String, String)],
    line: usize,
) -> Result<(), MarkdownError> {
    for (k, v) in attrs {
        let tag = node.tag().to_owned();
        match node.attr_slot(k) {
            Some(slot) => *slot = Some(v.clone()),
            None => {
                return Err(MarkdownError::new(
                    line,
                    format!("attribute {k:?} is not allowed on <{tag}> in RFCXML"),
                )
                .at(format!("{k}=")));
            }
        }
    }
    Ok(())
}

/// An XML comment's text
fn comment(c: &str) -> xml::mixed::Comment {
    let text = c.strip_prefix("<!--").unwrap_or(c);
    let text = text.strip_suffix("-->").unwrap_or(text);
    xml::mixed::Comment {
        text: text.to_owned(),
    }
}

fn text<C>(text: impl Into<String>) -> Vec<Content<C>> {
    vec![Content::Text(text.into())]
}

/// An element of the content of a container, for [`Converter::nixmix()`]
struct RunItem {
    element: Any,
    line: usize,
    /// The number of blank lines before it
    blanks: usize,
}

/// The plain text of spans (what `clean_pcdatav3` leaves of table headings)
fn plain_text(spans: &[Span]) -> String {
    let mut out = String::new();
    for span in spans {
        match &span.kind {
            SpanKind::Text(t) | SpanKind::Codespan(t) | SpanKind::Abbreviation(t) => {
                out.push_str(t)
            }
            SpanKind::Em(c) | SpanKind::Strong(c) | SpanKind::Link(c) => {
                out.push_str(&plain_text(c))
            }
            SpanKind::Html { children, .. } => out.push_str(&plain_text(children)),
            SpanKind::Br => out.push('\u{2028}'),
            _ => {}
        }
    }
    out
}

/// Ruby's `String#succ`: increment the rightmost alphanumeric, carrying to the left
///
/// The carry crosses other characters only between alphanumerics of the same kind.
fn ruby_succ(s: &str) -> String {
    let mut chars = s.chars().collect::<Vec<_>>();
    let Some(mut i) = chars.iter().rposition(|c| c.is_ascii_alphanumeric()) else {
        // Not reached for the names this is used for (which end in digits)
        return format!("{s}1");
    };
    loop {
        let (next, carry, first) = match chars[i] {
            '9' => ('0', true, '1'),
            'z' => ('a', true, 'a'),
            'Z' => ('A', true, 'A'),
            c => ((c as u8 + 1) as char, false, ' '),
        };
        chars[i] = next;
        if !carry {
            break;
        }
        let next = match i.checked_sub(1) {
            Some(j) if chars[j].is_ascii_alphanumeric() => Some(j),
            Some(j) => chars[..j]
                .iter()
                .rposition(|c| c.is_ascii_alphanumeric())
                .filter(|&k| chars[k].is_ascii_digit() == chars[i].is_ascii_digit()),
            None => None,
        };
        match next {
            Some(j) => i = j,
            None => {
                chars.insert(i, first);
                break;
            }
        }
    }
    chars.into_iter().collect()
}

fn push_text<C>(out: &mut Vec<Content<C>>, text: &str) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(Content::Text(prev)) => prev.push_str(text),
        _ => out.push(Content::Text(text.to_owned())),
    }
}

/// kramdown-rfc's `munge_latex`
fn munge_latex(s: &str) -> String {
    let mut s = s.to_owned();
    for (from, to) in super::math::REPLACEMENTS {
        if s.contains(from) {
            s = s.replace(from, to);
        }
    }
    for (mark, combining) in super::math::COMBINING_MARKS {
        // `\mark{X}`, with a single character
        let pattern = format!("{mark}{{");
        let mut out = String::with_capacity(s.len());
        let mut rest = s.as_str();
        while let Some(i) = rest.find(&pattern) {
            let after = &rest[i + pattern.len()..];
            let mut chars = after.chars();
            match (chars.next(), chars.next()) {
                (Some(c), Some('}')) => {
                    out.push_str(&rest[..i]);
                    out.push(c);
                    out.push_str(combining);
                    rest = &after[c.len_utf8() + 1..];
                }
                _ => {
                    out.push_str(&rest[..i + pattern.len()]);
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        s = out;
    }
    s
}

/// kramdown-rfc's `iref_attr`: `(((item, subitem)))`, `(((!item)))` for primary
fn iref(target: &str) -> model::Iref {
    let (primary, rest) = match target.strip_prefix('!') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, target),
    };
    let item = |s: &str| -> String {
        let s = s.trim_matches(|c: char| c.is_whitespace());
        match s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            Some(inner) if !inner.contains('"') => inner.to_owned(),
            _ => s.to_owned(),
        }
    };
    let (first, second) = match rest.split_once(',') {
        Some((a, b)) => (item(a), Some(item(b))),
        None => (item(rest), None),
    };
    model::Iref {
        item: Some(first),
        subitem: second,
        primary: primary.then(|| "true".to_owned()),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn succ() {
        assert_eq!(ruby_succ("_1"), "_2");
        assert_eq!(ruby_succ("_9"), "_10");
        assert_eq!(ruby_succ("a_9"), "a_10");
        assert_eq!(ruby_succ("x_19"), "x_20");
        assert_eq!(ruby_succ("1_9"), "2_0");
        assert_eq!(ruby_succ("9_9"), "10_0");
        assert_eq!(ruby_succ("a9"), "b0");
        assert_eq!(ruby_succ("Zz"), "AAa");
    }

    use super::*;

    #[test]
    fn attribute_names() {
        assert_eq!(attrmangle("keepwithnext"), "keepWithNext");
        assert_eq!(attrmangle("keep_with_next"), "keepWithNext");
        assert_eq!(attrmangle("removeinrfc"), "removeInRFC");
        assert_eq!(attrmangle("spacing"), "spacing");
    }

    #[test]
    fn ids() {
        let mut used = HashMap::new();
        assert_eq!(
            generate_id("Privacy Considerations", &mut used),
            "privacy-considerations"
        );
        assert_eq!(
            generate_id("Privacy Considerations", &mut used),
            "privacy-considerations-1"
        );
        assert_eq!(generate_id("1. `x` -- y", &mut used), "x-y");
        assert_eq!(generate_id("123", &mut used), "section");
    }
}
