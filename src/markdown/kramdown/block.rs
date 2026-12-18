use std::mem::take;

use winnow::{
    Parser,
    combinator::{alt, opt, peek},
    token::{none_of, one_of, take_till, take_until, take_while},
};

use super::{
    AbbrevDef, Context, LinkDef,
    ast::{
        Align, Block, BlockKind, CodeBlock, DlItem, Eob, Header, Ial, Item, List, Paragraph, Table,
        TableSection, TableSectionKind, Term, set_attr,
    },
    normalize_link_id, parse_attribute_list,
    scan::{
        self, HtmlTag, MarkerKind, at_end, blank_lines, check, eob_marker, horizontal_rule,
        ial_block_start, is_hspace, is_name_char, is_space, is_span_element, lazy_end,
        lazy_end_html_start, lazy_end_html_stop, line, list_start, nonblank_line, opt_space,
        peek_match, run,
    },
    span::{self, ParserSet, SpanParser, is_html_element},
};
use crate::markdown::kramdown::ast::{Span, SpanKind};

/// The block pass: kramdown's `parse_blocks` and its block parsers
///
/// At each position, the parsers are tried in kramdown's order (with kramdown-rfc's processing
/// instructions first); the first one that handles the input appends to the tree. Paragraphs take
/// everything else, up to a blank line or a few other things (`PARAGRAPH_END`), which is why
/// lists, quotes and headers don't interrupt them.
pub(crate) struct BlockParser<'c> {
    ctx: &'c mut Context,
}

impl<'c> BlockParser<'c> {
    pub(crate) fn new(ctx: &'c mut Context) -> Self {
        Self { ctx }
    }

    /// kramdown's `parse_blocks`, appending to `tree`
    fn parse_into(&mut self, tree: &mut Vec<Block>, text: &str, line: usize) {
        let mut st = State {
            tree: take(tree),
            block_ial: None,
        };
        let mut src = Src { text, pos: 0, line };
        while !src.eos() {
            let handled = self.block_pi(&mut src, &mut st)
                || self.blank_line(&mut src, &mut st)
                || self.codeblock(&mut src, &mut st)
                || self.codeblock_fenced(&mut src, &mut st)
                || self.blockquote(&mut src, &mut st)
                || self.atx_header(&mut src, &mut st)
                || self.horizontal_rule(&mut src, &mut st)
                || self.list(&mut src, &mut st)
                || self.definition_list(&mut src, &mut st)
                || self.block_html(&mut src, &mut st)
                || self.setext_header(&mut src, &mut st)
                || self.block_math(&mut src, &mut st)
                || self.table(&mut src, &mut st)
                || self.footnote_definition(&mut src, &mut st)
                || self.link_definition(&mut src, &mut st)
                || self.abbrev_definition(&mut src, &mut st)
                || self.block_extensions(&mut src, &mut st)
                || self.eob_marker(&mut src, &mut st)
                || self.paragraph(&mut src, &mut st, true);
            if !handled {
                // "this should not occur": kramdown adds the line as text
                self.paragraph(&mut src, &mut st, false);
            }
        }
        *tree = st.tree;
    }

    /// kramdown-rfc's `parse_block_pi`: `<?...?>`
    fn block_pi(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        if !check(src.rest(), (opt_space, "<?")) {
            return false;
        }
        let line = src.line_no();
        let Some((pi, _)) = src.scan(scan::instruction) else {
            return false;
        };
        st.tree
            .push(Block::new(BlockKind::XmlPi(pi.to_owned()), line));
        src.scan(scan::trailing_whitespace);
        true
    }

    fn blank_line(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let line = src.line_no();
        let Some((blank, _)) = src.scan(blank_lines) else {
            return false;
        };
        match st.tree.last_mut() {
            Some(Block {
                kind: BlockKind::Blank(prev),
                ..
            }) => prev.push_str(blank),
            _ => {
                let block = st.new_block(BlockKind::Blank(blank.to_owned()), line);
                st.tree.push(block);
            }
        }
        true
    }

    /// An indented code block
    fn codeblock(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        if !rest.starts_with('\t') && !rest.starts_with("    ") {
            return false;
        }
        let line = src.line_no();
        let len = codeblock_match(rest);
        let data = &rest[..len];
        src.pos += len;

        // Lazy lines are joined to the line before, and one level of indentation is removed
        let data = join_lazy_lines(data);
        let data = remove_indent(&data);
        let block = st.new_block(
            BlockKind::CodeBlock(CodeBlock {
                text: data,
                lang: None,
                fenced: false,
            }),
            line,
        );
        st.tree.push(block);
        true
    }

    /// `~~~` fenced code blocks (kramdown doesn't know about backtick fences)
    fn codeblock_fenced(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        let fence = rest.chars().take_while(|&c| c == '~').count();
        if fence < 3 {
            return false;
        }
        let Some((opening, lang)) = fence_opening(&rest[fence..]) else {
            return false;
        };
        let body_start = fence + opening;
        let mut offset = body_start;
        let mut found = None;
        while offset < rest.len() {
            let line_end = rest[offset..]
                .find('\n')
                .map_or(rest.len(), |i| offset + i + 1);
            let l = &rest[offset..line_end];
            let tildes = l.chars().take_while(|&c| c == '~').count();
            if tildes >= fence && l.ends_with('\n') && l[tildes..l.len() - 1].chars().all(is_hspace)
            {
                found = Some((offset, line_end));
                break;
            }
            offset = line_end;
        }
        let Some((body_end, end)) = found else {
            return false;
        };

        let line = src.line_no();
        let body = rest[body_start..body_end].to_owned();
        src.pos += end;
        let mut block = st.new_block(
            BlockKind::CodeBlock(CodeBlock {
                text: body,
                lang: lang.map(|(full, _)| full.to_owned()),
                fenced: true,
            }),
            line,
        );
        if let Some((_, class)) = lang {
            set_attr(&mut block.attrs, "class", format!("language-{class}"));
        }
        st.tree.push(block);
        true
    }

    fn blockquote(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        if !check(src.rest(), (opt_space, '>')) {
            return false;
        }
        let line = src.line_no();
        let mut result = String::new();
        if let Some((l, _)) = src.scan(line_parser) {
            result.push_str(l);
        }
        while !lazy_end(src.rest()) {
            match src.scan(line_parser) {
                Some((l, _)) => result.push_str(l),
                None => break,
            }
        }

        // BLOCKQUOTE_START removed from every line
        let mut text = String::with_capacity(result.len());
        for l in result.split_inclusive('\n') {
            let mut i = l;
            let stripped = match (opt_space, '>', opt(' ')).parse_next(&mut i) {
                Ok(_) => i,
                Err(_) => l,
            };
            text.push_str(stripped);
        }

        let mut block = st.new_block(BlockKind::Blockquote(Vec::new()), line);
        let children = self.parse(&text, line);
        block.kind = BlockKind::Blockquote(children);
        st.tree.push(block);
        true
    }

    pub(crate) fn parse(&mut self, text: &str, line: usize) -> Vec<Block> {
        let mut tree = Vec::new();
        self.parse_into(&mut tree, text, line);
        tree
    }

    fn atx_header(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        let Some((matched, (level, contents))) = peek_match(rest, atx_start) else {
            return false;
        };
        if !st.after_block_boundary() {
            return false;
        }
        let (text, id) = header_contents(rstrip(contents));
        let text = strip_closing_hashes(&text);
        if text.is_empty() {
            return false;
        }
        let line = src.line_no();
        src.pos += matched.len();
        self.add_header(st, level, text, id, line);
        true
    }

