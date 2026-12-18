use super::tags::{ALL_INLINE_TAGS, MIXED_TAGS, TEXT_TAGS, is};
use crate::xml::{
    Node,
    tree::{Child, Lx, blank},
};

/// Re-indent the tree in place, like xml2rfc's `pretty_print_prep()` (`writers/base.py`)
///
/// This changes text and tails throughout the document, and the HTML writer copies some of that
/// whitespace into its output, so it has to match exactly.
pub(super) fn pretty_print(root: &mut dyn Node) {
    let mut lx = Lx::take(root);
    indent_content(root.tag(), &mut lx, 0);
    lx.put(root).unwrap();
}

/// The part of `indent()` that deals with an element's own text and children
fn indent_content(tag: &str, lx: &mut Lx, i: usize) {
    let i = i as isize;
    let ind = IND as isize;
    if !is(TEXT_TAGS, tag) {
        if !lx.children.is_empty() && blank(&lx.text) {
            lx.text = Some(spaces(i + ind));
        }
    } else if is(MIXED_TAGS, tag) {
        // xml2rfc also checks `e[0] not in inline_tags`, which compares an element with tag
        // names and so is always true
        if !lx.children.is_empty() && blank(&lx.text) {
            lx.text = Some(spaces(i + ind));
        }
    } else if tag == "artwork" || tag == "sourcecode" {
    } else if let Some(z) = lx.children.last_mut() {
        if let Some(tail) = &mut z.tail {
            replace_trailing_indent(tail, i);
        }
    } else if let Some(text) = &mut lx.text {
        replace_trailing_indent(text, i);
    }

    let n = lx.children.len();
    for (k, child) in lx.children.iter_mut().enumerate() {
        indent(child, i as usize + IND, k + 1 < n);
    }
}

const IND: usize = 2;

fn spaces(n: isize) -> String {
    format!("\n{}", " ".repeat(n.max(0) as usize))
}

/// `re.sub(r'\n[ \t]+$', '\n' + ' ' * i, s)`
fn replace_trailing_indent(s: &mut String, i: isize) {
    let trimmed = s.trim_end_matches([' ', '\t']);
    if trimmed.len() < s.len() && trimmed.ends_with('\n') {
        s.truncate(trimmed.len() - 1);
        s.push_str(&spaces(i));
    }
}

fn indent(child: &mut Child, i: usize, has_next: bool) {
    let ii = i as isize;
    let after = if has_next {
        spaces(ii)
    } else {
        spaces(ii - IND as isize)
    };
    let tag = child.tag().to_owned();
    if !child.node().is_element() {
        if child.tail.as_deref().is_none_or(str::is_empty) {
            child.tail = Some(after);
        }
        return;
    }

    let is_text_tag = is(TEXT_TAGS, &tag);
    if is_text_tag
        && !is(MIXED_TAGS, &tag)
        && tag != "artwork"
        && tag != "sourcecode"
        && child.tail.as_deref() == Some("")
    {
        child.tail = None;
    }

    let mut lx = Lx::take(child.node_mut());
    indent_content(&tag, &mut lx, i);
    lx.put(child.node_mut()).unwrap();

    if !is(ALL_INLINE_TAGS, &tag) {
        if blank(&child.tail) {
            child.tail = Some(after);
        }
    } else if let Some(tail) = &child.tail
        && tail.trim().is_empty()
        && tail.contains('\n')
    {
        child.tail = Some(after);
    }
}
