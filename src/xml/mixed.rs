use std::{
    any::Any,
    borrow::Cow,
    cell::{Cell, RefCell},
    fmt,
    ops::Range,
};

use instant_xml::{
    Accumulate, Deserializer, Error, FromXml, Id, Kind, Serializer, ToXml, de::Node as XmlNode,
};

use super::model::AnyElement;

thread_local! {
    /// Where the (innermost) deserialization error is, as an address range in the input
    static ERROR_AT: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    /// The names of the elements being deserialized, as address ranges in the input
    static OPEN: RefCell<Vec<(usize, usize)>> = const { RefCell::new(Vec::new()) };
}

/// Define an RFCXML element: struct, instant-xml impls and `Node` impl
///
/// The instant-xml derive macros collect text (via a `direct` field) and child elements (via
/// element fields) separately, so the relative order of text and elements is lost. xml2rfc's
/// output depends on that order, and on whitespace between elements, so every RFCXML element keeps
/// an ordered `Vec<Content<Child>>`, with these hand-written impls.
macro_rules! element {
    (
        $(#[$meta:meta])*
        $name:ident = $tag:literal;
        attrs {
            $( $field:ident: ($ns:expr, $local:literal, $qname:literal, $default:expr) ),* $(,)?
        }
        children $child:ty;
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq)]
        pub struct $name {
            $( pub $field: Option<String>, )*
            pub content: Vec<$crate::xml::Content<$child>>,
        }

        impl $name {
            pub const TAG: &'static str = $tag;

            /// Child elements, skipping text
            pub fn children(&self) -> impl Iterator<Item = &$child> {
                self.content.iter().filter_map(|c| c.element())
            }

            pub fn children_mut(&mut self) -> impl Iterator<Item = &mut $child> {
                self.content.iter_mut().filter_map(|c| c.element_mut())
            }
        }

        #[allow(unused_variables)]
        impl $crate::xml::mixed::Node for $name {
            fn tag(&self) -> &str {
                $tag
            }

            fn attr(&self, name: &str) -> Option<&str> {
                match name {
                    $( $qname => self.$field.as_deref(), )*
                    _ => None,
                }
            }

            fn attr_slot(&mut self, name: &str) -> Option<&mut Option<String>> {
                match name {
                    $( $qname => Some(&mut self.$field), )*
                    _ => None,
                }
            }

            fn attr_names(&self) -> &'static [&'static str] {
                &[$( $qname ),*]
            }

            fn defaults(&self) -> &'static [(&'static str, &'static str)] {
                const DEFAULTS: &[(&str, Option<&str>)] = &[$( ($qname, $default) ),*];
                const N: usize = {
                    let mut n = 0;
                    let mut i = 0;
                    while i < DEFAULTS.len() {
                        if DEFAULTS[i].1.is_some() {
                            n += 1;
                        }
                        i += 1;
                    }
                    n
                };
                const SET: [(&str, &str); N] = {
                    let mut out = [("", ""); N];
                    let (mut i, mut j) = (0, 0);
                    while i < DEFAULTS.len() {
                        if let Some(value) = DEFAULTS[i].1 {
                            out[j] = (DEFAULTS[i].0, value);
                            j += 1;
                        }
                        i += 1;
                    }
                    out
                };
                &SET
            }

            fn for_each_child(&self, f: &mut dyn FnMut(&dyn $crate::xml::mixed::Node)) {
                for child in self.children() {
                    f($crate::xml::mixed::ChildNode::node(child));
                }
            }

            fn for_each_child_mut(&mut self, f: &mut dyn FnMut(&mut dyn $crate::xml::mixed::Node)) {
                for child in self.children_mut() {
                    f($crate::xml::mixed::ChildNode::node_mut(child));
                }
            }

            fn child_nodes(&self) -> Vec<&dyn $crate::xml::mixed::Node> {
                self.children().map($crate::xml::mixed::ChildNode::node).collect()
            }

            fn child_nodes_mut(&mut self) -> Vec<&mut dyn $crate::xml::mixed::Node> {
                self.children_mut().map($crate::xml::mixed::ChildNode::node_mut).collect()
            }

            fn for_each_item(&self, f: &mut dyn FnMut($crate::xml::mixed::TextOrChild<'_>)) {
                $crate::xml::mixed::for_each_item(&self.content, f)
            }

            fn items(&self) -> Vec<$crate::xml::mixed::TextOrChild<'_>> {
                $crate::xml::mixed::items(&self.content)
            }

            fn own_text(&self) -> String {
                self.content.iter().filter_map(|c| c.text()).collect()
            }

            fn take_items(&mut self) -> Vec<$crate::xml::mixed::Item> {
                $crate::xml::mixed::take_items(&mut self.content)
            }

            fn put_items(
                &mut self,
                items: Vec<$crate::xml::mixed::Item>,
            ) -> Result<(), $crate::xml::model::AnyElement> {
                $crate::xml::mixed::put_items(&mut self.content, items)
            }

            fn as_any(&self) -> &dyn ::std::any::Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn ::std::any::Any {
                self
            }
        }

        impl ::instant_xml::ToXml for $name {
            fn serialize<W: ::std::fmt::Write + ?Sized>(
                &self,
                _: Option<::instant_xml::Id<'_>>,
                serializer: &mut ::instant_xml::Serializer<'_, W>,
            ) -> Result<(), ::instant_xml::Error> {
                let element =
                    serializer.write_start($tag, "", None::<::instant_xml::ser::Context<0>>)?;
                $(
                    if let Some(value) = &self.$field {
                        serializer.write_attr($qname, "", value)?;
                    }
                )*

                if self.content.is_empty() {
                    return serializer.end_empty();
                }

                serializer.end_start()?;
                $crate::xml::mixed::serialize_content(&self.content, serializer)?;
                serializer.write_close(element)
            }
        }

        impl<'xml> ::instant_xml::FromXml<'xml> for $name {
            fn matches(id: ::instant_xml::Id<'_>, _: Option<::instant_xml::Id<'_>>) -> bool {
                id == ::instant_xml::Id { ns: "", name: $tag }
            }

            #[allow(unused_mut, unused_imports)]
            fn deserialize<'cx>(
                into: &mut Option<Self>,
                _: &'static str,
                deserializer: &mut ::instant_xml::Deserializer<'cx, 'xml>,
            ) -> Result<(), ::instant_xml::Error> {
                use $crate::xml::mixed::XML_NS;
                let mut value = Self::default();
                let content = $crate::xml::mixed::deserialize_content(deserializer, $tag, |id, attr| {
                    $(
                        if id.ns == $ns && id.name == $local {
                            value.$field = Some(attr.into_owned());
                            return Ok(());
                        }
                    )*
                    let _ = attr;
                    let name = match id.ns {
                        "" => id.name.to_owned(),
                        ns => format!("{{{ns}}}{}", id.name),
                    };
                    Err(::instant_xml::Error::UnexpectedValue(
                        format!("attribute {name:?} is not allowed on <{}>", $tag),
                    ))
                })?;

                value.content = content;
                *into = Some(value);
                Ok(())
            }

            type Accumulator = Option<Self>;
            const KIND: ::instant_xml::Kind = ::instant_xml::Kind::Element;
        }
    };
}