    fn add_header(
        &mut self,
        st: &mut State,
        level: usize,
        text: String,
        id: Option<String>,
        line: usize,
    ) {
        let mut block = st.new_block(
            BlockKind::Header(Header {
                level,
                raw: text,
                spans: Vec::new(),
            }),
            line,
        );
        if let Some(id) = id {
            set_attr(&mut block.attrs, "id", id);
        }
        st.tree.push(block);
    }

    fn horizontal_rule(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let line = src.line_no();
        if src.scan(horizontal_rule).is_none() {
            return false;
        }
        let block = st.new_block(BlockKind::Hr, line);
        st.tree.push(block);
        true
    }

    fn list(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        let kind = if check(rest, (MarkerKind::Bullet).marker(3)) {
            MarkerKind::Bullet
        } else if check(rest, (MarkerKind::Number).marker(3)) {
            MarkerKind::Number
        } else {
            return false;
        };

        let line = src.line_no();
        let mut list = st.new_block(BlockKind::Hr, line);
        let mut first_marker = None;
        let mut items = Vec::new();
        let mut max_space = 3;
        let mut indentation = 0;
        let mut eob_found = false;
        let mut nested_list_found = false;
        let mut last_is_blank = false;

        while !src.eos() {
            let line = src.line_no();
            let rest = src.rest();
            if last_is_blank && check(rest, horizontal_rule) {
                break;
            } else if src.scan(eob_marker).is_some() {
                eob_found = true;
                break;
            } else if let Some((_, (marker, tail))) = src.scan(kind.marker(max_space)) {
                first_marker.get_or_insert_with(|| marker.trim().to_owned());
                let (value, ind) = first_list_line(marker.chars().count(), tail);
                indentation = ind;
                let (value, ial) = item_ial(&value);
                max_space = fetch_max_space(indentation);
                nested_list_found = list_start(&value);
                last_is_blank = false;
                items.push(RawItem {
                    values: vec![value],
                    line,
                    ial,
                });
            } else if let Some(result) = src
                .scan(content_line(indentation))
                .or_else(|| match last_is_blank {
                    false => src.scan(lazy_line(indentation)),
                    true => None,
                })
                .map(|(m, _)| m.to_owned())
            {
                let Some(item) = items.last_mut() else {
                    break;
                };
                let prefix = " ".repeat(indentation);
                let (mut result, found) = match result.strip_prefix(&prefix) {
                    Some(stripped) => (stripped.to_owned(), true),
                    None => (result, false),
                };
                if !nested_list_found && found && list_start(&result) {
                    item.values.push(String::new());
                    nested_list_found = true;
                } else if nested_list_found && !found && list_start(&result) {
                    result = format!("{}{result}", " ".repeat(indentation + 4));
                }
                item.values.last_mut().unwrap().push_str(&result);
                last_is_blank = false;
            } else if let Some((blank, _)) = src.scan(blank_lines) {
                let Some(item) = items.last_mut() else {
                    break;
                };
                nested_list_found = true;
                last_is_blank = true;
                item.values.last_mut().unwrap().push_str(blank);
            } else {
                break;
            }
        }

        let count = items.len();
        let mut parsed = Vec::with_capacity(count);
        let mut last = None;
        for raw in items {
            let mut children = Vec::new();
            let mut location = raw.line;
            for value in &raw.values {
                self.parse_into(&mut children, value, location);
                location += value.matches('\n').count();
            }
            parsed.push(Item {
                children,
                attrs: Vec::new(),
                ial: raw.ial,
                line: raw.line,
            });
        }

        for idx in 0..parsed.len() {
            if parsed[idx].children.is_empty() {
                continue;
            }
            {
                let children = &mut parsed[idx].children;
                if children.len() >= 2
                    && matches!(children[0].kind, BlockKind::P(_))
                    && matches!(children[1].kind, BlockKind::Eob(_))
                    && children[0].ial.is_some()
                {
                    children.remove(1);
                }
            }
            let is_last = idx + 1 == count;
            let transparent = {
                let children = &parsed[idx].children;
                matches!(children[0].kind, BlockKind::P(_))
                    && (children.len() < 2
                        || !matches!(children[1].kind, BlockKind::Blank(_))
                        || (is_last && children.len() == 2 && !eob_found))
                    && (!is_last
                        || count == 1
                        || parsed[..count - 1]
                            .iter()
                            .any(|cit| match cit.children.first() {
                                Some(Block {
                                    kind: BlockKind::P(p),
                                    ..
                                }) => p.transparent,
                                _ => true,
                            }))
            };
            let children = &mut parsed[idx].children;
            if transparent {
                let more = children.len() > 1 && !matches!(children[1].kind, BlockKind::Blank(_));
                if let BlockKind::P(p) = &mut children[0].kind {
                    if more {
                        p.raw.push('\n');
                    }
                    p.transparent = true;
                }
            }
            last = match children.last().map(|b| &b.kind) {
                Some(BlockKind::Blank(_)) => children.pop(),
                _ => None,
            };
        }

        list.kind = BlockKind::List(List {
            ordered: kind == MarkerKind::Number,
            first_marker: first_marker.unwrap_or_default(),
            items: parsed,
        });
        st.tree.push(list);
        if let Some(last) = last.filter(|_| !eob_found) {
            st.tree.push(last);
        }
        true
    }

    fn definition_list(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        if !check(src.rest(), (MarkerKind::Definition).marker(3)) {
            return false;
        }
        let children = &st.tree;
        let is_p = |b: &Block| matches!(b.kind, BlockKind::P(_));
        let ok = match children.len() {
            0 => false,
            1 => is_p(&children[0]),
            n => {
                is_p(&children[n - 1])
                    || (matches!(&children[n - 1].kind, BlockKind::Blank(b) if b == "\n")
                        && is_p(&children[n - 2]))
            }
        };
        if !ok {
            return false;
        }

        let mut first_as_para = false;
        let mut deflist = st.new_block(BlockKind::Dl(Vec::new()), 0);
        let mut para = st.tree.pop().unwrap();
        if matches!(para.kind, BlockKind::Blank(_)) {
            para = st.tree.pop().unwrap();
            first_as_para = true;
        }
        deflist.line = para.line;
        let BlockKind::P(p) = &para.kind else {
            unreachable!()
        };

        let mut items = Vec::new();
        let term_line = src.line_no();
        for term in p.raw.split('\n').filter(|t| !t.is_empty()) {
            let (raw, ial) = item_ial(term);
            items.push(DlItem::Dt(Term {
                raw,
                spans: Vec::new(),
                attrs: Vec::new(),
                ial,
                line: term_line,
            }));
        }
        deflist.ial = para.ial.clone();

        let mut raw_items = Vec::new();
        let mut max_space = 3;
        let mut indentation = 0;
        let mut last_is_blank = false;
        while !src.eos() {
            let line = src.line_no();
            if let Some((_, (marker, tail))) = src.scan((MarkerKind::Definition).marker(max_space))
            {
                let (value, ind) = first_list_line(marker.chars().count(), tail);
                indentation = ind;
                let (value, ial) = item_ial(&value);
                raw_items.push((
                    RawItem {
                        values: vec![value],
                        line,
                        ial,
                    },
                    first_as_para,
                ));
                items.push(DlItem::Dd(Item {
                    children: Vec::new(),
                    attrs: Vec::new(),
                    ial: None,
                    line,
                }));
                max_space = fetch_max_space(indentation);
                first_as_para = false;
                last_is_blank = false;
            } else if check(src.rest(), eob_marker) {
                break;
            } else if let Some(result) = src
                .scan(content_line(indentation))
                .or_else(|| match last_is_blank {
                    false => src.scan(lazy_line(indentation)),
                    true => None,
                })
                .map(|(m, _)| m.to_owned())
            {
                let Some((item, _)) = raw_items.last_mut() else {
                    break;
                };
                let prefix = " ".repeat(indentation);
                let result = result.strip_prefix(&prefix).unwrap_or(&result).to_owned();
                item.values[0].push_str(&result);
                first_as_para = false;
                last_is_blank = false;
            } else if let Some((blank, _)) = src.scan(blank_lines) {
                let Some((item, _)) = raw_items.last_mut() else {
                    break;
                };
                first_as_para = true;
                item.values[0].push_str(blank);
                last_is_blank = true;
            } else {
                break;
            }
        }

        let mut last = None;
        let mut raw_iter = raw_items.into_iter();
        for item in items.iter_mut() {
            let DlItem::Dd(dd) = item else {
                continue;
            };
            let (raw, first_as_para) = raw_iter.next().unwrap();
            dd.ial = raw.ial;
            let mut children = self.parse(&raw.values[0], raw.line);
            last = match children.last().map(|b| &b.kind) {
                Some(BlockKind::Blank(_)) => children.pop(),
                _ => None,
            };
            let more = children.len() > 1;
            if let Some(Block {
                kind: BlockKind::P(p),
                ..
            }) = children.first_mut()
                && !first_as_para
            {
                if more {
                    p.raw.push('\n');
                }
                p.transparent = true;
            }
            dd.children = children;
        }

        let n = st.tree.len();
        if let Some(Block {
            kind: BlockKind::Dl(prev),
            ..
        }) = st.tree.last_mut()
        {
            prev.extend(items);
        } else if n >= 2
            && matches!(st.tree[n - 1].kind, BlockKind::Blank(_))
            && matches!(st.tree[n - 2].kind, BlockKind::Dl(_))
        {
            st.tree.pop();
            if let BlockKind::Dl(prev) = &mut st.tree.last_mut().unwrap().kind {
                prev.extend(items);
            }
        } else {
            deflist.kind = BlockKind::Dl(items);
            st.tree.push(deflist);
        }
        if let Some(last) = last {
            st.tree.push(last);
        }
        true
    }

