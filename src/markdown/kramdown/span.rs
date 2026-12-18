use std::ops::Range;

use super::{
    Context,
    ast::{Span, SpanKind, set_attr},
    block::ExtTag,
    entities, normalize_link_id, parse_attribute_list,
    scan::{
        self, HtmlTag, ald_any, ald_id_name, check, html_tag_close, is_name_char, is_space,
        is_word, peek_match,
    },
};
use crate::markdown::header::idref_cleanup;

/// Which span parsers run
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ParserSet {
    All,
    /// Table cell splitting
    Codespan,
    /// Table validation
    CodespanHtml,
    /// Raw HTML element content
    Html,
}

impl ParserSet {
    /// The span start patterns of the parsers in a set (kramdown's `span_start`)
    fn span_start(self, rest: &str, prev: Option<char>) -> bool {
        let _ = prev;
        match self {
            Self::Codespan => rest.starts_with('`'),
            Self::CodespanHtml => rest.starts_with('`') || rest.starts_with('<'),
            Self::Html => rest.starts_with('<'),
            Self::All => {
                let mut chars = rest.chars();
                let c = chars.next().unwrap_or('\0');
                let c2 = chars.next();
                matches!(c, '<' | '*' | '_' | '`' | '[' | '$' | '&' | '\\')
                    || rest.starts_with("(((")
                    || rest.starts_with("{{")
                    || rest.starts_with("{:")
                    || rest.starts_with("![")
                    || is_quote(c)
                    || (c != '\\' && c2.is_some_and(is_quote))
                    || rest.starts_with("--")
                    || rest.starts_with("...")
                    || rest.starts_with("<<")
                    || rest.starts_with(">>")
                    || ((c == '\\' || c == ' ')
                        && (rest[1..].starts_with("<<") || rest[1..].starts_with(">>")))
                    || rest.starts_with("  \n")
            }
        }
    }
}

fn is_quote(c: char) -> bool {
    c == '"' || c == '\''
}

/// The span pass: kramdown's `parse_spans` and its span parsers
///
/// kramdown scans to the next position where a span parser's start pattern (or the enclosing
/// element's stop pattern) matches, adds the text before it, and tries the parsers there in order.
/// Nested elements (emphasis, links, HTML) parse their content recursively until their stop
/// pattern. Smart quotes and typographic symbols are parsed, but kramdown-rfc turns them back into
/// the original text for RFCXML v3, so here they are text.
pub(crate) struct SpanParser<'c, 't> {
    ctx: &'c Context,
    src: &'t str,
    pos: usize,
    line: usize,
    /// The element being parsed, and its ancestors
    frames: Vec<Frame>,
    /// Where an element that kramdown-rfc renders as text last ended
    ///
    /// Those are smart quotes, entities and typographic symbols. A span IAL right after one applies
    /// to it, not to text.
    opaque_end: Option<usize>,
}