pub(crate) use element;

macro_rules! pseudo_node {
    ($ty:ident, $tag:literal) => {
        impl Node for $ty {
            fn tag(&self) -> &str {
                $tag
            }

            fn is_element(&self) -> bool {
                false
            }

            fn attr(&self, _: &str) -> Option<&str> {
                None
            }

            fn attr_slot(&mut self, _: &str) -> Option<&mut Option<String>> {
                None
            }

            fn attr_names(&self) -> &'static [&'static str] {
                &[]
            }

            fn defaults(&self) -> &'static [(&'static str, &'static str)] {
                &[]
            }

            fn for_each_child(&self, _: &mut dyn FnMut(&dyn Node)) {}

            fn for_each_child_mut(&mut self, _: &mut dyn FnMut(&mut dyn Node)) {}

            fn child_nodes(&self) -> Vec<&dyn Node> {
                Vec::new()
            }

            fn child_nodes_mut(&mut self) -> Vec<&mut dyn Node> {
                Vec::new()
            }

            fn for_each_item(&self, _: &mut dyn FnMut(TextOrChild<'_>)) {}

            fn items(&self) -> Vec<TextOrChild<'_>> {
                Vec::new()
            }

            fn own_text(&self) -> String {
                String::new()
            }

            fn take_items(&mut self) -> Vec<Item> {
                Vec::new()
            }

            fn put_items(&mut self, _: Vec<Item>) -> Result<(), AnyElement> {
                Ok(())
            }

            fn as_any(&self) -> &dyn Any {
                self
            }

            fn as_any_mut(&mut self) -> &mut dyn Any {
                self
            }
        }
    };
}

