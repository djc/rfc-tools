use std::{cmp::Ordering, collections::HashSet, iter::repeat_n, sync::OnceLock};

use unicode_normalization::UnicodeNormalization;

/// Python's `str.capitalize()`
pub(crate) fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect(),
        None => String::new(),
    }
}

/// `utils.clean_text()`
pub(crate) fn clean_text(s: &str) -> String {
    let s = s.replace(['\u{a0}', '\u{2028}'], " ");
    // xml2rfc uses a raw string here, so this replaces the six characters `‑`
    let s = s.replace("\\u2011", "-");
    let s = s.replace(['\u{200b}', '\u{2060}', '\u{e060}'], "");
    py_strip(&s).to_owned()
}

/// Python's `str.strip()`
pub(crate) fn py_strip(s: &str) -> &str {
    s.trim_matches(py_space)
}

/// Python's `str.isspace()` for a single character
pub(crate) fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)
}

/// `is_script(s, 'Latin')`: every character is Latin, or Common, Inherited or Unknown
pub(crate) fn is_latin(s: &str) -> bool {
    s.chars().all(|c| {
        matches!(
            ScriptRange::script(c),
            None | Some("Latin" | "Common" | "Inherited")
        )
    })
}

/// A range of code points in one Unicode script (from xml2rfc's copy of Scripts.txt)
struct ScriptRange {
    start: u32,
    end: u32,
    script: &'static str,
}

impl ScriptRange {
    /// The script of a character, if Scripts.txt has it
    fn script(c: char) -> Option<&'static str> {
        let table = Self::table();
        let c = u32::from(c);
        let range = table.get(table.partition_point(|r| r.end < c))?;
        (range.start <= c).then_some(range.script)
    }

    fn table() -> &'static [Self] {
        static TABLE: OnceLock<Vec<ScriptRange>> = OnceLock::new();
        TABLE.get_or_init(|| {
            let mut table = Vec::new();
            for line in include_str!("../../data/Scripts.txt").lines() {
                if line.starts_with('#') || line.is_empty() {
                    continue;
                }
                let Some((data, _)) = line.split_once('#') else {
                    continue;
                };
                let Some((points, script)) = data.split_once(';') else {
                    continue;
                };
                let parse = |s: &str| u32::from_str_radix(s.trim(), 16).unwrap();
                let (start, end) = match points.split_once("..") {
                    Some((a, b)) => (parse(a), parse(b)),
                    None => (parse(points), parse(points)),
                };
                table.push(Self {
                    start,
                    end,
                    script: script.trim(),
                });
            }
            table.sort_unstable_by_key(|r| r.start);
            table
        })
    }
}

/// The preptool's `slugify_name()`: an ASCII slug, unique among those handed out so far
pub(crate) fn slugify_name(name: &str, seen: &mut HashSet<String>) -> String {
    let ascii = name.nfkd().filter(char::is_ascii).collect::<String>();
    // re.sub(r'[^\w\s/-]', '', name).strip().lower()
    let kept = ascii
        .chars()
        .filter(|c| {
            c.is_ascii_alphanumeric() || *c == '_' || py_space(*c) || matches!(c, '/' | '-')
        })
        .collect::<String>();
    let kept = py_strip(&kept).to_lowercase();

    // re.sub(r'[-\s/]+', '-', slug)
    let mut slug = String::with_capacity(kept.len());
    let mut in_run = false;
    for c in kept.chars() {
        if c == '-' || c == '/' || py_space(c) {
            if !in_run {
                slug.push('-');
            }
            in_run = true;
        } else {
            slug.push(c);
            in_run = false;
        }
    }

    let prefix = |n: usize| &slug[..n.min(slug.len())];
    let mut n = 32;
    let mut m = 2;
    while seen.contains(prefix(n)) && n < slug.len() && n < 40 {
        n += 1;
    }
    while seen.contains(&format!("{}-{m}", prefix(n))) && m < 99 {
        m += 1;
    }
    let slug = match seen.contains(prefix(n)) {
        true => format!("{}-{m}", prefix(n)),
        false => prefix(n).to_owned(),
    };
    seen.insert(slug.clone());
    slug
}