impl<'t> SpanParser<'_, 't> {
    /// Parse text into spans with all parsers
    pub(crate) fn parse(ctx: &Context, text: &str, line: usize) -> Vec<Span> {
        SpanParser::parse_with(ctx, text, line, ParserSet::All)
    }

    pub(crate) fn parse_with(ctx: &Context, text: &str, line: usize, set: ParserSet) -> Vec<Span> {
        let mut p = SpanParser {
            ctx,
            src: text,
            pos: 0,
            line,
            frames: Vec::new(),
            opaque_end: None,
        };
        p.parse_spans(None, set, Frame::Root).0
    }

    /// `parse_spans`: content until `stop` (if any); whether the stop was found
    fn parse_spans(
        &mut self,
        mut stop: Option<&mut Stop>,
        set: ParserSet,
        frame: Frame,
    ) -> (Vec<Span>, bool) {
        self.frames.push(frame);
        let mut out = Vec::new();
        let mut found = false;
        while self.pos < self.src.len() && !found {
            let Some(p) = self.find_next(stop.as_deref(), set) else {
                if stop.is_none() {
                    let line = self.line_no();
                    add_text(&mut out, self.rest(), line);
                    self.pos = self.src.len();
                }
                break;
            };
            let line = self.line_no();
            add_text(&mut out, &self.src[self.pos..p], line);
            self.pos = p;

            if let Some(stop) = stop.as_deref_mut()
                && stop.matches(self.rest()).is_some()
            {
                found = self.accept(stop, &out);
            }
            if found {
                break;
            }
            if !self.try_parsers(set, &mut out) {
                self.getch(&mut out);
            }
        }
        self.frames.pop();
        (out, found)
    }

    /// The block given to `parse_spans` for each kind of stop
    fn accept(&self, stop: &mut Stop, out: &[Span]) -> bool {
        let rest = self.rest();
        match stop {
            Stop::Emph {
                delim,
                em,
                underscore,
            } => {
                let double = delim.repeat(2);
                let prev_ok = !self.prev_char().is_some_and(is_space);
                let em_ok = !*em
                    || !(rest.starts_with(&double)
                        && !rest[double.len()..].starts_with(delim.as_str()));
                let us_ok = !*underscore
                    || !rest[delim.len()..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric);
                prev_ok && em_ok && us_ok && !out.is_empty()
            }
            Stop::Link { count } => {
                *count += if rest.starts_with(']') { -1 } else { 1 };
                let imgs = out
                    .iter()
                    .filter(|s| matches!(s.kind, SpanKind::Img))
                    .count() as i64;
                *count - imgs == 0
            }
            Stop::HtmlClose { .. } => true,
        }
    }

    fn getch(&mut self, out: &mut Vec<Span>) {
        let line = self.line_no();
        let c = self.rest().chars().next().unwrap();
        add_text(out, &c.to_string(), line);
        self.pos += c.len_utf8();
    }

    /// The next position where the stop pattern or a parser's start pattern matches
    fn find_next(&self, stop: Option<&Stop>, set: ParserSet) -> Option<usize> {
        let src = self.src;
        let mut prev = None;
        for (i, c) in src[self.pos..].char_indices() {
            let p = self.pos + i;
            let rest = &src[p..];
            if stop.is_some_and(|s| s.matches(rest).is_some()) || set.span_start(rest, prev) {
                return Some(p);
            }
            let _ = prev.replace(c);
        }
        None
    }

    /// Try the parsers at the current position; whether one of them ran
    fn try_parsers(&mut self, set: ParserSet, out: &mut Vec<Span>) -> bool {
        let rest = self.rest();
        match set {
            ParserSet::Codespan => {
                if rest.starts_with('`') {
                    self.codespan(out);
                    return true;
                }
                false
            }
            ParserSet::CodespanHtml => {
                if rest.starts_with('`') {
                    self.codespan(out);
                    return true;
                }
                if html_start(rest) {
                    self.span_html(out);
                    return true;
                }
                false
            }
            ParserSet::Html => {
                if html_start(rest) {
                    self.span_html(out);
                    return true;
                }
                false
            }
            ParserSet::All => self.try_all(out),
        }
    }

    fn try_all(&mut self, out: &mut Vec<Span>) -> bool {
        let rest = self.rest();
        let prev = self.prev_char();
        if rest.starts_with("<?") {
            self.span_pi(out);
        } else if let Some(len) = iref_len(rest) {
            let line = self.line_no();
            let content = rest[3..len - 3].to_owned();
            self.pos += len;
            out.push(Span::new(SpanKind::Iref(content), line));
        } else if let Some(m) = XrefMatch::parse(rest) {
            self.xref(out, m);
        } else if rest.starts_with('*') || rest.starts_with('_') {
            self.emphasis(out);
        } else if rest.starts_with('`') {
            self.codespan(out);
        } else if let Some(link) = Autolink::parse(rest) {
            self.autolink(out, link);
        } else if html_start(rest) {
            self.span_html(out);
        } else if let Some((len, name)) = footnote_marker(rest) {
            self.footnote_marker(out, len, name);
        } else if link_start(rest) {
            self.link(out);
        } else if let Some(len) = smart_quote(rest) {
            // kramdown-rfc turns smart quotes back into ASCII quotes
            let line = self.line_no();
            add_text(out, &rest[..len], line);
            self.pos += len;
            self.opaque_end = Some(self.pos);
        } else if let Some(len) = inline_math(rest) {
            let line = self.line_no();
            let body = rest[2..len - 2].trim_matches(|c: char| is_space(c) || c == '\0');
            out.push(Span::new(SpanKind::Math(body.to_owned()), line));
            self.pos += len;
        } else if rest.starts_with("{:") {
            self.span_extensions(out);
        } else if let Some((len, text)) = html_entity(rest) {
            let line = self.line_no();
            add_text(out, &text, line);
            self.pos += len;
            // An unknown entity ends in text
            if text != rest[..len] {
                self.opaque_end = Some(self.pos);
            }
        } else if let Some((len, text)) = typographic_sym(rest) {
            // kramdown-rfc turns typographic symbols back into what they were
            let line = self.line_no();
            add_text(out, text, line);
            self.pos += len;
            self.opaque_end = Some(self.pos);
        } else if line_break(rest) {
            let line = self.line_no();
            out.push(Span::new(SpanKind::Br, line));
            self.pos += 2;
        } else if let Some(c) = escaped_char(rest) {
            let line = self.line_no();
            add_text(out, &c.to_string(), line);
            self.pos += 1 + c.len_utf8();
        } else {
            let _ = prev;
            return false;
        }
        true
    }

    /// kramdown-rfc's `parse_span_pi`
    fn span_pi(&mut self, out: &mut Vec<Span>) {
        let line = self.line_no();
        match peek_match(self.rest(), scan::instruction) {
            Some((pi, _)) => {
                self.pos += pi.len();
                out.push(Span::new(SpanKind::XmlPi(pi.to_owned()), line));
            }
            None => self.getch(out),
        }
    }

    fn emphasis(&mut self, out: &mut Vec<Span>) {
        let line = self.line_no();
        let saved = self.pos;
        let rest = self.rest();
        let result = ["**", "*", "__", "_"]
            .into_iter()
            .find(|d| rest.starts_with(d))
            .unwrap();
        let strong = result.len() == 2;
        let underscore = result.starts_with('_');
        let element = if strong { Frame::Strong } else { Frame::Em };
        self.pos += result.len();

        let pre = &self.src[..saved];
        let after_word = {
            let mut chars = pre.chars().rev();
            match (chars.next(), chars.next()) {
                (Some(c), _) if c.is_alphabetic() => true,
                (Some('-'), Some(c)) if c.is_alphabetic() => true,
                _ => false,
            }
        };
        if (underscore && after_word)
            || self.rest().chars().next().is_some_and(is_space)
            || self.frames.contains(&element)
        {
            add_text(out, result, line);
            return;
        }

        let sub_parse = |this: &mut Self, delim: &str, em: bool| {
            let mut stop = Stop::Emph {
                delim: delim.to_owned(),
                em,
                underscore,
            };
            let frame = if em { Frame::Em } else { Frame::Strong };
            this.parse_spans(Some(&mut stop), ParserSet::All, frame)
        };

        let (mut children, mut found) = sub_parse(self, result, !strong);
        let mut delim = result;
        let mut em = !strong;
        if !found && strong && self.current() != Frame::Em {
            self.pos = saved + 1;
            delim = &result[..1];
            em = true;
            (children, found) = sub_parse(self, delim, true);
        }
        if found {
            self.pos += delim.len();
            let kind = match em {
                true => SpanKind::Em(children),
                false => SpanKind::Strong(children),
            };
            out.push(Span::new(kind, line));
        } else {
            self.pos = saved + result.len();
            add_text(out, result, line);
        }
    }

    fn codespan(&mut self, out: &mut Vec<Span>) {
        let line = self.line_no();
        let pre_end = self.pos;
        let rest = self.rest();
        let n = rest.chars().take_while(|&c| c == '`').count();
        let result = &rest[..n];
        self.pos += n;
        let simple = n == 1;

        if simple {
            let pre = &self.src[..pre_end];
            let pre_ok = pre.is_empty()
                || pre == "\n"
                || pre.chars().next_back().is_some_and(is_space)
                || (pre.ends_with('\n')
                    && pre[..pre.len() - 1]
                        .chars()
                        .next_back()
                        .is_some_and(is_space));
            if pre_ok && self.rest().chars().next().is_some_and(is_space) {
                add_text(out, result, line);
                return;
            }
        }

        match self.rest().find(result) {
            Some(i) => {
                let mut text = &self.rest()[..i];
                self.pos += i + n;
                if !simple {
                    text = text.strip_prefix(' ').unwrap_or(text);
                    text = text.strip_suffix(' ').unwrap_or(text);
                }
                out.push(Span::new(SpanKind::Codespan(text.to_owned()), line));
            }
            None => add_text(out, result, line),
        }
    }

    fn autolink(&mut self, out: &mut Vec<Span>, link: Autolink<'_>) {
        let line = self.line_no();
        self.pos += link.len;
        let href = match link.scheme {
            true => link.inner.to_owned(),
            false => format!("mailto:{}", link.inner),
        };
        let text = link.inner.strip_prefix("mailto:").unwrap_or(link.inner);
        let mut span = Span::new(
            SpanKind::Link(vec![Span::new(SpanKind::Text(text.to_owned()), line)]),
            line,
        );
        set_attr(&mut span.attrs, "href", href);
        out.push(span);
    }

    fn span_html(&mut self, out: &mut Vec<Span>) {
        let line = self.line_no();
        let rest = self.rest();
        if let Some((comment, _)) = peek_match(rest, scan::comment) {
            self.pos += comment.len();
            out.push(Span::new(SpanKind::XmlComment(comment.to_owned()), line));
            return;
        }
        if let Some((close, _)) = peek_match(rest, html_tag_close) {
            self.pos += close.len();
            add_text(out, close, line);
            return;
        }
        let Some((
            matched,
            HtmlTag {
                mut name,
                attrs,
                closed,
            },
        )) = peek_match(rest, HtmlTag::parse)
        else {
            self.getch(out);
            return;
        };
        self.pos += matched.len();
        let known = is_html_element(&name.to_lowercase());
        if known {
            name = name.to_lowercase();
        }
        if scan::HTML_BLOCK_ELEMENTS.contains(&name.as_str()) {
            add_text(out, matched, line);
            return;
        }

        let mut span = Span::new(
            SpanKind::Html {
                name: name.clone(),
                children: Vec::new(),
                raw: false,
            },
            line,
        );
        let mut do_parsing = !(content_model_raw(&name) || self.current() == Frame::Html(true));
        for (k, v) in attrs {
            let k = if known { k.to_lowercase() } else { k };
            if k == "markdown" {
                match v.as_str() {
                    "span" => do_parsing = true,
                    "1" => do_parsing = !content_model_raw(&name),
                    "0" => do_parsing = false,
                    _ => {}
                }
                continue;
            }
            let v = collapse_newlines(&v);
            set_attr(&mut span.attrs, &k, v);
        }

        if !closed && !HTML_ELEMENTS_WITHOUT_BODY.contains(&name.as_str()) {
            let mut stop = Stop::HtmlClose {
                name: name.clone(),
                ignore_case: known,
            };
            let set = match do_parsing {
                true => ParserSet::All,
                false => ParserSet::Html,
            };
            let (mut children, found) =
                self.parse_spans(Some(&mut stop), set, Frame::Html(!do_parsing));
            if found {
                self.pos += stop.matches(self.rest()).unwrap_or(0);
            } else {
                let line = self.line_no();
                add_text(&mut children, self.rest(), line);
                self.pos = self.src.len();
            }
            span.kind = SpanKind::Html {
                name,
                children,
                raw: !do_parsing,
            };
        }
        out.push(span);
    }

    fn footnote_marker(&mut self, out: &mut Vec<Span>, len: usize, name: String) {
        let line = self.line_no();
        let matched = &self.rest()[..len];
        self.pos += len;
        match self.ctx.footnotes.get(&name) {
            Some(content) => out.push(Span::new(
                SpanKind::Footnote {
                    name,
                    content: content.clone(),
                },
                line,
            )),
            None => add_text(out, matched, line),
        }
    }

    fn link(&mut self, out: &mut Vec<Span>) {
        let line = self.line_no();
        let saved = self.pos;
        let img = self.rest().starts_with('!');
        let result = if img { "![" } else { "[" };
        self.pos += result.len();
        let cur_pos = self.pos;
        if !img
            && self
                .frames
                .iter()
                .any(|f| matches!(f, Frame::A | Frame::Img))
        {
            add_text(out, result, line);
            return;
        }

        let mut stop = Stop::Link { count: 1 };
        let frame = if img { Frame::Img } else { Frame::A };
        let (children, found) = self.parse_spans(Some(&mut stop), ParserSet::All, frame);
        if !found {
            self.pos = saved + result.len();
            add_text(out, result, line);
            return;
        }
        let alt_text = unescape(&self.src[cur_pos..self.pos]);
        self.pos += 1; // ]

        let mut span = Span::new(
            match img {
                true => SpanKind::Img,
                false => SpanKind::Link(children),
            },
            line,
        );
        let add_link = |span: &mut Span, href: String, title: Option<String>| {
            match img {
                true => {
                    set_attr(&mut span.attrs, "src", href);
                    set_attr(&mut span.attrs, "alt", alt_text.clone());
                }
                false => set_attr(&mut span.attrs, "href", href),
            }
            if let Some(title) = title {
                set_attr(&mut span.attrs, "title", title);
            }
        };

        let rest = self.rest();
        let id = link_inline_id(rest);
        if id.is_some() || !rest.starts_with('(') {
            let link_id = match &id {
                Some((len, Some(id))) => {
                    self.pos += len;
                    id.clone()
                }
                Some((len, None)) => {
                    self.pos += len;
                    alt_text.clone()
                }
                None => alt_text.clone(),
            };
            match self.ctx.link_defs.get(&normalize_link_id(&link_id)) {
                Some(def) => {
                    add_link(&mut span, def.url.clone(), def.title.clone());
                    out.push(span);
                }
                None => {
                    self.pos = saved + result.len();
                    add_text(out, result, line);
                }
            }
            return;
        }

        let mut url;
        if let Some(close) = rest.strip_prefix("(<").and_then(|r| {
            let line_end = r.find('\n').unwrap_or(r.len());
            r[..line_end].find('>')
        }) {
            url = rest[2..2 + close].to_owned();
            self.pos += 2 + close + 1;
            if self.rest().starts_with(')') {
                self.pos += 1;
                add_link(&mut span, url, None);
                out.push(span);
                return;
            }
        } else {
            let mut consumed = String::new();
            let mut nr = 0i64;
            loop {
                let rest = self.rest();
                let mut hit = None;
                let mut prev_ws = None;
                for (i, c) in rest.char_indices() {
                    if c == '(' || c == ')' {
                        hit = Some((i, c));
                        break;
                    }
                    if is_space(c) && rest[i + c.len_utf8()..].starts_with(is_quote) {
                        prev_ws = Some(i);
                        hit = Some((i, c));
                        break;
                    }
                }
                let Some((i, c)) = hit else {
                    break;
                };
                let len = i + c.len_utf8();
                consumed.push_str(&rest[..len]);
                self.pos += len;
                if prev_ws.is_some() {
                    break;
                }
                if c == ')' {
                    nr -= 1;
                    if nr == 0 {
                        break;
                    }
                } else {
                    nr += 1;
                }
            }
            // link_url[1..-2]
            let chars = consumed.chars().collect::<Vec<_>>();
            url = match chars.len() {
                0 | 1 => String::new(),
                n => chars[1..n - 1].iter().collect(),
            };
            url = url
                .trim_matches(|c: char| is_space(c) || c == '\0')
                .to_owned();
            if nr == 0 {
                add_link(&mut span, url, None);
                out.push(span);
                return;
            }
        }

        match link_inline_title(self.rest()) {
            Some((len, title)) => {
                self.pos += len;
                add_link(&mut span, url, Some(title));
                out.push(span);
            }
            None => {
                self.pos = saved + result.len();
                add_text(out, result, line);
            }
        }
    }

    fn span_extensions(&mut self, out: &mut Vec<Span>) {
        let line = self.line_no();
        let rest = self.rest();
        if let Some((matched, tag)) = peek_match(rest, ExtTag::parse) {
            let ExtTag::Start { name, closed, .. } = tag else {
                self.getch(out);
                return;
            };
            let after = &rest[matched.len()..];
            let (body, len) = match closed {
                true => (None, matched.len()),
                false => {
                    let mut found = None;
                    for (i, _) in after.match_indices("{:/") {
                        let tail = &after[i + 3..];
                        if let Some(t) = tail
                            .strip_prefix(name.as_str())
                            .filter(|t| t.starts_with('}'))
                        {
                            found = Some((i, i + 3 + (tail.len() - t.len()) + 1));
                            break;
                        }
                        if tail.starts_with('}') {
                            found = Some((i, i + 4));
                            break;
                        }
                    }
                    match found {
                        Some((body_end, end)) => {
                            (Some(after[..body_end].to_owned()), matched.len() + end)
                        }
                        None => {
                            self.getch(out);
                            return;
                        }
                    }
                }
            };
            match name.as_str() {
                "comment" | "options" => {}
                "nomarkdown" => {
                    if let Some(body) = body {
                        out.push(Span::new(SpanKind::Raw(body), line));
                    }
                }
                _ => {
                    self.getch(out);
                    return;
                }
            }
            self.pos += len;
            return;
        }

        // A span IAL applies to the element before it
        let mut i = &rest[2..];
        let inner = ald_any(&mut i).ok().filter(|_| i.starts_with('}'));
        // The element it applies to is rendered as text, so the attributes go nowhere
        if let Some(inner) = inner.filter(|_| self.opaque_end == Some(self.pos)) {
            self.pos += 2 + inner.len() + 1;
            return;
        }
        match (inner, out.last_mut()) {
            (Some(inner), Some(last)) if !matches!(last.kind, SpanKind::Text(_)) => {
                let mut ial = super::ast::Ial::default();
                parse_attribute_list(inner, &mut ial);
                self.ctx.apply_ial(&mut last.attrs, &ial);
                self.pos += 2 + inner.len() + 1;
            }
            _ => self.getch(out),
        }
    }

    fn xref(&mut self, out: &mut Vec<Span>, m: XrefMatch) {
        let line = self.line_no();
        self.pos += m.len;
        match m.kind {
            XrefKind::Contact(name, ascii) => {
                let mut span = Span::new(SpanKind::Contact, line);
                set_attr(&mut span.attrs, "fullname", name.replace('\n', " "));
                if let Some(ascii) = ascii {
                    set_attr(&mut span.attrs, "asciiFullname", ascii.replace('\n', " "));
                }
                out.push(span);
            }
            XrefKind::Ref(href) => {
                let mut span = Span::new(SpanKind::Xref, line);
                let mut href = href;
                let mut handled_subref = false;
                let norm = normalize_space(&href);
                if let Some((secs, rest)) = sections_of(&norm) {
                    href = rest.to_owned();
                    handle_bares(out, secs, &mut span.attrs, "of", &href, None, line);
                    handled_subref = true;
                } else if let Some((h, secs)) = sections_comma(&norm) {
                    href = h.to_owned();
                    handle_bares(out, secs, &mut span.attrs, "comma", &href, None, line);
                    handled_subref = true;
                } else if let Some((h, secs)) = sections_parens(&norm) {
                    href = h.to_owned();
                    handle_bares(out, secs, &mut span.attrs, "parens", &href, None, line);
                    handled_subref = true;
                } else if let Some((XrefParts { base, text }, target)) = XrefParts::lt(&norm) {
                    href = target.to_owned();
                    match text {
                        Some(text) => {
                            set_attr(&mut span.attrs, "section", text.to_owned());
                            set_attr(&mut span.attrs, "relative", format!("#{base}"));
                        }
                        None => set_attr(&mut span.attrs, "section", base.to_owned()),
                    }
                    set_attr(&mut span.attrs, "sectionFormat", "bare".to_owned());
                } else if let Some(t) = norm.strip_prefix("<<").filter(|t| !t.is_empty()) {
                    href = t.to_owned();
                    set_attr(&mut span.attrs, "format", "title".to_owned());
                } else if let Some(t) = norm.strip_prefix('<').filter(|t| !t.is_empty()) {
                    href = t.to_owned();
                    set_attr(&mut span.attrs, "format", "counter".to_owned());
                }

                if let Some(XrefParts { base, text }) = XrefParts::full(&href) {
                    let (base, text) = (base.to_owned(), text.map(str::to_owned));
                    href = base;
                    if let Some(text) = text {
                        set_attr(&mut span.attrs, "text", text);
                    }
                }
                if let Some((target1, target2)) = href.split_once('@') {
                    let (target1, target2) = (target1.to_owned(), target2.to_owned());
                    href = target2;
                    if !handled_subref {
                        add_text(out, &rfc_mention(&target1), line);
                    }
                }
                let href = idref_cleanup(&href);
                set_attr(&mut span.attrs, "target", href);
                out.push(span);
            }
        }
    }

    fn rest(&self) -> &'t str {
        &self.src[self.pos..]
    }

    fn line_no(&self) -> usize {
        self.line + self.src[..self.pos].matches('\n').count()
    }

    /// The previous character (`pre_match[-1]`)
    fn prev_char(&self) -> Option<char> {
        self.src[..self.pos].chars().next_back()
    }

    fn current(&self) -> Frame {
        self.frames.last().copied().unwrap_or(Frame::Root)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Frame {
    Root,
    Em,
    Strong,
    A,
    Img,
    /// An HTML element; whether its content is raw
    Html(bool),
}

/// What ends the content of an element
enum Stop {
    Emph {
        delim: String,
        em: bool,
        underscore: bool,
    },
    Link {
        count: i64,
    },
    HtmlClose {
        name: String,
        ignore_case: bool,
    },
}

impl Stop {
    /// The length of the stop pattern's match at the start of `rest`
    fn matches(&self, rest: &str) -> Option<usize> {
        match self {
            Self::Emph { delim, .. } => rest.starts_with(delim.as_str()).then_some(delim.len()),
            Self::Link { .. } => {
                if rest.starts_with(']') || rest.starts_with('[') {
                    Some(1)
                } else if rest.starts_with("![") {
                    Some(2)
                } else {
                    None
                }
            }
            Self::HtmlClose { name, ignore_case } => {
                let mut i = rest;
                let found = html_tag_close(&mut i).ok()?;
                let same = match ignore_case {
                    true => found.eq_ignore_ascii_case(name),
                    false => found == name,
                };
                same.then_some(rest.len() - i.len())
            }
        }
    }
}

/// Add text, merging it into a preceding text element
fn add_text(out: &mut Vec<Span>, text: &str, line: usize) {
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(Span {
            kind: SpanKind::Text(prev),
            ..
        }) => prev.push_str(text),
        _ => out.push(Span::new(SpanKind::Text(text.to_owned()), line)),
    }
}

