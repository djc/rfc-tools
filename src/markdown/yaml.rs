use std::{fmt, iter::once};

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};

/// A Ruby-style hash, where reading a key removes it
///
/// String keys are kept in insertion order. This is kramdown-rfc's `ParameterSet`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Params {
    entries: Vec<(String, Value)>,
}

impl Params {
    pub(crate) fn new(entries: &[(String, Value)]) -> Self {
        Self {
            entries: entries.to_vec(),
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// `attrs(*pns)`
    pub(crate) fn attrs(&mut self, pns: &[&str]) -> String {
        pns.iter()
            .filter_map(|pn| self.attr(pn))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// `attr(pn)`: ` name="value"` if set (nil and false values are left out)
    pub(crate) fn attr(&mut self, pn: &str) -> Option<String> {
        let (value, name) = self.van(pn);
        match value {
            None | Some(Value::Null) | Some(Value::Bool(false)) => None,
            Some(v) => Some(format!(
                "{name}=\"{}\"",
                escape_attr(&v.scalar().unwrap_or_default())
            )),
        }
    }

    /// `van(pn)`: the value for a name with `=`-separated aliases, and the first name
    ///
    /// Later aliases win.
    pub(crate) fn van<'a>(&mut self, pn: &'a str) -> (Option<Value>, &'a str) {
        let names = pn.split('=').collect::<Vec<_>>();
        let found = names.iter().rev().find(|n| self.has(n)).copied();
        (found.and_then(|n| self.take(n)), names[0])
    }

    pub(crate) fn has(&self, key: &str) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }

    /// Remove and return the value for `key` (`ps[key]`)
    pub(crate) fn take(&mut self, key: &str) -> Option<Value> {
        let i = self.entries.iter().position(|(k, _)| k == key)?;
        Some(self.entries.remove(i).1)
    }

    /// `attrtf(pn)`: like `attr`, but `false` is kept
    pub(crate) fn attrtf(&mut self, pn: &str) -> Option<String> {
        let (value, name) = self.van(pn);
        match value {
            None | Some(Value::Null) => None,
            Some(v) => Some(format!(
                "{name}=\"{}\"",
                escape_attr(&v.scalar().unwrap_or_default())
            )),
        }
    }

    /// `ele(pn, attr, defcontent)`: elements for each value
    ///
    /// Hash values give attributes, with the content under `:`.
    pub(crate) fn ele(&mut self, pn: &str, attr: &str, default: Option<&str>) -> String {
        let (value, name) = self.van(pn);
        let value = match value {
            None | Some(Value::Null) | Some(Value::Bool(false)) => match default {
                Some(d) => Value::Str(d.to_owned()),
                None => return String::new(),
            },
            Some(v) => v,
        };

        value
            .items()
            .into_iter()
            .map(|item| {
                let mut attrs = match attr.is_empty() {
                    true => Vec::new(),
                    false => vec![attr.to_owned()],
                };
                let mut content = item.scalar().unwrap_or_default();
                if let Value::Map(map) = item {
                    content = String::new();
                    for (k, v) in map {
                        match k.as_str() {
                            ":" => content = v.scalar().unwrap_or_default(),
                            k => attrs.insert(
                                0,
                                format!("{k}=\"{}\"", escape_attr(&v.scalar().unwrap_or_default())),
                            ),
                        }
                    }
                }
                let open = once(name.to_owned())
                    .chain(attrs)
                    .collect::<Vec<_>>()
                    .join(" ");
                format!("<{}>{}</{name}>", open.trim(), escape_text(content.trim()))
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub(crate) fn rest(&self) -> &[(String, Value)] {
        &self.entries
    }

    pub(crate) fn set_default(&mut self, key: &str, value: Value) {
        if !self.has(key) {
            self.set(key, value);
        }
    }

    pub(crate) fn set(&mut self, key: &str, value: Value) {
        match self.entries.iter_mut().find(|(k, _)| k == key) {
            Some((_, v)) => *v = value,
            None => self.entries.push((key.to_owned(), value)),
        }
    }
}

/// An untyped YAML value
///
/// For the parts of the header that kramdown-rfc treats as free-form parameter sets (authors,
/// references).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Seq(Vec<Self>),
    /// In document order
    Map(Vec<(String, Self)>),
}

impl Value {
    /// The value as Ruby's `to_s` would show it, for scalars
    pub(crate) fn scalar(&self) -> Option<String> {
        Some(match self {
            Self::Null => String::new(),
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => match f.fract() == 0.0 && f.abs() < 1e16 {
                true => format!("{f:.1}"),
                false => f.to_string(),
            },
            Self::Str(s) => s.clone(),
            Self::Seq(_) | Self::Map(_) => return None,
        })
    }

    pub(crate) fn as_map(&self) -> Option<&[(String, Self)]> {
        match self {
            Self::Map(m) => Some(m),
            _ => None,
        }
    }

    /// `Array(value)`: a sequence's items, nothing for null, or the value itself
    pub(crate) fn items(&self) -> Vec<&Self> {
        match self {
            Self::Null => Vec::new(),
            Self::Seq(items) => items.iter().collect(),
            v => vec![v],
        }
    }

    /// Ruby truthiness
    pub(crate) fn truthy(&self) -> bool {
        !matches!(self, Self::Null | Self::Bool(false))
    }
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(ValueVisitor)
    }
}

struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any YAML value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Int(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(match i64::try_from(v) {
            Ok(v) => Value::Int(v),
            Err(_) => Value::Str(v.to_string()),
        })
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Value::Float(v))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::Str(v.to_owned()))
    }

    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::Str(v))
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
        Value::deserialize(d)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element()? {
            out.push(v);
        }
        Ok(Value::Seq(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some((k, v)) = map.next_entry::<Value, Value>()? {
            let key = k.scalar().unwrap_or_default();
            // Like Ruby, a later duplicate key replaces the earlier value in place
            match out.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, slot)) => *slot = v,
                None => out.push((key, v)),
            }
        }
        Ok(Value::Map(out))
    }
}

/// Like kramdown's `escape_html(s, :attribute)`, which leaves entity references alone
pub(crate) fn escape_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        match c {
            '&' if is_reference(&s[i..]) => out.push('&'),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// `&name;`, `&#123;` or `&#x7b;` at the start of `s`
fn is_reference(s: &str) -> bool {
    let Some(end) = s.find(';') else {
        return false;
    };
    let body = &s[1..end];
    if let Some(hex) = body.strip_prefix("#x") {
        return !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if let Some(dec) = body.strip_prefix('#') {
        return !dec.is_empty() && dec.bytes().all(|b| b.is_ascii_digit());
    }
    let mut chars = body.chars();
    chars
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_' || c == ':')
        && chars.all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '.' | '-'))
}

pub(crate) fn escape_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