pseudo_node!(Comment, "#comment");

pseudo_node!(Pi, "#pi");

pub(crate) const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// A content item detached from its parent
#[allow(clippy::large_enum_variant)] // see AnyElement
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Text(String),
    Element(AnyElement),
}

#[allow(clippy::result_large_err)] // see AnyElement
pub(crate) fn put_items<E: TryFrom<AnyElement, Error = AnyElement>>(
    content: &mut Vec<Content<E>>,
    items: Vec<Item>,
) -> Result<(), AnyElement> {
    content.clear();
    for item in items {
        let item = match item {
            Item::Text(text) => Content::Text(text),
            Item::Element(e) => match E::try_from(e) {
                Ok(e) => Content::Element(e),
                Err(e) => {
                    content.clear();
                    return Err(e);
                }
            },
        };
        content.push(item);
    }
    Ok(())
}

/// A node in mixed content: either a run of text or a child element of type `E`
#[derive(Clone, Debug, PartialEq)]
pub enum Content<E> {
    Text(String),
    Element(E),
}

impl<E> Content<E> {
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::Element(_) => None,
        }
    }

    pub fn element(&self) -> Option<&E> {
        match self {
            Self::Text(_) => None,
            Self::Element(element) => Some(element),
        }
    }

    pub fn element_mut(&mut self) -> Option<&mut E> {
        match self {
            Self::Text(_) => None,
            Self::Element(element) => Some(element),
        }
    }
}

pub(crate) fn items<E: ChildNode>(content: &[Content<E>]) -> Vec<TextOrChild<'_>> {
    content
        .iter()
        .map(|item| match item {
            Content::Text(text) => TextOrChild::Text(text),
            Content::Element(element) => TextOrChild::Child(element.node()),
        })
        .collect()
}

/// A child enum (or `Never`) whose variants are elements
pub(crate) trait ChildNode {
    fn node(&self) -> &dyn Node;
    fn node_mut(&mut self) -> &mut dyn Node;
}