/// `HTML_SPAN_START`: `<` and a name, comment or end tag
fn html_start(rest: &str) -> bool {
    let Some(after) = rest.strip_prefix('<') else {
        return false;
    };
    after.starts_with("!--") || after.starts_with('/') || check(after, scan::html_name)
}

/// `IREF_START`: `(((...)))` on one line
fn iref_len(rest: &str) -> Option<usize> {
    let body = rest.strip_prefix("(((")?;
    let line_end = body.find('\n').unwrap_or(body.len());
    let close = body[..line_end].find(")))")?;
    Some(3 + close + 3)
}

struct XrefMatch {
    len: usize,
    kind: XrefKind,
}

impl XrefMatch {
    /// `XREF_START`
    fn parse(rest: &str) -> Option<Self> {
        let body = rest.strip_prefix("{{")?;
        if let Some(inner) = body.strip_prefix('{') {
            // {{{name}}} or {{{name}{ascii}}}
            for (k, _) in inner.match_indices('}') {
                let c1 = &inner[..k];
                if c1.matches('\n').count() > 1 {
                    break;
                }
                let after = &inner[k + 1..];
                let mut candidates = Vec::new();
                if let Some(a) = after.strip_prefix('{') {
                    for (k2, _) in a.match_indices('}') {
                        let c2 = &a[..k2];
                        if c2.matches('\n').count() > 1 {
                            break;
                        }
                        candidates.push((Some(c2), 1 + k2 + 1));
                    }
                }
                candidates.push((None, 0));
                for (c2, used) in candidates {
                    let tail = &after[used..];
                    let end = if tail.starts_with("}}") {
                        2
                    } else if tail.starts_with('}') {
                        1
                    } else {
                        continue;
                    };
                    return Some(Self {
                        len: 2 + 1 + k + 1 + used + end,
                        kind: XrefKind::Contact(c1.to_owned(), c2.map(str::to_owned)),
                    });
                }
            }
        }
        let close = body.find('}')?;
        let end = if body[close..].starts_with("}}") {
            2
        } else {
            1
        };
        Some(Self {
            len: 2 + close + end,
            kind: XrefKind::Ref(body[..close].to_owned()),
        })
    }
}

