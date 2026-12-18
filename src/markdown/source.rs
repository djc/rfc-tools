use std::{fmt::Write, iter::repeat_n};

pub(crate) const BCP14_KEYWORDS: [&str; 11] = [
    "MUST",
    "MUST NOT",
    "REQUIRED",
    "SHALL",
    "SHALL NOT",
    "SHOULD",
    "SHOULD NOT",
    "RECOMMENDED",
    "NOT RECOMMENDED",
    "MAY",
    "OPTIONAL",
];

/// The source after the textual preprocessing kramdown-rfc does before parsing anything
///
/// kramdown-rfc expands `{::boilerplate ...}` by substituting Markdown text at the start of any
/// line, and expands tabs to 8-column tab stops. Both change the text that the parser sees, so
/// this does the same, and keeps a map from lines of the result back to lines of the input for
/// error messages.
pub(crate) struct Source {
    pub(crate) text: String,
    lines: Vec<usize>,
}

impl Source {
    pub(crate) fn new(input: &str) -> Self {
        let input = input.strip_prefix('\u{feff}').unwrap_or(input);
        let mut text = String::with_capacity(input.len());
        let mut lines = Vec::new();
        for (i, line) in input.split_inclusive('\n').enumerate() {
            let line = expand_tabs(line);
            let (expansion, rest) = match line.strip_prefix("{::boilerplate") {
                Some(after) if after.starts_with(char::is_whitespace) => {
                    match after.split_once('}') {
                        // An unknown key stays as it was
                        Some((key, rest)) => match boilerplate(key.trim_start()) {
                            Some(expansion) => (expansion, rest.to_owned()),
                            None => (
                                format!("{{::boilerplate {}}}", key.trim_start()),
                                rest.to_owned(),
                            ),
                        },
                        None => (String::new(), line.clone()),
                    }
                }
                _ => (String::new(), line.clone()),
            };

            // kramdown-rfc follows the boilerplate with a <?line?> processing instruction
            let expansion = match expansion.is_empty() {
                true => expansion,
                false => {
                    // Ruby's `lines.count`
                    let delta =
                        expansion.matches('\n').count() + usize::from(!expansion.ends_with('\n'));
                    format!("{expansion}<?line -{}?>\n", delta + 1)
                }
            };
            for _ in 0..expansion.matches('\n').count() {
                lines.push(i + 1);
            }
            text.push_str(&expansion);
            text.push_str(&rest);
            lines.push(i + 1);
        }

        if !text.ends_with('\n') {
            text.push('\n');
        }

        Self { text, lines }
    }

    /// The input line for a (1-based) line of the preprocessed text
    pub(crate) fn input_line(&self, line: usize) -> usize {
        match line {
            0 => 0,
            _ => self
                .lines
                .get(line - 1)
                .or_else(|| self.lines.last())
                .copied()
                .unwrap_or(line),
        }
    }
}

/// Expand tabs to 8-column tab stops, like kramdown-rfc's `expand_tabs`
fn expand_tabs(line: &str) -> String {
    if !line.contains('\t') {
        return line.to_owned();
    }

    let mut out = String::with_capacity(line.len() + 8);
    let mut column = 0;
    for c in line.chars() {
        match c {
            '\t' => {
                let n = 8 - column % 8;
                out.extend(repeat_n(' ', n));
                column += n;
            }
            '\n' => {
                out.push(c);
                column = 0;
            }
            c => {
                out.push(c);
                column += 1;
            }
        }
    }
    out
}

/// The Markdown for `{::boilerplate key}`, from kramdown-rfc's `boilerplate()`
fn boilerplate(key: &str) -> Option<String> {
    let lower = key.to_ascii_lowercase();
    if let Some(flags) = lower.strip_prefix("bcp14") {
        return bcp14(flags);
    }

    let info = match lower
        .strip_prefix("rfc")
        .map(|rest| rest.trim_start_matches(char::is_whitespace))
    {
        Some("7942") => false,
        Some("7942info") => true,
        _ => return None,
    };

    let mut out = String::new();
    if info {
        out.push_str("(Boilerplate as per {{Section 2.1 of RFC7942}}:)\n\n");
    }
    out.push_str(RFC7942);
    Some(out)
}