    /// Block-level HTML: comments; elements aren't supported
    fn block_html(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        if !check(
            rest,
            (opt_space, '<', |i: &mut &str| {
                alt((scan::html_name.void(), "!--".void(), "/".void())).parse_next(i)
            }),
        ) {
            return false;
        }
        let line = src.line_no();
        if let Some((comment, _)) = src.scan(scan::comment) {
            st.tree
                .push(Block::new(BlockKind::XmlComment(comment.to_owned()), line));
            src.scan(scan::trailing_whitespace);
            return true;
        }
        let Some((
            matched,
            (
                _,
                HtmlTag {
                    name,
                    attrs,
                    closed,
                },
            ),
        )) = peek_match(rest, (opt_space, HtmlTag::parse))
        else {
            return false;
        };
        if is_span_element(&name.to_lowercase()) {
            return false;
        }
        src.pos += matched.len();
        let known = is_html_element(&name.to_lowercase());
        let name = if known { name.to_lowercase() } else { name };
        let attrs = attrs
            .into_iter()
            .map(|(k, v)| (if known { k.to_lowercase() } else { k }, v))
            .collect::<Vec<_>>();
        let closed = closed || span::HTML_ELEMENTS_WITHOUT_BODY.contains(&name.as_str());

        // Block HTML content is raw (kramdown's `parse_block_html` is off)
        let children = match closed {
            true => Vec::new(),
            false => {
                let children = src.parse_raw_html(&name, known, line);
                src.scan(scan::trailing_whitespace);
                children
            }
        };
        let mut element = Span::new(
            SpanKind::Html {
                name,
                children,
                raw: true,
            },
            line,
        );
        element.attrs = attrs;
        let block = st.new_block(BlockKind::Html(element), line);
        st.tree.push(block);
        true
    }

    fn setext_header(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let Some((matched, (contents, c))) = peek_match(src.rest(), setext_start) else {
            return false;
        };
        if !st.after_block_boundary() {
            return false;
        }
        let (text, id) = header_contents(rstrip(contents));
        if text.is_empty() {
            return false;
        }
        let line = src.line_no();
        src.pos += matched.len();
        self.add_header(st, if c == '-' { 2 } else { 1 }, text, id, line);
        true
    }

    /// `$$...$$` on its own
    fn block_math(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        let Some((
            matched,
            BlockMathStart {
                escaped,
                body,
                newline,
            },
        )) = peek_match(rest, BlockMathStart::parse)
        else {
            return false;
        };
        if !st.after_block_boundary() {
            return false;
        }
        if escaped {
            if newline {
                src.scan((opt_space, '\\'));
            }
            return false;
        }
        let line = src.line_no();
        let after = &rest[matched.len()..];
        if !before_block_boundary(after) {
            return false;
        }
        src.pos += matched.len();
        let block = st.new_block(BlockKind::Math(body.trim().to_owned()), line);
        st.tree.push(block);
        true
    }

    fn table(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        if !check(rest, (opt_space, peek(none_of(is_space)), table_line)) {
            return false;
        }
        if !st.after_block_boundary() {
            return false;
        }
        let saved = src.pos;
        let line = src.line_no();
        let mut block = st.new_block(BlockKind::Hr, line);
        let leading_pipe =
            peek_match(rest, table_line).is_some_and(|(l, _)| lstrip(l).starts_with('|'));
        src.scan(table_sep_line);

        let mut sections = Vec::new();
        let mut rows = Vec::new();
        let mut alignment = Vec::new();
        let mut has_footer = false;
        let mut columns = 0;
        let add_container = |sections: &mut Vec<TableSection>,
                             rows: &mut Vec<Vec<super::ast::Cell>>,
                             kind: TableSectionKind,
                             has_footer: bool,
                             force: bool| {
            if !has_footer || kind != TableSectionKind::Body || force {
                sections.push(TableSection {
                    kind,
                    rows: take(rows),
                });
            }
        };

        while !src.eos() {
            if !check(src.rest(), table_line) {
                break;
            }
            if let Some((_, sep)) = src.scan(table_sep_line) {
                if rows.is_empty() {
                } else if alignment.is_empty() && !has_footer {
                    add_container(
                        &mut sections,
                        &mut rows,
                        TableSectionKind::Head,
                        has_footer,
                        false,
                    );
                    alignment = alignments(sep);
                } else {
                    add_container(
                        &mut sections,
                        &mut rows,
                        TableSectionKind::Body,
                        has_footer,
                        false,
                    );
                }
            } else if src.scan(table_fsep_line).is_some() {
                if !rows.is_empty() {
                    add_container(
                        &mut sections,
                        &mut rows,
                        TableSectionKind::Body,
                        has_footer,
                        true,
                    );
                }
                has_footer = true;
            } else if let Some((_, row)) = src.scan(table_row_line) {
                let line = src.line_no();
                let mut cells = split_row(&*self.ctx, row, line);
                if leading_pipe && cells.first().is_some_and(|c| c.trim().is_empty()) {
                    cells.remove(0);
                }
                if cells.last().is_some_and(|c| c.trim().is_empty()) {
                    cells.pop();
                }
                columns = columns.max(cells.len());
                rows.push(
                    cells
                        .into_iter()
                        .map(|c| super::ast::Cell {
                            raw: c
                                .trim_matches(|c: char| is_space(c) || c == '\0')
                                .to_owned(),
                            spans: Vec::new(),
                        })
                        .collect(),
                );
            } else {
                break;
            }
        }

        if !before_block_boundary(src.rest()) {
            src.pos = saved;
            return false;
        }

        // The whole table must have pipes outside code spans and HTML on every line
        let table_text = &src.text[saved..src.pos.saturating_sub(1)];
        let spans = SpanParser::parse_with(&*self.ctx, table_text, line, ParserSet::CodespanHtml);
        let mut pipe_on_line = false;
        for c in &spans {
            let value = match &c.kind {
                SpanKind::Text(t) => t.as_str(),
                SpanKind::Codespan(t) => t.as_str(),
                SpanKind::Html { name, .. } => name.as_str(),
                SpanKind::XmlComment(t) => t.as_str(),
                _ => continue,
            };
            let lines = ruby_split_lines(value);
            if matches!(c.kind, SpanKind::Codespan(_)) {
                if lines.len() > 2 || (lines.len() == 2 && !pipe_on_line) {
                    break;
                } else if lines.len() == 2 && pipe_on_line {
                    pipe_on_line = false;
                }
            } else {
                if lines.len() > 1 && !pipe_on_line && !lines.first().is_some_and(|l| pipe_check(l))
                {
                    break;
                }
                pipe_on_line = (if lines.len() > 1 { false } else { pipe_on_line })
                    || lines.last().is_some_and(|l| pipe_check(l));
            }
        }
        if !pipe_on_line {
            src.pos = saved;
            return false;
        }

        if !rows.is_empty() {
            let kind = match has_footer {
                true => TableSectionKind::Foot,
                false => TableSectionKind::Body,
            };
            add_container(&mut sections, &mut rows, kind, has_footer, false);
        }
        if !sections.iter().any(|s| s.kind == TableSectionKind::Body) {
            src.pos = saved;
            return false;
        }
        for section in &mut sections {
            for row in &mut section.rows {
                while row.len() < columns {
                    row.push(super::ast::Cell::default());
                }
            }
        }
        alignment.truncate(columns);
        while alignment.len() < columns {
            alignment.push(Align::Default);
        }

        block.kind = BlockKind::Table(Table {
            alignment,
            sections,
        });
        st.tree.push(block);
        true
    }