enum XrefKind {
    Contact(String, Option<String>),
    Ref(String),
}

/// An autolink, `<https://example.com>` or `<user@example.com>`
struct Autolink<'a> {
    /// The length of the match
    len: usize,
    /// What's between the angle brackets
    inner: &'a str,
    /// Whether `inner` starts with a URL scheme (otherwise it's an email address)
    scheme: bool,
}

impl<'a> Autolink<'a> {
    /// `AUTOLINK_START`
    fn parse(rest: &'a str) -> Option<Self> {
        let body = rest.strip_prefix('<')?;
        let line_end = body.find('\n').unwrap_or(body.len());
        let line = &body[..line_end];
        for scheme in ["mailto:", "https:", "http:", "ftps:", "ftp:"] {
            if line.starts_with(scheme)
                && let Some(close) = line[scheme.len()..]
                    .char_indices()
                    .skip(1)
                    .find(|(_, c)| *c == '>')
            {
                let end = scheme.len() + close.0;
                return Some(Self {
                    len: 1 + end + 1,
                    inner: &body[..end],
                    scheme: true,
                });
            }
        }
        let achar = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
        let local = line
            .chars()
            .take_while(|&c| achar(c))
            .map(char::len_utf8)
            .sum::<usize>();
        if local == 0 || !line[local..].starts_with('@') {
            return None;
        }
        let domain = line[local + 1..]
            .chars()
            .take_while(|&c| achar(c))
            .map(char::len_utf8)
            .sum::<usize>();
        if domain == 0 || !line[local + 1 + domain..].starts_with('>') {
            return None;
        }
        let end = local + 1 + domain;
        Some(Self {
            len: 1 + end + 1,
            inner: &body[..end],
            scheme: false,
        })
    }
}