/// `bcp14(info)?(\+)?(-tagged)?(-bcp(14)?)?`, given what follows `bcp14`
fn bcp14(mut flags: &str) -> Option<String> {
    let mut take = |prefix: &str| match flags.strip_prefix(prefix) {
        Some(rest) => {
            flags = rest;
            true
        }
        None => false,
    };

    let info = take("info");
    let plus = take("+");
    let tagged = take("-tagged");
    let bcp = take("-bcp");
    let bcp14 = bcp && take("14");
    if !flags.is_empty() {
        return None;
    }

    let mut out = String::new();
    if info {
        out.push_str(
            "Although this document is not an IETF Standards Track publication, it\n\
             adopts the conventions for normative language to provide clarity of\n\
             instructions to the implementer.\n",
        );
    }

    let mut text = RFC8174.to_owned();
    if bcp14 {
        text = text.replace(
            "BCP\u{a0}14 {{!RFC2119}} {{!RFC8174}}",
            "{{!BCP14}} ({{RFC2119}}) ({{RFC8174}})",
        );
    } else if bcp {
        text = text.replace("{{!RFC2119}} {{!RFC8174}}", "{{!BCP14}}");
    }
    out.push_str(&text);

    if plus {
        out.push_str(
            "These words may also appear in this document in\n\
             lower case as plain English words, absent their normative meanings.\n",
        );
    }

    if tagged {
        out.push('\n');
        for keyword in BCP14_KEYWORDS {
            writeln!(out, "*[{keyword}]: <bcp14>").unwrap();
        }
    }

    Some(out)
}

const RFC8174: &str = "\
The key words \"MUST\", \"MUST NOT\", \"REQUIRED\", \"SHALL\", \"SHALL
NOT\", \"SHOULD\", \"SHOULD NOT\", \"RECOMMENDED\", \"NOT RECOMMENDED\",
\"MAY\", and \"OPTIONAL\" in this document are to be interpreted as
described in BCP\u{a0}14 {{!RFC2119}} {{!RFC8174}} when, and only when, they
appear in all capitals, as shown here.
";

const RFC7942: &str = "\
This section records the status of known implementations of the
protocol defined by this specification at the time of posting of
this Internet-Draft, and is based on a proposal described in
{{?RFC7942}}.  The description of implementations in this section is
intended to assist the IETF in its decision processes in
progressing drafts to RFCs.  Please note that the listing of any
individual implementation here does not imply endorsement by the
IETF.  Furthermore, no effort has been spent to verify the
information presented here that was supplied by IETF contributors.
This is not intended as, and must not be construed to be, a
catalog of available implementations or their features.  Readers
are advised to note that other implementations may exist.

According to {{?RFC7942}}, \"this will allow reviewers and working
groups to assign due consideration to documents that have the
benefit of running code, which may serve as evidence of valuable
experimentation and feedback that have made the implemented
protocols more mature.  It is up to the individual working groups
to use this information as they see fit\".
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitution() {
        let src = Source::new("a\n{::boilerplate bcp14-tagged}\n\tb\n");
        assert!(src.text.starts_with("a\nThe key words \"MUST\""));
        assert!(src.text.contains("*[SHALL NOT]: <bcp14>\n"));
        assert!(src.text.ends_with("\n        b\n"));
        let last = src.text.lines().count();
        assert_eq!(src.input_line(1), 1);
        assert_eq!(src.input_line(2), 2);
        assert_eq!(src.input_line(last - 1), 2);
        assert_eq!(src.input_line(last), 3);
    }

    #[test]
    fn unknown_boilerplate_stays() {
        let src = Source::new("{::boilerplate nope}=\n");
        assert_eq!(src.text, "{::boilerplate nope}<?line -2?>\n=\n");
        assert!(boilerplate("BCP14info+").is_some());
        assert!(boilerplate("bcp14-bcp14").is_some());
        assert!(boilerplate("bcp14x").is_none());
    }
}
