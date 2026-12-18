use super::{
    preptool::{Anc, Prep},
    util::{is_digits, ol_style, py_space},
};
use crate::xml::Node;

/// Count at `level`, returning the current numbers
///
/// This is the shared logic of `middle_section_add_number()` and friends.
pub(super) fn bump(numbers: &mut Vec<u32>, level: usize, prev_level: usize) -> &[u32] {
    if level > prev_level {
        numbers.push(0);
    }
    if numbers.len() <= level {
        numbers.resize(level + 1, 0);
    }
    numbers[level] += 1;
    if level < prev_level {
        numbers.truncate(level + 1);
    }
    numbers
}

/// `re.sub(r'\s+', ' ', s)`
pub(super) fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        match py_space(c) {
            true if space => {}
            true => {
                out.push(' ');
                space = true;
            }
            false => {
                out.push(c);
                space = false;
            }
        }
    }
    out
}

/// `paragraph_add_numbers()`
pub(super) fn paragraph_add_numbers(node: &mut dyn Node) {
    child(node, None, Vec::new());
}

fn child(s: &mut dyn Node, mut prefix: Option<String>, mut num: Vec<u32>) -> Vec<u32> {
    if SECT_TAGS.contains(&s.tag()) {
        prefix = Some(format!("{}-", s.attr("pn").unwrap_or("unknown-unknown")));
        num = vec![0];
    }
    for c in s.child_nodes_mut() {
        let tag = c.tag();
        if PARA_TAGS.contains(&tag) {
            if let Some(last) = num.last_mut() {
                *last += 1;
            }
            if !matches!(tag, "figure" | "table")
                && let Some(prefix) = &prefix
            {
                Prep::set_pn(c, format!("{prefix}{}", join(&num)));
            }
        } else if BLOC_TAGS.contains(&tag)
            && let Some(last) = num.last_mut()
        {
            *last += 1;
        }

        if SECT_TAGS.contains(&c.tag()) {
            child(c, None, Vec::new());
        } else if c.tag() == "reference" {
        } else {
            num.push(0);
            num = child(c, prefix.clone(), num);
            num.pop();
        }
    }
    num
}

const SECT_TAGS: &[&str] = &["abstract", "note", "section", "references"];

const PARA_TAGS: &[&str] = &[
    "artset",
    "artwork",
    "aside",
    "blockquote",
    "list",
    "dl",
    "dd",
    "ol",
    "ul",
    "dt",
    "li",
    "sourcecode",
    "t",
    "figure",
    "table",
];

pub(super) fn join(numbers: &[u32]) -> String {
    numbers
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

const BLOC_TAGS: &[&str] = &["thead", "tbody", "tfoot", "tr", "td"];

/// `ol_add_counter()`
pub(super) fn ol_add_counter(node: &mut dyn Node, anc: &[Anc]) {
    let start = node.attr("start").unwrap_or_default();
    let mut counter = match is_digits(start) {
        true => start.parse::<i64>().unwrap_or(1),
        false => 1,
    };
    let mut ty = node
        .attr("type")
        .filter(|t| !t.is_empty())
        .unwrap_or("1")
        .to_owned();
    let (fchar, format) = if ty.chars().count() > 1 {
        if ty.contains("%p") {
            let parent = anc
                .iter()
                .rev()
                .filter(|a| a.tag == "li")
                .find_map(|a| a.derived_counter.as_deref().filter(|c| !c.is_empty()));
            if let Some(parent) = parent {
                ty = ty.replace("%p", parent);
            }
        }
        let spec = ty.char_indices().find_map(|(i, c)| {
            let next = ty[i + c.len_utf8()..].chars().next()?;
            (c == '%' && "cCdiIoOxX".contains(next)).then_some(next)
        });
        match spec {
            Some(f) => (f, ty.replace(&format!("%{f}"), "%s")),
            None => ('d', "%s".to_owned()),
        }
    } else {
        (ty.chars().next().unwrap_or('1'), "%s.".to_owned())
    };

    for c in node.child_nodes_mut() {
        if c.tag() == "li" {
            let label = format.replacen("%s", &ol_style(fchar, counter), 1);
            counter += 1;
            c.set_attr("derivedCounter", label);
        }
    }
}