/// `FOOTNOTE_MARKER_START`: `[^name]`
fn footnote_marker(rest: &str) -> Option<(usize, String)> {
    let mut i = rest.strip_prefix("[^")?;
    let name = ald_id_name(&mut i).ok()?;
    i.strip_prefix(']')?;
    Some((2 + name.len() + 1, name.to_owned()))
}

/// `LINK_START`: `!?\[(?=[^^])`
fn link_start(rest: &str) -> bool {
    let after = rest.strip_prefix('!').unwrap_or(rest);
    after
        .strip_prefix('[')
        .and_then(|a| a.chars().next())
        .is_some_and(|c| c != '^')
}

/// `SMART_QUOTES_RE`: `[^\\]?["']`; the length of what to treat as text
fn smart_quote(rest: &str) -> Option<usize> {
    let mut chars = rest.chars();
    let c = chars.next()?;
    if is_quote(c) {
        return Some(1);
    }
    let c2 = chars.next()?;
    (c != '\\' && is_quote(c2)).then_some(c.len_utf8() + 1)
}

/// `INLINE_MATH_START`: `$$...$$`
fn inline_math(rest: &str) -> Option<usize> {
    let body = rest.strip_prefix("$$")?;
    let close = body.find("$$")?;
    Some(2 + close + 2)
}