/// Python's `str.isdigit()`, for the ASCII digits that matter here
pub(crate) fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

/// Python's `str.title()`
pub(crate) fn title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_cased = false;
    for c in s.chars() {
        match prev_cased {
            true => out.extend(c.to_lowercase()),
            false => out.extend(c.to_uppercase()),
        }
        prev_cased = c.is_alphabetic();
    }
    out
}

/// `str.expandtabs()` with the default tab size of 8
pub(crate) fn expand_tabs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut col = 0;
    for c in s.chars() {
        match c {
            '\t' => {
                let n = 8 - col % 8;
                out.extend(repeat_n(' ', n));
                col += n;
            }
            '\n' | '\r' => {
                out.push(c);
                col = 0;
            }
            _ => {
                out.push(c);
                col += 1;
            }
        }
    }
    out
}

/// Compare like `natsort.natsorted()` with its default settings
///
/// Runs of digits compare as numbers, everything else as strings.
pub(crate) fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (a, b) = (Chunk::split(a), Chunk::split(b));
    for (x, y) in a.iter().zip(&b) {
        let ord = match (x, y) {
            (Chunk::Num(x), Chunk::Num(y)) => {
                let (x, y) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                x.len().cmp(&y.len()).then_with(|| x.cmp(y))
            }
            (Chunk::Str(x), Chunk::Str(y)) => x.cmp(y),
            // Can't happen: natsort keys alternate strings and numbers from a fixed start
            (Chunk::Str(_), Chunk::Num(_)) => Ordering::Greater,
            (Chunk::Num(_), Chunk::Str(_)) => Ordering::Less,
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

enum Chunk<'a> {
    Str(&'a str),
    Num(&'a str),
}

impl Chunk<'_> {
    fn new(s: &str, digits: bool) -> Chunk<'_> {
        match digits {
            true => Chunk::Num(s),
            false => Chunk::Str(s),
        }
    }

    fn split(s: &str) -> Vec<Chunk<'_>> {
        let mut out = Vec::new();
        let mut start = 0;
        let mut digits = None;
        for (i, c) in s.char_indices() {
            let d = c.is_ascii_digit();
            match digits {
                Some(prev) if prev != d => {
                    out.push(Self::new(&s[start..i], prev));
                    start = i;
                }
                None if d => out.push(Chunk::Str("")),
                _ => {}
            }
            digits = Some(d);
        }
        if let Some(d) = digits {
            out.push(Self::new(&s[start..], d));
        }
        out
    }
}

/// `util.num.ol_style_formatter[fchar](n)`, as the single value of the tuple
pub(crate) fn ol_style(fchar: char, n: i64) -> String {
    match fchar {
        'a' | 'c' => int2letter(n),
        'A' | 'C' => int2letter(n).to_uppercase(),
        'i' => int2roman(n),
        'I' => int2roman(n).to_uppercase(),
        'o' => format!("{n:o}"),
        'O' => format!("{n:o}").to_uppercase(),
        'x' => format!("{n:x}"),
        'X' => format!("{n:X}"),
        _ => n.to_string(),
    }
}