    fn footnote_definition(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        let Some((matched, name)) = peek_match(rest, (opt_space, "[^", scan::ald_id_name, "]:"))
            .map(|(m, (_, _, name, _))| (m, name))
        else {
            return false;
        };
        let after = &rest[matched.len()..];
        let Some(first_end) = after.find('\n') else {
            return false;
        };
        let len = first_end + 1 + codeblock_match(&after[first_end + 1..]);
        let line = src.line_no();
        let content = remove_indent(&after[..len]);
        let name = name.to_owned();
        src.pos += matched.len() + len;
        let children = self.parse(&content, line);
        self.ctx.footnotes.insert(name, children);
        let block = st.new_block(BlockKind::Eob(Eob::FootnoteDef), line);
        st.tree.push(block);
        true
    }

    fn link_definition(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let Some(LinkDefinition { len, id, def }) = LinkDefinition::parse(src.rest()) else {
            return false;
        };
        let line = src.line_no();
        src.pos += len;
        let block = st.new_block(BlockKind::Eob(Eob::LinkDef), line);
        st.tree.push(block);
        self.ctx.link_defs.insert(normalize_link_id(&id), def);
        true
    }

    fn abbrev_definition(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        let mut i = rest;
        if (opt_space, "*[").parse_next(&mut i).is_err() {
            return false;
        }
        let line_end = i.find('\n').unwrap_or(i.len());
        let Some(close) = i[..line_end]
            .get(1..)
            .and_then(|s| s.find("]:"))
            .map(|p| p + 1)
        else {
            return false;
        };
        let id = i[..close].to_owned();
        let text = i[close + 2..line_end].trim_matches(|c: char| is_space(c) || c == '\0');
        let line = src.line_no();
        let consumed = rest.len() - i.len() + line_end + 1;
        let text = text.to_owned();
        src.pos += consumed.min(rest.len());
        let block = st.new_block(BlockKind::Eob(Eob::AbbrevDef), line);
        st.tree.push(block);
        match self.ctx.abbrevs.iter_mut().find(|a| a.key == id) {
            Some(def) => {
                def.title = text;
                def.line = line;
            }
            None => self.ctx.abbrevs.push(AbbrevDef {
                key: id,
                title: text,
                line,
            }),
        }
        true
    }

    /// ALDs, block extensions and block IALs
    fn block_extensions(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let rest = src.rest();
        if !check(rest, (opt_space, "{:")) {
            return false;
        }
        let line = src.line_no();
        if let Some((_, (name, inner))) = src.scan(ald_start) {
            let ald = self.ctx.alds.entry(name.to_owned()).or_default();
            parse_attribute_list(inner, ald);
            let block = st.new_block(BlockKind::Eob(Eob::Ald), line);
            st.tree.push(block);
            return true;
        }
        if let Some((matched, tag)) = peek_match(rest, ExtTag::block_start) {
            return self.block_extension(src, st, matched.len(), tag, line);
        }
        if let Some((_, inner)) = src.scan(ial_block_start) {
            let attach = match st.tree.last() {
                Some(last) => {
                    !matches!(last.kind, BlockKind::Blank(_))
                        && match last.kind {
                            BlockKind::Eob(kind) => {
                                matches!(kind, Eob::LinkDef | Eob::AbbrevDef | Eob::FootnoteDef)
                            }
                            _ => true,
                        }
                }
                None => false,
            };
            if attach {
                let last = st.tree.last_mut().unwrap();
                parse_attribute_list(inner, last.ial.get_or_insert_with(Ial::default));
                if !check(src.rest(), ial_block_start) {
                    let block = st.new_block(BlockKind::Eob(Eob::Ial), line);
                    st.tree.push(block);
                }
            } else {
                parse_attribute_list(inner, st.block_ial.get_or_insert_with(Ial::default));
            }
            return true;
        }
        false
    }

    fn block_extension(
        &mut self,
        src: &mut Src<'_>,
        st: &mut State,
        len: usize,
        tag: ExtTag,
        line: usize,
    ) -> bool {
        let ExtTag::Start { name, opts, closed } = tag else {
            return false;
        };
        let after = &src.rest()[len..];
        let body = match closed {
            true => None,
            // EXT_BLOCK_STOP_STR: a line `{:/}` or `{:/name}`
            false => {
                let mut offset = 0;
                let mut found = None;
                while offset < after.len() {
                    let end = after[offset..]
                        .find('\n')
                        .map_or(after.len(), |i| offset + i + 1);
                    let l = &after[offset..end];
                    let mut i = l;
                    let stop = (
                        opt_space,
                        "{:/",
                        opt(name.as_str()),
                        '}',
                        take_while(0.., ' '),
                        '\n',
                    )
                        .parse_next(&mut i);
                    if stop.is_ok() {
                        found = Some((offset, offset + (l.len() - i.len())));
                        break;
                    }
                    offset = end;
                }
                let Some((body_end, stop_end)) = found else {
                    return false;
                };
                let mut body = after[..body_end].to_owned();
                if body.ends_with('\n') {
                    body.pop();
                }
                Some((body, stop_end))
            }
        };

        let mut ial = Ial::default();
        parse_attribute_list(&opts, &mut ial);
        let consumed = len + body.as_ref().map_or(0, |(_, end)| *end);
        match name.as_str() {
            "comment" => {
                if let Some((body, _)) = body {
                    st.tree.push(Block::new(BlockKind::Comment(body), line));
                }
            }
            "nomarkdown" => {
                if let Some((body, _)) = body {
                    st.tree.push(Block::new(BlockKind::Raw(body), line));
                }
            }
            "options" => {
                let block = st.new_block(BlockKind::Eob(Eob::Extension), line);
                st.tree.push(block);
            }
            _ => return false,
        }
        src.pos += consumed;
        true
    }

    fn eob_marker(&mut self, src: &mut Src<'_>, st: &mut State) -> bool {
        let line = src.line_no();
        if src.scan(eob_marker).is_none() {
            return false;
        }
        let block = st.new_block(BlockKind::Eob(Eob::Marker), line);
        st.tree.push(block);
        true
    }