/// `HTML_ENTITY_RE`: the length and the text it stands for
fn html_entity(rest: &str) -> Option<(usize, String)> {
    let body = rest.strip_prefix('&')?;
    let end = body.find(';')?;
    let inner = &body[..end];
    let len = 1 + end + 1;
    let code = if let Some(hex) = inner.strip_prefix("#x") {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok()
    } else if let Some(dec) = inner.strip_prefix('#') {
        if dec.is_empty() || !dec.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        dec.parse::<u32>().ok()
    } else {
        let mut chars = inner.chars();
        let first_ok = chars.next().is_some_and(|c| is_word(c) || c == ':');
        if !first_ok || !chars.all(|c| is_word(c) || matches!(c, '-' | '.' | ':')) {
            return None;
        }
        match entities::NAMED.iter().find(|(n, _)| *n == inner) {
            Some((_, cp)) => Some(*cp),
            // An unknown entity is literal text
            None => return Some((len, rest[..len].to_owned())),
        }
    };
    let code = code?;
    let code = entities::REMAPPED
        .iter()
        .find(|(from, _)| *from == code)
        .map_or(code, |(_, to)| *to);
    match char::from_u32(code) {
        Some(c) => Some((len, c.to_string())),
        None => Some((len, rest[..len].to_owned())),
    }
}

/// `TYPOGRAPHIC_SYMS_RE`: the length and the text kramdown-rfc outputs for it
fn typographic_sym(rest: &str) -> Option<(usize, &'static str)> {
    for (pattern, text) in [
        ("---", "---"),
        ("--", "--"),
        ("...", "..."),
        ("\\<<", "<<"),
        ("\\>>", ">>"),
        ("<< ", "<< "),
        (" >>", " >>"),
        ("<<", "<<"),
        (">>", ">>"),
    ] {
        if rest.starts_with(pattern) {
            return Some((pattern.len(), text));
        }
    }
    None
}

/// `LINE_BREAK`: two spaces or two backslashes before a newline
fn line_break(rest: &str) -> bool {
    rest.starts_with("  \n") || rest.starts_with("\\\\\n")
}

/// `ESCAPED_CHARS`
fn escaped_char(rest: &str) -> Option<char> {
    let c = rest.strip_prefix('\\')?.chars().next()?;
    "\\.*_+`<>()[]{}#!:|\"'$=-".contains(c).then_some(c)
}

/// `HTML_ELEMENT[name]`
pub(crate) fn is_html_element(name: &str) -> bool {
    scan::HTML_SPAN_ELEMENTS.contains(&name)
        || scan::HTML_BLOCK_ELEMENTS.contains(&name)
        || HTML_ELEMENTS_WITHOUT_BODY.contains(&name)
        || HTML_CONTENT_MODEL_BLOCK.contains(&name)
        || HTML_CONTENT_MODEL_SPAN.contains(&name)
        || HTML_CONTENT_MODEL_RAW.contains(&name)
}

pub(crate) const HTML_ELEMENTS_WITHOUT_BODY: [&str; 16] = [
    "area", "base", "br", "col", "command", "embed", "hr", "img", "input", "keygen", "link",
    "meta", "param", "source", "track", "wbr",
];

const HTML_CONTENT_MODEL_BLOCK: [&str; 29] = [
    "address",
    "applet",
    "article",
    "aside",
    "blockquote",
    "body",
    "dd",
    "details",
    "div",
    "dl",
    "fieldset",
    "figure",
    "figcaption",
    "footer",
    "form",
    "header",
    "hgroup",
    "iframe",
    "li",
    "main",
    "map",
    "menu",
    "nav",
    "noscript",
    "object",
    "section",
    "summary",
    "td",
    "math",
];

const HTML_CONTENT_MODEL_SPAN: [&str; 43] = [
    "a", "abbr", "acronym", "b", "bdo", "big", "button", "cite", "caption", "del", "dfn", "dt",
    "em", "h1", "h2", "h3", "h4", "h5", "h6", "i", "ins", "label", "legend", "optgroup", "p", "q",
    "rb", "rbc", "rp", "rt", "rtc", "ruby", "select", "small", "span", "strong", "sub", "sup",
    "th", "tt", "q", "q", "q",
];

const HTML_CONTENT_MODEL_RAW: [&str; 10] = [
    "script", "style", "math", "option", "textarea", "pre", "code", "kbd", "samp", "var",
];

/// `HTML_CONTENT_MODEL[name] == :raw` (the default for unknown elements)
fn content_model_raw(name: &str) -> bool {
    if HTML_CONTENT_MODEL_RAW.contains(&name) {
        return true;
    }
    !(HTML_CONTENT_MODEL_SPAN.contains(&name) || HTML_CONTENT_MODEL_BLOCK[..28].contains(&name))
}

/// `gsub(/\n+/, ' ')`
pub(crate) fn collapse_newlines(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut newline = false;
    for c in s.chars() {
        if c == '\n' {
            if !newline {
                out.push(' ');
            }
            newline = true;
        } else {
            out.push(c);
            newline = false;
        }
    }
    out
}

/// `gsub(ESCAPED_CHARS, '\1')`
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        if let Some(e) = escaped_char(rest) {
            out.push(e);
            rest = &rest[1 + e.len_utf8()..];
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// `LINK_INLINE_ID_RE`: `\s*?\[([^\]]+)?\]`; its length and ID
fn link_inline_id(rest: &str) -> Option<(usize, Option<String>)> {
    let ws = rest
        .chars()
        .take_while(|&c| is_space(c))
        .map(char::len_utf8)
        .sum::<usize>();
    // \s*? is lazy, but the bracket must come right after the whitespace either way
    for skip in (0..=ws).filter(|n| rest.is_char_boundary(*n)) {
        let after = &rest[skip..];
        if let Some(body) = after.strip_prefix('[') {
            let close = body.find(']')?;
            let id = &body[..close];
            return Some((
                skip + 1 + close + 1,
                (!id.is_empty()).then(|| id.to_owned()),
            ));
        }
    }
    None
}

/// `LINK_INLINE_TITLE_RE`: `\s*?(["'])(.+?)\1\s*?\)`; its length and the title
fn link_inline_title(rest: &str) -> Option<(usize, String)> {
    let ws = rest
        .chars()
        .take_while(|&c| is_space(c))
        .map(char::len_utf8)
        .sum::<usize>();
    let after = &rest[ws..];
    let quote = after.chars().next().filter(|c| is_quote(*c))?;
    let body = &after[1..];
    for (i, _) in body.match_indices(quote).filter(|(i, _)| *i > 0) {
        let tail = &body[i + 1..];
        let ws2 = tail
            .chars()
            .take_while(|&c| is_space(c))
            .map(char::len_utf8)
            .sum::<usize>();
        if tail[ws2..].starts_with(')') {
            return Some((ws + 1 + i + 1 + ws2 + 1, body[..i].to_owned()));
        }
    }
    None
}

/// `gsub(/[\u00A0\s]+/, ' ')`
pub(crate) fn normalize_space(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c == '\u{a0}' || is_space(c) {
            space = true;
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(c);
        }
    }
    if space {
        out.push(' ');
    }
    out
}