/// Generic access to an element, for operations that apply across element types
pub trait Node: Any + fmt::Debug {
    fn tag(&self) -> &str;
    /// False for comments and processing instructions (which XPath's `*` doesn't match)
    fn is_element(&self) -> bool {
        true
    }
    /// Attribute value by qualified name (`anchor`, `xml:lang`)
    fn attr(&self, name: &str) -> Option<&str>;
    /// Slot for an attribute by qualified name, or `None` if the element doesn't have it
    fn attr_slot(&mut self, name: &str) -> Option<&mut Option<String>>;
    /// Names of all attributes this element can have, in schema order
    fn attr_names(&self) -> &'static [&'static str];
    /// Schema default values, as `(name, value)`
    fn defaults(&self) -> &'static [(&'static str, &'static str)];
    fn for_each_child(&self, f: &mut dyn FnMut(&dyn Node));
    fn for_each_child_mut(&mut self, f: &mut dyn FnMut(&mut dyn Node));
    /// Child nodes (elements, comments and PIs), in document order
    fn child_nodes(&self) -> Vec<&dyn Node>;
    fn child_nodes_mut(&mut self) -> Vec<&mut dyn Node>;
    /// Text and child elements in document order
    fn for_each_item(&self, f: &mut dyn FnMut(TextOrChild<'_>));
    /// Text and child elements in document order, collected
    fn items(&self) -> Vec<TextOrChild<'_>>;
    /// Text directly inside this element (not in children)
    fn own_text(&self) -> String;
    /// Remove and return all content, as text runs and elements
    fn take_items(&mut self) -> Vec<Item>;
    /// Replace the content
    ///
    /// This fails (returning the offending element) if an element is not allowed here, in which
    /// case the content is left empty.
    #[allow(clippy::result_large_err)] // see AnyElement
    fn put_items(&mut self, items: Vec<Item>) -> Result<(), AnyElement>;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

pub(crate) fn for_each_item<E: ChildNode>(
    content: &[Content<E>],
    f: &mut dyn FnMut(TextOrChild<'_>),
) {
    for item in content {
        match item {
            Content::Text(text) => f(TextOrChild::Text(text)),
            Content::Element(element) => f(TextOrChild::Child(element.node())),
        }
    }
}

pub enum TextOrChild<'a> {
    Text(&'a str),
    Child(&'a dyn Node),
}

pub(crate) fn take_items<E: Into<AnyElement>>(content: &mut Vec<Content<E>>) -> Vec<Item> {
    content
        .drain(..)
        .map(|c| match c {
            Content::Text(text) => Item::Text(text),
            Content::Element(e) => Item::Element(e.into()),
        })
        .collect()
}

pub(crate) fn serialize_content<E: ToXml, W: fmt::Write + ?Sized>(
    content: &[Content<E>],
    serializer: &mut Serializer<'_, W>,
) -> Result<(), Error> {
    for node in content {
        match node {
            Content::Text(text) => text.serialize(None, serializer)?,
            Content::Element(element) => element.serialize(None, serializer)?,
        }
    }

    Ok(())
}

/// Forget where earlier errors were; call before deserializing
pub(crate) fn reset_error_location() {
    ERROR_AT.with(|e| e.set(None));
    OPEN.with(|o| o.borrow_mut().clear());
}

/// Where in `input` the last deserialization error is
///
/// That is the name of the element or attribute it is about, or else the name of the innermost
/// element being deserialized.
pub(crate) fn error_location(input: &str) -> Option<Range<usize>> {
    let start = input.as_ptr() as usize;
    let to_range = |(addr, len): (usize, usize)| {
        (start..=start + input.len())
            .contains(&addr)
            .then(|| addr - start..addr - start + len)
    };
    ERROR_AT
        .with(Cell::get)
        .and_then(to_range)
        .or_else(|| OPEN.with(|o| o.borrow().last().copied().and_then(to_range)))
}

/// Deserialize the remainder of the current element as mixed content
///
/// Attributes are passed to `attribute`; adjacent text nodes are merged.
pub(crate) fn deserialize_content<'xml, E: FromXml<'xml>>(
    deserializer: &mut Deserializer<'_, 'xml>,
    field: &'static str,
    mut attribute: impl FnMut(Id<'xml>, Cow<'xml, str>) -> Result<(), Error>,
) -> Result<Vec<Content<E>>, Error> {
    let mut content = Vec::new();
    while let Some(node) = deserializer.next() {
        match node? {
            XmlNode::Attribute(attr) => {
                let id = deserializer.attribute_id(&attr)?;
                let name = attr.local;
                if let Err(e) = attribute(id, attr.value) {
                    error_at(name);
                    return Err(e);
                }
            }
            XmlNode::Text(text) => match content.last_mut() {
                Some(Content::Text(prev)) => prev.push_str(&text),
                _ => content.push(Content::Text(text.into_owned())),
            },
            XmlNode::Open(element) => {
                let id = deserializer.element_id(&element)?;
                if !E::matches(id, None) {
                    error_at(id.name);
                    return Err(Error::UnexpectedTag(format!(
                        "<{}> is not allowed in <{field}>",
                        id.name
                    )));
                }

                OPEN.with(|o| {
                    o.borrow_mut()
                        .push((id.name.as_ptr() as usize, id.name.len()))
                });
                let mut nested = deserializer.nested(element);
                let mut value = E::Accumulator::default();
                E::deserialize(&mut value, field, &mut nested)?;
                content.push(Content::Element(value.try_done(field)?));
                OPEN.with(|o| o.borrow_mut().pop());
            }
            node => return Err(Error::UnexpectedNode(format!("{node:?} in {field}"))),
        }
    }

    Ok(content)
}

/// Note that an error is about `name` (a slice of the input)
///
/// This keeps a more precise place if one is already known.
fn error_at(name: &str) {
    ERROR_AT.with(|e| {
        if e.get().is_none() {
            e.set(Some((name.as_ptr() as usize, name.len())));
        }
    });
}

/// Namespace of the pseudo-elements the loader uses for comments and processing instructions
pub(crate) const PSEUDO_NS: &str = "urn:rfc-tools:pseudo";

/// Child type for elements that only hold text
#[derive(Clone, Debug, PartialEq)]
pub enum Never {}

impl ChildNode for Never {
    fn node(&self) -> &dyn Node {
        match *self {}
    }

    fn node_mut(&mut self) -> &mut dyn Node {
        match *self {}
    }
}

impl ToXml for Never {
    fn serialize<W: fmt::Write + ?Sized>(
        &self,
        _: Option<Id<'_>>,
        _: &mut Serializer<'_, W>,
    ) -> Result<(), Error> {
        match *self {}
    }
}

impl<'xml> FromXml<'xml> for Never {
    fn matches(_: Id<'_>, _: Option<Id<'_>>) -> bool {
        false
    }

    fn deserialize<'cx>(
        _: &mut Self::Accumulator,
        field: &'static str,
        _: &mut Deserializer<'cx, 'xml>,
    ) -> Result<(), Error> {
        Err(Error::UnexpectedValue(format!(
            "no child elements allowed in {field}"
        )))
    }

    type Accumulator = Option<Self>;
    const KIND: Kind = Kind::Element;
}

impl TryFrom<AnyElement> for Never {
    type Error = AnyElement;

    fn try_from(e: AnyElement) -> Result<Self, AnyElement> {
        Err(e)
    }
}

/// An XML comment, kept in the tree because xml2rfc's output depends on the whitespace around it
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comment {
    pub text: String,
}

impl ToXml for Comment {
    fn serialize<W: fmt::Write + ?Sized>(
        &self,
        _: Option<Id<'_>>,
        serializer: &mut Serializer<'_, W>,
    ) -> Result<(), Error> {
        serializer.write_str(&format_args!("<!--{}-->", self.text))
    }
}

impl<'xml> FromXml<'xml> for Comment {
    fn matches(id: Id<'_>, _: Option<Id<'_>>) -> bool {
        id == Id {
            ns: PSEUDO_NS,
            name: "comment",
        }
    }

    fn deserialize<'cx>(
        into: &mut Self::Accumulator,
        _: &'static str,
        deserializer: &mut Deserializer<'cx, 'xml>,
    ) -> Result<(), Error> {
        let mut text = String::new();
        for node in deserializer.by_ref() {
            if let XmlNode::Text(t) = node? {
                text.push_str(&t);
            }
        }
        *into = Some(Self { text });
        Ok(())
    }

    type Accumulator = Option<Self>;
    const KIND: Kind = Kind::Element;
}

/// A processing instruction
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pi {
    pub target: String,
    pub data: String,
    /// Whether the PI comes from before the root element
    ///
    /// It's kept at the start of the root element's content, so the v2→v3 conversion can see it.
    pub prolog: bool,
}

impl ToXml for Pi {
    fn serialize<W: fmt::Write + ?Sized>(
        &self,
        _: Option<Id<'_>>,
        serializer: &mut Serializer<'_, W>,
    ) -> Result<(), Error> {
        if self.prolog {
            // Keep the marker, so the document reads back the same
            let esc = |s: &str| {
                s.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('"', "&quot;")
            };
            return serializer.write_str(&format_args!(
                "<pi xmlns=\"{PSEUDO_NS}\" prolog=\"true\" target=\"{}\">{}</pi>",
                esc(&self.target),
                esc(&self.data)
            ));
        }
        match self.data.is_empty() {
            true => serializer.write_str(&format_args!("<?{}?>", self.target)),
            false => serializer.write_str(&format_args!("<?{} {}?>", self.target, self.data)),
        }
    }
}

impl<'xml> FromXml<'xml> for Pi {
    fn matches(id: Id<'_>, _: Option<Id<'_>>) -> bool {
        id == Id {
            ns: PSEUDO_NS,
            name: "pi",
        }
    }

    fn deserialize<'cx>(
        into: &mut Self::Accumulator,
        _: &'static str,
        deserializer: &mut Deserializer<'cx, 'xml>,
    ) -> Result<(), Error> {
        let mut pi = Self::default();
        for node in deserializer.by_ref() {
            match node? {
                XmlNode::Attribute(attr) if attr.local == "target" => {
                    pi.target = attr.value.into_owned()
                }
                XmlNode::Attribute(attr) if attr.local == "prolog" => {
                    pi.prolog = attr.value == "true"
                }
                XmlNode::Text(t) => pi.data.push_str(&t),
                _ => {}
            }
        }
        *into = Some(pi);
        Ok(())
    }

    type Accumulator = Option<Self>;
    const KIND: Kind = Kind::Element;
}

impl dyn Node {
    pub fn set_attr(&mut self, name: &str, value: impl Into<String>) {
        match self.attr_slot(name) {
            Some(slot) => *slot = Some(value.into()),
            None => panic!("<{}> has no attribute {name:?}", self.tag()),
        }
    }

    pub fn has_attr(&self, name: &str) -> bool {
        self.attr(name).is_some()
    }

    /// Remove an attribute, returning its value
    pub fn del_attr(&mut self, name: &str) -> Option<String> {
        self.attr_slot(name).and_then(Option::take)
    }

    /// The first child element with the given tag
    pub fn find(&self, tag: &str) -> Option<&dyn Node> {
        self.child_nodes().into_iter().find(|c| c.tag() == tag)
    }

    pub fn find_mut(&mut self, tag: &str) -> Option<&mut dyn Node> {
        self.child_nodes_mut().into_iter().find(|c| c.tag() == tag)
    }

    /// Child elements with the given tag
    pub fn find_all(&self, tag: &str) -> Vec<&dyn Node> {
        self.child_nodes()
            .into_iter()
            .filter(|c| c.tag() == tag)
            .collect()
    }

    /// Text pieces like lxml's `itertext()`: element text and tails, but not comment or PI text
    pub fn itertext(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.push_pieces(&mut out);
        out
    }

    /// Visit this node and all descendants, depth first in document order
    pub fn walk(&self, f: &mut dyn FnMut(&dyn Node)) {
        f(self);
        self.for_each_child(&mut |child| child.walk(f));
    }

    /// Mutable variant of [`walk`](Self::walk); `f` runs before the node's children are visited
    pub fn walk_mut(&mut self, f: &mut dyn FnMut(&mut dyn Node)) {
        f(self);
        self.for_each_child_mut(&mut |child| child.walk_mut(f));
    }

    /// All text in this element and its descendants, like lxml's `itertext()`
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.push_text(&mut out);
        out
    }

    fn push_pieces(&self, out: &mut Vec<String>) {
        self.for_each_item(&mut |item| match item {
            TextOrChild::Text(text) => out.push(text.to_owned()),
            TextOrChild::Child(child) => child.push_pieces(out),
        });
    }

    fn push_text(&self, out: &mut String) {
        self.for_each_item(&mut |item| match item {
            TextOrChild::Text(text) => out.push_str(text),
            TextOrChild::Child(child) => child.push_text(out),
        });
    }

    pub fn downcast_ref<T: Node>(&self) -> Option<&T> {
        self.as_any().downcast_ref()
    }

    pub fn downcast_mut<T: Node>(&mut self) -> Option<&mut T> {
        self.as_any_mut().downcast_mut()
    }
}

impl From<Never> for AnyElement {
    fn from(never: Never) -> Self {
        match never {}
    }
}