    fn paragraph(&mut self, src: &mut Src<'_>, st: &mut State, check_start: bool) -> bool {
        let rest = src.rest();
        if check_start && !check(rest, (opt_space, none_of([' ', '\t']))) {
            return false;
        }
        let pos = src.pos;
        let line = src.line_no();
        let mut result = String::new();
        match src.scan(line_parser) {
            Some((l, _)) => result.push_str(l),
            None => {
                result.push_str(rest);
                src.pos = src.text.len();
            }
        }
        while !paragraph_end(src.rest()) {
            match src.scan(line_parser) {
                Some((l, _)) => result.push_str(l),
                None => break,
            }
        }
        let result = rstrip(&result);

        if let Some(Block {
            kind: BlockKind::P(p),
            ..
        }) = st.tree.last_mut()
        {
            let joiner = match pos >= 3 && src.text.get(pos - 3..pos) == Some("  \n") {
                true => "  \n",
                false => "\n",
            };
            p.raw.push_str(joiner);
            p.raw.push_str(result);
        } else {
            let block = st.new_block(
                BlockKind::P(Paragraph {
                    raw: lstrip(result).to_owned(),
                    spans: Vec::new(),
                    transparent: false,
                }),
                line,
            );
            st.tree.push(block);
        }
        true
    }
}

/// What `parse_blocks` keeps per call: the tree and a pending block IAL
struct State {
    tree: Vec<Block>,
    block_ial: Option<Ial>,
}

impl State {
    /// kramdown's `new_block_el`: a new block takes the pending block IAL
    fn new_block(&mut self, kind: BlockKind, line: usize) -> Block {
        let mut block = Block::new(kind, line);
        block.ial = self.block_ial.take();
        block
    }

    /// kramdown's `after_block_boundary?`
    fn after_block_boundary(&self) -> bool {
        match self.tree.last() {
            None => true,
            Some(b) => {
                matches!(b.kind, BlockKind::Blank(_) | BlockKind::Eob(Eob::Marker))
                    || self.block_ial.is_some()
            }
        }
    }
}

/// The scanner: the text being parsed and the current position
struct Src<'t> {
    text: &'t str,
    pos: usize,
    /// The line number of the start of `text`
    line: usize,
}

impl<'t> Src<'t> {
    /// Run `parser` here; on success, move past what it matched
    fn scan<O>(
        &mut self,
        parser: impl Parser<&'t str, O, winnow::error::ContextError>,
    ) -> Option<(&'t str, O)> {
        let (matched, out) = peek_match(self.rest(), parser)?;
        self.pos += matched.len();
        Some((matched, out))
    }

    /// kramdown's `parse_raw_html`: an element's content as text, up to its end tag
    ///
    /// The content is text, comments, processing instructions and nested elements.
    fn parse_raw_html(&mut self, name: &str, known: bool, line: usize) -> Vec<Span> {
        let mut out = Vec::new();
        let add = |out: &mut Vec<Span>, text: &str, line: usize| {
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
        };
        loop {
            let rest = self.rest();
            if rest.is_empty() {
                break;
            }
            // HTML_RAW_START: `<` followed by a name, `/`, `!--` or `?`
            let next = rest.char_indices().find(|(i, c)| {
                *c == '<' && {
                    let after = &rest[i + 1..];
                    after.starts_with('/')
                        || after.starts_with("!--")
                        || after.starts_with('?')
                        || check(after, scan::html_name)
                }
            });
            let Some((i, _)) = next else {
                add(&mut out, rest, line);
                self.pos = self.text.len();
                break;
            };
            add(&mut out, &rest[..i], line);
            self.pos += i;
            let line = self.line_no();
            if let Some((comment, _)) = self.scan(scan::comment) {
                out.push(Span::new(SpanKind::XmlComment(comment.to_owned()), line));
            } else if let Some((pi, _)) = self.scan(scan::instruction) {
                out.push(Span::new(SpanKind::XmlPi(pi.to_owned()), line));
            } else if let Some((
                _,
                HtmlTag {
                    name: child,
                    attrs,
                    closed,
                },
            )) = self.scan(HtmlTag::parse)
            {
                let child_known = is_html_element(&child.to_lowercase());
                let child = if child_known {
                    child.to_lowercase()
                } else {
                    child
                };
                let closed = closed || span::HTML_ELEMENTS_WITHOUT_BODY.contains(&child.as_str());
                let children = match closed {
                    true => Vec::new(),
                    false => self.parse_raw_html(&child, child_known, line),
                };
                let mut element = Span::new(
                    SpanKind::Html {
                        name: child,
                        children,
                        raw: true,
                    },
                    line,
                );
                element.attrs = attrs
                    .into_iter()
                    .map(|(k, v)| (if child_known { k.to_lowercase() } else { k }, v))
                    .collect();
                out.push(element);
            } else if let Some((close, end)) = self.scan(scan::html_tag_close) {
                let same = match known {
                    true => end.to_lowercase() == name,
                    false => end == name,
                };
                if same {
                    break;
                }
                add(&mut out, close, line);
            } else {
                let c = self.rest().chars().next().unwrap();
                add(&mut out, &c.to_string(), line);
                self.pos += c.len_utf8();
            }
        }
        out
    }

    fn rest(&self) -> &'t str {
        &self.text[self.pos..]
    }

    fn eos(&self) -> bool {
        self.pos >= self.text.len()
    }

    /// kramdown's `current_line_number`
    fn line_no(&self) -> usize {
        self.line + self.text[..self.pos].matches('\n').count()
    }
}

/// `CODEBLOCK_MATCH`: the length of an indented code block (possibly 0)
fn codeblock_match(rest: &str) -> usize {
    let mut cur = rest;
    let mut end = 0;
    loop {
        let _ = opt(blank_lines).parse_next(&mut cur);
        let mut n = 0;
        while (indent, nonblank_line).parse_next(&mut cur).is_ok() {
            n += 1;
        }
        if n == 0 {
            break;
        }
        loop {
            if check(cur, ial_block_start)
                || check(cur, eob_marker)
                || lazy_end_html_stop(cur)
                || lazy_end_html_start(cur)
            {
                break;
            }
            if nonblank_line.parse_next(&mut cur).is_err() {
                break;
            }
        }
        end = rest.len() - cur.len();
    }
    end
}

/// `INDENT`: a tab or four spaces
fn indent<'a>(i: &mut &'a str) -> scan::Result<&'a str> {
    alt(("\t", "    ")).parse_next(i)
}

/// `gsub(/\n( {0,3}\S)/, ' \1')`
fn join_lazy_lines(data: &str) -> String {
    let mut out = String::with_capacity(data.len());
    let mut rest = data;
    while let Some(i) = rest.find('\n') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let spaces = after.chars().take(3).take_while(|&c| c == ' ').count();
        match after[spaces..].chars().next() {
            Some(c) if !is_space(c) => out.push(' '),
            _ => out.push('\n'),
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// `gsub(INDENT, '')`: one level of indentation removed from every line
fn remove_indent(data: &str) -> String {
    data.split_inclusive('\n')
        .map(|l| {
            l.strip_prefix('\t')
                .or_else(|| l.strip_prefix("    "))
                .unwrap_or(l)
        })
        .collect()
}

/// The rest of a fence's opening line: its length (with the newline) and the language
///
/// The language is the whole info string, and the part before `?` for the class.
fn fence_opening(after: &str) -> Option<(usize, Option<(&str, &str)>)> {
    let end = after.find('\n')?;
    let line = &after[..end];
    let trimmed = line.trim_start_matches(is_hspace);
    if trimmed.is_empty() {
        return Some((end + 1, None));
    }
    let token_len = trimmed.find(is_space).unwrap_or(trimmed.len());
    let token = &trimmed[..token_len];
    if !trimmed[token_len..].chars().all(is_hspace) {
        return None;
    }
    let class = match token.char_indices().skip(1).find(|(_, c)| *c == '?') {
        Some((i, _)) => &token[..i],
        None => token,
    };
    Some((end + 1, Some((token, class))))
}

fn line_parser<'a>(i: &mut &'a str) -> scan::Result<&'a str> {
    line(i)
}