/// `\A(SECTIONS_RE) of (.*)\z`
fn sections_of(s: &str) -> Option<(&str, &str)> {
    sections(s)
        .into_iter()
        .find_map(|e| s[e..].strip_prefix(" of ").map(|rest| (&s[..e], rest)))
}

/// `SECTIONS_RE`
fn sections(s: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for e in xref_any(s) {
        if let Some(rest) = s[e..].strip_prefix(" and ") {
            for e2 in xref_any(rest) {
                out.push(e + 5 + e2);
            }
        }
    }
    out.extend(xref_any(s));
    out
}

fn xref_any(s: &str) -> Vec<usize> {
    let mut out = xref_single(s);
    out.extend(xref_multi(s));
    out
}

fn xref_single(s: &str) -> Vec<usize> {
    for kw in ["Section ", "Appendix ", "Table ", "Figure "] {
        if let Some(rest) = s.strip_prefix(kw) {
            return XrefEnd::all(rest)
                .into_iter()
                .map(|m| kw.len() + m.end)
                .collect();
        }
    }
    Vec::new()
}

/// Where an `XREF_RE` match ends, and its parts
struct XrefEnd {
    end: usize,
    /// The length of the base
    base: usize,
    /// Where the parenthesized text is
    text: Option<Range<usize>>,
}

impl XrefEnd {
    /// `XREF_RE`: where it can end, in the order the regex tries them
    ///
    /// Each with the base length and the parenthesized text.
    fn all(s: &str) -> Vec<Self> {
        let mut out = Vec::new();
        let greedy = base_len(s);
        let mut b = greedy;
        while b > 0 {
            if s.is_char_boundary(b) {
                if let Some(after) = s[b..].strip_prefix(" (") {
                    for close in txt_closes(after) {
                        out.push(Self {
                            end: b + 2 + close + 1,
                            base: b,
                            text: Some(b + 2..b + 2 + close),
                        });
                    }
                }
                out.push(Self {
                    end: b,
                    base: b,
                    text: None,
                });
            }
            b -= 1;
        }
        out
    }
}

/// `XREF_BASE`: the longest run of XML name characters (including `:`)
fn base_len(s: &str) -> usize {
    s.chars()
        .take_while(|&c| is_name_char(c) || c == ':')
        .map(char::len_utf8)
        .sum()
}

/// Where `XREF_TXT` followed by `)` can end (positions of the `)`), longest first
pub(crate) fn txt_closes(s: &str) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap();
        if c == '(' {
            match s[i + 1..].find(')') {
                Some(k) => i = i + 1 + k + 1,
                None => break,
            }
        } else {
            i += c.len_utf8();
        }
        ends.push(i);
    }
    let mut closes = ends
        .into_iter()
        .filter(|&q| s[q..].starts_with(')'))
        .collect::<Vec<_>>();
    closes.reverse();
    closes
}

fn xref_multi(s: &str) -> Vec<usize> {
    for kw in ["Sections ", "Appendices ", "Tables ", "Figures "] {
        if let Some(rest) = s.strip_prefix(kw) {
            let mut out = Vec::new();
            multi_tail(rest, 0, &mut out, 0);
            return out.into_iter().map(|e| kw.len() + e).collect();
        }
    }
    Vec::new()
}

/// `(?:XREF_RE, )*XREF_RE,? and XREF_RE`
fn multi_tail(s: &str, pos: usize, out: &mut Vec<usize>, depth: usize) {
    if depth > 16 {
        return;
    }
    for m in XrefEnd::all(&s[pos..]) {
        if s[pos + m.end..].starts_with(", ") {
            multi_tail(s, pos + m.end + 2, out, depth + 1);
        }
    }
    for m in XrefEnd::all(&s[pos..]) {
        let after = pos + m.end;
        for comma in [true, false] {
            let mut j = after;
            if comma {
                if !s[j..].starts_with(',') {
                    continue;
                }
                j += 1;
            }
            if let Some(rest) = s[j..].strip_prefix(" and ") {
                for m2 in XrefEnd::all(rest) {
                    out.push(j + 5 + m2.end);
                }
            }
        }
    }
}

/// kramdown-rfc's `handle_bares`: section references in `{{Section 1 of RFC1}}` and friends
fn handle_bares(
    out: &mut Vec<Span>,
    s: &str,
    attr: &mut super::ast::Attrs,
    format: &str,
    href: &str,
    last_join: Option<&str>,
    line: usize,
) {
    // `\A(XREF_ANY) and (XREF_ANY)\z`
    for e in xref_any(s) {
        if let Some(rest) = s[e..].strip_prefix(" and ")
            && xref_any(rest).contains(&rest.len())
        {
            let mut ignored = Vec::new();
            handle_bares(out, &s[..e], &mut ignored, "", href, Some(" and "), line);
            handle_bares(out, rest, &mut ignored, "", href, Some(" of "), line);
            return;
        }
    }

    let reftype = s.chars().take_while(|&c| is_word(c)).collect::<String>();
    let issection = reftype.starts_with(['S', 'A']);
    let href = href.split_whitespace().next().unwrap_or_default();
    let (target1, target2) = match href.split_once('@') {
        Some((a, b)) => (a, Some(b)),
        None => (href, None),
    };
    let mut multi = last_join.is_some();
    let (sn, rest) = match s.split_once(' ') {
        Some((sn, rest)) => (sn, rest.trim_start()),
        None => (s, ""),
    };
    let mut sn = Some(sn);
    let mut rest = rest.to_owned();

    while let Some(XrefEnd {
        end: e,
        base: b,
        text,
    }) = XrefEnd::all(&rest).into_iter().next()
    {
        let sep = [", and ", ", ", " and "]
            .into_iter()
            .find(|sep| rest[e..].starts_with(sep));
        let base = rest[..b].to_owned();
        let text = text.map(|r| rest[r].to_owned());
        if !multi && text.is_none() && sep.is_none() && target2.is_none() && issection {
            set_attr(attr, "section", base);
            set_attr(attr, "sectionFormat", format.to_owned());
            return;
        }
        if let Some(sn) = sn.take() {
            add_text(out, &format!("{sn} "), line);
        }
        multi = true;
        let len = e + sep.map_or(0, str::len);
        rest = rest[len..].to_owned();

        let mut xref = Span::new(SpanKind::Xref, line);
        set_attr(&mut xref.attrs, "target", target1.to_owned());
        set_attr(&mut xref.attrs, "section", base.clone());
        set_attr(&mut xref.attrs, "sectionFormat", "bare".to_owned());
        if let Some(text) = text {
            set_attr(&mut xref.attrs, "text", text);
        }
        if !issection {
            let kind = reftype.to_lowercase();
            let kind = kind.strip_suffix('s').unwrap_or(&kind);
            set_attr(&mut xref.attrs, "relative", format!("#{kind}-{base}"));
        }
        out.push(xref);

        let mut andof = sep.or(last_join).unwrap_or(" of ").to_owned();
        if andof == " of " && target2.is_some() {
            andof.push_str(&rfc_mention(target1));
        }
        add_text(out, &andof, line);
    }
}