/// `int2letter()`: not bijective base 26, so 27 is "ba"
fn int2letter(n: i64) -> String {
    let digits = b"abcdefghijklmnopqrstuvwxyz";
    let mut num = n - 1;
    if num < 0 {
        return format!("-{}", int2letter(-num + 1));
    }
    if num == 0 {
        return "a".to_owned();
    }
    let mut out = Vec::new();
    while num > 0 {
        out.push(digits[(num % 26) as usize]);
        num /= 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

pub(crate) fn int2roman(mut n: i64) -> String {
    const NUMERALS: &[(i64, &str)] = &[
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut out = String::new();
    for (value, numeral) in NUMERALS {
        while n >= *value {
            out.push_str(numeral);
            n -= value;
        }
    }
    out
}

/// The Unicode scripts used in `text`, as for the `scripts` attribute
///
/// They come from xml2rfc's copy of Scripts.txt, and are sorted and joined with commas.
pub(crate) fn scripts(text: &str) -> String {
    let mut found = Vec::new();
    for (i, c) in text.chars().enumerate() {
        if i >= 100 && c.is_ascii() {
            continue;
        }
        if let Some(script) = ScriptRange::script(c)
            && !found.contains(&script)
        {
            found.push(script);
        }
    }
    found.sort_unstable();
    found.join(",")
}

/// A calendar date
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Date {
    pub fn new(year: i32, month: u32, day: u32) -> Self {
        Self { year, month, day }
    }

    /// The current date (UTC)
    pub fn today() -> Self {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self::from_days((secs / 86_400) as i64)
    }

    /// The date `z` days after 1970-01-01 (Howard Hinnant's `civil_from_days`)
    fn from_days(z: i64) -> Self {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;
        Self { year, month, day }
    }

    /// Parse `YYYY-MM-DD`
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.split('-');
        let year = parts.next()?.parse().ok()?;
        let month = parts.next()?.parse().ok()?;
        let day = parts.next()?.parse().ok()?;
        let date = Self::new(year, month, day);
        (parts.next().is_none() && date.valid()).then_some(date)
    }

    pub(crate) fn valid(self) -> bool {
        (1..=12).contains(&self.month)
            && self.day >= 1
            && self.day <= days_in_month(self.year, self.month)
    }

    /// The date `days` days later (or earlier, if negative)
    pub fn add_days(self, days: i64) -> Self {
        Self::from_days(self.days() + days)
    }

    /// Monday is 0, like Python's `weekday()`
    pub(crate) fn weekday(self) -> u32 {
        (self.days() + 3).rem_euclid(7) as u32
    }

    /// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`)
    fn days(self) -> i64 {
        let y = self.year as i64 - i64::from(self.month <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = self.month as i64;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + self.day as i64 - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }
}

pub(crate) fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub(crate) const MONTHS: [&str; 12] = [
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

/// `util.date.normalize_month()`: a month name (or prefix of one) to a two-digit number
pub(crate) fn normalize_month(month: &str) -> String {
    let lower = month.to_lowercase();
    for (i, name) in MONTHS.iter().enumerate() {
        if name.to_lowercase().starts_with(&lower) {
            return format!("{:02}", i + 1);
        }
    }
    month.to_owned()
}

/// A date that may be missing parts, as xml2rfc's `util.date` functions handle them
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct PartialDate {
    pub(crate) year: Option<i32>,
    pub(crate) month: Option<u32>,
    pub(crate) day: Option<u32>,
}

impl PartialDate {
    /// `util.date.extract_date()` and `augment_date()`
    pub(crate) fn extract(
        year: Option<&str>,
        month: Option<&str>,
        day: Option<&str>,
        today: Date,
    ) -> Self {
        Self::extract_only(year, month, day, today).augment(today)
    }

    /// `util.date.extract_date()`
    pub(crate) fn extract_only(
        year: Option<&str>,
        month: Option<&str>,
        day: Option<&str>,
        today: Date,
    ) -> Self {
        let year = year.filter(|y| !y.is_empty()).map(|y| match is_digits(y) {
            true => y.parse().unwrap_or(today.year),
            false => today.year,
        });
        let month = month
            .filter(|m| !m.is_empty())
            .and_then(|m| match is_digits(m) {
                true => m.parse().ok(),
                false => normalize_month(m).parse().ok(),
            });
        let day = day.filter(|d| !d.is_empty()).map(|d| match is_digits(d) {
            true => d.parse().unwrap_or(today.day),
            false => today.day,
        });
        Self { year, month, day }
    }

    /// `util.date.get_expiry_date()`, for an extracted date
    pub(crate) fn expiry(self, today: Date) -> Option<Date> {
        let (year, month) = (self.year?, self.month?);
        let day = match self.day {
            Some(day) => day,
            None if (year, month) < (today.year, today.month) => days_in_month(year, month),
            None if (year, month) == (today.year, today.month) => today.day,
            // Like xml2rfc's `calendar.monthrange()[0]`: the weekday of the first of the month
            None => Date::new(year, month, 1).weekday(),
        };
        let date = Date::new(year, month, day);
        date.valid().then(|| date.add_days(185))
    }

    /// `util.date.augment_date()`
    pub(crate) fn augment(self, today: Date) -> Self {
        let year = Some(self.year.unwrap_or(today.year));
        let month = match self.month {
            None if year == Some(today.year) => Some(today.month),
            month => month,
        };
        Self {
            year,
            month,
            ..self
        }
    }

    /// `util.date.format_date()`
    pub(crate) fn format(self, legacy: bool) -> String {
        let year = || {
            self.year
                .map(|y| y.to_string())
                .unwrap_or_else(|| "None".to_owned())
        };
        match (self.year, self.month, self.day) {
            (_, Some(month), Some(day)) => {
                let month = MONTHS[month as usize - 1];
                match legacy {
                    true => format!("{month} {day}, {}", year()),
                    false => format!("{day} {month} {}", year()),
                }
            }
            (_, Some(month), None) => format!("{} {}", MONTHS[month as usize - 1], year()),
            (Some(year), None, _) => year.to_string(),
            (None, None, _) => String::new(),
        }
    }

    /// `util.date.format_date_iso()`
    pub(crate) fn format_iso(self) -> Option<String> {
        match (self.year, self.month, self.day) {
            (Some(y), Some(m), Some(d)) => Some(format!("{y:4}-{m:02}-{d:02}")),
            (Some(y), Some(m), None) => Some(format!("{y:4}-{m:02}")),
            (Some(y), ..) => Some(format!("{y:4}")),
            _ => None,
        }
    }
}

impl From<Date> for PartialDate {
    fn from(date: Date) -> Self {
        Self {
            year: Some(date.year),
            month: Some(date.month),
            day: Some(date.day),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        let mut seen = HashSet::new();
        assert_eq!(
            slugify_name("name-Status of This Memo", &mut seen),
            "name-status-of-this-memo"
        );
        assert_eq!(
            slugify_name("name-Status of This Memo", &mut seen),
            "name-status-of-this-memo-2"
        );
        assert_eq!(
            slugify_name("name-Ünïcode / slashes--and  spaces", &mut seen),
            "name-unicode-slashes-and-spaces"
        );
        let long = "name-a very long section name that goes on and on";
        assert_eq!(
            slugify_name(long, &mut seen),
            "name-a-very-long-section-name-th"
        );
        assert_eq!(
            slugify_name(long, &mut seen),
            "name-a-very-long-section-name-tha"
        );
    }

    #[test]
    fn natural() {
        let mut v = vec!["RFC793", "RFC2119", "I-D.FOO", "RFC0793", "10", "9"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["9", "10", "I-D.FOO", "RFC793", "RFC0793", "RFC2119"]);
    }

    #[test]
    fn ol_styles() {
        assert_eq!(ol_style('a', 1), "a");
        assert_eq!(ol_style('a', 27), "ba");
        assert_eq!(ol_style('I', 14), "XIV");
        assert_eq!(ol_style('o', 9), "11");
    }

    #[test]
    fn dates() {
        let d = Date::new(2022, 5, 1);
        assert_eq!(d.add_days(185), Date::new(2022, 11, 2));
        assert_eq!(Date::new(2024, 1, 1).weekday(), 0);
        assert_eq!(
            PartialDate::from(Date::new(2022, 11, 2)).format(true),
            "November 2, 2022"
        );
        assert_eq!(normalize_month("sept"), "09");
        assert_eq!(expand_tabs("a\tb\n\tc"), "a       b\n        c");
        assert_eq!(title("appendix.a"), "Appendix.A");
    }

    #[test]
    fn script_names() {
        assert_eq!(scripts("Hello, wörld"), "Common,Latin");
    }
}