/// `ATX_HEADER_START`: level and contents
fn atx_start<'a>(i: &mut &'a str) -> scan::Result<(usize, &'a str)> {
    let level = take_while(1..=6, '#').parse_next(i)?.len();
    take_while(0.., [' ', '\t']).parse_next(i)?;
    let contents = (none_of([' ', '\t']), take_till(0.., '\n'))
        .take()
        .parse_next(i)?;
    '\n'.parse_next(i)?;
    Ok((level, contents))
}

/// `parse_header_contents`: the text without `{#id}`, and the ID
fn header_contents(text: &str) -> (String, Option<String>) {
    if let Some(start) = text.rfind("{#") {
        let inner = &text[start + 2..];
        if let Some(id) = inner.strip_suffix('}') {
            let before = &text[..start];
            let mut chars = id.chars();
            let valid = chars
                .next()
                .is_some_and(|c| c.is_alphabetic() || c == '_' || c == ':')
                && chars.all(|c| is_name_char(c) || c == ':');
            if valid && before.ends_with([' ', '\t']) {
                return (
                    rstrip(&before[..before.len() - 1]).to_owned(),
                    Some(id.to_owned()),
                );
            }
        }
    }
    (text.to_owned(), None)
}

/// Ruby's `rstrip`
fn rstrip(s: &str) -> &str {
    s.trim_end_matches(|c: char| is_space(c) || c == '\0')
}

/// `text.sub!(/(?<!\\)#+\z/, '') && text.rstrip!`
fn strip_closing_hashes(text: &str) -> String {
    let run_start = text.trim_end_matches('#').len();
    if run_start == text.len() {
        return text.to_owned();
    }
    let start = match text[..run_start].ends_with('\\') {
        true => run_start + 1,
        false => run_start,
    };
    if start >= text.len() {
        return text.to_owned();
    }
    rstrip(&text[..start]).to_owned()
}

/// `parse_first_list_line`: the item's first line, and the indentation of its content
fn first_list_line(marker_len: usize, content: &str) -> (String, usize) {
    let indentation = match list_item_ial_check(content) {
        true => 4,
        false => marker_len + content.chars().take_while(|&c| c == ' ').count(),
    };
    (lstrip_newline(content).to_owned(), indentation)
}

/// `LIST_ITEM_IAL_CHECK`: nothing but whitespace and possibly an IAL
fn list_item_ial_check(content: &str) -> bool {
    let t = content.trim_start_matches(is_hspace);
    let t = match ial_end(t) {
        Some(len) => &t[len..],
        None => t,
    };
    t.trim_start_matches(is_hspace) == "\n"
}

/// The length of a `{:attrs}` IAL (not an ALD or extension) at the start of `s`
fn ial_end(s: &str) -> Option<usize> {
    let mut i = s;
    run(&mut i, "{:")?;
    // (?!(?:ALD_ID_NAME)?:|\/)
    if check(i, (opt(scan::ald_id_name), ':')) || i.starts_with('/') {
        return None;
    }
    run(&mut i, scan::ald_any)?;
    run(&mut i, '}')?;
    Some(s.len() - i.len())
}

/// `sub!(/^\s*/, '')`
fn lstrip_newline(s: &str) -> &str {
    s.trim_start_matches(is_space)
}

/// An item's first line without a leading IAL, and the IAL
fn item_ial(value: &str) -> (String, Option<Ial>) {
    match list_item_ial(value) {
        Some((len, inner)) => {
            let mut ial = Ial::default();
            parse_attribute_list(inner, &mut ial);
            (value[len..].to_owned(), Some(ial))
        }
        None => (value.to_owned(), None),
    }
}

/// `LIST_ITEM_IAL`: `^\s*{:attrs}\s*` (not an ALD or extension); its length and attributes
fn list_item_ial(s: &str) -> Option<(usize, &str)> {
    let t = s.trim_start_matches(is_space);
    let ws = s.len() - t.len();
    let len = ial_end(t)?;
    let inner = &t[2..len - 1];
    let after = t[len..].trim_start_matches(is_space);
    Some((ws + len + (t.len() - len - after.len()), inner))
}

/// `fetch_pattern`: how many spaces may come before the next item's marker
fn fetch_max_space(indentation: usize) -> usize {
    match indentation {
        1 => 0,
        2 => 1,
        3 => 2,
        _ => 3,
    }
}

struct RawItem {
    values: Vec<String>,
    line: usize,
    ial: Option<Ial>,
}

/// `content_re`: a non-blank line indented by at least `indentation`
fn content_line<'a>(
    indentation: usize,
) -> impl Parser<&'a str, &'a str, winnow::error::ContextError> {
    move |i: &mut &'a str| {
        let start = *i;
        take_while(indentation..=indentation, ' ').parse_next(i)?;
        nonblank_line.parse_next(i)?;
        Ok(&start[..start.len() - i.len()])
    }
}

/// `lazy_re`: a non-blank line that doesn't start an IAL or HTML
fn lazy_line<'a>(indentation: usize) -> impl Parser<&'a str, &'a str, winnow::error::ContextError> {
    move |i: &mut &'a str| {
        let rest = *i;
        let spaces = rest
            .chars()
            .take(indentation.min(3))
            .take_while(|&c| c == ' ')
            .count();
        for n in 0..=spaces {
            let after = &rest[n..];
            if check(after, scan::ial_block)
                || (after.starts_with("</") && lazy_end_html_stop(after))
                || (after.starts_with('<') && lazy_end_html_start(after))
            {
                return Err(winnow::error::ContextError::new());
            }
        }
        nonblank_line.parse_next(i)
    }
}

/// `SETEXT_HEADER_START`: contents and underline character
fn setext_start<'a>(i: &mut &'a str) -> scan::Result<(&'a str, char)> {
    opt_space.parse_next(i)?;
    let contents = (none_of([' ', '\t']), take_till(0.., '\n'))
        .take()
        .parse_next(i)?;
    '\n'.parse_next(i)?;
    let c = one_of(['-', '=']).parse_next(i)?;
    take_while(0.., ['-', '=']).parse_next(i)?;
    take_while(0.., is_hspace).parse_next(i)?;
    '\n'.parse_next(i)?;
    Ok((contents, c))
}

/// The start of block math: `$$...$$`
struct BlockMathStart<'a> {
    /// Whether the first `$` is escaped
    escaped: bool,
    body: &'a str,
    /// Whether a newline follows
    newline: bool,
}

impl BlockMathStart<'_> {
    /// `BLOCK_MATH_START`
    fn parse<'a>(i: &mut &'a str) -> scan::Result<BlockMathStart<'a>> {
        opt_space.parse_next(i)?;
        let escaped = opt('\\').parse_next(i)?.is_some();
        "$$".parse_next(i)?;
        let body = take_until(0.., "$$").parse_next(i)?;
        "$$".parse_next(i)?;
        let newline = opt((take_while(0.., is_hspace), '\n'))
            .parse_next(i)?
            .is_some();
        Ok(BlockMathStart {
            escaped,
            body,
            newline,
        })
    }
}

/// kramdown's `before_block_boundary?`
fn before_block_boundary(rest: &str) -> bool {
    at_end(rest)
        || check(rest, blank_lines)
        || check(rest, eob_marker)
        || check(rest, ial_block_start)
}

/// `TABLE_LINE`: a line with an unescaped pipe
fn table_line<'a>(i: &mut &'a str) -> scan::Result<&'a str> {
    line.verify(|l: &str| pipe_check(l)).parse_next(i)
}