/// kramdown-rfc's `rfc_mention`: "RFC9420" becomes "RFC 9420 "
fn rfc_mention(target: &str) -> String {
    let letters = target
        .chars()
        .take_while(|c| c.is_ascii_uppercase())
        .count();
    format!("{} {} ", &target[..letters], &target[letters..])
}

/// `\A(.*), (SECTIONS_RE)\z`
fn sections_comma(s: &str) -> Option<(&str, &str)> {
    let mut positions = s.match_indices(", ").map(|(i, _)| i).collect::<Vec<_>>();
    positions.reverse();
    positions
        .into_iter()
        .find(|&i| sections_full(&s[i + 2..]))
        .map(|i| (&s[..i], &s[i + 2..]))
}

pub(crate) fn sections_full(s: &str) -> bool {
    sections(s).contains(&s.len())
}

/// `\A(.*) \((SECTIONS_RE)\)\z`
fn sections_parens(s: &str) -> Option<(&str, &str)> {
    let inner = s.strip_suffix(')')?;
    let mut positions = inner
        .match_indices(" (")
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    positions.reverse();
    positions
        .into_iter()
        .find(|&i| sections_full(&inner[i + 2..]))
        .map(|i| (&s[..i], &inner[i + 2..]))
}

/// The base and the parenthesized text of an `XREF_RE` match
struct XrefParts<'a> {
    base: &'a str,
    text: Option<&'a str>,
}

impl<'a> XrefParts<'a> {
    fn of(s: &'a str, m: &XrefEnd) -> Self {
        Self {
            base: &s[..m.base],
            text: m.text.clone().map(|r| &s[r]),
        }
    }

    /// `XREF_RE_M<(.+)\z`: the reference, and the target
    fn lt(s: &str) -> Option<(XrefParts<'_>, &str)> {
        XrefEnd::all(s).into_iter().find_map(|m| {
            let target = s[m.end..].strip_prefix('<')?;
            (!target.is_empty()).then(|| (XrefParts::of(s, &m), target))
        })
    }

    /// `XREF_RE_M\z`
    fn full(s: &str) -> Option<XrefParts<'_>> {
        XrefEnd::all(s)
            .into_iter()
            .find(|m| m.end == s.len())
            .map(|m| XrefParts::of(s, &m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[Span]) -> String {
        spans
            .iter()
            .map(|s| match &s.kind {
                SpanKind::Text(t) => t.clone(),
                SpanKind::Em(c) => format!("<em>{}</em>", text(c)),
                SpanKind::Strong(c) => format!("<strong>{}</strong>", text(c)),
                SpanKind::Codespan(c) => format!("<code>{c}</code>"),
                SpanKind::Link(c) => format!("<a>{}</a>", text(c)),
                SpanKind::Xref => format!("<xref {:?}/>", s.attrs),
                SpanKind::Br => "<br/>".to_owned(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    fn render(src: &str) -> String {
        let ctx = Context::new(vec!["RFC9420".to_owned()]);
        text(&SpanParser::parse(&ctx, src, 1))
    }

    #[test]
    fn emphasis() {
        assert_eq!(render("***both***"), "<strong><em>both</em></strong>");
        assert_eq!(render("**x*"), "<em>*x</em>");
        assert_eq!(render("a * b"), "a * b");
        assert_eq!(render("snake_case_name"), "snake_case_name");
        assert_eq!(render("*a **b** c*"), "<em>a <strong>b</strong> c</em>");
    }

    #[test]
    fn code_and_escapes() {
        assert_eq!(render("`a|b` \\* \\&"), "<code>a|b</code> * \\&");
        assert_eq!(render("`` a`b ``"), "<code>a`b</code>");
        assert_eq!(render("x  \ny"), "x<br/>\ny");
        assert_eq!(render("&amp; &bogus; &#65;"), "& &bogus; A");
        assert_eq!(render("a -- b \"c\""), "a -- b \"c\"");
    }

    #[test]
    fn links() {
        assert_eq!(render("[x](http://a)"), "<a>x</a>");
        assert_eq!(render("[RFC9420]"), "<a>RFC9420</a>");
        assert_eq!(render("[nope]"), "[nope]");
        assert_eq!(
            render("<https://example.com/a>"),
            "<a>https://example.com/a</a>"
        );
    }

    #[test]
    fn xrefs() {
        assert_eq!(render("{{RFC9420}}"), "<xref [(\"target\", \"RFC9420\")]/>");
        assert_eq!(
            render("{{Section 3 of RFC9420}}"),
            "<xref [(\"section\", \"3\"), (\"sectionFormat\", \"of\"), (\"target\", \"RFC9420\")]/>"
        );
        assert_eq!(
            render("{{RFC9420, Section 12}}"),
            "<xref [(\"section\", \"12\"), (\"sectionFormat\", \"comma\"), (\"target\", \"RFC9420\")]/>"
        );
        assert!(render("{{Sections 1 and 2 of RFC9420}}").starts_with("Sections <xref"));
        assert_eq!(render("{{1x}}"), "<xref [(\"target\", \"_1x\")]/>");
    }
}