/// `TABLE_PIPE_CHECK` at the start of a line
///
/// That is `|` first, or a `|` after something that isn't a backslash.
fn pipe_check(l: &str) -> bool {
    if l.starts_with('|') {
        return true;
    }
    let chars = l.chars().collect::<Vec<_>>();
    chars
        .windows(2)
        .take_while(|w| w[0] != '\n')
        .any(|w| w[1] == '|' && w[0] != '\\')
}

/// Ruby's `lstrip`
fn lstrip(s: &str) -> &str {
    s.trim_start_matches(|c: char| is_space(c) || c == '\0')
}

/// `TABLE_SEP_LINE`: the line without trailing whitespace
fn table_sep_line<'a>(i: &mut &'a str) -> scan::Result<&'a str> {
    sep_line(i, '-')
}

fn sep_line<'a>(i: &mut &'a str, dash: char) -> scan::Result<&'a str> {
    let l = line.parse_next(i)?;
    let content = &l[..l.len() - 1];
    let valid = content
        .chars()
        .all(|c| matches!(c, '+' | '|' | ':' | ' ' | '\t') || c == dash)
        && content.contains(dash);
    match valid {
        true => Ok(content.trim_end_matches([' ', '\t'])),
        false => Err(winnow::error::ContextError::new()),
    }
}

/// `TABLE_HSEP_ALIGN` matches in a separator line
fn alignments(sep: &str) -> Vec<Align> {
    let chars = sep.chars().collect::<Vec<_>>();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let try_at = |start: usize| -> Option<(usize, Align)> {
            let mut j = start;
            let left = chars.get(j) == Some(&':');
            if left {
                j += 1;
            }
            let dashes = chars[j..].iter().take_while(|&&c| c == '-').count();
            if dashes == 0 {
                return None;
            }
            j += dashes;
            let right = chars.get(j) == Some(&':');
            if right {
                j += 1;
            }
            if matches!(chars.get(j), Some(' ' | '\t')) {
                j += 1;
            }
            let align = match (left, right) {
                (false, false) => Align::Default,
                (true, false) => Align::Left,
                (false, true) => Align::Right,
                (true, true) => Align::Center,
            };
            Some((j, align))
        };
        let m = match chars[i] {
            ' ' | '\t' => try_at(i + 1).or_else(|| try_at(i)),
            _ => try_at(i),
        };
        match m {
            Some((end, align)) => {
                out.push(align);
                i = end;
            }
            None => i += 1,
        }
    }
    out
}

/// `TABLE_FSEP_LINE`
fn table_fsep_line<'a>(i: &mut &'a str) -> scan::Result<&'a str> {
    sep_line(i, '=')
}

/// `TABLE_ROW_LINE`: the line without trailing whitespace
fn table_row_line<'a>(i: &mut &'a str) -> scan::Result<&'a str> {
    let l = line.parse_next(i)?;
    Ok(l[..l.len() - 1].trim_end_matches([' ', '\t']))
}

/// Split a table row into cells, keeping pipes in code spans and `<code>` elements
fn split_row(ctx: &Context, row: &str, line: usize) -> Vec<String> {
    let mut cells = Vec::new();
    let append = |cells: &mut Vec<String>, s: &str| match cells.last_mut() {
        Some(last) => last.push_str(s),
        None => cells.push(s.to_owned()),
    };
    for (i, part) in split_code_elements(row).into_iter().enumerate() {
        if i % 2 == 1 {
            append(&mut cells, part);
            continue;
        }
        for span in SpanParser::parse_with(ctx, part, line, ParserSet::Codespan) {
            match span.kind {
                SpanKind::Codespan(value) => {
                    let longest = value.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                    let delim = "`".repeat(longest + 1);
                    let pad = if delim.len() > 1 { " " } else { "" };
                    append(&mut cells, &format!("{delim}{pad}{value}{pad}{delim}"));
                }
                SpanKind::Text(text) => {
                    let mut pieces = split_unescaped_pipes(&text).into_iter();
                    if let Some(first) = pieces.next() {
                        append(&mut cells, &first);
                    }
                    cells.extend(pieces);
                }
                _ => {}
            }
        }
    }
    cells
}

/// `split(/(<code.*?>.*?<\/code>)/)`, without trailing empty strings
fn split_code_elements(row: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = row;
    while let Some(start) = rest.find("<code") {
        let after = &rest[start..];
        let Some(gt) = after.find('>') else { break };
        let Some(close) = after[gt..].find("</code>") else {
            break;
        };
        let end = gt + close + "</code>".len();
        out.push(&rest[..start]);
        out.push(&after[..end]);
        rest = &after[end..];
    }
    out.push(rest);
    while out.len() > 1 && out.last().is_some_and(|s| s.is_empty()) {
        out.pop();
    }
    out
}

/// `split(/(?<!\\)\|/, -1).map {|t| t.gsub(/\\\|/, '|') }`
fn split_unescaped_pipes(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut prev = None;
    for c in text.chars() {
        if c == '|' && prev != Some('\\') {
            out.push(String::new());
        } else {
            out.last_mut().unwrap().push(c);
        }
        prev = Some(c);
    }
    out.into_iter().map(|s| s.replace("\\|", "|")).collect()
}

/// Ruby's `split("\n")`: no trailing empty strings
fn ruby_split_lines(s: &str) -> Vec<&str> {
    let mut lines = s.split('\n').collect::<Vec<_>>();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines
}

/// A link definition, `[id]: url "title"`
#[derive(Debug, PartialEq)]
struct LinkDefinition {
    /// The length of the match
    len: usize,
    id: String,
    def: LinkDef,
}

impl LinkDefinition {
    /// `LINK_DEFINITION_START`
    fn parse(rest: &str) -> Option<Self> {
        let mut i = rest;
        run(&mut i, opt_space)?;
        run(&mut i, '[')?;
        let id = run(&mut i, take_while(1.., |c: char| c != '\n' && c != ']'))?;
        run(&mut i, "]:")?;
        run(&mut i, take_while(0.., [' ', '\t']))?;
        let start = rest.len() - i.len();
        let line_end = i.find('\n')?;

        // Each URL candidate (its end, and whether it's in angle brackets) in the order the regex
        // tries them, then with and without a title
        let mut candidates = Vec::new();
        if i.starts_with('<') {
            for (k, _) in i[1..line_end].match_indices('>') {
                candidates.push((1 + k + 1, true));
            }
        }
        for end in 1..=line_end {
            if i.is_char_boundary(end) && i[..end].chars().any(|c| !is_space(c)) {
                candidates.push((end, false));
            }
        }

        for (end, angle) in candidates {
            let url = match angle {
                true => &i[1..end - 1],
                false => &i[..end],
            };
            let after = &i[end..];
            let found = link_title(after)
                .map(|(len, title)| (len, Some(title)))
                .or_else(|| {
                    let ws = after.chars().take_while(|&c| c == ' ' || c == '\t').count();
                    after[ws..].starts_with('\n').then_some((ws + 1, None))
                });
            if let Some((len, title)) = found {
                if !angle {
                    let mut prev_space = false;
                    for c in url.chars() {
                        if (c == '"' || c == '\'') && prev_space {
                            return None;
                        }
                        prev_space = c == ' ' || c == '\t';
                    }
                }
                return Some(Self {
                    len: start + end + len,
                    id: id.to_owned(),
                    def: LinkDef {
                        url: url.to_owned(),
                        title,
                    },
                });
            }
        }
        None
    }
}

/// The optional title of a link definition, and the rest of its line
fn link_title(after: &str) -> Option<(usize, String)> {
    let mut i = after;
    let ws = run(&mut i, take_while(0.., [' ', '\t']))?;
    if run(&mut i, opt('\n'))?.is_none() && ws.is_empty() {
        return None;
    }
    run(&mut i, take_while(0.., [' ', '\t']))?;
    let quote = run(&mut i, one_of(['"', '\'']))?;
    let body_start = after.len() - i.len();
    let line_end = i.find('\n')?;
    for (k, _) in i[..line_end].match_indices(quote).filter(|(k, _)| *k > 0) {
        let rest = &i[k + 1..];
        let ws = rest.chars().take_while(|&c| c == ' ' || c == '\t').count();
        if rest[ws..].starts_with('\n') {
            return Some((body_start + k + 1 + ws + 1, i[..k].to_owned()));
        }
    }
    None
}

/// `ALD_START`: name and attributes
fn ald_start<'a>(i: &mut &'a str) -> scan::Result<(&'a str, &'a str)> {
    (
        opt_space,
        "{:",
        scan::ald_id_name,
        ':',
        scan::ald_any,
        '}',
        take_while(0.., is_hspace),
        '\n',
    )
        .map(|(_, _, name, _, inner, ..)| (name, inner))
        .parse_next(i)
}

pub(crate) enum ExtTag {
    Start {
        name: String,
        opts: String,
        closed: bool,
    },
    Stop,
}

impl ExtTag {
    /// `EXT_BLOCK_START`: `{::name opts}`, `{::name opts/}` or a stop tag, on its own line
    fn block_start(i: &mut &str) -> scan::Result<Self> {
        opt_space.parse_next(i)?;
        let tag = Self::parse.parse_next(i)?;
        take_while(0.., is_hspace).parse_next(i)?;
        '\n'.parse_next(i)?;
        Ok(tag)
    }

    /// `EXT_START_STR` or `EXT_STOP_STR`
    pub(crate) fn parse(i: &mut &str) -> scan::Result<Self> {
        if let Ok(()) = ("{:/", opt(scan::ald_id_name), '}').void().parse_next(i) {
            return Ok(Self::Stop);
        }
        "{::".parse_next(i)?;
        let name = take_while(1.., scan::is_word).parse_next(i)?.to_owned();
        let mut opts = String::new();
        if let Some(c) = i.chars().next().filter(|c| is_space(*c)) {
            *i = &i[c.len_utf8()..];
            // ALD_ANY_CHARS*? up to an optional `/` and the `}`
            let mut j = 0;
            let s = *i;
            loop {
                let rest = &s[j..];
                if rest.starts_with('}') || rest.starts_with("/}") {
                    break;
                }
                if rest.starts_with("\\}") {
                    j += 2;
                    continue;
                }
                match rest.chars().next() {
                    Some(c) => j += c.len_utf8(),
                    None => return Err(winnow::error::ContextError::new()),
                }
            }
            opts = s[..j].to_owned();
            *i = &s[j..];
        }
        let closed = opt('/').parse_next(i)?.is_some();
        '}'.parse_next(i)?;
        Ok(Self::Start { name, opts, closed })
    }
}

/// `PARAGRAPH_END`
fn paragraph_end(rest: &str) -> bool {
    lazy_end(rest) || check(rest, (MarkerKind::Definition).marker(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<Block> {
        let mut ctx = Context::new(Vec::new());
        let mut blocks = ctx.parse_blocks(text, 1);
        ctx.update_tree(&mut blocks);
        blocks
    }

    fn kinds(blocks: &[Block]) -> Vec<&'static str> {
        blocks
            .iter()
            .map(|b| match &b.kind {
                BlockKind::Blank(_) => "blank",
                BlockKind::P(_) => "p",
                BlockKind::Header(_) => "header",
                BlockKind::CodeBlock(_) => "codeblock",
                BlockKind::Blockquote(_) => "blockquote",
                BlockKind::Hr => "hr",
                BlockKind::List(_) => "list",
                BlockKind::Dl(_) => "dl",
                BlockKind::Table(_) => "table",
                BlockKind::Math(_) => "math",
                BlockKind::Eob(_) => "eob",
                BlockKind::Comment(_) => "comment",
                BlockKind::Raw(_) => "raw",
                BlockKind::XmlComment(_) => "xml_comment",
                BlockKind::XmlPi(_) => "xml_pi",
                BlockKind::Html(_) => "html",
            })
            .collect()
    }

    #[test]
    fn paragraphs_are_not_interrupted() {
        let blocks = parse("para\n* item\n> quote\n# H\n\n# Header\n");
        assert_eq!(kinds(&blocks), ["p", "blank", "header"]);
        let BlockKind::P(p) = &blocks[0].kind else {
            panic!()
        };
        assert_eq!(p.raw, "para\n* item\n> quote\n# H");
    }

    #[test]
    fn headers_need_a_boundary() {
        let blocks = parse("## A {#direct}\n## B\n");
        assert_eq!(kinds(&blocks), ["header", "p"]);
        assert_eq!(blocks[0].attrs, [("id".to_owned(), "direct".to_owned())]);
    }

    #[test]
    fn lists() {
        let blocks = parse("* a\n* b\n  continued\n\n  second para\n\n1. x\n");
        assert_eq!(kinds(&blocks), ["list", "blank", "list"]);
        let BlockKind::List(list) = &blocks[0].kind else {
            panic!()
        };
        assert_eq!(list.items.len(), 2);
        assert_eq!(kinds(&list.items[1].children), ["p", "blank", "p"]);
    }

    #[test]
    fn definition_lists() {
        let blocks = parse("Term\n: def one\n: def two\n");
        let BlockKind::Dl(items) = &blocks[0].kind else {
            panic!()
        };
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn tables() {
        let blocks = parse("| a | b |\n|:--|--:|\n| `x|y` | d |\n");
        let BlockKind::Table(table) = &blocks[0].kind else {
            panic!()
        };
        assert_eq!(table.alignment, [Align::Left, Align::Right]);
        assert_eq!(table.sections.len(), 2);
        assert_eq!(table.sections[1].rows[0][0].raw, "`x|y`");
    }

    #[test]
    fn fenced_code() {
        let blocks = parse("~~~ ascii-art?x\nbody\n~~~\n");
        let BlockKind::CodeBlock(code) = &blocks[0].kind else {
            panic!()
        };
        assert_eq!(code.text, "body\n");
        assert_eq!(code.lang.as_deref(), Some("ascii-art?x"));
        assert_eq!(
            blocks[0].attrs,
            [("class".to_owned(), "language-ascii-art".to_owned())]
        );
        assert_eq!(kinds(&parse("```\nx\n```\n")), ["p"]);
    }

    #[test]
    fn ials() {
        let blocks = parse("para\n{: #p .c}\n\n{: #next}\nnext\n");
        assert_eq!(
            blocks[0].attrs,
            [
                ("id".to_owned(), "p".to_owned()),
                ("class".to_owned(), "c".to_owned())
            ]
        );
        let p = blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::P(_)))
            .nth(1)
            .unwrap();
        assert_eq!(p.attrs, [("id".to_owned(), "next".to_owned())]);
    }

    #[test]
    fn code_blocks() {
        let blocks = parse("    code\n    more\n\npara\n");
        let BlockKind::CodeBlock(code) = &blocks[0].kind else {
            panic!()
        };
        assert_eq!(code.text, "code\nmore\n");
    }

    #[test]
    fn link_defs() {
        let def = |len, url: &str, title: Option<&str>| LinkDefinition {
            len,
            id: "a".to_owned(),
            def: LinkDef {
                url: url.to_owned(),
                title: title.map(str::to_owned),
            },
        };
        assert_eq!(
            LinkDefinition::parse("[a]: http://x \"T\"\n"),
            Some(def(18, "http://x", Some("T")))
        );
        assert_eq!(LinkDefinition::parse("[a]: <u>\n"), Some(def(9, "u", None)));
    }
}
